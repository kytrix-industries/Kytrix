use std::{sync::Arc, time::Duration};

use data_core::time::UnixMillis;
use market_model::{
    error::VenueLoadState,
    market::{OrderBookLevel, TradeSide},
    ports::MarketDataSource,
    prediction::PredictionOrderBookUpdate,
    venue::VenueId,
};
use smol_str::SmolStr;
use ui::{
    chart::ChartLayer,
    headless::HeadlessBackend,
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    theme::Theme,
};
use widget::{
    contract::Widget,
    headless::harness::WidgetHarness,
    instrument_tabs::{InstrumentTabEntry, InstrumentTabsConfig},
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION,
        WorkspaceEntry, WorkspaceId, WorkspaceLayout, WorkspacesDocument,
    },
    registry::WidgetRegistry,
};
use widget_prediction_market::{
    config::{
        OddsDisplayUnit, PredictionMarketTabConfig, PredictionRange, ProbabilityScaleMode,
        SubPanelTab,
    },
    scene::{
        HoverOverlayParams, PillCandidate, build_hover_overlay_scene, resolve_pill_collisions,
    },
    service::StreamDelta,
    store::MAX_TRADE_RING,
    view::actions::ViewAction,
    viewport::PlotRect,
    widget::{PredictionMarketWidget, reset_telemetry, telemetry_snapshot},
};

use crate::common::{
    MockPredictionSource, dec, make_multi_outcome_event, make_recording_audio_hub, make_selection,
    make_series_for_legs, make_trade, mount_prediction_harness,
};

#[test]
fn zero_jitter_structural_invariants_hold() {
    reset_telemetry();
    let event = make_multi_outcome_event("ev-inv", 16);
    let source = MockPredictionSource::new(event, 240);
    let audio = make_recording_audio_hub();
    let mut harness = mount_prediction_harness(
        source.clone(),
        Some(audio.clone()),
        Default::default(),
        Some(make_selection("ev-inv")),
        (1280.0, 800.0),
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        let w = h
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&h.primary_pane)
            .unwrap();
        w.series().curves.len() >= 6 && !w.book().bids.is_empty()
    });
    assert_eq!(telemetry_snapshot().toolbar_rebuilds, 1);

    let _ = harness.readback();
    let stats = harness.window().last_render_stats();
    assert!(
        stats.draw_calls > 0 && stats.draw_calls <= 160,
        "draw_calls bounded <= 160, got {}",
        stats.draw_calls
    );

    let _ = harness.pump_until_idle(60);
    let mut non_idle = 0usize;
    for _ in 0..10 {
        if !harness.pump_frame(16.6).idle {
            non_idle += 1;
        }
    }
    assert_eq!(non_idle, 0, "idle frames must do zero paint");

    reset_telemetry();
    {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
            .unwrap();
        w.push_action(ViewAction::SelectRange(PredictionRange::Hour6));
        w.push_action(ViewAction::SelectScaleMode(ProbabilityScaleMode::Logit));
        w.push_action(ViewAction::SelectOddsUnit(OddsDisplayUnit::DecimalOdds));
        w.push_action(ViewAction::SelectSubPanelTab(SubPanelTab::Outcomes));
        w.push_action(ViewAction::ToggleDock);
    }
    harness.pump_frames(4, 16.6);
    assert_eq!(telemetry_snapshot().toolbar_rebuilds, 0);

    let dom_before_live = harness.dom_nodes().len();
    let legs = {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
            .unwrap();
        w.series()
            .curves
            .iter()
            .map(|c| c.leg.clone())
            .collect::<Vec<_>>()
    };
    for tick in 0..2 {
        source.push_series_live(make_series_for_legs(
            &legs,
            2,
            1_700_050_000_000 + (tick as i64) * 60_000,
            60_000,
        ));
        std::thread::sleep(Duration::from_millis(110));
        harness.pump_frame(16.6);
    }
    for tick in 2..8 {
        let batch =
            make_series_for_legs(&legs, 2, 1_700_050_000_000 + (tick as i64) * 60_000, 60_000);
        {
            let w = harness
                .manager
                .stage()
                .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
                .unwrap();
            w.push_stream_delta(StreamDelta::Series(batch));
        }
        harness.pump_frame(16.6);
    }
    assert_eq!(harness.dom_nodes().len(), dom_before_live);

    reset_telemetry();
    let dom_before_zoom = harness.dom_nodes().len();
    for step in 0..6 {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
            .unwrap();
        w.push_action(ViewAction::ChartWheel {
            position: LogicalPoint::new(px(320.0), px(180.0)),
            delta_y: if step % 2 == 0 { 120.0 } else { -60.0 },
        });
        harness.pump_frame(16.6);
    }
    {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
            .unwrap();
        w.push_action(ViewAction::ChartPointerDown {
            position: LogicalPoint::new(px(400.0), px(180.0)),
            shift: false,
            click_count: 1,
        });
        for step in 1..=5 {
            w.push_action(ViewAction::ChartPointerMove(LogicalPoint::new(
                px(400.0 - (step as f32) * 14.0),
                px(180.0),
            )));
        }
        w.push_action(ViewAction::ChartPointerUp);
    }
    harness.pump_frames(2, 16.6);
    assert_eq!(telemetry_snapshot().toolbar_rebuilds, 0);
    assert_eq!(harness.dom_nodes().len(), dom_before_zoom);

    reset_telemetry();
    let dom_before_ruler = harness.dom_nodes().len();
    {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
            .unwrap();
        w.push_action(ViewAction::ChartPointerDown {
            position: LogicalPoint::new(px(160.0), px(160.0)),
            shift: true,
            click_count: 1,
        });
    }
    harness.pump_frame(16.6);
    for step in 1..=10 {
        {
            let w = harness
                .manager
                .stage()
                .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
                .unwrap();
            w.push_action(ViewAction::ChartPointerMove(LogicalPoint::new(
                px(160.0 + (step as f32) * 20.0),
                px(160.0),
            )));
        }
        harness.pump_frame(16.6);
    }
    let snap_ruler = telemetry_snapshot();
    assert_eq!(snap_ruler.base_chart_builds, 0);
    assert_eq!(snap_ruler.toolbar_rebuilds, 0);
    assert!(snap_ruler.hover_overlay_builds >= 10);
    assert_eq!(harness.dom_nodes().len(), dom_before_ruler);
    {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
            .unwrap();
        w.push_action(ViewAction::ResetZoom);
    }
    harness.pump_frame(16.6);

    reset_telemetry();
    let mut hover_layout_passes = 0usize;
    for step in 0..20 {
        let x = 120.0 + (step as f32) * 18.0;
        let y = 140.0 + ((step % 5) as f32) * 12.0;
        {
            let w = harness
                .manager
                .stage()
                .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
                .unwrap();
            w.push_action(ViewAction::ChartPointerMove(LogicalPoint::new(
                ui::math::px(x),
                ui::math::px(y),
            )));
        }
        let outcome = harness.pump_frame(16.6);
        if outcome.did_layout {
            hover_layout_passes += 1;
        }
    }
    let snap = telemetry_snapshot();
    assert_eq!(
        snap.base_chart_builds, 0,
        "hover must not rebuild base chart"
    );
    assert!(snap.hover_overlay_builds >= 20);
    assert_eq!(
        hover_layout_passes, 0,
        "chart hover must perform 0 layout passes"
    );

    reset_telemetry();
    {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
            .unwrap();
        w.push_action(ViewAction::BookRowHover(Some((true, 0))));
    }
    harness.pump_frame(16.6);
    let snap_book = telemetry_snapshot();
    assert_eq!(snap_book.base_chart_builds, 0);
    assert!(snap_book.hover_overlay_builds >= 1);

    {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
            .unwrap();
        w.push_action(ViewAction::SelectSubPanelTab(SubPanelTab::Depth));
    }
    harness.pump_frames(2, 16.6);
    reset_telemetry();
    for step in 0..6 {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
            .unwrap();
        w.push_action(ViewAction::DepthPointerMove(LogicalPoint::new(
            ui::math::px(140.0 + (step as f32) * 20.0),
            ui::math::px(80.0),
        )));
        harness.pump_frame(16.6);
    }
    let snap_depth = telemetry_snapshot();
    assert_eq!(snap_depth.depth_base_builds, 0);
    assert!(snap_depth.depth_hover_builds >= 6);

    {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
            .unwrap();
        w.push_action(ViewAction::TogglePinOutcome("mkt-6".into()));
    }
    harness.pump_until(Duration::from_secs(2), |h| {
        let w = h
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&h.primary_pane)
            .unwrap();
        w.series()
            .curves
            .iter()
            .any(|c| c.leg.market.market_id == "mkt-6")
    });
    let reqs = source.series_requests.lock().unwrap();
    assert!(
        reqs.iter()
            .any(|r| r.len() == 1 && r[0].market.market_id == "mkt-6"),
        "extra pinned leg must request incrementally"
    );
    drop(reqs);

    {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
            .unwrap();
        w.push_action(ViewAction::ToggleSubPanel);
    }
    harness.pump_frames(3, 16.6);
    {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
            .unwrap();
        assert!(!w.service().is_book_stream_active());
        assert!(!w.service().is_trades_stream_active());
    }

    {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
            .unwrap();
        w.push_action(ViewAction::SelectSubPanelTab(SubPanelTab::Book));
    }
    harness.pump_frames(2, 16.6);

    {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
            .unwrap();
        assert!(!w.service().is_book_stream_active());
        assert!(!w.service().is_trades_stream_active());
    }

    let dom_before_book = harness.dom_nodes().len();
    reset_telemetry();
    for b_idx in 0..500usize {
        let upd = vec![PredictionOrderBookUpdate::Levels {
            bids: vec![OrderBookLevel {
                price: dec(0.49),
                quantity: dec(100.0 + (b_idx % 40) as f64),
            }],
            asks: vec![OrderBookLevel {
                price: dec(0.51),
                quantity: dec(120.0 + (b_idx % 40) as f64),
            }],
            timestamp: UnixMillis::new(1_700_080_000_000 + b_idx as i64).unwrap(),
        }];
        {
            let w = harness
                .manager
                .stage()
                .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
                .unwrap();
            w.push_stream_delta(StreamDelta::Book(upd));
        }
        if b_idx % 25 == 24 {
            harness.pump_frame(16.6);
        }
    }
    harness.pump_frames(2, 16.6);
    assert_eq!(harness.dom_nodes().len(), dom_before_book);
    assert_eq!(
        telemetry_snapshot().base_chart_builds,
        0,
        "book deltas in Compare mode or with unchanged BBO must not rebuild base chart"
    );

    {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
            .unwrap();
        w.push_action(ViewAction::SelectSubPanelTab(SubPanelTab::Trades));
        w.push_action(ViewAction::ToggleWhaleSound);
    }
    harness.pump_frames(2, 16.6);

    let dom_before_trades = harness.dom_nodes().len();
    audio.clear_recorded_cues();
    let leg = legs[0].clone();
    let mut burst = Vec::with_capacity(1_000);
    for i in 0..1_000i64 {
        let size = if i < 5 { 3_000.0 } else { 20.0 };
        burst.push(make_trade(
            &format!("t-burst-{i}"),
            leg.clone(),
            0.55,
            size,
            if i % 2 == 0 {
                TradeSide::Buy
            } else {
                TradeSide::Sell
            },
            1_700_090_000_000 + i * 10,
        ));
    }
    {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
            .unwrap();
        w.push_stream_delta(StreamDelta::Trades(burst));
    }
    harness.pump_frames(3, 16.6);
    {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
            .unwrap();
        assert_eq!(w.trades().rows.len(), MAX_TRADE_RING);
    }
    assert_eq!(harness.dom_nodes().len(), dom_before_trades);
    assert_eq!(
        audio.count_cue("widget.prediction_market.cue.whale_trade"),
        1
    );
}

#[test]
fn multi_tab_switch_warm_cache_zero_node_leak_and_multi_dpi_ui_gates() {
    let event = make_multi_outcome_event("ev-tab-0", 8);
    let source = MockPredictionSource::new(event, 120);
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<PredictionMarketWidget>()
        .expect("register");
    let cfg = InstrumentTabsConfig::from_tabs(
        vec![
            InstrumentTabEntry::<PredictionMarketTabConfig>::with_selection(
                make_selection("ev-tab-0"),
                true,
            ),
            InstrumentTabEntry::<PredictionMarketTabConfig>::with_selection(
                make_selection("ev-tab-1"),
                true,
            ),
        ],
        0,
    );
    let pane = PaneSpec {
        id: PaneId::generate(),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new(PredictionMarketWidget::DESCRIPTOR.id.as_str()),
            config: Some(VersionedWidgetConfig::encode(&cfg).expect("encode")),
        },
        follow_group: None,
    };
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("Tabs"),
            layout: WorkspaceLayout::Pane { pane },
        }],
        widget_defaults: Default::default(),
    };
    let src_setup = Arc::clone(&source);
    let mut harness = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(1080.0), px(720.0)),
        HeadlessBackend::Auto,
        move |_, services, host| {
            let s: Arc<dyn MarketDataSource> = src_setup;
            services.insert(s);
            host.venue_states
                .set_venue_state(VenueId::Polymarket, VenueLoadState::Loaded);
        },
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        let w = h
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&h.primary_pane)
            .unwrap();
        !w.outcomes().rows.is_empty() && !w.series().curves.is_empty()
    });
    harness.click_a11y(accesskit::Role::Tab, "ev-tab-1");
    harness.pump_until(Duration::from_secs(3), |h| {
        let w = h
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&h.primary_pane)
            .unwrap();
        !w.outcomes().rows.is_empty() && !w.series().curves.is_empty()
    });
    harness.click_a11y(accesskit::Role::Tab, "ev-tab-0");
    harness.pump_frames(3, 16.6);

    let baseline_nodes = harness.dom_nodes().len();
    for i in 0..6 {
        let label = if i % 2 == 0 { "ev-tab-1" } else { "ev-tab-0" };
        harness.click_a11y(accesskit::Role::Tab, label);
        harness.pump_frames(2, 16.6);
    }
    let after_nodes = harness.dom_nodes().len();
    assert!(
        after_nodes.abs_diff(baseline_nodes) <= 2,
        "warm tab switching must not leak DOM nodes: before={baseline_nodes}, after={after_nodes}"
    );

    harness.run_standard_ui_gates();
    for (w, h, scale) in [
        (320.0, 260.0, 1.0f32),
        (640.0, 420.0, 1.5f32),
        (1440.0, 900.0, 2.0f32),
    ] {
        harness.headless.resize_window(
            harness.win,
            LogicalSize::new(px(w), px(h)),
            ScaleFactor::new(scale),
        );
        harness.pump_frames(2, 16.6);
        let img = harness.readback();
        widget::headless::assertions::assert_not_blank(&img);
        widget::headless::assertions::assert_no_visible_text_overlap(harness.window());
    }
}

#[test]
fn future_dimming_mask_is_single_4_vertex_quad_and_pills_never_collide() {
    let theme = Theme::dark();
    let event = make_multi_outcome_event("ev-mesh", 12);
    let legs: Vec<_> = event
        .markets
        .iter()
        .filter_map(|m| m.default_leg.clone())
        .collect();
    let mut store = widget_prediction_market::store::SeriesStore::default();
    let series = make_series_for_legs(&legs, 4096, 1_700_000_000_000, 1_000);
    store.ingest_series(&series, &[]);
    let mut vp = widget_prediction_market::viewport::ChartViewport::default();
    vp.set_data_bounds(1_700_000_000_000, 1_700_000_000_000 + 4095 * 1_000);
    vp.hover_pos = Some(LogicalPoint::new(ui::math::px(250.0), ui::math::px(180.0)));
    let vis: Vec<usize> = (0..12).collect();
    let out = build_hover_overlay_scene(
        &store,
        &vp,
        HoverOverlayParams {
            theme: &theme,
            plot: PlotRect::new(0.0, 6.0, 800.0, 360.0),
            y_range: widget_prediction_market::math::YRange::sanitized(0.0, 1.0),
            scale_mode: ProbabilityScaleMode::Full01,
            odds_unit: OddsDisplayUnit::Percent,
            visible_indices: &vis,
        },
    );
    let meshes: Vec<_> = out
        .content
        .layers
        .iter()
        .filter_map(|l| match l {
            ChartLayer::Mesh(m) => Some(m),
            _ => None,
        })
        .collect();
    assert_eq!(meshes.len(), 1);
    assert_eq!(meshes[0].vertices.len(), 4);
    assert_eq!(meshes[0].indices.len(), 6);

    let mut cands: Vec<PillCandidate> = (0..6)
        .map(|i| PillCandidate {
            curve_idx: i,
            y_raw: 100.0 + (i as f32) * 2.0,
            y_placed: 0.0,
            prob: 0.5,
            color: theme.palette.accent,
        })
        .collect();
    resolve_pill_collisions(&mut cands, 10.0, 300.0);
    for w in cands.windows(2) {
        assert!(w[1].y_placed - w[0].y_placed >= 19.9);
    }
}

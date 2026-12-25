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
use i18n::{locale::Locale, translate::Translate};
use kytrix_model::{
    domains::{NewsEvent, NewsItem, NewsKind},
    memory::InMemoryKytrixHub,
    ports::KytrixDataSource,
    session::{PlanCode, PlanFeatures, SessionEntitlements},
};
use platform_audio::api::NullAudioBackend;
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    app::Window,
    color::Color,
    event::{InputKind, KeyCode, Modifiers, PointerButton, ScrollDelta, ScrollPhase},
    headless::HeadlessBackend,
    kit::icon::IconName,
    math::{LogicalPoint, LogicalSize, px},
    perf::PerfSuite,
    theme::Theme,
    tree::NodeId,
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
use widget_news::{
    alerts::NewsAlertEngine,
    clock::{ManualNewsClock, NewsClock},
    config::{CategoryMask, NewsConfig, NewsViewMode},
    engine::NewsEngine,
    sound::NEWS_SOUND_CUES,
    text::build_search_highlight_spans,
    toolbar::ToolbarPopoverKind,
    translation::NewsTranslationController,
    widget::NewsWidget,
};

fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms).expect("ts")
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

fn make_1k_news(now_ms: UnixMillis) -> Vec<NewsItem> {
    let base = now_ms.as_i64();
    let channels = [
        "AlphaWire",
        "BlockDesk",
        "MacroPulse",
        "MacroDesk",
        "FedWatch",
        "ChainAlert",
    ];
    let kinds = [NewsKind::General, NewsKind::Crypto, NewsKind::Political];
    let topics = [
        "Federal Reserve officials discuss inflation trajectory and Treasury liquidity conditions",
        "Bitcoin spot ETF net inflows accelerate across institutional custody desks today",
        "European Central Bank policymakers signal cautious data-dependent rate stance",
        "Senate banking committee schedules digital asset market structure markup session",
        "Crude oil futures edge higher following Red Sea shipping lane disruption reports",
        "Treasury yields steady ahead of core PCE deflator and nonfarm payrolls release",
    ];

    let mut out = Vec::with_capacity(1_000);
    for i in 0..1_000usize {
        let ts_ms = if i < 600 {
            base - ((i as i64) * 35_000 + 30_000)
        } else {
            base - 86_400_000 - (((i - 600) as i64) * 60_000)
        };
        let kind = kinds[i % kinds.len()];
        let channel = channels[i % channels.len()];
        let topic = topics[(i / 3) % topics.len()];
        let prefix = if i % 25 == 0 {
            "[BREAKING] "
        } else if i % 30 == 1 {
            "*"
        } else {
            ""
        };
        let title = (i % 8 == 0).then(|| format_smolstr!("Headline #{i:04}"));
        let url = (i % 7 == 0).then(|| format_smolstr!("https://example.com/news/{i}"));
        let content = format_smolstr!("{prefix}{topic} item #{i:04}");
        out.push(NewsItem {
            id: format_smolstr!("nw_{i:04}"),
            kind,
            channel: Some(SmolStr::new_static(channel)),
            title,
            content,
            url,
            published_at_ms: ts(ts_ms),
        });
    }
    out
}

fn make_perf_harness(
    hub: Arc<InMemoryKytrixHub>,
    clock: Arc<ManualNewsClock>,
    size: (f32, f32),
) -> (WidgetHarness, PaneId) {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<NewsWidget>()
        .expect("register news");
    let pane_id = PaneId::generate();
    let pane = PaneSpec {
        id: pane_id.clone(),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new(NewsWidget::DESCRIPTOR.id.as_str()),
            config: Some(VersionedWidgetConfig::encode(&NewsConfig::default()).unwrap()),
        },
        follow_group: None,
    };
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("PerfNews"),
            layout: WorkspaceLayout::Pane { pane },
        }],
        widget_defaults: Default::default(),
    };
    let initial_cues = NEWS_SOUND_CUES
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
            services.insert::<dyn NewsClock>(Arc::clone(&clock) as Arc<dyn NewsClock>);
            services.insert(audio);
        },
    );
    (harness, pane_id)
}

fn widget_ref<'a>(h: &'a WidgetHarness, pane_id: &PaneId) -> &'a NewsWidget {
    h.manager
        .stage()
        .pane_widget_ref::<NewsWidget>(pane_id)
        .expect("news widget")
}

fn is_descendant(window: &Window, mut node: NodeId, ancestor: NodeId) -> bool {
    loop {
        if node == ancestor {
            return true;
        }
        let Some(parent) = window.parent(node) else {
            return false;
        };
        node = parent;
    }
}

fn node_center(h: &WidgetHarness, node: NodeId) -> LogicalPoint {
    let r = h.rect_of(node);
    LogicalPoint::new(
        px(r.origin.x.value() + r.size.width.value() * 0.5),
        px(r.origin.y.value() + r.size.height.value() * 0.5),
    )
}

fn inject_primary_click(h: &mut WidgetHarness, pos: LogicalPoint) {
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: pos,
            modifiers: Modifiers::empty(),
        },
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: pos,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerUp {
            position: pos,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
}

fn select_view_mode(h: &mut WidgetHarness, pane_id: &PaneId, mode: NewsViewMode) {
    let idx = match mode {
        NewsViewMode::Feed => 0,
        NewsViewMode::Headlines => 1,
    };
    let btn = widget_ref(h, pane_id)
        .view()
        .expect("view")
        .view_mode_buttons()[idx];
    h.click_node(btn);
    h.pump_until_idle(160);
}

fn viewport_center(h: &WidgetHarness, pane_id: &PaneId) -> LogicalPoint {
    let view = widget_ref(h, pane_id).view().expect("view");
    let r = h.rect_of(view.rows_viewport());
    LogicalPoint::new(
        px(r.origin.x.value() + r.size.width.value() * 0.5),
        px(r.origin.y.value() + r.size.height.value() * 0.5),
    )
}

fn first_visible_slot_center(h: &WidgetHarness, pane_id: &PaneId) -> LogicalPoint {
    let view = widget_ref(h, pane_id).view().expect("view");
    let vp_rect = h.rect_of(view.rows_viewport());
    let vp_top = vp_rect.origin.y.value();
    let vp_bottom = vp_top + vp_rect.size.height.value();
    let layer_ty = h.window().node_motion(view.rows_layer()).translate.y;
    for idx in 0..view.row_slot_count() {
        if view.row_slot_wire_id(idx).is_none() {
            continue;
        }
        let Some(root) = view.row_slot_root(idx) else {
            continue;
        };
        let slot_ty = h.window().node_motion(root).translate.y;
        let r = h.rect_of(root);
        let top = r.origin.y.value() + layer_ty + slot_ty;
        let cy = top + r.size.height.value() * 0.5;
        if top >= vp_top - 1.0 && cy > vp_top && cy < vp_bottom {
            return LogicalPoint::new(px(r.origin.x.value() + r.size.width.value() * 0.5), px(cy));
        }
    }
    viewport_center(h, pane_id)
}

fn visible_slot_hover_targets(h: &WidgetHarness, pane_id: &PaneId) -> Vec<LogicalPoint> {
    let view = widget_ref(h, pane_id).view().expect("view");
    let vp_rect = h.rect_of(view.rows_viewport());
    let vp_top = vp_rect.origin.y.value();
    let vp_bottom = vp_top + vp_rect.size.height.value();
    let layer_ty = h.window().node_motion(view.rows_layer()).translate.y;
    let mut targets = Vec::new();
    for idx in 0..view.row_slot_count() {
        if view.row_slot_wire_id(idx).is_none() {
            continue;
        }
        let Some(root) = view.row_slot_root(idx) else {
            continue;
        };
        let slot_ty = h.window().node_motion(root).translate.y;
        let r = h.rect_of(root);
        let top = r.origin.y.value() + layer_ty + slot_ty;
        let cy = top + r.size.height.value() * 0.5;
        if cy > vp_top + 32.0 && cy < vp_bottom - 4.0 {
            targets.push(LogicalPoint::new(
                px(r.origin.x.value() + r.size.width.value() * 0.5),
                px(cy),
            ));
        }
    }
    targets
}

fn main() {
    PerfSuite::spin_warmup_cpu();

    let now_ms = ts(1_750_000_000_000);
    let items_1k = make_1k_news(now_ms);
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session()));

    let clock = Arc::new(ManualNewsClock::new(now_ms));
    let (mut harness, pane_id) =
        make_perf_harness(Arc::clone(&hub), Arc::clone(&clock), (960.0, 720.0));
    harness.pump_until(Duration::from_secs(3), |_| {
        !hub.state.read().news_producers.is_empty()
    });
    {
        let st = hub.state.read();
        for prod in &st.news_producers {
            let _ = prod.try_push(NewsEvent::Snapshot(items_1k.clone()));
        }
    }
    harness.pump_until(Duration::from_secs(3), |h| {
        widget_ref(h, &pane_id).engine().items.len() == 1_000
    });
    harness.pump_until_idle(60);

    let backend_name = harness.window().last_render_stats().backend_name;
    let mut suite = PerfSuite::new(backend_name);

    {
        let theme = Theme::dark();
        let tr = Translate::new(i18n_locales::catalog::embedded(), Locale::En);
        let default_cfg = NewsConfig::default();
        let translations = NewsTranslationController::new();

        let mut snap_engine = NewsEngine::new();
        suite.measure_batched_us("news_ingest_1k_snapshot_us", 2, 15, 4_200.0, || {
            let out = snap_engine.ingest_snapshot(black_box(items_1k.clone()), UtcOffset::UTC);
            black_box(out.total_items);
        });

        let mut live_engine = NewsEngine::new();
        let _ = live_engine.ingest_snapshot(items_1k.clone(), UtcOffset::UTC);
        let mut alert_engine = NewsAlertEngine::new();
        alert_engine.seed_baseline(live_engine.items.iter().map(|i| i.wire_id.as_str()));
        let mut live_seq = 0i64;
        suite.measure_batched_us(
            "news_ingest_live_item_with_dedup_and_alerts_us",
            3,
            31,
            40.0,
            || {
                live_seq += 1;
                let item = NewsItem {
                    id: format_smolstr!("perf_live_{live_seq}"),
                    kind: NewsKind::Crypto,
                    channel: Some(SmolStr::new_static("AlphaWire")),
                    title: None,
                    content: format_smolstr!("Bitcoin ETF inflow update #{live_seq}"),
                    url: None,
                    published_at_ms: ts(now_ms.as_i64() + live_seq * 1_000),
                };
                let out = live_engine.ingest_live(vec![item], UtcOffset::UTC);
                let refs: Vec<_> = out
                    .inserted_wire_ids
                    .iter()
                    .filter_map(|id| live_engine.get_by_id(id.as_str()))
                    .collect();
                let batch = alert_engine.evaluate_live_batch(&refs, &default_cfg, &tr);
                black_box(batch.flash_ids.len());
            },
        );

        let mut dedup_engine = NewsEngine::new();
        let _ = dedup_engine.ingest_snapshot(items_1k.clone(), UtcOffset::UTC);
        suite.measure_batched_us("news_dedup_recluster_1k_us", 2, 15, 800.0, || {
            let clusters = dedup_engine.recluster_dedup();
            black_box(clusters);
        });

        let mut filter_engine = NewsEngine::new();
        let _ = filter_engine.ingest_snapshot(items_1k.clone(), UtcOffset::UTC);
        let filter_cfg = NewsConfig {
            categories: CategoryMask::CRYPTO.with(NewsKind::General),
            ..NewsConfig::default()
        };
        let mut f_toggle = false;
        suite.measure_batched_us("news_filter_1k_multidim_us", 5, 31, 120.0, || {
            f_toggle = !f_toggle;
            let cfg = if f_toggle { &filter_cfg } else { &default_cfg };
            let _ = filter_engine.rebuild_projection(
                black_box(cfg),
                "",
                720.0,
                48.0,
                &translations,
                &theme,
                None,
                Locale::En,
            );
            black_box(filter_engine.matched_count);
        });

        let queries = ["federal", "bitcoin", "treasury", ""];
        let mut q_idx = 0usize;
        suite.measure_batched_us("news_search_1k_keyword_and_spans_us", 5, 31, 350.0, || {
            let q = queries[q_idx % queries.len()];
            q_idx += 1;
            let _ = filter_engine.rebuild_projection(
                &default_cfg,
                black_box(q),
                720.0,
                48.0,
                &translations,
                &theme,
                None,
                Locale::En,
            );
            let mut span_count = 0usize;
            for item in filter_engine.items.iter().take(20) {
                let spans =
                    build_search_highlight_spans(item.raw.content.as_str(), q, Color::WHITE);
                span_count += spans.len();
            }
            black_box(span_count);
        });
    }

    select_view_mode(&mut harness, &pane_id, NewsViewMode::Headlines);
    assert_eq!(
        widget_ref(&harness, &pane_id).config_ref().view_mode,
        NewsViewMode::Headlines
    );
    let mut head_step = 0usize;
    suite.measure_us("news_scroll_1k_headlines_frame_us", 3, 21, 500.0, || {
        let before_y = widget_ref(&harness, &pane_id).scroll_y();
        let pos = viewport_center(&harness, &pane_id);
        let dy = if (head_step / 6).is_multiple_of(2) {
            220.0
        } else {
            -220.0
        };
        head_step += 1;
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
        let after_y = widget_ref(&harness, &pane_id).scroll_y();
        assert!(
            (after_y - before_y).abs() > 1.0,
            "headlines scroll did not advance: before={before_y} after={after_y} dy={dy}"
        );
        black_box(out.did_layout);
    });

    select_view_mode(&mut harness, &pane_id, NewsViewMode::Feed);
    assert_eq!(
        widget_ref(&harness, &pane_id).config_ref().view_mode,
        NewsViewMode::Feed
    );
    let mut wide_step = 0usize;
    suite.measure_us("news_scroll_1k_feed_wide_frame_us", 3, 21, 700.0, || {
        let before_y = widget_ref(&harness, &pane_id).scroll_y();
        let pos = viewport_center(&harness, &pane_id);
        let dy = if (wide_step / 6).is_multiple_of(2) {
            240.0
        } else {
            -240.0
        };
        wide_step += 1;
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
        let after_y = widget_ref(&harness, &pane_id).scroll_y();
        assert!(
            (after_y - before_y).abs() > 1.0,
            "feed wide scroll did not advance: before={before_y} after={after_y} dy={dy}"
        );
        black_box(out.did_layout);
    });
    harness.pump_until_idle(60);

    harness.resize(320.0, 680.0);
    harness.pump_until_idle(60);
    let mut narrow_step = 0usize;
    suite.measure_us("news_scroll_1k_feed_narrow_frame_us", 3, 21, 550.0, || {
        let before_y = widget_ref(&harness, &pane_id).scroll_y();
        let pos = viewport_center(&harness, &pane_id);
        let dy = if (narrow_step / 6).is_multiple_of(2) {
            200.0
        } else {
            -200.0
        };
        narrow_step += 1;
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
        let after_y = widget_ref(&harness, &pane_id).scroll_y();
        assert!(
            (after_y - before_y).abs() > 1.0,
            "feed narrow scroll did not advance: before={before_y} after={after_y} dy={dy}"
        );
        black_box(out.did_layout);
    });

    harness.resize(960.0, 720.0);
    harness.pump_until_idle(60);
    let jump_btn = widget_ref(&harness, &pane_id)
        .view()
        .expect("view")
        .jump_pill_node();
    if harness.rect_of(jump_btn).size.width.value() > 0.0 {
        harness.click_node(jump_btn);
        harness.pump_until_idle(60);
    }

    let mut live_seq = 0i64;
    suite.measure_probe_us("news_live_prepend_flash_frame_us", 1_500.0, || {
        let iters = if cfg!(debug_assertions) { 3 } else { 15 };
        let mut samples = Vec::with_capacity(iters);
        for round in 0..(2 + iters) {
            live_seq += 1;
            let live_item = NewsItem {
                id: format_smolstr!("bench_live_{live_seq}"),
                kind: NewsKind::Crypto,
                channel: Some(SmolStr::new_static("AlphaWire")),
                title: Some(format_smolstr!("Breaking Dispatch #{live_seq}")),
                content: format_smolstr!("[BREAKING] Bench live flash event #{live_seq}"),
                url: None,
                published_at_ms: ts(clock.now_ms().as_i64() + 1_000),
            };
            {
                let st = hub.state.read();
                for prod in &st.news_producers {
                    let _ = prod.try_push(NewsEvent::Item(live_item.clone()));
                }
            }
            std::thread::sleep(Duration::from_millis(60));
            let t0 = Instant::now();
            let out = harness.pump_frame(16.6);
            let elapsed = t0.elapsed();
            black_box(out.did_paint);
            if round >= 2 {
                samples.push(elapsed.as_secs_f64() * 1_000_000.0);
            }
            clock.advance_ms(2_000);
            harness.pump_until_idle(180);
        }
        samples.sort_by(f64::total_cmp);
        samples[samples.len() / 2]
    });

    if widget_ref(&harness, &pane_id).scroll_y() > 0.5 {
        let pos = viewport_center(&harness, &pane_id);
        harness.headless.inject_input(
            harness.win,
            InputKind::Scroll {
                position: pos,
                delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(-50_000.0))),
                phase: ScrollPhase::Update,
                modifiers: Modifiers::empty(),
            },
        );
        harness.pump_until_idle(60);
    }
    let mut rel_round_seq = 0i64;
    suite.measure_probe_us("news_1hz_relative_time_tick_frame_us", 350.0, || {
        rel_round_seq += 1;
        let live_id = format_smolstr!("bench_rel_tick_{rel_round_seq}");
        let anchor_ts = clock.now_ms().as_i64() + 1_000;
        let live_item = NewsItem {
            id: live_id.clone(),
            kind: NewsKind::Crypto,
            channel: Some(SmolStr::new_static("AlphaWire")),
            title: Some(format_smolstr!(
                "RelTick{rel_round_seq} Anchor{rel_round_seq} Pulse{rel_round_seq}"
            )),
            content: format_smolstr!(
                "UniqueRelTick{rel_round_seq} TokenA{rel_round_seq} TokenB{rel_round_seq}"
            ),
            url: None,
            published_at_ms: ts(anchor_ts),
        };
        {
            let st = hub.state.read();
            for prod in &st.news_producers {
                let _ = prod.try_push(NewsEvent::Item(live_item.clone()));
            }
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            harness.pump_frame(16.6);
            if widget_ref(&harness, &pane_id)
                .engine()
                .items
                .front()
                .is_some_and(|it| it.raw.id == live_id)
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            widget_ref(&harness, &pane_id)
                .engine()
                .items
                .front()
                .is_some_and(|it| it.raw.id == live_id)
        );
        clock.set_ms(ts(anchor_ts + 12_000));
        harness.pump_until_idle(180);

        let (warmup, iters) = if cfg!(debug_assertions) {
            (1usize, 3usize)
        } else {
            (3usize, 21usize)
        };
        let mut samples = Vec::with_capacity(iters);
        for step in 1..=(warmup + iters) {
            let offset_sec = 12 + step as i64;
            clock.set_ms(ts(anchor_ts + offset_sec * 1_000));
            let t0 = Instant::now();
            let out = harness.pump_frame(16.6);
            let elapsed_us = t0.elapsed().as_secs_f64() * 1_000_000.0;
            assert!(!out.did_layout);
            assert!(out.did_paint);
            black_box(out.did_paint);
            if step > warmup {
                samples.push(elapsed_us);
            }
        }
        samples.sort_by(f64::total_cmp);
        samples[samples.len() / 2]
    });
    harness.pump_until_idle(60);

    let mut toggle_w = false;
    suite.measure_us("news_width_tier_resize_frame_us", 2, 13, 2_200.0, || {
        toggle_w = !toggle_w;
        let w = if toggle_w { 320.0 } else { 960.0 };
        harness.headless.resize_window(
            harness.win,
            LogicalSize::new(px(w), px(720.0)),
            ui::math::ScaleFactor::ONE,
        );
        let out = harness.pump_frame(16.6);
        black_box(out.did_layout);
    });

    harness.resize(1040.0, 720.0);
    harness.pump_until_idle(60);
    let first_pos = first_visible_slot_center(&harness, &pane_id);
    harness.click(first_pos.x.value(), first_pos.y.value());
    harness.pump_until_idle(60);
    assert!(widget_ref(&harness, &pane_id).inspector_open());

    let body_root = widget_ref(&harness, &pane_id)
        .view()
        .expect("view")
        .body_root();
    {
        let (win, _) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("win");
        let _ = win.focus_node(body_root, false);
    }

    let mut nav_step = false;
    suite.measure_us("news_inspector_arrow_nav_frame_us", 2, 15, 750.0, || {
        nav_step = !nav_step;
        let code = if nav_step {
            KeyCode::ArrowDown
        } else {
            KeyCode::ArrowUp
        };
        harness
            .headless
            .key_tap(harness.win, code, Modifiers::empty());
        let out = harness.pump_frame(16.6);
        black_box(out.did_paint);
    });

    harness.key_tap(KeyCode::Escape, Modifiers::empty());
    harness.pump_until_idle(60);

    let hover_targets = visible_slot_hover_targets(&harness, &pane_id);
    assert!(!hover_targets.is_empty());
    let mut hover_idx = 0usize;
    suite.measure_us("news_row_hover_sweep_frame_us", 3, 21, 250.0, || {
        let pos = hover_targets[hover_idx % hover_targets.len()];
        hover_idx += 1;
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerMove {
                position: pos,
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        black_box(out.did_paint);
    });

    let second_header_y = {
        let eng = widget_ref(&harness, &pane_id).engine();
        let row_idx = eng.day_headers[1].0;
        eng.row_offsets[row_idx]
    };
    let push_entry_delta =
        (second_header_y - 16.0 - widget_ref(&harness, &pane_id).scroll_y()).max(0.0);
    let vp_pos = viewport_center(&harness, &pane_id);
    harness.wheel_px(
        vp_pos.x.value(),
        vp_pos.y.value(),
        0.0,
        push_entry_delta,
        Modifiers::empty(),
    );
    harness.pump_until_idle(60);
    let mut push_dir = false;
    suite.measure_us("news_sticky_day_push_frame_us", 3, 21, 350.0, || {
        push_dir = !push_dir;
        let dy = if push_dir { 4.0 } else { -4.0 };
        harness.headless.inject_input(
            harness.win,
            InputKind::Scroll {
                position: vp_pos,
                delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(dy))),
                phase: ScrollPhase::Update,
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        black_box(out.did_paint);
    });
    harness.pump_until_idle(60);

    let filter_btn = widget_ref(&harness, &pane_id)
        .view()
        .expect("view")
        .filter_trigger_node();
    let f_pos = node_center(&harness, filter_btn);
    suite.measure_probe_us(
        "news_toolbar_filter_popover_toggle_frame_us",
        1_200.0,
        || {
            let iters = if cfg!(debug_assertions) { 3 } else { 15 };
            let mut samples = Vec::with_capacity(iters);
            for round in 0..(2 + iters) {
                inject_primary_click(&mut harness, f_pos);
                let t0 = Instant::now();
                let out = harness.pump_frame(16.6);
                let elapsed = t0.elapsed();
                assert!(out.did_paint);
                assert_eq!(
                    widget_ref(&harness, &pane_id)
                        .view()
                        .expect("view")
                        .active_toolbar_popover_kind(),
                    Some(ToolbarPopoverKind::Filter)
                );
                if round >= 2 {
                    samples.push(elapsed.as_secs_f64() * 1_000_000.0);
                }
                harness.pump_until_idle(120);
                harness.key_tap(KeyCode::Escape, Modifiers::empty());
                harness.pump_until_idle(120);
                assert_eq!(
                    widget_ref(&harness, &pane_id)
                        .view()
                        .expect("view")
                        .active_toolbar_popover_kind(),
                    None
                );
            }
            samples.sort_by(f64::total_cmp);
            samples[samples.len() / 2]
        },
    );

    let seg_btns = widget_ref(&harness, &pane_id)
        .view()
        .expect("view")
        .view_mode_buttons()
        .to_vec();
    let seg_feed_pos = node_center(&harness, seg_btns[0]);
    let seg_head_pos = node_center(&harness, seg_btns[1]);
    suite.measure_probe_us(
        "news_toolbar_view_mode_segment_switch_frame_us",
        1_800.0,
        || {
            let iters = if cfg!(debug_assertions) { 3 } else { 15 };
            let mut samples = Vec::with_capacity(iters);
            for round in 0..(2 + iters) {
                let to_headlines = round % 2 == 0;
                let (pos, target_mode) = if to_headlines {
                    (seg_head_pos, NewsViewMode::Headlines)
                } else {
                    (seg_feed_pos, NewsViewMode::Feed)
                };
                inject_primary_click(&mut harness, pos);
                let t0 = Instant::now();
                let out = harness.pump_frame(16.6);
                let elapsed = t0.elapsed();
                assert!(out.did_paint);
                assert_eq!(
                    widget_ref(&harness, &pane_id).config_ref().view_mode,
                    target_mode
                );
                if round >= 2 {
                    samples.push(elapsed.as_secs_f64() * 1_000_000.0);
                }
                harness.pump_until_idle(160);
            }
            samples.sort_by(f64::total_cmp);
            samples[samples.len() / 2]
        },
    );
    if widget_ref(&harness, &pane_id).config_ref().view_mode != NewsViewMode::Feed {
        select_view_mode(&mut harness, &pane_id, NewsViewMode::Feed);
    }

    let alerts_btn = widget_ref(&harness, &pane_id)
        .view()
        .expect("view")
        .alerts_trigger_node();
    let ai_btn = widget_ref(&harness, &pane_id)
        .view()
        .expect("view")
        .ai_trigger_node();
    let alerts_pos = node_center(&harness, alerts_btn);
    let ai_pos = node_center(&harness, ai_btn);
    suite.measure_probe_us("news_toolbar_popover_switch_frame_us", 1_200.0, || {
        let iters = if cfg!(debug_assertions) { 3 } else { 15 };
        let mut samples = Vec::with_capacity(iters);
        for round in 0..(2 + iters) {
            let (pos, expected_kind) = if round % 2 == 0 {
                (alerts_pos, ToolbarPopoverKind::Alerts)
            } else {
                (ai_pos, ToolbarPopoverKind::Ai)
            };
            inject_primary_click(&mut harness, pos);
            let t0 = Instant::now();
            let out = harness.pump_frame(16.6);
            let elapsed = t0.elapsed();
            assert!(out.did_paint);
            assert_eq!(
                widget_ref(&harness, &pane_id)
                    .view()
                    .expect("view")
                    .active_toolbar_popover_kind(),
                Some(expected_kind)
            );
            if round >= 2 {
                samples.push(elapsed.as_secs_f64() * 1_000_000.0);
            }
            harness.pump_until_idle(120);
            harness.key_tap(KeyCode::Escape, Modifiers::empty());
            harness.pump_until_idle(120);
        }
        samples.sort_by(f64::total_cmp);
        samples[samples.len() / 2]
    });

    harness.click_node(filter_btn);
    harness.pump_until_idle(60);
    let filter_pop = widget_ref(&harness, &pane_id)
        .view()
        .expect("view")
        .active_toolbar_popover_panel()
        .expect("filter popover open");
    let crypto_sw = harness
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && is_descendant(harness.window(), n.id, filter_pop)
                && n.a11y_role == Some(accesskit::Role::Switch)
                && n.a11y_label.as_deref() == Some("Crypto")
        })
        .expect("Crypto switch")
        .id;
    let reset_btn = harness
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && is_descendant(harness.window(), n.id, filter_pop)
                && n.a11y_role == Some(accesskit::Role::Button)
                && n.a11y_label.as_deref() == Some("Reset")
        })
        .expect("Reset button")
        .id;
    let crypto_pos = node_center(&harness, crypto_sw);
    let reset_pos = node_center(&harness, reset_btn);
    suite.measure_probe_us(
        "news_toolbar_filter_inline_label_and_reset_frame_us",
        1_200.0,
        || {
            let iters = if cfg!(debug_assertions) { 4 } else { 16 };
            let mut samples = Vec::with_capacity(iters);
            for round in 0..(2 + iters) {
                let is_all = widget_ref(&harness, &pane_id)
                    .config_ref()
                    .categories
                    .is_all();
                let pos = if is_all { crypto_pos } else { reset_pos };
                inject_primary_click(&mut harness, pos);
                let t0 = Instant::now();
                let out = harness.pump_frame(16.6);
                let elapsed = t0.elapsed();
                assert!(out.did_paint);
                if is_all {
                    assert_eq!(
                        widget_ref(&harness, &pane_id).config_ref().categories,
                        CategoryMask::ALL.without(NewsKind::Crypto)
                    );
                    assert_eq!(
                        widget_ref(&harness, &pane_id)
                            .view()
                            .expect("view")
                            .filter_inline_label_text(harness.window())
                            .as_deref(),
                        Some("1")
                    );
                } else {
                    assert_eq!(
                        widget_ref(&harness, &pane_id).config_ref().categories,
                        CategoryMask::ALL
                    );
                    assert_eq!(
                        widget_ref(&harness, &pane_id)
                            .view()
                            .expect("view")
                            .filter_inline_label_text(harness.window()),
                        None
                    );
                }
                if round >= 2 {
                    samples.push(elapsed.as_secs_f64() * 1_000_000.0);
                }
                harness.pump_until_idle(120);
            }
            samples.sort_by(f64::total_cmp);
            samples[samples.len() / 2]
        },
    );
    harness.key_tap(KeyCode::Escape, Modifiers::empty());
    harness.pump_until_idle(60);

    harness.click_node(alerts_btn);
    harness.pump_until_idle(60);
    let alerts_pop = widget_ref(&harness, &pane_id)
        .view()
        .expect("view")
        .active_toolbar_popover_panel()
        .expect("alerts popover open");
    let sound_sw = harness
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && is_descendant(harness.window(), n.id, alerts_pop)
                && n.a11y_role == Some(accesskit::Role::Switch)
                && n.a11y_label.as_deref() == Some("Sound alerts")
        })
        .expect("Sound switch")
        .id;
    let popup_sw = harness
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && is_descendant(harness.window(), n.id, alerts_pop)
                && n.a11y_role == Some(accesskit::Role::Switch)
                && n.a11y_label.as_deref() == Some("Popup alerts")
        })
        .expect("Popup switch")
        .id;
    harness.click_node(sound_sw);
    harness.pump_until_idle(120);
    let popup_pos = node_center(&harness, popup_sw);
    suite.measure_probe_us("news_toolbar_alerts_bell_icon_swap_frame_us", 800.0, || {
        let iters = if cfg!(debug_assertions) { 4 } else { 16 };
        let mut samples = Vec::with_capacity(iters);
        for round in 0..(2 + iters) {
            let was_toast = widget_ref(&harness, &pane_id)
                .config_ref()
                .alerts
                .toast_enabled;
            inject_primary_click(&mut harness, popup_pos);
            let t0 = Instant::now();
            let out = harness.pump_frame(16.6);
            let elapsed = t0.elapsed();
            assert!(out.did_paint);
            let expected_icon = if was_toast {
                IconName::BellSlash
            } else {
                IconName::Bell
            };
            assert_eq!(
                widget_ref(&harness, &pane_id)
                    .view()
                    .expect("view")
                    .alerts_button_icon(),
                Some(expected_icon)
            );
            if round >= 2 {
                samples.push(elapsed.as_secs_f64() * 1_000_000.0);
            }
            harness.pump_until_idle(120);
        }
        samples.sort_by(f64::total_cmp);
        samples[samples.len() / 2]
    });
    harness.key_tap(KeyCode::Escape, Modifiers::empty());
    harness.pump_until_idle(60);

    suite.finish();
}

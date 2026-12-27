use std::{sync::Arc, time::Duration};

use data_core::{decimal::Decimal, time::UnixMillis};
use i18n::locale::Locale;
use market_model::{
    error::VenueLoadState,
    instrument::{InstrumentSelection, ListingKey},
    market::{OrderBookLevel, TradeSide},
    memory::InMemoryMarketHub,
    ports::{CatalogReader, MarketDataSource, VenueDirectory},
    prediction::{
        PredictionCategory, PredictionEventCard, PredictionEventDetail, PredictionEventRef,
        PredictionEventsPage, PredictionLeg, PredictionLegRef, PredictionMarket,
        PredictionMarketRef, PredictionMarketStatus, PredictionOptionSummary,
        PredictionOracleStatus, PredictionOrderBook, PredictionPricePoint, PredictionSeries,
        PredictionTrade,
    },
    venue::{
        BINANCE_SPOT, HYPERLIQUID_CORE_PERP, KALSHI_PREDICT, LONGBRIDGE_US, OKX_SPOT,
        POLYMARKET_PREDICT, VenueId, VenueRoute,
    },
};
use smol_str::SmolStr;
use ui::{
    event::{InputKind, KeyCode, Modifiers, PointerButton},
    headless::HeadlessBackend,
    kit::context::UiContext,
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
};
use widget::{
    contract::{DetachDragSink, Widget, WidgetContext, WidgetOutbox},
    follow::{FollowMissingTabPolicy, FollowOutcome},
    headless::{
        assertions::{
            BarAnchor, ColAlign, assert_column_headers_aligned, assert_edge_anchored_bar,
            assert_no_zero_size_charts, assert_not_blank,
        },
        harness::WidgetHarness,
    },
    identity::WidgetInstanceId,
    instrument_tabs::InstrumentTabsConfig,
    persistence::{
        FollowGroup, PaneContentSpec, PaneId, PaneSpec, VersionedWidgetConfig,
        WORKSPACES_SCHEMA_VERSION, WorkspaceEntry, WorkspaceId, WorkspaceLayout,
        WorkspacesDocument,
    },
    registry::WidgetRegistry,
    status::WidgetSurface,
};
use widget_prediction_market::{
    clock::{ManualPredictionClock, PredictionClock},
    config::{PredictionMarketTabConfig, SubPanelTab, WidgetMode},
    widget::{CUE_WHALE_TRADE, PredictionMarketWidget, WIDGET_ID},
};

fn build_sample_hub(now_ms: i64) -> (Arc<InMemoryMarketHub>, PredictionEventRef) {
    let hub = Arc::new(InMemoryMarketHub::new());
    hub.set_venue_state(VenueId::Polymarket, VenueLoadState::Loaded);

    let route = VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT);
    let event = PredictionEventRef {
        route,
        event_id: SmolStr::new_static("ev-fed-rate"),
    };
    let market_ref = PredictionMarketRef {
        event: event.clone(),
        market_id: SmolStr::new_static("m-cut-25"),
    };
    let yes_leg = PredictionLegRef {
        market: market_ref.clone(),
        leg_id: SmolStr::new_static("yes"),
    };
    let no_leg = PredictionLegRef {
        market: market_ref.clone(),
        leg_id: SmolStr::new_static("no"),
    };

    let card = PredictionEventCard {
        event: event.clone(),
        title: SmolStr::new_static("Fed cuts 25bps at next FOMC?"),
        category: PredictionCategory {
            key: SmolStr::new_static("macro"),
            label: SmolStr::new_static("Macro"),
        },
        tags: vec![SmolStr::new_static("fed")],
        oracle_status: PredictionOracleStatus::Active,
        options: vec![
            PredictionOptionSummary {
                label: SmolStr::new_static("Yes"),
                probability: Some(Decimal::new(62, 2)),
                change_24h: Some(Decimal::new(35, 3)),
            },
            PredictionOptionSummary {
                label: SmolStr::new_static("No"),
                probability: Some(Decimal::new(38, 2)),
                change_24h: Some(Decimal::new(-35, 3)),
            },
        ],
        volume: Some(Decimal::new(5_400_000, 0)),
        volume_24h: Some(Decimal::new(820_000, 0)),
        change_24h: Some(Decimal::new(35, 3)),
        best_bid: Some(Decimal::new(61, 2)),
        best_ask: Some(Decimal::new(63, 2)),
        spread: Some(Decimal::new(2, 2)),
        liquidity: Some(Decimal::new(450_000, 0)),
        open_interest: Some(Decimal::new(1_200_000, 0)),
        end_time: UnixMillis::new(now_ms + 7 * 86_400_000),
    };

    let detail = PredictionEventDetail {
        event: event.clone(),
        title: card.title.clone(),
        description: Some(SmolStr::new_static(
            "Resolves Yes if the FOMC cuts the target federal funds rate by 25 bps.",
        )),
        resolution_source: Some(SmolStr::new_static("Federal Reserve Board")),
        external_url: Some(SmolStr::new_static(
            "https://polymarket.com/event/ev-fed-rate",
        )),
        oracle_status: PredictionOracleStatus::Active,
        tags: card.tags.clone(),
        mutually_exclusive: Some(true),
        volume: card.volume,
        volume_24h: card.volume_24h,
        liquidity: card.liquidity,
        open_interest: card.open_interest,
        close_time: UnixMillis::new(now_ms + 6 * 86_400_000),
        end_time: card.end_time,
        markets: vec![PredictionMarket {
            market: market_ref,
            label: SmolStr::new_static("25 bps Cut"),
            group_key: SmolStr::new_static("macro"),
            group_label: SmolStr::new_static("Macro"),
            status: PredictionMarketStatus::Open,
            oracle_status: PredictionOracleStatus::Active,
            resolved_outcome: None,
            headline: true,
            volume: card.volume,
            volume_24h: card.volume_24h,
            liquidity: card.liquidity,
            open_interest: card.open_interest,
            change_24h: card.change_24h,
            best_bid: card.best_bid,
            best_ask: card.best_ask,
            tick_size: Some(Decimal::new(1, 2)),
            close_time: UnixMillis::new(now_ms + 6 * 86_400_000),
            end_time: card.end_time,
            description: Some(SmolStr::new_static("Market resolves Yes on a 25 bps cut.")),
            condition_id: Some(SmolStr::new_static("0xabc123")),
            legs: vec![
                PredictionLeg {
                    leg: yes_leg.clone(),
                    label: SmolStr::new_static("Yes"),
                    probability: Some(Decimal::new(62, 2)),
                },
                PredictionLeg {
                    leg: no_leg,
                    label: SmolStr::new_static("No"),
                    probability: Some(Decimal::new(38, 2)),
                },
            ],
            default_leg: Some(yes_leg.clone()),
        }],
    };

    let points: Vec<PredictionPricePoint> = (0..48)
        .map(|i| PredictionPricePoint {
            timestamp: UnixMillis::new(now_ms - (48 - i) * 3_600_000).expect("ts"),
            probability: Decimal::new(500 + (i * 3) % 150, 3),
        })
        .collect();
    let series = vec![PredictionSeries {
        leg: yes_leg.clone(),
        points,
        candles: Vec::new(),
    }];

    let book = PredictionOrderBook {
        leg: yes_leg.clone(),
        tick_size: Decimal::new(1, 2),
        bids: vec![
            OrderBookLevel {
                price: Decimal::new(61, 2),
                quantity: Decimal::new(5_000, 0),
            },
            OrderBookLevel {
                price: Decimal::new(60, 2),
                quantity: Decimal::new(12_000, 0),
            },
        ],
        asks: vec![
            OrderBookLevel {
                price: Decimal::new(63, 2),
                quantity: Decimal::new(4_500, 0),
            },
            OrderBookLevel {
                price: Decimal::new(64, 2),
                quantity: Decimal::new(15_000, 0),
            },
        ],
        last_trade_price: Some(Decimal::new(62, 2)),
        timestamp: UnixMillis::new(now_ms).expect("ts"),
    };

    let trades = vec![PredictionTrade {
        trade_id: SmolStr::new_static("tr-1"),
        leg: yes_leg.clone(),
        price: Decimal::new(62, 2),
        size: Decimal::new(2_000, 0),
        notional: Decimal::new(1_240, 0),
        side: TradeSide::Buy,
        timestamp: UnixMillis::new(now_ms - 5_000).expect("ts"),
    }];

    {
        let mut st = hub.state.write();
        st.prediction_pages.insert(
            VenueId::Polymarket,
            Ok(PredictionEventsPage {
                events: vec![card],
                categories: vec![PredictionCategory {
                    key: SmolStr::new_static("macro"),
                    label: SmolStr::new_static("Macro"),
                }],
                next_cursor: None,
            }),
        );
        st.prediction_details.insert(event.clone(), Ok(detail));
        st.prediction_series.insert(event.clone(), Ok(series));
        st.prediction_books.insert(yes_leg.clone(), Ok(book));
        st.prediction_trades.insert(yes_leg, Ok(trades));
    }
    (hub, event)
}

fn mount_harness(
    config: InstrumentTabsConfig<PredictionMarketTabConfig>,
    hub: Arc<InMemoryMarketHub>,
    clock: Arc<ManualPredictionClock>,
) -> WidgetHarness {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<PredictionMarketWidget>()
        .expect("register prediction market widget");
    let encoded = VersionedWidgetConfig::encode(&config).expect("encode config");
    let pane = PaneSpec {
        id: PaneId::generate(),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new(WIDGET_ID.as_str()),
            config: Some(encoded),
        },
        follow_group: None,
    };
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("PM"),
            layout: WorkspaceLayout::Pane { pane },
        }],
        widget_defaults: Default::default(),
    };
    let hub_clone = Arc::clone(&hub);
    WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(1024.0), px(720.0)),
        HeadlessBackend::Auto,
        move |_, services, host| {
            host.venue_states.sync_from_directory(hub_clone.as_ref());
            services.insert::<dyn PredictionClock>(clock as Arc<dyn PredictionClock>);
            services.insert::<dyn MarketDataSource>(
                Arc::clone(&hub_clone) as Arc<dyn MarketDataSource>,
            );
            services.insert::<dyn CatalogReader>(Arc::clone(&hub_clone) as Arc<dyn CatalogReader>);
            services.insert::<dyn VenueDirectory>(hub_clone as Arc<dyn VenueDirectory>);
        },
    )
}

#[test]
fn prediction_market_scanner_and_monitor_pass_standard_ui_gates() {
    assert_eq!(PredictionMarketWidget::DESCRIPTOR.id, WIDGET_ID);
    assert_eq!(
        CUE_WHALE_TRADE.as_str(),
        "widget.prediction_market.cue.whale_trade"
    );

    let now_ms = 1_750_000_000_000i64;
    let (hub, event) = build_sample_hub(now_ms);
    let clock = Arc::new(ManualPredictionClock::new(now_ms));

    let scanner_cfg = InstrumentTabsConfig::single_with_config(
        None,
        PredictionMarketTabConfig {
            mode: WidgetMode::Scanner,
            ..PredictionMarketTabConfig::default()
        },
    );
    let mut scanner_harness = mount_harness(scanner_cfg, Arc::clone(&hub), Arc::clone(&clock));
    scanner_harness.pump_until(Duration::from_secs(3), |h| {
        h.manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&h.primary_pane)
            .is_some_and(|w| w.scanner().visible_len() == 1)
    });
    scanner_harness.pump_until_idle(20);
    scanner_harness.run_standard_ui_gates();

    let sel =
        InstrumentSelection::new(ListingKey::new(event.route.clone(), event.event_id.clone()));
    let monitor_cfg = InstrumentTabsConfig::single_with_config(
        Some(sel),
        PredictionMarketTabConfig {
            mode: WidgetMode::Monitor,
            event: Some(event),
            ..PredictionMarketTabConfig::default()
        },
    );
    let mut monitor_harness = mount_harness(monitor_cfg, hub, clock);
    monitor_harness.pump_until(Duration::from_secs(3), |h| {
        h.manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&h.primary_pane)
            .is_some_and(|w| {
                w.event_detail().is_some()
                    && !w.series().visible_legs().is_empty()
                    && w.viewport().has_data
            })
    });
    monitor_harness.pump_until_idle(20);
    monitor_harness.run_standard_ui_gates();
}

#[test]
fn prediction_market_subpanels_bars_alignment_narrow_hover_and_popover() {
    let now_ms = 1_750_000_000_000i64;
    let (hub, event) = build_sample_hub(now_ms);
    {
        let mut st = hub.state.write();
        if let Some(Ok(detail)) = st.prediction_details.get_mut(&event) {
            detail.oracle_status = PredictionOracleStatus::Disputed;
        }
        let leg = PredictionLegRef {
            market: PredictionMarketRef {
                event: event.clone(),
                market_id: SmolStr::new_static("m-cut-25"),
            },
            leg_id: SmolStr::new_static("yes"),
        };
        st.prediction_trades.insert(
            leg.clone(),
            Ok(vec![PredictionTrade {
                trade_id: SmolStr::new_static("tr-whale"),
                leg,
                price: Decimal::new(62, 2),
                size: Decimal::new(20_000, 0),
                notional: Decimal::new(12_400, 0),
                side: TradeSide::Buy,
                timestamp: UnixMillis::new(now_ms - 5_000).expect("ts"),
            }]),
        );
    }
    let clock = Arc::new(ManualPredictionClock::new(now_ms));

    let scanner_cfg = InstrumentTabsConfig::single_with_config(
        None,
        PredictionMarketTabConfig {
            mode: WidgetMode::Scanner,
            ..PredictionMarketTabConfig::default()
        },
    );
    let mut scanner_h = mount_harness(scanner_cfg, Arc::clone(&hub), Arc::clone(&clock));
    scanner_h.pump_until(Duration::from_secs(3), |h| {
        h.manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&h.primary_pane)
            .is_some_and(|w| w.scanner().visible_len() == 1)
    });
    scanner_h.pump_until_idle(20);
    {
        let w = scanner_h
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&scanner_h.primary_pane)
            .expect("widget");
        let sv = w.scanner_view().expect("scanner view");
        let hdrs = sv.visible_headers();
        let rows = sv.visible_row_cells();
        let aligned_hdrs: Vec<_> = hdrs
            .into_iter()
            .enumerate()
            .map(|(i, id)| {
                (
                    id,
                    if i == 0 {
                        ColAlign::Start
                    } else {
                        ColAlign::End
                    },
                )
            })
            .collect();
        assert_column_headers_aligned(scanner_h.window(), &aligned_hdrs, &rows, 2.0);
    }

    let sel =
        InstrumentSelection::new(ListingKey::new(event.route.clone(), event.event_id.clone()));
    let monitor_cfg = InstrumentTabsConfig::single_with_config(
        Some(sel),
        PredictionMarketTabConfig {
            mode: WidgetMode::Monitor,
            event: Some(event),
            subpanel_tab: SubPanelTab::Outcomes,
            ..PredictionMarketTabConfig::default()
        },
    );
    let mut h = mount_harness(monitor_cfg, hub, clock);
    h.pump_until(Duration::from_secs(3), |h| {
        h.manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&h.primary_pane)
            .is_some_and(|w| {
                w.event_detail().is_some()
                    && !w.series().visible_legs().is_empty()
                    && w.viewport().has_data
            })
    });
    h.pump_until_idle(20);
    h.assert_rendered_text_integrity();

    {
        let w = h
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&h.primary_pane)
            .expect("widget");
        let ov = w.subpanel().and_then(|s| s.outcomes()).expect("outcomes");
        let hdrs = ov.visible_headers();
        let rows = ov.visible_row_cells();
        let aligned_hdrs: Vec<_> = hdrs
            .into_iter()
            .enumerate()
            .map(|(i, id)| {
                (
                    id,
                    if i == 0 {
                        ColAlign::Start
                    } else {
                        ColAlign::End
                    },
                )
            })
            .collect();
        assert_column_headers_aligned(h.window(), &aligned_hdrs, &rows, 2.0);
        let (bar, row) = ov.first_bar_and_row().expect("outcome bar");
        assert_edge_anchored_bar(h.window(), bar, row, BarAnchor::Left, 0.62, 0.35, 2.0);
    }

    h.click_text("Order Book");
    h.pump_until(Duration::from_secs(3), |h| {
        h.manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&h.primary_pane)
            .is_some_and(|w| {
                !w.book_snapshot().asks.is_empty() && !w.book_snapshot().bids.is_empty()
            })
    });
    h.pump_until_idle(20);
    h.assert_rendered_text_integrity();
    {
        let w = h
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&h.primary_pane)
            .expect("widget");
        let bv = w.subpanel().and_then(|s| s.book()).expect("book");
        let hdrs = bv.header_nodes();
        let aligned = [
            (hdrs[0], ColAlign::Start),
            (hdrs[1], ColAlign::End),
            (hdrs[2], ColAlign::End),
        ];
        let ask_rows: Vec<Vec<_>> = bv
            .visible_side_rows(true)
            .into_iter()
            .map(|r| r.to_vec())
            .collect();
        assert_column_headers_aligned(h.window(), &aligned, &ask_rows, 2.0);
        let (bar, row) = bv.side_bar_and_row(false, 0).expect("bid bar");
        let expected_ratio = w.book_snapshot().bids[0].depth_ratio;
        assert_edge_anchored_bar(
            h.window(),
            bar,
            row,
            BarAnchor::Right,
            expected_ratio,
            0.45,
            2.0,
        );
    }

    h.click_text("Depth");
    h.pump_until_idle(20);
    h.assert_rendered_text_integrity();
    assert_no_zero_size_charts(h.window());

    h.click_text("Trades");
    h.pump_until(Duration::from_secs(3), |h| {
        h.manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&h.primary_pane)
            .is_some_and(|w| !w.trades().is_empty())
    });
    h.pump_until_idle(20);
    h.assert_rendered_text_integrity();
    {
        let w = h
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&h.primary_pane)
            .expect("widget");
        let tv = w.subpanel().and_then(|s| s.trades()).expect("trades");
        let hdrs = tv.header_nodes();
        let aligned = [
            (hdrs[0], ColAlign::Start),
            (hdrs[1], ColAlign::End),
            (hdrs[2], ColAlign::End),
            (hdrs[3], ColAlign::End),
        ];
        let rows: Vec<Vec<_>> = tv
            .visible_row_cells()
            .into_iter()
            .map(|r| r.to_vec())
            .collect();
        assert_column_headers_aligned(h.window(), &aligned, &rows, 2.0);
        let (bar, row) = tv.first_whale_bar_and_row().expect("whale bar");
        assert_edge_anchored_bar(h.window(), bar, row, BarAnchor::Left, 1.0, 0.35, 2.0);
    }

    h.click_text("Rules");
    h.pump_until_idle(20);
    h.assert_rendered_text_integrity();

    let opt_btn = h
        .manager
        .stage()
        .pane_widget_ref::<PredictionMarketWidget>(&h.primary_pane)
        .expect("widget")
        .chart_options_button();
    h.click_node(opt_btn);
    h.pump_until_idle(20);
    h.assert_rendered_text_integrity();
    h.click_node(opt_btn);
    h.pump_until_idle(20);

    let plot_rect = {
        let w = h
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&h.primary_pane)
            .expect("widget");
        let host = w.chart_surface().expect("chart").plot_host();
        h.rect_of(host)
    };
    let hx = plot_rect.origin.x.0 + plot_rect.size.width.0 * 0.5;
    let hy1 = plot_rect.origin.y.0 + plot_rect.size.height.0 * 0.35;
    let hy2 = plot_rect.origin.y.0 + plot_rect.size.height.0 * 0.65;
    h.hover(hx, hy1);
    h.pump_until_idle(20);
    h.assert_rendered_text_integrity();

    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(hx), px(hy2)),
            modifiers: Modifiers::empty(),
        },
    );
    let y_step = h.pump_frame(16.6);
    assert!(
        y_step.motion_only_update,
        "expected vertical Y hover on same snapped timestamp to hit motion_only_update, got {:?}",
        y_step
    );
    assert!(!y_step.did_layout);
    assert!(!y_step.did_paint);

    h.headless.resize_window(
        h.win,
        LogicalSize::new(px(320.0), px(260.0)),
        ScaleFactor::ONE,
    );
    h.pump_until_idle(20);
    let narrow_plot_h = {
        let w = h
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&h.primary_pane)
            .expect("widget");
        let host = w.chart_surface().expect("chart").plot_host();
        h.rect_of(host).size.height.0
    };
    assert!(
        narrow_plot_h - 8.0 >= 80.0,
        "320x260 narrow plot_rect height {:.1} < 80.0 (plot_host_h={narrow_plot_h:.1})",
        narrow_plot_h - 8.0
    );
    h.assert_rendered_text_integrity();
    assert_no_zero_size_charts(h.window());

    h.headless.resize_window(
        h.win,
        LogicalSize::new(px(1024.0), px(720.0)),
        ScaleFactor::new(1.75),
    );
    h.set_language(Locale::ZhCn);
    h.pump_until_idle(20);
    let zh_dpr = h.readback();
    assert_not_blank(&zh_dpr);
    h.assert_rendered_text_integrity();
    assert_no_zero_size_charts(h.window());
}

#[test]
fn prediction_market_routing_warm_tabs_ruler_and_telemetry() {
    let now_ms = 1_750_000_000_000i64;
    let (hub, event) = build_sample_hub(now_ms);
    let clock = Arc::new(ManualPredictionClock::new(now_ms));

    let scanner_cfg = InstrumentTabsConfig::single_with_config(
        None,
        PredictionMarketTabConfig {
            mode: WidgetMode::Scanner,
            ..PredictionMarketTabConfig::default()
        },
    );
    let mut h = mount_harness(scanner_cfg, Arc::clone(&hub), Arc::clone(&clock));
    h.pump_until(Duration::from_secs(3), |h| {
        h.manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&h.primary_pane)
            .is_some_and(|w| w.scanner().visible_len() == 1)
    });
    h.pump_until_idle(20);

    let first_row = h
        .manager
        .stage()
        .pane_widget_ref::<PredictionMarketWidget>(&h.primary_pane)
        .expect("widget")
        .scanner_view()
        .and_then(|s| s.first_visible_row())
        .expect("first scanner row");
    h.click_node(first_row);
    h.pump_until(Duration::from_secs(3), |h| {
        h.manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&h.primary_pane)
            .is_some_and(|w| {
                w.active_tab_config()
                    .is_some_and(|c| c.mode == WidgetMode::Monitor)
                    && w.event_detail().is_some()
                    && w.viewport().has_data
            })
    });
    h.pump_until_idle(20);

    let (base_clones_before, plot_rect) = {
        let w = h
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&h.primary_pane)
            .expect("widget");
        assert!(w.base_chart_builds() >= 1);
        let host = w.chart_surface().expect("chart").plot_host();
        (w.series_clones(), h.rect_of(host))
    };

    let p0 = LogicalPoint::new(
        px(plot_rect.origin.x.0 + plot_rect.size.width.0 * 0.25),
        px(plot_rect.origin.y.0 + plot_rect.size.height.0 * 0.5),
    );
    let p1 = LogicalPoint::new(
        px(plot_rect.origin.x.0 + plot_rect.size.width.0 * 0.75),
        px(plot_rect.origin.y.0 + plot_rect.size.height.0 * 0.4),
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: p0,
            button: PointerButton::Primary,
            modifiers: Modifiers::SHIFT,
        },
    );
    h.pump_frame(16.6);
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: p1,
            modifiers: Modifiers::SHIFT,
        },
    );
    h.pump_frame(16.6);
    h.headless.inject_input(
        h.win,
        InputKind::PointerUp {
            position: p1,
            button: PointerButton::Primary,
            modifiers: Modifiers::SHIFT,
        },
    );
    h.pump_until_idle(20);
    h.assert_rendered_text_integrity();
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(20);

    let scanner_btn = h
        .manager
        .stage()
        .pane_widget_ref::<PredictionMarketWidget>(&h.primary_pane)
        .expect("widget")
        .monitor_scanner_button();
    h.click_node(scanner_btn);
    h.pump_until_idle(20);
    {
        let w = h
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&h.primary_pane)
            .expect("widget");
        assert_eq!(
            w.active_tab_config().map(|c| c.mode),
            Some(WidgetMode::Scanner)
        );
    }

    let first_row2 = h
        .manager
        .stage()
        .pane_widget_ref::<PredictionMarketWidget>(&h.primary_pane)
        .expect("widget")
        .scanner_view()
        .and_then(|s| s.first_visible_row())
        .expect("first scanner row");
    h.click_node(first_row2);
    h.pump_until_idle(20);
    {
        let w = h
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&h.primary_pane)
            .expect("widget");
        assert_eq!(
            w.active_tab_config().map(|c| c.mode),
            Some(WidgetMode::Monitor)
        );
        assert_eq!(w.series_clones(), base_clones_before);
    }

    let pane_id = h.primary_pane.clone();
    let rejected_selections = [
        InstrumentSelection::new(ListingKey::new(
            VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
            SmolStr::new_static("BTCUSDT"),
        )),
        InstrumentSelection::new(ListingKey::new(
            VenueRoute::new_static(VenueId::Okx, OKX_SPOT),
            SmolStr::new_static("ETH-USDT"),
        )),
        InstrumentSelection::new(ListingKey::new(
            VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US),
            SmolStr::new_static("AAPL.US"),
        )),
        InstrumentSelection::new(ListingKey::new(
            VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP),
            SmolStr::new_static("BTC"),
        )),
    ];
    let accepted_selections = [
        InstrumentSelection::new(ListingKey::new(
            VenueRoute::new_static(VenueId::Kalshi, KALSHI_PREDICT),
            SmolStr::new_static("KXFED-25"),
        )),
        InstrumentSelection::new(ListingKey::new(
            VenueRoute::new_static(VenueId::Hyperliquid, "outcome-core"),
            SmolStr::new_static("hl-out-1"),
        )),
        InstrumentSelection::new(ListingKey::new(
            VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP),
            SmolStr::new_static("q:fed-cut"),
        )),
        InstrumentSelection::new(ListingKey::new(
            VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
            event.event_id,
        )),
    ];
    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("window");
        let theme = h.host.current_theme(reactive);
        let scope = reactive.create_scope(None);
        let root_node = window.root();
        let mut surface = {
            let mut ui = UiContext::new(window, theme.clone());
            WidgetSurface::mount(&mut ui, root_node)
        };
        let mut outbox = WidgetOutbox::default();
        let mut ctx = WidgetContext {
            ui: UiContext::new(window, theme),
            reactive,
            host: &h.host,
            scope,
            pane_id: pane_id.clone(),
            instance_id: WidgetInstanceId::next(),
            surface: &mut surface,
            outbox: &mut outbox,
            missing_tab_policy: FollowMissingTabPolicy::PreviewSlot,
            detach_sink: DetachDragSink::default(),
            visible: true,
            follow_group: Some(FollowGroup::GROUP_1),
        };
        let w = h
            .manager
            .stage_mut()
            .pane_widget_mut::<PredictionMarketWidget>(&pane_id)
            .expect("widget");
        for sel in rejected_selections {
            assert_eq!(
                w.on_follow_instrument(&sel, &mut ctx),
                FollowOutcome::RejectedIncompatible,
                "should reject {sel:?}"
            );
        }
        for sel in accepted_selections {
            assert_eq!(
                w.on_follow_instrument(&sel, &mut ctx),
                FollowOutcome::Accepted,
                "should accept {sel:?}"
            );
        }
    }
    h.pump_until_idle(20);
    let final_clones = h
        .manager
        .stage()
        .pane_widget_ref::<PredictionMarketWidget>(&h.primary_pane)
        .expect("widget")
        .series_clones();
    assert_eq!(final_clones, base_clones_before);
}

use std::{sync::Arc, time::Duration};

use data_core::time::UnixMillis;
use i18n::{locale::Locale, translate::Translate};
use kytrix_model::{
    calendar::{CalendarSourceTier, MarketCalendarState, test_default_calendar},
    domains::{
        LocalizedLabel, MarketIndexAssetClass, MarketIndexCategory, MarketIndexDefinition,
        MarketIndexIntradayPoint, MarketIndexIntradaySeries, MarketIndexQuote as WireQuote,
        MarketIndicesCatalog as WireCatalog,
    },
    memory::InMemoryKytrixHub,
};
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    event::{KeyCode, Modifiers},
    headless::HeadlessBackend,
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
};
use widget::{
    contract::Widget,
    headless::{
        assertions::{
            assert_contained_within, assert_contains_text, assert_no_visible_text_overlap,
            assert_non_zero_area, assert_not_blank, find_node_by_a11y, visible_texts,
        },
        harness::WidgetHarness,
    },
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION,
        WorkspaceEntry, WorkspaceId, WorkspaceLayout, WorkspacesDocument,
    },
    registry::WidgetRegistry,
};
use widget_market_indices::{
    clock::ManualIndicesClock,
    config::{CompareAxis, MarketIndicesConfig, MarketIndicesView},
    format::{format_open_gap, format_price, format_signed_change},
    model::{MarketIndexQuote, resolve_session_state},
    view::{common::ViewAction, inspector::InspectorPresentation},
    widget::MarketIndicesWidget,
};

use crate::fixtures::{
    default_now_ms, make_catalog, make_indices_harness, make_quote, make_selection_from_catalog,
    seed_hub, ts, wait_until_loaded, widget_mut, widget_ref,
};

fn card_visual_center(h: &WidgetHarness, card: ui::tree::NodeId) -> (f32, f32) {
    let win = h.window();
    let r = win.node_geometry(card).expect("card geom").world_rect;
    let m = win.node_motion(card);
    let tx = m.translate.x;
    let ty = m.translate.y;
    let (ptx, pty) = win
        .parent(card)
        .and_then(|p| win.visual_style(p))
        .map_or((0.0, 0.0), |v| {
            (v.transform.translate.x.0, v.transform.translate.y.0)
        });
    (
        r.origin.x.0 + tx + ptx + r.size.width.0 * 0.5,
        r.origin.y.0 + ty + pty + r.size.height.0 * 0.5,
    )
}

fn make_mixed_asset_catalog() -> WireCatalog {
    let categories = vec![
        MarketIndexCategory {
            code: SmolStr::new_static("us"),
            name: LocalizedLabel {
                en: SmolStr::new_static("US Equities"),
                zh: SmolStr::new_static("美股"),
            },
        },
        MarketIndexCategory {
            code: SmolStr::new_static("rates"),
            name: LocalizedLabel {
                en: SmolStr::new_static("Rates"),
                zh: SmolStr::new_static("利率"),
            },
        },
        MarketIndexCategory {
            code: SmolStr::new_static("fx"),
            name: LocalizedLabel {
                en: SmolStr::new_static("FX"),
                zh: SmolStr::new_static("外汇"),
            },
        },
    ];
    let mut indices = vec![
        MarketIndexDefinition {
            code: SmolStr::new_static("SPX"),
            category: SmolStr::new_static("us"),
            name: LocalizedLabel {
                en: SmolStr::new_static("S&P 500"),
                zh: SmolStr::new_static("标普500"),
            },
            asset_class: MarketIndexAssetClass::EquityIndex,
            price_decimals: 2,
            market_id: Some(SmolStr::new_static("XNYS")),
            currency: Some(SmolStr::new_static("USD")),
            featured: true,
        },
        MarketIndexDefinition {
            code: SmolStr::new_static("DE10Y"),
            category: SmolStr::new_static("rates"),
            name: LocalizedLabel {
                en: SmolStr::new_static("Germany 10Y"),
                zh: SmolStr::new_static("德债10年"),
            },
            asset_class: MarketIndexAssetClass::BondYield,
            price_decimals: 3,
            market_id: Some(SmolStr::new_static("XLON")),
            currency: Some(SmolStr::new_static("EUR")),
            featured: true,
        },
    ];
    for i in 0..6usize {
        indices.push(MarketIndexDefinition {
            code: format_smolstr!("EQ_{i}"),
            category: SmolStr::new_static("us"),
            name: LocalizedLabel {
                en: format_smolstr!("Equity {i}"),
                zh: format_smolstr!("股指 {i}"),
            },
            asset_class: MarketIndexAssetClass::EquityIndex,
            price_decimals: i as u8,
            market_id: Some(SmolStr::new_static("XNYS")),
            currency: Some(SmolStr::new_static("USD")),
            featured: false,
        });
    }
    WireCatalog {
        revision: 1,
        categories,
        indices,
    }
}

#[test]
fn probe_quota_limit_zero_and_pinned_first_with_selector_enforcement() {
    let now_ms = default_now_ms();
    let catalog = make_catalog(10);
    let sel = make_selection_from_catalog(&catalog, 5);

    let mut cfg_zero = MarketIndicesConfig::default();
    cfg_zero.set_selection(sel.clone());
    cfg_zero.pinned = vec![
        sel[2].topic.clone(),
        sel[3].topic.clone(),
        sel[4].topic.clone(),
    ];
    let hub_zero = seed_hub(catalog.clone(), 0, 5, 12, now_ms);
    let clock = Arc::new(ManualIndicesClock::new(now_ms));
    let mut h_zero = make_indices_harness(
        hub_zero,
        Arc::clone(&clock),
        cfg_zero,
        (960.0, 640.0),
        Some("acct_zero"),
        false,
    );
    h_zero.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).catalog_ref().is_some()
    });
    h_zero.pump_until_idle(40);
    assert!(widget_ref(&h_zero).view().quota_bar_visible());
    assert_eq!(widget_ref(&h_zero).engine().overflow_count(), 5);
    assert!(widget_ref(&h_zero).engine().active_topics().is_empty());

    let trim_btn = widget_ref(&h_zero).view().quota_trim_btn_node();
    h_zero.click_node(trim_btn);
    h_zero.pump_until_idle(40);
    assert_eq!(widget_ref(&h_zero).config_ref().selection().len(), 0);
    assert!(!widget_ref(&h_zero).view().quota_bar_visible());

    let mut cfg_two = MarketIndicesConfig::default();
    cfg_two.set_selection(sel.clone());
    cfg_two.pinned = vec![
        sel[2].topic.clone(),
        sel[3].topic.clone(),
        sel[4].topic.clone(),
    ];
    let hub_two = seed_hub(catalog, 2, 5, 12, now_ms);
    let mut h_two = make_indices_harness(
        hub_two,
        Arc::clone(&clock),
        cfg_two,
        (960.0, 640.0),
        Some("acct_two"),
        false,
    );
    wait_until_loaded(&mut h_two, 2);
    assert!(widget_ref(&h_two).view().quota_bar_visible());
    assert_eq!(widget_ref(&h_two).engine().overflow_count(), 3);
    let active = widget_ref(&h_two).engine().active_topics().clone();
    assert_eq!(active.len(), 2);
    assert!(active.contains(&sel[2].topic));
    assert!(active.contains(&sel[3].topic));

    let trim_btn2 = widget_ref(&h_two).view().quota_trim_btn_node();
    h_two.click_node(trim_btn2);
    h_two.pump_until_idle(40);
    assert_eq!(widget_ref(&h_two).config_ref().selection().len(), 2);
    assert_eq!(widget_ref(&h_two).engine().overflow_count(), 0);
    assert!(
        widget_ref(&h_two)
            .config_ref()
            .selection()
            .iter()
            .all(|s| s.topic == sel[2].topic || s.topic == sel[3].topic)
    );

    let add_btn = widget_ref(&h_two).view().add_btn_node();
    h_two.click_node(add_btn);
    h_two.pump_until_idle(40);
    assert!(widget_ref(&h_two).view().selector().is_open());

    let target_node =
        find_node_by_a11y(h_two.window(), accesskit::Role::ListBoxOption, "Index 0000")
            .expect("selector row for Index 0000");
    h_two.click(
        target_node.x + target_node.width * 0.5,
        target_node.y + target_node.height * 0.5,
    );
    h_two.pump_until_idle(40);

    h_two.click_text("Confirm");
    h_two.pump_until_idle(40);
    assert_eq!(widget_ref(&h_two).config_ref().selection().len(), 2);
}

#[test]
fn probe_compare_cap_mixed_bond_yield_crosshair_and_axis_switch() {
    let now_ms = default_now_ms();
    let catalog = make_mixed_asset_catalog();
    let sel = make_selection_from_catalog(&catalog, 8);
    let mut cfg = MarketIndicesConfig {
        view: MarketIndicesView::Compare,
        compare_topics: sel.iter().take(6).map(|s| s.topic.clone()).collect(),
        ..MarketIndicesConfig::default()
    };
    cfg.set_selection(sel.clone());

    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(crate::fixtures::entitled_session(16)));
    {
        let mut st = hub.state.write();
        st.market_indices_catalog = Ok(Some(catalog));
        st.index_quotes.insert(
            SmolStr::new_static("SPX"),
            WireQuote {
                code: SmolStr::new_static("SPX"),
                last_price: 5100.0,
                open_price: 5000.0,
                high_price: 5110.0,
                low_price: 4990.0,
                prev_close_price: 5000.0,
                change_pct: 2.0,
                is_trading: true,
                timestamp_ms: now_ms,
            },
        );
        st.index_intraday.insert(
            SmolStr::new_static("SPX"),
            MarketIndexIntradaySeries {
                code: SmolStr::new_static("SPX"),
                prev_close_price: 5000.0,
                is_previous_session: false,
                points: vec![
                    MarketIndexIntradayPoint {
                        timestamp_ms: ts(now_ms.as_i64() - 600_000),
                        price: 5025.0,
                    },
                    MarketIndexIntradayPoint {
                        timestamp_ms: now_ms,
                        price: 5100.0,
                    },
                ],
            },
        );
        st.index_quotes.insert(
            SmolStr::new_static("DE10Y"),
            WireQuote {
                code: SmolStr::new_static("DE10Y"),
                last_price: -0.45,
                open_price: -0.48,
                high_price: -0.40,
                low_price: -0.52,
                prev_close_price: -0.50,
                change_pct: 10.0,
                is_trading: true,
                timestamp_ms: now_ms,
            },
        );
        st.index_intraday.insert(
            SmolStr::new_static("DE10Y"),
            MarketIndexIntradaySeries {
                code: SmolStr::new_static("DE10Y"),
                prev_close_price: -0.50,
                is_previous_session: false,
                points: vec![
                    MarketIndexIntradayPoint {
                        timestamp_ms: ts(now_ms.as_i64() - 600_000),
                        price: -0.48,
                    },
                    MarketIndexIntradayPoint {
                        timestamp_ms: now_ms,
                        price: -0.45,
                    },
                ],
            },
        );
        for i in 0..6usize {
            let code = format_smolstr!("EQ_{i}");
            st.index_quotes
                .insert(code.clone(), make_quote(code.as_str(), i, 1, now_ms));
            st.index_intraday.insert(
                code.clone(),
                crate::fixtures::make_intraday_series(code.as_str(), i, 6, now_ms),
            );
        }
    }

    let clock = Arc::new(ManualIndicesClock::new(now_ms));
    let mut h = make_indices_harness(hub, clock, cfg, (1100.0, 720.0), Some("acct_cmp"), false);
    wait_until_loaded(&mut h, 6);

    assert!(widget_ref(&h).engine().compare().has_bond_yield);
    assert_eq!(widget_ref(&h).engine().compare().series.len(), 6);
    assert!((widget_ref(&h).engine().compare().series[0].last_norm_value - 2.0).abs() < 1e-6);
    assert!((widget_ref(&h).engine().compare().series[1].last_norm_value - 5.0).abs() < 1e-6);
    assert_contains_text(h.window(), "+5.0 bps");
    assert_contains_text(h.window(), "+2.00%");

    let toasts_before = h.spy.toasts().len();
    widget_mut(&mut h)
        .view()
        .actions_queue()
        .borrow_mut()
        .push(ViewAction::ToggleCompare(sel[6].topic.clone()));
    h.pump_until_idle(40);
    assert_eq!(widget_ref(&h).config_ref().compare_topics.len(), 6);
    assert_eq!(h.spy.toasts().len(), toasts_before + 1);

    widget_mut(&mut h)
        .view_mut()
        .compare_mut()
        .set_crosshair_frac_for_test(Some(0.37));
    h.pump_until_idle(40);
    assert_no_visible_text_overlap(h.window());

    widget_mut(&mut h)
        .view()
        .actions_queue()
        .borrow_mut()
        .push(ViewAction::SetCompareAxis(CompareAxis::SessionProgress));
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).config_ref().compare_axis,
        CompareAxis::SessionProgress
    );
    let after_axis_texts = visible_texts(h.window());
    assert!(
        after_axis_texts.iter().any(|t| t == "37%"),
        "expected crosshair tooltip title to update to \"37%\" on axis switch, got: {after_axis_texts:?}"
    );
    assert_no_visible_text_overlap(h.window());
}

#[test]
fn probe_adaptive_inspector_800px_boundary_nav_escape_focus_and_hover_card() {
    let now_ms = default_now_ms();
    let catalog = make_catalog(8);
    let sel = make_selection_from_catalog(&catalog, 4);
    let mut cfg = MarketIndicesConfig::default();
    cfg.set_selection(sel);
    let hub = seed_hub(catalog, 8, 4, 12, now_ms);
    let clock = Arc::new(ManualIndicesClock::new(now_ms));

    let mut h_modal = make_indices_harness(
        Arc::clone(&hub),
        Arc::clone(&clock),
        cfg.clone(),
        (799.0, 640.0),
        Some("acct_799"),
        false,
    );
    wait_until_loaded(&mut h_modal, 4);

    let card0 = widget_ref(&h_modal)
        .view()
        .grid()
        .card_slot_root(0)
        .expect("card 0");
    let (c0x, c0y) = card_visual_center(&h_modal, card0);
    h_modal.click(c0x, c0y);
    h_modal.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h_modal).view().inspector().presentation(),
        InspectorPresentation::Modal
    );
    assert!(!widget_ref(&h_modal).view().hover_card_visible());

    h_modal.key_tap(KeyCode::Escape, Modifiers::empty());
    h_modal.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h_modal).view().inspector().presentation(),
        InspectorPresentation::Closed
    );
    assert_eq!(h_modal.window().focused_node(), Some(card0));

    h_modal.hover(c0x, c0y);
    h_modal.pump_frame(220.0);
    h_modal.pump_frame(16.6);
    assert!(widget_ref(&h_modal).view().hover_card_visible());

    let mut h_dock = make_indices_harness(hub, clock, cfg, (800.0, 640.0), Some("acct_800"), false);
    wait_until_loaded(&mut h_dock, 4);
    let dock_card0 = widget_ref(&h_dock)
        .view()
        .grid()
        .card_slot_root(0)
        .expect("dock card 0");
    let (dc0x, dc0y) = card_visual_center(&h_dock, dock_card0);
    let first_topic = widget_ref(&h_dock)
        .view()
        .grid()
        .card_slot_topic(0)
        .cloned()
        .expect("topic 0");
    h_dock.click(dc0x, dc0y);
    h_dock.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h_dock).view().inspector().presentation(),
        InspectorPresentation::Docked
    );
    assert_eq!(widget_ref(&h_dock).selected_topic(), Some(&first_topic));

    h_dock.key_tap(KeyCode::ArrowDown, Modifiers::empty());
    h_dock.pump_until_idle(40);
    let second_topic = widget_ref(&h_dock).selected_topic().cloned();
    assert_ne!(second_topic.as_ref(), Some(&first_topic));

    h_dock.key_tap(KeyCode::ArrowUp, Modifiers::empty());
    h_dock.pump_until_idle(40);
    assert_eq!(widget_ref(&h_dock).selected_topic(), Some(&first_topic));

    h_dock.key_tap(KeyCode::Escape, Modifiers::empty());
    h_dock.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h_dock).view().inspector().presentation(),
        InspectorPresentation::Closed
    );
    assert_eq!(h_dock.window().focused_node(), Some(dock_card0));

    h_dock.hover(dc0x, dc0y);
    h_dock.pump_frame(220.0);
    h_dock.pump_frame(16.6);
    assert!(widget_ref(&h_dock).view().hover_card_visible());

    let toggle_btn = widget_ref(&h_dock).view().inspector_toggle_btn_node();
    h_dock.click_node(toggle_btn);
    h_dock.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h_dock).view().inspector().presentation(),
        InspectorPresentation::Docked
    );
    let opened_topic = widget_ref(&h_dock).selected_topic().cloned();
    h_dock.key_tap(KeyCode::ArrowDown, Modifiers::empty());
    h_dock.pump_until_idle(40);
    assert_ne!(
        widget_ref(&h_dock).selected_topic(),
        opened_topic.as_ref(),
        "ArrowDown must step docked inspector even when opened from header toggle"
    );
    h_dock.key_tap(KeyCode::Escape, Modifiers::empty());
    h_dock.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h_dock).view().inspector().presentation(),
        InspectorPresentation::Closed,
        "Escape must close docked inspector even when opened from header toggle"
    );
}

#[test]
fn probe_negative_bond_yield_decimals_and_calendar_overrides() {
    let q = MarketIndexQuote {
        last_price: -0.45,
        open_price: -0.48,
        high_price: -0.40,
        low_price: -0.52,
        prev_close_price: -0.50,
        change_pct: 10.0,
        is_trading: true,
        timestamp: ts(1_700_000_000_000),
    };
    assert_eq!(
        format_price(q.last_price, MarketIndexAssetClass::BondYield, 2),
        "-0.45%"
    );
    assert_eq!(
        format_signed_change(q, MarketIndexAssetClass::BondYield, 2),
        "+5.0 bps"
    );
    assert_eq!(
        format_open_gap(q, MarketIndexAssetClass::BondYield, 2),
        "+2.0 bps"
    );

    let expected = [
        (0, "1"),
        (1, "1.2"),
        (2, "1.23"),
        (3, "1.235"),
        (4, "1.2346"),
        (5, "1.23457"),
        (6, "1.234568"),
    ];
    for (dec, exp) in expected {
        assert_eq!(
            format_price(1.2345678, MarketIndexAssetClass::EquityIndex, dec),
            exp
        );
    }

    let cal = test_default_calendar();
    let early_close_ms = UnixMillis::new(1_798_120_800_000).expect("2026-12-24");
    let holiday_ms = UnixMillis::new(1_798_207_200_000).expect("2026-12-25");

    let ec_state = resolve_session_state(Some(&cal), Some("XNYS"), Some(true), early_close_ms);
    assert!(ec_state.has_calendar);
    assert_eq!(
        ec_state.override_kind,
        Some(kytrix_model::calendar::DayOverrideKind::EarlyClose)
    );

    let hol_state = resolve_session_state(Some(&cal), Some("XNYS"), Some(false), holiday_ms);
    assert!(hol_state.has_calendar);
    assert_eq!(
        hol_state.override_kind,
        Some(kytrix_model::calendar::DayOverrideKind::Holiday)
    );

    let tr = Translate::new(i18n_locales::catalog::embedded(), Locale::En);
    let mut cfg = MarketIndicesConfig::default();
    let cat = make_mixed_asset_catalog();
    let sel = make_selection_from_catalog(&cat, 2);
    cfg.set_selection(sel);
    let hub = seed_hub(cat, 8, 2, 6, holiday_ms);
    hub.set_market_calendar(MarketCalendarState {
        calendar: cal,
        generation: 1,
        source_tier: CalendarSourceTier::EmbeddedBaseline,
        syncing: false,
        last_synced_at_ms: None,
        last_error: None,
    });
    let clock = Arc::new(ManualIndicesClock::new(holiday_ms));
    let mut h = make_indices_harness(hub, clock, cfg, (960.0, 640.0), Some("acct_cal"), true);
    wait_until_loaded(&mut h, 2);
    assert_contains_text(
        h.window(),
        tr.text("widget.market_indices.session_override.holiday")
            .as_str(),
    );
    let _ = UtcOffset::UTC;
}

#[test]
fn probe_dpi_scales_and_narrow_ultrawide_layout_bounds() {
    let now_ms = default_now_ms();
    let catalog = make_catalog(12);
    let sel = make_selection_from_catalog(&catalog, 8);
    let mut cfg = MarketIndicesConfig {
        compare_topics: sel.iter().take(4).map(|s| s.topic.clone()).collect(),
        ..MarketIndicesConfig::default()
    };
    cfg.set_selection(sel);
    let hub = seed_hub(catalog, 12, 8, 12, now_ms);
    let clock = Arc::new(ManualIndicesClock::new(now_ms));

    for scale in [1.0_f32, 1.5_f32, 2.0_f32] {
        for &(w, h_px) in &[(360.0_f32, 640.0_f32), (1440.0_f32, 800.0_f32)] {
            let mut registry = WidgetRegistry::new();
            registry
                .register_widget::<MarketIndicesWidget>()
                .expect("reg");
            let pane_id = PaneId::generate();
            let pane = PaneSpec {
                id: pane_id,
                content: PaneContentSpec::Widget {
                    widget_id: SmolStr::new(MarketIndicesWidget::DESCRIPTOR.id.as_str()),
                    config: Some(VersionedWidgetConfig::encode(&cfg).expect("enc")),
                },
                follow_group: None,
            };
            let ws_id = WorkspaceId::generate();
            let doc = WorkspacesDocument {
                schema_version: WORKSPACES_SCHEMA_VERSION,
                active: Some(ws_id.clone()),
                entries: vec![WorkspaceEntry {
                    id: ws_id,
                    name: SmolStr::new_static("ScaleTest"),
                    layout: WorkspaceLayout::Pane { pane },
                }],
                widget_defaults: Default::default(),
            };
            let hub_c = Arc::clone(&hub);
            let clk_c = Arc::clone(&clock);
            let mut h = WidgetHarness::for_workspace(
                i18n_locales::catalog::embedded(),
                registry,
                doc,
                LogicalSize::new(px(w), px(h_px)),
                HeadlessBackend::Auto,
                move |_, services, host| {
                    host.account.set(Some(SmolStr::new_static("acct_scale")));
                    services.insert::<dyn kytrix_model::ports::KytrixDataSource>(hub_c);
                    services.insert::<dyn widget_market_indices::clock::MarketIndicesClock>(clk_c);
                },
            );
            h.headless.resize_window(
                h.win,
                LogicalSize::new(px(w), px(h_px)),
                ScaleFactor::new(scale),
            );
            wait_until_loaded(&mut h, 8);

            let header_slot = h
                .manager
                .stage()
                .pane_chrome_nodes(&h.primary_pane)
                .expect("chrome")
                .header_slot;
            for &tab_node in widget_ref(&h).view().header_tabs().tabs() {
                assert_non_zero_area(h.window(), tab_node);
                assert_contained_within(h.window(), tab_node, header_slot, 1.5);
            }

            for view in MarketIndicesView::ALL {
                widget_mut(&mut h)
                    .view()
                    .actions_queue()
                    .borrow_mut()
                    .push(ViewAction::SwitchView(view));
                h.pump_until_idle(40);
                let img = h.readback();
                assert_not_blank(&img);
                assert_no_visible_text_overlap(h.window());
            }
        }
    }
}

#[test]
fn probe_context_menu_actions_across_all_four_views() {
    let now_ms = default_now_ms();
    let catalog = make_catalog(10);
    let sel = make_selection_from_catalog(&catalog, 4);
    let mut cfg = MarketIndicesConfig {
        compare_topics: vec![sel[0].topic.clone()],
        ..MarketIndicesConfig::default()
    };
    cfg.set_selection(sel.clone());
    let hub = seed_hub(catalog, 10, 4, 12, now_ms);
    let clock = Arc::new(ManualIndicesClock::new(now_ms));

    let mut h = make_indices_harness(hub, clock, cfg, (1040.0, 720.0), Some("acct_ctx"), false);
    wait_until_loaded(&mut h, 4);

    let t0 = sel[0].topic.clone();
    let t1 = sel[1].topic.clone();
    let t2 = sel[2].topic.clone();
    let t3 = sel[3].topic.clone();

    let pos = LogicalPoint::new(px(160.0), px(160.0));
    widget_mut(&mut h)
        .view()
        .actions_queue()
        .borrow_mut()
        .push(ViewAction::OpenContextMenu {
            topic: t0.clone(),
            pos,
        });
    h.pump_until_idle(40);
    h.click_text("Inspect details");
    h.pump_until_idle(40);
    assert_eq!(widget_ref(&h).selected_topic(), Some(&t0));
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);

    widget_mut(&mut h)
        .view()
        .actions_queue()
        .borrow_mut()
        .push(ViewAction::SwitchView(MarketIndicesView::Table));
    h.pump_until_idle(40);
    widget_mut(&mut h)
        .view()
        .actions_queue()
        .borrow_mut()
        .push(ViewAction::OpenContextMenu {
            topic: t1.clone(),
            pos,
        });
    h.pump_until_idle(40);
    h.click_text("Add to compare");
    h.pump_until_idle(40);
    assert!(widget_ref(&h).config_ref().compare_topics.contains(&t1));

    widget_mut(&mut h)
        .view()
        .actions_queue()
        .borrow_mut()
        .push(ViewAction::SwitchView(MarketIndicesView::Heatmap));
    h.pump_until_idle(40);
    widget_mut(&mut h)
        .view()
        .actions_queue()
        .borrow_mut()
        .push(ViewAction::OpenContextMenu {
            topic: t2.clone(),
            pos,
        });
    h.pump_until_idle(40);
    h.click_text("Pin to top");
    h.pump_until_idle(40);
    assert!(widget_ref(&h).config_ref().is_pinned(&t2));

    widget_mut(&mut h)
        .view()
        .actions_queue()
        .borrow_mut()
        .push(ViewAction::OpenContextMenu {
            topic: t2.clone(),
            pos,
        });
    h.pump_until_idle(40);
    h.click_text("Unpin");
    h.pump_until_idle(40);
    assert!(!widget_ref(&h).config_ref().is_pinned(&t2));

    widget_mut(&mut h)
        .view()
        .actions_queue()
        .borrow_mut()
        .push(ViewAction::SwitchView(MarketIndicesView::Compare));
    h.pump_until_idle(40);
    widget_mut(&mut h)
        .view()
        .actions_queue()
        .borrow_mut()
        .push(ViewAction::OpenContextMenu {
            topic: t3.clone(),
            pos,
        });
    h.pump_until_idle(40);
    h.click_text("Copy code");
    h.pump_until_idle(40);
    assert_eq!(
        h.spy.clipboard().last().map(|s| s.as_str()),
        Some(t3.code())
    );

    widget_mut(&mut h)
        .view()
        .actions_queue()
        .borrow_mut()
        .push(ViewAction::OpenContextMenu {
            topic: t3.clone(),
            pos,
        });
    h.pump_until_idle(40);
    h.click_text("Remove index");
    h.pump_until_idle(40);
    assert!(
        !widget_ref(&h)
            .config_ref()
            .selection()
            .iter()
            .any(|s| s.topic == t3)
    );
}

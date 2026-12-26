use std::{sync::Arc, time::Duration};

use kytrix_model::{
    domains::{
        MarketIndexAssetClass, MarketIndexIntradayPoint, MarketIndexIntradaySeries,
        MarketIndicesCatalog,
    },
    memory::InMemoryKytrixHub,
};
use smol_str::SmolStr;
use ui::{
    chart::ChartLayer,
    event::Modifiers,
    math::{LogicalSize, ScaleFactor, px},
};
use widget::headless::assertions::assert_contains_text;
use widget_market_indices::{
    clock::ManualMarketIndicesClock,
    config::{MarketIndicesConfig, MarketIndicesView},
    view::{
        grid::{CARD_HEIGHT_PX, solve_grid_columns},
        table::TableViewDom,
        text_sync::{effective_height, same_tabular_width_shape},
    },
};

use crate::fixtures::{
    DEFAULT_NOW_MS, assert_no_overlap, build_custom_calendar_state, cat, def, entitled_session,
    find_visible_node_by_a11y_in, find_visible_text_in, is_descendant, large_catalog, make_harness,
    make_intraday, make_quote, sample_catalog, selection_from_catalog, switch_view, ts,
    wait_catalog_ready, wait_quote_ready, widget_ref,
};

#[test]
fn probe_1_grid_proportional_font_and_non_uniform_card_recycling() {
    let mut indices = Vec::new();
    for i in 0..8 {
        let code = format!("RT{i:02}");
        indices.push(def(
            &code,
            "rates",
            &format!("Bond Yield {i:02}"),
            &format!("国债{i:02}"),
            MarketIndexAssetClass::BondYield,
            3,
            Some("XCME"),
            Some("USD"),
            i < 2,
        ));
    }
    for i in 0..8 {
        let code = format!("EQ{i:02}");
        indices.push(def(
            &code,
            "equities",
            &format!("Equity Index {i:02}"),
            &format!("股指{i:02}"),
            MarketIndexAssetClass::EquityIndex,
            2,
            Some("XNYS"),
            Some("USD"),
            false,
        ));
    }
    for i in 0..8 {
        let code = format!("SM{i:02}");
        indices.push(def(
            &code,
            "small",
            &format!("Small Index {i:02}"),
            &format!("小盘{i:02}"),
            MarketIndexAssetClass::EquityIndex,
            2,
            Some("XNYS"),
            Some("USD"),
            false,
        ));
    }

    let custom_cat = MarketIndicesCatalog {
        revision: 1,
        categories: vec![
            cat("rates", "Rates", "利率"),
            cat("equities", "Equities", "股票"),
            cat("small", "Small Cap", "小盘"),
        ],
        indices: indices.clone(),
    };

    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session(64)));
    hub.set_market_calendar(build_custom_calendar_state(2, false));
    hub.state.write().market_indices_catalog = Ok(Some(custom_cat.clone()));

    for i in 0..8 {
        let code = format!("RT{i:02}");
        hub.publish_market_index_quote(make_quote(&code, 4.102, 4.000, true, DEFAULT_NOW_MS));
        hub.publish_market_index_intraday(make_intraday(
            &code,
            4.000,
            DEFAULT_NOW_MS - 1_200_000,
            12,
            2.55,
            false,
        ));
    }
    for i in 0..8 {
        let code = format!("EQ{i:02}");
        hub.publish_market_index_quote(make_quote(&code, 15000.00, 14000.00, true, DEFAULT_NOW_MS));
        hub.publish_market_index_intraday(make_intraday(
            &code,
            14000.00,
            DEFAULT_NOW_MS - 1_200_000,
            12,
            7.14,
            false,
        ));
    }
    for i in 0..8 {
        let code = format!("SM{i:02}");
        hub.publish_market_index_quote(make_quote(&code, 100.02, 100.00, true, DEFAULT_NOW_MS));
        hub.publish_market_index_intraday(make_intraday(
            &code,
            100.00,
            DEFAULT_NOW_MS - 1_200_000,
            12,
            0.02,
            false,
        ));
    }

    assert!(!same_tabular_width_shape("+10.2 bps", "+1,000.00"));
    assert!(!same_tabular_width_shape("+1,000.00", "+0.02"));

    let cfg = MarketIndicesConfig {
        selection: selection_from_catalog(&custom_cat, 24),
        view: MarketIndicesView::Grid,
        group_by_category: true,
        ..MarketIndicesConfig::default()
    };
    let clock = Arc::new(ManualMarketIndicesClock::from_i64(DEFAULT_NOW_MS));
    let (mut h, pane_id) =
        make_harness(Arc::clone(&hub), clock, cfg, (720.0, 420.0), Some("acct_1"));
    wait_catalog_ready(&mut h, &pane_id);
    wait_quote_ready(&mut h, &pane_id, "RT00");

    let assert_cards_clean = |harness: &widget::headless::harness::WidgetHarness,
                              expected_delta: &str| {
        let vp = widget_ref(harness, &pane_id).root_view().grid().viewport();
        let nodes = harness.dom_nodes();
        let mut matched = 0usize;
        for card_btn in nodes.iter().filter(|n| {
            n.visible
                && n.width > 120.0
                && n.height >= CARD_HEIGHT_PX - 2.0
                && is_descendant(harness.window(), n.id, vp)
                && n.a11y_role == Some(accesskit::Role::Button)
        }) {
            let texts: Vec<_> = nodes
                .iter()
                .filter(|n| n.visible && is_descendant(harness.window(), n.id, card_btn.id))
                .filter(|n| n.text.as_deref().is_some_and(|t| !t.is_empty()))
                .collect();
            let Some(delta_n) = texts
                .iter()
                .find(|n| n.text.as_deref() == Some(expected_delta))
            else {
                continue;
            };
            let pct_n = texts
                .iter()
                .find(|n| {
                    n.text.as_deref().is_some_and(|t| {
                        (t.starts_with('+') || t.starts_with('-')) && t.ends_with('%')
                    })
                })
                .expect("pct node");
            let price_n = texts
                .iter()
                .find(|n| {
                    n.id != pct_n.id
                        && n.id != delta_n.id
                        && n.y >= pct_n.y - 2.0
                        && n.y <= delta_n.y + delta_n.height + 2.0
                })
                .expect("price node");
            assert!(
                delta_n.width >= 26.0,
                "delta clipped: {expected_delta} width={}",
                delta_n.width
            );
            assert!(
                price_n.width >= 36.0,
                "price squeezed: {:?} width={}",
                price_n.text,
                price_n.width
            );
            assert!(
                price_n.x + price_n.width <= delta_n.x + 0.5,
                "price overlapped delta: price=({},{}) delta=({},{})",
                price_n.x,
                price_n.width,
                delta_n.x,
                delta_n.width
            );
            assert!(
                price_n.x + price_n.width <= pct_n.x + 0.5,
                "price overlapped pct"
            );
            assert!(
                ((pct_n.x + pct_n.width) - (delta_n.x + delta_n.width)).abs() <= 1.0,
                "right align mismatch for {expected_delta}"
            );
            matched += 1;
        }
        assert!(
            matched >= 2,
            "expected >=2 cards with {expected_delta}, got {matched}"
        );
        assert_no_overlap(harness);
    };

    assert_cards_clean(&h, "+10.2 bps");

    let vp_r = h.rect_of(widget_ref(&h, &pane_id).root_view().grid().viewport());
    let cx = vp_r.origin.x.value() + vp_r.size.width.value() * 0.5;
    let cy = vp_r.origin.y.value() + vp_r.size.height.value() * 0.5;
    for _ in 0..3 {
        h.wheel_px(cx, cy, 0.0, 140.0, Modifiers::empty());
    }
    h.pump_until_idle(60);
    assert_cards_clean(&h, "+1,000.00");

    for _ in 0..5 {
        h.wheel_px(cx, cy, 0.0, 140.0, Modifiers::empty());
    }
    h.pump_until_idle(60);
    assert_cards_clean(&h, "+0.02");

    for _ in 0..8 {
        h.wheel_px(cx, cy, 0.0, -140.0, Modifiers::empty());
    }
    h.pump_until_idle(60);
    assert_cards_clean(&h, "+10.2 bps");

    for _ in 0..8 {
        h.wheel_px(cx, cy, 0.0, 140.0, Modifiers::empty());
    }
    h.pump_until_idle(60);
    assert_cards_clean(&h, "+0.02");

    for i in 0..8 {
        let code = format!("SM{i:02}");
        hub.publish_market_index_quote(make_quote(
            &code,
            99.98,
            100.00,
            true,
            DEFAULT_NOW_MS + 1000,
        ));
    }
    h.pump_until(Duration::from_secs(2), |harness| {
        widget_ref(harness, &pane_id)
            .engine()
            .topic_by_code("SM00")
            .and_then(|t| t.quote)
            .is_some_and(|q| (q.last_price - 99.98).abs() < 1e-6)
    });
    h.pump_until_idle(40);
    assert_cards_clean(&h, "-0.02");

    for i in 0..8 {
        let code = format!("SM{i:02}");
        hub.publish_market_index_quote(make_quote(
            &code,
            100.02,
            100.00,
            true,
            DEFAULT_NOW_MS + 2000,
        ));
    }
    h.pump_until(Duration::from_secs(2), |harness| {
        widget_ref(harness, &pane_id)
            .engine()
            .topic_by_code("SM00")
            .and_then(|t| t.quote)
            .is_some_and(|q| (q.last_price - 100.02).abs() < 1e-6)
    });
    h.pump_until_idle(40);
    assert_cards_clean(&h, "+0.02");

    for i in 0..8 {
        let code = format!("SM{i:02}");
        hub.publish_market_index_quote(make_quote(
            &code,
            0.00,
            100.00,
            true,
            DEFAULT_NOW_MS + 3000,
        ));
    }
    h.pump_until(Duration::from_secs(2), |harness| {
        widget_ref(harness, &pane_id)
            .engine()
            .topic_by_code("SM00")
            .and_then(|t| t.quote)
            .is_some_and(|q| (q.last_price - 0.00).abs() < 1e-6)
    });
    h.pump_until_idle(40);
    assert_cards_clean(&h, "-100.00");

    for i in 0..8 {
        let code = format!("SM{i:02}");
        hub.publish_market_index_quote(make_quote(
            &code,
            200.00,
            100.00,
            true,
            DEFAULT_NOW_MS + 4000,
        ));
    }
    h.pump_until(Duration::from_secs(2), |harness| {
        widget_ref(harness, &pane_id)
            .engine()
            .topic_by_code("SM00")
            .and_then(|t| t.quote)
            .is_some_and(|q| (q.last_price - 200.00).abs() < 1e-6)
    });
    h.pump_until_idle(40);
    assert_cards_clean(&h, "+100.00");
}

#[test]
fn probe_2_grid_nonzero_scroll_maximize_restore_narrow_and_ultrawide() {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session(256)));
    hub.set_market_calendar(build_custom_calendar_state(2, false));
    let cat = large_catalog(64);
    hub.state.write().market_indices_catalog = Ok(Some(cat.clone()));
    for (i, d) in cat.indices.iter().enumerate() {
        let base = 1000.0 + i as f64 * 10.0;
        let last = base * 1.015;
        hub.publish_market_index_quote(make_quote(&d.code, last, base, true, DEFAULT_NOW_MS));
        hub.publish_market_index_intraday(make_intraday(
            &d.code,
            base,
            DEFAULT_NOW_MS - 3_600_000,
            24,
            1.5,
            false,
        ));
    }

    let cfg = MarketIndicesConfig {
        selection: selection_from_catalog(&cat, 64),
        view: MarketIndicesView::Grid,
        group_by_category: true,
        ..MarketIndicesConfig::default()
    };
    let clock = Arc::new(ManualMarketIndicesClock::from_i64(DEFAULT_NOW_MS));
    let (mut h, pane_id) = make_harness(hub, clock, cfg, (920.0, 640.0), Some("acct_1"));
    wait_catalog_ready(&mut h, &pane_id);
    wait_quote_ready(&mut h, &pane_id, "IDX0000");

    let assert_frame_clean = |harness: &widget::headless::harness::WidgetHarness,
                              check_scroll_sync: bool,
                              label: &str| {
        let root_view = widget_ref(harness, &pane_id).root_view();
        let grid = root_view.grid();
        if check_scroll_sync {
            assert!(
                root_view.grid_scroll_px() <= grid.max_scroll_px() + 0.5,
                "{label}: scroll_px {} > max_scroll_px {}",
                root_view.grid_scroll_px(),
                grid.max_scroll_px()
            );
        }
        let vp = grid.viewport();
        let vp_r = harness.rect_of(vp);
        let nodes = harness.dom_nodes();
        let card_rects: Vec<_> = nodes
            .iter()
            .filter(|n| {
                n.visible
                    && n.width > 80.0
                    && (n.height - CARD_HEIGHT_PX).abs() <= 2.0
                    && is_descendant(harness.window(), n.id, vp)
                    && n.a11y_role == Some(accesskit::Role::Button)
            })
            .map(|n| (n.x, n.y, n.x + n.width, n.y + n.height))
            .collect();
        assert!(!card_rects.is_empty(), "{label}: no visible cards");
        for (i, &(ax0, ay0, ax1, ay1)) in card_rects.iter().enumerate() {
            assert!(
                ax0 >= vp_r.origin.x.value() - 0.5
                    && ax1 <= vp_r.origin.x.value() + vp_r.size.width.value() + 0.5,
                "{label}: card {i} outside viewport"
            );
            for (j, &(bx0, by0, bx1, by1)) in card_rects.iter().enumerate().skip(i + 1) {
                let ox = ax0.max(bx0) < ax1.min(bx1) - 0.5;
                let oy = ay0.max(by0) < ay1.min(by1) - 0.5;
                assert!(
                    !(ox && oy),
                    "{label}: card overlap {i}=({ax0},{ay0},{ax1},{ay1}) {j}=({bx0},{by0},{bx1},{by1})"
                );
            }
        }
        let chart = harness
            .window()
            .chart_content(grid.grid_chart_node())
            .expect("grid chart content");
        let vp_origin_x = vp_r.origin.x.value();
        let vp_origin_y = vp_r.origin.y.value();
        let mut spark_lines = 0usize;
        for layer in &chart.layers {
            if let ChartLayer::Polyline(poly) = layer
                && poly.dash.is_none()
                && !poly.points.is_empty()
            {
                let mut min_x = f32::INFINITY;
                let mut max_x = f32::NEG_INFINITY;
                let mut min_y = f32::INFINITY;
                let mut max_y = f32::NEG_INFINITY;
                for pt in &poly.points {
                    let sx = vp_origin_x + pt.x.0;
                    let sy = vp_origin_y + pt.y.0;
                    min_x = min_x.min(sx);
                    max_x = max_x.max(sx);
                    min_y = min_y.min(sy);
                    max_y = max_y.max(sy);
                }
                let inside_some_card = card_rects.iter().any(|&(cx0, cy0, cx1, cy1)| {
                    min_x >= cx0 - 0.5
                        && max_x <= cx1 + 0.5
                        && min_y >= cy0 - 0.5
                        && max_y <= cy1 + 0.5
                });
                assert!(
                    inside_some_card,
                    "{label}: orphan sparkline ({min_x}..{max_x}, {min_y}..{max_y})"
                );
                spark_lines += 1;
            }
        }
        assert_eq!(
            spark_lines,
            card_rects.len(),
            "{label}: spark count != card count"
        );
        assert_no_overlap(harness);
    };

    let vp_r = h.rect_of(widget_ref(&h, &pane_id).root_view().grid().viewport());
    for _ in 0..8 {
        h.wheel_px(
            vp_r.origin.x.value() + 200.0,
            vp_r.origin.y.value() + 200.0,
            0.0,
            180.0,
            Modifiers::empty(),
        );
    }
    h.pump_until_idle(60);
    assert!(widget_ref(&h, &pane_id).root_view().grid_scroll_px() > 100.0);

    let slots_before_max = widget_ref(&h, &pane_id)
        .root_view()
        .grid()
        .mounted_card_slots();
    h.headless.resize_window(
        h.win,
        LogicalSize::new(px(1920.0), px(1080.0)),
        ScaleFactor::ONE,
    );
    h.pump_frame(16.6);
    assert_frame_clean(&h, false, "nonzero_scroll_920_to_1920_frame1");
    h.pump_until_idle(80);
    let slots_after_max = widget_ref(&h, &pane_id)
        .root_view()
        .grid()
        .mounted_card_slots();
    assert!(
        slots_after_max > slots_before_max,
        "expected slot pool growth: before={slots_before_max} after={slots_after_max}"
    );
    assert_frame_clean(&h, true, "nonzero_scroll_920_to_1920_idle");

    let vp_r2 = h.rect_of(widget_ref(&h, &pane_id).root_view().grid().viewport());
    for _ in 0..4 {
        h.wheel_px(
            vp_r2.origin.x.value() + 200.0,
            vp_r2.origin.y.value() + 200.0,
            0.0,
            150.0,
            Modifiers::empty(),
        );
    }
    h.pump_until_idle(60);
    assert!(widget_ref(&h, &pane_id).root_view().grid_scroll_px() > 50.0);

    h.headless.resize_window(
        h.win,
        LogicalSize::new(px(920.0), px(640.0)),
        ScaleFactor::ONE,
    );
    h.pump_frame(16.6);
    assert_frame_clean(&h, false, "nonzero_scroll_1920_to_920_frame1");
    h.pump_until_idle(80);
    assert_frame_clean(&h, true, "nonzero_scroll_1920_to_920_idle");

    h.resize(3840.0, 1080.0);
    h.pump_until_idle(80);
    assert_frame_clean(&h, true, "ultrawide_3840");
    let (_, uw_card_w) = solve_grid_columns(3824.0, 0);
    assert!(uw_card_w <= 260.5);

    h.resize(160.0, 480.0);
    h.pump_until_idle(80);
    assert_frame_clean(&h, true, "extreme_narrow_160");
}

#[test]
fn probe_3_table_175x_dpi_and_runtime_dpi_switch_with_active_hover() {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session(64)));
    hub.set_market_calendar(build_custom_calendar_state(2, false));
    let mut categories = Vec::new();
    let mut indices = Vec::new();
    for c in 0..8 {
        let cat_code = format!("cat{c}");
        categories.push(cat(
            &cat_code,
            &format!("Category {c}"),
            &format!("分类{c}"),
        ));
        for j in 0..2 {
            let code = format!("C{c}I{j}");
            indices.push(def(
                &code,
                &cat_code,
                &format!("Index {c}-{j}"),
                &format!("指数{c}-{j}"),
                MarketIndexAssetClass::EquityIndex,
                2,
                Some("XNYS"),
                Some("USD"),
                c == 0,
            ));
        }
    }
    let cat = MarketIndicesCatalog {
        revision: 1,
        categories,
        indices,
    };
    hub.state.write().market_indices_catalog = Ok(Some(cat.clone()));
    for (i, d) in cat.indices.iter().enumerate() {
        let base = 1000.0 + i as f64 * 10.0;
        let last = base * 1.012;
        hub.publish_market_index_quote(make_quote(&d.code, last, base, true, DEFAULT_NOW_MS));
        hub.publish_market_index_intraday(make_intraday(
            &d.code,
            base,
            DEFAULT_NOW_MS - 3_600_000,
            24,
            1.2,
            false,
        ));
    }

    let cfg = MarketIndicesConfig {
        selection: selection_from_catalog(&cat, 16),
        view: MarketIndicesView::Table,
        group_by_category: true,
        ..MarketIndicesConfig::default()
    };
    let clock = Arc::new(ManualMarketIndicesClock::from_i64(DEFAULT_NOW_MS));
    let (mut h, pane_id) = make_harness(hub, clock, cfg, (1100.0, 640.0), Some("acct_1"));
    wait_catalog_ready(&mut h, &pane_id);
    wait_quote_ready(&mut h, &pane_id, "C0I0");

    let slot = widget_ref(&h, &pane_id).root_view().table().table_slot();
    let slot_r = h.rect_of(slot);
    h.wheel_px(
        slot_r.origin.x.value() + 200.0,
        slot_r.origin.y.value() + 180.0,
        0.0,
        140.0,
        Modifiers::empty(),
    );
    h.pump_until_idle(60);

    let assert_table_aligned = |harness: &mut widget::headless::harness::WidgetHarness,
                                dpr: f32,
                                hover_y_hint: Option<f32>,
                                label: &str|
     -> f32 {
        let eff_row_h = effective_height(TableViewDom::ROW_H_PX, dpr);
        let slot_node = widget_ref(harness, &pane_id)
            .root_view()
            .table()
            .table_slot();
        let slot_rect = harness.rect_of(slot_node);
        let nodes = harness.dom_nodes();
        let mut item_rows: Vec<(ui::tree::NodeId, f32, f32)> = nodes
            .iter()
            .filter(|n| {
                n.visible
                    && n.width > 200.0
                    && (n.height - eff_row_h).abs() <= 1.5
                    && is_descendant(harness.window(), n.id, slot_node)
                    && n.a11y_role == Some(accesskit::Role::Row)
            })
            .filter_map(|n| {
                let vr = harness.visual_rect_of(n.id);
                let vy = vr.origin.y.value();
                let vh = vr.size.height.value();
                (vy >= slot_rect.origin.y.value() + 0.5
                    && vy + vh <= slot_rect.origin.y.value() + slot_rect.size.height.value() - 0.5)
                    .then_some((n.id, vy, vh))
            })
            .collect();
        item_rows.sort_by(|a, b| a.1.total_cmp(&b.1));
        assert!(item_rows.len() >= 4, "{label}: too few rows");

        let (target_y, target_h) = if let Some(hy) = hover_y_hint {
            let found = item_rows
                .iter()
                .min_by(|a, b| {
                    ((a.1 + a.2 * 0.5) - hy)
                        .abs()
                        .total_cmp(&((b.1 + b.2 * 0.5) - hy).abs())
                })
                .expect("nearest row");
            (found.1, found.2)
        } else {
            let bot = item_rows[item_rows.len() - 2];
            let cy = bot.1 + bot.2 * 0.5;
            harness.hover(slot_rect.origin.x.value() + 160.0, cy);
            harness.pump_frames(4, 16.6);
            (bot.1, bot.2)
        };
        let target_cy = target_y + target_h * 0.5;

        let drag_handle = widget_ref(harness, &pane_id)
            .root_view()
            .table()
            .hover_drag_handle_node();
        let handle_r = harness.visual_rect_of(drag_handle);
        let handle_cy = handle_r.origin.y.value() + handle_r.size.height.value() * 0.5;
        assert!(
            (handle_cy - target_cy).abs() <= 1.0,
            "{label}: handle_cy={handle_cy} target_cy={target_cy}"
        );

        let drag_ind = widget_ref(harness, &pane_id)
            .root_view()
            .table()
            .drag_indicator_node();
        let backdrop = harness.window().parent(drag_ind).expect("backdrop");
        let veil_node = harness
            .window()
            .children(backdrop)
            .into_iter()
            .find(|&id| {
                let r = harness.visual_rect_of(id);
                r.size.height.value() > 20.0
                    && harness.window().node_motion(id).opacity == Some(1.0)
                    && harness
                        .window()
                        .visual_style(id)
                        .is_some_and(|s| s.background.alpha() > 0.01 && s.background.alpha() < 0.2)
            })
            .expect("visible hover veil");
        let veil_r = harness.visual_rect_of(veil_node);
        assert!(
            (veil_r.origin.y.value() - target_y).abs() <= 1.0
                && (veil_r.size.height.value() - target_h).abs() <= 1.0,
            "{label}: veil={veil_r:?} row=({target_y}, {target_h})"
        );

        let edge_node = harness
            .window()
            .children(backdrop)
            .into_iter()
            .find(|&id| {
                let r = harness.visual_rect_of(id);
                r.size.height.value() <= 2.0
                    && r.size.height.value() >= 0.5
                    && harness.window().node_motion(id).opacity == Some(1.0)
                    && harness
                        .window()
                        .visual_style(id)
                        .is_some_and(|s| s.background.alpha() > 0.2 && s.background.alpha() < 0.8)
            })
            .expect("visible hover edge");
        let edge_r = harness.visual_rect_of(edge_node);
        let expected_edge_bot = target_y + target_h;
        let actual_edge_bot = edge_r.origin.y.value() + edge_r.size.height.value();
        assert!(
            (actual_edge_bot - expected_edge_bot).abs() <= 1.0,
            "{label}: edge_bot={actual_edge_bot} expected={expected_edge_bot}"
        );

        let nodes_now = harness.dom_nodes();
        for &(row_id, row_y, row_h) in &item_rows {
            let row_cy = row_y + row_h * 0.5;
            for n in nodes_now.iter().filter(|n| {
                n.visible
                    && n.width > 1.0
                    && n.height > 1.0
                    && is_descendant(harness.window(), n.id, row_id)
                    && n.text.as_deref().is_some_and(|t| {
                        t.starts_with('+') || t.starts_with('-') || t.contains(',') || t == "Open"
                    })
            }) {
                let nr = harness.visual_rect_of(n.id);
                let n_cy = nr.origin.y.value() + nr.size.height.value() * 0.5;
                assert!(
                    (n_cy - row_cy).abs() <= 1.0,
                    "{label}: cell {:?} cy={n_cy} row_cy={row_cy}",
                    n.text
                );
            }
        }

        let first_row_top = item_rows.first().map_or(0.0, |r| r.1);
        let last_row_bot = item_rows.last().map_or(0.0, |r| r.1 + r.2);
        let chart_node = widget_ref(harness, &pane_id)
            .root_view()
            .table()
            .table_chart_node();
        let chart = harness
            .window()
            .chart_content(chart_node)
            .expect("table chart content");
        let mut checked_sparks = 0usize;
        let mut checked_ranges = 0usize;
        for layer in &chart.layers {
            if let ChartLayer::Polyline(poly) = layer
                && poly.dash.is_none()
                && !poly.points.is_empty()
            {
                let mut min_y = f32::INFINITY;
                let mut max_y = f32::NEG_INFINITY;
                for pt in &poly.points {
                    let sy = slot_rect.origin.y.value() + pt.y.0;
                    min_y = min_y.min(sy);
                    max_y = max_y.max(sy);
                }
                let cy = (min_y + max_y) * 0.5;
                if cy >= first_row_top && cy <= last_row_bot {
                    assert!(
                        item_rows
                            .iter()
                            .any(|&(_, ry, rh)| (cy - (ry + rh * 0.5)).abs() <= 1.0),
                        "{label}: sparkline cy={cy} drifted"
                    );
                    checked_sparks += 1;
                }
            } else if let ChartLayer::Discs(discs) = layer {
                for d in discs {
                    let sy = slot_rect.origin.y.value() + d.center.y.0;
                    if sy >= first_row_top && sy <= last_row_bot && d.radius >= 2.3 {
                        assert!(
                            item_rows
                                .iter()
                                .any(|&(_, ry, rh)| (sy - (ry + rh * 0.5)).abs() <= 1.0),
                            "{label}: range marker sy={sy} drifted"
                        );
                        checked_ranges += 1;
                    }
                }
            }
        }
        assert!(checked_sparks >= 4, "{label}: sparks={checked_sparks}");
        assert!(checked_ranges >= 4, "{label}: ranges={checked_ranges}");
        target_cy
    };

    let hover_y = assert_table_aligned(&mut h, 1.0, None, "1.0x_initial");

    h.headless.resize_window(
        h.win,
        LogicalSize::new(px(1100.0), px(640.0)),
        ScaleFactor::new(1.75),
    );
    h.pump_until_idle(40);
    let hover_y = assert_table_aligned(&mut h, 1.75, Some(hover_y), "1.0x_to_1.75x_idle");

    h.headless.resize_window(
        h.win,
        LogicalSize::new(px(1100.0), px(640.0)),
        ScaleFactor::new(1.25),
    );
    h.pump_frames(2, 16.6);
    let hover_y = assert_table_aligned(&mut h, 1.25, Some(hover_y), "1.75x_to_1.25x_frame2");
    h.pump_until_idle(40);
    let _ = assert_table_aligned(&mut h, 1.25, Some(hover_y), "1.75x_to_1.25x_idle");
}

#[test]
fn probe_4_compare_movers_hover_frozen_adjacent_rows_and_sort_cycling() {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session(10)));
    hub.set_market_calendar(build_custom_calendar_state(2, false));
    let cat = sample_catalog();
    hub.state.write().market_indices_catalog = Ok(Some(cat.clone()));

    hub.publish_market_index_quote(make_quote("SPX", 5555.0, 5500.0, true, DEFAULT_NOW_MS));
    hub.publish_market_index_quote(make_quote("NDX", 19100.0, 19000.0, true, DEFAULT_NOW_MS));
    hub.publish_market_index_quote(make_quote("DJI", 40100.0, 40000.0, true, DEFAULT_NOW_MS));
    hub.publish_market_index_quote(make_quote("SX5E", 4980.0, 5000.0, true, DEFAULT_NOW_MS));

    let cfg = MarketIndicesConfig {
        selection: selection_from_catalog(&cat, 4),
        compare_topics: vec![SmolStr::new_static("SPX"), SmolStr::new_static("NDX")],
        view: MarketIndicesView::Compare,
        ..MarketIndicesConfig::default()
    };
    let clock = Arc::new(ManualMarketIndicesClock::from_i64(DEFAULT_NOW_MS));
    let (mut h, pane_id) = make_harness(
        Arc::clone(&hub),
        Arc::clone(&clock),
        cfg,
        (1100.0, 720.0),
        Some("acct_1"),
    );
    wait_catalog_ready(&mut h, &pane_id);
    wait_quote_ready(&mut h, &pane_id, "SPX");

    let movers_codes = |harness: &widget::headless::harness::WidgetHarness| -> Vec<SmolStr> {
        let eng = widget_ref(harness, &pane_id).engine();
        eng.movers_order()
            .iter()
            .filter_map(|&t| eng.topic(t).map(|r| r.code.clone()))
            .collect()
    };

    let initial_order = movers_codes(&h);
    assert_eq!(initial_order[0], "SPX");
    assert_eq!(initial_order[1], "NDX");

    let movers_vp = widget_ref(&h, &pane_id)
        .root_view()
        .compare()
        .movers_viewport_node();
    let row0_r = h.visual_rect_of(find_visible_text_in(&h, movers_vp, "SPX").expect("SPX"));
    let row1_r = h.visual_rect_of(find_visible_text_in(&h, movers_vp, "NDX").expect("NDX"));

    h.hover(
        row0_r.origin.x.value() + 10.0,
        row0_r.origin.y.value() + row0_r.size.height.value() * 0.5,
    );
    h.pump_frames(2, 16.6);
    assert!(
        widget_ref(&h, &pane_id)
            .root_view()
            .is_hover_frozen(h.window())
    );

    h.hover(
        row1_r.origin.x.value() + 10.0,
        row1_r.origin.y.value() + row1_r.size.height.value() * 0.5,
    );
    h.pump_frames(2, 16.6);
    assert!(
        widget_ref(&h, &pane_id)
            .root_view()
            .is_hover_frozen(h.window())
    );

    clock.advance_ms(600);
    hub.publish_market_index_quote(make_quote(
        "DJI",
        42000.0,
        40000.0,
        true,
        DEFAULT_NOW_MS + 2_000,
    ));
    std::thread::sleep(Duration::from_millis(5));
    h.pump_frames(4, 16.6);
    assert_eq!(movers_codes(&h), initial_order);

    let vp_r = h.rect_of(movers_vp);
    h.hover(vp_r.origin.x.value() + 10.0, vp_r.origin.y.value() - 20.0);
    h.pump_frames(4, 16.6);
    assert!(
        !widget_ref(&h, &pane_id)
            .root_view()
            .is_hover_frozen(h.window())
    );

    clock.advance_ms(600);
    hub.publish_market_index_quote(make_quote(
        "DJI",
        42400.0,
        40000.0,
        true,
        DEFAULT_NOW_MS + 4_000,
    ));
    h.pump_until(Duration::from_secs(2), |harness| {
        movers_codes(harness)[0] == "DJI"
    });

    let hdr_row = widget_ref(&h, &pane_id)
        .root_view()
        .compare()
        .movers_header_row_node();
    let latest_hdr =
        find_visible_node_by_a11y_in(&h, hdr_row, accesskit::Role::ColumnHeader, "Latest")
            .expect("Latest header");
    h.click_node(latest_hdr);
    h.pump_until_idle(40);
    let desc_order = movers_codes(&h);
    assert_eq!(desc_order[0], "DJI");

    let dji_r = h.visual_rect_of(find_visible_text_in(&h, movers_vp, "DJI").expect("DJI"));
    let ndx_r = h.visual_rect_of(find_visible_text_in(&h, movers_vp, "NDX").expect("NDX"));
    h.hover(
        dji_r.origin.x.value() + 10.0,
        dji_r.origin.y.value() + dji_r.size.height.value() * 0.5,
    );
    h.pump_frames(2, 16.6);
    h.hover(
        ndx_r.origin.x.value() + 10.0,
        ndx_r.origin.y.value() + ndx_r.size.height.value() * 0.5,
    );
    h.pump_frames(2, 16.6);
    assert!(
        widget_ref(&h, &pane_id)
            .root_view()
            .is_hover_frozen(h.window())
    );

    clock.advance_ms(600);
    hub.publish_market_index_quote(make_quote(
        "SX5E",
        99000.0,
        5000.0,
        true,
        DEFAULT_NOW_MS + 6_000,
    ));
    std::thread::sleep(Duration::from_millis(5));
    h.pump_frames(4, 16.6);
    assert_eq!(movers_codes(&h), desc_order);

    h.hover(2.0, 2.0);
    h.pump_frames(4, 16.6);
    assert!(
        !widget_ref(&h, &pane_id)
            .root_view()
            .is_hover_frozen(h.window())
    );
    clock.advance_ms(600);
    hub.publish_market_index_quote(make_quote(
        "SX5E",
        99500.0,
        5000.0,
        true,
        DEFAULT_NOW_MS + 8_000,
    ));
    h.pump_until(Duration::from_secs(2), |harness| {
        movers_codes(harness)[0] == "SX5E"
    });
}

#[test]
fn probe_5_empty_disconnected_zero_quote_and_single_point_intraday() {
    let hub_empty = Arc::new(InMemoryKytrixHub::new());
    hub_empty.set_entitlements(Some(entitled_session(10)));
    hub_empty.set_market_calendar(build_custom_calendar_state(2, false));
    let cat = sample_catalog();
    hub_empty.state.write().market_indices_catalog = Ok(Some(cat.clone()));

    let clock_empty = Arc::new(ManualMarketIndicesClock::from_i64(DEFAULT_NOW_MS));
    let (mut h_empty, pane_empty) = make_harness(
        hub_empty,
        clock_empty,
        MarketIndicesConfig::default(),
        (960.0, 640.0),
        Some("acct_1"),
    );
    wait_catalog_ready(&mut h_empty, &pane_empty);
    for view in [
        MarketIndicesView::Grid,
        MarketIndicesView::Table,
        MarketIndicesView::Heatmap,
        MarketIndicesView::Compare,
    ] {
        switch_view(&mut h_empty, &pane_empty, view);
        assert_no_overlap(&h_empty);
    }

    let hub_zero = Arc::new(InMemoryKytrixHub::new());
    hub_zero.set_entitlements(Some(entitled_session(10)));
    hub_zero.set_market_calendar(build_custom_calendar_state(2, false));
    hub_zero.state.write().market_indices_catalog = Ok(Some(cat.clone()));

    let mut cfg_zero = MarketIndicesConfig {
        selection: selection_from_catalog(&cat, 4),
        compare_topics: vec![SmolStr::new_static("SPX"), SmolStr::new_static("NDX")],
        view: MarketIndicesView::Grid,
        ..MarketIndicesConfig::default()
    };
    cfg_zero.validate();
    let clock_zero = Arc::new(ManualMarketIndicesClock::from_i64(DEFAULT_NOW_MS));
    let (mut h_zero, pane_zero) = make_harness(
        Arc::clone(&hub_zero),
        clock_zero,
        cfg_zero,
        (1100.0, 720.0),
        Some("acct_1"),
    );
    wait_catalog_ready(&mut h_zero, &pane_zero);
    assert_contains_text(h_zero.window(), "--");

    for view in [
        MarketIndicesView::Grid,
        MarketIndicesView::Table,
        MarketIndicesView::Heatmap,
        MarketIndicesView::Compare,
    ] {
        switch_view(&mut h_zero, &pane_zero, view);
        assert_no_overlap(&h_zero);
    }

    switch_view(&mut h_zero, &pane_zero, MarketIndicesView::Table);
    let tbl_slot = h_zero.rect_of(
        widget_ref(&h_zero, &pane_zero)
            .root_view()
            .table()
            .table_slot(),
    );
    h_zero.hover(
        tbl_slot.origin.x.value() + 160.0,
        tbl_slot.origin.y.value() + 36.0,
    );
    h_zero.pump_frames(15, 16.6);
    assert!(
        widget_ref(&h_zero, &pane_zero)
            .root_view()
            .preview_card()
            .is_visible()
    );
    assert_no_overlap(&h_zero);

    h_zero.click(
        tbl_slot.origin.x.value() + 160.0,
        tbl_slot.origin.y.value() + 36.0,
    );
    h_zero.pump_until_idle(40);
    assert!(widget_ref(&h_zero, &pane_zero).is_inspector_open());
    assert_contains_text(h_zero.window(), "Waiting for intraday ticks");
    h_zero.click_a11y(accesskit::Role::Button, "Close inspector");
    h_zero.pump_until_idle(40);

    hub_zero.publish_market_index_quote(make_quote("SPX", 5540.0, 5500.0, true, DEFAULT_NOW_MS));
    hub_zero.publish_market_index_intraday(MarketIndexIntradaySeries {
        code: SmolStr::new_static("SPX"),
        prev_close_price: 5500.0,
        is_previous_session: false,
        points: vec![MarketIndexIntradayPoint {
            timestamp_ms: ts(DEFAULT_NOW_MS),
            price: 5540.0,
        }],
    });
    wait_quote_ready(&mut h_zero, &pane_zero, "SPX");

    switch_view(&mut h_zero, &pane_zero, MarketIndicesView::Compare);
    let cmp_plot_r = h_zero.rect_of(
        widget_ref(&h_zero, &pane_zero)
            .root_view()
            .compare()
            .plot_box_node(),
    );
    for frac in [0.1_f32, 0.5, 0.9] {
        h_zero.hover(
            cmp_plot_r.origin.x.value() + cmp_plot_r.size.width.value() * frac,
            cmp_plot_r.origin.y.value() + cmp_plot_r.size.height.value() * 0.5,
        );
        h_zero.pump_frames(2, 16.6);
    }
    let cmp_overlay = widget_ref(&h_zero, &pane_zero)
        .root_view()
        .compare()
        .overlay_chart_node();
    assert!(
        h_zero
            .window()
            .chart_content(cmp_overlay)
            .is_some_and(|c| !c.layers.is_empty())
    );

    let movers_vp = widget_ref(&h_zero, &pane_zero)
        .root_view()
        .compare()
        .movers_viewport_node();
    let inspect_btn =
        find_visible_node_by_a11y_in(&h_zero, movers_vp, accesskit::Role::Button, "Inspect")
            .expect("inspect btn");
    h_zero.click_node(inspect_btn);
    h_zero.pump_until_idle(40);
    assert!(widget_ref(&h_zero, &pane_zero).is_inspector_open());

    let (insp_plot_r, insp_overlay) = {
        let body = widget_ref(&h_zero, &pane_zero)
            .root_view()
            .inspector()
            .active_body()
            .expect("body");
        (
            h_zero.rect_of(body.plot_box_node()),
            body.overlay_chart_node(),
        )
    };
    for frac in [0.1_f32, 0.5, 0.9] {
        h_zero.hover(
            insp_plot_r.origin.x.value() + insp_plot_r.size.width.value() * frac,
            insp_plot_r.origin.y.value() + insp_plot_r.size.height.value() * 0.5,
        );
        h_zero.pump_frames(2, 16.6);
    }
    assert!(
        h_zero
            .window()
            .chart_content(insp_overlay)
            .is_some_and(|c| !c.layers.is_empty())
    );
    h_zero.click_a11y(accesskit::Role::Button, "Close inspector");
    h_zero.pump_until_idle(40);

    let axis_combo = find_visible_node_by_a11y_in(
        &h_zero,
        widget_ref(&h_zero, &pane_zero)
            .root_view()
            .chrome()
            .toolbar_root(),
        accesskit::Role::ComboBox,
        "Clock",
    );
    if let Some(combo) = axis_combo {
        h_zero.click_node(combo);
        h_zero.pump_until_idle(40);
        crate::fixtures::click_listbox_option(&mut h_zero, "Session %");
        let cmp_plot_r2 = h_zero.rect_of(
            widget_ref(&h_zero, &pane_zero)
                .root_view()
                .compare()
                .plot_box_node(),
        );
        h_zero.hover(
            cmp_plot_r2.origin.x.value() + cmp_plot_r2.size.width.value() * 0.5,
            cmp_plot_r2.origin.y.value() + cmp_plot_r2.size.height.value() * 0.5,
        );
        h_zero.pump_frames(2, 16.6);
        assert!(
            h_zero
                .window()
                .chart_content(cmp_overlay)
                .is_some_and(|c| !c.layers.is_empty())
        );
    }
    assert_no_overlap(&h_zero);
}

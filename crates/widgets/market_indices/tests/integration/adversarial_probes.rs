use std::{sync::Arc, time::Duration};

use i18n::locale::Locale;
use kytrix_model::{
    calendar::{
        CalendarCoverage, CompiledMarketCalendar, MARKET_CALENDAR_SCHEMA_VERSION,
        MarketCalendarDocument, MarketCalendarEntry, MarketCalendarState, MarketGroup,
        MarketSessionKind, SessionWindow, WeeklySchedule,
    },
    domains::{
        MarketIndexAssetClass, MarketIndexIntradayPoint, MarketIndexIntradaySeries,
        MarketIndexQuote, MarketIndicesCatalog,
    },
    memory::InMemoryKytrixHub,
};
use smol_str::SmolStr;
use ui::{
    canvas::CanvasLayer,
    color::Color,
    controls::icon::IconName,
    event::Modifiers,
    math::{LogicalSize, ScaleFactor, px},
    style::FontFamilyRole,
    text::shaper::same_tabular_width_shape,
    theme::{TextRole, Theme},
};
use widget::headless::assertions::assert_contains_text;
use widget_market_indices::{
    clock::ManualMarketIndicesClock,
    config::{MarketIndicesConfig, MarketIndicesView},
    view::{
        grid::{CARD_HEIGHT_PX, solve_grid_columns},
        table::{TableColumn, TableViewDom, TableWidthTier},
    },
};

use crate::fixtures::{
    DEFAULT_NOW_MS, assert_no_overlap, build_custom_calendar_state, cat, def, entitled_session,
    find_visible_node_by_a11y_in, find_visible_text_in, is_descendant, large_catalog, make_harness,
    make_intraday, make_quote, sample_catalog, seed_sample_quotes, selection_from_catalog,
    snapped_height, switch_view, ts, wait_catalog_ready, wait_quote_ready, widget_ref,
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
        let mut spark_lines = 0usize;
        for (card_root, spark_node) in grid.visible_sparkline_nodes() {
            let card_r = harness.visual_rect_of(card_root);
            let spark_r = harness.visual_rect_of(spark_node);
            let Some(chart) = harness.window().canvas_content(spark_node) else {
                continue;
            };
            for layer in &chart.layers {
                if let CanvasLayer::Polyline(poly) = layer
                    && poly.dash.is_none()
                    && !poly.points.is_empty()
                {
                    let mut min_x = f32::INFINITY;
                    let mut max_x = f32::NEG_INFINITY;
                    let mut min_y = f32::INFINITY;
                    let mut max_y = f32::NEG_INFINITY;
                    for pt in &poly.points {
                        let sx = spark_r.origin.x.value() + pt.x.0;
                        let sy = spark_r.origin.y.value() + pt.y.0;
                        min_x = min_x.min(sx);
                        max_x = max_x.max(sx);
                        min_y = min_y.min(sy);
                        max_y = max_y.max(sy);
                    }
                    let cx0 = card_r.origin.x.value();
                    let cy0 = card_r.origin.y.value();
                    let cx1 = cx0 + card_r.size.width.value();
                    let cy1 = cy0 + card_r.size.height.value();
                    assert!(
                        min_x >= cx0 - 0.5
                            && max_x <= cx1 + 0.5
                            && min_y >= cy0 - 0.5
                            && max_y <= cy1 + 0.5,
                        "{label}: orphan sparkline ({min_x}..{max_x}, {min_y}..{max_y}) outside card ({cx0}..{cx1}, {cy0}..{cy1})"
                    );
                    spark_lines += 1;
                }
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
        let eff_row_h = snapped_height(TableViewDom::ROW_H_PX, dpr);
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
                    && n.a11y_role == Some(accesskit::Role::ListItem)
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

        let veil_node = harness
            .dom_nodes()
            .into_iter()
            .find(|n| {
                if !is_descendant(harness.window(), n.id, slot_node) {
                    return false;
                }
                let m = harness.window().node_motion(n.id);
                m.opacity == Some(1.0)
                    && m.rect_h.unwrap_or(0.0) > 20.0
                    && harness
                        .window()
                        .visual_style(n.id)
                        .is_some_and(|s| s.background.alpha() > 0.01 && s.background.alpha() < 0.2)
            })
            .expect("visible hover veil")
            .id;
        let veil_m = harness.window().node_motion(veil_node);
        let veil_y = veil_m.rect_y.expect("veil rect_y");
        let veil_h = veil_m.rect_h.expect("veil rect_h");
        assert!(
            (veil_y - target_y).abs() <= 1.0 && (veil_h - target_h).abs() <= 1.0,
            "{label}: veil=({veil_y}, {veil_h}) row=({target_y}, {target_h})"
        );

        let table = widget_ref(harness, &pane_id).root_view().table();
        let nodes_now = harness.dom_nodes();
        for &(row_id, row_y, row_h) in &item_rows {
            let row_cy = row_y + row_h * 0.5;
            let row_slot = table.slot_for_row_node(row_id);
            let hl_nodes = row_slot.map(|s| (s.high_lbl(), s.low_lbl()));
            for n in nodes_now.iter().filter(|n| {
                n.visible
                    && n.width > 1.0
                    && n.height > 1.0
                    && is_descendant(harness.window(), n.id, row_id)
                    && hl_nodes.is_none_or(|(hi, lo)| n.id != hi && n.id != lo)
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
            if let Some((hi, lo)) = hl_nodes {
                let hir = harness.visual_rect_of(hi);
                let lor = harness.visual_rect_of(lo);
                let hl_cy = ((hir.origin.y.value() + hir.size.height.value() * 0.5)
                    + (lor.origin.y.value() + lor.size.height.value() * 0.5))
                    * 0.5;
                assert!(
                    (hl_cy - row_cy).abs() <= 1.0,
                    "{label}: high/low pair cy={hl_cy} row_cy={row_cy}"
                );
            }
        }

        let mut checked_sparks = 0usize;
        for &(row_id, ry, rh) in &item_rows {
            if let Some(slot) = table.slot_for_row_node(row_id) {
                let row_cy = ry + rh * 0.5;
                let spark_node = slot.sparkline_canvas();
                let spark_rect = harness.visual_rect_of(spark_node);
                let Some(chart) = harness.window().canvas_content(spark_node) else {
                    continue;
                };
                for layer in &chart.layers {
                    if let CanvasLayer::Polyline(poly) = layer
                        && poly.dash.is_none()
                        && !poly.points.is_empty()
                    {
                        let mut min_y = f32::INFINITY;
                        let mut max_y = f32::NEG_INFINITY;
                        for pt in &poly.points {
                            let sy = spark_rect.origin.y.value() + pt.y.0;
                            min_y = min_y.min(sy);
                            max_y = max_y.max(sy);
                        }
                        let cy = (min_y + max_y) * 0.5;
                        assert!(
                            (cy - row_cy).abs() <= 1.0,
                            "{label}: sparkline cy={cy} drifted from row_cy={row_cy}"
                        );
                        checked_sparks += 1;
                    }
                }
            }
        }
        let mut checked_ranges = 0usize;
        for &(row_id, ry, rh) in &item_rows {
            if let Some(slot) = table.slot_for_row_node(row_id) {
                let row_cy = ry + rh * 0.5;
                assert_eq!(
                    harness.window().node_motion(slot.range_bar_wrap()).opacity,
                    Some(1.0),
                    "{label}: expected visible range_bar_wrap"
                );
                let canvas_r = harness.visual_rect_of(slot.range_bar_canvas());
                let canvas_cy = canvas_r.origin.y.value() + canvas_r.size.height.value() * 0.5;
                assert!(
                    (canvas_cy - row_cy).abs() <= 1.0,
                    "{label}: range canvas cy={canvas_cy} row_cy={row_cy}"
                );
                let content = harness
                    .window()
                    .canvas_content(slot.range_bar_canvas())
                    .expect("range canvas content");
                let has_disc = content
                    .layers
                    .iter()
                    .any(|l| matches!(l, CanvasLayer::Discs(d) if !d.is_empty()));
                assert!(has_disc, "{label}: expected range marker disc");
                checked_ranges += 1;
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
        prev_close_price: crate::fixtures::fin(5500.0),
        is_previous_session: false,
        points: vec![MarketIndexIntradayPoint {
            timestamp_ms: ts(DEFAULT_NOW_MS),
            price: crate::fixtures::fin(5540.0),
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
            .canvas_content(cmp_overlay)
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
            .canvas_content(insp_overlay)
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
                .canvas_content(cmp_overlay)
                .is_some_and(|c| !c.layers.is_empty())
        );
    }
    assert_no_overlap(&h_zero);
}

fn pin_color_close(a: Color, b: Color) -> bool {
    let sa = a.to_srgb_u8();
    let sb = b.to_srgb_u8();
    (0..4).all(|i| sa[i].abs_diff(sb[i]) <= 2)
}

#[test]
fn probe_6_table_breakpoint_oscillation_818px_6digit_hl_and_range_bar_extremes() {
    let custom_cat = MarketIndicesCatalog {
        revision: 1,
        categories: vec![cat("americas", "Americas", "美洲")],
        indices: vec![
            def(
                "IDX5D",
                "americas",
                "Five Digit Index",
                "五位指数",
                MarketIndexAssetClass::EquityIndex,
                2,
                Some("XNYS"),
                Some("USD"),
                true,
            ),
            def(
                "IDX6D",
                "americas",
                "Six Digit Extreme",
                "六位极值",
                MarketIndexAssetClass::EquityIndex,
                2,
                Some("XNYS"),
                Some("USD"),
                false,
            ),
            def(
                "IDXLO",
                "americas",
                "Low Floor Extreme",
                "低位极值",
                MarketIndexAssetClass::EquityIndex,
                2,
                Some("XNYS"),
                Some("USD"),
                false,
            ),
            def(
                "IDXFLAT",
                "americas",
                "Flat High Equals Low",
                "平盘极值",
                MarketIndexAssetClass::EquityIndex,
                2,
                Some("XNYS"),
                Some("USD"),
                false,
            ),
            def(
                "IDXNA",
                "americas",
                "No Quote Pending",
                "无报价",
                MarketIndexAssetClass::EquityIndex,
                2,
                Some("XNYS"),
                Some("USD"),
                false,
            ),
            def(
                "IDXYLD",
                "americas",
                "Negative Bond Yield",
                "负收益率",
                MarketIndexAssetClass::BondYield,
                3,
                Some("XCME"),
                Some("USD"),
                false,
            ),
        ],
    };

    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session(10)));
    hub.set_market_calendar(build_custom_calendar_state(2, false));
    hub.state.write().market_indices_catalog = Ok(Some(custom_cat.clone()));

    hub.publish_market_index_quote(MarketIndexQuote {
        code: SmolStr::new_static("IDX5D"),
        last_price: crate::fixtures::fin(50_388.99),
        open_price: crate::fixtures::fin(50_300.00),
        high_price: crate::fixtures::fin(50_554.51),
        low_price: crate::fixtures::fin(50_223.47),
        prev_close_price: crate::fixtures::fin(50_250.00),
        change_pct: crate::fixtures::fin(0.28),
        is_trading: true,
        timestamp_ms: ts(DEFAULT_NOW_MS),
    });
    hub.publish_market_index_intraday(make_intraday(
        "IDX5D",
        50_250.0,
        DEFAULT_NOW_MS - 1_200_000,
        20,
        0.28,
        false,
    ));

    hub.publish_market_index_quote(MarketIndexQuote {
        code: SmolStr::new_static("IDX6D"),
        last_price: crate::fixtures::fin(123_456.78),
        open_price: crate::fixtures::fin(120_000.00),
        high_price: crate::fixtures::fin(123_456.78),
        low_price: crate::fixtures::fin(100_000.01),
        prev_close_price: crate::fixtures::fin(121_000.00),
        change_pct: crate::fixtures::fin(2.03),
        is_trading: true,
        timestamp_ms: ts(DEFAULT_NOW_MS),
    });
    hub.publish_market_index_intraday(make_intraday(
        "IDX6D",
        121_000.0,
        DEFAULT_NOW_MS - 1_200_000,
        20,
        3.31,
        false,
    ));

    hub.publish_market_index_quote(MarketIndexQuote {
        code: SmolStr::new_static("IDXLO"),
        last_price: crate::fixtures::fin(100_000.00),
        open_price: crate::fixtures::fin(101_000.00),
        high_price: crate::fixtures::fin(110_000.00),
        low_price: crate::fixtures::fin(100_000.00),
        prev_close_price: crate::fixtures::fin(101_000.00),
        change_pct: crate::fixtures::fin(-0.99),
        is_trading: true,
        timestamp_ms: ts(DEFAULT_NOW_MS),
    });
    hub.publish_market_index_intraday(make_intraday(
        "IDXLO",
        101_000.0,
        DEFAULT_NOW_MS - 1_200_000,
        20,
        -1.49,
        false,
    ));

    hub.publish_market_index_quote(MarketIndexQuote {
        code: SmolStr::new_static("IDXFLAT"),
        last_price: crate::fixtures::fin(1000.00),
        open_price: crate::fixtures::fin(1000.00),
        high_price: crate::fixtures::fin(1000.00),
        low_price: crate::fixtures::fin(1000.00),
        prev_close_price: crate::fixtures::fin(1000.00),
        change_pct: crate::fixtures::fin(0.0),
        is_trading: true,
        timestamp_ms: ts(DEFAULT_NOW_MS),
    });

    hub.publish_market_index_quote(MarketIndexQuote {
        code: SmolStr::new_static("IDXYLD"),
        last_price: crate::fixtures::fin(-0.150),
        open_price: crate::fixtures::fin(-0.200),
        high_price: crate::fixtures::fin(-0.100),
        low_price: crate::fixtures::fin(-0.250),
        prev_close_price: crate::fixtures::fin(-0.200),
        change_pct: crate::fixtures::fin(25.0),
        is_trading: true,
        timestamp_ms: ts(DEFAULT_NOW_MS),
    });

    let cfg = MarketIndicesConfig {
        selection: selection_from_catalog(&custom_cat, 6),
        pinned: vec![SmolStr::new_static("IDX5D")],
        view: MarketIndicesView::Table,
        group_by_category: false,
        ..MarketIndicesConfig::default()
    };
    let clock = Arc::new(ManualMarketIndicesClock::from_i64(DEFAULT_NOW_MS));
    let (mut h, pane_id) = make_harness(
        Arc::clone(&hub),
        clock,
        cfg,
        (1100.0, 700.0),
        Some("acct_1"),
    );
    wait_catalog_ready(&mut h, &pane_id);
    wait_quote_ready(&mut h, &pane_id, "IDX5D");
    h.pump_until_idle(40);

    let pane_chrome_w = 1100.0
        - h.rect_of(widget_ref(&h, &pane_id).root_view().table().table_slot())
            .size
            .width
            .value();

    let sequence = [
        (439.0_f32, TableWidthTier::Compact),
        (440.0_f32, TableWidthTier::Narrow),
        (439.0_f32, TableWidthTier::Compact),
        (440.0_f32, TableWidthTier::Narrow),
        (619.0_f32, TableWidthTier::Narrow),
        (620.0_f32, TableWidthTier::Medium),
        (619.0_f32, TableWidthTier::Narrow),
        (620.0_f32, TableWidthTier::Medium),
        (818.0_f32, TableWidthTier::Medium),
        (819.0_f32, TableWidthTier::Medium),
        (820.0_f32, TableWidthTier::Wide),
        (819.0_f32, TableWidthTier::Medium),
        (820.0_f32, TableWidthTier::Wide),
        (818.0_f32, TableWidthTier::Medium),
        (1100.0_f32, TableWidthTier::Wide),
    ];

    for dpr in [1.0_f32, 1.25, 1.5, 1.75, 2.0] {
        for &(slot_w, expected_tier) in &sequence {
            let win_w = slot_w + pane_chrome_w;
            h.headless.resize_window(
                h.win,
                LogicalSize::new(px(win_w), px(700.0)),
                ScaleFactor::new(dpr),
            );
            h.pump_frame(16.6);
            assert_no_overlap(&h);
            h.pump_until_idle(40);
            assert_no_overlap(&h);

            let table = widget_ref(&h, &pane_id).root_view().table();
            let actual_slot_w = h.rect_of(table.table_slot()).size.width.value();
            assert!(
                (actual_slot_w - slot_w).abs() <= 0.5,
                "dpr={dpr} expected slot_w={slot_w} got {actual_slot_w}"
            );
            assert_eq!(
                table.width_tier(),
                expected_tier,
                "slot_w={slot_w} dpr={dpr}"
            );

            if matches!(expected_tier, TableWidthTier::Medium | TableWidthTier::Wide) {
                let hl_hdr_r = h.rect_of(table.header_col_node(TableColumn::HighLow));
                let sp_hdr_r = h.rect_of(table.header_col_node(TableColumn::Sparkline));
                let hl_right = hl_hdr_r.origin.x.value() + hl_hdr_r.size.width.value();
                let sp_x0 = sp_hdr_r.origin.x.value();
                let sp_x1 = sp_x0 + sp_hdr_r.size.width.value();
                assert!(
                    hl_right <= sp_x0 + 0.5,
                    "slot_w={slot_w} dpr={dpr} hl_right={hl_right} sp_x0={sp_x0}"
                );

                let mut poly_count = 0usize;
                for idx in 0..table.visible_row_slot_count() {
                    let Some(s) = table.slot_for_visible(idx) else {
                        continue;
                    };
                    let spark_node = s.sparkline_canvas();
                    let spark_r = h.visual_rect_of(spark_node);
                    let Some(chart) = h.window().canvas_content(spark_node) else {
                        continue;
                    };
                    for layer in &chart.layers {
                        if let CanvasLayer::Polyline(poly) = layer
                            && poly.dash.is_none()
                            && !poly.points.is_empty()
                        {
                            for pt in &poly.points {
                                let vx = spark_r.origin.x.value() + pt.x.0;
                                assert!(
                                    vx >= sp_x0 - 0.5 && vx <= sp_x1 + 0.5,
                                    "slot_w={slot_w} dpr={dpr} vertex x={vx} outside Sparkline [{sp_x0}, {sp_x1}]"
                                );
                                assert!(
                                    vx >= hl_right - 0.5,
                                    "slot_w={slot_w} dpr={dpr} vertex x={vx} overlaps HighLow right={hl_right}"
                                );
                            }
                            poly_count += 1;
                        }
                    }
                }
                assert_eq!(
                    poly_count, 5,
                    "slot_w={slot_w} dpr={dpr} poly_count={poly_count}"
                );

                for (idx, exp_hi, exp_lo) in [
                    (0usize, "50,554.51", "50,223.47"),
                    (1usize, "123,456.78", "100,000.01"),
                    (2usize, "110,000.00", "100,000.00"),
                    (5usize, "-0.100%", "-0.250%"),
                ] {
                    let s = table.slot_for_visible(idx).expect("visible slot");
                    assert_eq!(h.window().text(s.high_lbl()), Some(exp_hi));
                    assert_eq!(h.window().text(s.low_lbl()), Some(exp_lo));
                    let cell_r = h.visual_rect_of(s.cells()[TableColumn::HighLow.index()]);
                    let hi_r = h.visual_rect_of(s.high_lbl());
                    let lo_r = h.visual_rect_of(s.low_lbl());
                    assert!(hi_r.origin.x.value() >= cell_r.origin.x.value() - 0.5);
                    assert!(
                        hi_r.origin.x.value() + hi_r.size.width.value()
                            <= cell_r.origin.x.value() + cell_r.size.width.value() + 0.5
                    );
                    assert!(lo_r.origin.x.value() >= cell_r.origin.x.value() - 0.5);
                    assert!(
                        lo_r.origin.x.value() + lo_r.size.width.value()
                            <= cell_r.origin.x.value() + cell_r.size.width.value() + 0.5
                    );
                    assert!(
                        hi_r.origin.y.value() + hi_r.size.height.value()
                            <= lo_r.origin.y.value() + 0.5
                    );
                }
            }

            if expected_tier == TableWidthTier::Wide {
                let marker_x_and_span = |slot_idx: usize| -> (f32, f32, f32) {
                    let s = table.slot_for_visible(slot_idx).expect("wide slot");
                    let content = h
                        .window()
                        .canvas_content(s.range_bar_canvas())
                        .expect("range canvas");
                    let track = content
                        .layers
                        .iter()
                        .find_map(|l| match l {
                            CanvasLayer::Bars(b) => b.first(),
                            _ => None,
                        })
                        .expect("range track bar");
                    let disc = content
                        .layers
                        .iter()
                        .find_map(|l| match l {
                            CanvasLayer::Discs(d) => d.first(),
                            _ => None,
                        })
                        .expect("range marker disc");
                    (
                        disc.center.x.0,
                        track.x_center - track.body_width * 0.5,
                        track.x_center + track.body_width * 0.5,
                    )
                };
                for idx in [0usize, 1, 2, 5] {
                    let s = table.slot_for_visible(idx).expect("wide slot");
                    assert_eq!(
                        h.window().node_motion(s.range_bar_wrap()).opacity,
                        Some(1.0)
                    );
                    assert_eq!(h.window().node_motion(s.range_na_lbl()).opacity, Some(0.0));
                    let (mx, lo_x, hi_x) = marker_x_and_span(idx);
                    assert!(
                        mx >= lo_x - 0.5 && mx <= hi_x + 0.5,
                        "slot_w={slot_w} dpr={dpr} idx={idx} mx={mx} track=[{lo_x}, {hi_x}]"
                    );
                }
                let (mx1, _, hi1) = marker_x_and_span(1);
                assert!(
                    (mx1 - hi1).abs() <= 1.0,
                    "range_pos > 1.0 must clamp marker to right edge"
                );
                let (mx2, lo2, _) = marker_x_and_span(2);
                assert!(
                    (mx2 - lo2).abs() <= 1.0,
                    "range_pos < 0.0 must clamp marker to left edge"
                );
                for na_idx in [3usize, 4] {
                    let s = table.slot_for_visible(na_idx).expect("na slot");
                    assert_eq!(
                        h.window().node_motion(s.range_bar_wrap()).opacity,
                        Some(0.0)
                    );
                    assert_eq!(h.window().node_motion(s.range_na_lbl()).opacity, Some(1.0));
                }
            }
        }
    }

    hub.publish_market_index_quote(MarketIndexQuote {
        code: SmolStr::new_static("IDX5D"),
        last_price: crate::fixtures::fin(50_300.0),
        open_price: crate::fixtures::fin(50_300.0),
        high_price: crate::fixtures::fin(50_300.0),
        low_price: crate::fixtures::fin(50_300.0),
        prev_close_price: crate::fixtures::fin(50_250.0),
        change_pct: crate::fixtures::fin(0.1),
        is_trading: true,
        timestamp_ms: ts(DEFAULT_NOW_MS + 1000),
    });
    h.pump_until(Duration::from_secs(2), |harness| {
        widget_ref(harness, &pane_id)
            .engine()
            .topic_by_code("IDX5D")
            .and_then(|t| t.quote)
            .is_some_and(|q| (q.last_price - 50_300.0).abs() < 1e-6)
    });
    h.pump_until_idle(40);
    {
        let s0 = widget_ref(&h, &pane_id)
            .root_view()
            .table()
            .slot_for_visible(0)
            .expect("slot 0");
        assert_eq!(
            h.window().node_motion(s0.range_bar_wrap()).opacity,
            Some(0.0)
        );
        assert_eq!(h.window().node_motion(s0.range_na_lbl()).opacity, Some(1.0));
    }
    assert_eq!(kytrix_model::domains::FiniteF64::new(f64::NAN), None);
    assert_eq!(kytrix_model::domains::FiniteF64::new(f64::INFINITY), None);
    hub.publish_market_index_quote(MarketIndexQuote {
        code: SmolStr::new_static("IDX5D"),
        last_price: crate::fixtures::fin(50_500.0),
        open_price: crate::fixtures::fin(50_300.0),
        high_price: crate::fixtures::fin(50_400.0),
        low_price: crate::fixtures::fin(50_600.0),
        prev_close_price: crate::fixtures::fin(50_250.0),
        change_pct: crate::fixtures::fin(0.5),
        is_trading: true,
        timestamp_ms: ts(DEFAULT_NOW_MS + 2000),
    });
    h.pump_until(Duration::from_secs(2), |harness| {
        widget_ref(harness, &pane_id)
            .engine()
            .topic_by_code("IDX5D")
            .and_then(|t| t.quote)
            .is_some_and(|q| (q.last_price - 50_500.0).abs() < 1e-6)
    });
    h.pump_until_idle(40);
    {
        let s0 = widget_ref(&h, &pane_id)
            .root_view()
            .table()
            .slot_for_visible(0)
            .expect("slot 0");
        assert_eq!(
            h.window().node_motion(s0.range_bar_wrap()).opacity,
            Some(0.0)
        );
        assert_eq!(h.window().node_motion(s0.range_na_lbl()).opacity, Some(1.0));
    }
}

#[test]
fn probe_7_table_fresh_mounted_and_scrolled_in_unpinned_pin_init() {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session(64)));
    hub.set_market_calendar(build_custom_calendar_state(2, false));
    let cat = large_catalog(32);
    hub.state.write().market_indices_catalog = Ok(Some(cat.clone()));
    for (i, d) in cat.indices.iter().enumerate() {
        let base = 1000.0 + i as f64 * 10.0;
        hub.publish_market_index_quote(make_quote(
            &d.code,
            base * 1.01,
            base,
            true,
            DEFAULT_NOW_MS,
        ));
    }

    let cfg = MarketIndicesConfig {
        selection: selection_from_catalog(&cat, 32),
        pinned: vec![SmolStr::new_static("IDX0000")],
        view: MarketIndicesView::Table,
        group_by_category: false,
        ..MarketIndicesConfig::default()
    };
    let clock = Arc::new(ManualMarketIndicesClock::from_i64(DEFAULT_NOW_MS));
    let (mut h, pane_id) = make_harness(hub, clock, cfg, (1100.0, 260.0), Some("acct_1"));
    wait_catalog_ready(&mut h, &pane_id);
    wait_quote_ready(&mut h, &pane_id, "IDX0000");

    let initial_slots = widget_ref(&h, &pane_id)
        .root_view()
        .table()
        .mounted_row_slots();
    assert!(
        initial_slots < 16,
        "expected <16 slots at 260px height, got {initial_slots}"
    );

    h.resize(1100.0, 960.0);
    h.pump_frame(16.6);
    h.pump_until_idle(40);

    let after_slots = widget_ref(&h, &pane_id)
        .root_view()
        .table()
        .mounted_row_slots();
    assert!(
        after_slots > initial_slots + 6,
        "expected fresh slots mounted: {initial_slots} -> {after_slots}"
    );

    let accent = Theme::dark().palette.accent;
    {
        let table = widget_ref(&h, &pane_id).root_view().table();
        let slot0 = table.slot_for_visible(0).expect("slot 0");
        let pin0_icon = slot0.pin_icon_node(h.window()).expect("slot 0 pin icon");
        let img0 = h.window().image_content(pin0_icon).expect("slot 0 pin");
        assert_eq!(img0.resource_id, IconName::PinFill.resource_id());
        assert!(pin_color_close(img0.tint, accent));

        let vis_count = table.visible_row_slot_count();
        for idx in 1..vis_count {
            let Some(s) = table.slot_for_visible(idx) else {
                continue;
            };
            let Some(icon_node) = s.pin_icon_node(h.window()) else {
                continue;
            };
            if !h.window().is_alive(icon_node) {
                continue;
            }
            let row_vis = h
                .dom_nodes()
                .into_iter()
                .any(|n| n.id == s.row_node() && n.visible);
            if !row_vis {
                continue;
            }
            let img = h
                .window()
                .image_content(icon_node)
                .expect("unpinned slot img");
            assert_eq!(
                img.resource_id,
                IconName::Pin.resource_id(),
                "slot {idx} should be Pin"
            );
            assert!(
                !pin_color_close(img.tint, accent),
                "slot {idx} must not have accent tint"
            );
            assert!(
                img.tint.alpha() <= 0.30,
                "slot {idx} tint alpha={}",
                img.tint.alpha()
            );
        }
    }

    let pin_cell_r = h.visual_rect_of(
        widget_ref(&h, &pane_id)
            .root_view()
            .table()
            .slot_for_visible(initial_slots + 2)
            .expect("target unpinned slot")
            .pin_action_node(),
    );
    h.click(
        pin_cell_r.origin.x.value() + pin_cell_r.size.width.value() * 0.5,
        pin_cell_r.origin.y.value() + pin_cell_r.size.height.value() * 0.5,
    );
    h.pump_until_idle(40);
    {
        let slot1 = widget_ref(&h, &pane_id)
            .root_view()
            .table()
            .slot_for_visible(1)
            .expect("newly pinned slot 1");
        let pin1_icon = slot1.pin_icon_node(h.window()).expect("pin 1 icon");
        let img1 = h
            .window()
            .image_content(pin1_icon)
            .expect("newly pinned slot 1");
        assert_eq!(img1.resource_id, IconName::PinFill.resource_id());
        assert!(pin_color_close(img1.tint, accent));
        assert!((img1.tint.alpha() - 1.0).abs() <= 0.01);
    }
}

fn build_overnight_countdown_calendar() -> MarketCalendarState {
    let mon_schedule = vec![SessionWindow {
        kind: MarketSessionKind::Overnight,
        start_min: 0,
        end_min: 24 * 60,
    }];
    let tue_schedule = vec![SessionWindow {
        kind: MarketSessionKind::Open,
        start_min: 0,
        end_min: 10,
    }];
    let week = WeeklySchedule {
        mon: mon_schedule,
        tue: tue_schedule.clone(),
        wed: tue_schedule.clone(),
        thu: tue_schedule.clone(),
        fri: tue_schedule,
        sat: Vec::new(),
        sun: Vec::new(),
    };
    let doc = MarketCalendarDocument {
        schema_version: MARKET_CALENDAR_SCHEMA_VERSION,
        generated_at_ms: DEFAULT_NOW_MS,
        coverage: CalendarCoverage {
            from: SmolStr::new_static("2025-01-01"),
            to: SmolStr::new_static("2028-12-31"),
        },
        markets: vec![MarketCalendarEntry {
            mic: SmolStr::new_static("XNYS"),
            group: MarketGroup::Americas,
            timezone: SmolStr::new_static("Etc/UTC"),
            schedule: week,
            overrides: Vec::new(),
        }],
    };
    let compiled = CompiledMarketCalendar::compile(2, doc).expect("compile calendar");
    MarketCalendarState {
        calendar: Arc::new(compiled),
        generation: 2,
        source_tier: kytrix_model::calendar::CalendarSourceTier::RemoteFresh,
        syncing: false,
        last_synced_at_ms: Some(ts(DEFAULT_NOW_MS)),
        last_error: None,
    }
}

#[test]
fn probe_8_preview_card_zh_en_typography_and_long_countdown_alignment() {
    let test_now_ms = 1_778_457_601_000;
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session(10)));
    hub.set_market_calendar(build_overnight_countdown_calendar());
    let cat = sample_catalog();
    hub.state.write().market_indices_catalog = Ok(Some(cat.clone()));
    seed_sample_quotes(&hub, test_now_ms);

    let cfg = MarketIndicesConfig {
        selection: selection_from_catalog(&cat, 4),
        view: MarketIndicesView::Table,
        group_by_category: false,
        ..MarketIndicesConfig::default()
    };
    let clock = Arc::new(ManualMarketIndicesClock::from_i64(test_now_ms));
    let (mut h, pane_id) = make_harness(hub, clock, cfg, (1100.0, 760.0), Some("acct_1"));
    wait_catalog_ready(&mut h, &pane_id);
    wait_quote_ready(&mut h, &pane_id, "SPX");

    let slot_r = h.rect_of(widget_ref(&h, &pane_id).root_view().table().table_slot());
    h.hover(
        slot_r.origin.x.value() + 160.0,
        slot_r.origin.y.value() + 18.0,
    );
    h.pump_frames(15, 16.6);

    let assert_preview_session_row = |harness: &widget::headless::harness::WidgetHarness,
                                      lbl_txt: &str,
                                      val_txt: &str,
                                      tag: &str| {
        let preview_root = widget_ref(harness, &pane_id)
            .root_view()
            .preview_card()
            .root()
            .expect("preview card root");
        let root_r = harness.visual_rect_of(preview_root);
        let nodes = harness.dom_nodes();
        let session_lbl = nodes
            .iter()
            .find(|n| {
                n.visible
                    && is_descendant(harness.window(), n.id, preview_root)
                    && n.text.as_deref() == Some(lbl_txt)
            })
            .unwrap_or_else(|| panic!("{tag}: missing session_lbl {lbl_txt:?}"));
        let session_val = nodes
            .iter()
            .find(|n| {
                n.visible
                    && is_descendant(harness.window(), n.id, preview_root)
                    && n.text.as_deref() == Some(val_txt)
                    && (n.y - session_lbl.y).abs() < 8.0
            })
            .unwrap_or_else(|| panic!("{tag}: missing session_val {val_txt:?}"));
        let countdown_val = nodes
            .iter()
            .find(|n| {
                n.visible
                    && is_descendant(harness.window(), n.id, preview_root)
                    && n.id != session_lbl.id
                    && n.id != session_val.id
                    && (n.y - session_lbl.y).abs() < 8.0
                    && n.text.as_deref().is_some_and(|t| !t.is_empty())
            })
            .unwrap_or_else(|| panic!("{tag}: missing countdown_val"));

        let meta_style = Theme::dark().text_style(TextRole::Meta, Color::WHITE);
        for node in [session_lbl.id, session_val.id, countdown_val.id] {
            let style = harness
                .window()
                .text_content(node)
                .and_then(|c| c.style_override.as_ref())
                .expect("styled text");
            assert_eq!(style.font_size, meta_style.font_size, "{tag}");
            assert_eq!(style.family_role, FontFamilyRole::Sans, "{tag}");
            assert_eq!(style.font_weight, 400, "{tag}");
            assert!(
                (style.line_height - meta_style.line_height).abs() < 1e-4,
                "{tag}"
            );
            assert!(style.tabular_nums, "{tag}");
        }

        assert!(
            countdown_val
                .text
                .as_deref()
                .is_some_and(|t| t.contains("23h 59m")),
            "{tag}: expected 24h long countdown, got {:?}",
            countdown_val.text
        );
        let cy_lbl = session_lbl.y + session_lbl.height * 0.5;
        let cy_val = session_val.y + session_val.height * 0.5;
        let cy_cd = countdown_val.y + countdown_val.height * 0.5;
        assert!(
            (cy_lbl - cy_val).abs() <= 0.5,
            "{tag}: cy_lbl={cy_lbl} cy_val={cy_val}"
        );
        assert!(
            (cy_val - cy_cd).abs() <= 0.5,
            "{tag}: cy_val={cy_val} cy_cd={cy_cd}"
        );
        assert!(
            session_lbl.x + session_lbl.width <= session_val.x + 0.5,
            "{tag}: lbl overlaps val: lbl=({},{}) val=({},{}) cd={:?}",
            session_lbl.x,
            session_lbl.width,
            session_val.x,
            session_val.width,
            countdown_val.text
        );
        assert!(
            session_val.x + session_val.width <= countdown_val.x + 0.5,
            "{tag}: val overlaps countdown"
        );
        assert!(
            countdown_val.x + countdown_val.width
                <= root_r.origin.x.value() + root_r.size.width.value() + 0.5,
            "{tag}: countdown overflows card"
        );
    };

    assert_preview_session_row(&h, "Session", "Overnight", "en_long_countdown");

    h.set_language(Locale::ZhCn);
    h.pump_until_idle(40);
    assert_preview_session_row(&h, "交易时段", "夜盘", "zh_long_countdown");
    assert_no_overlap(&h);
}

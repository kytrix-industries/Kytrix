use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use crate::{
    finance::{
        data_grid::{DataGrid, DataGridModel, DataGridRowKind, GridColumn},
        gauge::{ArcGauge, ArcGaugeState},
        mode_glyph::{MarketModeGlyph, MarketModeGlyphKind},
        treemap::{TreemapItem, TreemapPool, TreemapTone},
    },
    headless::{HeadlessApp, HeadlessBackend},
    kit::{context::UiContext, surface::CanvasRoot},
    math::{LogicalSize, ScaleFactor, px},
    style::LayoutStyle,
    theme::{MarketColorScheme, TextRole, Theme, ThemeConfig},
};

#[test]
fn treemap_pool_cache_epsilon_paint_only_subtitle_and_a11y_gate() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "treemap-perf",
            LogicalSize::new(px(480.0), px(320.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let mut items: Vec<TreemapItem> = (0..4)
        .map(|i| TreemapItem {
            id: format!("id-{i}").into(),
            title: format!("BTC{i}").into(),
            subtitle: format!("+2.{i}0%").into(),
            weight: 1000.0 / (i as f64 + 1.0),
            tone: if i % 2 == 0 {
                TreemapTone::Up
            } else {
                TreemapTone::Down
            },
        })
        .collect();

    let mut pool = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
        let mut pool = TreemapPool::mount(&mut ctx, root, None);
        let fitted = pool.sync(
            &mut ctx,
            &items,
            LogicalSize::new(px(360.0), px(200.0)),
            4,
            None,
        );
        assert_eq!(fitted.len(), 4);
        pool
    };
    let _ = app.step_window(wid, 16.0).expect("init");

    items[0].weight = 1000.01;
    items[0].subtitle = "+2.95%".into();
    {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let _ = pool.sync(
            &mut ctx,
            &items,
            LogicalSize::new(px(360.1), px(200.05)),
            4,
            None,
        );
    }
    let tick_out = app.step_window(wid, 16.0).expect("tiny tick");
    assert!(!tick_out.did_layout);
    let tile0 = app.window(wid).expect("w").children(pool.root())[0];
    assert_eq!(
        app.window(wid).expect("w").a11y_label(tile0),
        Some("BTC0 +2.00%")
    );

    app.activate_a11y(wid);
    {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let _ = pool.sync(
            &mut ctx,
            &items,
            LogicalSize::new(px(360.1), px(200.05)),
            4,
            None,
        );
    }
    assert_eq!(
        app.window(wid).expect("w").a11y_label(tile0),
        Some("BTC0 +2.95%")
    );

    items[0].title = "ETH0".into();
    items[0].subtitle = "+12.95%".into();
    items[0].weight = 2000.0;
    {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let _ = pool.sync(
            &mut ctx,
            &items,
            LogicalSize::new(px(380.0), px(210.0)),
            4,
            Some(0),
        );
    }
    assert_eq!(
        app.window(wid).expect("w").a11y_label(tile0),
        Some("ETH0 +12.95%")
    );

    {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let empty = pool.sync(
            &mut ctx,
            &[],
            LogicalSize::new(px(380.0), px(210.0)),
            4,
            None,
        );
        assert!(empty.is_empty());
        let empty_cached = pool.sync(
            &mut ctx,
            &[],
            LogicalSize::new(px(380.0), px(210.0)),
            4,
            None,
        );
        assert!(empty_cached.is_empty());
        let nan_empty = pool.sync(
            &mut ctx,
            &items,
            LogicalSize::new(px(f32::NAN), px(200.0)),
            4,
            None,
        );
        assert!(nan_empty.is_empty());
        pool.set_visible(ctx.window, true);
        pool.set_visible(ctx.window, false);
        pool.set_visible(ctx.window, false);
        pool.set_visible(ctx.window, true);
    }
}

#[test]
fn data_grid_pooled_gpu_translate_subrow_scroll_span_modes_and_click() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "datagrid-pool",
            LogicalSize::new(px(560.0), px(360.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let clicked = Rc::new(Cell::new(None));
    let cell_renders = Rc::new(Cell::new(0usize));
    let grid = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
        let cols = vec![
            GridColumn::new("sym", "Sym", 1.0).fixed(px(120.0)),
            GridColumn::new("val", "Val", 1.0).numeric(),
        ];
        let clk = Rc::clone(&clicked);
        DataGrid::new(cols)
            .on_row_click(Some(Rc::new(RefCell::new(move |idx| clk.set(Some(idx))))))
            .mount(&mut ctx, root)
    };
    let mut model = DataGridModel::uniform(100, px(28.0), px(140.0));
    model.selected_row = Some(2);
    {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let cr = Rc::clone(&cell_renders);
        let (range, rows) = grid.sync_rows(
            &mut ctx,
            &model,
            |r| match r % 4 {
                0 => DataGridRowKind::SpanHeader(format!("Hdr {r}").into()),
                1 => DataGridRowKind::SpanNotice(format!("Notice {r}").into()),
                _ => DataGridRowKind::Cells,
            },
            move |ctx, cell, r, c, _| {
                cr.set(cr.get() + 1);
                ctx.text(
                    cell,
                    format!("R{r}C{c}"),
                    TextRole::Numeric,
                    ctx.theme.palette.text_primary,
                );
            },
        );
        assert_eq!(range.start, 0);
        assert_eq!(rows.len(), range.len());
    }
    let _ = app.step_window(wid, 16.0).expect("init");

    cell_renders.set(0);
    model.scroll_y = px(12.0);
    model.selected_row = Some(3);
    let rows_sub = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let cr = Rc::clone(&cell_renders);
        let (_, rows) = grid.sync_rows(
            &mut ctx,
            &model,
            |_| DataGridRowKind::Cells,
            move |_, _, _, _, _| cr.set(cr.get() + 1),
        );
        rows
    };
    assert_eq!(cell_renders.get(), 0);
    let sub_out = app.step_window(wid, 16.0).expect("subrow");
    assert!(!sub_out.did_layout);
    let ty0 = app
        .window(wid)
        .expect("w")
        .node_motion(rows_sub[0])
        .translate
        .y;
    assert!((ty0 - (-12.0)).abs() < 0.05);

    let cell_row_rect = app.window(wid).expect("w").node_screen_rect(rows_sub[2]);
    let ty2 = app
        .window(wid)
        .expect("w")
        .node_motion(rows_sub[2])
        .translate
        .y;
    app.click(
        wid,
        cell_row_rect.center().x.0,
        cell_row_rect.center().y.0 + ty2,
    );
    let _ = app.step_window(wid, 16.0).expect("click row 2");
    assert_eq!(clicked.get(), Some(2));

    app.activate_a11y(wid);
    model.scroll_y = px(28.0 * 10.0);
    {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let _ = grid.sync_rows(
            &mut ctx,
            &model,
            |r| match r % 3 {
                0 => DataGridRowKind::SpanHeader(format!("H{r}").into()),
                1 => DataGridRowKind::SpanNotice(format!("N{r}").into()),
                _ => DataGridRowKind::Cells,
            },
            |ctx, cell, r, c, _| {
                ctx.text(
                    cell,
                    format!("R{r}C{c}"),
                    TextRole::Numeric,
                    ctx.theme.palette.text_primary,
                );
            },
        );
    }

    grid.invalidate_rows();
    model.list.item_height = px(30.0);
    model.scroll_y = px(f32::NAN);
    {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let _ = grid.sync_rows(
            &mut ctx,
            &model,
            |_| DataGridRowKind::Cells,
            |ctx, cell, r, c, _| {
                ctx.text(
                    cell,
                    format!("N{r}C{c}"),
                    TextRole::Numeric,
                    ctx.theme.palette.text_primary,
                );
            },
        );
        grid.sync_theme(ctx.window, &theme);
    }

    let small_model = DataGridModel::uniform(2, px(30.0), px(140.0));
    let empty_model = DataGridModel::uniform(0, px(30.0), px(140.0));
    {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let (_, r_small) = grid.sync_rows(
            &mut ctx,
            &small_model,
            |_| DataGridRowKind::Cells,
            |_, _, _, _, _| {},
        );
        assert_eq!(r_small.len(), 2);
        let (r_empty, rows_empty) = grid.sync_rows(
            &mut ctx,
            &empty_model,
            |_| DataGridRowKind::Cells,
            |_, _, _, _, _| {},
        );
        assert!(r_empty.is_empty() && rows_empty.is_empty());
    }
}

#[test]
fn mode_glyph_noop_guard_and_theme_change() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "mode-glyph-guard",
            LogicalSize::new(px(240.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme_intl = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::International,
        reduce_motion: true,
    });
    let theme_asia = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::Asia,
        reduce_motion: true,
    });
    let mut glyph = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme_intl));
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().row());
        MarketModeGlyph::new(MarketModeGlyphKind::OrderBookBoth)
            .active(true)
            .mount(&mut ctx, root)
    };
    let _ = app.step_window(wid, 16.0).expect("init");
    {
        let w = app.window_mut(wid).expect("w");
        assert!(!glyph.sync(w, &theme_intl, true));
    }
    let noop_out = app.step_window(wid, 16.0).expect("noop");
    assert!(noop_out.idle);
    {
        let w = app.window_mut(wid).expect("w");
        assert!(glyph.sync(w, &theme_intl, false));
        assert!(!glyph.sync(w, &theme_intl, false));
        assert!(glyph.sync(w, &theme_asia, false));
        w.remove_node(glyph.node());
        assert!(!glyph.sync(w, &theme_intl, true));
    }
}

#[test]
fn arc_gauge_paint_only_same_digits_and_sub_integer_skip() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "gauge-paint-only",
            LogicalSize::new(px(300.0), px(220.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::International,
        reduce_motion: true,
    });
    let mut gauge = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
        ArcGauge::new(52.1, "Neutral", px(180.0), px(120.0)).mount(&mut ctx, root)
    };
    let _ = app.step_window(wid, 16.0).expect("init");

    let ver0 = app
        .window(wid)
        .expect("w")
        .text_content(gauge.score_node())
        .expect("score")
        .version;
    {
        let w = app.window_mut(wid).expect("w");
        assert!(gauge.set_state(w, ArcGaugeState::new(52.2, "Neutral"), &theme));
        assert_eq!(
            w.text_content(gauge.score_node()).expect("score").version,
            ver0
        );
    }
    let sub_int_out = app.step_window(wid, 16.0).expect("sub-int");
    assert!(!sub_int_out.did_layout);

    {
        let w = app.window_mut(wid).expect("w");
        assert!(gauge.set_state(w, ArcGaugeState::new(58.0, "Neutral"), &theme));
        assert_eq!(w.text(gauge.score_node()), Some("58"));
    }
    let same_digits_out = app.step_window(wid, 16.0).expect("same digits");
    assert!(!same_digits_out.did_layout);

    {
        let w = app.window_mut(wid).expect("w");
        assert!(gauge.set_state(w, ArcGaugeState::new(9.0, "Neutral"), &theme));
        assert_eq!(w.text(gauge.score_node()), Some("9"));
    }
    let _ = app.step_window(wid, 16.0).expect("2 to 1 digit");

    {
        let w = app.window_mut(wid).expect("w");
        assert!(gauge.set_state(w, ArcGaugeState::new(4.0, "Neutral"), &theme));
        assert_eq!(w.text(gauge.score_node()), Some("4"));
    }
    let one_digit_out = app.step_window(wid, 16.0).expect("1 to 1 digit");
    assert!(!one_digit_out.did_layout);

    {
        let w = app.window_mut(wid).expect("w");
        assert!(gauge.set_state(w, ArcGaugeState::new(100.0, "Neutral"), &theme));
        assert_eq!(w.text(gauge.score_node()), Some("100"));
    }
    let _ = app.step_window(wid, 16.0).expect("1 to 3 digits");
}

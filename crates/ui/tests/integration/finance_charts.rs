use std::{cell::RefCell, rc::Rc};

use ui::{
    chart::{
        ActiveBarGlow, ActiveBarGlowShape, ArcLayer, BarInstance, ChartContent, ChartLayer,
        ColoredMesh, ColoredVertex, DiscInstance, PolylineLayer, TessellatedChart,
    },
    color::Color,
    finance::{
        data_grid::{DataGrid, DataGridModel, DataGridRowKind, GridColumn},
        depth_bar::{DepthRow, DepthSide},
        gauge::{ArcGauge, ArcGaugeState, DEFAULT_BAND_THRESHOLDS, band_index_for_score},
        numeric::NumericText,
        plot_frame::{
            PlotRect, PlotTooltipLine, PlotTooltipPlacement, compute_nice_scale,
            mount_clamped_tooltip, push_horizontal_grid, push_vertical_crosshair,
        },
        treemap::{
            COMPACT_TILE_PAD_X, MAX_DETAIL_FS, MAX_SUBTITLE_FS, MAX_TITLE_FS, MIN_TITLE_FS,
            TILE_PAD_X, TILE_PAD_Y, TREEMAP_GROUP_GUTTER, TREEMAP_GROUP_HEADER_H,
            TREEMAP_GROUP_PAD_BOTTOM, TREEMAP_GROUP_PAD_X, TREEMAP_GUTTER, TreemapCallbacks,
            TreemapColor, TreemapFitMode, TreemapGroup, TreemapItem, TreemapPool, TreemapView,
            compute_treemap_layout, compute_treemap_layout_into, fit_grouped_treemap,
            fit_grouped_treemap_with_mode, fit_treemap_top_k, tile_pad_x,
        },
    },
    headless::{HeadlessApp, HeadlessBackend},
    kit::{context::UiContext, surface::CanvasRoot},
    math::{LogicalEdges, LogicalPoint, LogicalRect, LogicalSize, ScaleFactor, clamp_f32, px},
    style::LayoutStyle,
    text::shaper::{TextAlign, TextOverflow, TextShaper, TextWrap},
    theme::{TextRole, Theme},
};

#[test]
fn nice_scale_plot_rect_treemap_layout_and_top_k_fit() {
    let s1 = compute_nice_scale(100.0, 200.0, 5);
    assert!(s1.max >= 200.0 && s1.min <= 100.0 && !s1.ticks.is_empty());
    let s_nan = compute_nice_scale(f64::NAN, 10.0, 4);
    assert!(s_nan.min.is_finite() && s_nan.max.is_finite());
    let s_const = compute_nice_scale(42.0, 42.0, 4);
    assert!(s_const.max > s_const.min);
    let _ = compute_nice_scale(-1e9, 1e9, 2);

    let plot = PlotRect::new(10.0, 20.0, 200.0, 100.0);
    let y_mid = plot.value_to_y(150.0, 100.0, 200.0);
    assert!((y_mid - 70.0).abs() < 1.0);
    let x0 = plot.index_to_x(0, 10);
    assert_eq!(plot.x_to_index(x0, 10), Some(0));
    assert!(plot.x_to_index(0.0, 0).is_none());

    let mut content = ChartContent::default();
    push_horizontal_grid(
        &mut content,
        plot,
        &[100.0, 150.0, 200.0],
        Color::WHITE,
        true,
    );
    push_vertical_crosshair(&mut content, plot, 50.0, Color::WHITE);
    assert!(!content.layers.is_empty());

    let bounds = LogicalRect::new(px(0.0), px(0.0), px(400.0), px(300.0));
    let weights = [500.0, 250.0, 125.0, 62.5, 1e-309];
    let rects = compute_treemap_layout(&weights, bounds, 2.0);
    let mut into_buf = Vec::new();
    compute_treemap_layout_into(&weights, bounds, 2.0, &mut into_buf);
    assert_eq!(rects.len(), into_buf.len());
    for r in &rects {
        assert!(r.rect.size.width.0 >= 0.0 && r.rect.size.height.0 >= 0.0);
    }

    let items: Vec<TreemapItem> = (0..12)
        .map(|i| TreemapItem {
            id: format!("id-{i}").into(),
            title: format!("SYM{i}").into(),
            subtitle: if i == 0 { "".into() } else { "+1.5%".into() },
            detail: if i == 1 { "$1.2B".into() } else { "".into() },
            weight: 100.0 / (i as f64 + 1.0),
            color: match i % 3 {
                0 => TreemapColor::up(1.0),
                1 => TreemapColor::down(1.0),
                _ => TreemapColor::Neutral,
            },
            highlighted: i == 1,
            dimmed: false,
        })
        .collect();
    let mut scratch = Vec::new();
    let mut fitted = Vec::new();
    fit_treemap_top_k(&items, bounds, TREEMAP_GUTTER, 8, &mut scratch, &mut fitted);
    assert!(fitted.len() <= 8);

    let groups = vec![
        TreemapGroup {
            id: "g0".into(),
            title: "Group 0".into(),
            meta: "+1.2%".into(),
            color: TreemapColor::up(0.6),
            weight: 200.0,
            items_range: 0..6,
        },
        TreemapGroup {
            id: "g1".into(),
            title: "Group 1".into(),
            meta: "-0.5%".into(),
            color: TreemapColor::down(0.4),
            weight: 100.0,
            items_range: 6..12,
        },
    ];
    let mut fg = Vec::new();
    let mut ft = Vec::new();
    fit_grouped_treemap(&items, &groups, bounds, 12, &mut fg, &mut ft);
    assert_eq!(fg.len(), 2);
    assert!(!ft.is_empty());
    assert!(ft.iter().all(|t| t.title_font_size.is_some()));

    fit_grouped_treemap_with_mode(
        &items,
        &groups,
        bounds,
        12,
        TreemapFitMode::KeepAllHideOverflowLabels,
        &mut fg,
        &mut ft,
    );
    assert_eq!(fg.len(), 2);
    assert_eq!(ft.len(), 12);
}

#[test]
fn treemap_narrow_wday_and_grouped_prune_fit_modes() {
    assert_eq!(MIN_TITLE_FS, 8.0);
    assert_eq!(tile_pad_x(34.0), COMPACT_TILE_PAD_X);
    assert_eq!(tile_pad_x(56.0), TILE_PAD_X);

    let items = vec![
        TreemapItem {
            id: "NVDA".into(),
            title: "NVDA".into(),
            subtitle: "+4.20%".into(),
            detail: "$28.4B".into(),
            weight: 300.0,
            color: TreemapColor::up(0.9),
            highlighted: false,
            dimmed: false,
        },
        TreemapItem {
            id: "WDAY".into(),
            title: "WDAY".into(),
            subtitle: "2.1x".into(),
            detail: "".into(),
            weight: 35.0,
            color: TreemapColor::relative_volume(2.1, 3.0),
            highlighted: false,
            dimmed: false,
        },
        TreemapItem {
            id: "TAIL".into(),
            title: "VERYLONGUNFITTABLETAIL".into(),
            subtitle: "-1.50%".into(),
            detail: "".into(),
            weight: 0.5,
            color: TreemapColor::down(0.6),
            highlighted: false,
            dimmed: false,
        },
        TreemapItem {
            id: "TINYGRP".into(),
            title: "EXTREMELYLONGTICKER".into(),
            subtitle: "+0.20%".into(),
            detail: "".into(),
            weight: 6.0,
            color: TreemapColor::Neutral,
            highlighted: false,
            dimmed: false,
        },
    ];
    let groups = vec![
        TreemapGroup {
            id: "tech".into(),
            title: "Technology".into(),
            meta: "+2.8%".into(),
            color: TreemapColor::up(0.7),
            weight: 335.5,
            items_range: 0..3,
        },
        TreemapGroup {
            id: "micro".into(),
            title: "Micro".into(),
            meta: "+0.2%".into(),
            color: TreemapColor::Neutral,
            weight: 6.0,
            items_range: 3..4,
        },
    ];

    let mut scratch = Vec::new();
    let mut fitted = Vec::new();
    fit_treemap_top_k(
        &items[1..2],
        LogicalRect::new(px(0.0), px(0.0), px(36.0), px(112.0)),
        TREEMAP_GUTTER,
        1,
        &mut scratch,
        &mut fitted,
    );
    assert_eq!(fitted.len(), 1);
    let wday_fs = fitted[0].title_font_size.expect("WDAY 34x110 fits");
    assert!(wday_fs >= MIN_TITLE_FS);

    let mut fg = Vec::new();
    let mut ft = Vec::new();
    let bounds = LogicalRect::new(px(0.0), px(0.0), px(420.0), px(260.0));
    fit_grouped_treemap(&items, &groups, bounds, 20, &mut fg, &mut ft);
    assert_eq!(fg.len(), 1);
    assert_eq!(fg[0].group_index, 0);
    assert_eq!(ft.len(), 2);
    assert!(ft.iter().all(|t| t.title_font_size.is_some()));

    fit_grouped_treemap_with_mode(
        &items,
        &groups,
        bounds,
        20,
        TreemapFitMode::KeepAllHideOverflowLabels,
        &mut fg,
        &mut ft,
    );
    assert_eq!(fg.len(), 2);
    assert_eq!(ft.len(), 4);

    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "treemap-int-wday",
            LogicalSize::new(px(460.0), px(300.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let mut pool = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, std::sync::Arc::clone(&theme));
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column().fill());
        let mut pool = TreemapPool::mount(&mut ctx, root, TreemapCallbacks::default());
        let f = pool.sync_with_mode(
            &mut ctx,
            &items,
            &groups,
            LogicalSize::new(px(420.0), px(260.0)),
            20,
            TreemapFitMode::PruneToFitTitle,
            None,
        );
        assert!(f.iter().all(|t| t.title_font_size.is_some()));
        assert_eq!(pool.fitted_groups().len(), 1);
        pool
    };
    let _ = app.step_window(wid, 16.0).expect("step");

    let mut shaper = TextShaper::new();
    {
        let w = app.window(wid).expect("w");
        let tile_nodes = w.children(pool.tiles_layer());
        for (idx, ft) in pool.fitted().iter().enumerate() {
            let pad = tile_pad_x(ft.rect.size.width.0);
            assert_eq!(
                w.layout_style(tile_nodes[idx]).expect("ls").taffy.padding,
                LayoutStyle::default()
                    .padding(LogicalEdges::xy(px(pad), px(TILE_PAD_Y)))
                    .taffy
                    .padding
            );
            let title_node = w.children(tile_nodes[idx])[0];
            let content = w.text_content(title_node).expect("txt");
            let style = content.style_override.as_ref().expect("st");
            let shaped = shaper.shape(&content.text, &[], style, None);
            assert!(shaped.width <= ft.rect.size.width.0 - 2.0 * pad);
            assert!(shaped.height <= ft.rect.size.height.0 - 2.0 * TILE_PAD_Y);
        }
    }

    {
        let w = app.window_mut(wid).expect("w");
        pool.set_hovered(w, &theme, &items, Some(1));
        pool.sync_visual_states(w, &theme, &items, Some(1));
    }
    let hov = app.step_window(wid, 16.0).expect("hover");
    assert!(!hov.did_layout);
}

#[test]
fn data_grid_50k_arc_gauge_depth_row_numeric_text_and_treemap_pool() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "finance-widgets",
            LogicalSize::new(px(800.0), px(640.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let tm_items: Vec<TreemapItem> = (0..6)
        .map(|i| TreemapItem {
            id: format!("sym-{i}").into(),
            title: format!("BTC{i}").into(),
            subtitle: if i % 2 == 0 {
                "+2.1%".into()
            } else {
                "-1.4%".into()
            },
            detail: if i == 0 { "$5.0B".into() } else { "".into() },
            weight: 100.0 / (i as f64 + 1.0),
            color: if i % 2 == 0 {
                TreemapColor::up(0.8)
            } else {
                TreemapColor::down(0.6)
            },
            highlighted: false,
            dimmed: false,
        })
        .collect();
    let (grid, mut gauge, depth_bid, mut pool) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, std::sync::Arc::clone(&theme));
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default().column().gap(px(0.0), px(8.0)),
        );

        let cols = vec![
            GridColumn::new("sym", "Symbol", 1.2).fixed(px(120.0)),
            GridColumn::new("px", "Price", 1.0).right().numeric(),
            GridColumn::new("st", "Side", 0.8).center(),
        ];
        let mut model = DataGridModel::uniform(50_000, px(28.0), px(240.0));
        model.scroll_to(px(f32::NAN));
        model.scroll_to(px(1000.0));
        let grid = DataGrid::new(cols)
            .on_row_click(Some(Rc::new(RefCell::new(|_| {}))))
            .on_scroll(Some(Rc::new(RefCell::new(|_| {}))))
            .on_scroll_to(Some(Rc::new(RefCell::new(|_| {}))))
            .mount(&mut ctx, root);
        let (_range, rows) = grid.sync_rows(
            &mut ctx,
            &model,
            |r| match r % 5 {
                0 => DataGridRowKind::SpanHeader("Group A".into()),
                1 => DataGridRowKind::SpanNotice("Notice row".into()),
                _ => DataGridRowKind::Cells,
            },
            |ctx, cell, r, c, _| {
                if c == 0 {
                    ctx.mount_text(
                        cell,
                        format!("ASSET-{r}"),
                        TextRole::Numeric,
                        ctx.theme.palette.text_primary,
                        LayoutStyle::default(),
                    );
                } else {
                    NumericText::raw("98,432.50")
                        .dim_trailing_zeros(true)
                        .mount(ctx, cell, LayoutStyle::default());
                }
            },
        );
        assert!(rows.len() <= 24);

        let gauge = ArcGauge::new(72.0, "Health", px(160.0), px(100.0))
            .yesterday_score(Some(68.0))
            .mount(&mut ctx, root);
        let _small_gauge = ArcGauge::new(120.0, "Small", px(40.0), px(40.0)).mount(&mut ctx, root);
        let depth_bid = DepthRow::new("98,400.0", "1.25", "123K", 0.45, DepthSide::Bid)
            .flash(true)
            .mount_with(&mut ctx, root, || {});
        DepthRow::new("98,500.0", "0.80", "80K", 0.0, DepthSide::Ask)
            .flash(false)
            .mount(&mut ctx, root);

        let (_tm_root, _rects) =
            TreemapView::new(&tm_items, LogicalSize::new(px(300.0), px(160.0)))
                .hovered(Some(0))
                .mount(&mut ctx, root, Some(Rc::new(RefCell::new(|_| {}))));

        let mut pool = TreemapPool::mount(
            &mut ctx,
            root,
            TreemapCallbacks {
                on_hover: Some(Rc::new(RefCell::new(|_| {}))),
                ..Default::default()
            },
        );
        let _ = pool.sync(
            &mut ctx,
            &tm_items,
            LogicalSize::new(px(320.0), px(140.0)),
            6,
            Some(0),
        );
        let _ = pool.sync_with_mode(
            &mut ctx,
            &tm_items[..3],
            &[],
            LogicalSize::new(px(280.0), px(120.0)),
            3,
            TreemapFitMode::KeepAllHideOverflowLabels,
            None,
        );
        pool.set_hovered(ctx.window, &theme, &tm_items, Some(1));
        pool.sync_visual_states(ctx.window, &theme, &tm_items, Some(1));
        assert!(!pool.fitted().is_empty());

        let tp_col = ctx.theme.palette.text_primary;
        let _ = mount_clamped_tooltip(
            &mut ctx,
            root,
            PlotTooltipPlacement {
                container_w: 800.0,
                container_h: 640.0,
                anchor_x: 780.0,
                anchor_y: 20.0,
            },
            "98,400".into(),
            &[PlotTooltipLine {
                label: "Price".into(),
                value: "98,400".into(),
                color: tp_col,
            }],
        );
        let _ = mount_clamped_tooltip(
            &mut ctx,
            root,
            PlotTooltipPlacement {
                container_w: 800.0,
                container_h: 640.0,
                anchor_x: 10.0,
                anchor_y: 620.0,
            },
            "Bottom".into(),
            &[],
        );
        (grid, gauge, depth_bid, pool)
    };
    let _ = app.step_window(wid, 16.0).expect("init");
    let _ = app.step_window(wid, 16.0).expect("idle check");
    {
        let w = app.window_mut(wid).expect("w");
        gauge.set_state(w, ArcGaugeState::new(85.0, "Health"), &theme);
        grid.sync_theme(w, &theme);
        pool.set_visible(w, false);
        pool.set_visible(w, true);
        let _ = (grid.body_host(), grid.scrollbar(), gauge.root());
    }
    let _ = app.step_window(wid, 16.0).expect("update");
    let _ = (grid.root(), depth_bid, pool.root());
}

#[test]
fn chart_candles_hollow_ohlc_discs_mesh_dash_and_active_glows() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "charts",
            LogicalSize::new(px(480.0), px(360.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
        let mut content = ChartContent::default();
        content.layers.push(ChartLayer::Bars(vec![
            BarInstance::candle(20.0, 8.0, 120.0, 160.0, 100.0, 180.0, Color::hex(0x2EA043))
                .with_glow(4.0, 0.4),
            BarInstance::hollow_candle(
                40.0,
                8.0,
                1.5,
                150.0,
                110.0,
                95.0,
                175.0,
                Color::hex(0xF85149),
            )
            .with_glow(3.0, 0.35),
            BarInstance::ohlc_bar(
                60.0,
                8.0,
                1.5,
                130.0,
                145.0,
                110.0,
                170.0,
                Color::hex(0x58A6FF),
            ),
        ]));
        content.push_polyline(
            PolylineLayer::new(
                vec![
                    LogicalPoint::new(px(10.0), px(150.0)),
                    LogicalPoint::new(px(80.0), px(120.0)),
                    LogicalPoint::new(px(150.0), px(140.0)),
                ],
                px(2.0),
                Color::hex(0x58A6FF),
            )
            .with_dash(6.0, 4.0)
            .with_glow(6.0, 0.4),
        );
        content.push_discs(vec![DiscInstance {
            center: LogicalPoint::new(px(100.0), px(100.0)),
            radius: 4.0,
            color: Color::WHITE,
            glow: Some((4.0, 0.4)),
        }]);
        content.push_mesh(ColoredMesh::area_strip(
            &[
                LogicalPoint::new(px(10.0), px(80.0)),
                LogicalPoint::new(px(40.0), px(60.0)),
                LogicalPoint::new(px(70.0), px(90.0)),
            ],
            120.0,
            Color::hex(0x2EA043).with_opacity(0.4),
            Color::TRANSPARENT,
        ));
        content.push_mesh(ColoredMesh {
            vertices: vec![
                ColoredVertex::new(10.0, 10.0, Color::hex(0x2EA043)),
                ColoredVertex::new(50.0, 10.0, Color::hex(0x2EA043)),
                ColoredVertex::new(30.0, 40.0, Color::hex(0x2EA043)),
            ],
            indices: vec![0, 1, 2, 999],
        });
        for shape in [
            ActiveBarGlowShape::SolidCandle {
                x_center: 20.0,
                body_width: 8.0,
                open_y: 120.0,
                close_y: 160.0,
                wick_width: 1.5,
                wick_top: 100.0,
                wick_bottom: 180.0,
            },
            ActiveBarGlowShape::HollowCandle {
                x_center: 40.0,
                body_width: 8.0,
                stroke_width: 1.5,
                wick_width: 1.5,
                open_y: 150.0,
                close_y: 110.0,
                wick_top: 95.0,
                wick_bottom: 175.0,
            },
            ActiveBarGlowShape::OhlcBar {
                x_center: 60.0,
                body_width: 8.0,
                stroke_width: 1.5,
                open_y: 130.0,
                close_y: 145.0,
                wick_top: 110.0,
                wick_bottom: 170.0,
            },
            ActiveBarGlowShape::SegmentTip {
                tip: LogicalPoint::new(px(150.0), px(140.0)),
                tip_radius: 3.0,
                stroke_width: 1.5,
                seg1_start: Some(LogicalPoint::new(px(80.0), px(120.0))),
                seg2_start: None,
            },
        ] {
            content.push_active_glow(ActiveBarGlow {
                shape,
                color: Color::hex(0x2EA043),
                inner_sigma: 2.0,
                outer_sigma: 8.0,
                inner_alpha: 0.45,
                outer_alpha: 0.25,
            });
        }
        ctx.mount_chart(
            root,
            content,
            LayoutStyle::default().size(px(400.0), px(300.0)),
        );
    }
    let out = app.step_window(wid, 16.0).expect("chart render");
    assert!(out.render_stats.chart_triangles > 0);
    let _ = TessellatedChart::default();
}

#[test]
fn arc_gauge_bands_yesterday_motion_and_resize() {
    assert_eq!(band_index_for_score(0.0, DEFAULT_BAND_THRESHOLDS), 0);
    assert_eq!(band_index_for_score(19.9, DEFAULT_BAND_THRESHOLDS), 0);
    assert_eq!(band_index_for_score(20.0, DEFAULT_BAND_THRESHOLDS), 1);
    assert_eq!(band_index_for_score(39.9, DEFAULT_BAND_THRESHOLDS), 1);
    assert_eq!(band_index_for_score(40.0, DEFAULT_BAND_THRESHOLDS), 2);
    assert_eq!(band_index_for_score(59.9, DEFAULT_BAND_THRESHOLDS), 2);
    assert_eq!(band_index_for_score(60.0, DEFAULT_BAND_THRESHOLDS), 3);
    assert_eq!(band_index_for_score(79.9, DEFAULT_BAND_THRESHOLDS), 3);
    assert_eq!(band_index_for_score(80.0, DEFAULT_BAND_THRESHOLDS), 4);
    assert_eq!(band_index_for_score(100.0, DEFAULT_BAND_THRESHOLDS), 4);
    assert_eq!(band_index_for_score(f32::NAN, DEFAULT_BAND_THRESHOLDS), 0);

    let cnn = [25, 45, 56, 76];
    assert_eq!(band_index_for_score(24.9, cnn), 0);
    assert_eq!(band_index_for_score(25.0, cnn), 1);
    assert_eq!(band_index_for_score(45.0, cnn), 2);
    assert_eq!(band_index_for_score(55.9, cnn), 2);
    assert_eq!(band_index_for_score(56.0, cnn), 3);
    assert_eq!(band_index_for_score(75.9, cnn), 3);
    assert_eq!(band_index_for_score(76.0, cnn), 4);

    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "gauge",
            LogicalSize::new(px(360.0), px(260.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let mut theme = Theme::dark();

    let (mut gauge, root, arc_id, needle_id, score_id, label_id) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, theme.clone());
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
        let initial = ArcGaugeState::new(35.2, "Fear")
            .yesterday_score(Some(52.0))
            .band_thresholds(cnn);
        let handle = ArcGauge::from_state(initial, px(220.0), px(140.0)).mount(&mut ctx, root);
        let ids = (
            handle.root(),
            handle.arc_node(),
            handle.needle_node(),
            handle.score_node(),
            handle.label_node(),
        );
        (handle, ids.0, ids.1, ids.2, ids.3, ids.4)
    };

    assert_eq!(gauge.width(), px(220.0));
    assert_eq!(gauge.height(), px(140.0));
    assert_eq!(gauge.state().band_thresholds, cnn);
    assert_eq!(gauge.state().yesterday_score, Some(52.0));

    let _ = app.step_window(wid, 16.0).expect("initial gauge frame");

    {
        let w = app.window_mut(wid).expect("w");
        let same = ArcGaugeState::new(35.2, "Fear")
            .yesterday_score(Some(52.0))
            .band_thresholds(cnn);
        assert!(!gauge.set_state(w, same, &theme));
        assert!(!gauge.set_size(w, px(220.0), px(140.0), &theme));

        let updated = ArcGaugeState::new(82.4, "Extreme Greed")
            .yesterday_score(Some(71.0))
            .band_thresholds(DEFAULT_BAND_THRESHOLDS);
        assert!(gauge.set_state(w, updated, &theme));
        assert_eq!(gauge.arc_node(), arc_id);
        assert_eq!(gauge.needle_node(), needle_id);
        assert_eq!(gauge.score_node(), score_id);
        assert_eq!(gauge.label_node(), label_id);
        assert_eq!(w.text(score_id), Some("82"));
        assert_eq!(w.text(label_id), Some("Extreme Greed"));
    }

    let _ = app.step_window(wid, 16.0).expect("mid animation");
    let mid_rot = app
        .window(wid)
        .expect("w")
        .node_motion(needle_id)
        .rotate_rad;
    let _ = app.step_window(wid, 300.0).expect("end animation");
    let end_rot = app
        .window(wid)
        .expect("w")
        .node_motion(needle_id)
        .rotate_rad;
    assert!(end_rot >= mid_rot);

    {
        let w = app.window_mut(wid).expect("w");
        std::sync::Arc::make_mut(&mut theme).config.reduce_motion = true;
        let snapped = ArcGaugeState::new(12.0, "Extreme Fear").band_thresholds([80, 10, 90, 95]);
        assert!(gauge.set_state(w, snapped, &theme));
        let rot = w.node_motion(needle_id).rotate_rad;
        assert!((rot - std::f32::consts::PI * 0.12).abs() < 1e-4);
        assert_eq!(gauge.state().band_thresholds, [80, 80, 90, 95]);

        assert!(gauge.set_size(w, px(280.0), px(170.0), &theme));
        assert_eq!(gauge.width(), px(280.0));
        assert_eq!(gauge.height(), px(170.0));

        assert!(gauge.set_size(w, px(-5.0), px(f32::NAN), &theme));
        assert_eq!(gauge.width(), px(0.0));
        assert_eq!(gauge.height(), px(0.0));

        let mut recolored = theme.clone();
        let recolored_mut = std::sync::Arc::make_mut(&mut recolored);
        recolored_mut.palette.text_primary = Color::hex(0xFFFFFF);
        recolored_mut.palette.sentiment_scale[0] = Color::hex(0xFF0000);
        assert!(gauge.set_size(w, gauge.width(), gauge.height(), &recolored));
        assert!(
            gauge.set_state(
                w,
                ArcGaugeState::new(12.0, "Extreme Fear")
                    .band_thresholds([80, 80, 90, 95])
                    .yesterday_score(None),
                &theme,
            )
        );

        w.remove_node(root);
        assert!(!gauge.set_state(w, ArcGaugeState::new(50.0, "Neutral"), &theme));
        assert!(!gauge.set_size(w, px(200.0), px(120.0), &theme));
    }
}

#[test]
fn arc_gauge_extreme_inputs_tiny_resize_and_reduce_motion_toggle() {
    assert_eq!(band_index_for_score(-5.0, DEFAULT_BAND_THRESHOLDS), 0);
    assert_eq!(band_index_for_score(105.0, DEFAULT_BAND_THRESHOLDS), 4);
    assert_eq!(
        band_index_for_score(f32::INFINITY, DEFAULT_BAND_THRESHOLDS),
        0
    );
    assert_eq!(band_index_for_score(0.0, [0, 0, 0, 0]), 4);
    assert_eq!(band_index_for_score(100.0, [100, 100, 100, 100]), 4);
    assert_eq!(band_index_for_score(20.0, [20, 21, 60, 80]), 1);

    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "gauge-edge",
            LogicalSize::new(px(360.0), px(260.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let mut theme = Theme::dark();

    let mut gauge = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, theme.clone());
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
        let raw_state = ArcGaugeState {
            score: f32::NAN,
            label: "Edge".into(),
            yesterday_score: Some(150.0),
            band_thresholds: [0, 0, 0, 0],
        };
        let handle = ArcGauge::from_state(raw_state, px(0.0), px(0.0)).mount(&mut ctx, root);
        assert_eq!(handle.state().score, 0.0);
        assert_eq!(handle.state().yesterday_score, Some(100.0));
        assert_eq!(handle.state().band_thresholds, [0, 0, 0, 0]);
        assert_eq!(w.text(handle.score_node()), Some("0"));
        handle
    };
    let _ = app.step_window(wid, 16.0).expect("zero size step");

    {
        let w = app.window_mut(wid).expect("w");
        assert!(gauge.set_state(
            w,
            ArcGaugeState {
                score: 105.0,
                label: "High".into(),
                yesterday_score: Some(-10.0),
                band_thresholds: [255, 255, 255, 255],
            },
            &theme,
        ));
        assert_eq!(gauge.state().score, 100.0);
        assert_eq!(gauge.state().yesterday_score, Some(0.0));
        assert_eq!(gauge.state().band_thresholds, [100, 100, 100, 100]);
        assert_eq!(w.text(gauge.score_node()), Some("100"));

        assert!(gauge.set_size(w, px(95.9), px(71.9), &theme));
        assert!(gauge.set_size(w, px(176.0), px(116.0), &theme));
        assert!(gauge.set_state(
            w,
            ArcGaugeState::new(-5.0, "Neg").band_thresholds([20, 21, 60, 80]),
            &theme,
        ));
        assert_eq!(gauge.state().score, 0.0);
        assert_eq!(w.text(gauge.score_node()), Some("0"));
    }

    let _ = app.step_window(wid, 16.0).expect("anim start");
    {
        let w = app.window_mut(wid).expect("w");
        std::sync::Arc::make_mut(&mut theme).config.reduce_motion = true;
        assert!(gauge.set_state(
            w,
            ArcGaugeState::new(75.0, "Greed").band_thresholds([20, 40, 60, 80]),
            &theme,
        ));
        let target_rot = std::f32::consts::PI * 0.75;
        let rot_now = w.node_motion(gauge.needle_node()).rotate_rad;
        assert!((rot_now - target_rot).abs() < 1e-4);
    }
    let _ = app.step_window(wid, 100.0).expect("after snap");
    let rot_after = app
        .window(wid)
        .expect("w")
        .node_motion(gauge.needle_node())
        .rotate_rad;
    assert!((rot_after - std::f32::consts::PI * 0.75).abs() < 1e-4);

    let custom_bands = [
        theme.palette.success,
        theme.palette.severity_scale[0],
        theme.palette.severity_scale[1],
        theme.palette.severity_scale[2],
        theme.palette.severity_scale[3],
    ];
    let mut custom_gauge = {
        let w = app.window_mut(wid).expect("w");
        let root = w.root();
        let mut ctx = UiContext::new(w, std::sync::Arc::clone(&theme));
        ArcGauge::new(10.0, "Low Risk", px(140.0), px(90.0))
            .band_colors(custom_bands)
            .mount(&mut ctx, root)
    };
    {
        let w = app.window_mut(wid).expect("w");
        assert!(custom_gauge.set_state(w, ArcGaugeState::new(88.0, "High Risk"), &theme));
        assert_eq!(w.text(custom_gauge.score_node()), Some("88"));
    }
}

#[test]
fn arc_gauge_analytical_aa_zero_mesh_hollow_ring_and_palette_diff() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "gauge-aa",
            LogicalSize::new(px(360.0), px(260.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();

    let mut gauge = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, theme.clone());
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
        ArcGauge::new(48.0, "Neutral", px(116.0), px(76.0))
            .yesterday_score(Some(42.0))
            .mount(&mut ctx, root)
    };
    let _ = app.step_window(wid, 16.0).expect("init 116x76");

    {
        let w = app.window(wid).expect("w");
        let arc = w.chart_content(gauge.arc_node()).expect("arc chart");
        assert!(
            !arc.layers.iter().any(|l| matches!(l, ChartLayer::Mesh(_))),
            "arc_node must contain zero ChartLayer::Mesh"
        );
        let arc_layers: Vec<&ArcLayer> = arc
            .layers
            .iter()
            .filter_map(|l| match l {
                ChartLayer::Arc(a) => Some(a),
                _ => None,
            })
            .collect();
        assert_eq!(arc_layers.len(), 6);
        assert!(arc_layers[0].round_start && arc_layers[0].round_end);
        assert!(arc_layers[1].round_start && !arc_layers[1].round_end);
        assert!(arc_layers[5].round_end && !arc_layers[5].round_start);
        assert_eq!(arc_layers.iter().filter(|a| a.glow.is_some()).count(), 1);
        let arc_polylines: Vec<&PolylineLayer> = arc
            .layers
            .iter()
            .filter_map(|l| match l {
                ChartLayer::Polyline(pl) => Some(pl),
                _ => None,
            })
            .collect();
        assert!(
            arc_polylines
                .iter()
                .all(|pl| pl.points.len() == 2 && pl.glow.is_none())
        );
        assert!(
            !arc_polylines.iter().any(|pl| pl.color.with_opacity(1.0)
                == theme.palette.canvas.with_opacity(1.0)
                && (pl.stroke_width.0 - 3.5).abs() < 1e-3),
            "arc_node yesterday marker must not emit palette.canvas mask line"
        );
        let arc_discs: Vec<&DiscInstance> = arc
            .layers
            .iter()
            .filter_map(|l| match l {
                ChartLayer::Discs(ds) => Some(ds.iter()),
                _ => None,
            })
            .flatten()
            .collect();
        assert_eq!(arc_discs.len(), 1);
        assert!((arc_discs[0].radius - 1.8).abs() < 1e-4);

        let needle = w.chart_content(gauge.needle_node()).expect("needle chart");
        assert!(
            !needle
                .layers
                .iter()
                .any(|l| matches!(l, ChartLayer::Mesh(_))),
            "needle_node must contain zero ChartLayer::Mesh"
        );
        assert!(
            needle
                .layers
                .iter()
                .any(|l| matches!(l, ChartLayer::Polyline(_))),
            "needle_node must emit pointer tip PolylineLayer"
        );
        let needle_discs: Vec<&DiscInstance> = needle
            .layers
            .iter()
            .filter_map(|l| match l {
                ChartLayer::Discs(ds) => Some(ds.iter()),
                _ => None,
            })
            .flatten()
            .collect();
        assert_eq!(needle_discs.len(), 2);
        assert!(!needle_discs.iter().any(|d| d.color == theme.palette.canvas));
        assert_eq!(needle_discs[0].color, theme.palette.text_primary);
        assert!(needle_discs[0].glow.is_some());
        assert_eq!(needle_discs[1].color, theme.palette.chart_contrast_ink);
    }

    {
        let w = app.window_mut(wid).expect("w");
        let arc_v0 = w.chart_content(gauge.arc_node()).expect("arc").version;
        let needle_v0 = w
            .chart_content(gauge.needle_node())
            .expect("needle")
            .version;

        assert!(gauge.set_state(
            w,
            ArcGaugeState::new(55.0, "Neutral").yesterday_score(Some(42.0)),
            &theme
        ));
        assert_eq!(
            w.chart_content(gauge.arc_node()).expect("arc").version,
            arc_v0
        );
        assert_eq!(
            w.chart_content(gauge.needle_node())
                .expect("needle")
                .version,
            needle_v0
        );

        assert!(gauge.set_state(
            w,
            ArcGaugeState::new(72.0, "Greed").yesterday_score(Some(42.0)),
            &theme
        ));
        let arc_v1 = w.chart_content(gauge.arc_node()).expect("arc").version;
        assert!(arc_v1 > arc_v0);
        assert_eq!(
            w.chart_content(gauge.needle_node())
                .expect("needle")
                .version,
            needle_v0
        );

        let mut alt_arc = theme.clone();
        let alt_arc_mut = std::sync::Arc::make_mut(&mut alt_arc);
        alt_arc_mut.palette.control = Color::hex(0x2A2D35);
        alt_arc_mut.palette.text_dim = Color::hex(0x555860);
        alt_arc_mut.palette.glow.line_width = 5.5;
        alt_arc_mut.palette.glow.line_alpha = 0.35;
        assert!(gauge.set_state(
            w,
            ArcGaugeState::new(72.0, "Greed").yesterday_score(Some(42.0)),
            &alt_arc
        ));
        let arc_v2 = w.chart_content(gauge.arc_node()).expect("arc").version;
        assert!(arc_v2 > arc_v1);
        assert_eq!(
            w.chart_content(gauge.needle_node())
                .expect("needle")
                .version,
            needle_v0
        );

        let mut alt_needle = alt_arc.clone();
        let alt_needle_mut = std::sync::Arc::make_mut(&mut alt_needle);
        alt_needle_mut.palette.chart_contrast_ink = Color::hex(0x181A20);
        alt_needle_mut.palette.glow.beacon_width = 8.0;
        alt_needle_mut.palette.glow.beacon_alpha = 0.45;
        assert!(gauge.set_state(
            w,
            ArcGaugeState::new(72.0, "Greed").yesterday_score(Some(42.0)),
            &alt_needle
        ));
        assert_eq!(
            w.chart_content(gauge.arc_node()).expect("arc").version,
            arc_v2
        );
        assert!(
            w.chart_content(gauge.needle_node())
                .expect("needle")
                .version
                > needle_v0
        );

        assert!(gauge.set_size(w, px(160.0), px(104.0), &alt_needle));
    }
}

#[test]
fn arc_gauge_strict_horizontal_centering_and_zero_overdraw_pixels() {
    use std::f32::consts::PI;

    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "gauge-center",
            LogicalSize::new(px(320.0), px(220.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();

    let gauge = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, theme.clone());
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
        ArcGauge::new(10.0, "Extreme Fear", px(280.0), px(180.0)).mount(&mut ctx, root)
    };
    let _ = app.step_window(wid, 16.0).expect("gauge render");

    {
        let w = app.window(wid).expect("w");
        let root_r = w.node_screen_rect(gauge.root());
        let score_r = w.node_screen_rect(gauge.score_node());
        let label_r = w.node_screen_rect(gauge.label_node());
        let readout = w.parent(gauge.score_node()).expect("readout parent");
        let readout_style = w.layout_style(readout).expect("readout style");
        let expected_pad_bottom = clamp_f32(180.0 * 0.14, 6.0, 15.0);
        assert_eq!(
            readout_style.taffy.padding,
            LayoutStyle::default()
                .padding(LogicalEdges::new(
                    px(4.0),
                    px(0.0),
                    px(4.0),
                    px(expected_pad_bottom)
                ))
                .taffy
                .padding
        );
        assert!((score_r.size.width.0 - (root_r.size.width.0 - 8.0)).abs() <= 1.0);
        assert!((label_r.size.width.0 - (root_r.size.width.0 - 8.0)).abs() <= 1.0);
        assert!((score_r.center().x.0 - root_r.center().x.0).abs() <= 0.5);
        assert!((label_r.center().x.0 - root_r.center().x.0).abs() <= 0.5);
        assert!(label_r.bottom().0 <= root_r.bottom().0 - expected_pad_bottom + 1.0);

        let score_st = w
            .text_content(gauge.score_node())
            .and_then(|c| c.style_override.as_ref())
            .expect("score style");
        assert_eq!(score_st.align, TextAlign::Center);
        assert_eq!(score_st.wrap, TextWrap::NoWrap);

        let label_st = w
            .text_content(gauge.label_node())
            .and_then(|c| c.style_override.as_ref())
            .expect("label style");
        assert_eq!(label_st.align, TextAlign::Center);
        assert_eq!(label_st.wrap, TextWrap::NoWrap);
        assert_eq!(label_st.overflow, TextOverflow::Ellipsis);
        assert_eq!(label_st.max_lines, Some(1));

        let arc = w.chart_content(gauge.arc_node()).expect("arc");
        let groove = match &arc.layers[0] {
            ChartLayer::Arc(a) => a,
            _ => panic!("expected ArcLayer"),
        };
        assert!((groove.center.x.0 - 140.0).abs() < 1e-4);
        assert!((groove.center.y.0 - 180.0 * 0.85).abs() < 1e-4);
    }

    let luma = |px_rgba: [u8; 4]| {
        (0.2126 * f32::from(px_rgba[0])
            + 0.7152 * f32::from(px_rgba[1])
            + 0.0722 * f32::from(px_rgba[2]))
            / 255.0
    };

    let rb_gauge = app.readback(wid).expect("gauge readback");
    let root_r = app.window(wid).expect("w").node_screen_rect(gauge.root());
    let g_cx = root_r.origin.x.0 + 140.0;
    let g_cy = root_r.origin.y.0 + 180.0 * 0.85;
    let g_outer_r = clamp_f32(280.0 * 0.43, 24.0, 180.0 * 0.72);
    let g_thick = clamp_f32(g_outer_r * 0.145, 5.5, 10.5);
    let g_mid_r = g_outer_r - g_thick * 0.5;
    let g_bg = rb_gauge.pixel_at(4, 4);
    let gauge_pts = [
        (
            (g_cx + g_mid_r * (1.92 * PI).cos()).round() as u32,
            (g_cy + g_mid_r * (1.92 * PI).sin()).round() as u32,
        ),
        (
            (g_cx + (g_mid_r - 2.0) * (1.995 * PI).cos()).round() as u32,
            (g_cy + (g_mid_r - 2.0) * (1.995 * PI).sin()).round() as u32,
        ),
        ((g_cx + g_mid_r + 2.0).round() as u32, g_cy.round() as u32),
    ];
    let gauge_lumas: Vec<f32> = gauge_pts
        .iter()
        .map(|&(x, y)| luma(rb_gauge.pixel_at(x, y)))
        .collect();
    let bg_luma = luma(g_bg);
    for &l in &gauge_lumas {
        assert!((l - bg_luma).abs() > 10.0 / 255.0);
    }
    for i in 0..gauge_lumas.len() {
        for j in (i + 1)..gauge_lumas.len() {
            assert!(
                (gauge_lumas[i] - gauge_lumas[j]).abs() <= 3.0 / 255.0,
                "gauge overdraw luminance delta exceeded 3/255: {:?} -> {}",
                gauge_lumas,
                (gauge_lumas[i] - gauge_lumas[j]).abs()
            );
        }
    }

    let wid_arc = app
        .create_window(
            "arc-overdraw",
            LogicalSize::new(px(320.0), px(220.0)),
            ScaleFactor::ONE,
        )
        .expect("arc win");
    {
        let w = app.window_mut(wid_arc).expect("w");
        let mut ctx = UiContext::new(w, theme);
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
        let mut content = ChartContent::new();
        content.push_arc(
            ArcLayer::new(
                LogicalPoint::new(px(160.0), px(120.0)),
                60.0,
                14.0,
                PI,
                PI * 1.75,
                Color::srgb(0.9, 0.3, 0.2, 0.5),
            )
            .round_caps(true, true),
        );
        ctx.mount_chart(
            root,
            content,
            LayoutStyle::default().size(px(320.0), px(220.0)),
        );
    }
    let _ = app.step_window(wid_arc, 16.0).expect("arc render");
    let rb_arc = app.readback(wid_arc).expect("arc readback");
    let arc_bg_luma = luma(rb_arc.pixel_at(10, 10));
    let arc_pts = [
        (
            (160.0 + 60.0 * (1.25 * PI).cos()).round() as u32,
            (120.0 + 60.0 * (1.25 * PI).sin()).round() as u32,
        ),
        (
            (160.0 + 56.5 * (1.01 * PI).cos()).round() as u32,
            (120.0 + 56.5 * (1.01 * PI).sin()).round() as u32,
        ),
        (100, 123),
        (
            (160.0 + 60.0 * (1.75 * PI).cos() + 3.0 * (-(1.75 * PI).sin())).round() as u32,
            (120.0 + 60.0 * (1.75 * PI).sin() + 3.0 * (1.75 * PI).cos()).round() as u32,
        ),
    ];
    let arc_lumas: Vec<f32> = arc_pts
        .iter()
        .map(|&(x, y)| luma(rb_arc.pixel_at(x, y)))
        .collect();
    for &l in &arc_lumas {
        assert!((l - arc_bg_luma).abs() > 15.0 / 255.0);
    }
    for i in 0..arc_lumas.len() {
        for j in (i + 1)..arc_lumas.len() {
            assert!(
                (arc_lumas[i] - arc_lumas[j]).abs() <= 3.0 / 255.0,
                "standalone arc overdraw luminance delta exceeded 3/255: {:?}",
                arc_lumas
            );
        }
    }
}

#[test]
fn treemap_uniform_2px_spacing_and_scaled_typography_step() {
    assert_eq!(TREEMAP_GUTTER, 2.0);
    assert_eq!(TREEMAP_GROUP_GUTTER, 2.0);
    assert_eq!(TREEMAP_GROUP_PAD_X, 1.0);
    assert_eq!(TREEMAP_GROUP_PAD_BOTTOM, 1.0);
    assert_eq!(MAX_TITLE_FS, 30.0);
    assert_eq!(MAX_SUBTITLE_FS, 18.0);
    assert_eq!(MAX_DETAIL_FS, 15.0);

    let items = vec![
        TreemapItem {
            id: "NVDA".into(),
            title: "NVDA".into(),
            subtitle: "+4.2%".into(),
            detail: "$28B".into(),
            weight: 500.0,
            color: TreemapColor::up(0.9),
            highlighted: false,
            dimmed: false,
        },
        TreemapItem {
            id: "MSFT".into(),
            title: "MSFT".into(),
            subtitle: "+1.1%".into(),
            detail: "$14B".into(),
            weight: 500.0,
            color: TreemapColor::up(0.5),
            highlighted: false,
            dimmed: false,
        },
        TreemapItem {
            id: "JPM".into(),
            title: "JPM".into(),
            subtitle: "-0.8%".into(),
            detail: "$5B".into(),
            weight: 1000.0,
            color: TreemapColor::down(0.4),
            highlighted: false,
            dimmed: false,
        },
    ];
    let groups = vec![
        TreemapGroup {
            id: "tech".into(),
            title: "Tech".into(),
            meta: "+2.6%".into(),
            color: TreemapColor::up(0.6),
            weight: 1000.0,
            items_range: 0..2,
        },
        TreemapGroup {
            id: "fin".into(),
            title: "Fin".into(),
            meta: "-0.8%".into(),
            color: TreemapColor::down(0.4),
            weight: 1000.0,
            items_range: 2..3,
        },
    ];

    let mut fg = Vec::new();
    let mut ft = Vec::new();
    let bounds = LogicalRect::new(px(0.0), px(0.0), px(800.0), px(400.0));
    fit_grouped_treemap(&items, &groups, bounds, 10, &mut fg, &mut ft);
    assert_eq!(fg.len(), 2);
    assert_eq!(ft.len(), 3);

    let g0 = fg[0].rect;
    let g1 = fg[1].rect;
    assert!((g0.origin.x.0 - 1.0).abs() < 1e-4);
    assert!((g0.origin.y.0 - 1.0).abs() < 1e-4);
    assert!(((g1.origin.x.0 - g0.right().0) - 2.0).abs() < 1e-4);

    let g0_tiles: Vec<_> = ft.iter().filter(|t| t.index < 2).collect();
    assert_eq!(g0_tiles.len(), 2);
    let min_x = g0_tiles
        .iter()
        .map(|t| t.rect.origin.x.0)
        .fold(f32::INFINITY, f32::min);
    let max_r = g0_tiles
        .iter()
        .map(|t| t.rect.right().0)
        .fold(f32::NEG_INFINITY, f32::max);
    let max_b = g0_tiles
        .iter()
        .map(|t| t.rect.bottom().0)
        .fold(f32::NEG_INFINITY, f32::max);
    assert!(((min_x - g0.origin.x.0) - 2.0).abs() < 1e-4);
    assert!(((g0.right().0 - max_r) - 2.0).abs() < 1e-4);
    assert!(((g0.bottom().0 - max_b) - 2.0).abs() < 1e-4);
    let t_top = g0_tiles[0].rect;
    let t_bot = g0_tiles[1].rect;
    let tile_gap = if (t_top.origin.y.0 - t_bot.origin.y.0).abs() > 1.0 {
        (t_bot.origin.y.0 - t_top.bottom().0).abs()
    } else {
        (t_bot.origin.x.0 - t_top.right().0).abs()
    };
    assert!((tile_gap - 2.0).abs() < 1e-4);
    let min_y = g0_tiles
        .iter()
        .map(|t| t.rect.origin.y.0)
        .fold(f32::INFINITY, f32::min);
    assert!(((min_y - (g0.origin.y.0 + TREEMAP_GROUP_HEADER_H)) - 1.0).abs() < 1e-4);

    let hero = ft.iter().find(|t| t.index == 2).expect("hero JPM");
    let title_fs = hero.title_font_size.expect("hero title");
    let sub_fs = hero.subtitle_font_size.expect("hero subtitle");
    let det_fs = hero.detail_font_size.expect("hero detail");
    assert!(title_fs > 26.0 && title_fs <= MAX_TITLE_FS);
    assert!(sub_fs > 16.0 && sub_fs <= MAX_SUBTITLE_FS);
    assert!(det_fs > 13.0 && det_fs <= MAX_DETAIL_FS);
}

#[test]
fn arc_gauge_boundary_thresholds_dpr_and_semi_transparent_readback() {
    use std::f32::consts::PI;

    let luma = |px_rgba: [u8; 4]| {
        (0.2126 * f32::from(px_rgba[0])
            + 0.7152 * f32::from(px_rgba[1])
            + 0.0722 * f32::from(px_rgba[2]))
            / 255.0
    };

    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let theme = Theme::dark();
    let semi_bands = [
        Color::srgb(0.92, 0.28, 0.28, 0.45),
        Color::srgb(0.94, 0.62, 0.24, 0.45),
        Color::srgb(0.88, 0.80, 0.30, 0.45),
        Color::srgb(0.36, 0.82, 0.56, 0.45),
        Color::srgb(0.18, 0.84, 0.64, 0.45),
    ];

    for dpr in [1.0_f32, 1.5, 2.0] {
        for thresholds in [[100, 100, 100, 100], [0, 0, 0, 0]] {
            for score in [0.0_f32, 100.0, f32::NAN] {
                let wid = app
                    .create_window(
                        "gauge-boundary-dpr",
                        LogicalSize::new(px(280.0), px(180.0)),
                        ScaleFactor::new(dpr),
                    )
                    .expect("win");
                let gauge = {
                    let w = app.window_mut(wid).expect("w");
                    let mut ctx = UiContext::new(w, theme.clone());
                    let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
                    ArcGauge::new(score, "Boundary", px(240.0), px(150.0))
                        .band_thresholds(thresholds)
                        .band_colors(semi_bands)
                        .mount(&mut ctx, root)
                };
                let _ = app.step_window(wid, 16.0).expect("render");
                let arc = app
                    .window(wid)
                    .expect("w")
                    .chart_content(gauge.arc_node())
                    .expect("arc");
                let arc_count = arc
                    .layers
                    .iter()
                    .filter(|l| matches!(l, ChartLayer::Arc(_)))
                    .count();
                assert_eq!(arc_count, 2);
                if let ChartLayer::Arc(band) = &arc.layers[1] {
                    assert!(band.round_start && band.round_end);
                } else {
                    panic!("expected band ArcLayer");
                }
            }
        }
    }

    for (score, sample_fracs) in [
        (0.0_f32, [0.44_f32, 0.50, 0.56]),
        (50.0, [0.003, 0.05, 0.12]),
        (50.0, [0.88, 0.95, 0.997]),
        (100.0, [0.44, 0.50, 0.56]),
    ] {
        let wid = app
            .create_window(
                "gauge-semi-readback",
                LogicalSize::new(px(320.0), px(220.0)),
                ScaleFactor::new(1.5),
            )
            .expect("win");
        let gauge = {
            let w = app.window_mut(wid).expect("w");
            let mut ctx = UiContext::new(w, theme.clone());
            let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
            ArcGauge::new(score, "Readback", px(280.0), px(180.0))
                .band_colors(semi_bands)
                .mount(&mut ctx, root)
        };
        let _ = app.step_window(wid, 16.0).expect("render");
        let rb = app.readback(wid).expect("readback");
        let root_r = app.window(wid).expect("w").node_screen_rect(gauge.root());
        let g_cx = root_r.origin.x.0 + 140.0;
        let g_cy = root_r.origin.y.0 + 180.0 * 0.85;
        let g_outer_r = clamp_f32(280.0 * 0.43, 24.0, 180.0 * 0.72);
        let g_thick = clamp_f32(g_outer_r * 0.145, 5.5, 10.5);
        let g_mid_r = g_outer_r - g_thick * 0.5;
        let bg_luma = luma(rb.pixel_at(4, 4));

        let band_lumas: Vec<f32> = sample_fracs
            .into_iter()
            .map(|frac| {
                let a = PI + PI * frac;
                let px_x = ((g_cx + g_mid_r * a.cos()) * 1.5).round() as u32;
                let px_y = ((g_cy + g_mid_r * a.sin()) * 1.5).round() as u32;
                luma(rb.pixel_at(px_x, px_y))
            })
            .collect();
        for &l in &band_lumas {
            assert!((l - bg_luma).abs() > 8.0 / 255.0);
        }
        for i in 0..band_lumas.len() {
            for j in (i + 1)..band_lumas.len() {
                assert!(
                    (band_lumas[i] - band_lumas[j]).abs() <= 4.0 / 255.0,
                    "semi-transparent ArcGauge score={score} seam luminance delta {:?} exceeded 4/255",
                    band_lumas
                );
            }
        }
    }
}

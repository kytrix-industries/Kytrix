use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use crate::{
    chart::ChartLayer,
    event::{InputKind, Modifiers, PointerButton},
    finance::{
        data_grid::{DataGrid, DataGridModel, DataGridRowKind, GridColumn},
        gauge::{ArcGauge, ArcGaugeState},
        mode_glyph::{MarketModeGlyph, MarketModeGlyphKind},
        treemap::{
            COMPACT_TILE_PAD_X, MAX_DETAIL_FS, MAX_SUBTITLE_FS, MAX_TITLE_FS, MIN_DETAIL_FS,
            MIN_SUBTITLE_FS, MIN_TITLE_FS, TILE_PAD_X, TILE_PAD_Y, TREEMAP_GROUP_GUTTER,
            TREEMAP_GROUP_PAD_BOTTOM, TREEMAP_GROUP_PAD_X, TREEMAP_GUTTER, TreemapCallbacks,
            TreemapColor, TreemapColorScale, TreemapFitMode, TreemapGroup, TreemapItem,
            TreemapPool, fit_grouped_treemap, fit_grouped_treemap_with_mode, fit_treemap_top_k,
            resolve_treemap_tile_colors, tile_pad_x, treemap_legend_stops,
        },
    },
    headless::{HeadlessApp, HeadlessBackend},
    kit::{context::UiContext, surface::CanvasRoot},
    math::{LogicalEdges, LogicalPoint, LogicalRect, LogicalSize, ScaleFactor, px},
    style::LayoutStyle,
    text::shaper::TextShaper,
    theme::{MarketColorScheme, TextRole, Theme, ThemeConfig, blend_over, wcag_contrast_ratio},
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
            detail: "".into(),
            weight: 1000.0 / (i as f64 + 1.0),
            color: if i % 2 == 0 {
                TreemapColor::up(1.0)
            } else {
                TreemapColor::down(1.0)
            },
            highlighted: false,
            dimmed: false,
        })
        .collect();

    let mut pool = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
        let mut pool = TreemapPool::mount(&mut ctx, root, TreemapCallbacks::default());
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
    assert_eq!(
        app.window(wid).expect("w").children(pool.root()),
        vec![pool.groups_layer(), pool.tiles_layer()]
    );
    let tile0 = app.window(wid).expect("w").children(pool.tiles_layer())[0];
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
fn treemap_color_scales_wcag_contrast_and_legend_stops() {
    for scheme in [MarketColorScheme::International, MarketColorScheme::Asia] {
        let theme = Theme::from_config(ThemeConfig {
            market_scheme: scheme,
            reduce_motion: true,
        });
        let backdrop = blend_over(theme.palette.glass_panel, theme.palette.canvas);

        for step in -50..=50 {
            let norm = step as f32 / 50.0;
            for hovered in [false, true] {
                for color in [
                    TreemapColor::MarketDelta { normalized: norm },
                    TreemapColor::FundingApr { normalized: norm },
                    TreemapColor::RelativeVolume {
                        normalized: (norm + 1.0) * 0.5,
                    },
                    TreemapColor::Neutral,
                ] {
                    let (bg, fg) = resolve_treemap_tile_colors(&theme, color, hovered, false);
                    let eff = blend_over(bg, backdrop);
                    let ratio = wcag_contrast_ratio(fg, eff);
                    assert!(
                        ratio >= 4.5,
                        "wcag ratio {ratio} < 4.5 for {color:?} hovered={hovered} scheme={scheme:?}"
                    );
                }
            }
        }

        let (dim_bg, dim_fg) =
            resolve_treemap_tile_colors(&theme, TreemapColor::up(0.8), false, true);
        assert!(dim_bg.alpha() <= 0.26);
        assert_eq!(dim_fg, theme.palette.text_dim);

        for scale in [
            TreemapColorScale::MarketDelta,
            TreemapColorScale::FundingApr,
            TreemapColorScale::RelativeVolume,
        ] {
            let stops = treemap_legend_stops(&theme, scale);
            assert_ne!(stops[0], stops[4]);
        }
    }

    assert_eq!(
        TreemapColor::market_delta(f64::NAN, 10.0),
        TreemapColor::Neutral
    );
    assert_eq!(TreemapColor::market_delta(0.0, 10.0), TreemapColor::Neutral);
    assert_eq!(
        TreemapColor::market_delta(5.0, 10.0),
        TreemapColor::MarketDelta { normalized: 0.5 }
    );
    assert_eq!(
        TreemapColor::funding_apr(f64::INFINITY, 50.0),
        TreemapColor::Neutral
    );
    assert_eq!(TreemapColor::funding_apr(0.0, 50.0), TreemapColor::Neutral);
    assert_eq!(
        TreemapColor::funding_apr(-25.0, 50.0),
        TreemapColor::FundingApr { normalized: -0.5 }
    );
    assert_eq!(
        TreemapColor::relative_volume(-1.0, 3.0),
        TreemapColor::Neutral
    );
    assert_eq!(
        TreemapColor::relative_volume(1.5, 3.0),
        TreemapColor::RelativeVolume { normalized: 0.5 }
    );
    assert_eq!(TreemapColor::up(0.0), TreemapColor::Neutral);
    assert_eq!(TreemapColor::down(0.0), TreemapColor::Neutral);
    assert_eq!(TreemapColor::up(f32::NAN), TreemapColor::Neutral);
    assert_eq!(TreemapColor::down(f32::INFINITY), TreemapColor::Neutral);

    let dark = Theme::dark();
    let backdrop = blend_over(dark.palette.glass_panel, dark.palette.canvas);
    for (nan_col, expected_bg) in [
        (
            TreemapColor::MarketDelta {
                normalized: f32::NAN,
            },
            dark.palette.control,
        ),
        (
            TreemapColor::FundingApr {
                normalized: f32::INFINITY,
            },
            dark.palette.section_card,
        ),
        (
            TreemapColor::RelativeVolume {
                normalized: f32::NAN,
            },
            dark.palette.section_card,
        ),
    ] {
        let (bg, fg) = resolve_treemap_tile_colors(&dark, nan_col, false, false);
        assert_eq!(bg, expected_bg);
        assert!(wcag_contrast_ratio(fg, blend_over(bg, backdrop)) >= 4.5);
        let (hov_bg, hov_fg) = resolve_treemap_tile_colors(&dark, nan_col, true, false);
        assert_eq!(hov_bg, dark.palette.control_hover);
        assert!(wcag_contrast_ratio(hov_fg, blend_over(hov_bg, backdrop)) >= 4.5);
    }

    let (rvol_low, _) = resolve_treemap_tile_colors(
        &dark,
        TreemapColor::RelativeVolume { normalized: 0.11 },
        false,
        false,
    );
    assert_eq!(rvol_low, dark.palette.section_card);
    let (rvol_low_hov, _) = resolve_treemap_tile_colors(
        &dark,
        TreemapColor::RelativeVolume { normalized: 0.11 },
        true,
        false,
    );
    assert_eq!(rvol_low_hov, dark.palette.control_hover);
    let (rvol_high, _) = resolve_treemap_tile_colors(
        &dark,
        TreemapColor::RelativeVolume { normalized: 1.0 },
        false,
        false,
    );
    assert!(rvol_high.alpha() >= 0.50 && rvol_high.alpha() <= 0.84);
    let (rvol_high_hov, _) = resolve_treemap_tile_colors(
        &dark,
        TreemapColor::RelativeVolume { normalized: 1.0 },
        true,
        false,
    );
    assert!(rvol_high_hov.alpha() <= 0.84);

    let (fund_neg, _) = resolve_treemap_tile_colors(
        &dark,
        TreemapColor::FundingApr { normalized: -1.0 },
        false,
        false,
    );
    let (fund_pos, _) = resolve_treemap_tile_colors(
        &dark,
        TreemapColor::FundingApr { normalized: 1.0 },
        false,
        false,
    );
    let [neg_r, _, neg_b, _] = fund_neg.linear_rgba();
    let [pos_r, _, pos_b, _] = fund_pos.linear_rgba();
    assert!(neg_b > neg_r);
    assert!(pos_r > pos_b);
    let (fund_pos_hov, _) = resolve_treemap_tile_colors(
        &dark,
        TreemapColor::FundingApr { normalized: 1.0 },
        true,
        false,
    );
    assert!(fund_pos_hov.alpha() <= 0.84);
}

#[test]
fn treemap_grouped_3line_callbacks_and_zero_layout_hover_search_dim() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "treemap-grouped",
            LogicalSize::new(px(640.0), px(420.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::International,
        reduce_motion: true,
    });

    let hovered_log = Rc::new(Cell::new(None));
    let clicked_log = Rc::new(Cell::new(None));
    let ctx_log = Rc::new(Cell::new(None));
    let group_log = Rc::new(Cell::new(None));

    let mut items = vec![
        TreemapItem {
            id: "NVDA".into(),
            title: "NVDA".into(),
            subtitle: "+4.20%".into(),
            detail: "$28.4B".into(),
            weight: 400.0,
            color: TreemapColor::market_delta(4.2, 3.0),
            highlighted: false,
            dimmed: false,
        },
        TreemapItem {
            id: "AAPL".into(),
            title: "AAPL".into(),
            subtitle: "+1.10%".into(),
            detail: "$14.2B".into(),
            weight: 300.0,
            color: TreemapColor::market_delta(1.1, 3.0),
            highlighted: false,
            dimmed: false,
        },
        TreemapItem {
            id: "JPM".into(),
            title: "JPM".into(),
            subtitle: "-0.85%".into(),
            detail: "$5.1B".into(),
            weight: 180.0,
            color: TreemapColor::market_delta(-0.85, 3.0),
            highlighted: false,
            dimmed: false,
        },
        TreemapItem {
            id: "XOM".into(),
            title: "XOM".into(),
            subtitle: "+0.00%".into(),
            detail: "$2.0B".into(),
            weight: 80.0,
            color: TreemapColor::Neutral,
            highlighted: false,
            dimmed: false,
        },
        TreemapItem {
            id: "TINY".into(),
            title: "VERYLONGTICKERNAME".into(),
            subtitle: "-2.50%".into(),
            detail: "$0.1B".into(),
            weight: 2.0,
            color: TreemapColor::funding_apr(40.0, 50.0),
            highlighted: false,
            dimmed: false,
        },
    ];
    let mut groups = vec![
        TreemapGroup {
            id: "tech".into(),
            title: "Technology".into(),
            meta: "+2.85%".into(),
            color: TreemapColor::market_delta(2.85, 3.0),
            weight: 700.0,
            items_range: 0..2,
        },
        TreemapGroup {
            id: "fin".into(),
            title: "Financials".into(),
            meta: "-0.85%".into(),
            color: TreemapColor::market_delta(-0.85, 3.0),
            weight: 180.0,
            items_range: 2..3,
        },
        TreemapGroup {
            id: "energy".into(),
            title: "Energy".into(),
            meta: "+0.10%".into(),
            color: TreemapColor::funding_apr(-15.0, 50.0),
            weight: 82.0,
            items_range: 3..5,
        },
    ];

    let mut out_g = Vec::new();
    let mut out_t = Vec::new();
    fit_grouped_treemap(
        &items,
        &groups,
        LogicalRect::new(px(0.0), px(0.0), px(640.0), px(420.0)),
        50,
        &mut out_g,
        &mut out_t,
    );
    assert_eq!(out_g.len(), 3);
    assert_eq!(out_t.len(), 4);
    assert!(out_t.iter().all(|t| t.title_font_size.is_some()));
    assert!(out_t.iter().any(|t| t.detail_font_size.is_some()));

    fit_grouped_treemap_with_mode(
        &items,
        &groups,
        LogicalRect::new(px(0.0), px(0.0), px(640.0), px(420.0)),
        50,
        TreemapFitMode::KeepAllHideOverflowLabels,
        &mut out_g,
        &mut out_t,
    );
    assert_eq!(out_g.len(), 3);
    assert_eq!(out_t.len(), 5);
    assert!(out_t.iter().any(|t| t.title_font_size.is_none()));

    fit_grouped_treemap_with_mode(
        &items,
        &groups,
        LogicalRect::new(px(0.0), px(0.0), px(640.0), px(420.0)),
        4,
        TreemapFitMode::KeepAllHideOverflowLabels,
        &mut out_g,
        &mut out_t,
    );
    assert_eq!(out_g.len(), 3);
    assert_eq!(out_t.len(), 4);

    fit_grouped_treemap(
        &items,
        &groups,
        LogicalRect::new(px(0.0), px(0.0), px(640.0), px(420.0)),
        2,
        &mut out_g,
        &mut out_t,
    );
    assert_eq!(out_g.len(), 2);
    assert_eq!(out_t.len(), 2);
    assert!(out_t.iter().all(|t| t.title_font_size.is_some()));

    let empty_weight_groups = [TreemapGroup {
        id: "empty".into(),
        title: "Empty".into(),
        meta: "".into(),
        color: TreemapColor::Neutral,
        weight: 10.0,
        items_range: 0..0,
    }];
    fit_grouped_treemap(
        &items,
        &empty_weight_groups,
        LogicalRect::new(px(0.0), px(0.0), px(640.0), px(420.0)),
        10,
        &mut out_g,
        &mut out_t,
    );
    assert!(out_g.is_empty() && out_t.is_empty());

    let mut pool = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column().fill());
        let h_log = Rc::clone(&hovered_log);
        let c_log = Rc::clone(&clicked_log);
        let m_log = Rc::clone(&ctx_log);
        let g_log = Rc::clone(&group_log);
        let mut pool = TreemapPool::mount(
            &mut ctx,
            root,
            TreemapCallbacks {
                on_hover: Some(Rc::new(RefCell::new(move |idx| h_log.set(idx)))),
                on_click: Some(Rc::new(RefCell::new(move |idx| c_log.set(Some(idx))))),
                on_context_menu: Some(Rc::new(RefCell::new(move |idx, pos| {
                    m_log.set(Some((idx, pos)))
                }))),
                on_group_click: Some(Rc::new(RefCell::new(move |idx| g_log.set(Some(idx))))),
            },
        );
        let fitted = pool.sync_with_mode(
            &mut ctx,
            &items,
            &groups,
            LogicalSize::new(px(640.0), px(420.0)),
            50,
            TreemapFitMode::KeepAllHideOverflowLabels,
            None,
        );
        assert_eq!(fitted.len(), 5);
        assert_eq!(pool.fitted_groups().len(), 3);
        pool
    };
    let _ = app.step_window(wid, 16.0).expect("init grouped");

    let g0_hdr = pool.group_header_node(0).expect("tech header");
    let g0_rect = app.window(wid).expect("w").node_screen_rect(g0_hdr);
    app.click(wid, g0_rect.center().x.0, g0_rect.center().y.0);
    let _ = app.step_window(wid, 16.0).expect("click group header");
    assert_eq!(group_log.get(), Some(0));

    let tile0_rect = pool
        .fitted()
        .iter()
        .find(|t| t.index == 0)
        .expect("nvda")
        .rect;
    let cx = tile0_rect.origin.x.0 + tile0_rect.size.width.0 * 0.5;
    let cy = tile0_rect.origin.y.0 + tile0_rect.size.height.0 * 0.5;
    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(cx), px(cy)),
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 16.0).expect("hover nvda");
    assert_eq!(hovered_log.get(), Some(0));

    app.click(wid, cx, cy);
    let _ = app.step_window(wid, 16.0).expect("click nvda");
    assert_eq!(clicked_log.get(), Some(0));

    app.inject_input(
        wid,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(cx), px(cy)),
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        wid,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(cx), px(cy)),
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 16.0).expect("ctx menu nvda");
    assert_eq!(ctx_log.get().map(|(idx, _)| idx), Some(0));

    let base_nodes = app.window(wid).expect("w").live_node_count();
    {
        let w = app.window_mut(wid).expect("w");
        pool.set_hovered(w, &theme, &items, Some(0));
        pool.set_hovered(w, &theme, &items, Some(0));
    }
    let hov_out = app.step_window(wid, 16.0).expect("set_hovered");
    assert!(!hov_out.did_layout);
    assert_eq!(app.window(wid).expect("w").live_node_count(), base_nodes);

    items[0].highlighted = true;
    for item in &mut items[1..] {
        item.dimmed = true;
    }
    {
        let w = app.window_mut(wid).expect("w");
        pool.sync_visual_states(w, &theme, &items, Some(0));
    }
    let dim_out = app.step_window(wid, 16.0).expect("sync_visual_states");
    assert!(!dim_out.did_layout);
    assert_eq!(app.window(wid).expect("w").live_node_count(), base_nodes);

    let prev_xom_rect = pool
        .fitted()
        .iter()
        .find(|t| t.index == 3)
        .expect("xom")
        .rect;
    items[3].weight = 10.0;
    items[4].weight = 72.0;
    groups[0].meta = "+3.10%".into();
    groups[0].color = TreemapColor::funding_apr(40.0, 50.0);
    groups[1].title = "Fin".into();
    groups[1].meta = "-1.2%".into();
    groups[1].color = TreemapColor::FundingApr { normalized: 0.0 };
    groups[2].color = TreemapColor::relative_volume(2.5, 3.0);
    items[0].detail = "$29.1B".into();
    {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let _ = pool.sync_with_mode(
            &mut ctx,
            &items,
            &groups,
            LogicalSize::new(px(640.0), px(420.0)),
            50,
            TreemapFitMode::KeepAllHideOverflowLabels,
            Some(0),
        );
    }
    let next_xom_rect = pool
        .fitted()
        .iter()
        .find(|t| t.index == 3)
        .expect("xom")
        .rect;
    assert_ne!(prev_xom_rect, next_xom_rect);
    let _ = app.step_window(wid, 16.0).expect("grouped update");

    groups[0].color = TreemapColor::RelativeVolume { normalized: 0.40 };
    groups[1].color = TreemapColor::RelativeVolume { normalized: 0.10 };
    groups[2].color = TreemapColor::MarketDelta { normalized: 0.0 };
    {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let _ = pool.sync_with_mode(
            &mut ctx,
            &items,
            &groups,
            LogicalSize::new(px(640.0), px(420.0)),
            50,
            TreemapFitMode::KeepAllHideOverflowLabels,
            Some(0),
        );
        let p = theme.palette;
        for (g_idx, expected_col) in [
            (0usize, p.accent),
            (1usize, p.text_muted),
            (2usize, p.text_muted),
        ] {
            let hdr = pool.group_header_node(g_idx).expect("hdr");
            let meta_node = ctx.window.children(hdr)[1];
            let meta_col = ctx
                .window
                .text_content(meta_node)
                .and_then(|c| c.style_override.as_ref())
                .map(|s| s.color);
            assert_eq!(meta_col, Some(expected_col));
        }
    }
    let _ = app.step_window(wid, 16.0).expect("group meta colors");

    {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let _ = pool.sync_with_mode(
            &mut ctx,
            &items,
            &groups,
            LogicalSize::new(px(90.0), px(60.0)),
            50,
            TreemapFitMode::KeepAllHideOverflowLabels,
            None,
        );
        assert!(pool.fitted().iter().any(|t| t.title_font_size.is_none()));
        let _ = pool.sync_with_mode(
            &mut ctx,
            &items,
            &[],
            LogicalSize::new(px(320.0), px(200.0)),
            5,
            TreemapFitMode::KeepAllHideOverflowLabels,
            None,
        );
        assert!(pool.fitted_groups().is_empty());
        assert!(pool.group_header_node(0).is_none());
    }
    let _ = app.step_window(wid, 16.0).expect("switch grouped to flat");
}

#[test]
fn treemap_wday_narrow_tile_adaptive_padding_and_grouped_prune() {
    assert_eq!(TREEMAP_GUTTER, 2.0);
    assert_eq!(TREEMAP_GROUP_GUTTER, 2.0);
    assert_eq!(TREEMAP_GROUP_PAD_X, 1.0);
    assert_eq!(TREEMAP_GROUP_PAD_BOTTOM, 1.0);
    assert_eq!(MIN_TITLE_FS, 8.0);
    assert_eq!(MAX_TITLE_FS, 30.0);
    assert_eq!(MIN_SUBTITLE_FS, 8.0);
    assert_eq!(MAX_SUBTITLE_FS, 18.0);
    assert_eq!(MIN_DETAIL_FS, 9.0);
    assert_eq!(MAX_DETAIL_FS, 15.0);
    assert_eq!(tile_pad_x(34.0), COMPACT_TILE_PAD_X);
    assert_eq!(tile_pad_x(55.9), COMPACT_TILE_PAD_X);
    assert_eq!(tile_pad_x(56.0), TILE_PAD_X);
    assert_eq!(tile_pad_x(120.0), TILE_PAD_X);
    assert_eq!(tile_pad_x(f32::NAN), TILE_PAD_X);

    let wday_items = [TreemapItem {
        id: "WDAY".into(),
        title: "WDAY".into(),
        subtitle: "2.1x".into(),
        detail: "$1.2B".into(),
        weight: 100.0,
        color: TreemapColor::relative_volume(2.1, 3.0),
        highlighted: false,
        dimmed: false,
    }];
    let mut scratch = Vec::new();
    let mut fitted = Vec::new();
    fit_treemap_top_k(
        &wday_items,
        LogicalRect::new(px(0.0), px(0.0), px(36.0), px(112.0)),
        TREEMAP_GUTTER,
        1,
        &mut scratch,
        &mut fitted,
    );
    assert_eq!(fitted.len(), 1);
    let wday_tile = fitted[0];
    assert!((wday_tile.rect.size.width.0 - 34.0).abs() < 1e-4);
    assert!((wday_tile.rect.size.height.0 - 110.0).abs() < 1e-4);
    let wday_fs = wday_tile.title_font_size.expect("WDAY fits at 34x110");
    assert!(wday_fs >= MIN_TITLE_FS);
    assert!(wday_tile.detail_font_size.is_none());

    let empty_title_item = [TreemapItem {
        id: "EMPTY".into(),
        title: "".into(),
        subtitle: "".into(),
        detail: "".into(),
        weight: 100.0,
        color: TreemapColor::Neutral,
        highlighted: false,
        dimmed: false,
    }];
    fit_treemap_top_k(
        &empty_title_item,
        LogicalRect::new(px(0.0), px(0.0), px(120.0), px(80.0)),
        TREEMAP_GUTTER,
        1,
        &mut scratch,
        &mut fitted,
    );
    assert!(fitted.is_empty());

    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "treemap-wday",
            LogicalSize::new(px(640.0), px(420.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::International,
        reduce_motion: true,
    });
    let mut shaper = TextShaper::new();

    let mut pool = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column().fill());
        let mut pool = TreemapPool::mount(&mut ctx, root, TreemapCallbacks::default());
        let f = pool.sync(
            &mut ctx,
            &wday_items,
            LogicalSize::new(px(36.0), px(112.0)),
            1,
            None,
        );
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].title_font_size, Some(wday_fs));
        pool
    };
    let _ = app.step_window(wid, 16.0).expect("wday init");

    {
        let w = app.window(wid).expect("w");
        let tile_node = w.children(pool.tiles_layer())[0];
        let tile_style = w.layout_style(tile_node).expect("tile style");
        let expected_compact = LayoutStyle::default()
            .padding(LogicalEdges::xy(px(COMPACT_TILE_PAD_X), px(TILE_PAD_Y)))
            .taffy
            .padding;
        assert_eq!(tile_style.taffy.padding, expected_compact);

        let title_node = w.children(tile_node)[0];
        let title_geom = w.node_geometry(title_node).expect("title geom");
        assert!(title_geom.world_rect.size.width.0 > 0.5);
        let content = w.text_content(title_node).expect("title content");
        assert_eq!(content.text.as_str(), "WDAY");
        let style = content.style_override.as_ref().expect("title style");
        let shaped = shaper.shape(&content.text, &[], style, None);
        let dom_inner_w = 34.0 - 2.0 * COMPACT_TILE_PAD_X;
        let dom_inner_h = 110.0 - 2.0 * TILE_PAD_Y;
        assert!(
            shaped.width <= dom_inner_w,
            "WDAY width {} > dom inner {}",
            shaped.width,
            dom_inner_w
        );
        assert!(
            shaped.height <= dom_inner_h,
            "WDAY height {} > dom inner {}",
            shaped.height,
            dom_inner_h
        );
    }

    {
        let w = app.window_mut(wid).expect("w");
        pool.set_hovered(w, &theme, &wday_items, Some(0));
    }
    let hov_narrow = app.step_window(wid, 16.0).expect("hover narrow");
    assert!(!hov_narrow.did_layout);

    let mut threshold_items = wday_items.to_vec();
    {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let _ = pool.sync(
            &mut ctx,
            &threshold_items,
            LogicalSize::new(px(57.9), px(112.0)),
            1,
            None,
        );
        let tile_node = ctx.window.children(pool.tiles_layer())[0];
        assert_eq!(
            ctx.window
                .layout_style(tile_node)
                .expect("compact")
                .taffy
                .padding,
            LayoutStyle::default()
                .padding(LogicalEdges::xy(px(COMPACT_TILE_PAD_X), px(TILE_PAD_Y)))
                .taffy
                .padding
        );
        threshold_items[0].title = "WDAZ".into();
        let _ = pool.sync(
            &mut ctx,
            &threshold_items,
            LogicalSize::new(px(58.1), px(112.0)),
            1,
            None,
        );
        assert_eq!(
            ctx.window
                .layout_style(tile_node)
                .expect("standard")
                .taffy
                .padding,
            LayoutStyle::default()
                .padding(LogicalEdges::xy(px(TILE_PAD_X), px(TILE_PAD_Y)))
                .taffy
                .padding
        );
    }

    let grouped_items = vec![
        TreemapItem {
            id: "NVDA".into(),
            title: "NVDA".into(),
            subtitle: "+3.40%".into(),
            detail: "$28.0B".into(),
            weight: 220.0,
            color: TreemapColor::up(0.9),
            highlighted: false,
            dimmed: false,
        },
        TreemapItem {
            id: "MSFT".into(),
            title: "MSFT".into(),
            subtitle: "+1.10%".into(),
            detail: "$14.0B".into(),
            weight: 160.0,
            color: TreemapColor::up(0.5),
            highlighted: false,
            dimmed: false,
        },
        TreemapItem {
            id: "AAPL".into(),
            title: "AAPL".into(),
            subtitle: "+0.80%".into(),
            detail: "$12.0B".into(),
            weight: 120.0,
            color: TreemapColor::up(0.4),
            highlighted: false,
            dimmed: false,
        },
        TreemapItem {
            id: "AVGO".into(),
            title: "AVGO".into(),
            subtitle: "+2.10%".into(),
            detail: "$8.0B".into(),
            weight: 70.0,
            color: TreemapColor::up(0.7),
            highlighted: false,
            dimmed: false,
        },
        TreemapItem {
            id: "TINY_UNSORTED".into(),
            title: "UNFITTABLELONGTICKER".into(),
            subtitle: "-4.00%".into(),
            detail: "$0.1B".into(),
            weight: 0.6,
            color: TreemapColor::down(0.9),
            highlighted: false,
            dimmed: false,
        },
        TreemapItem {
            id: "WDAY".into(),
            title: "WDAY".into(),
            subtitle: "+1.50%".into(),
            detail: "$1.1B".into(),
            weight: 22.0,
            color: TreemapColor::up(0.6),
            highlighted: false,
            dimmed: false,
        },
        TreemapItem {
            id: "JPM".into(),
            title: "JPM".into(),
            subtitle: "-0.45%".into(),
            detail: "$6.0B".into(),
            weight: 200.0,
            color: TreemapColor::down(0.3),
            highlighted: false,
            dimmed: false,
        },
        TreemapItem {
            id: "BAC".into(),
            title: "BAC".into(),
            subtitle: "-0.30%".into(),
            detail: "$4.0B".into(),
            weight: 149.0,
            color: TreemapColor::down(0.2),
            highlighted: false,
            dimmed: false,
        },
        TreemapItem {
            id: "MICRO".into(),
            title: "MICROSCOPICNAME".into(),
            subtitle: "+0.10%".into(),
            detail: "$0.01B".into(),
            weight: 6.0,
            color: TreemapColor::Neutral,
            highlighted: false,
            dimmed: false,
        },
    ];
    let grouped_groups = vec![
        TreemapGroup {
            id: "tech".into(),
            title: "Information Technology".into(),
            meta: "+2.10%".into(),
            color: TreemapColor::up(0.7),
            weight: 592.6,
            items_range: 0..6,
        },
        TreemapGroup {
            id: "fin".into(),
            title: "Financials".into(),
            meta: "-0.38%".into(),
            color: TreemapColor::down(0.25),
            weight: 349.0,
            items_range: 6..8,
        },
        TreemapGroup {
            id: "util".into(),
            title: "Utilities".into(),
            meta: "+0.10%".into(),
            color: TreemapColor::Neutral,
            weight: 6.0,
            items_range: 8..9,
        },
    ];

    let mut out_g = Vec::new();
    let mut out_t = Vec::new();
    let g_bounds = LogicalRect::new(px(0.0), px(0.0), px(520.0), px(300.0));
    fit_grouped_treemap_with_mode(
        &grouped_items,
        &grouped_groups,
        g_bounds,
        50,
        TreemapFitMode::PruneToFitTitle,
        &mut out_g,
        &mut out_t,
    );
    assert_eq!(out_g.len(), 2);
    assert!(!out_g.iter().any(|g| g.group_index == 2));
    assert!(out_t.iter().all(|t| t.title_font_size.is_some()));
    assert!(out_t.iter().any(|t| grouped_items[t.index].id == "WDAY"));
    assert!(
        !out_t
            .iter()
            .any(|t| grouped_items[t.index].id == "TINY_UNSORTED")
    );
    assert!(!out_t.iter().any(|t| grouped_items[t.index].id == "MICRO"));

    fit_grouped_treemap_with_mode(
        &grouped_items,
        &grouped_groups,
        g_bounds,
        50,
        TreemapFitMode::KeepAllHideOverflowLabels,
        &mut out_g,
        &mut out_t,
    );
    assert_eq!(out_g.len(), 3);
    assert_eq!(out_t.len(), 9);
    assert!(out_t.iter().any(|t| t.title_font_size.is_none()));

    {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let fitted_g = pool.sync_with_mode(
            &mut ctx,
            &grouped_items,
            &grouped_groups,
            LogicalSize::new(px(520.0), px(300.0)),
            50,
            TreemapFitMode::PruneToFitTitle,
            None,
        );
        assert!(fitted_g.iter().all(|t| t.title_font_size.is_some()));
        assert_eq!(pool.fitted_groups().len(), 2);
        assert!(pool.group_header_node(2).is_none());
    }
    let _ = app.step_window(wid, 16.0).expect("grouped prune sync");

    {
        let w = app.window(wid).expect("w");
        let tile_nodes = w.children(pool.tiles_layer());
        for (slot_idx, ft) in pool.fitted().iter().enumerate() {
            let expected_pad = LayoutStyle::default()
                .padding(LogicalEdges::xy(
                    px(tile_pad_x(ft.rect.size.width.0)),
                    px(TILE_PAD_Y),
                ))
                .taffy
                .padding;
            assert_eq!(
                w.layout_style(tile_nodes[slot_idx])
                    .expect("slot style")
                    .taffy
                    .padding,
                expected_pad
            );
        }
    }

    {
        let w = app.window_mut(wid).expect("w");
        pool.set_hovered(w, &theme, &grouped_items, Some(5));
        pool.sync_visual_states(w, &theme, &grouped_items, Some(5));
    }
    let visual_out = app.step_window(wid, 16.0).expect("zero layout visual");
    assert!(!visual_out.did_layout);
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

#[test]
fn arc_gauge_same_band_skips_arc_rebuild_and_needle_never_rebuilds() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "gauge-band-rebuild",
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
        ArcGauge::new(68.0, "Greed", px(160.0), px(104.0))
            .yesterday_score(Some(64.0))
            .mount(&mut ctx, root)
    };
    let _ = app.step_window(wid, 16.0).expect("init");

    let (arc_v0, needle_v0) = {
        let w = app.window(wid).expect("w");
        let arc = w.chart_content(gauge.arc_node()).expect("arc");
        let needle = w.chart_content(gauge.needle_node()).expect("needle");
        assert!(!arc.layers.iter().any(|l| matches!(l, ChartLayer::Mesh(_))));
        assert!(
            !needle
                .layers
                .iter()
                .any(|l| matches!(l, ChartLayer::Mesh(_)))
        );
        assert!(
            !needle
                .layers
                .iter()
                .filter_map(|l| match l {
                    ChartLayer::Discs(ds) => Some(ds.iter()),
                    _ => None,
                })
                .flatten()
                .any(|d| d.color == theme.palette.canvas)
        );
        (arc.version, needle.version)
    };

    {
        let w = app.window_mut(wid).expect("w");
        assert!(gauge.set_state(
            w,
            ArcGaugeState::new(72.0, "Greed").yesterday_score(Some(64.0)),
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
    }
    let same_band_out = app.step_window(wid, 16.0).expect("same band");
    assert!(!same_band_out.did_layout);

    {
        let w = app.window_mut(wid).expect("w");
        assert!(gauge.set_state(
            w,
            ArcGaugeState::new(81.0, "Extreme Greed").yesterday_score(Some(64.0)),
            &theme
        ));
        assert!(
            w.chart_content(gauge.arc_node()).expect("arc").version > arc_v0,
            "cross-band update must rebuild arc_node"
        );
        assert_eq!(
            w.chart_content(gauge.needle_node())
                .expect("needle")
                .version,
            needle_v0
        );
    }
    let _ = app.step_window(wid, 16.0).expect("cross band");
}

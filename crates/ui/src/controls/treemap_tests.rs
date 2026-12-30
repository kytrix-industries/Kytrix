use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use crate::{
    color::Color,
    context::{UiContext, WindowBackdropRoot},
    controls::treemap::{
        COMPACT_TILE_PAD_X, MAX_DETAIL_FS, MAX_SUBTITLE_FS, MAX_TITLE_FS, MIN_DETAIL_FS,
        MIN_SUBTITLE_FS, MIN_TITLE_FS, TILE_PAD_X, TILE_PAD_Y, TREEMAP_GROUP_GUTTER,
        TREEMAP_GROUP_HEADER_H, TREEMAP_GROUP_PAD_BOTTOM, TREEMAP_GROUP_PAD_X, TREEMAP_GUTTER,
        TreemapCallbacks, TreemapColorResolver, TreemapColorValue, TreemapFitMode, TreemapGroup,
        TreemapGroupedScratch, TreemapItem, TreemapPool, TreemapScaleKind, TreemapView,
        compute_treemap_layout, compute_treemap_layout_into, fit_grouped_treemap,
        fit_grouped_treemap_with_mode, fit_grouped_treemap_with_scratch, fit_treemap_top_k,
        resolve_treemap_tile_colors, tile_pad_x, treemap_legend_stops,
    },
    event::{InputKind, Modifiers, PointerButton},
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalEdges, LogicalPoint, LogicalRect, LogicalSize, ScaleFactor, px},
    style::LayoutStyle,
    text::shaper::TextShaper,
    theme::{MarketColorScheme, Theme, ThemeConfig, blend_over, wcag_contrast_ratio},
};

#[test]
fn treemap_color_values_resolver_wcag_and_legend_stops() {
    assert_eq!(
        TreemapColorValue::diverging(f64::NAN, 10.0),
        TreemapColorValue::Neutral
    );
    assert_eq!(
        TreemapColorValue::diverging(5.0, 0.0),
        TreemapColorValue::Neutral
    );
    assert_eq!(
        TreemapColorValue::diverging(0.0, 10.0),
        TreemapColorValue::Neutral
    );
    assert_eq!(
        TreemapColorValue::diverging(5.0, 10.0),
        TreemapColorValue::Diverging { normalized: 0.5 }
    );
    assert_eq!(
        TreemapColorValue::diverging(-25.0, 10.0),
        TreemapColorValue::Diverging { normalized: -1.0 }
    );
    assert_eq!(
        TreemapColorValue::sequential(-1.0, 3.0),
        TreemapColorValue::Neutral
    );
    assert_eq!(
        TreemapColorValue::sequential(0.0, 3.0),
        TreemapColorValue::Neutral
    );
    assert_eq!(
        TreemapColorValue::sequential(f64::INFINITY, 3.0),
        TreemapColorValue::Neutral
    );
    assert_eq!(
        TreemapColorValue::sequential(1.5, 3.0),
        TreemapColorValue::Sequential { normalized: 0.5 }
    );
    assert_eq!(TreemapColorValue::positive(0.0), TreemapColorValue::Neutral);
    assert_eq!(TreemapColorValue::negative(0.0), TreemapColorValue::Neutral);
    assert_eq!(
        TreemapColorValue::positive(f32::NAN),
        TreemapColorValue::Neutral
    );
    assert_eq!(
        TreemapColorValue::negative(f32::INFINITY),
        TreemapColorValue::Neutral
    );
    assert_eq!(
        TreemapColorValue::positive(1.8),
        TreemapColorValue::Diverging { normalized: 1.0 }
    );
    assert_eq!(
        TreemapColorValue::negative(0.4),
        TreemapColorValue::Diverging { normalized: -0.4 }
    );
    assert_eq!(TreemapColorValue::default(), TreemapColorValue::Neutral);

    for scheme in [MarketColorScheme::International, MarketColorScheme::Asia] {
        let theme = Theme::from_config(ThemeConfig {
            market_scheme: scheme,
            reduce_motion: true,
        });
        let backdrop = blend_over(theme.palette.glass_panel, theme.palette.window_backdrop);
        let default_resolver = TreemapColorResolver::default_for_theme(&theme);
        let funding_resolver = default_resolver
            .with_diverging(theme.palette.chart_series[0], theme.palette.chart_series[3])
            .with_sequential(theme.palette.accent, theme.palette.chart_series[0])
            .with_neutral(theme.palette.section_card)
            .with_categorical(theme.palette.chart_series);

        for resolver in [default_resolver, funding_resolver] {
            for step in -50..=50 {
                let norm = step as f32 / 50.0;
                for hovered in [false, true] {
                    for color in [
                        TreemapColorValue::Diverging { normalized: norm },
                        TreemapColorValue::Sequential {
                            normalized: (norm + 1.0) * 0.5,
                        },
                        TreemapColorValue::Categorical((step + 50) as usize),
                        TreemapColorValue::Solid(Color::hex(0x787878)),
                        TreemapColorValue::Solid(theme.palette.info.with_opacity(0.45)),
                        TreemapColorValue::Neutral,
                    ] {
                        let (bg, fg) =
                            resolve_treemap_tile_colors(&theme, &resolver, color, hovered, false);
                        let eff = blend_over(bg, backdrop);
                        let ratio = wcag_contrast_ratio(fg, eff);
                        assert!(
                            ratio >= 4.5,
                            "wcag ratio {ratio} < 4.5 for {color:?} hovered={hovered} scheme={scheme:?}"
                        );
                    }
                }
            }

            let div_stops = treemap_legend_stops(&resolver, TreemapScaleKind::Diverging);
            assert_eq!(div_stops.len(), 5);
            assert!((div_stops[0].0 + 1.0).abs() < 1e-4);
            assert!((div_stops[2].0).abs() < 1e-4);
            assert!((div_stops[4].0 - 1.0).abs() < 1e-4);
            assert_eq!(div_stops[2].1, resolver.neutral);
            assert_ne!(div_stops[0].1, div_stops[4].1);

            let seq_stops = treemap_legend_stops(&resolver, TreemapScaleKind::Sequential);
            assert_eq!(seq_stops.len(), 5);
            assert!((seq_stops[0].0).abs() < 1e-4);
            assert!((seq_stops[4].0 - 1.0).abs() < 1e-4);
            assert_eq!(seq_stops[0].1, resolver.neutral);
            assert_ne!(seq_stops[0].1, seq_stops[4].1);
        }

        let (dim_bg, dim_fg) = resolve_treemap_tile_colors(
            &theme,
            &default_resolver,
            TreemapColorValue::positive(0.8),
            false,
            true,
        );
        assert!(dim_bg.alpha() <= 0.26);
        assert_eq!(dim_fg, theme.palette.text_dim);
    }

    let dark = Theme::dark();
    let resolver = TreemapColorResolver::default_for_theme(&dark);
    for nan_col in [
        TreemapColorValue::Diverging {
            normalized: f32::NAN,
        },
        TreemapColorValue::Sequential {
            normalized: f32::INFINITY,
        },
        TreemapColorValue::Sequential { normalized: 0.05 },
        TreemapColorValue::Solid(Color::srgb(0.4, 0.6, 0.8, f32::NAN)),
    ] {
        let (bg, _) = resolve_treemap_tile_colors(&dark, &resolver, nan_col, false, false);
        let (hov_bg, _) = resolve_treemap_tile_colors(&dark, &resolver, nan_col, true, false);
        assert!(bg.alpha().is_finite());
        assert!(hov_bg.alpha().is_finite());
    }
    let (solid_dark_bg, solid_dark_fg) = resolve_treemap_tile_colors(
        &dark,
        &resolver,
        TreemapColorValue::Solid(Color::hex(0xF6F4EF)),
        true,
        false,
    );
    assert!(solid_dark_bg.alpha().is_finite());
    assert_eq!(solid_dark_fg, dark.palette.chart_contrast_ink);
}

#[test]
fn treemap_layout_top_k_grouped_and_narrow_padding() {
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
    assert_eq!(tile_pad_x(f32::NAN), TILE_PAD_X);

    let wide = LogicalRect::new(px(0.0), px(0.0), px(400.0), px(220.0));
    let tall = LogicalRect::new(px(0.0), px(0.0), px(180.0), px(420.0));
    let unsorted_weights = [62.5, 500.0, 0.0, -5.0, f64::NAN, 250.0, 125.0, 1e-309];
    let wide_rects = compute_treemap_layout(&unsorted_weights, wide, 2.0);
    let mut into_buf = Vec::new();
    compute_treemap_layout_into(&unsorted_weights, wide, 2.0, &mut into_buf);
    assert_eq!(wide_rects, into_buf);
    assert_eq!(wide_rects.len(), 5);

    let tall_rects = compute_treemap_layout(&unsorted_weights, tall, 2.0);
    assert_eq!(tall_rects.len(), 5);
    for r in wide_rects.iter().chain(tall_rects.iter()) {
        assert!(r.rect.size.width.0 >= 0.0 && r.rect.size.height.0 >= 0.0);
    }

    assert!(compute_treemap_layout(&[0.0, -1.0, f64::NAN], wide, 2.0).is_empty());
    assert!(
        compute_treemap_layout(
            &[10.0, 5.0],
            LogicalRect::new(px(0.0), px(0.0), px(0.5), px(100.0)),
            2.0
        )
        .is_empty()
    );

    let wday_items = [TreemapItem {
        id: "WDAY".into(),
        title: "WDAY".into(),
        subtitle: "2.1x".into(),
        detail: "$1.2B".into(),
        weight: 100.0,
        color: TreemapColorValue::sequential(2.1, 3.0),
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
    assert!(fitted[0].title_font_size.expect("WDAY fits") >= MIN_TITLE_FS);

    let empty_title = [TreemapItem {
        id: "EMPTY".into(),
        title: "".into(),
        subtitle: "".into(),
        detail: "".into(),
        weight: 100.0,
        color: TreemapColorValue::Neutral,
        highlighted: false,
        dimmed: false,
    }];
    fit_treemap_top_k(
        &empty_title,
        wide,
        TREEMAP_GUTTER,
        1,
        &mut scratch,
        &mut fitted,
    );
    assert!(fitted.is_empty());

    fit_treemap_top_k(
        &wday_items,
        LogicalRect::new(px(0.0), px(0.0), px(0.0), px(0.0)),
        TREEMAP_GUTTER,
        1,
        &mut scratch,
        &mut fitted,
    );
    assert!(fitted.is_empty());

    let items = vec![
        TreemapItem {
            id: "NVDA".into(),
            title: "NVDA".into(),
            subtitle: "+4.2%".into(),
            detail: "$28B".into(),
            weight: 220.0,
            color: TreemapColorValue::positive(0.9),
            highlighted: false,
            dimmed: false,
        },
        TreemapItem {
            id: "TINY_UNSORTED".into(),
            title: "UNFITTABLELONGTICKER".into(),
            subtitle: "-4.0%".into(),
            detail: "$0.1B".into(),
            weight: 0.5,
            color: TreemapColorValue::negative(0.8),
            highlighted: false,
            dimmed: false,
        },
        TreemapItem {
            id: "MSFT".into(),
            title: "MSFT".into(),
            subtitle: "+1.1%".into(),
            detail: "$14B".into(),
            weight: 200.0,
            color: TreemapColorValue::positive(0.5),
            highlighted: false,
            dimmed: false,
        },
        TreemapItem {
            id: "JPM".into(),
            title: "JPM".into(),
            subtitle: "-0.8%".into(),
            detail: "$5B".into(),
            weight: 300.0,
            color: TreemapColorValue::negative(0.4),
            highlighted: false,
            dimmed: false,
        },
        TreemapItem {
            id: "BAC".into(),
            title: "BAC".into(),
            subtitle: "-0.3%".into(),
            detail: "$4B".into(),
            weight: 180.0,
            color: TreemapColorValue::Categorical(2),
            highlighted: false,
            dimmed: false,
        },
        TreemapItem {
            id: "MICRO".into(),
            title: "MICROSCOPICNAME".into(),
            subtitle: "+0.1%".into(),
            detail: "".into(),
            weight: 4.0,
            color: TreemapColorValue::Neutral,
            highlighted: false,
            dimmed: false,
        },
    ];
    let groups = vec![
        TreemapGroup {
            id: "tech".into(),
            title: "Technology".into(),
            meta: "+2.6%".into(),
            color: TreemapColorValue::positive(0.6),
            weight: 420.5,
            items_range: 0..3,
        },
        TreemapGroup {
            id: "fin".into(),
            title: "Financials".into(),
            meta: "-0.6%".into(),
            color: TreemapColorValue::negative(0.4),
            weight: 480.0,
            items_range: 3..5,
        },
        TreemapGroup {
            id: "util".into(),
            title: "Utilities".into(),
            meta: "+0.1%".into(),
            color: TreemapColorValue::Neutral,
            weight: 4.0,
            items_range: 5..6,
        },
        TreemapGroup {
            id: "empty".into(),
            title: "Empty".into(),
            meta: "".into(),
            color: TreemapColorValue::Neutral,
            weight: 10.0,
            items_range: 0..0,
        },
    ];

    let mut out_g = Vec::new();
    let mut out_t = Vec::new();
    let bounds = LogicalRect::new(px(0.0), px(0.0), px(800.0), px(400.0));
    fit_grouped_treemap(&items, &groups, bounds, 20, &mut out_g, &mut out_t);
    assert_eq!(out_g.len(), 2);
    assert!(out_t.iter().all(|t| t.title_font_size.is_some()));
    assert!(!out_t.iter().any(|t| items[t.index].id == "TINY_UNSORTED"));
    assert!(!out_t.iter().any(|t| items[t.index].id == "MICRO"));

    let g0 = out_g[0].rect;
    let g1 = out_g[1].rect;
    assert!(((g1.origin.x.0 - g0.right().0) - TREEMAP_GROUP_GUTTER).abs() < 1e-4);
    let g0_tiles: Vec<_> = out_t
        .iter()
        .filter(|t| {
            let r = groups[out_g[0].group_index].items_range.clone();
            r.contains(&t.index)
        })
        .collect();
    let min_y = g0_tiles
        .iter()
        .map(|t| t.rect.origin.y.0)
        .fold(f32::INFINITY, f32::min);
    assert!(((min_y - (g0.origin.y.0 + TREEMAP_GROUP_HEADER_H)) - 1.0).abs() < 1e-4);

    fit_grouped_treemap_with_mode(
        &items,
        &groups,
        bounds,
        20,
        TreemapFitMode::KeepAllHideOverflowLabels,
        &mut out_g,
        &mut out_t,
    );
    assert_eq!(out_g.len(), 3);
    assert_eq!(out_t.len(), 6);

    let mut gscratch = TreemapGroupedScratch::default();
    fit_grouped_treemap_with_scratch(
        &items,
        &groups,
        bounds,
        4,
        TreemapFitMode::KeepAllHideOverflowLabels,
        &mut gscratch,
        &mut scratch,
        &mut out_g,
        &mut out_t,
    );
    assert_eq!(out_g.len(), 3);
    assert_eq!(out_t.len(), 4);

    fit_grouped_treemap(&items, &groups, bounds, 2, &mut out_g, &mut out_t);
    assert_eq!(out_g.len(), 2);
    assert_eq!(out_t.len(), 2);

    fit_grouped_treemap(&items, &groups, bounds, 0, &mut out_g, &mut out_t);
    assert!(out_g.is_empty() && out_t.is_empty());

    let zero_only_group = [TreemapGroup {
        id: "z".into(),
        title: "Zero".into(),
        meta: "".into(),
        color: TreemapColorValue::Neutral,
        weight: 0.0,
        items_range: 0..2,
    }];
    fit_grouped_treemap(&items, &zero_only_group, bounds, 10, &mut out_g, &mut out_t);
    assert!(out_g.is_empty() && out_t.is_empty());
}

#[test]
fn treemap_pool_callbacks_resolvers_cache_and_zero_layout_updates() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "treemap-pool",
            LogicalSize::new(px(640.0), px(420.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::International,
        reduce_motion: true,
    });
    let asia_theme = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::Asia,
        reduce_motion: true,
    });

    let hovered_log = Rc::new(Cell::new(None));
    let clicked_log = Rc::new(Cell::new(None));
    let ctx_log = Rc::new(Cell::new(None));
    let group_log = Rc::new(Cell::new(None));

    let mut items = vec![
        TreemapItem {
            id: "A".into(),
            title: "NVDA".into(),
            subtitle: "+4.20%".into(),
            detail: "$28.4B".into(),
            weight: 400.0,
            color: TreemapColorValue::diverging(4.2, 3.0),
            highlighted: false,
            dimmed: false,
        },
        TreemapItem {
            id: "B".into(),
            title: "AAPL".into(),
            subtitle: "+1.10%".into(),
            detail: "$14.2B".into(),
            weight: 300.0,
            color: TreemapColorValue::diverging(1.1, 3.0),
            highlighted: false,
            dimmed: false,
        },
        TreemapItem {
            id: "C".into(),
            title: "JPM".into(),
            subtitle: "-0.85%".into(),
            detail: "$5.1B".into(),
            weight: 180.0,
            color: TreemapColorValue::diverging(-0.85, 3.0),
            highlighted: false,
            dimmed: false,
        },
        TreemapItem {
            id: "D".into(),
            title: "XOM".into(),
            subtitle: "+0.00%".into(),
            detail: "$2.0B".into(),
            weight: 80.0,
            color: TreemapColorValue::Categorical(1),
            highlighted: false,
            dimmed: false,
        },
        TreemapItem {
            id: "E".into(),
            title: "VERYLONGTICKERNAME".into(),
            subtitle: "-2.50%".into(),
            detail: "$0.1B".into(),
            weight: 2.0,
            color: TreemapColorValue::Solid(theme.palette.info.with_opacity(0.6)),
            highlighted: false,
            dimmed: false,
        },
    ];
    let mut groups = vec![
        TreemapGroup {
            id: "tech".into(),
            title: "Technology".into(),
            meta: "+2.85%".into(),
            color: TreemapColorValue::diverging(2.85, 3.0),
            weight: 700.0,
            items_range: 0..2,
        },
        TreemapGroup {
            id: "fin".into(),
            title: "Financials".into(),
            meta: "-0.85%".into(),
            color: TreemapColorValue::diverging(-0.85, 3.0),
            weight: 180.0,
            items_range: 2..3,
        },
        TreemapGroup {
            id: "energy".into(),
            title: "Energy".into(),
            meta: "+0.10%".into(),
            color: TreemapColorValue::Categorical(0),
            weight: 82.0,
            items_range: 3..5,
        },
    ];

    let mut pool = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column().fill());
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
    assert_eq!(
        app.window(wid).expect("w").children(pool.root()),
        vec![pool.groups_layer(), pool.tiles_layer()]
    );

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

    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(639.0), px(419.0)),
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 16.0).expect("leave nvda");

    let base_nodes = app.window(wid).expect("w").live_node_count();
    {
        let w = app.window_mut(wid).expect("w");
        pool.set_hovered(w, &theme, &items, Some(0));
        pool.set_hovered(w, &theme, &items, Some(0));
    }
    let hov_out = app.step_window(wid, 16.0).expect("set_hovered");
    assert!(!hov_out.did_layout);
    assert_eq!(app.window(wid).expect("w").live_node_count(), base_nodes);

    let custom_resolver = TreemapColorResolver::default_for_theme(&theme)
        .with_diverging(theme.palette.chart_series[0], theme.palette.chart_series[3])
        .with_sequential(theme.palette.accent, theme.palette.chart_series[0]);
    pool.set_resolver(Some(custom_resolver));
    assert_eq!(pool.resolver_for_theme(&theme), custom_resolver);

    items[0].highlighted = true;
    for item in &mut items[1..] {
        item.dimmed = true;
    }
    {
        let w = app.window_mut(wid).expect("w");
        pool.sync_visual_states(w, &theme, &items, Some(0));
        pool.sync_visual_states_with_resolver(
            w,
            &asia_theme,
            &items,
            Some(1),
            &TreemapColorResolver::default_for_theme(&asia_theme),
        );
    }
    let dim_out = app.step_window(wid, 16.0).expect("sync_visual_states");
    assert!(!dim_out.did_layout);
    assert_eq!(app.window(wid).expect("w").live_node_count(), base_nodes);

    pool.set_resolver(None);
    assert_eq!(
        pool.resolver_for_theme(&theme),
        TreemapColorResolver::default_for_theme(&theme)
    );

    items[0].subtitle = "+4.50%".into();
    items[0].detail = "$29.1B".into();
    groups[0].meta = "+3.10%".into();
    groups[0].color = TreemapColorValue::Sequential { normalized: 0.75 };
    groups[1].title = "Fin".into();
    groups[1].meta = "-1.2%".into();
    groups[1].color = TreemapColorValue::Sequential { normalized: 0.40 };
    groups[2].color = TreemapColorValue::Solid(theme.palette.warning);
    {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let _ = pool.sync_with_resolver(
            &mut ctx,
            &items,
            &groups,
            LogicalSize::new(px(640.05), px(420.05)),
            50,
            TreemapFitMode::KeepAllHideOverflowLabels,
            Some(0),
            &custom_resolver,
        );
    }
    let _ = app.step_window(wid, 16.0).expect("grouped update");

    app.activate_a11y(wid);
    groups[0].color = TreemapColorValue::Sequential { normalized: 0.10 };
    groups[1].color = TreemapColorValue::Diverging { normalized: 0.0 };
    groups[2].color = TreemapColorValue::Neutral;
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
        for g_idx in 0..3 {
            let hdr = pool.group_header_node(g_idx).expect("hdr");
            let meta_node = ctx.window.children(hdr)[1];
            let meta_col = ctx
                .window
                .text_content(meta_node)
                .and_then(|c| c.style_override.as_ref())
                .map(|s| s.color);
            assert_eq!(meta_col, Some(p.text_muted));
        }
    }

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

        let _ = pool.sync(
            &mut ctx,
            &items,
            LogicalSize::new(px(320.0), px(200.0)),
            5,
            None,
        );
        assert!(pool.fitted_groups().is_empty());
        assert!(pool.group_header_node(0).is_none());

        let _ = pool.sync(
            &mut ctx,
            &items[..1],
            LogicalSize::new(px(57.9), px(112.0)),
            1,
            None,
        );
        let tile0 = ctx.window.children(pool.tiles_layer())[0];
        assert_eq!(
            ctx.window
                .layout_style(tile0)
                .expect("compact")
                .taffy
                .padding,
            LayoutStyle::default()
                .padding(LogicalEdges::xy(px(COMPACT_TILE_PAD_X), px(TILE_PAD_Y)))
                .taffy
                .padding
        );
        items[0].title = "NVDB".into();
        let _ = pool.sync(
            &mut ctx,
            &items[..1],
            LogicalSize::new(px(58.1), px(112.0)),
            1,
            None,
        );
        assert_eq!(
            ctx.window
                .layout_style(tile0)
                .expect("standard")
                .taffy
                .padding,
            LayoutStyle::default()
                .padding(LogicalEdges::xy(px(TILE_PAD_X), px(TILE_PAD_Y)))
                .taffy
                .padding
        );

        let empty = pool.sync(
            &mut ctx,
            &[],
            LogicalSize::new(px(320.0), px(200.0)),
            5,
            None,
        );
        assert!(empty.is_empty());
        let empty_again = pool.sync(
            &mut ctx,
            &[],
            LogicalSize::new(px(320.0), px(200.0)),
            5,
            None,
        );
        assert!(empty_again.is_empty());
        let nan_empty = pool.sync(
            &mut ctx,
            &items,
            LogicalSize::new(px(f32::NAN), px(200.0)),
            5,
            None,
        );
        assert!(nan_empty.is_empty());

        pool.set_visible(ctx.window, true);
        pool.set_visible(ctx.window, false);
        pool.set_visible(ctx.window, false);
        pool.set_visible(ctx.window, true);
    }
    let _ = app.step_window(wid, 16.0).expect("final step");
}

#[test]
fn treemap_view_mount_custom_resolver_hover_and_shaper_bounds() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "treemap-view",
            LogicalSize::new(px(400.0), px(240.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let items = vec![
        TreemapItem {
            id: "a".into(),
            title: "ALPHA".into(),
            subtitle: "+3.2%".into(),
            detail: "$12B".into(),
            weight: 300.0,
            color: TreemapColorValue::positive(0.8),
            highlighted: true,
            dimmed: false,
        },
        TreemapItem {
            id: "b".into(),
            title: "BETA".into(),
            subtitle: "-1.5%".into(),
            detail: "".into(),
            weight: 150.0,
            color: TreemapColorValue::negative(0.5),
            highlighted: false,
            dimmed: false,
        },
    ];
    let hovered = Rc::new(Cell::new(None));
    let resolver = TreemapColorResolver::default_for_theme(&theme)
        .with_diverging(theme.palette.info, theme.palette.warning);

    let (tm_root, rects) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        let h = Rc::clone(&hovered);
        TreemapView::new(&items, LogicalSize::new(px(360.0), px(200.0)))
            .hovered(Some(0))
            .resolver(resolver)
            .mount(
                &mut ctx,
                root,
                Some(Rc::new(RefCell::new(move |idx| h.set(idx)))),
            )
    };
    let _ = app.step_window(wid, 16.0).expect("view render");
    assert_eq!(rects.len(), 2);

    let mut shaper = TextShaper::new();
    {
        let w = app.window(wid).expect("w");
        let tile_nodes = w.children(tm_root);
        assert_eq!(tile_nodes.len(), 2);
        for (i, lr) in rects.iter().enumerate() {
            let title_node = w.children(tile_nodes[i])[0];
            let content = w.text_content(title_node).expect("txt");
            let style = content.style_override.as_ref().expect("st");
            let shaped = shaper.shape(&content.text, &[], style, None);
            let pad = tile_pad_x(lr.rect.size.width.0);
            assert!(shaped.width <= lr.rect.size.width.0 - 2.0 * pad);
            assert!(shaped.height <= lr.rect.size.height.0 - 2.0 * TILE_PAD_Y);
        }
    }

    let r0 = rects[0].rect;
    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: LogicalPoint::new(
                px(r0.origin.x.0 + r0.size.width.0 * 0.5),
                px(r0.origin.y.0 + r0.size.height.0 * 0.5),
            ),
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 16.0).expect("enter");
    assert_eq!(hovered.get(), Some(0));

    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(395.0), px(235.0)),
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 16.0).expect("leave");
    assert_eq!(hovered.get(), None);
}

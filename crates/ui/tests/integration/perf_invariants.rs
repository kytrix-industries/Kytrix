use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use smol_str::format_smolstr;
use ui::{
    app::Window,
    canvas::{CanvasContent, DiscInstance},
    color::Color,
    context::{UiContext, WindowBackdropRoot},
    controls::{
        feedback::BrandLoader,
        icon::{Icon, IconName},
        input::SearchInput,
        key_value::KeyValueRow,
        overlay::HoverCard,
        plot::{
            frame::{PlotFrame, PlotFrameConfig, PlotFrameSync},
            hover_card::PlotHoverCardHandle,
            hud::{PlotBucketReadout, PlotHudHandle, PlotPointerInput, PlotSnapDot},
            scale::{AxisScale, compute_nice_scale},
            series::{LayerPool, SeriesData, build_series_canvas, push_horizontal_grid},
            viewport::PlotViewport,
        },
        row_fill::{RowFill, RowFillAnchor, RowFillHandle},
        row_flash::{RowFlashHandle, RowFlashSpec},
        scroll_area::{ScrollArea, ScrollbarMetrics},
        select::{Combobox, MultiCombobox, MultiSelect, SelectOption},
        slider::Slider,
        sparkline::{SparklineData, SparklineStyle},
        surface::GlassPanel,
        table::{
            action_cells::{
                CheckboxCell, CheckboxCellHandle, IconActionCell, IconActionCellHandle,
                RangeBarCell, RangeBarCellHandle, SparklineCell, SparklineCellHandle,
            },
            grid::{PinnedSummarySlot, Table, TableConfig},
            spec::{ColumnAlign, ColumnSpec},
            text_cells::{NumericCell, NumericCellHandle, TextCell, TextCellHandle},
        },
        virtual_list::{RowBindMeta, RowSlot, RowSlotHost, VisibleCols},
    },
    event::{
        InputKind, KeyCode, Modifiers, PointerButton, ScrollDelta, ScrollPhase, WindowBackdropMode,
    },
    headless::{HeadlessApp, HeadlessBackend},
    interaction::{PopupAlign, PopupSide},
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    resources::{DecodedImage, ResourceManager},
    style::{Clip, LayoutStyle, VisualStyle},
    text::{
        atlas::{AtlasKind, GlyphAtlas, GlyphKey},
        shaper::{TextShaper, TextSpan, TextStyle},
    },
    theme::{MarketColorScheme, TextRole, Theme, ThemeConfig},
    tree::{NodeId, ScrollAxes},
};

#[test]
fn dashboard_800_and_steady_state_invariants() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "inv-dashboard",
            LogicalSize::new(px(1280.0), px(720.0)),
            ScaleFactor::ONE,
        )
        .expect("headless window");

    let (anim_node, a11y_target) = {
        let w = headless.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        let mut first_cell = root;
        let mut last_btn = root;
        for r in 0..80 {
            let row = ctx.mount_box(
                root,
                LayoutStyle::default()
                    .row()
                    .width(px(1200.0))
                    .height(px(18.0))
                    .clip(Clip::Bounds),
                VisualStyle::default().with_background(Color::hex(0x141923)),
            );
            for c in 0..10 {
                let cell = ctx.mount_box(
                    row,
                    LayoutStyle::default().width(px(110.0)).height(px(16.0)),
                    VisualStyle::default().with_background(Color::hex(0x1C2331)),
                );
                ctx.set_a11y(cell, accesskit::Role::Button, format!("c-{r}-{c}"), None);
                if r == 0 && c == 0 {
                    first_cell = cell;
                }
                last_btn = cell;
            }
        }
        let boundary = ctx.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .width(px(260.0))
                .height(px(24.0))
                .clip(Clip::Bounds),
            VisualStyle::default(),
        );
        ctx.mount_text(
            boundary,
            "BTC-USDT 98,432.50",
            TextRole::ControlLabel,
            ctx.theme.palette.text_primary,
            LayoutStyle::default(),
        );
        (first_cell, last_btn)
    };

    let init_out = headless.step_window(win, 16.0).expect("init frame");
    #[cfg(target_os = "macos")]
    assert!(
        init_out.render_stats.backend_name.starts_with("Metal")
            && !init_out
                .render_stats
                .backend_name
                .eq_ignore_ascii_case("wgpu")
    );
    #[cfg(target_os = "linux")]
    assert!(
        init_out.render_stats.backend_name.starts_with("Vulkan")
            && !init_out
                .render_stats
                .backend_name
                .eq_ignore_ascii_case("wgpu")
    );
    let dashboard_800_draw_calls = init_out.render_stats.draw_calls as u64;
    assert!(
        dashboard_800_draw_calls > 0 && dashboard_800_draw_calls <= 16,
        "dashboard_800_draw_calls={dashboard_800_draw_calls}"
    );

    let mut idle_frames_rendered = 0u64;
    for _ in 0..6 {
        let o = headless.step_window(win, 16.0).expect("idle frame");
        if !o.idle {
            idle_frames_rendered += 1;
        }
    }
    assert_eq!(idle_frames_rendered, 0, "idle_frames_rendered");

    headless.window_mut(win).expect("w").mark_scene_dirty();
    let steady_out = headless.step_window(win, 16.0).expect("steady repaint");
    let glyph_atlas_steady_upload_bytes = steady_out.render_stats.atlas_upload_bytes;
    assert_eq!(
        glyph_atlas_steady_upload_bytes, 0,
        "glyph_atlas_steady_upload_bytes"
    );
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    assert_eq!(
        glyph_atlas_steady_upload_bytes, 0,
        "steady_state_full_atlas_uploads"
    );

    {
        let w = headless.window_mut(win).expect("w");
        w.animate_scalar(
            Some(anim_node),
            ui::animation::PropertyKind::Opacity,
            0.3,
            1.0,
            ui::animation::TransitionCurve::Timed {
                duration_s: 60.0,
                easing: ui::animation::Easing::Linear,
                repeat: ui::animation::RepeatMode::Infinite,
            },
            0.0,
        );
    }
    let _ = headless.step_window(win, 16.0).expect("motion prime");
    let rebuilds_before = headless.batch_rebuilds(win);
    let mut motion_only_layout_runs = 0u64;
    let mut motion_only_paint_runs = 0u64;
    for _ in 0..15 {
        let o = headless.step_window(win, 16.0).expect("motion step");
        if o.did_layout {
            motion_only_layout_runs += 1;
        }
        if o.did_paint {
            motion_only_paint_runs += 1;
        }
    }
    let motion_only_batch_rebuilds = headless.batch_rebuilds(win) - rebuilds_before;
    assert_eq!(motion_only_batch_rebuilds, 0, "motion_only_batch_rebuilds");
    assert_eq!(motion_only_layout_runs, 0, "motion_only_layout_runs");
    assert_eq!(motion_only_paint_runs, 0, "motion_only_paint_runs");

    headless
        .window_mut(win)
        .expect("w")
        .cancel_node_animations(anim_node);
    let _ = headless.step_window(win, 16.0).expect("settle");

    headless.activate_a11y(win);
    let full_update = headless.take_a11y_update(win).expect("initial a11y");
    assert!(full_update.nodes.len() > 500);
    headless
        .window_mut(win)
        .expect("w")
        .set_a11y_value(a11y_target, Some("v-inc".into()));
    let inc_update = headless.take_a11y_update(win).expect("inc a11y");
    let a11y_incremental_dirty_nodes = inc_update.nodes.len() as u64;
    assert!(
        (1..=4).contains(&a11y_incremental_dirty_nodes),
        "a11y_incremental_dirty_nodes={a11y_incremental_dirty_nodes}"
    );

    let mut rm = ResourceManager::new(1024 * 64);
    for i in 0..8 {
        let mut rgba = vec![0u8; 64 * 64 * 4];
        rgba[0] = i as u8;
        rgba[3] = 255;
        rm.register_decoded_image(DecodedImage::from_srgb_rgba8(64, 64, rgba));
    }
    assert!(
        rm.used_bytes() <= rm.budget_bytes() && rm.eviction_count() > 0,
        "resource_lru_budget_enforced"
    );
}

#[test]
fn terminal_1080p_gpu_telemetry_invariants() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win1080 = headless
        .create_window(
            "inv-terminal-1080p",
            LogicalSize::new(px(1920.0), px(1080.0)),
            ScaleFactor::ONE,
        )
        .expect("1080p window");
    let quote_node = {
        let w = headless.window_mut(win1080).expect("w");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        let header = ctx.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .width(px(1920.0))
                .height(px(48.0)),
            VisualStyle::default()
                .with_background(Color::hex(0x18181C))
                .with_backdrop_blur(px(10.0)),
        );
        let quote = ctx.mount_text(
            header,
            "BTC-USDT 98,432.50",
            TextRole::ControlLabel,
            ctx.theme.palette.text_primary,
            LayoutStyle::default().width(px(220.0)).height(px(24.0)),
        );
        for r in 0..40 {
            let row = ctx.mount_box(
                root,
                LayoutStyle::default()
                    .row()
                    .width(px(1920.0))
                    .height(px(22.0))
                    .clip(Clip::Bounds),
                VisualStyle::default().with_background(Color::hex(0x141923)),
            );
            for c in 0..8 {
                let _ = ctx.mount_box(
                    row,
                    LayoutStyle::default().width(px(220.0)).height(px(18.0)),
                    VisualStyle::default().with_background(if (r + c) % 2 == 0 {
                        Color::hex(0x1C2331)
                    } else {
                        Color::hex(0x18202D)
                    }),
                );
            }
        }
        quote
    };
    let _ = headless.step_window(win1080, 16.0).expect("1080p init");

    #[cfg(any(target_os = "windows", target_os = "macos"))]
    let tel_before_tick = headless.gpu_telemetry(win1080).unwrap_or_default();
    for tick in 1..=10u64 {
        let _ = headless
            .window_mut(win1080)
            .expect("w")
            .set_text_paint_only(
                quote_node,
                format!("BTC-USDT {:.2}", 98_400.0 + (tick % 99) as f64),
            );
        let _ = headless.step_window(win1080, 16.0).expect("1080p tick");
    }
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    let tel_after_tick = headless.gpu_telemetry(win1080).unwrap_or_default();

    #[cfg(target_os = "macos")]
    {
        let steady_state_arena_reallocs = tel_after_tick
            .upload_arena_reallocs
            .saturating_sub(tel_before_tick.upload_arena_reallocs);
        assert_eq!(
            steady_state_arena_reallocs, 0,
            "steady_state_arena_reallocs"
        );
        assert_eq!(
            tel_after_tick.command_allocators, 3,
            "metal_frame_ring_slots"
        );
        assert!(
            tel_after_tick.max_in_flight <= 3,
            "metal_max_in_flight_frames"
        );
    }

    #[cfg(target_os = "windows")]
    {
        let d3d12_steady_quote_tick_gpu_allocs = tel_after_tick
            .gpu_alloc_count
            .saturating_sub(tel_before_tick.gpu_alloc_count);
        let d3d12_partial_scissor_active = tel_after_tick
            .partial_scissor_frames
            .saturating_sub(tel_before_tick.partial_scissor_frames);
        let d3d12_committed_vram_mib = tel_after_tick.committed_gpu_bytes / (1024 * 1024);
        assert_eq!(
            tel_after_tick.command_allocators, 2,
            "d3d12_command_allocator_count"
        );
        assert!(
            tel_after_tick.max_in_flight <= 2,
            "d3d12_max_in_flight_frames"
        );
        assert!(
            d3d12_partial_scissor_active >= 1,
            "d3d12_partial_scissor_active"
        );
        assert_eq!(
            d3d12_steady_quote_tick_gpu_allocs, 0,
            "d3d12_steady_quote_tick_gpu_allocs"
        );
        assert!(d3d12_committed_vram_mib <= 96, "d3d12_committed_vram_mib");
    }

    headless
        .trim_idle_resources(win1080)
        .expect("trim idle resources");
}

#[test]
fn scrollbar_structural_invariants() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let swin = headless
        .create_window(
            "inv-scrollbar",
            LogicalSize::new(px(640.0), px(400.0)),
            ScaleFactor::ONE,
        )
        .expect("sb win");
    let sa = {
        let w = headless.window_mut(swin).expect("w");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = WindowBackdropRoot::mount(
            &mut ctx,
            LayoutStyle::default().row().gap(px(16.0), px(0.0)),
        );
        let sa = ScrollArea::new()
            .layout(LayoutStyle::default().size(px(240.0), px(200.0)))
            .axes(ScrollAxes::Vertical)
            .mount(&mut ctx, root);
        ctx.mount_box(
            sa.viewport(),
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1200.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        sa
    };
    let _ = headless.step_window(swin, 16.0).expect("sb init");

    let host_r = headless
        .window(swin)
        .expect("w")
        .node_screen_rect(sa.outer());
    let host_right = host_r.origin.x.0 + host_r.size.width.0;
    let host_y = host_r.origin.y.0;

    let mut scrollbar_wheel_pulse_layouts = 0u64;
    headless.inject_input(
        swin,
        InputKind::Scroll {
            position: LogicalPoint::new(px(host_r.origin.x.0 + 40.0), px(host_y + 40.0)),
            delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(80.0))),
            phase: ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
    for dt in [16.0, 500.0, 120.0, 200.0] {
        if headless.step_window(swin, dt).expect("wheel").did_layout {
            scrollbar_wheel_pulse_layouts += 1;
        }
    }
    assert_eq!(
        scrollbar_wheel_pulse_layouts, 0,
        "scrollbar_wheel_pulse_layouts"
    );

    let rebuilds_before_hover = headless.batch_rebuilds(swin);
    let mut scrollbar_hover_expand_layouts = 0u64;
    let mut scrollbar_hover_anim_paint_or_layout = 0u64;
    headless.inject_input(
        swin,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(host_right - 4.0), px(host_y + 40.0)),
            modifiers: Modifiers::empty(),
        },
    );
    for _ in 0..10 {
        let o = headless.step_window(swin, 1.0).expect("hover anim");
        if o.did_layout {
            scrollbar_hover_expand_layouts += 1;
        }
        if o.did_layout || o.did_paint || !o.motion_only_update {
            scrollbar_hover_anim_paint_or_layout += 1;
        }
    }
    for _ in 0..8 {
        if headless.step_window(swin, 20.0).expect("settle").did_layout {
            scrollbar_hover_expand_layouts += 1;
        }
    }
    let scrollbar_hover_expand_rebuilds = headless.batch_rebuilds(swin) - rebuilds_before_hover;
    assert_eq!(
        scrollbar_hover_expand_layouts, 0,
        "scrollbar_hover_expand_layouts"
    );
    assert_eq!(
        scrollbar_hover_expand_rebuilds, 0,
        "scrollbar_hover_expand_rebuilds"
    );
    assert_eq!(
        scrollbar_hover_anim_paint_or_layout, 0,
        "scrollbar_hover_anim_paint_or_layout"
    );

    assert!(sa.is_vertical_scrollbar_visible());
    let hx = host_right - ScrollbarMetrics::EDGE_INSET_PX - 2.0;
    let hy = host_y + 24.0;
    let mut scrollbar_drag_layouts = 0u64;
    headless.inject_input(
        swin,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(hx), px(hy)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    if headless.step_window(swin, 16.0).expect("down").did_layout {
        scrollbar_drag_layouts += 1;
    }
    for dy in [15.0f32, 30.0, 45.0] {
        headless.inject_input(
            swin,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(hx), px(hy + dy)),
                modifiers: Modifiers::empty(),
            },
        );
        if headless.step_window(swin, 16.0).expect("move").did_layout {
            scrollbar_drag_layouts += 1;
        }
    }
    headless.inject_input(
        swin,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(hx), px(hy + 45.0)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    if headless.step_window(swin, 16.0).expect("up").did_layout {
        scrollbar_drag_layouts += 1;
    }
    assert_eq!(scrollbar_drag_layouts, 0, "scrollbar_drag_layouts");
}

#[test]
fn multi_combobox_2k_and_multi_select_invariants() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let ms_win = headless
        .create_window(
            "inv-multi-select",
            LogicalSize::new(px(1280.0), px(720.0)),
            ScaleFactor::ONE,
        )
        .expect("ms win");
    let ms_theme = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::International,
        reduce_motion: true,
    });
    let opts_2k: Vec<SelectOption> = (0..2000)
        .map(|i| {
            SelectOption::new(format!("id-{i}"), format!("Venue #{i:04} Spot/Perp"))
                .trigger_label(format!("V-{i:04}"))
                .meta(format!("Tier-{}", i % 7))
        })
        .collect();
    let (mut mc, mut ms) = {
        let w = headless.window_mut(ms_win).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&ms_theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        for i in 0..200 {
            let b = ctx.mount_box(
                root,
                LayoutStyle::default().size(px(16.0), px(16.0)),
                VisualStyle::default(),
            );
            ctx.set_a11y(b, accesskit::Role::Button, format!("sib-{i}"), None);
        }
        let mc_h = MultiCombobox::new(opts_2k.clone(), vec![0, 1])
            .animate_enter(false)
            .mount(&mut ctx, root);
        let ms_h = MultiSelect::new(opts_2k, vec![0, 1])
            .animate_enter(false)
            .mount(&mut ctx, root);
        (mc_h, ms_h)
    };
    let _ = headless.step_window(ms_win, 16.0).expect("ms init");

    {
        let w = headless.window_mut(ms_win).expect("w");
        assert!(mc.open(w, false));
    }
    let _ = headless.step_window(ms_win, 16.0).expect("mc open");

    let (multi_combobox_2k_mounted_rows, base_live, search_node) = {
        let w = headless.window(ms_win).expect("w");
        let panel = w.top_popup_root().expect("mc panel");
        let scroll_outer = *w.children(panel).last().expect("scroll outer");
        let vp = w.first_child(scroll_outer).expect("vp");
        let items_col = w.first_child(vp).expect("items_col");
        let mut stack = vec![panel];
        let mut sn: Option<NodeId> = None;
        while let Some(n) = stack.pop() {
            if w.editor(n).is_some() {
                sn = Some(n);
                break;
            }
            for c in w.children(n) {
                stack.push(c);
            }
        }
        (
            w.children(items_col).len() as u64,
            w.live_node_count() as u64,
            sn.expect("search node"),
        )
    };
    assert!(
        multi_combobox_2k_mounted_rows > 0 && multi_combobox_2k_mounted_rows <= 20,
        "multi_combobox_2k_mounted_rows={multi_combobox_2k_mounted_rows}"
    );

    let mut multi_combobox_2k_filter_live_node_churn = 0u64;
    for q in ["venue", "15", "spot", "zzzz_none", ""] {
        {
            let w = headless.window_mut(ms_win).expect("w");
            w.set_editor_text_undoable(search_node, q, true);
        }
        headless.key_tap(ms_win, KeyCode::ArrowRight, Modifiers::empty());
        let _ = headless.step_window(ms_win, 16.0).expect("filter step");
        let cur_live = headless.window(ms_win).expect("w").live_node_count() as u64;
        multi_combobox_2k_filter_live_node_churn =
            multi_combobox_2k_filter_live_node_churn.max(cur_live.abs_diff(base_live));
    }
    assert_eq!(
        multi_combobox_2k_filter_live_node_churn, 0,
        "multi_combobox_2k_filter_live_node_churn"
    );

    let mut multi_combobox_2k_toggle_live_node_churn = 0u64;
    for i in 2..22 {
        {
            let w = headless.window_mut(ms_win).expect("w");
            let _ = mc.toggle(w, i, &ms_theme);
        }
        let _ = headless.step_window(ms_win, 16.0).expect("toggle step");
        let cur_live = headless.window(ms_win).expect("w").live_node_count() as u64;
        multi_combobox_2k_toggle_live_node_churn =
            multi_combobox_2k_toggle_live_node_churn.max(cur_live.abs_diff(base_live));
    }
    assert_eq!(
        multi_combobox_2k_toggle_live_node_churn, 0,
        "multi_combobox_2k_toggle_live_node_churn"
    );
    {
        let w = headless.window_mut(ms_win).expect("w");
        let _ = mc.close(w);
    }
    let _ = headless.step_window(ms_win, 16.0).expect("mc close");

    {
        let w = headless.window_mut(ms_win).expect("w");
        let _ = ms.set_selected(w, vec![0, 1, 2], &ms_theme);
    }
    let _ = headless.step_window(ms_win, 16.0).expect("ms settle 1");
    let _ = headless.step_window(ms_win, 16.0).expect("ms settle 2");
    let noop_changed = {
        let w = headless.window_mut(ms_win).expect("w");
        ms.set_selected(w, vec![2, 0, 2, 1], &ms_theme)
    };
    let noop_out = headless.step_window(ms_win, 16.0).expect("ms noop step");
    assert!(
        !noop_changed && noop_out.idle,
        "multi_select_noop_set_selected_idle"
    );

    {
        let w = headless.window_mut(ms_win).expect("w");
        assert!(ms.open(w, false));
    }
    let _ = headless.step_window(ms_win, 16.0).expect("ms open");
    let mut multi_select_toggle_layout_runs = 0u64;
    for idx in 3..8 {
        {
            let w = headless.window_mut(ms_win).expect("w");
            assert!(ms.toggle(w, idx, &ms_theme));
        }
        if headless
            .step_window(ms_win, 16.0)
            .expect("toggle")
            .did_layout
        {
            multi_select_toggle_layout_runs += 1;
        }
    }
    assert_eq!(
        multi_select_toggle_layout_runs, 0,
        "multi_select_toggle_layout_runs"
    );

    headless.activate_a11y(ms_win);
    let _ = headless.take_a11y_update(ms_win);
    {
        let w = headless.window_mut(ms_win).expect("w");
        assert!(ms.toggle(w, 9, &ms_theme));
    }
    let multi_select_toggle_a11y_dirty_nodes = headless
        .take_a11y_update(ms_win)
        .map_or(0, |u| u.nodes.len() as u64);
    assert!(
        (1..=4).contains(&multi_select_toggle_a11y_dirty_nodes),
        "multi_select_toggle_a11y_dirty_nodes={multi_select_toggle_a11y_dirty_nodes}"
    );
    let _ = Combobox::new(Vec::new(), None);
}

#[test]
fn brand_loader_1080p_and_d3d12_invariants() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let bl_win = headless
        .create_window(
            "inv-brand-loader-1080p",
            LogicalSize::new(px(1920.0), px(1080.0)),
            ScaleFactor::ONE,
        )
        .expect("bl win");
    let holder = {
        let w = headless.window_mut(bl_win).expect("w");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        let holder = ctx.mount_box(
            root,
            LayoutStyle::default().column().gap(px(0.0), px(12.0)),
            VisualStyle::default(),
        );
        BrandLoader::new(px(36.0)).mount(&mut ctx, holder);
        let row = ctx.mount_box(
            holder,
            LayoutStyle::default().row().gap(px(12.0), px(0.0)),
            VisualStyle::default(),
        );
        for _ in 0..8 {
            BrandLoader::new(px(24.0)).mount(&mut ctx, row);
        }
        holder
    };

    let init_out = headless.step_window(bl_win, 16.0).expect("bl init");
    let brand_loader_instanced_draw_calls = init_out.render_stats.draw_calls as u64;
    assert!(
        brand_loader_instanced_draw_calls > 0 && brand_loader_instanced_draw_calls <= 4,
        "brand_loader_instanced_draw_calls={brand_loader_instanced_draw_calls}"
    );

    let _ = headless.step_window(bl_win, 16.0).expect("bl prime");
    let rebuilds_before = headless.batch_rebuilds(bl_win);
    #[cfg(target_os = "windows")]
    let tel_before = headless.gpu_telemetry(bl_win).unwrap_or_default();
    let mut brand_loader_motion_layout_runs = 0u64;
    let mut brand_loader_motion_paint_runs = 0u64;
    for _ in 0..10 {
        let o = headless.step_window(bl_win, 16.0).expect("bl motion step");
        if o.did_layout {
            brand_loader_motion_layout_runs += 1;
        }
        if o.did_paint {
            brand_loader_motion_paint_runs += 1;
        }
    }
    #[cfg(target_os = "windows")]
    let tel_after = headless.gpu_telemetry(bl_win).unwrap_or_default();
    let brand_loader_motion_batch_rebuilds = headless.batch_rebuilds(bl_win) - rebuilds_before;
    assert_eq!(
        brand_loader_motion_batch_rebuilds, 0,
        "brand_loader_motion_batch_rebuilds"
    );
    assert_eq!(
        brand_loader_motion_layout_runs, 0,
        "brand_loader_motion_layout_runs"
    );
    assert_eq!(
        brand_loader_motion_paint_runs, 0,
        "brand_loader_motion_paint_runs"
    );

    #[cfg(target_os = "windows")]
    {
        let brand_loader_d3d12_partial_scissor_active = tel_after
            .partial_scissor_frames
            .saturating_sub(tel_before.partial_scissor_frames);
        let brand_loader_d3d12_steady_gpu_allocs = tel_after
            .gpu_alloc_count
            .saturating_sub(tel_before.gpu_alloc_count);
        assert!(
            brand_loader_d3d12_partial_scissor_active >= 1,
            "brand_loader_d3d12_partial_scissor_active"
        );
        assert_eq!(
            brand_loader_d3d12_steady_gpu_allocs, 0,
            "brand_loader_d3d12_steady_gpu_allocs"
        );
    }

    {
        let w = headless.window_mut(bl_win).expect("w");
        let _ = w.set_layout_style(holder, LayoutStyle::default().display_none());
    }
    let _ = headless.step_window(bl_win, 16.0).expect("bl hide settle");
    let mut brand_loader_hidden_non_idle = 0u64;
    for _ in 0..5 {
        if !headless.step_window(bl_win, 16.0).expect("hidden").idle {
            brand_loader_hidden_non_idle += 1;
        }
    }
    assert_eq!(
        brand_loader_hidden_non_idle, 0,
        "brand_loader_hidden_non_idle"
    );

    {
        let w = headless.window_mut(bl_win).expect("w");
        let _ = w.set_layout_style(
            holder,
            LayoutStyle::default().column().gap(px(0.0), px(12.0)),
        );
    }
    let _ = headless.step_window(bl_win, 16.0).expect("bl restore");
    headless
        .window_mut(bl_win)
        .expect("w")
        .set_reduce_motion(true);
    let _ = headless.step_window(bl_win, 16.0).expect("bl rm settle");
    let mut brand_loader_reduce_motion_non_idle = 0u64;
    for _ in 0..5 {
        if !headless.step_window(bl_win, 16.0).expect("rm").idle {
            brand_loader_reduce_motion_non_idle += 1;
        }
    }
    assert_eq!(
        brand_loader_reduce_motion_non_idle, 0,
        "brand_loader_reduce_motion_non_idle"
    );
}

#[test]
fn startup_first_frame_and_font_targeted_init_invariants() {
    let mut startup_headless = HeadlessApp::new(HeadlessBackend::Auto);
    let start_win = startup_headless
        .create_window(
            "inv-startup-first-frame",
            LogicalSize::new(px(1280.0), px(720.0)),
            ScaleFactor::ONE,
        )
        .expect("startup gate window");
    let layout_passes = Rc::new(Cell::new(0u64));
    {
        let w = startup_headless.window_mut(start_win).expect("w");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        let lp = Rc::clone(&layout_passes);
        ctx.window.on_layout_change(root, move |_, _| {
            lp.set(lp.get() + 1);
        });
        let icon_row = ctx.mount_box(
            root,
            LayoutStyle::default().row().gap(px(4.0), px(0.0)),
            VisualStyle::default(),
        );
        for &name in IconName::ALL.iter().take(30) {
            let _ = Icon::new(name).size(px(16.0)).mount(&mut ctx, icon_row);
        }
        let _ = ctx.mount_text(
            root,
            "BTC-USDT 98,432.50 永续合约 启动首帧门禁",
            TextRole::ControlLabel,
            ctx.theme.palette.text_primary,
            LayoutStyle::default(),
        );
    }
    #[cfg(target_os = "windows")]
    let tel_before = startup_headless
        .gpu_telemetry(start_win)
        .unwrap_or_default();
    let first_out = startup_headless
        .step_window(start_win, 16.0)
        .expect("startup first frame");
    #[cfg(target_os = "windows")]
    let tel_after = startup_headless
        .gpu_telemetry(start_win)
        .unwrap_or_default();

    let first_frame_glyph_atlas_upload_bytes = first_out.render_stats.atlas_upload_bytes;
    assert!(
        first_frame_glyph_atlas_upload_bytes > 0 && first_frame_glyph_atlas_upload_bytes <= 524_288,
        "first_frame_glyph_atlas_upload_bytes={first_frame_glyph_atlas_upload_bytes}"
    );
    let first_frame_icon_30_draw_calls = first_out.render_stats.draw_calls as u64;
    assert!(
        first_frame_icon_30_draw_calls > 0 && first_frame_icon_30_draw_calls <= 6,
        "first_frame_icon_30_draw_calls={first_frame_icon_30_draw_calls}"
    );
    assert_eq!(layout_passes.get(), 1, "first_frame_layout_passes");

    #[cfg(target_os = "windows")]
    {
        assert_eq!(
            tel_after.upload_arena_reallocs, 0,
            "first_frame_upload_arena_reallocs"
        );
        let first_frame_icon_30_gpu_allocs = tel_after
            .gpu_alloc_count
            .saturating_sub(tel_before.gpu_alloc_count);
        assert!(
            first_frame_icon_30_gpu_allocs <= 4,
            "first_frame_icon_30_gpu_allocs={first_frame_icon_30_gpu_allocs}"
        );
        let d3d12_startup_committed_vram_mib = tel_after.committed_gpu_bytes.div_ceil(1024 * 1024);
        assert!(
            d3d12_startup_committed_vram_mib <= 96,
            "d3d12_startup_committed_vram_mib={d3d12_startup_committed_vram_mib}"
        );
    }

    let mut shaper = TextShaper::new();
    let style = TextStyle::default();
    let shaped = shaper.shape("BTC-USDT 98,432.50 永续合约", &[], &style, None);
    assert!(shaped.width > 0.0);
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    assert!(
        !shaper.system_fonts_loaded(),
        "font_targeted_init_skips_system_scan"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn macos_static_backdrop_kawase_passes_invariant() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "inv-static-backdrop-kawase",
            LogicalSize::new(px(256.0), px(256.0)),
            ScaleFactor::ONE,
        )
        .expect("bd static win");
    {
        let w = headless.window_mut(win).expect("w");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        let _ = ctx.mount_box(
            root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .size(px(256.0), px(256.0)),
            VisualStyle::default().with_background(Color::hex(0x1E293B)),
        );
        let _ = ctx.mount_box(
            root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(16.0), px(16.0))
                .size(px(96.0), px(64.0)),
            VisualStyle::default()
                .with_radius(px(6.0))
                .with_backdrop_blur(px(8.0)),
        );
    }
    let _ = headless.step_window(win, 16.0).expect("bd static frame 1");
    let single_passes = headless.kawase_pass_count(win);
    assert!(single_passes >= 2);
    {
        let w = headless.window_mut(win).expect("w");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = ctx.root();
        let _ = ctx.mount_box(
            root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(140.0), px(16.0))
                .size(px(96.0), px(64.0)),
            VisualStyle::default()
                .with_radius(px(6.0))
                .with_backdrop_blur(px(8.0)),
        );
    }
    let _ = headless.step_window(win, 16.0).expect("bd static frame 2");
    let two_passes = headless
        .kawase_pass_count(win)
        .saturating_sub(single_passes);
    let static_backdrop_kawase_passes = two_passes.saturating_sub(single_passes);
    assert_eq!(
        static_backdrop_kawase_passes, 0,
        "static_backdrop_kawase_passes"
    );
}

#[test]
fn perf_suite_measures_and_reports_cleanly() {
    let mut suite = ui::perf::PerfSuite::new("test-integration");
    assert!(suite.rounds() >= 1);
    suite.measure_us("op_us", 1, 2, 1_000_000.0, || {
        std::hint::black_box(1u64);
    });
    suite.measure_batched_us("batched_us", 1, 2, 1_000_000.0, || {
        std::hint::black_box(2u64);
    });
    suite.measure_probe_us("probe_us", 1_000_000.0, || 1.0);
    assert_eq!(suite.report().metrics.len(), 3);
    assert!(suite.to_json().contains("\"metrics\""));
}

#[test]
fn mask_atlas_r8_1bpp_upload_budget() {
    assert_eq!(AtlasKind::Mask.bytes_per_pixel(), 1);
    assert_eq!(AtlasKind::Color.bytes_per_pixel(), 4);

    let mut shaper = TextShaper::new();
    let style = TextStyle::default().with_size(px(14.0));
    let shaped = shaper.shape("BTC外观服务器管理新增代理", &[], &style, None);
    let mut atlas = GlyphAtlas::new(512, 2);
    let mut uploaded_any = false;
    for run in shaped.lines.iter().flat_map(|l| &l.runs) {
        for g in &run.glyphs {
            let key = GlyphKey::new(
                run.font_key,
                g.glyph_id,
                run.font_size,
                0,
                run.skew_deg,
                run.embolden,
                true,
                &run.normalized_coords,
            );
            if let Some(entry) =
                atlas.get_or_rasterize(&run.font_data, key, &run.normalized_coords, 0)
            {
                assert_eq!(entry.kind, AtlasKind::Mask);
                uploaded_any = true;
            }
        }
    }
    assert!(uploaded_any);
    let (kind, sz, _, _, backing) = atlas.page_info(0).expect("mask page");
    assert_eq!(kind, AtlasKind::Mask);
    assert_eq!(backing.len(), sz as usize * sz as usize);
    let dirty = atlas.drain_dirty_uploads();
    assert!(!dirty.is_empty());
    for rect in dirty {
        assert_eq!(
            rect.pixels.len(),
            rect.width as usize * rect.height as usize
        );
    }

    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "inv-mask-r8-budget",
            LogicalSize::new(px(1280.0), px(720.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    {
        let w = headless.window_mut(win).expect("w");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        for &name in IconName::ALL.iter().take(16) {
            let _ = Icon::new(name).size(px(16.0)).mount(&mut ctx, root);
        }
        let _ = ctx.mount_text(
            root,
            "BTC-USDT 98,432.50 外观 服务器管理 新增代理 永续合约",
            TextRole::ControlLabel,
            ctx.theme.palette.text_primary,
            LayoutStyle::default(),
        );
    }
    let init_out = headless.step_window(win, 16.0).expect("init");
    assert!(
        init_out.render_stats.atlas_upload_bytes > 0
            && init_out.render_stats.atlas_upload_bytes <= 131_072,
        "atlas_upload_bytes={}",
        init_out.render_stats.atlas_upload_bytes
    );

    headless.window_mut(win).expect("w").mark_scene_dirty();
    let steady_out = headless.step_window(win, 16.0).expect("steady");
    assert_eq!(steady_out.render_stats.atlas_upload_bytes, 0);
}

#[test]
fn fast_shaper_ascii_and_cjk_hit_invariant() {
    let mut shaper = TextShaper::new();
    let _ = shaper.set_locale(Some("zh-CN"));
    let labels = [
        "BTC-USDT",
        "98,432.50",
        "Settings",
        "Add Proxy",
        "API Key",
        "外观",
        "服务器管理",
        "新增代理",
        "永续合约 +12.5%",
        "Proxy 服务器 01",
    ];
    for fs in [12.0f32, 14.0, 16.0] {
        let style = TextStyle::default().with_size(px(fs));
        for label in labels {
            let plain = shaper.shape(label, &[], &style, None);
            assert!(
                plain.used_fast_path,
                "expected fast path hit for plain '{label}' @ {fs}"
            );
            assert_eq!(plain.lines.len(), 1);
            assert!(plain.width > 0.0);

            let color_span = [TextSpan {
                start: 0,
                end: label.len(),
                color: Some(Color::hex(0xEDEBE6)),
                font_weight: None,
                font_slant: None,
                underline: None,
            }];
            let colored = shaper.shape(label, &color_span, &style, None);
            assert!(
                colored.used_fast_path,
                "expected fast path hit for color-span '{label}' @ {fs}"
            );
            assert_eq!(colored.lines.len(), 1);
        }
    }
}

#[test]
fn slider_drag_zero_layout_and_zero_node_churn_invariant() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "inv-slider-drag",
            LogicalSize::new(px(640.0), px(360.0)),
            ScaleFactor::ONE,
        )
        .expect("slider inv window");

    let layout_passes = Rc::new(Cell::new(0u64));
    let changes = Rc::new(Cell::new(0u64));
    let commits = Rc::new(Cell::new(0u64));
    let mut slider = {
        let w = headless.window_mut(win).expect("w");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        let lp = Rc::clone(&layout_passes);
        ctx.window.on_layout_change(root, move |_, _| {
            lp.set(lp.get() + 1);
        });
        let ch = Rc::clone(&changes);
        let cm = Rc::clone(&commits);
        Slider::new(0.0, 100.0, 25.0)
            .step(1.0)
            .width(px(280.0))
            .label("Volume")
            .value_text(|v| format_smolstr!("{v:.0}%"))
            .mount_with_commit(
                &mut ctx,
                root,
                move |_| ch.set(ch.get() + 1),
                move |_| cm.set(cm.get() + 1),
            )
    };
    let _ = headless.step_window(win, 16.0).expect("slider init");
    let _ = headless.step_window(win, 16.0).expect("slider settle");

    let base_live = headless.window(win).expect("w").live_node_count();
    let layouts_before = layout_passes.get();
    let track_r = headless
        .window(win)
        .expect("w")
        .node_screen_rect(slider.track());
    let hit_r = headless
        .window(win)
        .expect("w")
        .node_screen_rect(slider.hit_node());

    let mut drag_layout_runs = 0u64;
    let mut max_live_churn = 0usize;
    let start_x = track_r.origin.x.0 + 4.0;
    let end_x = track_r.origin.x.0 + track_r.size.width.0 - 4.0;
    let y = hit_r.center().y.0;

    headless.inject_input(
        win,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(start_x), px(y)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    let down_out = headless.step_window(win, 16.0).expect("slider down");
    if down_out.did_layout {
        drag_layout_runs += 1;
    }
    max_live_churn = max_live_churn.max(
        headless
            .window(win)
            .expect("w")
            .live_node_count()
            .abs_diff(base_live),
    );

    for i in 1..=24 {
        let t = i as f32 / 24.0;
        let x = start_x + (end_x - start_x) * t;
        headless.inject_input(
            win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(x), px(y)),
                modifiers: Modifiers::empty(),
            },
        );
        let step_out = headless.step_window(win, 16.0).expect("slider move");
        if step_out.did_layout {
            drag_layout_runs += 1;
        }
        max_live_churn = max_live_churn.max(
            headless
                .window(win)
                .expect("w")
                .live_node_count()
                .abs_diff(base_live),
        );
    }

    headless.inject_input(
        win,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(end_x), px(y)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    let up_out = headless.step_window(win, 16.0).expect("slider up");
    if up_out.did_layout {
        drag_layout_runs += 1;
    }
    max_live_churn = max_live_churn.max(
        headless
            .window(win)
            .expect("w")
            .live_node_count()
            .abs_diff(base_live),
    );

    let theme = Theme::dark();
    {
        let w = headless.window_mut(win).expect("w");
        assert!(slider.set_value(w, 42.0, &theme));
    }
    let set_out = headless.step_window(win, 16.0).expect("slider set_value");
    if set_out.did_layout {
        drag_layout_runs += 1;
    }
    max_live_churn = max_live_churn.max(
        headless
            .window(win)
            .expect("w")
            .live_node_count()
            .abs_diff(base_live),
    );

    assert_eq!(drag_layout_runs, 0, "slider_drag_layout_runs");
    assert_eq!(
        layout_passes.get(),
        layouts_before,
        "slider_drag_observer_layout_passes"
    );
    assert_eq!(max_live_churn, 0, "slider_drag_live_node_churn");
    assert!(changes.get() >= 10);
    assert_eq!(commits.get(), 1);
}

#[test]
fn frosted_workspace_zero_kawase_and_partial_scissor_invariants() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "inv-frosted-workspace",
            LogicalSize::new(px(1280.0), px(720.0)),
            ScaleFactor::ONE,
        )
        .expect("frosted win");
    let quote_node = {
        let w = headless.window_mut(win).expect("w");
        w.set_window_backdrop_mode(WindowBackdropMode::PreTintedMaterial);
        let mut ctx = UiContext::new(w, Theme::dark());
        assert_eq!(ctx.window.clear_color(), Color::TRANSPARENT);
        let root =
            WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().row().gap(px(8.0), px(8.0)));
        let mut quote = root;
        for p_idx in 0..4 {
            let panel = GlassPanel::new()
                .layout(
                    LayoutStyle::default()
                        .column()
                        .width(px(300.0))
                        .height(px(640.0))
                        .gap(px(0.0), px(4.0)),
                )
                .mount(&mut ctx, root);
            for r in 0..10 {
                let row = ctx.mount_box(
                    panel,
                    LayoutStyle::default()
                        .row()
                        .width(px(280.0))
                        .height(px(22.0)),
                    VisualStyle::default(),
                );
                let txt = ctx.mount_text(
                    row,
                    "BTC-USDT 98,432.50",
                    TextRole::Numeric,
                    ctx.theme.palette.text_primary,
                    LayoutStyle::default().width(px(200.0)).height(px(20.0)),
                );
                if p_idx == 0 && r == 0 {
                    quote = txt;
                }
            }
        }
        quote
    };
    let _ = headless.step_window(win, 16.0).expect("frosted init");
    assert_eq!(
        headless
            .inspect_scene(win)
            .expect("frosted scene")
            .backdrop_blur_count,
        0
    );
    assert_eq!(headless.kawase_pass_count(win), 0);

    let tel_before = headless.gpu_telemetry(win).unwrap_or_default();
    for tick in 1..=8u64 {
        let _ = headless.window_mut(win).expect("w").set_text_paint_only(
            quote_node,
            format!("BTC-USDT {:.2}", 98_400.0 + (tick % 97) as f64),
        );
        let out = headless.step_window(win, 16.0).expect("frosted tick");
        assert!(!out.did_layout);
    }
    let tel_after = headless.gpu_telemetry(win).unwrap_or_default();
    assert_eq!(
        headless
            .inspect_scene(win)
            .expect("frosted scene")
            .backdrop_blur_count,
        0
    );
    assert_eq!(headless.kawase_pass_count(win), 0);
    assert!(tel_after.partial_scissor_frames > tel_before.partial_scissor_frames);
}

#[test]
fn glass_panel_1px_rim_zero_extra_quads_and_zero_damage_expansion() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "inv-glass-panel-rim",
            LogicalSize::new(px(1280.0), px(720.0)),
            ScaleFactor::ONE,
        )
        .expect("rim win");
    let quote_node = {
        let w = headless.window_mut(win).expect("w");
        w.set_window_backdrop_mode(WindowBackdropMode::PreTintedMaterial);
        let mut ctx = UiContext::new(w, Theme::dark());
        let root =
            WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().row().gap(px(4.0), px(4.0)));
        let mut first_txt = root;
        for idx in 0..4 {
            let panel = GlassPanel::new()
                .layout(
                    LayoutStyle::default()
                        .column()
                        .width(px(300.0))
                        .height(px(640.0)),
                )
                .mount(&mut ctx, root);
            let vis = ctx.window.visual_style(panel).expect("panel vis");
            assert_eq!(vis.border.width, px(1.0));
            assert_eq!(vis.border.color, ctx.theme.palette.border_glass_rim);
            let txt = ctx.mount_text(
                panel,
                "98,432.50",
                TextRole::Numeric,
                ctx.theme.palette.text_primary,
                LayoutStyle::default().width(px(120.0)).height(px(20.0)),
            );
            if idx == 0 {
                first_txt = txt;
            }
        }
        first_txt
    };
    let _ = headless.step_window(win, 16.0).expect("init");
    let snap = headless.inspect_scene(win).expect("scene");
    assert_eq!(snap.quad_count, 4);
    assert_eq!(snap.backdrop_blur_count, 0);

    let tel_before = headless.gpu_telemetry(win).unwrap_or_default();
    let _ = headless
        .window_mut(win)
        .expect("w")
        .set_text_paint_only(quote_node, "98,433.00");
    let out = headless.step_window(win, 16.0).expect("tick");
    assert!(!out.did_layout);
    let tel_after = headless.gpu_telemetry(win).unwrap_or_default();
    assert!(tel_after.partial_scissor_frames > tel_before.partial_scissor_frames);
    assert_eq!(headless.kawase_pass_count(win), 0);
}

#[test]
fn chrome_well_hover_stays_motion_only_and_subtractive() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "inv-chrome-well-motion",
            LogicalSize::new(px(640.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .expect("cw win");
    let theme = Theme::dark();
    let search = {
        let w = headless.window_mut(win).expect("w");
        w.set_window_backdrop_mode(WindowBackdropMode::PreTintedMaterial);
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().row());
        SearchInput::new("BTC-USDT")
            .width(px(360.0))
            .chrome_well(true)
            .mount(&mut ctx, root)
    };
    let _ = headless.step_window(win, 16.0).expect("init");
    let center = headless
        .window(win)
        .expect("w")
        .node_rect(search.root())
        .expect("rect")
        .center();
    headless.inject_input(
        win,
        InputKind::PointerMove {
            position: center,
            modifiers: Modifiers::empty(),
        },
    );
    let out1 = headless.step_window(win, 16.0).expect("hover start");
    assert!(!out1.did_layout);
    let out2 = headless.step_window(win, 16.0).expect("hover motion");
    assert!(!out2.did_layout);
    assert!(out2.motion_only_update);
    let _ = headless.step_window(win, 200.0).expect("hover settle");
    assert_eq!(
        headless
            .window(win)
            .expect("w")
            .node_motion(search.root())
            .fill,
        Some(theme.palette.chrome_well_hover)
    );
}

#[test]
fn rect_override_first_wake_full_damage_zero_layout() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "inv-rect-ov-wake",
            LogicalSize::new(px(640.0), px(320.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let ov_node = {
        let w = headless.window_mut(win).expect("w");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        let n = ctx.mount_box(
            root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .size(px(1.0), px(1.0)),
            VisualStyle::default().with_background(Color::hex(0x38BDF8)),
        );
        ctx.window
            .set_motion_scalar(n, ui::animation::PropertyKind::Opacity, 0.0);
        ctx.window.set_motion_rect(n, [120.0, 80.0, 260.0, 24.0]);
        n
    };
    let _ = headless.step_window(win, 16.0).expect("init");
    assert_eq!(
        headless.window(win).expect("w").gpu_motion_slot(ov_node),
        ui::animation::GpuMotionSlot::IDENTITY
    );

    {
        let w = headless.window_mut(win).expect("w");
        w.set_motion_scalar(ov_node, ui::animation::PropertyKind::Opacity, 1.0);
        w.set_motion_rect(ov_node, [120.0, 80.0, 260.0, 24.0]);
    }
    let o1 = headless.step_window(win, 16.0).expect("wake");
    assert!(!o1.did_layout);
    assert!(o1.did_paint);
    let dmg = o1.damage_rect.expect("wake damage");
    assert!(dmg[0] <= 120.0 && dmg[0] + dmg[2] >= 380.0);

    let rebuilds_before = headless.batch_rebuilds(win);
    {
        let w = headless.window_mut(win).expect("w");
        w.set_motion_rect(ov_node, [120.0, 108.0, 260.0, 24.0]);
    }
    let o2 = headless.step_window(win, 16.0).expect("motion move");
    assert!(o2.motion_only_update);
    assert!(!o2.did_layout);
    assert!(!o2.did_paint);
    assert_eq!(headless.batch_rebuilds(win) - rebuilds_before, 0);
}

#[test]
fn persistent_hover_card_cursor_follow_motion_only_zero_batch_rebuild() {
    let theme = Theme::dark();
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "inv-persistent-hover-card-follow",
            LogicalSize::new(px(1280.0), px(720.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let mut handle = {
        let w = headless.window_mut(win).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        let panel = GlassPanel::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .width(px(640.0))
                    .height(px(480.0))
                    .padding(ui::math::LogicalEdges::all(px(16.0))),
            )
            .mount(&mut ctx, root);
        let _ = ctx.mount_text(
            panel,
            "Chart Surface",
            TextRole::ControlLabel,
            ctx.theme.palette.text_primary,
            LayoutStyle::default(),
        );
        HoverCard::new()
            .side(PopupSide::Right)
            .align(PopupAlign::Start)
            .offset(12.0)
            .margin(8.0)
            .width(px(180.0))
            .animate_enter(false)
            .mount_persistent(&mut ctx, |c, p| {
                let _ = c.mount_box(
                    p,
                    LayoutStyle::default().size(px(164.0), px(64.0)),
                    VisualStyle::default().with_background(Color::hex(0x1E293B)),
                );
            })
    };
    let _ = headless.step_window(win, 16.0).expect("init");

    {
        let w = headless.window_mut(win).expect("w");
        handle.show_at_point(w, LogicalPoint::new(px(120.0), px(120.0)), None, &theme);
    }
    let show_out = headless.step_window(win, 16.0).expect("show");
    assert!(show_out.did_paint && !show_out.did_layout);
    assert!(handle.is_visible());
    {
        let w = headless.window(win).expect("w");
        let sr = handle.screen_rect(w);
        assert!((sr.origin.x.0 - 132.0).abs() < 1e-4);
        assert!((sr.origin.y.0 - 120.0).abs() < 1e-4);
    }

    let rebuilds_before = headless.batch_rebuilds(win);
    let full_vp_area = 1280.0_f32 * 720.0_f32;
    for i in 1..=20 {
        let cx = 120.0 + i as f32 * 14.0;
        let cy = 120.0 + i as f32 * 9.0;
        {
            let w = headless.window_mut(win).expect("w");
            handle.show_at_point(w, LogicalPoint::new(px(cx), px(cy)), None, &theme);
        }
        let out = headless.step_window(win, 16.0).expect("follow step");
        assert!(out.motion_only_update, "step {i} motion_only_update");
        assert!(!out.did_layout, "step {i} did_layout");
        assert!(!out.did_paint, "step {i} did_paint");
        assert_eq!(
            headless.batch_rebuilds(win) - rebuilds_before,
            0,
            "step {i} batch_rebuilds"
        );
        let dmg = out.damage_rect.expect("partial damage rect");
        let dmg_area = dmg[2] * dmg[3];
        assert!(
            dmg_area > 0.0 && dmg_area < full_vp_area,
            "step {i} dmg={dmg:?} full_vp_area={full_vp_area}"
        );
        let w = headless.window(win).expect("w");
        let sr = handle.screen_rect(w);
        assert!(
            (sr.origin.x.0 - (cx + 12.0)).abs() < 1e-4,
            "step {i} x={} expected={}",
            sr.origin.x.0,
            cx + 12.0
        );
        assert!(
            (sr.origin.y.0 - cy).abs() < 1e-4,
            "step {i} y={} expected={cy}",
            sr.origin.y.0
        );
    }
}

#[test]
fn table_30rows_sparkline_range_bar_coalesces_quads_and_canvas_batch() {
    struct CoalesceRow {
        fill: RowFillHandle,
        flash: RowFlashHandle,
        sym: TextCellHandle,
        price: NumericCellHandle,
        spark: SparklineCellHandle,
        range: RangeBarCellHandle,
    }

    impl RowSlot for CoalesceRow {
        type Item<'a> = (usize, &'a [f64]);
        type Context<'a> = ();

        fn mount_slot(ctx: &mut UiContext<'_>, host: RowSlotHost) -> Self {
            let p = ctx.theme.palette;
            let fill = RowFill::new(p.market_up.with_opacity(0.08))
                .anchor(RowFillAnchor::Trailing)
                .mount(ctx, host.backdrop_slot.fill_host);
            let flash = RowFlashHandle::bind_existing(fill.node());
            let inner = ctx.mount_box(
                host.row_node,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .height_percent(1.0)
                    .align_center()
                    .gap(px(8.0), px(0.0)),
                VisualStyle::default(),
            );
            let sym = TextCell::new(TextRole::ControlLabel, p.text_primary)
                .layout(LayoutStyle::default().width(px(120.0)).flex_shrink(0.0))
                .mount(ctx, inner, "");
            let price = NumericCell::new(p.text_primary)
                .layout(LayoutStyle::default().width(px(110.0)).flex_shrink(0.0))
                .mount(ctx, inner, "");
            let spark = SparklineCell::new(px(96.0), px(18.0), p.market_up)
                .layout(LayoutStyle::default().width(px(110.0)).flex_shrink(0.0))
                .mount(ctx, inner, SparklineData::new(&[]));
            let range = RangeBarCell::new(px(84.0), px(6.0), p.accent)
                .layout(LayoutStyle::default().width(px(96.0)).flex_shrink(0.0))
                .mount(ctx, inner, 0.5);
            Self {
                fill,
                flash,
                sym,
                price,
                spark,
                range,
            }
        }

        fn bind_slot(
            &mut self,
            ctx: &mut UiContext<'_>,
            meta: &RowBindMeta,
            item: Self::Item<'_>,
            _user: &mut Self::Context<'_>,
        ) {
            let (idx, pts) = item;
            let p = ctx.theme.palette;
            self.fill.sync_geometry(
                ctx.window,
                meta.row_rect,
                ((idx % 10) + 1) as f32 * 0.08,
                false,
            );
            let _ = self
                .sym
                .set_text(ctx.window, &format_smolstr!("SYM{idx:02}"));
            let _ = self.price.set_text(
                ctx.window,
                &format_smolstr!("{:.2}", 100.0 + idx as f64 * 1.35),
            );
            let col = if idx % 2 == 0 {
                p.market_up
            } else {
                p.market_down
            };
            self.spark.update(
                ctx.window,
                SparklineData::new(pts),
                SparklineStyle::line(col),
            );
            let _ = self.range.set_value(
                ctx.window,
                ((idx % 9) + 1) as f32 * 0.1,
                col,
                p.text_primary,
            );
        }

        fn deactivate_slot(&mut self, window: &mut Window) {
            self.fill.hide(window);
            self.flash.reset(window, 0.0);
        }

        fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
            self.sym
                .sync_theme(window, theme, theme.palette.text_primary);
            self.price
                .sync_theme(window, theme, theme.palette.text_primary);
            self.range.sync_theme(window, theme);
        }
    }

    let theme = Theme::dark();
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "inv-table-canvas-coalesce",
            LogicalSize::new(px(720.0), px(820.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let keys: Vec<usize> = (0..30).collect();
    let series: Vec<Vec<f64>> = (0..30)
        .map(|r| {
            (0..16)
                .map(|i| 100.0 + (r as f64) * 0.5 + ((i as f64) * 0.45 + r as f64).sin() * 4.0)
                .collect()
        })
        .collect();
    let cols = vec![
        ColumnSpec::fixed("sym", "Symbol", 120.0),
        ColumnSpec::fixed("px", "Price", 110.0).align(ColumnAlign::End),
        ColumnSpec::fixed("sp", "Trend", 110.0).align(ColumnAlign::End),
        ColumnSpec::fixed("rg", "Range", 96.0).align(ColumnAlign::End),
    ];
    let mut table = {
        let w = headless.window_mut(win).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        let mut tbl = Table::<usize, CoalesceRow>::mount(
            &mut ctx,
            root,
            TableConfig::new("coalesce-table", cols)
                .row_height(24.0)
                .show_header(false),
        );
        tbl.sync_rows(&mut ctx, &keys, |i| (i, series[i].as_slice()), &mut ());
        tbl
    };
    let _ = headless.step_window(win, 16.0).expect("init");
    {
        let w = headless.window_mut(win).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        table.sync_rows(&mut ctx, &keys, |i| (i, series[i].as_slice()), &mut ());
    }
    let _ = headless.step_window(win, 16.0).expect("sync");

    let snap = headless.inspect_scene(win).expect("scene");
    assert!(
        snap.canvas_count >= 60,
        "canvas_count={}",
        snap.canvas_count
    );
    assert!(
        snap.quad_batches <= 1 && snap.micro_canvas_batches <= 1,
        "quad_batches={} micro_canvas_batches={}",
        snap.quad_batches,
        snap.micro_canvas_batches
    );
    let tel = headless.gpu_telemetry(win).unwrap_or_default();
    assert!(
        tel.canvas_batches_coalesced >= 59,
        "canvas_batches_coalesced={}",
        tel.canvas_batches_coalesced
    );

    {
        let w = headless.window_mut(win).expect("w");
        if let Some(slot) = table.slot_for_key_mut(&5) {
            slot.flash
                .trigger(w, Some(theme.palette.market_up), RowFlashSpec::default());
        }
    }
    let _ = headless.step_window(win, 16.0).expect("flash step");
    let snap_after = headless.inspect_scene(win).expect("scene after flash");
    assert!(
        snap_after.quad_batches <= 1 && snap_after.micro_canvas_batches <= 1,
        "after flash quad_batches={} micro_canvas_batches={}",
        snap_after.quad_batches,
        snap_after.micro_canvas_batches
    );
}

#[test]
fn table_frozen_2d_scroll_hittest_and_o1_horizontal_track() {
    struct MatrixRow {
        frozen_a: TextCellHandle,
        frozen_b: NumericCellHandle,
        scroll_cells: Vec<NumericCellHandle>,
    }

    impl RowSlot for MatrixRow {
        type Item<'a> = usize;
        type Context<'a> = ();

        fn mount_slot(ctx: &mut UiContext<'_>, host: RowSlotHost) -> Self {
            let p = ctx.theme.palette;
            let f_host = host.frozen_node.expect("frozen host");
            let frozen_a = TextCell::new(TextRole::ControlLabel, p.text_primary)
                .layout(LayoutStyle::default().width(px(80.0)).flex_shrink(0.0))
                .mount(ctx, f_host, "");
            let frozen_b = NumericCell::new(p.text_primary)
                .layout(LayoutStyle::default().width(px(72.0)).flex_shrink(0.0))
                .mount(ctx, f_host, "");
            let scroll_cells = (0..12)
                .map(|_| {
                    NumericCell::new(p.text_secondary)
                        .layout(LayoutStyle::default().width(px(90.0)).flex_shrink(0.0))
                        .mount(ctx, host.row_node, "")
                })
                .collect();
            Self {
                frozen_a,
                frozen_b,
                scroll_cells,
            }
        }

        fn bind_slot(
            &mut self,
            ctx: &mut UiContext<'_>,
            meta: &RowBindMeta,
            item: Self::Item<'_>,
            _user: &mut Self::Context<'_>,
        ) {
            let _ = self
                .frozen_a
                .set_text(ctx.window, &format_smolstr!("R{item:03}"));
            let _ = self
                .frozen_b
                .set_text(ctx.window, &format_smolstr!("{item}.00"));
            for (slot_i, cell) in self.scroll_cells.iter_mut().enumerate() {
                if slot_i < meta.visible_cols.count {
                    let col_i = meta.visible_cols.start + slot_i;
                    let _ = cell.set_text(ctx.window, &format_smolstr!("{item}:{col_i}"));
                } else {
                    let _ = cell.set_text(ctx.window, "");
                }
            }
        }

        fn deactivate_slot(&mut self, _window: &mut Window) {}

        fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
            self.frozen_a
                .sync_theme(window, theme, theme.palette.text_primary);
            self.frozen_b
                .sync_theme(window, theme, theme.palette.text_primary);
            for cell in &mut self.scroll_cells {
                cell.sync_theme(window, theme, theme.palette.text_secondary);
            }
        }
    }

    struct MatrixSummary {
        frozen: TextCellHandle,
        scroll_cells: Vec<NumericCellHandle>,
    }

    impl PinnedSummarySlot for MatrixSummary {
        type Summary<'a> = ();

        fn mount_summary(
            ctx: &mut UiContext<'_>,
            frozen_host: NodeId,
            scroll_host: NodeId,
        ) -> Self {
            let p = ctx.theme.palette;
            let frozen = TextCell::new(TextRole::CompactLabel, p.text_primary)
                .layout(LayoutStyle::default().width(px(152.0)).flex_shrink(0.0))
                .mount(ctx, frozen_host, "TOTAL");
            let scroll_cells = (0..12)
                .map(|_| {
                    NumericCell::new(p.text_primary)
                        .layout(LayoutStyle::default().width(px(90.0)).flex_shrink(0.0))
                        .mount(ctx, scroll_host, "")
                })
                .collect();
            Self {
                frozen,
                scroll_cells,
            }
        }

        fn bind_summary(
            &mut self,
            ctx: &mut UiContext<'_>,
            visible_cols: VisibleCols,
            _cols_window_changed: bool,
            _data: Self::Summary<'_>,
        ) {
            for (slot_i, cell) in self.scroll_cells.iter_mut().enumerate() {
                if slot_i < visible_cols.count {
                    let col_i = visible_cols.start + slot_i;
                    let _ = cell.set_text(ctx.window, &format_smolstr!("S{col_i}"));
                } else {
                    let _ = cell.set_text(ctx.window, "");
                }
            }
        }

        fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
            self.frozen
                .sync_theme(window, theme, theme.palette.text_primary);
            for cell in &mut self.scroll_cells {
                cell.sync_theme(window, theme, theme.palette.text_primary);
            }
        }
    }

    let theme = Theme::dark();
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "inv-table-frozen-2d",
            LogicalSize::new(px(640.0), px(420.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let clicked: Rc<RefCell<Vec<usize>>> = Rc::new(RefCell::new(Vec::new()));
    let clicked_cb = Rc::clone(&clicked);
    const SCROLL_IDS: [&str; 20] = [
        "c0", "c1", "c2", "c3", "c4", "c5", "c6", "c7", "c8", "c9", "c10", "c11", "c12", "c13",
        "c14", "c15", "c16", "c17", "c18", "c19",
    ];
    let mut cols = vec![
        ColumnSpec::fixed("f0", "Date", 80.0),
        ColumnSpec::fixed("f1", "Net", 72.0).align(ColumnAlign::End),
    ];
    for (i, &id) in SCROLL_IDS.iter().enumerate() {
        cols.push(ColumnSpec::fixed(id, format_smolstr!("C{i}"), 90.0));
    }
    let keys: Vec<usize> = (0..120).collect();

    let mut table = {
        let w = headless.window_mut(win).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        let mut tbl = Table::<usize, MatrixRow, MatrixSummary>::mount(
            &mut ctx,
            root,
            TableConfig::new("frozen-2d", cols)
                .frozen_leading_cols(2)
                .row_height(24.0)
                .summary_height(26.0)
                .on_click(move |k, _, _| clicked_cb.borrow_mut().push(*k)),
        );
        tbl.sync_rows(&mut ctx, &keys, |i| i, &mut ());
        tbl.sync_summary(&mut ctx, ());
        tbl
    };
    let _ = headless.step_window(win, 16.0).expect("init");

    {
        let w = headless.window_mut(win).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        assert!(table.set_scroll_x(ctx.window, 320.0));
        assert!(table.set_scroll_y(ctx.window, 240.0));
        table.sync_rows(&mut ctx, &keys, |i| i, &mut ());
        table.sync_summary(&mut ctx, ());
    }
    let _ = headless.step_window(win, 16.0).expect("scrolled 2d");
    assert!(table.scroll_x() > 0.0 && table.scroll_y() > 0.0);
    assert!(table.visible_cols().start > 0);

    let vp = table.viewport_rect(headless.window(win).expect("w"));
    let target_y = vp.origin.y.0 + 36.0;
    let frozen_x = vp.origin.x.0 + 40.0;
    let scroll_x_pt = vp.origin.x.0 + 260.0;

    headless.click(win, frozen_x, target_y);
    let _ = headless.step_window(win, 16.0).expect("click frozen");
    headless.click(win, scroll_x_pt, target_y);
    let _ = headless.step_window(win, 16.0).expect("click scrolled");
    let hits = clicked.borrow();
    assert_eq!(
        hits.len(),
        2,
        "both frozen and scrolled panes must hit-test"
    );
    assert_eq!(
        hits[0], hits[1],
        "frozen and scrolled hit-test must resolve same row"
    );
    assert!(
        hits[0] >= 10,
        "scrolled row index must reflect scroll_y: {}",
        hits[0]
    );
    drop(hits);

    let rebuilds_before = headless.batch_rebuilds(win);
    let cols_before = table.visible_cols();
    {
        let w = headless.window_mut(win).expect("w");
        assert!(table.set_scroll_x(w, table.scroll_x() + 8.0));
    }
    assert_eq!(table.visible_cols().start, cols_before.start);
    let o_track = headless
        .step_window(win, 16.0)
        .expect("o1 horizontal track");
    assert!(
        o_track.motion_only_update,
        "intra-window scroll_x must be motion-only"
    );
    assert!(!o_track.did_layout && !o_track.did_paint);
    assert_eq!(headless.batch_rebuilds(win) - rebuilds_before, 0);
}

#[test]
fn table_recycled_row_slot_zero_focus_hijack() {
    struct ActionRow {
        check: CheckboxCellHandle,
        action: IconActionCellHandle,
        label: TextCellHandle,
    }

    struct ActionCtx {
        checks: Rc<Cell<u32>>,
        actions: Rc<Cell<u32>>,
    }

    impl RowSlot for ActionRow {
        type Item<'a> = usize;
        type Context<'a> = ActionCtx;

        fn mount_slot(ctx: &mut UiContext<'_>, host: RowSlotHost) -> Self {
            let p = ctx.theme.palette;
            let inner = ctx.mount_box(
                host.row_node,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .height_percent(1.0)
                    .align_center()
                    .gap(px(8.0), px(0.0)),
                VisualStyle::default(),
            );
            let check = CheckboxCell::new(false, "Select row").mount_with(ctx, inner, |_| {});
            let action =
                IconActionCell::new(IconName::Star, "Star row").mount_with(ctx, inner, || {});
            let label = TextCell::new(TextRole::ControlLabel, p.text_primary)
                .layout(LayoutStyle::default().flex_grow(1.0).flex_basis(px(0.0)))
                .mount(ctx, inner, "");
            Self {
                check,
                action,
                label,
            }
        }

        fn bind_slot(
            &mut self,
            ctx: &mut UiContext<'_>,
            _meta: &RowBindMeta,
            item: Self::Item<'_>,
            user: &mut Self::Context<'_>,
        ) {
            let _ = self
                .check
                .set_checked(ctx.window, item % 2 == 0, &ctx.theme);
            let _ = self
                .action
                .set_active(ctx.window, item % 3 == 0, &ctx.theme);
            let _ = self
                .label
                .set_text(ctx.window, &format_smolstr!("Row #{item}"));
            let _ = (&user.checks, &user.actions);
        }

        fn deactivate_slot(&mut self, _window: &mut Window) {}

        fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
            self.check.sync_theme(window, theme);
            self.action.sync_theme(window, theme);
            self.label
                .sync_theme(window, theme, theme.palette.text_primary);
        }
    }

    let theme = Theme::dark();
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "inv-table-focus-hijack",
            LogicalSize::new(px(480.0), px(360.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let keys: Vec<usize> = (0..100).collect();
    let mut user = ActionCtx {
        checks: Rc::new(Cell::new(0)),
        actions: Rc::new(Cell::new(0)),
    };
    let (search_text, mut table) = {
        let w = headless.window_mut(win).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        let search = SearchInput::new("Filter").mount(&mut ctx, root);
        let cols = vec![
            ColumnSpec::fixed("c", "Chk", 32.0),
            ColumnSpec::fixed("a", "Act", 32.0),
            ColumnSpec::flex("l", "Label", 1.0),
        ];
        let mut tbl = Table::<usize, ActionRow>::mount(
            &mut ctx,
            root,
            TableConfig::new("focus-table", cols).row_height(26.0),
        );
        tbl.sync_rows(&mut ctx, &keys, |i| i, &mut user);
        (search.text_node(), tbl)
    };
    let _ = headless.step_window(win, 16.0).expect("init");
    let search_pt = headless
        .window(win)
        .expect("w")
        .node_visual_rect(search_text)
        .center();
    headless.click(win, search_pt.x.0, search_pt.y.0);
    let _ = headless.step_window(win, 16.0).expect("focus search");
    assert_eq!(headless.focused_node(win), Some(search_text));

    let (chk_node, act_node, chk_pt, act_pt) = {
        let w = headless.window(win).expect("w");
        let slot = table.slot_for_key(&0).expect("row 0 slot");
        assert_eq!(
            w.focus_policy(slot.check.root()),
            ui::tree::FocusPolicy::None
        );
        assert_eq!(
            w.focus_policy(slot.action.root()),
            ui::tree::FocusPolicy::None
        );
        let cr = w.node_visual_rect(slot.check.root());
        let ar = w.node_visual_rect(slot.action.root());
        (
            slot.check.root(),
            slot.action.root(),
            cr.center(),
            ar.center(),
        )
    };
    headless.click(win, chk_pt.x.0, chk_pt.y.0);
    let _ = headless.step_window(win, 16.0).expect("click chk");
    let after_chk = headless.focused_node(win);
    assert_ne!(
        after_chk,
        Some(chk_node),
        "CheckboxCell must never receive focus inside a recycled row slot"
    );
    headless.click(win, act_pt.x.0, act_pt.y.0);
    let _ = headless.step_window(win, 16.0).expect("click act");
    let after_act = headless.focused_node(win);
    assert_ne!(
        after_act,
        Some(act_node),
        "IconActionCell must never receive focus inside a recycled row slot"
    );
    assert_eq!(
        after_chk, after_act,
        "focus must remain anchored on list container"
    );

    {
        let w = headless.window_mut(win).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        assert!(table.set_scroll_y(ctx.window, 1_100.0));
        table.sync_rows(&mut ctx, &keys, |i| i, &mut user);
    }
    let _ = headless
        .step_window(win, 16.0)
        .expect("recycle scroll while list focused");
    assert_eq!(
        headless.focused_node(win),
        after_act,
        "recycled row slots must preserve list container focus without dropping it"
    );

    headless.click(win, search_pt.x.0, search_pt.y.0);
    let _ = headless.step_window(win, 16.0).expect("refocus search");
    assert_eq!(headless.focused_node(win), Some(search_text));
    {
        let w = headless.window_mut(win).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        assert!(table.set_scroll_y(ctx.window, 200.0));
        table.sync_rows(&mut ctx, &keys, |i| i, &mut user);
    }
    let _ = headless
        .step_window(win, 16.0)
        .expect("recycle scroll while search focused");
    assert_eq!(
        headless.focused_node(win),
        Some(search_text),
        "recycled row slots must not drop or hijack external focus"
    );
}

#[test]
fn plot_steady_hover_intrabucket_and_crossbucket_invariants() {
    let theme = Theme::dark();
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "inv-plot-hover-steady",
            LogicalSize::new(px(720.0), px(420.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let xs: Vec<f64> = (0..120).map(|i| i as f64).collect();
    let ys: Vec<f64> = (0..120)
        .map(|i| 100.0 + (i as f64 * 0.14).sin() * 18.0 + (i as f64) * 0.05)
        .collect();
    let vp = PlotViewport::new(0.0, 119.0);
    let y_scale = compute_nice_scale(80.0, 125.0, 5, AxisScale::Linear);
    let mut pool = LayerPool::new();

    let (mut frame, mut hud, mut card) = {
        let w = headless.window_mut(win).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        let frame = PlotFrame::mount(&mut ctx, root, PlotFrameConfig::new("inv-plot"));
        let hud = PlotHudHandle::mount(
            &mut ctx,
            frame.plot_host(),
            frame.left_axis_node(),
            frame.right_axis_node(),
            frame.x_axis_node(),
            2,
        );
        let card = PlotHoverCardHandle::mount(&mut ctx, frame.plot_host(), px(180.0), 3);
        (frame, hud, card)
    };
    let _ = headless.step_window(win, 16.0).expect("init layout");

    let rect = frame.plot_rect(headless.window(win).expect("w"));
    assert!(rect.is_valid());
    {
        let mut base = build_series_canvas(
            &mut pool,
            rect,
            vp,
            y_scale.clone(),
            &[SeriesData::line(&xs, &ys, theme.palette.accent)],
        );
        let grid_ys: Vec<f32> = y_scale
            .ticks
            .iter()
            .map(|&v| rect.value_to_y(v, y_scale.min, y_scale.max, AxisScale::Linear))
            .collect();
        push_horizontal_grid(
            &mut base,
            &mut pool,
            rect,
            &grid_ys,
            theme.palette.grid_line,
            true,
        );
        let w = headless.window_mut(win).expect("w");
        frame.sync_data(
            w,
            PlotFrameSync {
                base_canvas: Some(base),
                ..Default::default()
            },
        );
    }
    let _ = headless.step_window(win, 16.0).expect("base paint");

    let b40_x = vp.x_to_px(xs[40], rect);
    let b40_y = rect.value_to_y(ys[40], y_scale.min, y_scale.max, AxisScale::Linear);
    let b40_rows = [
        KeyValueRow::new("Index", "40"),
        KeyValueRow::new("Price", "105.42"),
    ];
    {
        let mut hover = CanvasContent::new();
        hover.push_discs(vec![DiscInstance::new(
            LogicalPoint::new(px(b40_x), px(b40_y)),
            4.5,
            theme.palette.accent,
        )]);
        let w = headless.window_mut(win).expect("w");
        frame.set_hover_canvas(w, hover);
        hud.update_bucket_text(
            w,
            PlotBucketReadout {
                x_label: Some("T+40"),
                right_label: Some("105.42"),
                ..Default::default()
            },
        );
        hud.update_pointer_motion(
            w,
            PlotPointerInput {
                plot_rect: rect,
                x_px: b40_x,
                y_px: Some(b40_y),
                dots: &[PlotSnapDot {
                    x_px: b40_x,
                    y_px: b40_y,
                    color: theme.palette.accent,
                }],
                x_pill_x_px: Some(b40_x),
                left_pill_y_px: None,
                right_pill_y_px: Some(b40_y),
            },
        );
        card.present(
            w,
            LogicalPoint::new(px(b40_x + 12.0), px(b40_y)),
            &b40_rows,
            None,
        );
    }
    let _ = headless.step_window(win, 16.0).expect("enter bucket 40");

    let base_before = frame.stats().base_canvas_rebuilds;
    let hover_before = frame.stats().hover_canvas_rebuilds;
    let tel_before = headless.gpu_telemetry(win).unwrap_or_default();
    for step in 1..=6 {
        let dy = step as f32 * 2.0;
        let w = headless.window_mut(win).expect("w");
        hud.update_pointer_motion(
            w,
            PlotPointerInput {
                plot_rect: rect,
                x_px: b40_x + 0.5,
                y_px: Some(b40_y + dy),
                dots: &[PlotSnapDot {
                    x_px: b40_x,
                    y_px: b40_y,
                    color: theme.palette.accent,
                }],
                x_pill_x_px: Some(b40_x),
                left_pill_y_px: None,
                right_pill_y_px: Some(b40_y + dy),
            },
        );
        card.present(
            w,
            LogicalPoint::new(px(b40_x + 12.0), px(b40_y + dy)),
            &b40_rows,
            None,
        );
        let o = headless.step_window(win, 16.0).expect("intrabucket");
        assert!(
            o.motion_only_update && !o.did_layout && !o.did_paint,
            "intra-bucket step {step}: motion_only={} layout={} paint={}",
            o.motion_only_update,
            o.did_layout,
            o.did_paint
        );
    }
    let tel_after = headless.gpu_telemetry(win).unwrap_or_default();
    assert_eq!(
        tel_after.canvas_geom_uploads, tel_before.canvas_geom_uploads,
        "intra-bucket hover must upload zero canvas geometry"
    );
    assert_eq!(frame.stats().base_canvas_rebuilds, base_before);

    let b55_x = vp.x_to_px(xs[55], rect);
    let b55_y = rect.value_to_y(ys[55], y_scale.min, y_scale.max, AxisScale::Linear);
    let b55_rows = [
        KeyValueRow::new("Index", "55"),
        KeyValueRow::new("Price", "118.90"),
    ];
    {
        let mut hover = CanvasContent::new();
        hover.push_discs(vec![DiscInstance::new(
            LogicalPoint::new(px(b55_x), px(b55_y)),
            4.5,
            theme.palette.accent,
        )]);
        let w = headless.window_mut(win).expect("w");
        frame.set_hover_canvas(w, hover);
        hud.update_bucket_text(
            w,
            PlotBucketReadout {
                x_label: Some("T+55"),
                right_label: Some("118.90"),
                ..Default::default()
            },
        );
        hud.update_pointer_motion(
            w,
            PlotPointerInput {
                plot_rect: rect,
                x_px: b55_x,
                y_px: Some(b55_y),
                dots: &[PlotSnapDot {
                    x_px: b55_x,
                    y_px: b55_y,
                    color: theme.palette.accent,
                }],
                x_pill_x_px: Some(b55_x),
                left_pill_y_px: None,
                right_pill_y_px: Some(b55_y),
            },
        );
        card.present(
            w,
            LogicalPoint::new(px(b55_x + 12.0), px(b55_y)),
            &b55_rows,
            None,
        );
    }
    let o_cross = headless.step_window(win, 16.0).expect("cross-bucket");
    assert!(!o_cross.did_layout, "cross-bucket hover must skip layout");
    assert_eq!(
        frame.stats().base_canvas_rebuilds,
        base_before,
        "cross-bucket hover must never rebuild base canvas"
    );
    assert_eq!(frame.stats().hover_canvas_rebuilds, hover_before + 1);
}

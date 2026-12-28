use crate::{
    config::SubPanelDock,
    viewport::{
        BREAKPOINT_MEDIUM_MAX, BREAKPOINT_NARROW_MAX, BreakpointTier, ChartViewport,
        DETAIL_BOTTOM_DRAG_MAX_H_PX, DETAIL_BOTTOM_MAX_H_PX, DETAIL_BOTTOM_MIN_H_PX,
        DETAIL_BOTTOM_OUTCOMES_MIN_H_PX, DETAIL_DOCK_BOTTOM_MIN_H_PX, DETAIL_DOCK_RIGHT_MIN_W_PX,
        DETAIL_RIGHT_DRAG_MAX_W_PX, DETAIL_RIGHT_MAX_W_PX, DETAIL_RIGHT_MIN_W_PX,
        DETAIL_RIGHT_OUTCOMES_MIN_W_PX, DETAIL_SPLITTER_FLOW_PX, DETAIL_SPLITTER_HIT_PX,
        DetailHostLayout, DetailHostMode, DetailInlineDock, DetailInlinePrefs,
        can_toggle_detail_inline_dock, clamp_detail_bottom_height, clamp_detail_right_width,
        compute_safe_plot_rect, effective_subpanel_dock, resolve_detail_host_mode,
        resolve_detail_inline_tier,
    },
};

#[test]
fn breakpoint_tier_matches_exact_thresholds() {
    assert_eq!(BreakpointTier::from_width(f32::NAN), BreakpointTier::Narrow);
    assert_eq!(BreakpointTier::from_width(0.0), BreakpointTier::Narrow);
    assert_eq!(
        BreakpointTier::from_width(BREAKPOINT_NARROW_MAX - 0.1),
        BreakpointTier::Narrow
    );
    assert_eq!(
        BreakpointTier::from_width(BREAKPOINT_NARROW_MAX),
        BreakpointTier::Medium
    );
    assert_eq!(
        BreakpointTier::from_width(BREAKPOINT_MEDIUM_MAX - 0.1),
        BreakpointTier::Medium
    );
    assert_eq!(
        BreakpointTier::from_width(BREAKPOINT_MEDIUM_MAX),
        BreakpointTier::Wide
    );
}

#[test]
fn detail_host_mode_thresholds_and_clamping() {
    let default_prefs = DetailInlinePrefs::default();
    assert_eq!(
        resolve_detail_inline_tier(DETAIL_DOCK_RIGHT_MIN_W_PX, 200.0, default_prefs),
        DetailHostLayout {
            mode: DetailHostMode::DockRight,
            inline_extent_px: DETAIL_RIGHT_MIN_W_PX,
        }
    );
    assert_eq!(
        resolve_detail_inline_tier(800.0, 500.0, default_prefs),
        DetailHostLayout {
            mode: DetailHostMode::DockRight,
            inline_extent_px: 360.0,
        }
    );
    assert_eq!(
        resolve_detail_inline_tier(1200.0, 500.0, default_prefs),
        DetailHostLayout {
            mode: DetailHostMode::DockRight,
            inline_extent_px: DETAIL_RIGHT_MAX_W_PX,
        }
    );
    assert_eq!(
        resolve_detail_inline_tier(
            DETAIL_DOCK_RIGHT_MIN_W_PX - 0.1,
            DETAIL_DOCK_BOTTOM_MIN_H_PX,
            default_prefs,
        ),
        DetailHostLayout {
            mode: DetailHostMode::DockBottom,
            inline_extent_px: DETAIL_BOTTOM_MIN_H_PX,
        }
    );
    assert_eq!(
        resolve_detail_inline_tier(500.0, 700.0, default_prefs),
        DetailHostLayout {
            mode: DetailHostMode::DockBottom,
            inline_extent_px: DETAIL_BOTTOM_MAX_H_PX,
        }
    );
    assert_eq!(
        resolve_detail_inline_tier(
            DETAIL_DOCK_RIGHT_MIN_W_PX - 0.1,
            DETAIL_DOCK_BOTTOM_MIN_H_PX - 0.1,
            default_prefs,
        ),
        DetailHostLayout {
            mode: DetailHostMode::Hidden,
            inline_extent_px: 0.0,
        }
    );
    assert_eq!(
        resolve_detail_inline_tier(f32::NAN, f32::INFINITY, default_prefs),
        DetailHostLayout {
            mode: DetailHostMode::Hidden,
            inline_extent_px: 0.0,
        }
    );
    assert_eq!(
        resolve_detail_inline_tier(-100.0, f32::NEG_INFINITY, default_prefs),
        DetailHostLayout {
            mode: DetailHostMode::Hidden,
            inline_extent_px: 0.0,
        }
    );

    assert_eq!(
        resolve_detail_host_mode(false, true, true, 800.0, 500.0, default_prefs).mode,
        DetailHostMode::Hidden
    );
    assert_eq!(
        resolve_detail_host_mode(true, false, true, 800.0, 500.0, default_prefs).mode,
        DetailHostMode::Hidden
    );
    assert_eq!(
        resolve_detail_host_mode(true, true, false, 619.9, 379.9, default_prefs).mode,
        DetailHostMode::Hidden
    );
    assert_eq!(
        resolve_detail_host_mode(true, true, true, 619.9, 379.9, default_prefs).mode,
        DetailHostMode::Modal
    );
    assert_eq!(
        resolve_detail_host_mode(true, true, true, 620.0, 200.0, default_prefs),
        DetailHostLayout {
            mode: DetailHostMode::DockRight,
            inline_extent_px: DETAIL_RIGHT_MIN_W_PX,
        }
    );
    assert_eq!(
        resolve_detail_host_mode(true, true, true, 619.9, 380.0, default_prefs),
        DetailHostLayout {
            mode: DetailHostMode::DockBottom,
            inline_extent_px: DETAIL_BOTTOM_MIN_H_PX,
        }
    );

    assert_eq!(
        effective_subpanel_dock(BreakpointTier::Wide, SubPanelDock::Right),
        SubPanelDock::Right
    );
    assert_eq!(
        effective_subpanel_dock(BreakpointTier::Wide, SubPanelDock::Bottom),
        SubPanelDock::Bottom
    );
    assert_eq!(
        effective_subpanel_dock(BreakpointTier::Medium, SubPanelDock::Right),
        SubPanelDock::Bottom
    );
    assert_eq!(
        effective_subpanel_dock(BreakpointTier::Narrow, SubPanelDock::Right),
        SubPanelDock::Bottom
    );
}

#[test]
fn detail_host_mode_runtime_pref_fallback_auto_restore_and_can_toggle() {
    assert!(can_toggle_detail_inline_dock(
        DETAIL_DOCK_RIGHT_MIN_W_PX,
        DETAIL_DOCK_BOTTOM_MIN_H_PX
    ));
    assert!(!can_toggle_detail_inline_dock(
        DETAIL_DOCK_RIGHT_MIN_W_PX - 0.1,
        DETAIL_DOCK_BOTTOM_MIN_H_PX
    ));
    assert!(!can_toggle_detail_inline_dock(
        DETAIL_DOCK_RIGHT_MIN_W_PX,
        DETAIL_DOCK_BOTTOM_MIN_H_PX - 0.1
    ));
    assert!(!can_toggle_detail_inline_dock(f32::NAN, 500.0));
    assert!(!can_toggle_detail_inline_dock(800.0, f32::INFINITY));
    assert!(!can_toggle_detail_inline_dock(f32::NEG_INFINITY, 500.0));

    let pref_bottom = DetailInlinePrefs {
        dock_pref: Some(DetailInlineDock::Bottom),
        right_width_px: Some(520.0),
        bottom_height_px: Some(400.0),
    };
    assert_eq!(
        resolve_detail_inline_tier(900.0, 600.0, pref_bottom),
        DetailHostLayout {
            mode: DetailHostMode::DockBottom,
            inline_extent_px: 400.0,
        }
    );
    assert_eq!(
        resolve_detail_inline_tier(900.0, 320.0, pref_bottom),
        DetailHostLayout {
            mode: DetailHostMode::DockRight,
            inline_extent_px: 520.0,
        }
    );
    assert_eq!(
        resolve_detail_inline_tier(900.0, 600.0, pref_bottom),
        DetailHostLayout {
            mode: DetailHostMode::DockBottom,
            inline_extent_px: 400.0,
        }
    );
    assert_eq!(
        resolve_detail_host_mode(true, true, true, 500.0, 300.0, pref_bottom).mode,
        DetailHostMode::Modal
    );

    let pref_right = DetailInlinePrefs {
        dock_pref: Some(DetailInlineDock::Right),
        right_width_px: Some(540.0),
        bottom_height_px: Some(360.0),
    };
    assert_eq!(
        resolve_detail_inline_tier(900.0, 600.0, pref_right),
        DetailHostLayout {
            mode: DetailHostMode::DockRight,
            inline_extent_px: 540.0,
        }
    );
    assert_eq!(
        resolve_detail_inline_tier(500.0, 600.0, pref_right),
        DetailHostLayout {
            mode: DetailHostMode::DockBottom,
            inline_extent_px: 360.0,
        }
    );
    assert_eq!(
        resolve_detail_inline_tier(900.0, 600.0, pref_right),
        DetailHostLayout {
            mode: DetailHostMode::DockRight,
            inline_extent_px: 540.0,
        }
    );
    assert_eq!(
        resolve_detail_inline_tier(700.0, 600.0, pref_right),
        DetailHostLayout {
            mode: DetailHostMode::DockRight,
            inline_extent_px: 700.0 - DETAIL_SPLITTER_FLOW_PX - DETAIL_RIGHT_OUTCOMES_MIN_W_PX,
        }
    );
}

#[test]
fn detail_splitter_extent_clamping_dual_axis_and_narrow_nan_safety() {
    assert_eq!(DETAIL_SPLITTER_FLOW_PX, 1.0);
    assert_eq!(DETAIL_SPLITTER_HIT_PX, 6.0);
    assert_eq!(
        clamp_detail_right_width(100.0, 1200.0),
        DETAIL_RIGHT_MIN_W_PX
    );
    assert_eq!(
        clamp_detail_right_width(900.0, 1200.0),
        DETAIL_RIGHT_DRAG_MAX_W_PX
    );
    assert_eq!(
        clamp_detail_right_width(900.0, 800.0),
        800.0 - DETAIL_SPLITTER_FLOW_PX - DETAIL_RIGHT_OUTCOMES_MIN_W_PX
    );
    assert_eq!(
        clamp_detail_right_width(400.0, 500.0),
        DETAIL_RIGHT_MIN_W_PX
    );
    assert_eq!(clamp_detail_right_width(400.0, 200.0), 199.0);
    assert_eq!(clamp_detail_right_width(300.0, 0.5), 0.0);
    assert_eq!(
        clamp_detail_right_width(f32::NAN, 1000.0),
        DETAIL_RIGHT_MIN_W_PX
    );
    assert_eq!(
        clamp_detail_right_width(f32::NEG_INFINITY, 1000.0),
        DETAIL_RIGHT_MIN_W_PX
    );
    assert_eq!(
        clamp_detail_right_width(f32::INFINITY, 1200.0),
        DETAIL_RIGHT_DRAG_MAX_W_PX
    );
    assert_eq!(clamp_detail_right_width(300.0, f32::NAN), 0.0);
    assert_eq!(clamp_detail_right_width(300.0, -50.0), 0.0);

    assert_eq!(
        clamp_detail_bottom_height(50.0, 900.0),
        DETAIL_BOTTOM_MIN_H_PX
    );
    assert_eq!(
        clamp_detail_bottom_height(800.0, 900.0),
        DETAIL_BOTTOM_DRAG_MAX_H_PX
    );
    assert_eq!(
        clamp_detail_bottom_height(800.0, 500.0),
        500.0 - DETAIL_SPLITTER_FLOW_PX - DETAIL_BOTTOM_OUTCOMES_MIN_H_PX
    );
    assert_eq!(
        clamp_detail_bottom_height(300.0, 300.0),
        DETAIL_BOTTOM_MIN_H_PX
    );
    assert_eq!(clamp_detail_bottom_height(300.0, 120.0), 119.0);
    assert_eq!(clamp_detail_bottom_height(250.0, 0.5), 0.0);
    assert_eq!(
        clamp_detail_bottom_height(f32::NAN, 700.0),
        DETAIL_BOTTOM_MIN_H_PX
    );
    assert_eq!(
        clamp_detail_bottom_height(f32::NEG_INFINITY, 700.0),
        DETAIL_BOTTOM_MIN_H_PX
    );
    assert_eq!(
        clamp_detail_bottom_height(f32::INFINITY, 900.0),
        DETAIL_BOTTOM_DRAG_MAX_H_PX
    );
    assert_eq!(clamp_detail_bottom_height(250.0, f32::NAN), 0.0);
    assert_eq!(clamp_detail_bottom_height(250.0, -10.0), 0.0);
}

#[test]
fn safe_plot_rect_never_exceeds_container_or_panics_on_tiny_or_nan() {
    let tiny = compute_safe_plot_rect(10.0, 8.0, 20.0, 16.0, 20.0, 16.0);
    assert!(tiny.x >= 0.0 && tiny.x <= 10.0);
    assert!(tiny.width >= 0.0 && tiny.x + tiny.width <= 10.0);
    assert!(tiny.y >= 0.0 && tiny.y <= 8.0);
    assert!(tiny.height >= 0.0 && tiny.y + tiny.height <= 8.0);

    let nan_rect = compute_safe_plot_rect(f32::NAN, -5.0, 8.0, 8.0, 8.0, 8.0);
    assert_eq!(nan_rect.width, 0.0);
    assert_eq!(nan_rect.height, 0.0);

    let normal = compute_safe_plot_rect(600.0, 320.0, 12.0, 24.0, 56.0, 20.0);
    assert_eq!(normal.x, 12.0);
    assert_eq!(normal.y, 24.0);
    assert_eq!(normal.width, 532.0);
    assert_eq!(normal.height, 276.0);
}

#[test]
fn chart_viewport_zoom_pan_stretch_back_to_latest_and_reset() {
    let mut vp = ChartViewport::default();
    let t0 = 1_700_000_000_000i64;
    let t1 = t0 + 10 * 3_600_000;
    vp.set_data_bounds(t0, t1);
    assert!(vp.has_data);
    assert!(vp.is_following_latest);
    assert!(!vp.is_zoomed());

    assert!(vp.zoom_wheel(0.5, -250.0));
    assert!(vp.is_zoomed());
    let zoomed_span = vp.span_ms();
    assert!(zoomed_span < (t1 - t0) as f64);

    assert!(vp.drag_pan(120.0, 600.0));
    assert!(!vp.is_following_latest);
    assert!(vp.x_min_ms >= t0 as f64);
    assert!(vp.x_max_ms <= t1 as f64);

    let t2 = t1 + 3_600_000;
    let saved_min = vp.x_min_ms;
    vp.set_data_bounds(t0, t2);
    assert!((vp.x_min_ms - saved_min).abs() < 1.0);
    assert!(!vp.is_following_latest);

    assert!(vp.back_to_latest());
    assert!(vp.is_following_latest);
    assert!((vp.x_max_ms - t2 as f64).abs() < 1.0);

    let init_min = vp.x_min_ms;
    let init_max = vp.x_max_ms;
    assert!(vp.stretch_x_axis(init_min, init_max, -80.0, 0.5));
    assert!(vp.span_ms() < init_max - init_min);

    vp.reset();
    assert!(!vp.is_zoomed());
    assert!(vp.is_following_latest);
    assert_eq!(vp.x_min_ms, t0 as f64);
    assert_eq!(vp.x_max_ms, t2 as f64);
}

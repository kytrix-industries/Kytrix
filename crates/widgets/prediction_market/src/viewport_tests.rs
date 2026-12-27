use crate::viewport::{
    BREAKPOINT_MEDIUM_MAX, BREAKPOINT_NARROW_MAX, BreakpointTier, ChartViewport,
    compute_safe_plot_rect,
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

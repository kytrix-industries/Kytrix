use proptest::prelude::*;

use crate::viewport::{
    ToolbarTier, ViewportState, WidthTier, clamp_overlay_origin, make_plot_rect,
    solve_grid_columns, timestamp_to_plot_x,
};

#[test]
fn sidebar_hysteresis_prevents_oscillation_around_720px() {
    let mut vp = ViewportState::default();
    let l1 = vp.update(725.0, false);
    assert!(l1.sidebar_auto_visible);
    assert!(l1.sidebar_visible);

    let l2 = vp.update(718.0, false);
    assert!(l2.sidebar_auto_visible);

    let l3 = vp.update(710.0, false);
    assert!(!l3.sidebar_auto_visible);
    assert!(!l3.sidebar_visible);

    let l4 = vp.update(722.0, false);
    assert!(!l4.sidebar_auto_visible);

    let l5 = vp.update(728.0, false);
    assert!(l5.sidebar_auto_visible);
}

#[test]
fn width_and_toolbar_tiers_transition_with_hysteresis() {
    let mut vp = ViewportState::default();
    let wide = vp.update(1_200.0, false);
    assert_eq!(wide.width_tier, WidthTier::Wide);
    assert_eq!(wide.toolbar_tier, ToolbarTier::Full);

    let narrow = vp.update(420.0, false);
    assert!(!narrow.sidebar_visible);
    assert_eq!(narrow.width_tier, WidthTier::Narrow);
    assert_eq!(narrow.toolbar_tier, ToolbarTier::UltraNarrow);

    let still_narrow = vp.update(504.0, false);
    assert_eq!(still_narrow.width_tier, WidthTier::Narrow);

    let medium = vp.update(512.0, false);
    assert_eq!(medium.width_tier, WidthTier::Medium);
    assert_eq!(medium.toolbar_tier, ToolbarTier::Compact);
}

#[test]
fn grid_columns_and_plot_helpers_handle_non_finite_safely() {
    let (c_nan, w_nan) = solve_grid_columns(f32::NAN, 0);
    assert!(c_nan >= 1 && w_nan.is_finite() && w_nan > 0.0);
    assert!(make_plot_rect(f32::NAN, 200.0, 10.0, 10.0, 10.0, 10.0).is_none());
    assert!(make_plot_rect(10.0, 10.0, 8.0, 8.0, 8.0, 8.0).is_none());

    let plot = make_plot_rect(400.0, 200.0, 48.0, 12.0, 12.0, 24.0).expect("valid plot");
    let x_mid = timestamp_to_plot_x(plot, 150, 100, 200);
    assert!((x_mid - (plot.x + plot.width * 0.5)).abs() < 1e-4);
    let x_single = timestamp_to_plot_x(plot, 100, 100, 100);
    assert!((x_single - (plot.x + plot.width * 0.5)).abs() < 1e-4);
}

proptest! {
    #[test]
    fn clamp_overlay_origin_never_panics_on_arbitrary_or_fractional_dpi_inputs(
        origin in prop::num::f32::ANY,
        span in prop::num::f32::ANY,
        len in prop::num::f32::ANY,
        lo in -1e6f32..1e6f32,
        dpi in prop::sample::select(vec![1.0f32, 1.25, 1.5, 1.75, 2.0]),
    ) {
        let scaled_span = span * dpi;
        let scaled_len = len * dpi;
        let res = clamp_overlay_origin(origin, scaled_span, scaled_len, lo);
        prop_assert!(res.is_finite());
        if scaled_span.is_finite() && scaled_len.is_finite() && lo.is_finite() {
            let hi = (lo + (scaled_span - scaled_len.max(0.0)).max(0.0)).max(lo);
            prop_assert!(res >= lo && res <= hi);
        }
    }

    #[test]
    fn solve_grid_columns_never_panics_and_fits_width(
        width in -100.0f32..4000.0f32,
        prev in 0usize..12usize,
    ) {
        let (cols, card_w) = solve_grid_columns(width, prev);
        prop_assert!(cols >= 1);
        prop_assert!(card_w.is_finite() && card_w >= 1.0);
    }
}

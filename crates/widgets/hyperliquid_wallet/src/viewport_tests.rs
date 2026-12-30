use proptest::prelude::*;

use crate::viewport::{
    LEFT_LIST_WIDTH_PX, MASTER_SINGLE_COL_MAX_INNER_W_PX, ToolbarTier, ViewportState, WidthTier,
    clamp_overlay_origin, make_plot_rect, solve_master_grid_columns, timestamp_to_plot_x,
};

#[test]
fn left_list_hysteresis_prevents_oscillation_around_760px() {
    let mut vp = ViewportState::default();
    let l1 = vp.update(765.0, true);
    assert!(l1.left_list_visible);
    assert!((l1.content_width - (765.0 - LEFT_LIST_WIDTH_PX - 1.0)).abs() < 1e-4);

    let l2 = vp.update(756.0, true);
    assert!(l2.left_list_visible);

    let l3 = vp.update(750.0, true);
    assert!(!l3.left_list_visible);
    assert!((l3.content_width - 750.0).abs() < 1e-4);

    let l4 = vp.update(764.0, true);
    assert!(!l4.left_list_visible);

    let l5 = vp.update(770.0, true);
    assert!(l5.left_list_visible);

    let closed = vp.update(900.0, false);
    assert!(!closed.left_list_visible);
}

#[test]
fn master_and_detail_tiers_transition_with_hysteresis() {
    let mut vp = ViewportState::default();
    let wide = vp.update(1_200.0, true);
    assert_eq!(wide.width_tier, WidthTier::Wide);
    assert_eq!(wide.toolbar_tier, ToolbarTier::Full);
    assert_eq!(wide.master_table_tier, WidthTier::Wide);
    assert!(!wide.master_toolbar_compact);

    let narrow = vp.update(420.0, true);
    assert!(!narrow.left_list_visible);
    assert_eq!(narrow.width_tier, WidthTier::Narrow);
    assert_eq!(narrow.toolbar_tier, ToolbarTier::UltraNarrow);
    assert_eq!(narrow.master_table_tier, WidthTier::Narrow);
    assert!(narrow.master_toolbar_compact);

    let still_narrow = vp.update(504.0, true);
    assert_eq!(still_narrow.width_tier, WidthTier::Narrow);

    let medium = vp.update(512.0, true);
    assert_eq!(medium.width_tier, WidthTier::Medium);
    assert_eq!(medium.toolbar_tier, ToolbarTier::Compact);
}

#[test]
fn master_grid_columns_single_column_fills_up_to_463px_and_handles_nan() {
    let (c360, w360) = solve_master_grid_columns(344.0, 0);
    assert_eq!(c360, 1);
    assert!((w360 - 344.0).abs() < 1e-4);

    let (c463, w463) = solve_master_grid_columns(MASTER_SINGLE_COL_MAX_INNER_W_PX, 0);
    assert_eq!(c463, 1);
    assert!((w463 - 463.0).abs() < 1e-4);

    let (c464, w464) = solve_master_grid_columns(464.0, 1);
    assert_eq!(c464, 2);
    assert!((w464 - 228.0).abs() < 1e-4);

    let (c_nan, w_nan) = solve_master_grid_columns(f32::NAN, 0);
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
    fn solve_master_grid_columns_never_panics_and_fits_width(
        width in -100.0f32..4000.0f32,
        prev in 0usize..12usize,
    ) {
        let (cols, card_w) = solve_master_grid_columns(width, prev);
        prop_assert!(cols >= 1);
        prop_assert!(card_w.is_finite() && card_w >= 1.0);
    }
}

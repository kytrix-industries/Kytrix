use crate::controls::plot::scale::{
    AxisScale, LOGIT_PROB_MAX, LOGIT_PROB_MIN, PlotRect, compute_nice_scale, logit_to_prob,
    prob_to_logit,
};

#[test]
fn linear_logit_and_log_nice_scales_are_finite_and_monotonic() {
    let lin = compute_nice_scale(12.0, 88.0, 5, AxisScale::Linear);
    assert_eq!(lin.scale, AxisScale::Linear);
    assert!(lin.min <= 12.0 && lin.max >= 88.0 && lin.min < lin.max);
    assert!(lin.ticks.windows(2).all(|w| w[0] < w[1]));

    let lin_zero = compute_nice_scale(0.0, 0.0, 4, AxisScale::Linear);
    assert!(lin_zero.min < lin_zero.max && !lin_zero.ticks.is_empty());
    let lin_const = compute_nice_scale(50.0, 50.0, 4, AxisScale::Linear);
    assert!(lin_const.min < 50.0 && lin_const.max > 50.0);
    let lin_nan = compute_nice_scale(f64::NAN, f64::INFINITY, 1, AxisScale::Linear);
    assert!(lin_nan.min.is_finite() && lin_nan.max.is_finite() && lin_nan.min < lin_nan.max);
    let lin_inv = compute_nice_scale(100.0, -25.0, 20, AxisScale::Linear);
    assert!(lin_inv.min <= -25.0 && lin_inv.max >= 100.0);
    assert!(lin_inv.ticks.contains(&0.0));

    let logit = compute_nice_scale(0.05, 0.95, 7, AxisScale::Logit);
    assert_eq!(logit.scale, AxisScale::Logit);
    assert!(logit.min < logit.max && logit.ticks.len() >= 3);
    assert!(logit.ticks.windows(2).all(|w| w[0] < w[1]));

    let logit_tight = compute_nice_scale(0.51, 0.52, 5, AxisScale::Logit);
    assert_eq!(logit_tight.ticks.len(), 5);
    assert!(logit_tight.ticks.windows(2).all(|w| w[0] < w[1]));

    let logit_const = compute_nice_scale(0.5, 0.5, 4, AxisScale::Logit);
    assert!(logit_const.min < 0.5 && logit_const.max > 0.5);

    let logit_nan = compute_nice_scale(f64::NAN, 0.9, 5, AxisScale::Logit);
    assert!(logit_nan.min < logit_nan.max);

    let log_narrow = compute_nice_scale(12.0, 450.0, 6, AxisScale::Log);
    assert_eq!(log_narrow.scale, AxisScale::Log);
    assert!(log_narrow.min <= 12.0 && log_narrow.max >= 450.0);
    assert!(log_narrow.ticks.windows(2).all(|w| w[0] < w[1]));

    let log_wide = compute_nice_scale(0.01, 1_000_000.0, 5, AxisScale::Log);
    assert!(log_wide.min <= 0.01 && log_wide.max >= 1_000_000.0);
    assert!(log_wide.ticks.windows(2).all(|w| w[0] < w[1]));

    let log_const = compute_nice_scale(10.0, 10.0, 3, AxisScale::Log);
    assert!(log_const.min < log_const.max);

    let log_neg = compute_nice_scale(-50.0, -10.0, 4, AxisScale::Log);
    assert!(log_neg.min > 0.0 && log_neg.max > log_neg.min);

    let log_mixed = compute_nice_scale(-5.0, 50.0, 4, AxisScale::Log);
    assert!(log_mixed.min > 0.0 && log_mixed.max >= 50.0);

    let log_nan = compute_nice_scale(f64::NEG_INFINITY, f64::NAN, 4, AxisScale::Log);
    assert!(log_nan.min > 0.0 && log_nan.max > log_nan.min);
}

#[test]
fn plot_rect_coordinate_transforms_round_trip_and_guard_degenerate_inputs() {
    assert!((logit_to_prob(prob_to_logit(0.25)) - 0.25).abs() < 1e-9);
    assert_eq!(logit_to_prob(f64::NAN), 0.5);
    assert!((logit_to_prob(1000.0) - LOGIT_PROB_MAX).abs() < 1e-9);
    assert!((logit_to_prob(-1000.0) - LOGIT_PROB_MIN).abs() < 1e-9);

    let rect = PlotRect::new(10.0, 20.0, 200.0, 100.0);
    assert!(rect.is_valid());
    assert!(rect.contains_x(10.0));
    assert!(rect.contains_x(210.0));
    assert!(!rect.contains_x(9.9));
    assert!(rect.contains_point(100.0, 70.0));
    assert!(!rect.contains_point(100.0, 121.0));
    assert!(!rect.contains_point(f32::NAN, 70.0));

    let y_mid = rect.value_to_y(50.0, 0.0, 100.0, AxisScale::Linear);
    assert!((y_mid - 70.0).abs() < 1e-4);
    let back_lin = rect.y_to_value(y_mid, 0.0, 100.0, AxisScale::Linear);
    assert!((back_lin - 50.0).abs() < 1e-4);

    let y_logit = rect.value_to_y(0.5, 0.05, 0.95, AxisScale::Logit);
    assert!((y_logit - 70.0).abs() < 1e-3);
    let back_logit = rect.y_to_value(y_logit, 0.05, 0.95, AxisScale::Logit);
    assert!((back_logit - 0.5).abs() < 1e-4);

    let y_log = rect.value_to_y(10.0, 1.0, 100.0, AxisScale::Log);
    assert!((y_log - 70.0).abs() < 1e-3);
    let back_log = rect.y_to_value(y_log, 1.0, 100.0, AxisScale::Log);
    assert!((back_log - 10.0).abs() < 1e-3);

    assert_eq!(rect.value_to_y_linear(f64::NAN, 0.0, 100.0), 120.0);
    assert_eq!(
        rect.value_to_y(f64::INFINITY, 0.0, 100.0, AxisScale::Log),
        120.0
    );
    assert_eq!(rect.y_to_value(f32::NAN, 5.0, 10.0, AxisScale::Linear), 5.0);
    assert_eq!(
        rect.y_to_value(50.0, f64::NAN, 10.0, AxisScale::Linear),
        0.0
    );

    assert!((rect.index_to_x(0, 1) - 110.0).abs() < 1e-4);
    assert!((rect.index_to_x(0, 4) - 35.0).abs() < 1e-4);
    assert_eq!(rect.x_to_index(35.0, 4), Some(0));
    assert_eq!(rect.x_to_index(209.0, 4), Some(3));
    assert_eq!(rect.x_to_index(5.0, 4), None);
    assert_eq!(rect.x_to_index(50.0, 0), None);
    assert_eq!(rect.x_to_index(f32::NAN, 4), None);

    let bad = PlotRect::new(f32::NAN, f32::NAN, 0.0, -5.0);
    assert!(!bad.is_valid());
    assert_eq!(bad.value_to_y_linear(10.0, 0.0, 100.0), 0.0);
    assert_eq!(bad.index_to_x(0, 5), 0.0);
    let zero_w = PlotRect::new(5.0, 10.0, 0.0, 100.0);
    assert_eq!(zero_w.index_to_x(0, 5), 5.0);
}

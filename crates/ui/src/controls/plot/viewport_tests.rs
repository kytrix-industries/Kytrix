use crate::controls::plot::{scale::PlotRect, viewport::PlotViewport};

#[test]
fn viewport_zoom_pan_reset_mapping_and_slice_range() {
    let mut vp = PlotViewport::new(0.0, 100.0);
    assert_eq!(vp.span(), 100.0);
    assert_eq!(vp.full_span(), 100.0);
    assert!(vp.is_at_latest());
    assert!(!vp.reset());
    assert!(!vp.pan_px(10.0, 200.0));

    assert!(vp.zoom_at(0.5, 0.5, 5.0));
    assert!((vp.span() - 50.0).abs() < 1e-6);
    assert!((vp.x_min - 25.0).abs() < 1e-6);
    assert!((vp.x_max - 75.0).abs() < 1e-6);
    assert!(!vp.is_at_latest());

    assert!(vp.pan_px(40.0, 200.0));
    assert!((vp.x_min - 15.0).abs() < 1e-6);
    assert!((vp.x_max - 65.0).abs() < 1e-6);

    assert!(vp.pan_px(-1000.0, 200.0));
    assert!(vp.is_at_latest());
    assert!(!vp.pan_px(-100.0, 200.0));

    assert!(vp.zoom_at(0.0, 0.5, 10.0));
    assert!(vp.zoom_at(1.0, 10.0, 10.0));
    assert!((vp.x_min - 0.0).abs() < 1e-6);
    assert!((vp.x_max - 100.0).abs() < 1e-6);
    assert!(!vp.zoom_at(0.5, 2.0, 10.0));

    assert!(vp.zoom_at(0.0, 0.25, 0.0));
    assert!(vp.reset());
    assert_eq!(vp, PlotViewport::new(0.0, 100.0));

    assert!(!vp.zoom_at(f64::NAN, 0.5, 1.0));
    assert!(!vp.zoom_at(0.5, 0.0, 1.0));
    assert!(!vp.pan_px(f32::NAN, 200.0));
    assert!(!vp.pan_px(10.0, 0.0));

    let rect = PlotRect::new(10.0, 0.0, 200.0, 100.0);
    let px_mid = vp.x_to_px(50.0, rect);
    assert!((px_mid - 110.0).abs() < 1e-4);
    assert!((vp.px_to_x(px_mid, rect) - 50.0).abs() < 1e-4);

    let bad_rect = PlotRect::new(f32::NAN, 0.0, 0.0, 0.0);
    assert_eq!(vp.x_to_px(50.0, bad_rect), 0.0);
    assert_eq!(vp.x_to_px(f64::NAN, rect), 10.0);
    assert_eq!(vp.px_to_x(f32::NAN, rect), 0.0);

    let xs = [0.0, 10.0, 20.0, 30.0, 40.0, 50.0, 60.0];
    let sub = PlotViewport::from_bounds(22.0, 38.0, 0.0, 60.0);
    assert_eq!(sub.visible_slice_range(&xs), 2..5);
    assert_eq!(sub.visible_slice_range(&[]), 0..0);
    assert_eq!(sub.visible_slice_range(&[0.0, 10.0]), 0..0);
    assert_eq!(sub.visible_slice_range(&[50.0, 60.0]), 0..0);
    assert_eq!(sub.visible_slice_range(&[0.0, 60.0]), 0..2);

    let deg = PlotViewport::new(f64::NAN, 5.0);
    assert_eq!(deg.full_span(), 1.0);
    let eq = PlotViewport::new(5.0, 5.0);
    assert_eq!(eq.full_span(), 1.0);
    let bad_bounds = PlotViewport::from_bounds(f64::NAN, 5.0, 10.0, 20.0);
    assert_eq!(bad_bounds.x_min, 10.0);
    assert_eq!(bad_bounds.x_max, 20.0);
    let collapsed_bounds = PlotViewport::from_bounds(15.0, 15.0, 10.0, 20.0);
    assert_eq!(collapsed_bounds.x_min, 10.0);
    assert_eq!(collapsed_bounds.x_max, 20.0);
    let mut zero_span = PlotViewport {
        x_min: 1.0,
        x_max: 1.0,
        full_min: 1.0,
        full_max: 1.0,
    };
    assert_eq!(zero_span.span(), 0.0);
    assert_eq!(zero_span.full_span(), 0.0);
    assert!(!zero_span.zoom_at(0.5, 0.5, 1.0));
    let _ = PlotViewport::default();
}

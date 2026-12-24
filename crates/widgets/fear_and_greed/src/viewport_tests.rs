use crate::{config::SentimentRangePreset, viewport::*};

fn days_vec(len: usize) -> Vec<i32> {
    (0..len).map(|i| 20_000 + i as i32).collect()
}

#[test]
fn projection_roundtrips_and_handles_edge_cases() {
    let empty = SentimentXProjection {
        plot_x: 10.0,
        plot_w: 100.0,
        start_idx: 0.0,
        end_idx: 0.0,
        total_len: 0,
    };
    assert_eq!(empty.index_to_x(0.0), 10.0);
    assert_eq!(empty.x_to_index_f64(50.0), None);
    assert_eq!(empty.x_to_nearest_index(50.0), None);
    assert_eq!(empty.visible_slice_bounds(), (0, 0));

    let single = SentimentXProjection {
        plot_x: 10.0,
        plot_w: 100.0,
        start_idx: 0.0,
        end_idx: 0.0,
        total_len: 1,
    };
    assert_eq!(single.index_to_x(0.0), 60.0);
    assert_eq!(single.x_to_nearest_index(60.0), Some(0));

    let proj = SentimentXProjection {
        plot_x: 20.0,
        plot_w: 200.0,
        start_idx: 10.0,
        end_idx: 50.0,
        total_len: 100,
    };
    assert!((proj.index_to_x(10.0) - 20.0).abs() < 1e-4);
    assert!((proj.index_to_x(30.0) - 120.0).abs() < 1e-4);
    assert!((proj.index_to_x(50.0) - 220.0).abs() < 1e-4);
    assert_eq!(proj.x_to_nearest_index(120.0), Some(30));
    assert_eq!(proj.x_to_nearest_index(0.0), Some(6));
    assert_eq!(proj.x_to_nearest_index(-100.0), Some(0));
    assert_eq!(proj.x_to_nearest_index(999.0), Some(99));
    assert_eq!(proj.visible_slice_bounds(), (10, 51));
}

#[test]
fn viewport_presets_zoom_pan_reconcile_and_locate_expand() {
    let days = days_vec(500);
    let mut vp = SentimentViewport::default();
    vp.apply_range_preset(SentimentRangePreset::D30, &days);
    assert!(vp.is_following_latest);
    assert!(vp.is_at_latest());
    assert_eq!(vp.total_len, 500);
    let (s30, e30) = vp.visible_slice_bounds();
    assert_eq!(e30, 500);
    assert_eq!(s30, 500 - 31);

    assert!(vp.zoom_at(0.5, -180.0));
    let zoomed_in_span = vp.end_idx - vp.start_idx;
    assert!(zoomed_in_span < 30.0);
    assert!(vp.zoom_at(0.5, 90.0));
    assert!(vp.end_idx - vp.start_idx > zoomed_in_span);
    assert!(!vp.zoom_at(0.5, 0.0));
    assert!(!vp.zoom_at(0.5, f64::NAN));

    assert!(vp.pan_by_px(120.0, 400.0));
    assert!(!vp.is_following_latest);
    assert!(!vp.is_at_latest());

    let (init_s, init_e) = (vp.start_idx, vp.end_idx);
    let init_span = init_e - init_s;
    assert!(vp.zoom_from_xaxis_drag(init_s, init_e, -80.0, 0.5));
    assert!(vp.end_idx - vp.start_idx < init_span);
    assert!(vp.zoom_from_xaxis_drag(init_s, init_e, 80.0, 0.5));
    assert!(vp.end_idx - vp.start_idx > init_span);

    let expanded = vp.locate_history_index(100, &days, SentimentRangePreset::D30);
    assert_eq!(expanded, Some(SentimentRangePreset::All));
    assert_eq!(vp.focused_idx, Some(100));
    assert_eq!(vp.start_idx, 0.0);
    assert_eq!(vp.end_idx, 499.0);
    assert!(!vp.pan_by_px(50.0, 400.0));

    vp.apply_range_preset(SentimentRangePreset::D90, &days);
    let expanded_1y = vp.locate_history_index(200, &days, SentimentRangePreset::D90);
    assert_eq!(expanded_1y, Some(SentimentRangePreset::Y1));
    assert_eq!(vp.focused_idx, Some(200));

    vp.jump_to_latest(SentimentRangePreset::D30, &days);
    assert_eq!(vp.focused_idx, None);
    assert!(vp.is_following_latest);

    let longer = days_vec(510);
    vp.reconcile_after_snapshot(&longer, SentimentRangePreset::D30);
    assert_eq!(vp.end_idx, 509.0);
    assert_eq!(vp.total_len, 510);

    vp.apply_range_preset(SentimentRangePreset::All, &longer);
    let even_longer = days_vec(520);
    vp.reconcile_after_snapshot(&even_longer, SentimentRangePreset::All);
    assert_eq!(vp.start_idx, 0.0);
    assert_eq!(vp.end_idx, 519.0);

    vp.apply_range_preset(SentimentRangePreset::D30, &[]);
    assert_eq!(vp.visible_slice_bounds(), (0, 0));
    assert!(vp.is_at_latest());
}

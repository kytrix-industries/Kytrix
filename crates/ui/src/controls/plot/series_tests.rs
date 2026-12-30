use crate::{
    canvas::CanvasLayer,
    controls::plot::{
        scale::{AxisScale, PlotRect, compute_nice_scale},
        series::{
            LayerPool, SeriesData, build_series_canvas, push_horizontal_grid,
            push_vertical_crosshair, push_vertical_grid,
        },
        viewport::PlotViewport,
    },
    theme::Theme,
};

#[test]
fn series_builder_handles_all_nine_kinds_nan_gaps_and_pool_recycling() {
    let theme = Theme::dark();
    let p = theme.palette;
    let rect = PlotRect::new(0.0, 0.0, 320.0, 180.0);
    let vp = PlotViewport::new(0.0, 10.0);
    let y_scale = compute_nice_scale(-50.0, 100.0, 6, AxisScale::Linear);

    let xs = [0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0];
    let ys_gap = [
        10.0,
        20.0,
        f64::NAN,
        40.0,
        50.0,
        60.0,
        f64::INFINITY,
        25.0,
        30.0,
        45.0,
        70.0,
    ];
    let ys_pos = [
        10.0, 20.0, -15.0, 5.0, 0.0, 30.0, -25.0, 12.0, 18.0, -5.0, 22.0,
    ];
    let aux_neg = [
        -5.0, -10.0, -8.0, 4.0, 0.0, -12.0, -6.0, 0.0, -3.0, -9.0, 5.0,
    ];
    let ref_y = [50.0, f64::NAN];
    let band_y = [20.0, 60.0];
    let aux_base = [0.0];

    let series = [
        SeriesData::ref_band(&band_y, p.accent_soft).with_secondary_color(p.accent_soft),
        SeriesData::ref_line(&ref_y, p.divider).with_stroke_w(1.0),
        SeriesData::area(&xs, &ys_gap, p.chart_series[0])
            .with_aux(&aux_base)
            .with_secondary_color(p.chart_series[0].with_opacity(0.2)),
        SeriesData::line(&xs, &ys_gap, p.chart_series[1]).with_stroke_w(2.0),
        SeriesData::step(&xs, &ys_gap, p.chart_series[2]).with_stroke_w(1.5),
        SeriesData::bar(&xs, &ys_pos, p.market_up).with_secondary_color(p.market_down),
        SeriesData::stacked_divergence(&xs, &ys_pos, &aux_neg, p.market_up, p.market_down),
        SeriesData::scatter(&xs, &ys_gap, p.chart_series[3]).with_stroke_w(3.5),
        SeriesData::tip_glow(&xs, &ys_gap, p.accent),
    ];

    let mut pool = LayerPool::new();
    let mut content = build_series_canvas(&mut pool, rect, vp, y_scale.clone(), &series);
    push_horizontal_grid(
        &mut content,
        &mut pool,
        rect,
        &[30.0, 90.0, f32::NAN],
        p.grid_line,
        true,
    );
    push_vertical_grid(
        &mut content,
        &mut pool,
        rect,
        &[80.0, 160.0, f32::NAN],
        p.grid_line,
        false,
    );
    push_vertical_crosshair(&mut content, &mut pool, rect, 120.0, p.text_muted);

    let line_layers = content
        .layers
        .iter()
        .filter(|l| matches!(l, CanvasLayer::Polyline(_)))
        .count();
    let mesh_layers = content
        .layers
        .iter()
        .filter(|l| matches!(l, CanvasLayer::Mesh(_)))
        .count();
    let bar_layers = content
        .layers
        .iter()
        .filter(|l| matches!(l, CanvasLayer::Bars(_)))
        .count();
    let disc_layers = content
        .layers
        .iter()
        .filter(|l| matches!(l, CanvasLayer::Discs(_)))
        .count();

    assert!(line_layers >= 10);
    assert!(mesh_layers >= 4);
    assert_eq!(bar_layers, 2);
    assert_eq!(disc_layers, 2);

    pool.recycle(content);
    assert!(pool.pooled_buffers() > 0);
    let content2 = build_series_canvas(&mut pool, rect, vp, y_scale.clone(), &series);
    assert!(!content2.layers.is_empty());
    pool.recycle(content2);

    let bad_rect = PlotRect::new(0.0, 0.0, 0.0, 0.0);
    let mut empty = build_series_canvas(&mut pool, bad_rect, vp, y_scale, &series);
    assert!(empty.layers.is_empty());
    push_horizontal_grid(&mut empty, &mut pool, bad_rect, &[10.0], p.grid_line, true);
    push_vertical_grid(&mut empty, &mut pool, bad_rect, &[10.0], p.grid_line, true);
    push_vertical_crosshair(&mut empty, &mut pool, bad_rect, 10.0, p.grid_line);
    assert!(empty.layers.is_empty());

    let rev_xs = [10.0, 5.0, 0.0];
    let rev_ys = [10.0, 20.0, 30.0];
    let all_nan = [f64::NAN, f64::NAN];
    let single_x = [5.0];
    let single_y = [25.0];
    let band_with_aux = [10.0];
    let band_aux = [30.0];
    let pos_scale = compute_nice_scale(10.0, 100.0, 4, AxisScale::Log);
    let edge_series = [
        SeriesData::line(&rev_xs, &rev_ys, p.accent),
        SeriesData::line(&[], &[], p.accent),
        SeriesData::area(&[], &[], p.accent),
        SeriesData::step(&[], &[], p.accent),
        SeriesData::bar(&single_x, &single_y, p.accent),
        SeriesData::bar(&xs[..2], &all_nan, p.accent),
        SeriesData::bar(&[], &[], p.accent),
        SeriesData::stacked_divergence(&xs[..2], &all_nan, &all_nan, p.market_up, p.market_down),
        SeriesData::stacked_divergence(&[], &[], &[], p.market_up, p.market_down),
        SeriesData::scatter(&xs[..2], &all_nan, p.accent).with_stroke_w(0.0),
        SeriesData::scatter(&[], &[], p.accent),
        SeriesData::ref_band(&[], p.accent),
        SeriesData::ref_band(&[10.0], p.accent),
        SeriesData::ref_band(&band_with_aux, p.accent).with_aux(&band_aux),
        SeriesData::tip_glow(&xs[..2], &all_nan, p.accent).with_stroke_w(0.0),
    ];
    let edge_content = build_series_canvas(&mut pool, rect, vp, pos_scale, &edge_series);
    assert!(!edge_content.layers.is_empty());
    pool.recycle(edge_content);
}

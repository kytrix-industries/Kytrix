use kytrix_model::domains::{
    CalendarDate, CalendarHistoryPoint, CalendarMetricValue, CalendarPolarity, OptFiniteF64,
};
use smol_str::SmolStr;
use ui::{
    canvas::{ActiveBarGlowShape, CanvasLayer},
    theme::{MarketColorScheme, Theme, ThemeConfig},
};

use crate::{
    chart::{
        CachedChartGeometry, HOVER_GLOW_INNER_SIGMA, HOVER_GLOW_OUTER_SIGMA, HOVER_TIP_RADIUS_PX,
        PLOT_PAD_BOTTOM_PX, PLOT_PAD_LEFT_PX, PLOT_PAD_RIGHT_PX, PLOT_PAD_TOP_PX,
        format_axis_number, period_availability, slice_history_by_period,
    },
    config::HistoryPeriod,
    engine::BeatOutcome,
};

fn pt(
    year: i16,
    month: u8,
    day: u8,
    actual: Option<f64>,
    forecast: Option<f64>,
    previous: Option<f64>,
) -> CalendarHistoryPoint {
    let mk = |v: Option<f64>| {
        v.map(|num| CalendarMetricValue {
            display: SmolStr::new(format!("{num:.2}%")),
            numeric: OptFiniteF64::some(num).unwrap_or(OptFiniteF64::NONE),
            unit: Some(SmolStr::new_static("%")),
        })
    };
    CalendarHistoryPoint {
        date: CalendarDate { year, month, day },
        reference: Some(SmolStr::new_static("Ref")),
        actual: mk(actual),
        forecast: mk(forecast),
        previous: mk(previous),
    }
}

#[test]
fn chart_builds_dual_layers_and_caches_geometry() {
    let theme = Theme::dark();
    let history: Vec<CalendarHistoryPoint> = (0..12)
        .map(|i| {
            pt(
                2025,
                (i % 12) as u8 + 1,
                15,
                Some(3.0 + (i as f64) * 0.1),
                Some(3.05 + (i as f64) * 0.08),
                Some(2.95 + (i as f64) * 0.08),
            )
        })
        .collect();

    let mut geom = CachedChartGeometry::new();
    let rebuilt = geom.rebuild_if_needed(
        &history,
        HistoryPeriod::All,
        CalendarPolarity::HigherIsStronger,
        460.0,
        220.0,
        &theme,
    );
    assert!(rebuilt);
    assert_eq!(geom.build_count, 1);
    assert_eq!(geom.points.len(), 12);
    assert!(!geom.base_content.layers.is_empty());
    assert!(geom.main_plot.height > geom.surprise_plot.height);
    assert!(geom.main_plot.x >= PLOT_PAD_LEFT_PX);
    assert!(geom.width - (geom.main_plot.x + geom.main_plot.width) >= PLOT_PAD_RIGHT_PX);
    assert!(!geom.left_y_ticks.is_empty() && geom.left_y_ticks.len() <= 3);
    assert!(!geom.right_y_ticks.is_empty() && geom.right_y_ticks.len() <= 3);
    for &(y, _) in &geom.left_y_ticks {
        assert!(y.is_finite());
        assert!(y >= geom.surprise_plot.y && y <= geom.surprise_plot.y + geom.surprise_plot.height);
    }
    for &(y, _) in &geom.right_y_ticks {
        assert!(y.is_finite());
        assert!(y >= geom.main_plot.y && y <= geom.main_plot.y + geom.main_plot.height);
    }
    assert!(geom.points[0].x >= PLOT_PAD_LEFT_PX);
    assert!(geom.points[11].x <= geom.width - PLOT_PAD_RIGHT_PX);

    let has_bars = geom
        .base_content
        .layers
        .iter()
        .any(|l| matches!(l, CanvasLayer::Bars(b) if b.len() == 12));
    let has_discs = geom
        .base_content
        .layers
        .iter()
        .any(|l| matches!(l, CanvasLayer::Discs(d) if d.len() == 12));
    let polyline_count = geom
        .base_content
        .layers
        .iter()
        .filter(|l| matches!(l, CanvasLayer::Polyline(_)))
        .count();
    assert!(has_bars);
    assert!(has_discs);
    assert!(polyline_count >= 5);

    let rebuilt_again = geom.rebuild_if_needed(
        &history,
        HistoryPeriod::All,
        CalendarPolarity::HigherIsStronger,
        460.0,
        220.0,
        &theme,
    );
    assert!(!rebuilt_again);
    assert_eq!(geom.build_count, 1);

    let hit = geom.hit_test(geom.points[5].x, geom.main_plot.y + 10.0);
    assert_eq!(hit, Some(5));
    let overlay = geom.build_crosshair_overlay(5, &theme);
    assert!(!overlay.layers.is_empty());
    assert_eq!(geom.build_count, 1);
}

#[test]
fn chart_respects_market_color_scheme_and_polarity() {
    let intl = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::International,
        reduce_motion: false,
    });
    let asia = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::Asia,
        reduce_motion: false,
    });

    let history = vec![
        pt(2026, 1, 10, Some(210.0), Some(220.0), Some(225.0)),
        pt(2026, 2, 10, Some(230.0), Some(220.0), Some(210.0)),
    ];

    let mut g1 = CachedChartGeometry::new();
    g1.rebuild_if_needed(
        &history,
        HistoryPeriod::All,
        CalendarPolarity::LowerIsStronger,
        360.0,
        180.0,
        &intl,
    );
    assert_eq!(g1.points[0].outcome, BeatOutcome::Stronger);
    assert_eq!(g1.points[1].outcome, BeatOutcome::Weaker);

    let mut g2 = g1.clone();
    let changed = g2.rebuild_if_needed(
        &history,
        HistoryPeriod::All,
        CalendarPolarity::LowerIsStronger,
        360.0,
        180.0,
        &asia,
    );
    assert!(changed);
    assert_ne!(g1.base_content, g2.base_content);
}

#[test]
fn chart_handles_empty_single_point_and_period_slicing() {
    let theme = Theme::dark();
    let mut geom = CachedChartGeometry::new();
    assert!(geom.rebuild_if_needed(
        &[],
        HistoryPeriod::OneYear,
        CalendarPolarity::Neutral,
        300.0,
        160.0,
        &theme,
    ));
    assert!(geom.is_empty());
    assert!(geom.hit_test(50.0, 50.0).is_none());

    let single = vec![pt(2026, 5, 1, Some(4.25), None, Some(4.5))];
    assert!(geom.rebuild_if_needed(
        &single,
        HistoryPeriod::All,
        CalendarPolarity::Neutral,
        300.0,
        160.0,
        &theme,
    ));
    assert_eq!(geom.points.len(), 1);
    assert_eq!(geom.x_ticks.len(), 1);
    assert_eq!(period_availability(&single), [true, false, true]);

    let multi_year = vec![
        pt(2022, 1, 1, Some(1.0), Some(1.0), None),
        pt(2024, 6, 1, Some(2.5), Some(2.4), Some(2.2)),
        pt(2026, 3, 1, Some(3.1), Some(3.0), Some(2.9)),
    ];
    assert_eq!(period_availability(&multi_year), [true, true, true]);
    assert_eq!(
        slice_history_by_period(&multi_year, HistoryPeriod::OneYear).len(),
        1
    );
    assert_eq!(
        slice_history_by_period(&multi_year, HistoryPeriod::ThreeYears).len(),
        2
    );
    assert_eq!(
        slice_history_by_period(&multi_year, HistoryPeriod::All).len(),
        3
    );

    assert_eq!(format_axis_number(1_500_000.0).as_str(), "1.5M");
    assert_eq!(format_axis_number(25_000.0).as_str(), "25.0K");
    assert_eq!(format_axis_number(-0.0).as_str(), "0");
}

#[test]
fn chart_dual_axis_ticks_capped_and_finite_on_edge_cases() {
    let theme = Theme::dark();

    let wide_range: Vec<CalendarHistoryPoint> = (0..10)
        .map(|i| {
            let a = (i as f64) * 13.7 - 27.4;
            let f = (i as f64) * 4.1 - 8.2;
            pt(
                2025,
                (i % 12) as u8 + 1,
                10,
                Some(a),
                Some(f),
                Some(f - 1.0),
            )
        })
        .collect();
    let mut g_wide = CachedChartGeometry::new();
    assert!(g_wide.rebuild_if_needed(
        &wide_range,
        HistoryPeriod::All,
        CalendarPolarity::HigherIsStronger,
        420.0,
        184.0,
        &theme,
    ));
    assert!(!g_wide.left_y_ticks.is_empty() && g_wide.left_y_ticks.len() <= 3);
    assert!(!g_wide.right_y_ticks.is_empty() && g_wide.right_y_ticks.len() <= 3);
    assert!(g_wide.main_plot.x >= PLOT_PAD_LEFT_PX);
    assert!(g_wide.surprise_plot.x >= PLOT_PAD_LEFT_PX);
    assert!(g_wide.width - (g_wide.main_plot.x + g_wide.main_plot.width) >= PLOT_PAD_RIGHT_PX);

    let zero_span = vec![
        pt(2025, 1, 10, Some(3.0), Some(3.0), Some(3.0)),
        pt(2025, 2, 10, Some(3.0), Some(3.0), Some(3.0)),
    ];
    let mut g_zero = CachedChartGeometry::new();
    assert!(g_zero.rebuild_if_needed(
        &zero_span,
        HistoryPeriod::All,
        CalendarPolarity::HigherIsStronger,
        360.0,
        184.0,
        &theme,
    ));
    assert!(g_zero.left_y_ticks.len() <= 3);
    assert!(g_zero.right_y_ticks.len() <= 3);
    assert!(g_zero.surprise_zero_y.is_finite());
    for &(y, _) in g_zero.left_y_ticks.iter().chain(&g_zero.right_y_ticks) {
        assert!(y.is_finite());
    }

    let non_finite = vec![
        pt(
            2025,
            1,
            10,
            Some(f64::NAN),
            Some(f64::INFINITY),
            Some(f64::NEG_INFINITY),
        ),
        pt(2025, 2, 10, Some(f64::INFINITY), Some(f64::NAN), None),
    ];
    let mut g_nf = CachedChartGeometry::new();
    assert!(g_nf.rebuild_if_needed(
        &non_finite,
        HistoryPeriod::All,
        CalendarPolarity::HigherIsStronger,
        f32::NAN,
        10.0,
        &theme,
    ));
    assert!(g_nf.width.is_finite() && g_nf.height.is_finite());
    assert!(g_nf.surprise_zero_y.is_finite());
    assert!(g_nf.left_y_ticks.len() <= 3);
    assert!(g_nf.right_y_ticks.len() <= 3);
    for pt_geom in &g_nf.points {
        assert!(pt_geom.x.is_finite());
    }

    let mut g_tiny = CachedChartGeometry::new();
    assert!(g_tiny.rebuild_if_needed(
        &wide_range,
        HistoryPeriod::All,
        CalendarPolarity::HigherIsStronger,
        12.0,
        14.0,
        &theme,
    ));
    assert!(g_tiny.width >= 40.0 && g_tiny.height >= 60.0);
    assert!(g_tiny.left_y_ticks.len() <= 3);
    assert!(g_tiny.right_y_ticks.len() <= 3);
    for &(y, _) in g_tiny.left_y_ticks.iter().chain(&g_tiny.right_y_ticks) {
        assert!(y.is_finite());
    }
}

#[test]
fn chart_hover_glow_zero_clipping_math_invariant() {
    const {
        assert!(PLOT_PAD_TOP_PX >= 16.0);
        assert!(PLOT_PAD_LEFT_PX >= 16.0);
        assert!(PLOT_PAD_RIGHT_PX >= 16.0);
        assert!(PLOT_PAD_BOTTOM_PX >= 6.0);
    }

    let theme = Theme::dark();
    let history = vec![
        pt(2025, 1, 10, Some(5.0), Some(4.0), Some(3.8)),
        pt(2025, 2, 10, Some(1.0), Some(2.0), Some(3.0)),
    ];
    let mut geom = CachedChartGeometry::new();
    assert!(geom.rebuild_if_needed(
        &history,
        HistoryPeriod::All,
        CalendarPolarity::HigherIsStronger,
        360.0,
        184.0,
        &theme,
    ));

    for (idx, boundary_pad) in [(0usize, PLOT_PAD_LEFT_PX), (1usize, PLOT_PAD_RIGHT_PX)] {
        let overlay = geom.build_crosshair_overlay(idx, &theme);
        let glow = overlay
            .layers
            .iter()
            .find_map(|layer| match layer {
                CanvasLayer::ActiveGlow(g) => Some(g),
                _ => None,
            })
            .expect("hover crosshair emits active glow");
        assert_eq!(glow.inner_sigma, HOVER_GLOW_INNER_SIGMA);
        assert_eq!(glow.outer_sigma, HOVER_GLOW_OUTER_SIGMA);
        let (tip, tip_radius) = match glow.shape {
            ActiveBarGlowShape::SegmentTip {
                tip, tip_radius, ..
            } => (tip, tip_radius),
            other => panic!("expected SegmentTip glow shape, got {other:?}"),
        };
        assert_eq!(tip_radius, HOVER_TIP_RADIUS_PX);
        let has_matching_disc = overlay.layers.iter().any(|layer| {
            matches!(
                layer,
                CanvasLayer::Discs(discs)
                    if discs.iter().any(|d| d.center == tip && d.radius == HOVER_TIP_RADIUS_PX)
            )
        });
        assert!(has_matching_disc);

        let d_edge = boundary_pad - tip_radius;
        assert!(d_edge >= 11.5);
        let tail_alpha = glow.outer_alpha
            * (-d_edge * d_edge / (2.0 * glow.outer_sigma * glow.outer_sigma)).exp();
        assert!(tail_alpha < 0.015);
    }

    let d_top = PLOT_PAD_TOP_PX - HOVER_TIP_RADIUS_PX;
    assert!(d_top >= 11.5);
    let top_tail = theme.palette.glow.active_tip_outer_alpha
        * (-d_top * d_top / (2.0 * HOVER_GLOW_OUTER_SIGMA * HOVER_GLOW_OUTER_SIGMA)).exp();
    assert!(top_tail < 0.015);
}

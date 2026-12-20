use kytrix_model::domains::{
    CalendarDate, CalendarHistoryPoint, CalendarMetricValue, CalendarPolarity,
};
use smol_str::SmolStr;
use ui::{
    chart::ChartLayer,
    theme::{MarketColorScheme, Theme, ThemeConfig},
};

use crate::{
    chart::{
        CachedChartGeometry, format_axis_number, period_availability, slice_history_by_period,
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
            numeric: Some(num),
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

    let has_bars = geom
        .base_content
        .layers
        .iter()
        .any(|l| matches!(l, ChartLayer::Bars(b) if b.len() == 12));
    let has_discs = geom
        .base_content
        .layers
        .iter()
        .any(|l| matches!(l, ChartLayer::Discs(d) if d.len() == 12));
    let polyline_count = geom
        .base_content
        .layers
        .iter()
        .filter(|l| matches!(l, ChartLayer::Polyline(_)))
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

use std::time::Duration;

use market_model::{
    prediction::{
        PredictionEventDetail, PredictionEventRef, PredictionLeg, PredictionLegRef,
        PredictionMarket, PredictionMarketRef, PredictionMarketStatus,
    },
    venue::{POLYMARKET_PREDICT, VenueId, VenueRoute},
};
use smol_str::SmolStr;
use ui::{
    color::Color,
    math::{LogicalPoint, px},
};
use widget_prediction_market::{
    config::{PredictionMarketTabConfig, ProbabilityScaleMode, SubPanelTab},
    math::{BookLevelF64, YRange, compute_vwap_slippage, map_prob_to_y, y_to_prob},
    scene::{PillCandidate, resolve_pill_collisions},
    store::OutcomesIndex,
    view::actions::ViewAction,
    widget::PredictionMarketWidget,
};

use crate::common::{
    MockPredictionSource, dec, make_multi_outcome_event, make_selection, mount_prediction_harness,
};

#[test]
fn regression_map_prob_to_y_and_y_to_prob_guard_nan_in_linear_modes() {
    let y_range = YRange::sanitized(0.0, 1.0);
    for mode in ProbabilityScaleMode::ALL {
        let y = map_prob_to_y(f64::NAN, mode, y_range, 0.0, 400.0);
        assert!(y.is_finite(), "map_prob_to_y(NaN, {mode:?}) = {y}");
        let p = y_to_prob(f32::NAN, mode, y_range, 0.0, 400.0);
        assert!(p.is_finite(), "y_to_prob(NaN, {mode:?}) = {p}");
        assert!((0.0..=1.0).contains(&p));
    }
}

#[test]
fn regression_overround_excludes_closed_and_resolved_markets() {
    let route = VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT);
    let ev_ref = PredictionEventRef {
        route,
        event_id: SmolStr::new_static("ev-ov-reg"),
    };
    let make_mkt = |id: &str, open: bool, status: PredictionMarketStatus, yes_p: f64| {
        let m_ref = PredictionMarketRef {
            event: ev_ref.clone(),
            market_id: SmolStr::new(id),
        };
        let yes_leg = PredictionLegRef {
            market: m_ref.clone(),
            leg_id: SmolStr::new("y"),
        };
        let no_leg = PredictionLegRef {
            market: m_ref.clone(),
            leg_id: SmolStr::new("n"),
        };
        PredictionMarket {
            market: m_ref,
            label: SmolStr::new(id),
            group_key: SmolStr::new_static("g"),
            group_label: SmolStr::new_static("G"),
            open,
            status,
            resolved_outcome: None,
            headline: false,
            volume: None,
            volume_24h: None,
            liquidity: None,
            end_time: None,
            description: None,
            condition_id: None,
            legs: vec![
                PredictionLeg {
                    leg: yes_leg.clone(),
                    label: SmolStr::new_static("Yes"),
                    probability: Some(dec(yes_p)),
                },
                PredictionLeg {
                    leg: no_leg,
                    label: SmolStr::new_static("No"),
                    probability: Some(dec(1.0 - yes_p)),
                },
            ],
            default_leg: Some(yes_leg),
        }
    };

    let all_closed = PredictionEventDetail {
        event: ev_ref.clone(),
        title: SmolStr::new_static("Closed"),
        description: None,
        resolution_source: None,
        mutually_exclusive: Some(true),
        volume: None,
        volume_24h: None,
        liquidity: None,
        end_time: None,
        markets: vec![
            make_mkt("m0", false, PredictionMarketStatus::Resolved, 1.0),
            make_mkt("m1", false, PredictionMarketStatus::Closed, 0.0),
        ],
    };
    let mut idx = OutcomesIndex::default();
    idx.rebuild_from_event(&all_closed);
    assert!(
        idx.overround(true).is_none(),
        "closed/resolved-only event must return None, got {:?}",
        idx.overround(true)
    );

    let one_open_rest_resolved = PredictionEventDetail {
        event: ev_ref.clone(),
        title: SmolStr::new_static("OneOpen"),
        description: None,
        resolution_source: None,
        mutually_exclusive: Some(true),
        volume: None,
        volume_24h: None,
        liquidity: None,
        end_time: None,
        markets: vec![
            make_mkt("m0", false, PredictionMarketStatus::Resolved, 1.0),
            make_mkt("m1", true, PredictionMarketStatus::Open, 0.45),
        ],
    };
    idx.rebuild_from_event(&one_open_rest_resolved);
    let ov_one = idx.overround(true);
    assert!(
        ov_one.is_none(),
        "mutually_exclusive event with only 1 open market must not fallback to resolved m0: {ov_one:?}"
    );
}

#[test]
fn regression_vwap_slippage_skips_zero_size_top_level() {
    let zero_top = vec![
        BookLevelF64 {
            price: 0.40,
            size: 0.0,
        },
        BookLevelF64 {
            price: 0.50,
            size: 100.0,
        },
    ];
    let res = compute_vwap_slippage(&zero_top, 50.0).expect("valid second level");
    assert!(
        (res.best_price - 0.50).abs() < 1e-9 && res.slippage_pct.abs() < 1e-9,
        "best_price must skip zero-size top level, got {res:?}"
    );
}

#[test]
fn regression_narrow_320x260_passes_ui_gates_without_axis_overlap() {
    let event = make_multi_outcome_event("ev-narrow-reg", 6);
    let source = MockPredictionSource::new(event, 60);
    let mut harness = mount_prediction_harness(
        source,
        None,
        PredictionMarketTabConfig::default(),
        Some(make_selection("ev-narrow-reg")),
        (320.0, 260.0),
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        let w = h
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&h.primary_pane)
            .unwrap();
        !w.outcomes().rows.is_empty() && !w.series().curves.is_empty()
    });
    harness.pump_frames(4, 16.6);
    harness.run_standard_ui_gates();
}

#[test]
fn regression_book_hover_projection_clears_on_sub_panel_tab_switch_or_collapse() {
    let event = make_multi_outcome_event("ev-hover-reg", 4);
    let source = MockPredictionSource::new(event, 60);
    let mut harness = mount_prediction_harness(
        source,
        None,
        PredictionMarketTabConfig::default(),
        Some(make_selection("ev-hover-reg")),
        (1280.0, 800.0),
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        let w = h
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&h.primary_pane)
            .unwrap();
        !w.book().bids.is_empty()
    });

    {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
            .unwrap();
        w.push_action(ViewAction::BookRowHover(Some((true, 0))));
        w.push_action(ViewAction::SelectSubPanelTab(SubPanelTab::Trades));
    }
    harness.pump_frames(2, 16.6);
    {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
            .unwrap();
        assert!(
            w.viewport().book_hover_price.is_none(),
            "switching away from Book tab must clear book_hover_price projection"
        );
    }
}

#[test]
fn regression_short_plot_hover_many_curves_does_not_panic() {
    let event = make_multi_outcome_event("ev-short-hover-reg", 8);
    let source = MockPredictionSource::new(event, 60);
    let mut harness = mount_prediction_harness(
        source,
        None,
        PredictionMarketTabConfig::default(),
        Some(make_selection("ev-short-hover-reg")),
        (320.0, 220.0),
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        let w = h
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&h.primary_pane)
            .unwrap();
        !w.outcomes().rows.is_empty() && w.series().curves.len() >= 6
    });
    harness.pump_frames(3, 16.6);

    for (x, y) in [(12.0, 12.0), (80.0, 24.0), (160.0, 36.0), (240.0, 42.0)] {
        {
            let w = harness
                .manager
                .stage()
                .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
                .unwrap();
            w.push_action(ViewAction::ChartPointerMove(LogicalPoint::new(
                px(x),
                px(y),
            )));
        }
        harness.pump_frames(2, 16.6);
    }

    {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
            .unwrap();
        assert!(w.viewport().hover_pos.is_some());
    }
}

#[test]
fn regression_resolve_pill_collisions_handles_nan_and_inverted_bounds() {
    let mut items = vec![
        PillCandidate {
            curve_idx: 0,
            y_raw: 20.0,
            y_placed: 20.0,
            prob: 0.6,
            color: Color::WHITE,
        },
        PillCandidate {
            curve_idx: 1,
            y_raw: f32::NAN,
            y_placed: 0.0,
            prob: 0.4,
            color: Color::WHITE,
        },
    ];
    resolve_pill_collisions(&mut items, f32::NAN, 100.0);
    resolve_pill_collisions(&mut items, 0.0, f32::NAN);
    resolve_pill_collisions(&mut items, f32::INFINITY, 100.0);
    resolve_pill_collisions(&mut items, 100.0, 10.0);
    for item in &items {
        assert!(item.y_placed.is_finite());
    }
}

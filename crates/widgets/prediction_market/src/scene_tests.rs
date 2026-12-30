use data_core::{decimal::Decimal, time::UnixMillis};
use i18n::{locale::Locale, translate::Translate};
use market_model::{
    market::OrderBookLevel,
    prediction::{
        PredictionCandle, PredictionEventRef, PredictionLeg, PredictionLegRef, PredictionMarket,
        PredictionMarketRef, PredictionMarketStatus, PredictionOracleStatus, PredictionOrderBook,
        PredictionPricePoint, PredictionSeries,
    },
    venue::{KALSHI_PREDICT, VenueId, VenueRoute},
};
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{
    canvas::CanvasLayer, controls::plot::scale::PlotRect, reactive::ReactiveRuntime, theme::Theme,
};
use widget::services::LanguageState;

use crate::{
    config::{ChartScale, CurveStyle, OddsUnit},
    distribution::detect_implied_distribution,
    scene::{
        BaseSceneOptions, CurveSampleCtx, END_PILL_HEIGHT_PX, END_PILL_MIN_GAP_PX, EndPillGeometry,
        PredictionSceneScratch, RIGHT_EDGE_SAMPLE_TOL_PX, RangeRulerAnchor, SeriesSceneInput,
        YScaleTransform, build_base_scene, build_depth_scene, build_distribution_scene,
        decimate_series_4pt_into, evaluate_hover, resolve_end_pill_positions, sample_series_at_ts,
        snap_hover_timestamp,
    },
    store::{GroupedBookSnapshot, PredictionBookEngine, SeriesBuffer},
    viewport::ChartViewport,
};

fn test_lang() -> LanguageState {
    let mut rt = ReactiveRuntime::new();
    LanguageState::new(
        &mut rt,
        Translate::new(i18n_locales::catalog::embedded(), Locale::En),
    )
}

fn test_leg(id: &str) -> PredictionLegRef {
    PredictionLegRef {
        market: PredictionMarketRef {
            event: PredictionEventRef {
                route: VenueRoute::new_static(VenueId::Kalshi, KALSHI_PREDICT),
                event_id: SmolStr::new_static("ev-scene"),
            },
            market_id: SmolStr::new(id),
        },
        leg_id: SmolStr::new_static("yes"),
    }
}

#[test]
fn decimation_caps_at_4x_width_and_preserves_extreme_spikes() {
    let n = 10_000usize;
    let mut ts = Vec::with_capacity(n);
    let mut probs = Vec::with_capacity(n);
    for i in 0..n {
        ts.push(1_700_000_000_000 + (i as i64) * 1_000);
        probs.push(0.50);
    }
    probs[3_333] = 0.99;
    probs[6_666] = 0.01;

    let mut vp = ChartViewport::default();
    vp.set_data_bounds(ts[0], ts[n - 1]);
    let plot = PlotRect::new(0.0, 0.0, 200.0, 100.0);
    let y_tr = YScaleTransform::from_data(ChartScale::ZeroToHundred, 0.0, 1.0);
    let mut out = Vec::new();
    decimate_series_4pt_into(&ts, &probs, 1.0, &vp, plot, &y_tr, &mut out);

    assert!(out.len() <= 4 * 200);
    let min_y = out.iter().map(|p| p.y.0).fold(f32::INFINITY, f32::min);
    let max_y = out.iter().map(|p| p.y.0).fold(f32::NEG_INFINITY, f32::max);
    assert!((min_y - y_tr.prob_to_y(0.99, plot)).abs() < 0.01);
    assert!((max_y - y_tr.prob_to_y(0.01, plot)).abs() < 0.01);
}

#[test]
fn end_pills_never_collide_when_six_series_converge() {
    let theme = Theme::dark();
    let mut pills: Vec<EndPillGeometry> = (0..6)
        .map(|i| EndPillGeometry {
            leg: test_leg(&format!("m{i}")),
            label: SmolStr::new(format!("S{i}")),
            value_label: SmolStr::new_static("50.0%"),
            color: theme.series_color(i),
            raw_y: 120.0,
            resolved_y: 120.0,
        })
        .collect();
    resolve_end_pill_positions(
        &mut pills,
        0.0,
        240.0,
        END_PILL_HEIGHT_PX,
        END_PILL_MIN_GAP_PX,
    );
    let stride = END_PILL_HEIGHT_PX + END_PILL_MIN_GAP_PX;
    for w in pills.windows(2) {
        assert!(w[1].resolved_y - w[0].resolved_y >= stride - 0.01);
    }
    assert!(pills.first().unwrap().resolved_y >= END_PILL_HEIGHT_PX * 0.5 - 0.01);
    assert!(pills.last().unwrap().resolved_y <= 240.0 - END_PILL_HEIGHT_PX * 0.5 + 0.01);
}

#[test]
fn base_scene_and_hover_eval_render_candles_volume_guides_dimming_and_ruler() {
    let leg = test_leg("m1");
    let mut buf = SeriesBuffer::default();
    let points: Vec<PredictionPricePoint> = (0..20)
        .map(|i| PredictionPricePoint {
            timestamp: UnixMillis::new(1_700_000_000_000 + i * 3_600_000).expect("ts"),
            probability: Decimal::new(4000 + i * 150, 4),
        })
        .collect();
    let candles: Vec<PredictionCandle> = (0..20)
        .map(|i| PredictionCandle {
            timestamp: UnixMillis::new(1_700_000_000_000 + i * 3_600_000).expect("ts"),
            open: Decimal::new(3950 + i * 150, 4),
            high: Decimal::new(4100 + i * 150, 4),
            low: Decimal::new(3900 + i * 150, 4),
            close: Decimal::new(4000 + i * 150, 4),
            volume: Decimal::new(1_000 + i * 50, 0),
            open_interest: None,
        })
        .collect();
    buf.replace_from_series(&PredictionSeries {
        leg: leg.clone(),
        points,
        candles,
    });

    let mut vp = ChartViewport::default();
    let (lo, hi) = buf.bounds_ms().expect("bounds");
    vp.set_data_bounds(lo, hi);

    let plot = PlotRect::new(8.0, 24.0, 640.0, 320.0);
    let theme = Theme::dark();
    let lang = test_lang();
    let mut scratch = PredictionSceneScratch::default();

    let input = [SeriesSceneInput {
        leg: &leg,
        label: SmolStr::new_static("Yes"),
        color_slot: 0,
        buffer: &buf,
        prob_scale: 1.0,
    }];
    let opts = BaseSceneOptions {
        scale: ChartScale::Logit,
        unit: OddsUnit::Percent,
        curve_style: CurveStyle::Step,
        show_candles: true,
        show_volume: true,
        show_area: true,
        show_midline_50: true,
        show_bid_ask_guides: true,
        bid_ask: Some((0.55, 0.57)),
        utc_offset: UtcOffset::from_hms(8, 0, 0).expect("+8"),
    };

    let base = build_base_scene(&input, &vp, plot, &opts, &theme, &lang, &mut scratch);
    assert!(!base.is_empty);
    assert!(!base.x_ticks.is_empty());
    assert!(!base.y_ticks.is_empty());
    assert_eq!(base.end_pills.len(), 1);
    let bar_layers = base
        .content
        .layers
        .iter()
        .filter(|l| matches!(l, CanvasLayer::Bars(_)))
        .count();
    assert_eq!(bar_layers, 2);

    let anchor = RangeRulerAnchor {
        ts_ms: buf.timestamps_ms[2],
        prob: f64::from(buf.probs[2]),
        x: vp.ts_to_x(buf.timestamps_ms[2], plot),
        y: base.y_transform.prob_to_y(f64::from(buf.probs[2]), plot),
    };
    let cursor_x = vp.ts_to_x(buf.timestamps_ms[12], plot);
    let hover = evaluate_hover(
        &input,
        &base,
        cursor_x,
        140.0,
        true,
        Some(anchor),
        OddsUnit::Percent,
        opts.utc_offset,
        &theme,
        &lang,
    )
    .expect("hover");
    assert!(hover.future_dimming_x.is_some());
    let ruler = hover.ruler.expect("ruler");
    assert!(ruler.delta_pp > 0.0);
    assert!(ruler.duration_ms > 0);
    assert_eq!(hover.series_values.len(), 1);
}

#[test]
fn distribution_and_depth_scenes_handle_populated_and_empty_states() {
    let theme = Theme::dark();
    let plot = PlotRect::new(8.0, 24.0, 500.0, 260.0);
    let mut scratch = PredictionSceneScratch::default();

    let empty_dist = build_distribution_scene(None, plot, &theme, &mut scratch);
    assert!(empty_dist.is_empty);
    assert!(empty_dist.x_ticks.is_empty());

    let empty_book = GroupedBookSnapshot::default();
    let empty_depth = build_depth_scene(&empty_book, plot, OddsUnit::Percent, &theme, &mut scratch);
    assert!(empty_depth.is_empty);
    assert!(empty_depth.x_ticks.is_empty());
    assert!(empty_depth.y_ticks.is_empty());

    let leg = test_leg("m1");
    let mut engine = PredictionBookEngine::new();
    engine.apply_snapshot(&PredictionOrderBook {
        leg: leg.clone(),
        tick_size: Decimal::new(1, 2),
        bids: vec![
            OrderBookLevel {
                price: Decimal::new(49, 2),
                quantity: Decimal::new(2_000, 0),
            },
            OrderBookLevel {
                price: Decimal::new(46, 2),
                quantity: Decimal::new(4_000, 0),
            },
        ],
        asks: vec![
            OrderBookLevel {
                price: Decimal::new(51, 2),
                quantity: Decimal::new(2_000, 0),
            },
            OrderBookLevel {
                price: Decimal::new(54, 2),
                quantity: Decimal::new(4_000, 0),
            },
        ],
        last_trade_price: Some(Decimal::new(50, 2)),
        timestamp: UnixMillis::new(1_000).expect("ts"),
    });
    let mut snap = GroupedBookSnapshot::default();
    engine.group_into(1, 20, Some(0.50), &mut snap);
    let depth = build_depth_scene(&snap, plot, OddsUnit::Percent, &theme, &mut scratch);
    assert!(!depth.is_empty);
    assert!(depth.mid_x.is_some());
    assert!(depth.bid_2pp_x.is_some());
    assert!(depth.ask_2pp_x.is_some());

    let make_m = |id: &str, lbl: &str, p: i64| PredictionMarket {
        market: PredictionMarketRef {
            event: leg.market.event.clone(),
            market_id: SmolStr::new(id),
        },
        label: SmolStr::new(lbl),
        group_key: SmolStr::new_static(""),
        group_label: SmolStr::new_static(""),
        status: PredictionMarketStatus::Open,
        oracle_status: PredictionOracleStatus::Active,
        resolved_outcome: None,
        headline: false,
        volume: None,
        volume_24h: None,
        liquidity: None,
        open_interest: None,
        change_24h: Some(Decimal::new(200, 4)),
        best_bid: None,
        best_ask: None,
        tick_size: None,
        close_time: None,
        end_time: None,
        description: None,
        condition_id: None,
        legs: vec![PredictionLeg {
            leg: test_leg(id),
            label: SmolStr::new_static("Yes"),
            probability: Some(Decimal::new(p, 4)),
        }],
        default_leg: Some(test_leg(id)),
    };
    let mkts = vec![
        make_m("b1", "< 2.0%", 1500),
        make_m("b2", "2.0%–3.0%", 5000),
        make_m("b3", "> 3.0%", 3500),
    ];
    let dist = detect_implied_distribution(&mkts, true).expect("dist");
    let dist_scene = build_distribution_scene(Some(&dist), plot, &theme, &mut scratch);
    assert!(!dist_scene.is_empty);
    assert!(dist_scene.has_24h_comparison);
    assert!(dist_scene.ev_marker.is_some());
    assert!(dist_scene.quantile_markers.iter().all(Option::is_some));
}

fn make_buffer(leg: &PredictionLegRef, pairs: &[(i64, i64)]) -> SeriesBuffer {
    let mut buf = SeriesBuffer::default();
    let points = pairs
        .iter()
        .map(|&(ts, bps)| PredictionPricePoint {
            timestamp: UnixMillis::new(ts).expect("ts"),
            probability: Decimal::new(bps, 4),
        })
        .collect();
    buf.replace_from_series(&PredictionSeries {
        leg: leg.clone(),
        points,
        candles: Vec::new(),
    });
    buf
}

fn hover_disc_count(content: &ui::canvas::CanvasContent) -> usize {
    content
        .layers
        .iter()
        .map(|layer| match layer {
            CanvasLayer::Discs(discs) => discs.len(),
            _ => 0,
        })
        .sum()
}

#[test]
fn hover_staggered_start_thunder_vs_rockets_omits_not_yet_started_series() {
    let day_ms: i64 = 86_400_000;
    let dec13: i64 = 1_765_584_000_000;
    let dec22 = dec13 + 9 * day_ms;
    let dec26 = dec13 + 13 * day_ms;
    let dec28 = dec13 + 15 * day_ms;
    let dec30 = dec13 + 17 * day_ms;

    let thunder_leg = test_leg("thunder");
    let rockets_leg = test_leg("rockets");
    let thunder_buf = make_buffer(
        &thunder_leg,
        &[
            (dec13, 3200),
            (dec22, 4100),
            (dec26, 4400),
            (dec28, 4600),
            (dec30, 4800),
        ],
    );
    let rockets_buf = make_buffer(&rockets_leg, &[(dec26, 5500), (dec28, 5200), (dec30, 5000)]);

    let mut vp = ChartViewport::default();
    vp.set_data_bounds(dec13, dec30);
    let plot = PlotRect::new(0.0, 0.0, 680.0, 300.0);
    let theme = Theme::dark();
    let lang = test_lang();
    let mut scratch = PredictionSceneScratch::default();
    let inputs = [
        SeriesSceneInput {
            leg: &thunder_leg,
            label: SmolStr::new_static("Thunder"),
            color_slot: 0,
            buffer: &thunder_buf,
            prob_scale: 1.0,
        },
        SeriesSceneInput {
            leg: &rockets_leg,
            label: SmolStr::new_static("Rockets"),
            color_slot: 1,
            buffer: &rockets_buf,
            prob_scale: 1.0,
        },
    ];
    let opts = BaseSceneOptions {
        scale: ChartScale::Auto,
        curve_style: CurveStyle::Linear,
        ..BaseSceneOptions::default()
    };
    let base = build_base_scene(&inputs, &vp, plot, &opts, &theme, &lang, &mut scratch);

    let hover_dec22 = evaluate_hover(
        &inputs,
        &base,
        vp.ts_to_x(dec22, plot),
        120.0,
        false,
        None,
        OddsUnit::Percent,
        UtcOffset::UTC,
        &theme,
        &lang,
    )
    .expect("hover dec22");
    assert_eq!(hover_dec22.snapped_ts_ms, dec22);
    assert_eq!(hover_dec22.series_values.len(), 1);
    assert_eq!(hover_dec22.series_values[0].leg, thunder_leg);
    assert!((hover_dec22.series_values[0].prob - 0.41).abs() < 1e-6);
    assert_eq!(hover_disc_count(&hover_dec22.hover_content), 1);

    let hover_dec26 = evaluate_hover(
        &inputs,
        &base,
        vp.ts_to_x(dec26, plot),
        120.0,
        false,
        None,
        OddsUnit::Percent,
        UtcOffset::UTC,
        &theme,
        &lang,
    )
    .expect("hover dec26");
    assert_eq!(hover_dec26.snapped_ts_ms, dec26);
    assert_eq!(hover_dec26.series_values.len(), 2);
    assert_eq!(hover_dec26.series_values[1].leg, rockets_leg);
    assert!((hover_dec26.series_values[1].prob - 0.55).abs() < 1e-6);
    assert_eq!(hover_disc_count(&hover_dec26.hover_content), 2);
}

#[test]
fn hover_staggered_early_end_and_right_edge_2px_tolerance() {
    let leg_full = test_leg("full");
    let leg_early = test_leg("early");
    let full_buf = make_buffer(
        &leg_full,
        &[
            (0, 4000),
            (500_000, 4500),
            (501_500, 4600),
            (503_500, 4700),
            (800_000, 5000),
            (1_000_000, 5200),
        ],
    );
    let early_buf = make_buffer(&leg_early, &[(0, 3000), (500_000, 6200)]);

    let mut vp = ChartViewport::default();
    vp.set_data_bounds(0, 1_000_000);
    let plot = PlotRect::new(0.0, 0.0, 1000.0, 300.0);
    let theme = Theme::dark();
    let lang = test_lang();
    let mut scratch = PredictionSceneScratch::default();
    let inputs = [
        SeriesSceneInput {
            leg: &leg_full,
            label: SmolStr::new_static("Full"),
            color_slot: 0,
            buffer: &full_buf,
            prob_scale: 1.0,
        },
        SeriesSceneInput {
            leg: &leg_early,
            label: SmolStr::new_static("Early"),
            color_slot: 1,
            buffer: &early_buf,
            prob_scale: 1.0,
        },
    ];
    let opts = BaseSceneOptions::default();
    let base = build_base_scene(&inputs, &vp, plot, &opts, &theme, &lang, &mut scratch);

    let hover_within_tol = evaluate_hover(
        &inputs,
        &base,
        vp.ts_to_x(501_500, plot),
        120.0,
        false,
        None,
        OddsUnit::Percent,
        UtcOffset::UTC,
        &theme,
        &lang,
    )
    .expect("within tol");
    assert_eq!(hover_within_tol.snapped_ts_ms, 501_500);
    assert_eq!(hover_within_tol.series_values.len(), 2);
    assert!((hover_within_tol.series_values[1].prob - 0.62).abs() < 1e-6);

    let hover_past_tol = evaluate_hover(
        &inputs,
        &base,
        vp.ts_to_x(503_500, plot),
        120.0,
        false,
        None,
        OddsUnit::Percent,
        UtcOffset::UTC,
        &theme,
        &lang,
    )
    .expect("past tol");
    assert_eq!(hover_past_tol.snapped_ts_ms, 503_500);
    assert_eq!(hover_past_tol.series_values.len(), 1);
    assert_eq!(hover_past_tol.series_values[0].leg, leg_full);

    let hover_far = evaluate_hover(
        &inputs,
        &base,
        vp.ts_to_x(800_000, plot),
        120.0,
        false,
        None,
        OddsUnit::Percent,
        UtcOffset::UTC,
        &theme,
        &lang,
    )
    .expect("far right");
    assert_eq!(hover_far.series_values.len(), 1);
    assert_eq!(hover_far.series_values[0].leg, leg_full);

    let ctx = CurveSampleCtx {
        viewport: &vp,
        plot,
        y_transform: &base.y_transform,
        curve_style: CurveStyle::Linear,
    };
    assert!(
        sample_series_at_ts(
            &early_buf.timestamps_ms,
            &early_buf.probs,
            1.0,
            500_000 + (RIGHT_EDGE_SAMPLE_TOL_PX as i64) * 1_000,
            ctx,
        )
        .is_some()
    );
    assert!(
        sample_series_at_ts(
            &early_buf.timestamps_ms,
            &early_buf.probs,
            1.0,
            503_500,
            ctx
        )
        .is_none()
    );
}

#[test]
fn hover_on_curve_linear_interp_and_step_hold_linear_and_logit() {
    let leg_dense = test_leg("dense");
    let leg_sparse = test_leg("sparse");
    let t0 = 1_000_000i64;
    let t_mid = 1_300_000i64;
    let t1 = 2_000_000i64;
    let dense_buf = make_buffer(&leg_dense, &[(t0, 5000), (t_mid, 5100), (t1, 5200)]);
    let sparse_buf = make_buffer(&leg_sparse, &[(t0, 2000), (t1, 8000)]);

    let mut vp = ChartViewport::default();
    vp.set_data_bounds(t0, t1);
    let plot = PlotRect::new(10.0, 20.0, 500.0, 300.0);
    let theme = Theme::dark();
    let lang = test_lang();
    let mut scratch = PredictionSceneScratch::default();
    let inputs = [
        SeriesSceneInput {
            leg: &leg_dense,
            label: SmolStr::new_static("Dense"),
            color_slot: 0,
            buffer: &dense_buf,
            prob_scale: 1.0,
        },
        SeriesSceneInput {
            leg: &leg_sparse,
            label: SmolStr::new_static("Sparse"),
            color_slot: 1,
            buffer: &sparse_buf,
            prob_scale: 1.0,
        },
    ];

    let linear_opts = BaseSceneOptions {
        scale: ChartScale::ZeroToHundred,
        curve_style: CurveStyle::Linear,
        ..BaseSceneOptions::default()
    };
    let linear_base = build_base_scene(
        &inputs,
        &vp,
        plot,
        &linear_opts,
        &theme,
        &lang,
        &mut scratch,
    );
    let linear_hover = evaluate_hover(
        &inputs,
        &linear_base,
        vp.ts_to_x(t_mid, plot),
        100.0,
        false,
        None,
        OddsUnit::Percent,
        UtcOffset::UTC,
        &theme,
        &lang,
    )
    .expect("linear hover");
    let expected_linear_p = 0.20 + 0.30 * (0.80 - 0.20);
    let expected_linear_y = linear_base.y_transform.prob_to_y(expected_linear_p, plot);
    let s_lin = &linear_hover.series_values[1];
    assert!((s_lin.prob - expected_linear_p).abs() < 1e-6);
    assert!((s_lin.point_y - expected_linear_y).abs() < 0.05);

    let logit_opts = BaseSceneOptions {
        scale: ChartScale::Logit,
        curve_style: CurveStyle::Linear,
        ..BaseSceneOptions::default()
    };
    let logit_base = build_base_scene(&inputs, &vp, plot, &logit_opts, &theme, &lang, &mut scratch);
    let logit_hover = evaluate_hover(
        &inputs,
        &logit_base,
        vp.ts_to_x(t_mid, plot),
        100.0,
        false,
        None,
        OddsUnit::Percent,
        UtcOffset::UTC,
        &theme,
        &lang,
    )
    .expect("logit hover");
    let y0_logit = logit_base.y_transform.prob_to_y(0.20, plot);
    let y1_logit = logit_base.y_transform.prob_to_y(0.80, plot);
    let expected_screen_y = y0_logit + 0.30 * (y1_logit - y0_logit);
    let s_log = &logit_hover.series_values[1];
    assert!((s_log.point_y - expected_screen_y).abs() < 0.05);
    assert!((logit_base.y_transform.prob_to_y(s_log.prob, plot) - s_log.point_y).abs() < 0.05);

    for scale in [ChartScale::ZeroToHundred, ChartScale::Logit] {
        let step_opts = BaseSceneOptions {
            scale,
            curve_style: CurveStyle::Step,
            ..BaseSceneOptions::default()
        };
        let step_base =
            build_base_scene(&inputs, &vp, plot, &step_opts, &theme, &lang, &mut scratch);
        let step_hover = evaluate_hover(
            &inputs,
            &step_base,
            vp.ts_to_x(t_mid, plot),
            100.0,
            false,
            None,
            OddsUnit::Percent,
            UtcOffset::UTC,
            &theme,
            &lang,
        )
        .expect("step hover");
        let s_step = &step_hover.series_values[1];
        assert!((s_step.prob - 0.20).abs() < 1e-6);
        assert!((s_step.point_y - step_base.y_transform.prob_to_y(0.20, plot)).abs() < 0.05);
    }
}

#[test]
fn hover_all_series_out_of_range_returns_none() {
    let leg = test_leg("late");
    let buf = make_buffer(&leg, &[(400_000, 4500), (600_000, 5500)]);

    let mut vp = ChartViewport::default();
    vp.set_data_bounds(0, 1_000_000);
    let plot = PlotRect::new(0.0, 0.0, 1000.0, 300.0);
    let theme = Theme::dark();
    let lang = test_lang();
    let mut scratch = PredictionSceneScratch::default();
    let inputs = [SeriesSceneInput {
        leg: &leg,
        label: SmolStr::new_static("Late"),
        color_slot: 0,
        buffer: &buf,
        prob_scale: 1.0,
    }];
    let base = build_base_scene(
        &inputs,
        &vp,
        plot,
        &BaseSceneOptions::default(),
        &theme,
        &lang,
        &mut scratch,
    );

    let ctx = CurveSampleCtx {
        viewport: &vp,
        plot,
        y_transform: &base.y_transform,
        curve_style: base.curve_style,
    };
    assert!(sample_series_at_ts(&buf.timestamps_ms, &buf.probs, 1.0, 100_000, ctx).is_none());
    assert!(sample_series_at_ts(&buf.timestamps_ms, &buf.probs, 1.0, 900_000, ctx).is_none());

    for ts in [100_000i64, 900_000i64] {
        let hover = evaluate_hover(
            &inputs,
            &base,
            vp.ts_to_x(ts, plot),
            140.0,
            false,
            None,
            OddsUnit::Percent,
            UtcOffset::UTC,
            &theme,
            &lang,
        )
        .expect("hover in uncovered gap");
        assert!(hover.series_values.is_empty());
        assert_eq!(hover_disc_count(&hover.hover_content), 0);
        assert!((hover.snapped_x - vp.ts_to_x(ts, plot)).abs() < 0.5);
    }

    assert!(
        evaluate_hover(
            &inputs,
            &base,
            f32::NAN,
            140.0,
            false,
            None,
            OddsUnit::Percent,
            UtcOffset::UTC,
            &theme,
            &lang,
        )
        .is_none()
    );
}

#[test]
fn bounded_snap_helper_parity_with_evaluate_hover() {
    let leg_a = test_leg("a");
    let leg_b = test_leg("b");
    let buf_a = make_buffer(&leg_a, &[(100_000, 3000), (900_000, 7000)]);
    let buf_b = make_buffer(&leg_b, &[(300_000, 4000), (500_000, 5000), (700_000, 6000)]);

    let mut vp = ChartViewport::default();
    vp.set_data_bounds(0, 1_000_000);
    let plot = PlotRect::new(20.0, 10.0, 800.0, 260.0);
    let theme = Theme::dark();
    let lang = test_lang();
    let mut scratch = PredictionSceneScratch::default();
    let inputs = [
        SeriesSceneInput {
            leg: &leg_a,
            label: SmolStr::new_static("A"),
            color_slot: 0,
            buffer: &buf_a,
            prob_scale: 1.0,
        },
        SeriesSceneInput {
            leg: &leg_b,
            label: SmolStr::new_static("B"),
            color_slot: 1,
            buffer: &buf_b,
            prob_scale: 1.0,
        },
    ];
    let base = build_base_scene(
        &inputs,
        &vp,
        plot,
        &BaseSceneOptions::default(),
        &theme,
        &lang,
        &mut scratch,
    );

    for step in 0..=24 {
        let cx = plot.x + plot.width * (step as f32 / 24.0);
        let snapped_helper = snap_hover_timestamp(
            inputs.iter().map(|i| i.buffer.timestamps_ms.as_slice()),
            &base.viewport,
            base.plot,
            cx,
        );
        let snapped_eval = evaluate_hover(
            &inputs,
            &base,
            cx,
            100.0,
            false,
            None,
            OddsUnit::Percent,
            UtcOffset::UTC,
            &theme,
            &lang,
        )
        .map(|h| h.snapped_ts_ms);
        assert_eq!(snapped_helper, snapped_eval);
    }

    let mut zoomed_vp = vp;
    zoomed_vp.x_min_ms = 350_000.0;
    zoomed_vp.x_max_ms = 450_000.0;
    zoomed_vp.is_following_latest = false;
    let zoomed_base = build_base_scene(
        &inputs,
        &zoomed_vp,
        plot,
        &BaseSceneOptions::default(),
        &theme,
        &lang,
        &mut scratch,
    );
    let mid_x = plot.x + plot.width * 0.5;
    let snapped_gap = snap_hover_timestamp(
        inputs.iter().map(|i| i.buffer.timestamps_ms.as_slice()),
        &zoomed_base.viewport,
        zoomed_base.plot,
        mid_x,
    )
    .expect("snapped in zoomed gap");
    assert!((350_000..=450_000).contains(&snapped_gap));
    assert_eq!(
        Some(snapped_gap),
        evaluate_hover(
            &inputs,
            &zoomed_base,
            mid_x,
            100.0,
            false,
            None,
            OddsUnit::Percent,
            UtcOffset::UTC,
            &theme,
            &lang,
        )
        .map(|h| h.snapped_ts_ms)
    );
}

#[test]
fn zoom_viewport_clipping_eliminates_offscreen_one_point_leak_and_keeps_spanner() {
    let leg_left = test_leg("left");
    let leg_right = test_leg("right");
    let leg_span = test_leg("span");
    let buf_left = make_buffer(&leg_left, &[(1_000, 200), (2_000, 200)]);
    let buf_right = make_buffer(&leg_right, &[(8_000, 9800), (9_000, 9800)]);
    let buf_span = make_buffer(&leg_span, &[(1_000, 4000), (9_000, 6000)]);

    let mut vp = ChartViewport::default();
    vp.set_data_bounds(1_000, 9_000);
    vp.x_min_ms = 4_000.0;
    vp.x_max_ms = 6_000.0;
    vp.is_following_latest = false;

    let plot = PlotRect::new(0.0, 0.0, 400.0, 200.0);
    let y_tr = YScaleTransform::from_data(ChartScale::ZeroToHundred, 0.0, 1.0);
    let mut pts = Vec::new();

    decimate_series_4pt_into(
        &buf_left.timestamps_ms,
        &buf_left.probs,
        1.0,
        &vp,
        plot,
        &y_tr,
        &mut pts,
    );
    assert!(pts.is_empty());

    decimate_series_4pt_into(
        &buf_right.timestamps_ms,
        &buf_right.probs,
        1.0,
        &vp,
        plot,
        &y_tr,
        &mut pts,
    );
    assert!(pts.is_empty());

    decimate_series_4pt_into(
        &buf_span.timestamps_ms,
        &buf_span.probs,
        1.0,
        &vp,
        plot,
        &y_tr,
        &mut pts,
    );
    assert_eq!(pts.len(), 2);

    let theme = Theme::dark();
    let lang = test_lang();
    let mut scratch = PredictionSceneScratch::default();
    let inputs = [
        SeriesSceneInput {
            leg: &leg_left,
            label: SmolStr::new_static("Left"),
            color_slot: 0,
            buffer: &buf_left,
            prob_scale: 1.0,
        },
        SeriesSceneInput {
            leg: &leg_right,
            label: SmolStr::new_static("Right"),
            color_slot: 1,
            buffer: &buf_right,
            prob_scale: 1.0,
        },
        SeriesSceneInput {
            leg: &leg_span,
            label: SmolStr::new_static("Span"),
            color_slot: 2,
            buffer: &buf_span,
            prob_scale: 1.0,
        },
    ];

    let base_auto = build_base_scene(
        &inputs,
        &vp,
        plot,
        &BaseSceneOptions {
            scale: ChartScale::Auto,
            curve_style: CurveStyle::Linear,
            ..BaseSceneOptions::default()
        },
        &theme,
        &lang,
        &mut scratch,
    );
    assert!(!base_auto.is_empty);
    assert!(base_auto.y_transform.lo > 0.25);
    assert!(base_auto.y_transform.hi < 0.75);
    assert_eq!(base_auto.end_pills.len(), 1);
    assert_eq!(base_auto.end_pills[0].leg, leg_span);
    assert_eq!(base_auto.end_pills[0].value_label, "52.5%");
    assert_eq!(hover_disc_count(&base_auto.content), 0);

    let base_logit = build_base_scene(
        &inputs,
        &vp,
        plot,
        &BaseSceneOptions {
            scale: ChartScale::Logit,
            curve_style: CurveStyle::Linear,
            ..BaseSceneOptions::default()
        },
        &theme,
        &lang,
        &mut scratch,
    );
    assert!(!base_logit.is_empty);
    assert_eq!(base_logit.end_pills.len(), 1);
    assert_eq!(base_logit.end_pills[0].leg, leg_span);
    let expected_edge = sample_series_at_ts(
        &buf_span.timestamps_ms,
        &buf_span.probs,
        1.0,
        6_000,
        CurveSampleCtx {
            viewport: &vp,
            plot,
            y_transform: &base_logit.y_transform,
            curve_style: CurveStyle::Linear,
        },
    )
    .expect("logit edge sample");
    assert!((base_logit.end_pills[0].raw_y - expected_edge.point_y).abs() < 0.05);

    let only_offscreen = [SeriesSceneInput {
        leg: &leg_left,
        label: SmolStr::new_static("Left"),
        color_slot: 0,
        buffer: &buf_left,
        prob_scale: 1.0,
    }];
    let zoomed_empty_window = build_base_scene(
        &only_offscreen,
        &vp,
        plot,
        &BaseSceneOptions::default(),
        &theme,
        &lang,
        &mut scratch,
    );
    assert!(!zoomed_empty_window.is_empty);
    assert!(zoomed_empty_window.end_pills.is_empty());
}

#[test]
fn single_point_series_decimation_matches_ts_to_x_center() {
    let leg = test_leg("single");
    let ts = 1_700_000_000_000i64;
    let buf = make_buffer(&leg, &[(ts, 6300)]);
    let mut vp = ChartViewport::default();
    vp.set_data_bounds(ts, ts);
    let plot = PlotRect::new(12.0, 20.0, 400.0, 200.0);
    let y_tr = YScaleTransform::from_data(ChartScale::ZeroToHundred, 0.0, 1.0);
    let mut out = Vec::new();

    decimate_series_4pt_into(
        &buf.timestamps_ms,
        &buf.probs,
        1.0,
        &vp,
        plot,
        &y_tr,
        &mut out,
    );
    assert_eq!(out.len(), 1);
    let expected_x = plot.x + plot.width * 0.5;
    assert!((out[0].x.0 - expected_x).abs() < 1e-4);
    assert!((vp.ts_to_x(ts, plot) - expected_x).abs() < 1e-4);

    let theme = Theme::dark();
    let lang = test_lang();
    let mut scratch = PredictionSceneScratch::default();
    let inputs = [SeriesSceneInput {
        leg: &leg,
        label: SmolStr::new_static("Single"),
        color_slot: 0,
        buffer: &buf,
        prob_scale: 1.0,
    }];
    let base = build_base_scene(
        &inputs,
        &vp,
        plot,
        &BaseSceneOptions::default(),
        &theme,
        &lang,
        &mut scratch,
    );
    assert!(!base.is_empty);
    assert_eq!(base.end_pills.len(), 1);
    assert_eq!(base.end_pills[0].value_label, "63.0%");
    assert_eq!(hover_disc_count(&base.content), 1);

    let hover = evaluate_hover(
        &inputs,
        &base,
        expected_x,
        100.0,
        false,
        None,
        OddsUnit::Percent,
        UtcOffset::UTC,
        &theme,
        &lang,
    )
    .expect("single point hover");
    assert_eq!(hover.snapped_ts_ms, ts);
    assert!((hover.snapped_x - expected_x).abs() < 1e-4);
    assert_eq!(hover.series_values.len(), 1);
    assert!((hover.series_values[0].prob - 0.63).abs() < 1e-6);
}

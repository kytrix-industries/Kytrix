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
    chart::ChartLayer, finance::plot_frame::PlotRect, reactive::ReactiveRuntime, theme::Theme,
};
use widget::services::LanguageState;

use crate::{
    config::{ChartScale, CurveStyle, OddsUnit},
    distribution::detect_implied_distribution,
    scene::{
        BaseSceneOptions, END_PILL_HEIGHT_PX, END_PILL_MIN_GAP_PX, EndPillGeometry,
        PredictionSceneScratch, RangeRulerAnchor, SeriesSceneInput, YScaleTransform,
        build_base_scene, build_depth_scene, build_distribution_scene, decimate_series_4pt_into,
        evaluate_hover, resolve_end_pill_positions,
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
        .filter(|l| matches!(l, ChartLayer::Bars(_)))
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

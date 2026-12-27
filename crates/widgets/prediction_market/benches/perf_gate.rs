use std::hint::black_box;

use data_core::{decimal::Decimal, time::UnixMillis};
use market_model::{
    market::OrderBookLevel,
    prediction::{
        PredictionEventRef, PredictionLegRef, PredictionMarketRef, PredictionOrderBook,
        PredictionPricePoint, PredictionRange, PredictionSeries,
    },
    venue::{POLYMARKET_PREDICT, VenueId, VenueRoute},
};
use smol_str::SmolStr;
use ui::{finance::plot_frame::PlotRect, perf::PerfSuite, reactive::ReactiveRuntime, theme::Theme};
use widget::services::LanguageState;
use widget_prediction_market::{
    scene::{BaseSceneOptions, PredictionSceneScratch, SeriesSceneInput, build_base_scene},
    store::{GroupedBookSnapshot, PredictionBookEngine, SeriesBuffer},
    viewport::ChartViewport,
};

fn main() {
    PerfSuite::spin_warmup_cpu();

    let route = VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT);
    let ev = PredictionEventRef {
        route,
        event_id: SmolStr::new_static("ev-bench"),
    };
    let mkt = PredictionMarketRef {
        event: ev,
        market_id: SmolStr::new_static("m-1"),
    };
    let leg = PredictionLegRef {
        market: mkt,
        leg_id: SmolStr::new_static("yes"),
    };

    let points: Vec<PredictionPricePoint> = (0..4_000)
        .map(|i| PredictionPricePoint {
            timestamp: UnixMillis::new(1_700_000_000_000 + i * 60_000).expect("ts"),
            probability: Decimal::new(3500 + ((i * 37) % 3000), 4),
        })
        .collect();
    let mut buf = SeriesBuffer::default();
    buf.replace_from_series(&PredictionSeries {
        leg: leg.clone(),
        points,
        candles: Vec::new(),
    });
    let mut vp = ChartViewport::default();
    let (lo, hi) = buf.bounds_ms().expect("bounds");
    vp.set_data_bounds(lo, hi);

    let plot = PlotRect::new(8.0, 24.0, 720.0, 360.0);
    let opts = BaseSceneOptions::default();
    let theme = Theme::dark();
    let mut rt = ReactiveRuntime::new();
    let lang = LanguageState::new(
        &mut rt,
        i18n::translate::Translate::new(
            i18n_locales::catalog::embedded(),
            i18n::locale::Locale::En,
        ),
    );
    let mut scratch = PredictionSceneScratch::default();

    let mut book = PredictionBookEngine::new();
    let asks: Vec<OrderBookLevel> = (0..200)
        .map(|i| OrderBookLevel {
            price: Decimal::new(501 + i, 3),
            quantity: Decimal::new(500 + i * 10, 0),
        })
        .collect();
    let bids: Vec<OrderBookLevel> = (0..200)
        .map(|i| OrderBookLevel {
            price: Decimal::new(499 - i, 3),
            quantity: Decimal::new(500 + i * 10, 0),
        })
        .collect();
    book.apply_snapshot(&PredictionOrderBook {
        leg: leg.clone(),
        tick_size: Decimal::new(1, 3),
        bids,
        asks,
        last_trade_price: Some(Decimal::new(500, 3)),
        timestamp: UnixMillis::new(1_700_000_000_000).expect("ts"),
    });
    let mut snap = GroupedBookSnapshot::default();

    let mut suite = PerfSuite::new("cpu");
    suite.measure_batched_us("pm_core_base_scene_4k_us", 10, 41, 400.0, || {
        let input = [SeriesSceneInput {
            leg: &leg,
            label: SmolStr::new_static("Yes"),
            color_slot: 0,
            buffer: &buf,
            prob_scale: 1.0,
        }];
        let scene = build_base_scene(&input, &vp, plot, &opts, &theme, &lang, &mut scratch);
        black_box(scene.content.layers.len());
    });
    suite.measure_batched_us("pm_core_book_group_200_us", 20, 101, 150.0, || {
        book.group_into(1, 24, Some(0.5), &mut snap);
        black_box((snap.asks.len(), snap.bids.len(), PredictionRange::All));
    });
    suite.finish();
}

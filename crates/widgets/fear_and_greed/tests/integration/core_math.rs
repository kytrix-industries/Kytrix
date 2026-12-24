use data_core::time::UnixMillis;
use i18n::{locale::Locale, translate::Translate};
use kytrix_model::domains::{CalendarDate, CnnIndicatorKind};
use market_model::{
    instrument::ListingKey,
    market::Candle,
    venue::{BINANCE_SPOT, VenueId, VenueRoute},
};
use rust_decimal::Decimal;
use smol_str::SmolStr;
use ui::{math::px, reactive::ReactiveRuntime, theme::Theme};
use widget::services::LanguageState;
use widget_fear_and_greed::{
    analytics::{
        AlignedPriceSeries, CnnFactorStore, DualMarketAnalytics, MS_PER_DAY, MarketSeriesStore,
    },
    config::{SentimentMarket, SentimentRangePreset},
    model::{CnnIndicatorData, CnnIndicatorPointData, HistoryPoint},
    scene::{
        SentimentSceneScratch, build_decimated_primary_points, build_factor_base_scene,
        build_factor_sparkline, build_overview_base_scene, evaluate_factor_hover,
        evaluate_overview_hover, make_plot_rect,
    },
    viewport::SentimentViewport,
};

fn test_lang(locale: Locale) -> (ReactiveRuntime, LanguageState) {
    let mut rt = ReactiveRuntime::new();
    let lang = LanguageState::new(
        &mut rt,
        Translate::new(i18n_locales::catalog::embedded(), locale),
    );
    (rt, lang)
}

fn date_from_day(day: i32) -> CalendarDate {
    let base = time::Date::from_ordinal_date(1970, 1).expect("epoch");
    let d = base + time::Duration::days(i64::from(day));
    CalendarDate {
        year: d.year() as i16,
        month: u8::from(d.month()),
        day: d.day(),
    }
}

fn build_large_store(market: SentimentMarket, len: usize, start_day: i32) -> MarketSeriesStore {
    let history: Vec<HistoryPoint> = (0..len)
        .map(|i| {
            let score_bps = if i == len / 3 {
                200
            } else if i == (2 * len) / 3 {
                9700
            } else {
                ((i * 173 + 1500) % 8000 + 1000) as u16
            };
            HistoryPoint {
                date: date_from_day(start_day + i as i32),
                score_bps,
            }
        })
        .collect();
    let current = history.last().map_or(5000, |p| p.score_bps);
    MarketSeriesStore::build(market, current, 1_790_000_000_000, &history)
}

#[test]
fn decimation_preserves_extremes_and_dual_axis_scenes_build_cleanly() {
    let crypto = build_large_store(SentimentMarket::Crypto, 2000, 19_000);
    let us = build_large_store(SentimentMarket::UsStocks, 1500, 19_500);
    let dual = DualMarketAnalytics::from_stores(Some(crypto.clone()), Some(us), Default::default());

    let mut vp = SentimentViewport::default();
    vp.apply_range_preset(SentimentRangePreset::All, &crypto.epoch_days);

    let plot = make_plot_rect(320.0, 220.0);
    let proj = vp.projection(plot.x, plot.width);
    let (vis_start, vis_end) = proj.visible_slice_bounds();
    let mut decimated = Vec::new();
    let (min_idx, max_idx) =
        build_decimated_primary_points(&crypto, &proj, plot, vis_start, vis_end, &mut decimated);

    assert!(decimated.len() < crypto.len());
    assert!(decimated.len() >= 100);
    assert!(decimated.iter().any(|(idx, _, _, _)| Some(*idx) == min_idx));
    assert!(decimated.iter().any(|(idx, _, _, _)| Some(*idx) == max_idx));
    for w in decimated.windows(2) {
        assert!(w[0].0 < w[1].0);
    }

    let btc = ListingKey::new(
        VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
        "BTCUSDT",
    );
    let candles: Vec<Candle> = crypto
        .epoch_days
        .iter()
        .enumerate()
        .map(|(i, &day)| {
            let price = 30_000 + ((i as i64) * 35);
            Candle {
                open_time: UnixMillis::new(i64::from(day) * MS_PER_DAY).expect("ts"),
                open: Decimal::new(price, 0),
                high: Decimal::new(price + 500, 0),
                low: Decimal::new(price - 500, 0),
                close: Decimal::new(price, 0),
                volume: Decimal::ONE,
                quote_volume: Decimal::ZERO,
                is_closed: true,
            }
        })
        .collect();
    let aligned = AlignedPriceSeries::align_candles(
        SentimentMarket::Crypto,
        btc,
        SmolStr::new_static("BTCUSDT"),
        &crypto.epoch_days,
        &candles,
    );
    assert_eq!(aligned.valid_count, 2000);

    let theme = Theme::dark();
    let (_rt, lang) = test_lang(Locale::En);
    let mut scratch = SentimentSceneScratch::default();

    let linear_scene = build_overview_base_scene(
        &crypto,
        &dual,
        Some(&aligned),
        &vp,
        640.0,
        360.0,
        true,
        true,
        true,
        true,
        true,
        false,
        &theme,
        &lang,
        &mut scratch,
    );
    assert!(!linear_scene.content.layers.is_empty());
    assert!(!linear_scene.right_axis.ticks.is_empty());
    assert!(linear_scene.left_axis.is_some());
    assert!(linear_scene.latest_left_badge.is_some());
    assert!(linear_scene.latest_right_badge.is_some());
    assert!(
        linear_scene
            .price_bounds
            .is_some_and(|(_, _, is_log)| !is_log)
    );

    let log_scene = build_overview_base_scene(
        &crypto,
        &dual,
        Some(&aligned),
        &vp,
        640.0,
        360.0,
        false,
        false,
        true,
        false,
        true,
        true,
        &theme,
        &lang,
        &mut scratch,
    );
    assert!(log_scene.price_bounds.is_some_and(|(_, _, is_log)| is_log));
    assert!(!log_scene.right_axis.ticks.is_empty());
    assert!(log_scene.left_axis.is_some());

    let mid_x = linear_scene.plot.x + linear_scene.plot.width * 0.5;
    let mid_y = linear_scene.plot.y + linear_scene.plot.height * 0.5;
    let hover = evaluate_overview_hover(
        &crypto,
        &dual,
        Some(&aligned),
        &linear_scene,
        mid_x,
        mid_y,
        &theme,
    )
    .expect("hover inside plot");
    assert!(hover.left_pill.is_some());
    assert!(!hover.right_pill.1.is_empty());
    assert!(hover.payload.comparison_score_bps.is_some());
    assert!(hover.payload.price_value.is_some());

    assert!(
        evaluate_overview_hover(
            &crypto,
            &dual,
            Some(&aligned),
            &linear_scene,
            -10.0,
            mid_y,
            &theme
        )
        .is_none()
    );
}

#[test]
fn factor_detail_scene_hover_and_sparkline_include_reference_ma() {
    let theme = Theme::dark();
    let (_rt, lang) = test_lang(Locale::En);
    let mut scratch = SentimentSceneScratch::default();

    for (kind, has_ref) in [
        (CnnIndicatorKind::MarketMomentumSp500, true),
        (CnnIndicatorKind::MarketVolatilityVix, true),
        (CnnIndicatorKind::PutCallOptions, false),
    ] {
        let history: Vec<CnnIndicatorPointData> = (0..260)
            .map(|i| CnnIndicatorPointData {
                date: date_from_day(20_200 + i),
                value: 100.0 + f64::from(i) * 0.5,
                reference: has_ref.then_some(95.0 + f64::from(i) * 0.45),
            })
            .collect();
        let store = CnnFactorStore::from_data(&CnnIndicatorData {
            kind,
            current_score_bps: 6400,
            latest_value: history.last().map(|p| p.value),
            history,
            updated_at_ms: 1_790_000_000_000,
        });

        let scene = build_factor_base_scene(&store, 560.0, 320.0, &theme, &lang, &mut scratch);
        assert!(!scene.content.layers.is_empty());
        assert!(!scene.right_axis.ticks.is_empty());
        assert!(scene.latest_right_badge.is_some());

        let hover = evaluate_factor_hover(
            &store,
            &scene,
            scene.plot.x + scene.plot.width * 0.6,
            scene.plot.y + scene.plot.height * 0.5,
            &theme,
        )
        .expect("factor hover");
        assert_eq!(hover.payload.reference_label.is_some(), has_ref);
        assert_eq!(hover.payload.delta_label.is_some(), has_ref);

        let spark = build_factor_sparkline(&store, 72.0, 26.0, &theme);
        assert!(!spark.layers.is_empty());
        let empty_spark = build_factor_sparkline(
            &CnnFactorStore::from_data(&CnnIndicatorData {
                kind,
                current_score_bps: 5000,
                latest_value: None,
                history: vec![],
                updated_at_ms: 1_790_000_000_000,
            }),
            px(72.0).value(),
            px(26.0).value(),
            &theme,
        );
        assert!(empty_spark.layers.is_empty());
    }
}

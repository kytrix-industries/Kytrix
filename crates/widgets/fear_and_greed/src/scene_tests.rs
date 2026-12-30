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
use ui::{
    canvas::{CanvasContent, CanvasLayer},
    controls::plot::scale::PlotRect,
    reactive::ReactiveRuntime,
    theme::Theme,
};
use widget::services::LanguageState;

use crate::{
    analytics::{
        AlignedPriceSeries, CnnFactorStore, DualMarketAnalytics, MS_PER_DAY, MarketSeriesStore,
    },
    config::{SentimentMarket, SentimentRangePreset},
    model::{CnnIndicatorData, CnnIndicatorPointData, HistoryPoint},
    scene::*,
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

fn make_store(market: SentimentMarket, len: usize, start_day: i32) -> MarketSeriesStore {
    let history: Vec<HistoryPoint> = (0..len)
        .map(|i| HistoryPoint {
            date: date_from_day(start_day + i as i32),
            score_bps: ((i * 211 + 2200) % 7000 + 1500) as u16,
        })
        .collect();
    let current = history.last().map_or(5000, |p| p.score_bps);
    MarketSeriesStore::build(market, current, 1_790_000_000_000, &history)
}

fn make_aligned_price(store: &MarketSeriesStore) -> AlignedPriceSeries {
    let btc = ListingKey::new(
        VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
        "BTC/USDT",
    );
    let candles: Vec<Candle> = store
        .epoch_days
        .iter()
        .enumerate()
        .map(|(i, &day)| {
            let price = 40_000 + (i as i64) * 120;
            Candle {
                open_time: UnixMillis::new(i64::from(day) * MS_PER_DAY).expect("ts"),
                open: Decimal::new(price, 0),
                high: Decimal::new(price + 200, 0),
                low: Decimal::new(price - 200, 0),
                close: Decimal::new(price, 0),
                volume: Decimal::ONE,
                quote_volume: Decimal::ZERO,
                is_closed: true,
            }
        })
        .collect();
    AlignedPriceSeries::align_candles(
        store.market,
        btc,
        SmolStr::new_static("BTC/USDT"),
        &store.epoch_days,
        &candles,
    )
}

fn count_polylines(content: &CanvasContent) -> usize {
    content
        .layers
        .iter()
        .filter(|l| matches!(l, CanvasLayer::Polyline(_)))
        .count()
}

fn count_discs(content: &CanvasContent) -> usize {
    content
        .layers
        .iter()
        .map(|l| match l {
            CanvasLayer::Discs(d) => d.len(),
            _ => 0,
        })
        .sum()
}

#[test]
fn plot_rect_and_math_guards() {
    let plot = make_plot_rect(400.0, 200.0);
    assert_eq!(plot.x, PLOT_PAD_LEFT);
    assert_eq!(plot.y, HUD_TOP_CLEARANCE_PX);
    assert_eq!(plot.width, 400.0 - PLOT_PAD_LEFT - PLOT_PAD_RIGHT);
    assert_eq!(plot.height, 200.0 - HUD_TOP_CLEARANCE_PX - PLOT_PAD_BOTTOM);

    let tiny = make_plot_rect(10.0, 10.0);
    assert_eq!(tiny.width, 24.0);
    assert_eq!(tiny.height, 24.0);

    assert_eq!(y_to_score(f32::NAN, plot), 0.0);
    assert_eq!(y_to_score(100.0, PlotRect::new(0.0, 0.0, 100.0, 0.0)), 50.0);
    assert!(score_to_y(f64::NAN, plot).is_finite());
}

#[test]
fn overview_axis_flip_legend_and_no_extrema_discs() {
    let crypto = make_store(SentimentMarket::Crypto, 90, 20_400);
    let us = make_store(SentimentMarket::UsStocks, 90, 20_400);
    let dual = DualMarketAnalytics::from_stores(Some(crypto.clone()), Some(us), Default::default());
    let aligned = make_aligned_price(&crypto);

    let mut vp = SentimentViewport::default();
    vp.apply_range_preset(SentimentRangePreset::All, &crypto.epoch_days);

    let theme = Theme::dark();
    let (_rt_en, lang_en) = test_lang(Locale::En);
    let mut scratch = SentimentSceneScratch::default();

    let base_no_price = build_overview_base_scene(
        &crypto,
        &dual,
        Some(&aligned),
        &vp,
        600.0,
        320.0,
        true,
        false,
        false,
        false,
        false,
        false,
        &theme,
        &lang_en,
        &mut scratch,
    );
    assert_eq!(base_no_price.right_axis.ticks.len(), 6);
    assert_eq!(base_no_price.right_axis.ticks[0].label, "100");
    assert_eq!(base_no_price.right_axis.ticks[5].label, "0");
    for pair in base_no_price.right_axis.ticks.windows(2) {
        assert!(pair[0].y <= pair[1].y);
    }
    assert!(base_no_price.left_axis.is_none());
    assert!(base_no_price.latest_right_badge.is_some());
    assert!(base_no_price.latest_left_badge.is_none());
    assert_eq!(base_no_price.legend.as_slice().len(), 1);
    assert_eq!(base_no_price.legend.as_slice()[0].label, "Crypto FGI");
    assert!(!base_no_price.legend.as_slice()[0].dashed);
    assert_eq!(count_discs(&base_no_price.content), 1);

    let (_rt_zh, lang_zh) = test_lang(Locale::ZhCn);
    vp.focused_idx = Some(10);
    let base_all = build_overview_base_scene(
        &crypto,
        &dual,
        Some(&aligned),
        &vp,
        600.0,
        320.0,
        false,
        true,
        true,
        true,
        true,
        true,
        &theme,
        &lang_zh,
        &mut scratch,
    );
    let left_axis = base_all.left_axis.as_ref().expect("left axis");
    assert!(left_axis.ticks.len() >= 2);
    for pair in left_axis.ticks.windows(2) {
        assert!(pair[0].y <= pair[1].y);
    }
    for pair in base_all.right_axis.ticks.windows(2) {
        assert!(pair[0].y <= pair[1].y);
    }
    assert!(base_all.latest_right_badge.is_some());
    assert!(base_all.latest_left_badge.is_some());
    assert_eq!(count_discs(&base_all.content), 2);
    assert_eq!(base_all.legend.as_slice().len(), MAX_OVERVIEW_LEGEND_ITEMS);
    assert_eq!(base_all.legend.as_slice()[0].label, "加密恐惧贪婪");
    assert_eq!(base_all.legend.as_slice()[1].label, "MA7");
    assert_eq!(base_all.legend.as_slice()[2].label, "MA30");
    assert_eq!(base_all.legend.as_slice()[3].label, "美股恐惧贪婪");
    assert!(base_all.legend.as_slice()[3].dashed);
    assert_eq!(base_all.legend.as_slice()[4].label, "BTC/USDT");
    assert!(!base_all.legend.as_slice()[4].dashed);

    let empty_store = MarketSeriesStore::build(SentimentMarket::Crypto, 5000, 0, &[]);
    let empty_vp = SentimentViewport::default();
    let empty_scene = build_overview_base_scene(
        &empty_store,
        &dual,
        None,
        &empty_vp,
        600.0,
        320.0,
        true,
        true,
        true,
        true,
        true,
        false,
        &theme,
        &lang_en,
        &mut scratch,
    );
    assert_eq!(empty_scene.legend.len, 0);
}

#[test]
fn overview_hover_gates_cross_market_ma_and_price_with_zero_crosshair_polylines() {
    let crypto = make_store(SentimentMarket::Crypto, 90, 20_400);
    let us = make_store(SentimentMarket::UsStocks, 90, 20_400);
    let dual = DualMarketAnalytics::from_stores(Some(crypto.clone()), Some(us), Default::default());
    let aligned = make_aligned_price(&crypto);

    let mut vp = SentimentViewport::default();
    vp.apply_range_preset(SentimentRangePreset::All, &crypto.epoch_days);

    let theme = Theme::dark();
    let (_rt, lang) = test_lang(Locale::En);
    let mut scratch = SentimentSceneScratch::default();

    for (show_ma7, show_ma30) in [(false, false), (true, false), (false, true), (true, true)] {
        let base = build_overview_base_scene(
            &crypto,
            &dual,
            Some(&aligned),
            &vp,
            600.0,
            320.0,
            true,
            show_ma7,
            show_ma30,
            false,
            false,
            false,
            &theme,
            &lang,
            &mut scratch,
        );
        let hx = base.proj.index_to_x(60.0);
        let hy = base.plot.y + base.plot.height * 0.5;
        let hover = evaluate_overview_hover(&crypto, &dual, Some(&aligned), &base, hx, hy, &theme)
            .expect("hover frame");

        assert_eq!(count_polylines(&hover.hover_content), 0);
        assert_eq!(count_discs(&hover.hover_content), 1);
        assert!((hover.cursor_x - hx).abs() < 1e-4);
        assert!((hover.cursor_y - hy).abs() < 1e-4);
        assert!((hover.crosshair_y - hy).abs() < 1e-4);
        assert!((hover.right_pill.0 - hy).abs() < 1e-4);
        assert_eq!(hover.right_pill.2, theme.palette.text_primary);
        assert_eq!(hover.payload.ma7_bps.is_some(), show_ma7);
        assert_eq!(hover.payload.ma30_bps.is_some(), show_ma30);
        assert_eq!(hover.payload.comparison_score_bps, None);
        assert_eq!(hover.payload.comparison_level, None);
        assert_eq!(hover.left_pill, None);
        assert_eq!(hover.payload.price_symbol, None);
        assert_eq!(hover.payload.price_value, None);
        assert_eq!(hover.payload.price_return_pct, None);
    }

    let base_full = build_overview_base_scene(
        &crypto,
        &dual,
        Some(&aligned),
        &vp,
        600.0,
        320.0,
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
    let hx = base_full.proj.index_to_x(60.0);
    let hy = base_full.plot.y + base_full.plot.height * 0.5;
    let hover_full =
        evaluate_overview_hover(&crypto, &dual, Some(&aligned), &base_full, hx, hy, &theme)
            .expect("full hover");

    assert_eq!(count_polylines(&hover_full.hover_content), 0);
    assert_eq!(count_discs(&hover_full.hover_content), 3);
    assert!((hover_full.cursor_x - hx).abs() < 1e-4);
    assert!((hover_full.cursor_y - hy).abs() < 1e-4);
    assert!((hover_full.crosshair_y - hy).abs() < 1e-4);
    assert!((hover_full.right_pill.0 - hy).abs() < 1e-4);
    assert_eq!(hover_full.right_pill.2, theme.palette.text_primary);
    assert!(hover_full.payload.ma7_bps.is_some());
    assert!(hover_full.payload.ma30_bps.is_some());
    assert!(hover_full.payload.comparison_score_bps.is_some());
    assert!(hover_full.payload.comparison_level.is_some());
    let lp = hover_full.left_pill.expect("left pill");
    assert!((lp.0 - hy).abs() < 1e-4);
    assert_eq!(lp.2, theme.palette.text_primary);
    assert_eq!(hover_full.payload.price_symbol.as_deref(), Some("BTC/USDT"));
    assert!(hover_full.payload.price_value.is_some());

    assert!(
        evaluate_overview_hover(
            &crypto,
            &dual,
            Some(&aligned),
            &base_full,
            f32::NAN,
            hy,
            &theme
        )
        .is_none()
    );
    assert!(
        evaluate_overview_hover(
            &crypto,
            &dual,
            Some(&aligned),
            &base_full,
            hx,
            base_full.plot.y - 2.0,
            &theme
        )
        .is_none()
    );
}

#[test]
fn factor_scene_flips_axis_populates_legend_and_omits_crosshair_polylines() {
    let theme = Theme::dark();
    let (_rt, lang) = test_lang(Locale::En);
    let mut scratch = SentimentSceneScratch::default();

    for (kind, has_ref, expected_legend_len) in [
        (CnnIndicatorKind::MarketMomentumSp500, true, 2),
        (CnnIndicatorKind::MarketVolatilityVix, true, 2),
        (CnnIndicatorKind::PutCallOptions, false, 1),
    ] {
        let history: Vec<CnnIndicatorPointData> = (0..120)
            .map(|i| CnnIndicatorPointData {
                date: date_from_day(20_300 + i),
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

        let base = build_factor_base_scene(&store, 560.0, 320.0, &theme, &lang, &mut scratch);
        assert!(base.right_axis.ticks.len() >= 2);
        for pair in base.right_axis.ticks.windows(2) {
            assert!(pair[0].y <= pair[1].y);
        }
        assert!(base.latest_right_badge.is_some());
        assert_eq!(base.legend.as_slice().len(), expected_legend_len);
        assert!(!base.legend.as_slice()[0].dashed);
        if has_ref {
            assert!(base.legend.as_slice()[1].dashed);
        }

        let hx = base.plot.x + base.plot.width * 0.5;
        let hy = base.plot.y + base.plot.height * 0.5;
        let hover = evaluate_factor_hover(&store, &base, hx, hy, &theme).expect("factor hover");
        assert_eq!(count_polylines(&hover.hover_content), 0);
        assert_eq!(
            count_discs(&hover.hover_content),
            if has_ref { 2 } else { 1 }
        );
        assert!((hover.cursor_x - hx).abs() < 1e-4);
        assert!((hover.cursor_y - hy).abs() < 1e-4);
        assert!((hover.crosshair_y - hy).abs() < 1e-4);
        assert!((hover.right_pill.0 - hy).abs() < 1e-4);
        assert_eq!(hover.right_pill.2, theme.palette.text_primary);
        assert_eq!(hover.payload.reference_label.is_some(), has_ref);
        assert_eq!(hover.payload.delta_label.is_some(), has_ref);

        let (cy_top, rp_top) = evaluate_factor_cursor_y(&base, kind, base.plot.y - 50.0, &theme);
        assert!((cy_top - base.plot.y).abs() < 1e-4);
        assert_eq!(rp_top.2, theme.palette.text_primary);

        let (cy_bot, rp_bot) =
            evaluate_factor_cursor_y(&base, kind, base.plot.y + base.plot.height + 50.0, &theme);
        assert!((cy_bot - (base.plot.y + base.plot.height)).abs() < 1e-4);
        assert_eq!(rp_bot.2, theme.palette.text_primary);

        let (cy_nan, _) = evaluate_factor_cursor_y(&base, kind, f32::NAN, &theme);
        assert!((cy_nan - base.plot.y).abs() < 1e-4);

        assert!(evaluate_factor_hover(&store, &base, f32::NAN, hy, &theme).is_none());
    }
}

#[test]
fn overview_cursor_y_tracks_clamped_position_and_missing_price_days() {
    let crypto = make_store(SentimentMarket::Crypto, 30, 20_400);
    let dual = DualMarketAnalytics::from_stores(Some(crypto.clone()), None, Default::default());
    let btc = ListingKey::new(
        VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
        "BTC/USDT",
    );
    let partial_candles = vec![Candle {
        open_time: UnixMillis::new(i64::from(crypto.epoch_days[25]) * MS_PER_DAY).expect("ts"),
        open: Decimal::new(60_000, 0),
        high: Decimal::new(61_000, 0),
        low: Decimal::new(59_000, 0),
        close: Decimal::new(60_000, 0),
        volume: Decimal::ONE,
        quote_volume: Decimal::ZERO,
        is_closed: true,
    }];
    let partial_price = AlignedPriceSeries::align_candles(
        SentimentMarket::Crypto,
        btc,
        SmolStr::new_static("BTC/USDT"),
        &crypto.epoch_days,
        &partial_candles,
    );

    let mut vp = SentimentViewport::default();
    vp.apply_range_preset(SentimentRangePreset::All, &crypto.epoch_days);
    let theme = Theme::dark();
    let (_rt, lang) = test_lang(Locale::En);
    let mut scratch = SentimentSceneScratch::default();

    let base_log = build_overview_base_scene(
        &crypto,
        &dual,
        Some(&partial_price),
        &vp,
        600.0,
        320.0,
        true,
        false,
        false,
        false,
        true,
        true,
        &theme,
        &lang,
        &mut scratch,
    );

    let (cy_top, rp_top, lp_top) = evaluate_overview_cursor_y(
        &base_log,
        SentimentMarket::Crypto,
        base_log.plot.y - 20.0,
        &theme,
    );
    assert!((cy_top - base_log.plot.y).abs() < 1e-4);
    assert_eq!(rp_top.1, "100");
    assert_eq!(rp_top.2, theme.palette.text_primary);
    let lp_top = lp_top.expect("left pill on log price");
    assert!((lp_top.0 - cy_top).abs() < 1e-4);
    assert_eq!(lp_top.2, theme.palette.text_primary);

    let (cy_bot, rp_bot, _) = evaluate_overview_cursor_y(
        &base_log,
        SentimentMarket::UsStocks,
        base_log.plot.y + base_log.plot.height + 20.0,
        &theme,
    );
    assert!((cy_bot - (base_log.plot.y + base_log.plot.height)).abs() < 1e-4);
    assert_eq!(rp_bot.1, "0.0");

    let hx_no_price = base_log.proj.index_to_x(2.0);
    let hy = base_log.plot.y + base_log.plot.height * 0.4;
    let hover_missing_price = evaluate_overview_hover(
        &crypto,
        &dual,
        Some(&partial_price),
        &base_log,
        hx_no_price,
        hy,
        &theme,
    )
    .expect("hover on day without price");
    assert_eq!(hover_missing_price.left_pill, None);
    assert_eq!(hover_missing_price.payload.price_value, None);
    assert!((hover_missing_price.crosshair_y - hy).abs() < 1e-4);
}

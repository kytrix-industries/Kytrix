use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use data_core::{download::BoxFuture, stream::DataStream, time::UnixMillis};
use kytrix_model::{
    domains::{
        CalendarDate, CnnIndicatorKind, CnnIndicatorPoint, CnnIndicatorSeries,
        CryptoFearAndGreedSeries, FearAndGreedHistoryPoint,
        FearAndGreedSnapshot as ModelFearAndGreedSnapshot, FiniteF64, OptFiniteF64,
        UsStocksFearAndGreedSeries,
    },
    error::KytrixError,
    memory::InMemoryKytrixHub,
    ports::KytrixDataSource,
    session::{PlanCode, PlanFeatures, SessionEntitlements},
};
use market_model::{
    error::{MarketError, VenueLoadState},
    instrument::{
        CatalogSnapshot, Instrument, InstrumentSelection, ListingInfo, ListingKey, ListingStatus,
        QuantityKind,
    },
    market::{
        Adjustment, Candle, CandleQuery, ForceOrder, LongShortRatioPoint, MarketTrade,
        OpenInterestPoint, OrderBookSnapshot, OrderBookUpdate, StatsQuery, TakerVolumePoint,
        Ticker, TimeFrame,
    },
    memory::InMemoryMarketHub,
    ports::{CatalogReader, MarketDataSource, VenueDirectory},
    prediction::{
        PredictionEventDetail, PredictionEventRef, PredictionEventsPage, PredictionEventsQuery,
        PredictionLegRef, PredictionOrderBook, PredictionOrderBookUpdate, PredictionRange,
        PredictionSeries, PredictionTrade,
    },
    venue::{BINANCE_SPOT, CapabilityId, CapabilitySet, LONGBRIDGE_US, VenueId, VenueRoute},
};
use rust_decimal::Decimal;
use smol_str::SmolStr;
use tokio::sync::{Notify, watch};
use ui::{
    app::FrameOutcome,
    event::{InputKind, Modifiers},
    math::{LogicalPoint, px},
    reactive::ReactiveRuntime,
    theme::Theme,
};
use widget::{headless::harness::WidgetHarness, services::LanguageState};
use widget_fear_and_greed::{
    analytics::{
        AlignedPriceSeries, CROSS_MARKET_MAX_ALIGN_DAYS, DualMarketAnalytics, MS_PER_DAY,
        MarketSeriesStore,
    },
    config::{FearAndGreedConfig, SentimentMarket, SentimentRangePreset, UsStocksViewMode},
    model::HistoryPoint,
    scene::{SentimentSceneScratch, build_overview_base_scene, evaluate_overview_hover},
    service::PriceOverlayStatus,
    view::shell::{RANGE_SELECT_BREAKPOINT_W_PX, ViewAction, WIDE_TOP_BREAKPOINT_PX},
    viewport::SentimentViewport,
    widget::FearAndGreedWidget,
};

fn test_lang() -> (ReactiveRuntime, LanguageState) {
    let mut rt = ReactiveRuntime::new();
    let lang = LanguageState::new(
        &mut rt,
        i18n::translate::Translate::new(
            i18n_locales::catalog::embedded(),
            i18n::locale::Locale::En,
        ),
    );
    (rt, lang)
}

const END_DAY: i32 = 20_550;

fn day_date(epoch_day: i32) -> CalendarDate {
    let base = time::Date::from_ordinal_date(1970, 1).expect("epoch");
    let d = base + time::Duration::days(i64::from(epoch_day));
    CalendarDate {
        year: d.year() as i16,
        month: u8::from(d.month()),
        day: d.day(),
    }
}

fn ts_ms(ms: i64) -> UnixMillis {
    UnixMillis::new(ms).expect("ts")
}

fn entitled() -> SessionEntitlements {
    SessionEntitlements {
        revision: 1,
        plan: PlanCode::Pro,
        features: PlanFeatures {
            fear_and_greed: true,
            ..PlanFeatures::default()
        },
        next_change_at: None,
    }
}

fn spot_listing(route: VenueRoute, base: &str, quote: &str, symbol: &str) -> ListingInfo {
    ListingInfo::new(
        ListingKey::new(route, symbol),
        Instrument::Spot {
            base: SmolStr::new(base),
            quote: SmolStr::new(quote),
            disambiguator: None,
        },
        SmolStr::new(symbol),
        Decimal::new(1, 2),
        Decimal::new(1, 4),
        QuantityKind::BaseUnits,
        CapabilitySet::bit(CapabilityId::Candlesticks),
    )
    .with_status(ListingStatus::Trading)
    .with_description(Some(SmolStr::new(format!("{base}/{quote}"))))
}

fn make_series_snap(
    crypto_days: Option<&[(i32, u16)]>,
    us_days: Option<(&[(i32, u16)], bool)>,
) -> ModelFearAndGreedSnapshot {
    let crypto = crypto_days.map(|pts| CryptoFearAndGreedSeries {
        current_score_bps: pts.last().map_or(0, |p| p.1),
        history: pts
            .iter()
            .map(|&(d, s)| FearAndGreedHistoryPoint {
                date: day_date(d),
                score_bps: s,
            })
            .collect(),
        updated_at_ms: ts_ms(i64::from(END_DAY) * MS_PER_DAY),
    });
    let us_stocks = us_days.map(|(pts, include_factors)| {
        let indicators = if include_factors {
            CnnIndicatorKind::ALL
                .iter()
                .map(|&kind| CnnIndicatorSeries {
                    kind,
                    current_score_bps: 5000,
                    latest_value: OptFiniteF64::some(120.0).expect("finite"),
                    history: pts
                        .iter()
                        .map(|&(d, _)| CnnIndicatorPoint {
                            date: day_date(d),
                            value: FiniteF64::new(120.0).expect("finite"),
                            reference: OptFiniteF64::some(115.0).expect("finite"),
                        })
                        .collect(),
                    updated_at_ms: ts_ms(i64::from(END_DAY) * MS_PER_DAY),
                })
                .collect()
        } else {
            Vec::new()
        };
        UsStocksFearAndGreedSeries {
            current_score_bps: pts.last().map_or(0, |p| p.1),
            history: pts
                .iter()
                .map(|&(d, s)| FearAndGreedHistoryPoint {
                    date: day_date(d),
                    score_bps: s,
                })
                .collect(),
            indicators,
            updated_at_ms: ts_ms(i64::from(END_DAY) * MS_PER_DAY),
        }
    });
    ModelFearAndGreedSnapshot {
        crypto,
        us_stocks,
        updated_at_ms: ts_ms(i64::from(END_DAY) * MS_PER_DAY),
    }
}

struct ProbeRig {
    kytrix: Arc<InMemoryKytrixHub>,
    crypto_keys: Vec<ListingKey>,
}

fn spawn_probe_harness(
    initial: Result<ModelFearAndGreedSnapshot, KytrixError>,
    config: FearAndGreedConfig,
    symbol_count: usize,
) -> (WidgetHarness, ProbeRig) {
    let slot: Arc<Mutex<Option<ProbeRig>>> = Arc::new(Mutex::new(None));
    let slot_init = Arc::clone(&slot);
    let harness = WidgetHarness::for_widget::<FearAndGreedWidget>(
        i18n_locales::catalog::embedded(),
        config,
        move |_rt, services, host| {
            let kytrix = Arc::new(InMemoryKytrixHub::new());
            kytrix.set_entitlements(Some(entitled()));
            kytrix.state.write().fear_and_greed = initial.map(Some);

            let market = Arc::new(InMemoryMarketHub::new());
            let binance = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
            let lb_us = VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US);

            let mut listings = Vec::new();
            let mut crypto_keys = Vec::new();
            for idx in 0..symbol_count {
                let (base, sym) = if idx == 0 {
                    ("BTC".to_owned(), "BTCUSDT".to_owned())
                } else {
                    (format!("SYM{idx}"), format!("SYM{idx}USDT"))
                };
                let info = spot_listing(binance.clone(), &base, "USDT", &sym);
                crypto_keys.push(info.key.clone());
                listings.push(info);
            }
            let spy = spot_listing(lb_us, "SPY", "USD", "SPY/USD");
            listings.push(spy.clone());

            market.set_catalog(Vec::new(), listings);
            market.set_venue_state(VenueId::Binance, VenueLoadState::Loaded);
            market.set_venue_state(VenueId::Longbridge, VenueLoadState::Loaded);
            {
                let mut st = market.state.write();
                for (idx, key) in crypto_keys.iter().enumerate() {
                    let candles: Vec<Candle> = (0..60)
                        .map(|d| {
                            let close = if idx == 1 && d % 3 == 0 {
                                Decimal::ZERO
                            } else {
                                Decimal::new(1000 + (idx as i64) * 100 + d, 0)
                            };
                            Candle {
                                open_time: ts_ms(i64::from(END_DAY - 59 + d as i32) * MS_PER_DAY),
                                open: close,
                                high: close,
                                low: close,
                                close,
                                volume: Decimal::ONE,
                                quote_volume: Decimal::ZERO,
                                is_closed: true,
                            }
                        })
                        .collect();
                    st.candles.insert(key.clone(), Ok(candles));
                }
                st.candles.insert(spy.key, Ok(Vec::new()));
            }

            services
                .insert::<dyn KytrixDataSource>(Arc::clone(&kytrix) as Arc<dyn KytrixDataSource>);
            services
                .insert::<dyn MarketDataSource>(Arc::clone(&market) as Arc<dyn MarketDataSource>);
            services.insert::<dyn CatalogReader>(Arc::clone(&market) as Arc<dyn CatalogReader>);
            services.insert::<dyn VenueDirectory>(Arc::clone(&market) as Arc<dyn VenueDirectory>);
            host.venue_states.sync_from_directory(market.as_ref());
            host.account.set(Some(SmolStr::new_static("probe-acct")));

            *slot_init.lock().expect("rig") = Some(ProbeRig {
                kytrix,
                crypto_keys,
            });
        },
    );
    let rig = slot.lock().expect("rig").take().expect("init");
    (harness, rig)
}

fn widget_ref(h: &WidgetHarness) -> &FearAndGreedWidget {
    h.manager
        .stage()
        .pane_widget_ref::<FearAndGreedWidget>(&h.primary_pane)
        .expect("widget")
}

#[test]
fn probe_analytics_single_point_all_zero_all_10000_and_holiday_gaps() {
    let single = MarketSeriesStore::build(
        SentimentMarket::Crypto,
        5000,
        1_780_000_000_000,
        &[HistoryPoint {
            date: day_date(END_DAY),
            score_bps: 5000,
        }],
    );
    assert_eq!(single.len(), 1);
    assert_eq!(single.reference.yesterday, None);
    assert_eq!(single.reference.last_week, None);
    assert_eq!(single.reference.last_month, None);
    assert_eq!(single.reference.last_year, None);
    assert_eq!(single.index_range_for_last_days(30), (0, 1));
    let sum_single = single.window_summary(0, 1, 5000);
    assert_eq!(sum_single.stats.count, 1);
    assert_eq!(sum_single.percentile_rank, Some(50));

    let mut vp = SentimentViewport::default();
    vp.apply_range_preset(SentimentRangePreset::D30, &single.epoch_days);
    assert_eq!(vp.visible_slice_bounds(), (0, 1));
    assert!(!vp.zoom_at(0.5, 120.0));
    assert!(!vp.pan_by_px(40.0, 200.0));
    assert_eq!(
        vp.locate_history_index(0, &single.epoch_days, SentimentRangePreset::D30),
        None
    );
    vp.jump_to_latest(SentimentRangePreset::D30, &single.epoch_days);

    let theme = Theme::dark();
    let (_rt, lang) = test_lang();
    let mut scratch = SentimentSceneScratch::default();
    let dual_single =
        DualMarketAnalytics::from_stores(Some(single.clone()), None, Default::default());
    let scene_single = build_overview_base_scene(
        &single,
        &dual_single,
        None,
        &vp,
        400.0,
        240.0,
        true,
        true,
        true,
        false,
        false,
        false,
        &theme,
        &lang,
        &mut scratch,
    );
    let hover_single = evaluate_overview_hover(
        &single,
        &dual_single,
        None,
        &scene_single,
        scene_single.plot.x + scene_single.plot.width * 0.5,
        scene_single.plot.y + scene_single.plot.height * 0.5,
        &theme,
    );
    assert!(hover_single.is_some());

    for score in [0_u16, 10_000_u16] {
        let hist: Vec<HistoryPoint> = (0..40)
            .map(|i| HistoryPoint {
                date: day_date(END_DAY - 39 + i),
                score_bps: score,
            })
            .collect();
        let store =
            MarketSeriesStore::build(SentimentMarket::UsStocks, score, 1_780_000_000_000, &hist);
        let ws = store.window_summary(0, 40, score);
        assert_eq!(ws.stats.mean_bps, Some(score));
        assert_eq!(ws.percentile_rank, Some(50));
    }

    let us_holiday_days = [
        END_DAY - 367,
        END_DAY - 35,
        END_DAY - 10,
        END_DAY - 3,
        END_DAY,
    ];
    let us_hist: Vec<HistoryPoint> = us_holiday_days
        .iter()
        .map(|&d| HistoryPoint {
            date: day_date(d),
            score_bps: 4800,
        })
        .collect();
    let us_store =
        MarketSeriesStore::build(SentimentMarket::UsStocks, 4800, 1_780_000_000_000, &us_hist);
    assert_eq!(us_store.reference.yesterday.map(|r| r.history_idx), Some(3));
    assert_eq!(us_store.reference.last_week.map(|r| r.history_idx), Some(2));
    assert_eq!(
        us_store.reference.last_month.map(|r| r.history_idx),
        Some(1)
    );
    assert_eq!(us_store.reference.last_year.map(|r| r.history_idx), Some(0));

    let us_wide_gap_days = [
        END_DAY - 375,
        END_DAY - 40,
        END_DAY - 12,
        END_DAY - 2,
        END_DAY,
    ];
    let us_wide_hist: Vec<HistoryPoint> = us_wide_gap_days
        .iter()
        .map(|&d| HistoryPoint {
            date: day_date(d),
            score_bps: 4800,
        })
        .collect();
    let us_wide_store = MarketSeriesStore::build(
        SentimentMarket::UsStocks,
        4800,
        1_780_000_000_000,
        &us_wide_hist,
    );
    assert_eq!(us_wide_store.reference.last_week, None);
    assert_eq!(us_wide_store.reference.last_month, None);
    assert_eq!(us_wide_store.reference.last_year, None);

    let crypto_daily: Vec<HistoryPoint> = (END_DAY - 12..=END_DAY)
        .map(|d| HistoryPoint {
            date: day_date(d),
            score_bps: 6000,
        })
        .collect();
    let crypto_store = MarketSeriesStore::build(
        SentimentMarket::Crypto,
        6000,
        1_780_000_000_000,
        &crypto_daily,
    );
    let dual =
        DualMarketAnalytics::from_stores(Some(crypto_store), Some(us_store), Default::default());
    let c_days = &dual.crypto.as_ref().expect("c").epoch_days;
    let align = dual.comparison_alignment(SentimentMarket::Crypto);
    assert_eq!(CROSS_MARKET_MAX_ALIGN_DAYS, 4);
    for (idx, &day) in c_days.iter().enumerate() {
        let gap_to_nearest = us_holiday_days
            .iter()
            .map(|&ud| (ud - day).abs())
            .min()
            .expect("min");
        if gap_to_nearest <= 4 {
            assert!(align[idx].is_some(), "day {day} gap {gap_to_nearest}");
        } else {
            assert!(align[idx].is_none(), "day {day} gap {gap_to_nearest}");
        }
    }
}

#[test]
fn probe_aligned_price_non_positive_log_empty_and_lru_over_8() {
    let btc = ListingKey::new(
        VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
        "BTCUSDT",
    );
    let days = [END_DAY - 2, END_DAY - 1, END_DAY];
    let bad_candles = vec![
        Candle {
            open_time: ts_ms(i64::from(END_DAY - 2) * MS_PER_DAY),
            open: Decimal::ZERO,
            high: Decimal::ZERO,
            low: Decimal::ZERO,
            close: Decimal::ZERO,
            volume: Decimal::ZERO,
            quote_volume: Decimal::ZERO,
            is_closed: true,
        },
        Candle {
            open_time: ts_ms(i64::from(END_DAY - 1) * MS_PER_DAY),
            open: Decimal::new(-5, 0),
            high: Decimal::new(-1, 0),
            low: Decimal::new(-10, 0),
            close: Decimal::new(-5, 0),
            volume: Decimal::ZERO,
            quote_volume: Decimal::ZERO,
            is_closed: true,
        },
    ];
    let aligned_bad = AlignedPriceSeries::align_candles(
        SentimentMarket::Crypto,
        btc,
        SmolStr::new_static("BTCUSDT"),
        &days,
        &bad_candles,
    );
    assert_eq!(aligned_bad.valid_count, 0);
    assert_eq!(aligned_bad.min_log, None);
    assert_eq!(aligned_bad.max_log, None);
    assert_eq!(aligned_bad.price_range_for_window(0, 3, true), None);

    let store = MarketSeriesStore::build(
        SentimentMarket::Crypto,
        5000,
        1_780_000_000_000,
        &days
            .iter()
            .map(|&d| HistoryPoint {
                date: day_date(d),
                score_bps: 5000,
            })
            .collect::<Vec<_>>(),
    );
    let dual = DualMarketAnalytics::from_stores(Some(store.clone()), None, Default::default());
    let mut vp = SentimentViewport::default();
    vp.apply_range_preset(SentimentRangePreset::All, &store.epoch_days);
    let theme = Theme::dark();
    let (_rt, lang) = test_lang();
    let mut scratch = SentimentSceneScratch::default();
    let scene = build_overview_base_scene(
        &store,
        &dual,
        Some(&aligned_bad),
        &vp,
        480.0,
        300.0,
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
    assert!(scene.left_axis.is_none());

    let pts: Vec<(i32, u16)> = (0..60)
        .map(|i| (END_DAY - 59 + i, 5000 + i as u16))
        .collect();
    let (mut harness, rig) = spawn_probe_harness(
        Ok(make_series_snap(Some(&pts), Some((&pts, true)))),
        FearAndGreedConfig {
            show_price_overlay: true,
            price_log_scale: true,
            ..FearAndGreedConfig::default()
        },
        12,
    );
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).active_price_series().is_some()
    });
    assert!(rig.crypto_keys.len() >= 12);

    for cand_key in rig.crypto_keys.iter().take(12).skip(1) {
        harness
            .spy
            .queue_picker_selection(InstrumentSelection::new(cand_key.clone()));
        widget_ref(&harness).push_action(ViewAction::OpenOverlayPicker);
        harness.pump_until(Duration::from_secs(2), |h| {
            widget_ref(h).price_status() == &PriceOverlayStatus::Ready(cand_key.clone())
        });
    }
    assert_eq!(widget_ref(&harness).price_cache().len(), 8);

    let fetches_before_hit = widget_ref(&harness).price_fetches();
    let cached_key = rig.crypto_keys[10].clone();
    harness
        .spy
        .queue_picker_selection(InstrumentSelection::new(cached_key.clone()));
    widget_ref(&harness).push_action(ViewAction::OpenOverlayPicker);
    harness.pump_frames(2, 16.6);
    assert_eq!(
        widget_ref(&harness).price_status(),
        &PriceOverlayStatus::Ready(cached_key)
    );
    assert_eq!(widget_ref(&harness).price_fetches(), fetches_before_hit);

    let evicted_key = rig.crypto_keys[0].clone();
    harness
        .spy
        .queue_picker_selection(InstrumentSelection::new(evicted_key.clone()));
    widget_ref(&harness).push_action(ViewAction::OpenOverlayPicker);
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).price_status() == &PriceOverlayStatus::Ready(evicted_key.clone())
    });
    assert!(widget_ref(&harness).price_fetches() > fetches_before_hit);

    harness.bump_catalog();
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).price_cache().len() == 1
    });
}

#[test]
fn probe_partial_availability_switch_back_restores_overview_scene() {
    let pts: Vec<(i32, u16)> = (0..60).map(|i| (END_DAY - 59 + i, 6200)).collect();
    let (mut harness, _rig) = spawn_probe_harness(
        Ok(make_series_snap(Some(&pts), None)),
        FearAndGreedConfig::default(),
        2,
    );
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).last_overview_base().is_some()
    });

    harness.click_node(widget_ref(&harness).header_tabs()[1]);
    harness.pump_frames(3, 16.6);
    assert!(widget_ref(&harness).overview_view().is_none());

    harness.click_node(widget_ref(&harness).header_tabs()[0]);
    harness.pump_frames(4, 16.6);
    assert!(widget_ref(&harness).overview_view().is_some());
    assert!(
        widget_ref(&harness).last_overview_base().is_some(),
        "switching back to healthy market at same window size must rebuild overview base scene"
    );
}

#[test]
fn probe_us_view_roundtrip_and_missing_factor_clears_stale_scene() {
    let pts: Vec<(i32, u16)> = (0..60).map(|i| (END_DAY - 59 + i, 5200)).collect();
    let (mut harness, rig) = spawn_probe_harness(
        Ok(make_series_snap(Some(&pts), Some((&pts, true)))),
        FearAndGreedConfig {
            active_market: SentimentMarket::UsStocks,
            us_view: UsStocksViewMode::Overview,
            ..FearAndGreedConfig::default()
        },
        2,
    );
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).last_overview_base().is_some()
    });

    widget_ref(&harness).push_action(ViewAction::SelectUsView(UsStocksViewMode::Factors));
    harness.pump_frames(4, 16.6);
    assert!(widget_ref(&harness).last_factor_base().is_some());

    widget_ref(&harness).push_action(ViewAction::SelectUsView(UsStocksViewMode::Overview));
    harness.pump_frames(4, 16.6);
    assert!(
        widget_ref(&harness).last_overview_base().is_some(),
        "returning to Overview from Factors at same window size must rebuild overview base scene"
    );

    widget_ref(&harness).push_action(ViewAction::SelectUsView(UsStocksViewMode::Factors));
    harness.pump_frames(4, 16.6);
    assert!(
        widget_ref(&harness).last_factor_base().is_some(),
        "returning to Factors from Overview at same window size must rebuild factor base scene"
    );

    let no_factors_snap = make_series_snap(Some(&pts), Some((&pts, false)));
    {
        let mut st = rig.kytrix.state.write();
        st.fear_and_greed = Ok(Some(no_factors_snap.clone()));
        for prod in &st.fear_and_greed_producers {
            let _ = prod.try_push(no_factors_snap.clone());
        }
    }
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h)
            .analytics()
            .cnn_factor(CnnIndicatorKind::MarketMomentumSp500)
            .is_none()
    });
    harness.pump_frames(3, 16.6);
    assert!(
        widget_ref(&harness).last_factor_base().is_none(),
        "missing factor in updated snapshot must clear stale factor base scene"
    );
}

#[test]
fn probe_exact_breakpoint_resizes_zero_churn_in_overview_and_factors() {
    const {
        assert!(WIDE_TOP_BREAKPOINT_PX == 640.0);
        assert!(RANGE_SELECT_BREAKPOINT_W_PX == 440.0);
    }

    let pts: Vec<(i32, u16)> = (0..60).map(|i| (END_DAY - 59 + i, 5400)).collect();
    let (mut harness, _rig) = spawn_probe_harness(
        Ok(make_series_snap(Some(&pts), Some((&pts, true)))),
        FearAndGreedConfig {
            active_market: SentimentMarket::UsStocks,
            us_view: UsStocksViewMode::Overview,
            ..FearAndGreedConfig::default()
        },
        2,
    );
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).last_overview_base().is_some()
    });

    let churn_ov = widget_ref(&harness).node_churn_count();
    let dom_ov = harness.dom_nodes().len();
    for w in [1280.0, 640.0, 639.0, 440.0, 439.0, 220.0, 640.0, 1280.0] {
        harness.resize(w, 720.0);
        harness.pump_frames(2, 16.6);
        assert_eq!(harness.dom_nodes().len(), dom_ov);
    }
    assert_eq!(widget_ref(&harness).node_churn_count(), churn_ov);

    widget_ref(&harness).push_action(ViewAction::SelectUsView(UsStocksViewMode::Factors));
    harness.pump_frames(4, 16.6);
    let churn_fac = widget_ref(&harness).node_churn_count();
    let dom_fac = harness.dom_nodes().len();
    for w in [1280.0, 640.0, 639.0, 440.0, 439.0, 220.0, 640.0, 1280.0] {
        harness.resize(w, 720.0);
        harness.pump_frames(2, 16.6);
        assert_eq!(harness.dom_nodes().len(), dom_fac);
    }
    assert_eq!(widget_ref(&harness).node_churn_count(), churn_fac);
}

fn is_node_visible(h: &WidgetHarness, node: ui::tree::NodeId) -> bool {
    h.rect_of(node).size.width.0 > 0.0
}

fn hover_frame(h: &mut WidgetHarness, x: f32, y: f32) -> FrameOutcome {
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(x), px(y)),
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_frame(16.6)
}

#[test]
fn probe_initial_toolbar_slot_visibility_matches_market_and_tier() {
    let pts: Vec<(i32, u16)> = (0..60).map(|i| (END_DAY - 59 + i, 5400)).collect();
    let (mut harness, _rig) = spawn_probe_harness(
        Ok(make_series_snap(Some(&pts), Some((&pts, true)))),
        FearAndGreedConfig::default(),
        2,
    );
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).last_overview_base().is_some()
    });
    harness.pump_frames(2, 16.6);

    let tb = widget_ref(&harness).toolbar();
    assert!(!is_node_visible(&harness, tb.us_view_slot));
    assert!(is_node_visible(&harness, tb.range_slot));
    assert!(!is_node_visible(&harness, tb.range_select_slot));
    assert!(is_node_visible(&harness, tb.layers_slot));

    let ov = widget_ref(&harness).overview_view().expect("ov");
    let card_r = harness.rect_of(ov.gauge_card);
    let meth_r = harness.rect_of(ov.methodology_btn.root());
    assert!(meth_r.size.width.0 > 0.0 && meth_r.size.height.0 > 0.0);
    assert!(meth_r.origin.x.0 >= card_r.origin.x.0 + card_r.size.width.0 * 0.5);
    assert!(meth_r.origin.y.0 <= card_r.origin.y.0 + card_r.size.height.0 * 0.5);

    harness.resize(400.0, 720.0);
    harness.pump_frames(2, 16.6);
    let tb = widget_ref(&harness).toolbar();
    assert!(!is_node_visible(&harness, tb.range_slot));
    assert!(is_node_visible(&harness, tb.range_select_slot));
}

#[test]
fn probe_toolbar_visibility_reset_and_hover_zero_layout() {
    let pts: Vec<(i32, u16)> = (0..60).map(|i| (END_DAY - 59 + i, 5400)).collect();
    let (mut harness, rig) = spawn_probe_harness(
        Ok(make_series_snap(Some(&pts), Some((&pts, true)))),
        FearAndGreedConfig {
            show_price_overlay: true,
            ..FearAndGreedConfig::default()
        },
        3,
    );
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).active_price_series().is_some()
            && widget_ref(h).last_overview_base().is_some()
    });
    harness.pump_frames(2, 16.6);

    harness.click_node(widget_ref(&harness).header_tabs()[1]);
    harness.pump_frames(3, 16.6);
    let tb = widget_ref(&harness).toolbar();
    assert!(is_node_visible(&harness, tb.us_view_slot));
    assert!(is_node_visible(&harness, tb.range_slot));
    assert!(is_node_visible(&harness, tb.layers_slot));

    widget_ref(&harness).push_action(ViewAction::SelectUsView(UsStocksViewMode::Factors));
    harness.pump_frames(4, 16.6);
    let tb = widget_ref(&harness).toolbar();
    assert!(is_node_visible(&harness, tb.us_view_slot));
    assert!(!is_node_visible(&harness, tb.range_slot));
    assert!(!is_node_visible(&harness, tb.range_select_slot));
    assert!(!is_node_visible(&harness, tb.layers_slot));

    let dom_before_meth = harness.dom_nodes().len();
    widget_ref(&harness).push_action(ViewAction::ToggleMethodologyPopover);
    harness.pump_frames(2, 16.6);
    assert_eq!(harness.dom_nodes().len(), dom_before_meth);

    let factor_rect = harness.rect_of(
        widget_ref(&harness)
            .factors_view()
            .expect("factors")
            .chart
            .plot_host(),
    );
    for step in 0..10 {
        let frac = 0.15 + 0.7 * (step as f32 / 9.0);
        let out = hover_frame(
            &mut harness,
            factor_rect.origin.x.value() + factor_rect.size.width.value() * frac,
            factor_rect.origin.y.value() + factor_rect.size.height.value() * 0.5,
        );
        assert!(
            !out.did_layout,
            "factors hover scrub step {step} must not trigger layout"
        );
    }
    let out_leave = hover_frame(&mut harness, 4.0, 4.0);
    assert!(!out_leave.did_layout);

    widget_ref(&harness).push_action(ViewAction::SelectUsView(UsStocksViewMode::Overview));
    harness.pump_frames(4, 16.6);
    let tb = widget_ref(&harness).toolbar();
    assert!(is_node_visible(&harness, tb.us_view_slot));
    assert!(is_node_visible(&harness, tb.range_slot));
    assert!(is_node_visible(&harness, tb.layers_slot));

    harness.click_node(widget_ref(&harness).header_tabs()[0]);
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).active_price_series().is_some()
            && widget_ref(h).last_overview_base().is_some()
    });
    harness.pump_frames(2, 16.6);

    let ov_rect = harness.rect_of(
        widget_ref(&harness)
            .overview_view()
            .expect("ov")
            .chart
            .plot_host(),
    );
    for step in 0..10 {
        let frac = 0.15 + 0.7 * (step as f32 / 9.0);
        let out = hover_frame(
            &mut harness,
            ov_rect.origin.x.value() + ov_rect.size.width.value() * frac,
            ov_rect.origin.y.value() + ov_rect.size.height.value() * 0.5,
        );
        assert!(
            !out.did_layout,
            "overview hover scrub step {step} must not trigger layout"
        );
    }
    let out_ov_leave = hover_frame(&mut harness, 4.0, 4.0);
    assert!(!out_ov_leave.did_layout);

    let default_btc = rig.crypto_keys[0].clone();
    let alt_key = rig.crypto_keys[1].clone();
    harness
        .spy
        .queue_picker_selection(InstrumentSelection::new(alt_key.clone()));
    widget_ref(&harness).push_action(ViewAction::OpenOverlayPicker);
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).price_status() == &PriceOverlayStatus::Ready(alt_key.clone())
    });
    assert_eq!(
        widget_ref(&harness)
            .config()
            .overlay_symbol(SentimentMarket::Crypto),
        Some(&alt_key)
    );

    widget_ref(&harness).push_action(ViewAction::ToggleLayersPopover);
    harness.pump_frames(2, 16.6);
    widget_ref(&harness).push_action(ViewAction::ResetOverlaySymbol);
    harness.pump_frames(3, 16.6);
    assert_eq!(
        widget_ref(&harness)
            .config()
            .overlay_symbol(SentimentMarket::Crypto),
        None
    );
    assert_eq!(
        widget_ref(&harness).price_status(),
        &PriceOverlayStatus::Ready(default_btc)
    );
    let fetches_after_reset = widget_ref(&harness).price_fetches();
    widget_ref(&harness).push_action(ViewAction::ResetOverlaySymbol);
    harness.pump_frames(2, 16.6);
    assert_eq!(widget_ref(&harness).price_fetches(), fetches_after_reset);

    widget_ref(&harness).push_action(ViewAction::TogglePriceOverlay);
    harness.pump_frames(2, 16.6);
    assert!(!widget_ref(&harness).config().show_price_overlay);
    let picker_reqs_before = harness.spy.picker_requests().len();
    harness
        .spy
        .queue_picker_selection(InstrumentSelection::new(alt_key));
    widget_ref(&harness).push_action(ViewAction::OpenOverlayPicker);
    widget_ref(&harness).push_action(ViewAction::ResetOverlaySymbol);
    harness.pump_frames(2, 16.6);
    assert_eq!(harness.spy.picker_requests().len(), picker_reqs_before);
    assert!(!widget_ref(&harness).config().show_price_overlay);
    let _ = &rig.kytrix;
}

struct GatedPaginatedMarketHub {
    inner: Arc<InMemoryMarketHub>,
    page_size: usize,
    gates: Mutex<HashMap<(ListingKey, usize), Arc<Notify>>>,
    call_counts: Mutex<HashMap<ListingKey, usize>>,
}

impl GatedPaginatedMarketHub {
    fn new(inner: Arc<InMemoryMarketHub>, page_size: usize) -> Self {
        Self {
            inner,
            page_size,
            gates: Mutex::new(HashMap::new()),
            call_counts: Mutex::new(HashMap::new()),
        }
    }

    fn hold_page(&self, listing: ListingKey, page_idx: usize) -> Arc<Notify> {
        let notify = Arc::new(Notify::new());
        self.gates
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert((listing, page_idx), Arc::clone(&notify));
        notify
    }

    fn reset_counts(&self) {
        self.call_counts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }

    fn calls_for(&self, listing: &ListingKey) -> usize {
        self.call_counts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(listing)
            .copied()
            .unwrap_or(0)
    }
}

impl VenueDirectory for GatedPaginatedMarketHub {
    fn venues(&self) -> Vec<VenueId> {
        self.inner.venues()
    }

    fn venue_state(&self, venue: VenueId) -> VenueLoadState {
        self.inner.venue_state(venue)
    }

    fn subscribe_states(&self) -> watch::Receiver<Arc<[(VenueId, VenueLoadState)]>> {
        self.inner.subscribe_states()
    }

    fn needs_credentials(&self, venue: VenueId) -> bool {
        self.inner.needs_credentials(venue)
    }

    fn load(&self, venue: VenueId) -> BoxFuture<'_, Result<(), MarketError>> {
        self.inner.load(venue)
    }

    fn cancel_load(&self, venue: VenueId) {
        self.inner.cancel_load(venue);
    }

    fn disconnect(&self, venue: VenueId) -> BoxFuture<'_, ()> {
        self.inner.disconnect(venue)
    }
}

impl CatalogReader for GatedPaginatedMarketHub {
    fn snapshot(&self) -> Arc<CatalogSnapshot> {
        self.inner.snapshot()
    }

    fn subscribe_generation(&self) -> watch::Receiver<u64> {
        self.inner.subscribe_generation()
    }

    fn supported_timeframes(&self, route: &VenueRoute) -> Result<Vec<TimeFrame>, MarketError> {
        self.inner.supported_timeframes(route)
    }

    fn supported_adjustments(&self, route: &VenueRoute) -> Result<Vec<Adjustment>, MarketError> {
        self.inner.supported_adjustments(route)
    }

    fn order_book_depth(&self, route: &VenueRoute) -> Result<u16, MarketError> {
        self.inner.order_book_depth(route)
    }
}

impl MarketDataSource for GatedPaginatedMarketHub {
    fn candles(&self, query: CandleQuery) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        let call_idx = {
            let mut counts = self
                .call_counts
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let entry = counts.entry(query.listing.clone()).or_insert(0);
            let cur = *entry;
            *entry += 1;
            cur
        };
        let gate = self
            .gates
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&(query.listing.clone(), call_idx));
        let all = self
            .inner
            .state
            .read()
            .candles
            .get(&query.listing)
            .cloned()
            .unwrap_or(Ok(Vec::new()));
        let limit = query.limit.min(self.page_size);
        Box::pin(async move {
            if let Some(notify) = gate {
                notify.notified().await;
            }
            let mut rows = all?;
            if let Some(end) = query.end {
                rows.retain(|c| c.open_time <= end);
            }
            if let Some(start) = query.start {
                rows.retain(|c| c.open_time >= start);
            }
            rows.sort_by_key(|c| c.open_time);
            if rows.len() > limit {
                let split = rows.len() - limit;
                rows = rows.split_off(split);
            }
            Ok(rows)
        })
    }

    fn subscribe_candles(
        &self,
        listing: ListingKey,
        timeframe: TimeFrame,
        adjustment: Adjustment,
    ) -> BoxFuture<'_, Result<DataStream<Candle>, MarketError>> {
        self.inner.subscribe_candles(listing, timeframe, adjustment)
    }

    fn order_book(
        &self,
        listing: ListingKey,
        depth: u16,
    ) -> BoxFuture<'_, Result<OrderBookSnapshot, MarketError>> {
        self.inner.order_book(listing, depth)
    }

    fn subscribe_order_book(
        &self,
        listing: ListingKey,
        depth: u16,
    ) -> BoxFuture<'_, Result<DataStream<OrderBookUpdate>, MarketError>> {
        self.inner.subscribe_order_book(listing, depth)
    }

    fn trades(
        &self,
        listing: ListingKey,
        limit: usize,
    ) -> BoxFuture<'_, Result<Vec<MarketTrade>, MarketError>> {
        self.inner.trades(listing, limit)
    }

    fn subscribe_trades(
        &self,
        listing: ListingKey,
    ) -> BoxFuture<'_, Result<DataStream<MarketTrade>, MarketError>> {
        self.inner.subscribe_trades(listing)
    }

    fn subscribe_force_orders(
        &self,
        route: VenueRoute,
    ) -> BoxFuture<'_, Result<DataStream<ForceOrder>, MarketError>> {
        self.inner.subscribe_force_orders(route)
    }

    fn ticker(&self, listing: ListingKey) -> BoxFuture<'_, Result<Ticker, MarketError>> {
        self.inner.ticker(listing)
    }

    fn all_tickers(&self, route: VenueRoute) -> BoxFuture<'_, Result<Vec<Ticker>, MarketError>> {
        self.inner.all_tickers(route)
    }

    fn subscribe_ticker(
        &self,
        listing: ListingKey,
    ) -> BoxFuture<'_, Result<DataStream<Ticker>, MarketError>> {
        self.inner.subscribe_ticker(listing)
    }

    fn open_interest(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<OpenInterestPoint>, MarketError>> {
        self.inner.open_interest(query)
    }

    fn top_trader_account_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.inner.top_trader_account_ratio(query)
    }

    fn top_trader_position_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.inner.top_trader_position_ratio(query)
    }

    fn long_short_account_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.inner.long_short_account_ratio(query)
    }

    fn taker_volume(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<TakerVolumePoint>, MarketError>> {
        self.inner.taker_volume(query)
    }

    fn prediction_events(
        &self,
        query: PredictionEventsQuery,
    ) -> BoxFuture<'_, Result<PredictionEventsPage, MarketError>> {
        self.inner.prediction_events(query)
    }

    fn prediction_event(
        &self,
        event: PredictionEventRef,
    ) -> BoxFuture<'_, Result<PredictionEventDetail, MarketError>> {
        self.inner.prediction_event(event)
    }

    fn prediction_series(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        range: PredictionRange,
    ) -> BoxFuture<'_, Result<Vec<PredictionSeries>, MarketError>> {
        self.inner.prediction_series(event, legs, range)
    }

    fn subscribe_prediction_series(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionSeries>>, MarketError>> {
        self.inner.subscribe_prediction_series(event, legs)
    }

    fn prediction_order_book(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<PredictionOrderBook, MarketError>> {
        self.inner.prediction_order_book(event, legs, leg)
    }

    fn subscribe_prediction_order_book(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionOrderBookUpdate>>, MarketError>> {
        self.inner.subscribe_prediction_order_book(event, legs, leg)
    }

    fn prediction_trades(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
        limit: usize,
    ) -> BoxFuture<'_, Result<Vec<PredictionTrade>, MarketError>> {
        self.inner.prediction_trades(event, legs, leg, limit)
    }

    fn subscribe_prediction_trades(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionTrade>>, MarketError>> {
        self.inner.subscribe_prediction_trades(event, legs, leg)
    }
}

#[test]
fn probe_pagination_race_fencing_across_toggle_symbol_market_and_view_switches() {
    let hub_slot: Arc<Mutex<Option<Arc<GatedPaginatedMarketHub>>>> = Arc::new(Mutex::new(None));
    let keys_slot: Arc<Mutex<Option<(ListingKey, ListingKey, ListingKey)>>> =
        Arc::new(Mutex::new(None));
    let hub_init = Arc::clone(&hub_slot);
    let keys_init = Arc::clone(&keys_slot);

    let pts: Vec<(i32, u16)> = (0..300)
        .map(|i| (END_DAY - 299 + i, 5000 + (i as u16 % 2000)))
        .collect();
    let snap = make_series_snap(Some(&pts), Some((&pts, true)));

    let mut harness = WidgetHarness::for_widget::<FearAndGreedWidget>(
        i18n_locales::catalog::embedded(),
        FearAndGreedConfig {
            range_preset: SentimentRangePreset::Y1,
            show_price_overlay: true,
            ..FearAndGreedConfig::default()
        },
        move |_rt, services, host| {
            let kytrix = Arc::new(InMemoryKytrixHub::new());
            kytrix.set_entitlements(Some(entitled()));
            kytrix.state.write().fear_and_greed = Ok(Some(snap));

            let inner = Arc::new(InMemoryMarketHub::new());
            let binance = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
            let lb_us = VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US);
            let btc = spot_listing(binance.clone(), "BTC", "USDT", "BTCUSDT");
            let eth = spot_listing(binance, "ETH", "USDT", "ETHUSDT");
            let spy = spot_listing(lb_us, "SPY", "USD", "SPY/USD");
            inner.set_catalog(Vec::new(), vec![btc.clone(), eth.clone(), spy.clone()]);
            inner.set_venue_state(VenueId::Binance, VenueLoadState::Loaded);
            inner.set_venue_state(VenueId::Longbridge, VenueLoadState::Loaded);

            let make_candles = |base: i64| -> Vec<Candle> {
                (0..300)
                    .map(|d| {
                        let close = Decimal::new(base + d, 0);
                        Candle {
                            open_time: ts_ms(i64::from(END_DAY - 299 + d as i32) * MS_PER_DAY),
                            open: close,
                            high: close,
                            low: close,
                            close,
                            volume: Decimal::ONE,
                            quote_volume: Decimal::ZERO,
                            is_closed: true,
                        }
                    })
                    .collect()
            };
            {
                let mut st = inner.state.write();
                st.candles.insert(btc.key.clone(), Ok(make_candles(60_000)));
                st.candles.insert(eth.key.clone(), Ok(make_candles(3_000)));
                st.candles.insert(spy.key.clone(), Ok(make_candles(500)));
            }

            let gated = Arc::new(GatedPaginatedMarketHub::new(inner, 100));
            services
                .insert::<dyn KytrixDataSource>(Arc::clone(&kytrix) as Arc<dyn KytrixDataSource>);
            services
                .insert::<dyn MarketDataSource>(Arc::clone(&gated) as Arc<dyn MarketDataSource>);
            services.insert::<dyn CatalogReader>(Arc::clone(&gated) as Arc<dyn CatalogReader>);
            services.insert::<dyn VenueDirectory>(Arc::clone(&gated) as Arc<dyn VenueDirectory>);
            host.venue_states.sync_from_directory(gated.as_ref());
            host.account.set(Some(SmolStr::new_static("race-acct")));

            *hub_init.lock().expect("hub") = Some(gated);
            *keys_init.lock().expect("keys") = Some((btc.key, eth.key, spy.key));
        },
    );
    let gated = hub_slot.lock().expect("hub").take().expect("init");
    let (btc_key, eth_key, spy_key) = keys_slot.lock().expect("keys").take().expect("keys");

    let btc_page1_gate = gated.hold_page(btc_key.clone(), 1);
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).price_status() == &PriceOverlayStatus::Loading(btc_key.clone())
            && widget_ref(h).active_price_series().is_some()
            && gated.calls_for(&btc_key) >= 2
    });

    harness
        .spy
        .queue_picker_selection(InstrumentSelection::new(eth_key.clone()));
    widget_ref(&harness).push_action(ViewAction::OpenOverlayPicker);
    harness.pump_frames(2, 16.6);
    btc_page1_gate.notify_one();
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).price_status() == &PriceOverlayStatus::Ready(eth_key.clone())
    });
    let eth_series = widget_ref(&harness).active_price_series().expect("eth");
    assert_eq!(eth_series.listing, eth_key);
    assert_eq!(eth_series.valid_count, 300);

    gated.reset_counts();
    widget_ref(&harness).push_action(ViewAction::TogglePriceOverlay);
    harness.pump_frames(2, 16.6);
    assert_eq!(
        widget_ref(&harness).price_status(),
        &PriceOverlayStatus::Disabled
    );
    assert!(widget_ref(&harness).active_price_series().is_none());

    harness.bump_catalog();
    harness.pump_frames(2, 16.6);
    let eth_toggle_gate = gated.hold_page(eth_key.clone(), 0);
    widget_ref(&harness).push_action(ViewAction::TogglePriceOverlay);
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).price_status() == &PriceOverlayStatus::Loading(eth_key.clone())
    });
    widget_ref(&harness).push_action(ViewAction::TogglePriceOverlay);
    harness.pump_frames(2, 16.6);
    assert_eq!(
        widget_ref(&harness).price_status(),
        &PriceOverlayStatus::Disabled
    );
    assert!(widget_ref(&harness).active_price_series().is_none());

    widget_ref(&harness).push_action(ViewAction::TogglePriceOverlay);
    harness.pump_frames(1, 16.6);
    widget_ref(&harness).push_action(ViewAction::TogglePriceOverlay);
    harness.pump_frames(1, 16.6);
    assert_eq!(
        widget_ref(&harness).price_status(),
        &PriceOverlayStatus::Disabled
    );
    assert!(widget_ref(&harness).active_price_series().is_none());
    eth_toggle_gate.notify_one();

    widget_ref(&harness).push_action(ViewAction::TogglePriceOverlay);
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).price_status() == &PriceOverlayStatus::Ready(eth_key.clone())
    });

    gated.reset_counts();
    let eth_p1_gate = gated.hold_page(eth_key.clone(), 1);
    harness.bump_catalog();
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).price_status() == &PriceOverlayStatus::Loading(eth_key.clone())
            && gated.calls_for(&eth_key) >= 2
    });

    harness.click_node(widget_ref(&harness).header_tabs()[1]);
    harness.pump_frames(2, 16.6);
    eth_p1_gate.notify_one();
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).price_status() == &PriceOverlayStatus::Ready(spy_key.clone())
    });
    let spy_series = widget_ref(&harness).active_price_series().expect("spy");
    assert_eq!(spy_series.listing, spy_key);
    assert_eq!(spy_series.market, SentimentMarket::UsStocks);

    gated.reset_counts();
    let spy_p1_gate = gated.hold_page(spy_key.clone(), 1);
    harness.bump_catalog();
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).price_status() == &PriceOverlayStatus::Loading(spy_key.clone())
            && gated.calls_for(&spy_key) >= 2
    });
    widget_ref(&harness).push_action(ViewAction::SelectUsView(UsStocksViewMode::Factors));
    harness.pump_frames(2, 16.6);
    spy_p1_gate.notify_one();
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).price_status() == &PriceOverlayStatus::Ready(spy_key.clone())
    });
    widget_ref(&harness).push_action(ViewAction::SelectUsView(UsStocksViewMode::Overview));
    harness.pump_frames(3, 16.6);
    assert_eq!(
        widget_ref(&harness)
            .active_price_series()
            .expect("spy after view roundtrip")
            .valid_count,
        300
    );
}

#[test]
fn probe_gap_day_tier2_left_pill_stay_hidden_and_reenter_same_day_triggers_tier3() {
    let pts: Vec<(i32, u16)> = (0..60)
        .map(|i| (END_DAY - 59 + i, 4500 + (i as u16 * 30)))
        .collect();
    let snap = make_series_snap(Some(&pts), Some((&pts, true)));

    let mut harness = WidgetHarness::for_widget::<FearAndGreedWidget>(
        i18n_locales::catalog::embedded(),
        FearAndGreedConfig {
            range_preset: SentimentRangePreset::All,
            show_price_overlay: true,
            ..FearAndGreedConfig::default()
        },
        move |_rt, services, host| {
            let kytrix = Arc::new(InMemoryKytrixHub::new());
            kytrix.set_entitlements(Some(entitled()));
            kytrix.state.write().fear_and_greed = Ok(Some(snap));

            let market = Arc::new(InMemoryMarketHub::new());
            let binance = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
            let btc = spot_listing(binance, "BTC", "USDT", "BTCUSDT");
            market.set_catalog(Vec::new(), vec![btc.clone()]);
            market.set_venue_state(VenueId::Binance, VenueLoadState::Loaded);
            let tail_candles: Vec<Candle> = (40..60)
                .map(|d| {
                    let close = Decimal::new(50_000 + d * 100, 0);
                    Candle {
                        open_time: ts_ms(i64::from(END_DAY - 59 + d as i32) * MS_PER_DAY),
                        open: close,
                        high: close,
                        low: close,
                        close,
                        volume: Decimal::ONE,
                        quote_volume: Decimal::ZERO,
                        is_closed: true,
                    }
                })
                .collect();
            market
                .state
                .write()
                .candles
                .insert(btc.key, Ok(tail_candles));

            services
                .insert::<dyn KytrixDataSource>(Arc::clone(&kytrix) as Arc<dyn KytrixDataSource>);
            services
                .insert::<dyn MarketDataSource>(Arc::clone(&market) as Arc<dyn MarketDataSource>);
            services.insert::<dyn CatalogReader>(Arc::clone(&market) as Arc<dyn CatalogReader>);
            services.insert::<dyn VenueDirectory>(Arc::clone(&market) as Arc<dyn VenueDirectory>);
            host.venue_states.sync_from_directory(market.as_ref());
            host.account.set(Some(SmolStr::new_static("gap-acct")));
        },
    );
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).active_price_series().is_some()
            && widget_ref(h).last_overview_base().is_some()
    });
    harness.pump_until_idle(60);

    let (plot_r, x_present, x_gap) = {
        let ov = widget_ref(&harness).overview_view().expect("ov");
        let base = widget_ref(&harness).last_overview_base().expect("base");
        let r = harness.rect_of(ov.chart.plot_host());
        (
            r,
            r.origin.x.0 + base.proj.index_to_x(50.0),
            r.origin.x.0 + base.proj.index_to_x(10.0),
        )
    };
    let y_mid = plot_r.origin.y.0 + plot_r.size.height.0 * 0.5;
    let y_alt = plot_r.origin.y.0 + plot_r.size.height.0 * 0.25;
    let y_alt2 = plot_r.origin.y.0 + plot_r.size.height.0 * 0.72;

    let _ = hover_frame(&mut harness, x_present, y_mid);
    {
        let ov = widget_ref(&harness).overview_view().expect("ov");
        let lp = ov.chart.hover_left_pill();
        let lp_txt_node = harness.window().children(lp)[0];
        assert!((harness.window().node_motion(lp).opacity.unwrap_or(0.0) - 1.0).abs() < 1e-4);
        assert!(!harness.window().text(lp_txt_node).unwrap_or("").is_empty());
    }

    let _ = hover_frame(&mut harness, x_gap, y_mid);
    let hover_updates_on_gap = widget_ref(&harness).hover_chart_updates();
    {
        let ov = widget_ref(&harness).overview_view().expect("ov");
        let lp = ov.chart.hover_left_pill();
        let lp_txt_node = harness.window().children(lp)[0];
        assert!(
            harness
                .window()
                .node_motion(lp)
                .opacity
                .unwrap_or(1.0)
                .abs()
                < 1e-4
        );
        assert_eq!(harness.window().text(lp_txt_node), Some(""));
    }

    let out_tier2 = hover_frame(&mut harness, x_gap, y_alt);
    assert!(!out_tier2.did_layout);
    assert!(out_tier2.did_paint);
    assert_eq!(
        widget_ref(&harness).hover_chart_updates(),
        hover_updates_on_gap
    );
    {
        let ov = widget_ref(&harness).overview_view().expect("ov");
        let lp = ov.chart.hover_left_pill();
        let lp_txt_node = harness.window().children(lp)[0];
        assert!(
            harness
                .window()
                .node_motion(lp)
                .opacity
                .unwrap_or(1.0)
                .abs()
                < 1e-4
        );
        assert_eq!(harness.window().text(lp_txt_node), Some(""));
        assert!(
            (harness
                .window()
                .node_motion(ov.chart.hover_right_pill())
                .opacity
                .unwrap_or(0.0)
                - 1.0)
                .abs()
                < 1e-4
        );
    }

    let _ = hover_frame(&mut harness, x_present, y_alt);
    {
        let ov = widget_ref(&harness).overview_view().expect("ov");
        let lp = ov.chart.hover_left_pill();
        let lp_txt_node = harness.window().children(lp)[0];
        assert!((harness.window().node_motion(lp).opacity.unwrap_or(0.0) - 1.0).abs() < 1e-4);
        assert!(!harness.window().text(lp_txt_node).unwrap_or("").is_empty());
    }

    let before_leave = widget_ref(&harness).hover_chart_updates();
    let _ = hover_frame(&mut harness, 4.0, 4.0);
    assert!(widget_ref(&harness).hover_chart_updates() > before_leave);
    {
        let ov = widget_ref(&harness).overview_view().expect("ov");
        assert!(
            harness
                .window()
                .node_motion(ov.chart.crosshair_h())
                .opacity
                .unwrap_or(1.0)
                .abs()
                < 1e-4
        );
    }

    let before_reenter = widget_ref(&harness).hover_chart_updates();
    let out_reenter = hover_frame(&mut harness, x_present, y_alt2);
    assert!(!out_reenter.did_layout);
    assert!(out_reenter.did_paint);
    assert!(widget_ref(&harness).hover_chart_updates() > before_reenter);
    {
        let ov = widget_ref(&harness).overview_view().expect("ov");
        assert!(
            (harness
                .window()
                .node_motion(ov.chart.crosshair_h())
                .opacity
                .unwrap_or(0.0)
                - 1.0)
                .abs()
                < 1e-4
        );
        assert!(
            (harness
                .window()
                .node_motion(ov.chart.hover_left_pill())
                .opacity
                .unwrap_or(0.0)
                - 1.0)
                .abs()
                < 1e-4
        );
    }

    let _ = hover_frame(&mut harness, x_present, plot_r.origin.y.0 + 4.0);
    let before_reenter_hud = widget_ref(&harness).hover_chart_updates();
    let _ = hover_frame(&mut harness, x_present, y_mid);
    assert!(widget_ref(&harness).hover_chart_updates() > before_reenter_hud);
    {
        let ov = widget_ref(&harness).overview_view().expect("ov");
        assert!(
            (harness
                .window()
                .node_motion(ov.chart.crosshair_h())
                .opacity
                .unwrap_or(0.0)
                - 1.0)
                .abs()
                < 1e-4
        );
    }

    harness.click_node(widget_ref(&harness).header_tabs()[1]);
    harness.pump_frames(2, 16.6);
    widget_ref(&harness).push_action(ViewAction::SelectUsView(UsStocksViewMode::Factors));
    harness.pump_frames(4, 16.6);
    let (f_plot_r, f_x) = {
        let fv = widget_ref(&harness).factors_view().expect("factors");
        let base = widget_ref(&harness).last_factor_base().expect("fbase");
        let r = harness.rect_of(fv.chart.plot_host());
        (r, r.origin.x.0 + base.proj.index_to_x(30.0))
    };
    let f_y1 = f_plot_r.origin.y.0 + f_plot_r.size.height.0 * 0.35;
    let f_y2 = f_plot_r.origin.y.0 + f_plot_r.size.height.0 * 0.70;
    let _ = hover_frame(&mut harness, f_x, f_y1);
    let _ = hover_frame(&mut harness, 4.0, 4.0);
    let f_before_reenter = widget_ref(&harness).factor_hover_updates();
    let _ = hover_frame(&mut harness, f_x, f_y2);
    assert!(widget_ref(&harness).factor_hover_updates() > f_before_reenter);
    {
        let fv = widget_ref(&harness).factors_view().expect("factors");
        assert!(
            (harness
                .window()
                .node_motion(fv.chart.crosshair_h())
                .opacity
                .unwrap_or(0.0)
                - 1.0)
                .abs()
                < 1e-4
        );
    }
}

#[test]
fn probe_rapid_wheel_delta_x_and_delta_y_zoom_consistency() {
    let pts: Vec<(i32, u16)> = (0..360)
        .map(|i| (END_DAY - 359 + i, 4000 + (i as u16 * 10)))
        .collect();
    let (mut harness, _rig) = spawn_probe_harness(
        Ok(make_series_snap(Some(&pts), Some((&pts, true)))),
        FearAndGreedConfig {
            range_preset: SentimentRangePreset::All,
            ..FearAndGreedConfig::default()
        },
        2,
    );
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).last_overview_base().is_some()
    });
    harness.pump_until_idle(60);

    let plot_r = harness.rect_of(
        widget_ref(&harness)
            .overview_view()
            .expect("ov")
            .chart
            .plot_host(),
    );
    let mx = plot_r.origin.x.0 + plot_r.size.width.0 * 0.5;
    let my = plot_r.origin.y.0 + plot_r.size.height.0 * 0.5;

    let span0 = {
        let vp = widget_ref(&harness).active_viewport();
        vp.end_idx - vp.start_idx
    };

    for _ in 0..5 {
        harness.wheel_px(mx, my, -60.0, 0.0, Default::default());
    }
    let span_dx_in = {
        let vp = widget_ref(&harness).active_viewport();
        assert!(vp.start_idx >= 0.0 && vp.end_idx <= 359.0 && vp.end_idx > vp.start_idx);
        vp.end_idx - vp.start_idx
    };
    assert!(span_dx_in < span0);

    for _ in 0..3 {
        harness.wheel_px(mx, my, 60.0, 0.0, Default::default());
    }
    let span_dx_out = {
        let vp = widget_ref(&harness).active_viewport();
        vp.end_idx - vp.start_idx
    };
    assert!(span_dx_out > span_dx_in);

    for _ in 0..5 {
        harness.wheel_px(mx, my, 0.0, -60.0, Default::default());
    }
    let span_dy_in = {
        let vp = widget_ref(&harness).active_viewport();
        assert!(vp.start_idx >= 0.0 && vp.end_idx <= 359.0 && vp.end_idx > vp.start_idx);
        vp.end_idx - vp.start_idx
    };
    assert!(span_dy_in < span_dx_out);

    for _ in 0..10 {
        harness.wheel_px(mx, my, 0.0, 60.0, Default::default());
    }
    let span_dy_out = {
        let vp = widget_ref(&harness).active_viewport();
        assert!(vp.start_idx >= 0.0 && vp.end_idx <= 359.0 && vp.end_idx > vp.start_idx);
        vp.end_idx - vp.start_idx
    };
    assert!(span_dy_out > span_dy_in);
}

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use data_core::{download::BoxFuture, stream::DataStream, time::UnixMillis};
use i18n::locale::Locale;
use kytrix_model::{
    domains::{
        CalendarDate, CnnIndicatorKind, CnnIndicatorPoint, CnnIndicatorSeries, CryptoEtfSnapshot,
        CryptoFearAndGreedSeries, EconomicCalendarDetail, EconomicCalendarRange,
        EconomicCalendarSnapshot, FearAndGreedHistoryPoint,
        FearAndGreedSnapshot as ModelFearAndGreedSnapshot, FiniteF64, MarketIndexEvent,
        MarketIndicesCatalog, NewsEvent, OptFiniteF64, UsStocksFearAndGreedSeries, WalletChain,
        WalletSelection, WalletTransfer, XFeedEvent, XPostsBatch, XSelection, XUserProfile,
    },
    error::{KytrixError, MutationOutcome},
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
    venue::{
        BINANCE_SPOT, CapabilityId, CapabilitySet, LONGBRIDGE_US, VenueId, VenueMask, VenueRoute,
    },
};
use rust_decimal::Decimal;
use smol_str::SmolStr;
use time::UtcOffset;
use tokio::sync::{Notify, watch};
use ui::{canvas::CanvasLayer, color::Color, math::px, theme::Theme};
use widget::{
    contract::Widget,
    descriptor::{InstrumentRole, WidgetCategory},
    headless::{
        assertions::{
            assert_contains_text, assert_no_visible_text_overlap, assert_non_zero_area,
            assert_not_contains_text, find_node_by_text,
        },
        harness::WidgetHarness,
    },
    persistence::{VersionedWidgetConfig, WidgetConfig},
    services::{InstrumentPickerPurpose, VenueHostRequest},
};
use widget_fear_and_greed::{
    analytics::MS_PER_DAY,
    config::{FearAndGreedConfig, SentimentMarket, SentimentRangePreset, UsStocksViewMode},
    model::MISSING_VALUE,
    service::PriceOverlayStatus,
    view::shell::{RANGE_SELECT_BREAKPOINT_W_PX, ViewAction, WIDE_TOP_BREAKPOINT_PX},
    widget::FearAndGreedWidget,
};

const END_EPOCH_DAY: i32 = 20_550;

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

fn entitled(allowed: bool) -> SessionEntitlements {
    SessionEntitlements {
        revision: 1,
        plan: if allowed {
            PlanCode::Pro
        } else {
            PlanCode::Free
        },
        features: PlanFeatures {
            fear_and_greed: allowed,
            ..PlanFeatures::default()
        },
        next_change_at: None,
    }
}

fn build_snapshot(
    include_us: bool,
    len: usize,
    latest_crypto_bps: u16,
) -> ModelFearAndGreedSnapshot {
    let start_day = END_EPOCH_DAY - (len as i32) + 1;
    let crypto_hist: Vec<FearAndGreedHistoryPoint> = (0..len)
        .map(|i| {
            let score_bps = if i + 1 == len {
                latest_crypto_bps
            } else if i == len.saturating_sub(200) {
                1100
            } else if i == len.saturating_sub(120) {
                9200
            } else {
                3500 + ((i as u16 * 37) % 4000)
            };
            FearAndGreedHistoryPoint {
                date: day_date(start_day + i as i32),
                score_bps,
            }
        })
        .collect();

    let us_stocks = include_us.then(|| {
        let us_hist: Vec<FearAndGreedHistoryPoint> = (0..len)
            .map(|i| FearAndGreedHistoryPoint {
                date: day_date(start_day + i as i32),
                score_bps: 4200 + ((i as u16 * 29) % 3600),
            })
            .collect();
        let indicators: Vec<CnnIndicatorSeries> = CnnIndicatorKind::ALL
            .iter()
            .enumerate()
            .map(|(k_idx, &kind)| {
                let ind_hist: Vec<CnnIndicatorPoint> = (0..260)
                    .map(|j| {
                        let day = END_EPOCH_DAY - 259 + j;
                        let val = 100.0 + f64::from(j) * 0.4 + (k_idx as f64) * 5.0;
                        let reference = OptFiniteF64::from_option(
                            matches!(
                                kind,
                                CnnIndicatorKind::MarketMomentumSp500
                                    | CnnIndicatorKind::MarketVolatilityVix
                            )
                            .then_some(val - 3.5),
                        )
                        .expect("finite");
                        CnnIndicatorPoint {
                            date: day_date(day),
                            value: FiniteF64::new(val).expect("finite"),
                            reference,
                        }
                    })
                    .collect();
                CnnIndicatorSeries {
                    kind,
                    current_score_bps: 5200 + (k_idx as u16) * 300,
                    latest_value: OptFiniteF64::from_option(ind_hist.last().map(|p| p.value.get()))
                        .expect("finite"),
                    history: ind_hist,
                    updated_at_ms: ts_ms(i64::from(END_EPOCH_DAY) * MS_PER_DAY),
                }
            })
            .collect();
        UsStocksFearAndGreedSeries {
            current_score_bps: us_hist.last().map_or(5500, |p| p.score_bps),
            history: us_hist,
            indicators,
            updated_at_ms: ts_ms(i64::from(END_EPOCH_DAY) * MS_PER_DAY),
        }
    });

    ModelFearAndGreedSnapshot {
        crypto: Some(CryptoFearAndGreedSeries {
            current_score_bps: latest_crypto_bps,
            history: crypto_hist,
            updated_at_ms: ts_ms(i64::from(END_EPOCH_DAY) * MS_PER_DAY),
        }),
        us_stocks,
        updated_at_ms: ts_ms(i64::from(END_EPOCH_DAY) * MS_PER_DAY),
    }
}

struct GatedHub {
    hub: InMemoryKytrixHub,
    fetch_gate: Mutex<Option<Arc<Notify>>>,
}

impl GatedHub {
    fn new(initial: Result<ModelFearAndGreedSnapshot, KytrixError>) -> Self {
        let hub = InMemoryKytrixHub::new();
        hub.state.write().fear_and_greed = initial.map(Some);
        Self {
            hub,
            fetch_gate: Mutex::new(None),
        }
    }

    fn hold_next_fetch(&self) -> Arc<Notify> {
        let notify = Arc::new(Notify::new());
        *self
            .fetch_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::clone(&notify));
        notify
    }
}

impl KytrixDataSource for GatedHub {
    fn account_portal_url(&self) -> &str {
        self.hub.account_portal_url()
    }

    fn subscribe_entitlements(&self) -> watch::Receiver<Option<SessionEntitlements>> {
        self.hub.subscribe_entitlements()
    }

    fn subscribe_crypto_etf(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<CryptoEtfSnapshot>, KytrixError>> {
        self.hub.subscribe_crypto_etf()
    }

    fn subscribe_market_indices_catalog(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<MarketIndicesCatalog>, KytrixError>> {
        self.hub.subscribe_market_indices_catalog()
    }

    fn subscribe_economic_calendar(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<EconomicCalendarSnapshot>, KytrixError>> {
        self.hub.subscribe_economic_calendar()
    }

    fn fetch_economic_calendar_range(
        &self,
        from: CalendarDate,
        to: CalendarDate,
    ) -> BoxFuture<'_, Result<EconomicCalendarRange, KytrixError>> {
        self.hub.fetch_economic_calendar_range(from, to)
    }

    fn fetch_economic_calendar_detail(
        &self,
        event_id: SmolStr,
        series_id: Option<SmolStr>,
        history_limit: Option<u16>,
    ) -> BoxFuture<'_, Result<EconomicCalendarDetail, KytrixError>> {
        self.hub
            .fetch_economic_calendar_detail(event_id, series_id, history_limit)
    }

    fn subscribe_fear_and_greed(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<ModelFearAndGreedSnapshot>, KytrixError>> {
        let gate = self
            .fetch_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        Box::pin(async move {
            if let Some(notify) = gate {
                notify.notified().await;
            }
            self.hub.subscribe_fear_and_greed().await
        })
    }

    fn subscribe_news(&self) -> BoxFuture<'_, Result<DataStream<NewsEvent>, KytrixError>> {
        self.hub.subscribe_news()
    }

    fn subscribe_market_indices(
        &self,
        codes: Vec<SmolStr>,
    ) -> BoxFuture<'_, Result<DataStream<MarketIndexEvent>, KytrixError>> {
        self.hub.subscribe_market_indices(codes)
    }

    fn wallet_selections(
        &self,
        chain: WalletChain,
    ) -> BoxFuture<'_, Result<Vec<WalletSelection>, KytrixError>> {
        self.hub.wallet_selections(chain)
    }

    fn add_wallet_selection(
        &self,
        chain: WalletChain,
        address: SmolStr,
    ) -> BoxFuture<'_, MutationOutcome<Vec<WalletSelection>>> {
        self.hub.add_wallet_selection(chain, address)
    }

    fn remove_wallet_selection(
        &self,
        chain: WalletChain,
        address: SmolStr,
    ) -> BoxFuture<'_, MutationOutcome<Vec<WalletSelection>>> {
        self.hub.remove_wallet_selection(chain, address)
    }

    fn subscribe_wallet_transfers(
        &self,
        chain: WalletChain,
    ) -> BoxFuture<'_, Result<DataStream<WalletTransfer>, KytrixError>> {
        self.hub.subscribe_wallet_transfers(chain)
    }

    fn resolve_x_handle(
        &self,
        handle_or_url: SmolStr,
    ) -> BoxFuture<'_, Result<XUserProfile, KytrixError>> {
        self.hub.resolve_x_handle(handle_or_url)
    }

    fn x_selections(&self) -> BoxFuture<'_, Result<Vec<XSelection>, KytrixError>> {
        self.hub.x_selections()
    }

    fn add_x_selection(&self, x_user_id: u64) -> BoxFuture<'_, MutationOutcome<Vec<XSelection>>> {
        self.hub.add_x_selection(x_user_id)
    }

    fn remove_x_selection(
        &self,
        x_user_id: u64,
    ) -> BoxFuture<'_, MutationOutcome<Vec<XSelection>>> {
        self.hub.remove_x_selection(x_user_id)
    }

    fn fetch_x_posts(
        &self,
        x_user_id: Option<u64>,
        limit: Option<u16>,
    ) -> BoxFuture<'_, Result<XPostsBatch, KytrixError>> {
        self.hub.fetch_x_posts(x_user_id, limit)
    }

    fn subscribe_x(&self) -> BoxFuture<'_, Result<DataStream<XFeedEvent>, KytrixError>> {
        self.hub.subscribe_x()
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

fn make_daily_candles(len: usize, start_price: i64) -> Vec<Candle> {
    let start_day = END_EPOCH_DAY - (len as i32) + 1;
    (0..len)
        .map(|i| {
            let close = start_price + (i as i64) * 10;
            Candle {
                open_time: ts_ms(i64::from(start_day + i as i32) * MS_PER_DAY),
                open: Decimal::new(close - 5, 0),
                high: Decimal::new(close + 15, 0),
                low: Decimal::new(close - 15, 0),
                close: Decimal::new(close, 0),
                volume: Decimal::ONE,
                quote_volume: Decimal::ZERO,
                is_closed: true,
            }
        })
        .collect()
}

struct Rig {
    kytrix: Arc<GatedHub>,
    market: Arc<InMemoryMarketHub>,
    btc_key: ListingKey,
    eth_key: ListingKey,
    spy_key: ListingKey,
}

fn spawn_rig(
    initial: Result<ModelFearAndGreedSnapshot, KytrixError>,
    signed_in: bool,
    with_market_hub: bool,
    config: FearAndGreedConfig,
) -> (WidgetHarness, Rig) {
    let rig_slot: Arc<Mutex<Option<Rig>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let harness = WidgetHarness::for_widget::<FearAndGreedWidget>(
        i18n_locales::catalog::embedded(),
        config,
        move |_rt, services, host| {
            let kytrix = Arc::new(GatedHub::new(initial));
            let market = Arc::new(InMemoryMarketHub::new());
            let binance = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
            let lb_us = VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US);
            let btc = spot_listing(binance.clone(), "BTC", "USDT", "BTCUSDT");
            let eth = spot_listing(binance, "ETH", "USDT", "ETHUSDT");
            let spy = spot_listing(lb_us, "SPY", "USD", "SPY/USD");

            if with_market_hub {
                market.set_catalog(Vec::new(), vec![eth.clone(), btc.clone(), spy.clone()]);
                market.set_venue_state(VenueId::Binance, VenueLoadState::Loaded);
                market.set_venue_state(VenueId::Longbridge, VenueLoadState::Loaded);
                {
                    let mut st = market.state.write();
                    st.candles
                        .insert(btc.key.clone(), Ok(make_daily_candles(500, 50_000)));
                    st.candles
                        .insert(eth.key.clone(), Ok(make_daily_candles(500, 2_500)));
                    st.candles
                        .insert(spy.key.clone(), Ok(make_daily_candles(500, 500)));
                }
                services.insert::<dyn MarketDataSource>(
                    Arc::clone(&market) as Arc<dyn MarketDataSource>
                );
                services.insert::<dyn CatalogReader>(Arc::clone(&market) as Arc<dyn CatalogReader>);
                services
                    .insert::<dyn VenueDirectory>(Arc::clone(&market) as Arc<dyn VenueDirectory>);
                host.venue_states.sync_from_directory(market.as_ref());
            }

            services
                .insert::<dyn KytrixDataSource>(Arc::clone(&kytrix) as Arc<dyn KytrixDataSource>);
            if signed_in {
                host.account.set(Some(SmolStr::new_static("test-acct")));
            }
            *rig_init.lock().expect("rig") = Some(Rig {
                kytrix,
                market,
                btc_key: btc.key,
                eth_key: eth.key,
                spy_key: spy.key,
            });
        },
    );
    let rig = rig_slot.lock().expect("rig").take().expect("rig init");
    (harness, rig)
}

fn widget_ref(h: &WidgetHarness) -> &FearAndGreedWidget {
    h.manager
        .stage()
        .pane_widget_ref::<FearAndGreedWidget>(&h.primary_pane)
        .expect("fear_and_greed widget")
}

#[test]
fn descriptor_and_config_schema_v2_and_zero_toasts() {
    assert_eq!(
        FearAndGreedWidget::DESCRIPTOR.id.as_str(),
        "kytrix.fear_and_greed"
    );
    assert_eq!(
        FearAndGreedWidget::DESCRIPTOR.category,
        WidgetCategory::Macro
    );
    assert_eq!(
        FearAndGreedWidget::DESCRIPTOR.instrument_role,
        InstrumentRole::None
    );
    assert_eq!(FearAndGreedConfig::SCHEMA_VERSION.get(), 2);

    let cfg = FearAndGreedConfig {
        active_market: SentimentMarket::UsStocks,
        us_view: UsStocksViewMode::Factors,
        range_preset: SentimentRangePreset::D90,
        show_price_overlay: true,
        price_log_scale: true,
        ..FearAndGreedConfig::default()
    };
    let encoded = VersionedWidgetConfig::encode(&cfg).expect("encode");
    let decoded: FearAndGreedConfig = encoded.decode().expect("decode");
    assert_eq!(decoded, cfg);
}

#[test]
fn logged_out_and_entitlement_gating_transition_to_live_data() {
    let (mut harness, rig) = spawn_rig(
        Ok(build_snapshot(true, 450, 7400)),
        false,
        false,
        FearAndGreedConfig::default(),
    );
    rig.kytrix.hub.set_entitlements(Some(entitled(false)));
    harness.pump_frames(4, 16.6);
    assert!(widget_ref(&harness).snapshot().is_none());

    harness.set_account(Some("user-1"));
    harness.pump_until(Duration::from_secs(2), |h| !h.visible_texts().is_empty());
    assert!(widget_ref(&harness).snapshot().is_none());

    rig.kytrix.hub.set_entitlements(Some(entitled(true)));
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).snapshot().is_some()
    });
    assert_contains_text(harness.window(), "74");
    assert!(harness.spy.toasts().is_empty());
}

#[test]
fn dual_market_tabs_partial_availability_and_factors_master_detail() {
    let (mut harness, rig) = spawn_rig(
        Ok(build_snapshot(false, 450, 6800)),
        true,
        false,
        FearAndGreedConfig::default(),
    );
    rig.kytrix.hub.set_entitlements(Some(entitled(true)));
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).snapshot().is_some()
    });
    harness.pump_until_idle(60);

    let us_tab = widget_ref(&harness).header_tabs()[1];
    harness.click_node(us_tab);
    harness.pump_frames(3, 16.6);
    assert_eq!(
        widget_ref(&harness).config().active_market,
        SentimentMarket::UsStocks
    );
    assert!(widget_ref(&harness).overview_view().is_none());

    let crypto_tab = widget_ref(&harness).header_tabs()[0];
    harness.click_node(crypto_tab);
    harness.pump_frames(3, 16.6);
    assert!(widget_ref(&harness).overview_view().is_some());

    widget_ref(&harness).push_action(ViewAction::ToggleCrossMarket);
    harness.pump_frames(3, 16.6);
    assert!(!widget_ref(&harness).config().show_cross_market);

    let full = build_snapshot(true, 450, 7100);
    {
        let mut st = rig.kytrix.hub.state.write();
        st.fear_and_greed = Ok(Some(full.clone()));
        for prod in &st.fear_and_greed_producers {
            let _ = prod.try_push(full.clone());
        }
    }
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h)
            .snapshot()
            .is_some_and(|s| s.has_market(SentimentMarket::UsStocks))
    });

    harness.click_node(widget_ref(&harness).header_tabs()[1]);
    harness.pump_frames(3, 16.6);
    assert!(widget_ref(&harness).overview_view().is_some());

    let factors_btn = widget_ref(&harness).toolbar().us_view_seg.buttons()[1];
    harness.click_node(factors_btn);
    harness.pump_frames(4, 16.6);
    assert_eq!(
        widget_ref(&harness).config().us_view,
        UsStocksViewMode::Factors
    );
    assert!(widget_ref(&harness).factors_view().is_some());

    widget_ref(&harness).push_action(ViewAction::SelectCnnIndicator(
        CnnIndicatorKind::MarketVolatilityVix,
    ));
    harness.pump_frames(3, 16.6);
    assert_eq!(
        widget_ref(&harness).config().selected_cnn_indicator,
        CnnIndicatorKind::MarketVolatilityVix
    );

    let factor_plot = widget_ref(&harness)
        .factors_view()
        .expect("factors")
        .chart
        .plot_host();
    let rect = harness.rect_of(factor_plot);
    harness.hover(
        rect.origin.x.value() + rect.size.width.value() * 0.65,
        rect.origin.y.value() + rect.size.height.value() * 0.5,
    );
    assert!(widget_ref(&harness).factor_hover_updates() > 0);
    assert!(harness.spy.toasts().is_empty());
}

#[test]
fn presets_zoom_pan_locate_row_price_overlay_and_disconnect() {
    let (mut harness, rig) = spawn_rig(
        Ok(build_snapshot(true, 450, 7200)),
        true,
        true,
        FearAndGreedConfig::default(),
    );
    rig.kytrix.hub.set_entitlements(Some(entitled(true)));
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).snapshot().is_some()
    });

    let d30_btn = widget_ref(&harness).toolbar().range_seg.buttons()[0];
    harness.click_node(d30_btn);
    harness.pump_frames(3, 16.6);
    assert_eq!(
        widget_ref(&harness).config().range_preset,
        SentimentRangePreset::D30
    );

    let plot_node = widget_ref(&harness)
        .overview_view()
        .expect("ov")
        .chart
        .plot_host();
    let plot_rect = harness.rect_of(plot_node);
    let mid_x = plot_rect.origin.x.value() + plot_rect.size.width.value() * 0.5;
    let mid_y = plot_rect.origin.y.value() + plot_rect.size.height.value() * 0.5;

    harness.wheel_px(mid_x, mid_y, 0.0, -120.0, Default::default());
    let span_after_zoom = {
        let vp = widget_ref(&harness).active_viewport();
        vp.end_idx - vp.start_idx
    };
    assert!(span_after_zoom < 30.0);

    harness.wheel_px(mid_x, mid_y, 0.0, 120.0, Default::default());
    let span_after_zoom_out = {
        let vp = widget_ref(&harness).active_viewport();
        vp.end_idx - vp.start_idx
    };
    assert!(span_after_zoom_out > span_after_zoom);

    harness.wheel_px(mid_x, mid_y, 0.0, -120.0, Default::default());

    harness.drag((mid_x, mid_y), (mid_x + 90.0, mid_y), 3);
    assert!(!widget_ref(&harness).active_viewport().is_following_latest);

    let jump_btn = widget_ref(&harness)
        .overview_view()
        .expect("ov")
        .chart
        .jump_latest_btn()
        .expect("jump_latest");
    harness.click_node(jump_btn);
    harness.pump_frames(3, 16.6);
    assert!(widget_ref(&harness).active_viewport().is_at_latest());

    let yearly_low_text = harness
        .host
        .language
        .text("widget.fear_and_greed.yearly_low");
    if find_node_by_text(harness.window(), yearly_low_text.as_str()).is_some() {
        harness.click_text(yearly_low_text.as_str());
    } else {
        widget_ref(&harness).push_action(ViewAction::LocateHistoryIdx(250));
    }
    harness.pump_frames(3, 16.6);
    assert!(matches!(
        widget_ref(&harness).config().range_preset,
        SentimentRangePreset::Y1 | SentimentRangePreset::All
    ));

    widget_ref(&harness).push_action(ViewAction::TogglePriceOverlay);
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).active_price_series().is_some()
    });
    assert_eq!(
        widget_ref(&harness).price_status(),
        &PriceOverlayStatus::Ready(rig.btc_key.clone())
    );

    harness
        .spy
        .queue_picker_selection(InstrumentSelection::new(rig.eth_key.clone()));
    widget_ref(&harness).push_action(ViewAction::OpenOverlayPicker);
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).price_status() == &PriceOverlayStatus::Ready(rig.eth_key.clone())
    });

    widget_ref(&harness).push_action(ViewAction::SetPriceLogScale(true));
    harness.pump_frames(2, 16.6);
    assert!(widget_ref(&harness).config().price_log_scale);
    assert!(
        widget_ref(&harness)
            .last_overview_base()
            .and_then(|b| b.price_bounds)
            .is_some_and(|(_, _, is_log)| is_log)
    );

    harness.sync_venue_directory(rig.market.as_ref());
    harness.click_node(widget_ref(&harness).header_tabs()[1]);
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).price_status() == &PriceOverlayStatus::Ready(rig.spy_key.clone())
    });

    rig.market
        .set_venue_state(VenueId::Longbridge, VenueLoadState::Unloaded);
    harness.sync_venue_directory(rig.market.as_ref());
    harness.pump_frames(4, 16.6);
    assert_eq!(
        widget_ref(&harness).price_status(),
        &PriceOverlayStatus::NeedsConnect(VenueId::Longbridge)
    );
    assert!(widget_ref(&harness).overview_view().is_some());
    assert!(harness.spy.toasts().is_empty());
}

#[test]
fn responsive_tiers_ui_gates_and_warm_rehydration() {
    let (mut harness, rig) = spawn_rig(
        Ok(build_snapshot(true, 450, 6200)),
        true,
        false,
        FearAndGreedConfig::default(),
    );
    rig.kytrix.hub.set_entitlements(Some(entitled(true)));
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).snapshot().is_some()
    });

    assert!(widget_ref(&harness).overview_view().expect("ov").wide_top);
    const {
        assert!(WIDE_TOP_BREAKPOINT_PX == 640.0);
        assert!(RANGE_SELECT_BREAKPOINT_W_PX == 440.0);
    }

    harness.resize(600.0, 720.0);
    harness.pump_frames(2, 16.6);
    assert!(!widget_ref(&harness).overview_view().expect("ov").wide_top);

    harness.resize(400.0, 720.0);
    harness.pump_frames(2, 16.6);
    assert!(!widget_ref(&harness).overview_view().expect("ov").wide_top);
    assert!(
        harness
            .rect_of(widget_ref(&harness).toolbar().range_select_slot)
            .size
            .width
            .0
            > 0.0
    );

    harness.resize(1280.0, 800.0);
    harness.pump_frames(2, 16.6);
    harness.run_standard_ui_gates();

    let ws1 = harness.manager.entries()[0].id.clone();
    let ws2 = {
        let (win, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("win");
        harness
            .manager
            .add_workspace("Temp", win, reactive, &harness.registry, &harness.host)
            .expect("ws2")
    };
    harness.pump_frames(2, 16.6);
    assert_not_contains_text(harness.window(), "62");

    let gate = rig.kytrix.hold_next_fetch();
    {
        let (win, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("win");
        assert!(harness.manager.switch_workspace(
            &ws1,
            win,
            reactive,
            &harness.registry,
            &harness.host,
        ));
    }
    harness.pump_frames(3, 16.6);
    assert!(widget_ref(&harness).snapshot().is_some());
    assert_contains_text(harness.window(), "62");
    let _ = px(1.0);
    let _ = ws2;
    gate.notify_one();
}

fn count_hover_discs(h: &WidgetHarness, node: ui::tree::NodeId) -> usize {
    h.window().canvas_content(node).map_or(0, |c| {
        c.layers
            .iter()
            .map(|l| match l {
                CanvasLayer::Discs(d) => d.len(),
                _ => 0,
            })
            .sum()
    })
}

fn is_valid_hms_timestamp(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 19
        && b[4] == b'-'
        && b[7] == b'-'
        && b[10] == b' '
        && b[13] == b':'
        && b[16] == b':'
        && b.iter()
            .enumerate()
            .all(|(i, c)| matches!(i, 4 | 7 | 10 | 13 | 16) || c.is_ascii_digit())
}

#[test]
fn lock_1_to_4_layout_transparent_surfaces_ghost_dots_and_hud_legend() {
    let (mut harness, rig) = spawn_rig(
        Ok(build_snapshot(true, 450, 7200)),
        true,
        true,
        FearAndGreedConfig::default(),
    );
    rig.kytrix.hub.set_entitlements(Some(entitled(true)));
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).snapshot().is_some() && widget_ref(h).last_overview_base().is_some()
    });
    harness.pump_until_idle(60);

    {
        let ov = widget_ref(&harness).overview_view().expect("ov");
        assert!(ov.wide_top);
        let gauge_r = harness.rect_of(ov.gauge_card);
        let kpi_r = harness.rect_of(ov.kpi_grid);
        let plot_r = harness.rect_of(ov.chart.plot_host());
        assert!(
            gauge_r.origin.x.0 + gauge_r.size.width.0 <= kpi_r.origin.x.0 + 1.0,
            "wide layout: gauge_card must sit to the left of kpi_grid"
        );
        assert!(
            gauge_r.origin.y.0 + gauge_r.size.height.0 <= plot_r.origin.y.0 + 1.0,
            "gauge_card must sit above chart plot"
        );
        assert!(
            kpi_r.origin.y.0 + kpi_r.size.height.0 <= plot_r.origin.y.0 + 1.0,
            "kpi_grid must sit above chart plot"
        );
        for card in &ov.kpi_cards {
            assert_non_zero_area(harness.window(), card.root);
            let cr = harness.rect_of(card.root);
            assert!(cr.origin.y.0 + cr.size.height.0 <= plot_r.origin.y.0 + 1.0);
        }

        let ts_node = ov.updated_at_node;
        let ts_utc = harness
            .window()
            .text(ts_node)
            .expect("updated_at text")
            .to_owned();
        assert!(
            is_valid_hms_timestamp(&ts_utc),
            "expected YYYY-MM-DD HH:MM:SS timestamp, got {ts_utc:?}"
        );

        let win = harness.window();
        for node in [ov.chart.plot_host(), ov.chart.root(), ov.dist_strip] {
            let vis = win.visual_style(node).expect("visual style");
            assert_eq!(
                vis.background,
                Color::TRANSPARENT,
                "surface {node:?} must have transparent background"
            );
        }

        let legend_bar = ov.chart.legend_bar();
        assert!(win.is_pointer_transparent(legend_bar));
        let leg_r = harness.rect_of(legend_bar);
        assert!(leg_r.size.width.0 > 0.0 && leg_r.size.height.0 > 0.0);
        assert!(leg_r.origin.x.0 >= plot_r.origin.x.0 - 1.0);
        assert!(leg_r.origin.y.0 >= plot_r.origin.y.0 - 1.0);
        assert!(leg_r.origin.y.0 < plot_r.origin.y.0 + 40.0);
    }

    let ts_before = {
        let node = widget_ref(&harness)
            .overview_view()
            .expect("ov")
            .updated_at_node;
        harness.window().text(node).expect("ts").to_owned()
    };
    harness.set_time_zone(UtcOffset::from_hms(8, 0, 0).expect("utc+8"));
    harness.pump_frames(2, 16.6);
    {
        let ov = widget_ref(&harness).overview_view().expect("ov");
        let ts_after = harness
            .window()
            .text(ov.updated_at_node)
            .expect("ts")
            .to_owned();
        assert!(is_valid_hms_timestamp(&ts_after));
        assert_ne!(ts_after, ts_before);
        let tip = harness
            .window()
            .resolve_tooltip(ov.updated_at_node)
            .expect("updated_at tooltip");
        assert!(tip.text.contains("UTC+08:00"));
    }

    harness.resize(520.0, 800.0);
    harness.pump_frames(2, 16.6);
    {
        let ov = widget_ref(&harness).overview_view().expect("ov");
        assert!(!ov.wide_top);
        let gauge_r = harness.rect_of(ov.gauge_card);
        let kpi_r = harness.rect_of(ov.kpi_grid);
        let plot_r = harness.rect_of(ov.chart.plot_host());
        assert!(
            kpi_r.origin.y.0 >= gauge_r.origin.y.0 + gauge_r.size.height.0 - 1.0,
            "narrow layout: kpi_grid must stack below gauge_card"
        );
        for card in &ov.kpi_cards {
            let cr = harness.rect_of(card.root);
            assert!(cr.origin.y.0 + cr.size.height.0 <= plot_r.origin.y.0 + 1.0);
        }
    }
    harness.resize(1280.0, 800.0);
    harness.pump_frames(2, 16.6);

    assert!(!widget_ref(&harness).config().show_cross_market);
    for tab_idx in [0usize, 1usize] {
        harness.click_node(widget_ref(&harness).header_tabs()[tab_idx]);
        harness.pump_frames(3, 16.6);
        let ov = widget_ref(&harness).overview_view().expect("ov");
        let plot_r = harness.rect_of(ov.chart.plot_host());
        let hover_node = ov.chart.hover_chart_node();
        let comp_row = ov.hover_card.comp_row;
        let legend_bar = ov.chart.legend_bar();
        assert!(harness.window().is_pointer_transparent(legend_bar));
        assert!(harness.rect_of(legend_bar).size.height.0 > 0.0);

        harness.hover(
            plot_r.origin.x.0 + plot_r.size.width.0 * 0.6,
            plot_r.origin.y.0 + plot_r.size.height.0 * 0.5,
        );
        assert_eq!(count_hover_discs(&harness, hover_node), 1);
        assert_eq!(harness.rect_of(comp_row).size.height.0, 0.0);
    }

    widget_ref(&harness).push_action(ViewAction::ToggleCrossMarket);
    harness.pump_frames(3, 16.6);
    {
        let ov = widget_ref(&harness).overview_view().expect("ov");
        let plot_r = harness.rect_of(ov.chart.plot_host());
        let hover_node = ov.chart.hover_chart_node();
        let comp_row = ov.hover_card.comp_row;
        harness.hover(
            plot_r.origin.x.0 + plot_r.size.width.0 * 0.55,
            plot_r.origin.y.0 + plot_r.size.height.0 * 0.5,
        );
        assert_eq!(count_hover_discs(&harness, hover_node), 2);
        assert!(harness.rect_of(comp_row).size.height.0 > 0.0);
    }

    widget_ref(&harness).push_action(ViewAction::SelectUsView(UsStocksViewMode::Factors));
    harness.pump_frames(4, 16.6);
    for kind in CnnIndicatorKind::ALL {
        widget_ref(&harness).push_action(ViewAction::SelectCnnIndicator(kind));
        harness.pump_frames(2, 16.6);
        let fv = widget_ref(&harness).factors_view().expect("factors");
        let legend_bar = fv.chart.legend_bar();
        assert!(harness.window().is_pointer_transparent(legend_bar));
        assert!(harness.rect_of(legend_bar).size.height.0 > 0.0);
        let active_slots = fv
            .chart
            .legend_slot_nodes()
            .iter()
            .filter(|&&n| harness.rect_of(n).size.width.0 > 0.0)
            .count();
        let expected = if matches!(
            kind,
            CnnIndicatorKind::MarketMomentumSp500 | CnnIndicatorKind::MarketVolatilityVix
        ) {
            2
        } else {
            1
        };
        assert_eq!(active_slots, expected, "legend count mismatch for {kind:?}");
    }
}

#[test]
fn lock_5_hover_filtering_bilingual_no_truncation_and_narrow_select() {
    let (mut harness, rig) = spawn_rig(
        Ok(build_snapshot(true, 450, 7200)),
        true,
        true,
        FearAndGreedConfig::default(),
    );
    rig.kytrix.hub.set_entitlements(Some(entitled(true)));
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).snapshot().is_some() && widget_ref(h).last_overview_base().is_some()
    });
    harness.pump_until_idle(60);

    widget_ref(&harness).push_action(ViewAction::SelectRange(SentimentRangePreset::All));
    harness.pump_frames(3, 16.6);

    for tab_idx in [0usize, 1usize] {
        harness.click_node(widget_ref(&harness).header_tabs()[tab_idx]);
        harness.pump_frames(3, 16.6);
        let mut heights = Vec::new();
        for (want_ma7, want_ma30) in [(false, false), (true, false), (false, true), (true, true)] {
            if widget_ref(&harness).config().show_ma7 != want_ma7 {
                widget_ref(&harness).push_action(ViewAction::ToggleMa7);
            }
            if widget_ref(&harness).config().show_ma30 != want_ma30 {
                widget_ref(&harness).push_action(ViewAction::ToggleMa30);
            }
            harness.pump_frames(3, 16.6);

            let ov = widget_ref(&harness).overview_view().expect("ov");
            let plot_r = harness.rect_of(ov.chart.plot_host());
            harness.hover(
                plot_r.origin.x.0 + plot_r.size.width.0 * 0.65,
                plot_r.origin.y.0 + plot_r.size.height.0 * 0.5,
            );

            let ov = widget_ref(&harness).overview_view().expect("ov");
            let m7_h = harness.rect_of(ov.hover_card.ma7_row).size.height.0;
            let m30_h = harness.rect_of(ov.hover_card.ma30_row).size.height.0;
            assert_eq!(m7_h > 0.0, want_ma7);
            assert_eq!(m30_h > 0.0, want_ma30);
            heights.push(harness.rect_of(ov.hover_card.handle.root()).size.height.0);
        }
        assert!(heights[0] < heights[1]);
        assert!((heights[1] - heights[2]).abs() < 0.5);
        assert!(heights[1] < heights[3]);

        let ov = widget_ref(&harness).overview_view().expect("ov");
        let plot_r = harness.rect_of(ov.chart.plot_host());
        harness.hover(
            plot_r.origin.x.0 + plot_r.size.width.0 * 0.03,
            plot_r.origin.y.0 + plot_r.size.height.0 * 0.5,
        );
        let ov = widget_ref(&harness).overview_view().expect("ov");
        assert_eq!(
            harness.window().text(ov.hover_card.ma30_val),
            Some(MISSING_VALUE)
        );
    }

    widget_ref(&harness).push_action(ViewAction::ToggleCrossMarket);
    widget_ref(&harness).push_action(ViewAction::TogglePriceOverlay);
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).active_price_series().is_some()
    });

    for locale in [Locale::ZhCn, Locale::En, Locale::ZhCn] {
        harness.set_language(locale);
        harness.pump_frames(2, 16.6);
        for tab_idx in [0usize, 1usize] {
            harness.click_node(widget_ref(&harness).header_tabs()[tab_idx]);
            harness.pump_frames(3, 16.6);
            let ov = widget_ref(&harness).overview_view().expect("ov");
            let plot_r = harness.rect_of(ov.chart.plot_host());
            harness.hover(
                plot_r.origin.x.0 + plot_r.size.width.0 * 0.65,
                plot_r.origin.y.0 + plot_r.size.height.0 * 0.5,
            );
            let ov = widget_ref(&harness).overview_view().expect("ov");
            assert!(
                harness
                    .rect_of(ov.hover_card.primary_score_node)
                    .size
                    .width
                    .0
                    >= 50.0
            );
            assert!(harness.rect_of(ov.hover_card.ma7_val).size.width.0 >= 75.0);
            assert!(harness.rect_of(ov.hover_card.ma30_val).size.width.0 >= 75.0);
            assert!(harness.rect_of(ov.hover_card.comp_label).size.width.0 >= 90.0);
            assert!(harness.rect_of(ov.hover_card.price_label).size.width.0 >= 78.0);
            assert!(harness.rect_of(ov.hover_card.price_val).size.width.0 >= 68.0);
            assert!(harness.rect_of(ov.hover_card.price_ret).size.width.0 >= 62.0);
            assert_no_visible_text_overlap(harness.window());
        }
        widget_ref(&harness).push_action(ViewAction::SelectUsView(UsStocksViewMode::Factors));
        harness.pump_frames(3, 16.6);
        let fv = widget_ref(&harness).factors_view().expect("factors");
        let plot_r = harness.rect_of(fv.chart.plot_host());
        harness.hover(
            plot_r.origin.x.0 + plot_r.size.width.0 * 0.5,
            plot_r.origin.y.0 + plot_r.size.height.0 * 0.5,
        );
        let fv = widget_ref(&harness).factors_view().expect("factors");
        assert!(harness.rect_of(fv.hover_card.ref_label).size.width.0 >= 100.0);
        assert!(harness.rect_of(fv.hover_card.ref_val).size.width.0 > 20.0);
        assert_no_visible_text_overlap(harness.window());
        widget_ref(&harness).push_action(ViewAction::SelectUsView(UsStocksViewMode::Overview));
        harness.pump_frames(2, 16.6);
    }

    harness.hover(4.0, 4.0);
    harness.resize(400.0, 720.0);
    harness.pump_frames(2, 16.6);
    let range_trigger = widget_ref(&harness).toolbar().range_select.root();
    assert!(harness.rect_of(range_trigger).size.width.0 > 0.0);
    harness.click_node(range_trigger);
    harness.pump_frames(2, 16.6);
    assert!(widget_ref(&harness).toolbar().range_select.is_open());
    let dom = harness.dom_nodes();
    let listbox = dom
        .iter()
        .find(|n| n.visible && n.a11y_role == Some(accesskit::Role::ListBox))
        .expect("range select popup listbox");
    assert!(
        listbox.width >= 96.0,
        "narrow select popup width must be >= 96.0, got {}",
        listbox.width
    );
    for opt_label in ["30天", "90天", "1年", "全部"] {
        let opt_node = dom
            .iter()
            .find(|n| {
                n.visible
                    && n.text.as_deref() == Some(opt_label)
                    && harness.window().is_same_or_ancestor(listbox.id, n.id)
            })
            .unwrap_or_else(|| panic!("missing chinese option {opt_label:?} inside listbox"));
        assert!(opt_node.width > 12.0);
    }
    assert_no_visible_text_overlap(harness.window());
}

#[test]
fn lock_6_and_7_layers_popover_real_clicks_venue_requests_picker_and_referenced_venues() {
    let (mut harness, rig) = spawn_rig(
        Ok(build_snapshot(true, 450, 7000)),
        true,
        true,
        FearAndGreedConfig::default(),
    );
    rig.kytrix.hub.set_entitlements(Some(entitled(true)));
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).snapshot().is_some() && widget_ref(h).last_overview_base().is_some()
    });
    harness.pump_until_idle(60);

    let layers_btn = widget_ref(&harness).toolbar().layers_btn.root();
    harness.click_node(layers_btn);
    harness.pump_frames(2, 16.6);
    assert!(widget_ref(&harness).layers_popover().is_some());

    let (zone_sw, ma7_sw, ma30_sw, cross_sw, price_sw, log_radio_item) = widget_ref(&harness)
        .layers_popover()
        .expect("layers popover")
        .with_ui(|ui| {
            let radio_children = harness.window().children(ui.scale_radio.root());
            (
                ui.zone_switch.root(),
                ui.ma7_switch.root(),
                ui.ma30_switch.root(),
                ui.cross_switch.root(),
                ui.price_switch.root(),
                radio_children[1],
            )
        })
        .expect("ui");

    let cases = [
        (zone_sw, "zone"),
        (ma7_sw, "ma7"),
        (ma30_sw, "ma30"),
        (cross_sw, "cross"),
        (price_sw, "price"),
    ];
    for (sw_node, tag) in cases {
        let builds_before = widget_ref(&harness).base_chart_builds();
        let active_legend_before = widget_ref(&harness)
            .overview_view()
            .expect("ov")
            .chart
            .legend_slot_nodes()
            .iter()
            .filter(|&&n| harness.rect_of(n).size.width.0 > 0.0)
            .count();
        harness.click_node(sw_node);
        let builds_after = widget_ref(&harness).base_chart_builds();
        assert!(
            builds_after > builds_before,
            "{tag} must rebuild base scene within 1 frame"
        );
        let cfg = widget_ref(&harness).config();
        let expected_checked = match tag {
            "zone" => cfg.show_zone_bands,
            "ma7" => cfg.show_ma7,
            "ma30" => cfg.show_ma30,
            "cross" => cfg.show_cross_market,
            "price" => cfg.show_price_overlay,
            _ => unreachable!(),
        };
        let actual_checked = widget_ref(&harness)
            .layers_popover()
            .expect("layers popover")
            .with_ui(|ui| match tag {
                "zone" => ui.zone_switch.checked(),
                "ma7" => ui.ma7_switch.checked(),
                "ma30" => ui.ma30_switch.checked(),
                "cross" => ui.cross_switch.checked(),
                "price" => ui.price_switch.checked(),
                _ => unreachable!(),
            })
            .expect("ui");
        assert_eq!(
            actual_checked, expected_checked,
            "{tag} handle checked mismatch"
        );
        if matches!(tag, "ma7" | "ma30" | "cross") {
            let active_legend_after = widget_ref(&harness)
                .overview_view()
                .expect("ov")
                .chart
                .legend_slot_nodes()
                .iter()
                .filter(|&&n| harness.rect_of(n).size.width.0 > 0.0)
                .count();
            assert_ne!(active_legend_after, active_legend_before);
        }
    }

    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).active_price_series().is_some()
    });
    let builds_before_log = widget_ref(&harness).base_chart_builds();
    harness.click_node(log_radio_item);
    assert!(widget_ref(&harness).base_chart_builds() > builds_before_log);
    assert!(widget_ref(&harness).config().price_log_scale);
    let selected_scale = widget_ref(&harness)
        .layers_popover()
        .expect("layers popover")
        .with_ui(|ui| ui.scale_radio.selected())
        .expect("ui");
    assert_eq!(selected_scale, Some(1));

    let (mut unconn_harness, unconn_rig) = spawn_rig(
        Ok(build_snapshot(true, 120, 6100)),
        true,
        false,
        FearAndGreedConfig::default(),
    );
    unconn_rig.kytrix.hub.set_entitlements(Some(entitled(true)));
    unconn_harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).snapshot().is_some() && widget_ref(h).last_overview_base().is_some()
    });
    unconn_harness.pump_until_idle(60);

    assert_eq!(
        widget_ref(&unconn_harness).referenced_venues(),
        VenueMask::EMPTY
    );
    unconn_harness.click_node(widget_ref(&unconn_harness).toolbar().layers_btn.root());
    unconn_harness.pump_frames(2, 16.6);
    let (u_price_sw, u_price_disabled) = widget_ref(&unconn_harness)
        .layers_popover()
        .expect("pop")
        .with_ui(|ui| (ui.price_switch.root(), ui.price_switch.disabled()))
        .expect("ui");
    assert!(
        !u_price_disabled,
        "price_switch must NEVER be disabled when venues are unloaded"
    );

    unconn_harness.spy.clear_venue_requests();
    unconn_harness.click_node(u_price_sw);
    unconn_harness.pump_frames(2, 16.6);
    assert!(widget_ref(&unconn_harness).config().show_price_overlay);
    assert_eq!(
        unconn_harness.spy.venue_requests(),
        vec![VenueHostRequest::Connect(VenueId::Binance)]
    );
    assert_eq!(
        widget_ref(&unconn_harness).referenced_venues(),
        VenueMask::single(VenueId::Binance)
    );
    let action_btn = widget_ref(&unconn_harness)
        .layers_popover()
        .expect("pop")
        .with_ui(|ui| ui.venue_action_btn.root())
        .expect("ui");
    assert!(unconn_harness.rect_of(action_btn).size.width.0 > 0.0);
    widget_ref(&unconn_harness).push_action(ViewAction::ToggleLayersPopover);
    unconn_harness.pump_frames(2, 16.6);

    unconn_harness.set_venue_needs_credentials(VenueId::Longbridge, true);
    unconn_harness.click_node(widget_ref(&unconn_harness).header_tabs()[1]);
    unconn_harness.pump_frames(3, 16.6);
    assert_eq!(
        widget_ref(&unconn_harness).price_status(),
        &PriceOverlayStatus::NeedsCredentials(VenueId::Longbridge)
    );
    assert_eq!(
        widget_ref(&unconn_harness).referenced_venues(),
        VenueMask::single(VenueId::Longbridge)
    );
    unconn_harness.click_node(widget_ref(&unconn_harness).toolbar().layers_btn.root());
    unconn_harness.pump_frames(2, 16.6);
    let cred_btn = widget_ref(&unconn_harness)
        .layers_popover()
        .expect("pop")
        .with_ui(|ui| ui.venue_action_btn.root())
        .expect("ui");
    unconn_harness.spy.clear_venue_requests();
    unconn_harness.click_node(cred_btn);
    assert_eq!(
        unconn_harness.spy.venue_requests(),
        vec![VenueHostRequest::ConfigureCredentials(VenueId::Longbridge)]
    );

    widget_ref(&harness).push_action(ViewAction::ToggleLayersPopover);
    harness.pump_frames(2, 16.6);
    harness.click_node(widget_ref(&harness).header_tabs()[1]);
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).price_status() == &PriceOverlayStatus::Ready(rig.spy_key.clone())
    });
    assert_eq!(rig.spy_key.symbol, "SPY/USD");

    harness.click_node(widget_ref(&harness).toolbar().layers_btn.root());
    harness.pump_frames(2, 16.6);
    let sym_btn = widget_ref(&harness)
        .layers_popover()
        .expect("pop")
        .with_ui(|ui| ui.symbol_btn.root())
        .expect("ui");
    harness
        .spy
        .queue_picker_selection(InstrumentSelection::new(rig.eth_key.clone()));
    harness.click_node(sym_btn);
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).price_status() == &PriceOverlayStatus::Ready(rig.eth_key.clone())
    });
    let pick_reqs = harness.spy.picker_requests();
    assert_eq!(pick_reqs.len(), 1);
    assert_eq!(
        pick_reqs[0].capability.required_capability,
        CapabilityId::Candlesticks
    );
    assert_eq!(pick_reqs[0].capability.venue_only, None);
    assert_eq!(pick_reqs[0].purpose, InstrumentPickerPurpose::ReplaceTab);
    assert_eq!(pick_reqs[0].tab_id, None);
    assert_eq!(
        widget_ref(&harness)
            .config()
            .overlay_symbol(SentimentMarket::UsStocks),
        Some(&rig.eth_key)
    );
    assert_eq!(
        widget_ref(&harness).referenced_venues(),
        VenueMask::single(VenueId::Binance)
    );

    harness.click_node(widget_ref(&harness).toolbar().layers_btn.root());
    harness.pump_frames(2, 16.6);
    let reset_btn = widget_ref(&harness)
        .layers_popover()
        .expect("pop")
        .with_ui(|ui| ui.reset_btn.root())
        .expect("ui");
    harness.click_node(reset_btn);
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).price_status() == &PriceOverlayStatus::Ready(rig.spy_key.clone())
    });
    assert_eq!(
        widget_ref(&harness)
            .config()
            .overlay_symbol(SentimentMarket::UsStocks),
        None
    );
}

#[test]
fn lock_8_and_9_flipped_axes_occlusion_floating_jump_and_cnn_7_factors() {
    let (mut harness, rig) = spawn_rig(
        Ok(build_snapshot(true, 450, 7200)),
        true,
        true,
        FearAndGreedConfig::default(),
    );
    rig.kytrix.hub.set_entitlements(Some(entitled(true)));
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).snapshot().is_some() && widget_ref(h).last_overview_base().is_some()
    });
    harness.pump_until_idle(60);

    {
        let ov = widget_ref(&harness).overview_view().expect("ov");
        let plot_r = harness.rect_of(ov.chart.plot_host());
        let right_r = harness.rect_of(ov.chart.right_axis_col());
        let left_r = harness.rect_of(ov.chart.left_axis_col());
        assert!(right_r.origin.x.0 > plot_r.origin.x.0);
        assert_eq!(left_r.size.width.0, 0.0);

        let badge_node = ov.chart.latest_right_badge();
        let badge_r = harness.rect_of(badge_node);
        assert!(badge_r.size.height.0 > 0.0);
        let badge_ty = harness.window().node_motion(badge_node).translate.y;
        let badge_y0 = badge_r.origin.y.0 + badge_ty;
        let badge_y1 = badge_y0 + badge_r.size.height.0;
        let mut visible_right_labels = std::collections::BTreeSet::new();
        for &tick in ov.chart.right_y_ticks() {
            let tr = harness.rect_of(tick);
            if tr.size.height.0 > 0.0 {
                let overlap_y =
                    (tr.origin.y.0 + tr.size.height.0).min(badge_y1) - tr.origin.y.0.max(badge_y0);
                assert!(
                    overlap_y <= 0.0,
                    "visible right tick must not overlap latest badge"
                );
                if let Some(txt) = harness.window().text(tick)
                    && !txt.is_empty()
                {
                    visible_right_labels.insert(txt.to_owned());
                }
            }
        }
        assert!(
            visible_right_labels.len() >= 4,
            "expected >= 4 distinct visible right Y ticks, got {visible_right_labels:?}"
        );
        assert!(
            visible_right_labels.iter().any(|l| l != "0"),
            "expected non-zero sentiment Y ticks, got {visible_right_labels:?}"
        );
    }

    widget_ref(&harness).push_action(ViewAction::TogglePriceOverlay);
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).active_price_series().is_some()
    });
    {
        let ov = widget_ref(&harness).overview_view().expect("ov");
        let plot_r = harness.rect_of(ov.chart.plot_host());
        let left_r = harness.rect_of(ov.chart.left_axis_col());
        assert!(left_r.size.width.0 > 0.0);
        assert!(left_r.origin.x.0 < plot_r.origin.x.0);
        let badge_node = ov.chart.latest_left_badge();
        let badge_r = harness.rect_of(badge_node);
        let badge_ty = harness.window().node_motion(badge_node).translate.y;
        let badge_y0 = badge_r.origin.y.0 + badge_ty;
        let badge_y1 = badge_y0 + badge_r.size.height.0;
        let mut visible_left_ticks = 0usize;
        for &tick in ov.chart.left_y_ticks() {
            let tr = harness.rect_of(tick);
            if tr.size.height.0 > 0.0 {
                let overlap_y =
                    (tr.origin.y.0 + tr.size.height.0).min(badge_y1) - tr.origin.y.0.max(badge_y0);
                assert!(
                    overlap_y <= 0.0,
                    "visible left tick must not overlap latest badge"
                );
                visible_left_ticks += 1;
            }
        }
        assert!(
            visible_left_ticks >= 3,
            "expected >= 3 visible left price Y ticks, got {visible_left_ticks}"
        );
    }

    let tb_rects_before = (
        harness.rect_of(widget_ref(&harness).toolbar().range_seg.root()),
        harness.rect_of(widget_ref(&harness).toolbar().layers_btn.root()),
        harness.rect_of(
            widget_ref(&harness)
                .overview_view()
                .expect("ov")
                .methodology_btn
                .root(),
        ),
    );
    let jump_btn = widget_ref(&harness)
        .overview_view()
        .expect("ov")
        .chart
        .jump_latest_btn()
        .expect("jump");
    assert_eq!(harness.rect_of(jump_btn).size.width.0, 0.0);

    let plot_r = harness.rect_of(
        widget_ref(&harness)
            .overview_view()
            .expect("ov")
            .chart
            .plot_host(),
    );
    harness.drag(
        (
            plot_r.origin.x.0 + plot_r.size.width.0 * 0.5,
            plot_r.origin.y.0 + plot_r.size.height.0 * 0.5,
        ),
        (
            plot_r.origin.x.0 + plot_r.size.width.0 * 0.75,
            plot_r.origin.y.0 + plot_r.size.height.0 * 0.5,
        ),
        3,
    );
    let jump_r = harness.rect_of(jump_btn);
    assert!(jump_r.size.width.0 > 0.0 && jump_r.size.height.0 > 0.0);
    assert!(jump_r.origin.x.0 > plot_r.origin.x.0 + plot_r.size.width.0 * 0.5);
    assert!(jump_r.origin.y.0 > plot_r.origin.y.0 + plot_r.size.height.0 * 0.5);
    let tb_rects_after = (
        harness.rect_of(widget_ref(&harness).toolbar().range_seg.root()),
        harness.rect_of(widget_ref(&harness).toolbar().layers_btn.root()),
        harness.rect_of(
            widget_ref(&harness)
                .overview_view()
                .expect("ov")
                .methodology_btn
                .root(),
        ),
    );
    assert_eq!(tb_rects_after, tb_rects_before);

    harness.click_node(jump_btn);
    harness.pump_frames(2, 16.6);
    assert_eq!(harness.rect_of(jump_btn).size.width.0, 0.0);

    harness.click_node(widget_ref(&harness).header_tabs()[1]);
    harness.pump_frames(2, 16.6);
    widget_ref(&harness).push_action(ViewAction::SelectUsView(UsStocksViewMode::Factors));
    harness.pump_frames(4, 16.6);

    let fv = widget_ref(&harness).factors_view().expect("factors");
    let grid_r = harness.rect_of(fv.cards_grid);
    let chart_r = harness.rect_of(fv.chart.root());
    assert!(grid_r.origin.y.0 + grid_r.size.height.0 <= chart_r.origin.y.0 + 1.0);

    let theme = Theme::dark();
    let sel_idx = widget_ref(&harness).config().selected_cnn_indicator.index();
    for (idx, card) in fv.cards.iter().enumerate() {
        let vis = harness.window().visual_style(card.root).expect("vis");
        assert_eq!(vis.border.width, px(0.0));
        if idx == sel_idx {
            assert_eq!(vis.background, theme.palette.accent_soft);
        } else {
            assert_eq!(vis.background, theme.palette.section_card);
        }
    }

    assert_eq!(
        harness
            .window()
            .visual_style(fv.chart.root())
            .expect("vis")
            .background,
        Color::TRANSPARENT
    );
    assert_eq!(
        harness
            .window()
            .visual_style(fv.chart.plot_host())
            .expect("vis")
            .background,
        Color::TRANSPARENT
    );
    let f_plot_r = harness.rect_of(fv.chart.plot_host());
    assert!(harness.rect_of(fv.chart.right_axis_col()).origin.x.0 > f_plot_r.origin.x.0);
    assert_eq!(harness.rect_of(fv.chart.left_axis_col()).size.width.0, 0.0);
    assert!(
        harness
            .window()
            .is_pointer_transparent(fv.chart.legend_bar())
    );
    let f_badge_node = fv.chart.latest_right_badge();
    let f_badge_r = harness.rect_of(f_badge_node);
    let f_badge_ty = harness.window().node_motion(f_badge_node).translate.y;
    let f_badge_y0 = f_badge_r.origin.y.0 + f_badge_ty;
    let f_badge_y1 = f_badge_y0 + f_badge_r.size.height.0;
    let mut visible_factor_right_ticks = 0usize;
    for &tick in fv.chart.right_y_ticks() {
        let tr = harness.rect_of(tick);
        if tr.size.height.0 > 0.0 {
            let overlap_y =
                (tr.origin.y.0 + tr.size.height.0).min(f_badge_y1) - tr.origin.y.0.max(f_badge_y0);
            assert!(
                overlap_y <= 0.0,
                "visible factor right tick must not overlap latest badge"
            );
            visible_factor_right_ticks += 1;
        }
    }
    assert!(
        visible_factor_right_ticks >= 3,
        "expected >= 3 visible factor right Y ticks, got {visible_factor_right_ticks}"
    );

    harness.hover(
        f_plot_r.origin.x.0 + f_plot_r.size.width.0 * 0.55,
        f_plot_r.origin.y.0 + f_plot_r.size.height.0 * 0.5,
    );
    let f_hc_r = harness.rect_of(
        widget_ref(&harness)
            .factors_view()
            .expect("factors")
            .hover_card
            .handle
            .root(),
    );
    assert!((f_hc_r.size.width.0 - 244.0).abs() < 1.0);
}

fn assert_gauge_five_layer_centering(h: &WidgetHarness) {
    let ov = widget_ref(h).overview_view().expect("ov");
    let card_r = h.rect_of(ov.gauge_card);
    let card_cx = card_r.origin.x.0 + card_r.size.width.0 * 0.5;
    let readout_node = h.window().parent(ov.gauge.value_node()).expect("readout");
    let layers = [
        ("gauge.root", ov.gauge.root()),
        ("gauge.arc_node", ov.gauge.arc_node()),
        ("gauge.needle_node", ov.gauge.needle_node()),
        ("gauge.readout_node", readout_node),
        ("gauge.value_node", ov.gauge.value_node()),
        ("gauge.label_node", ov.gauge.label_node()),
    ];
    for (name, node) in layers {
        let r = h.rect_of(node);
        assert!(r.size.width.0 > 0.0, "{name} must have non-zero width");
        let cx = r.origin.x.0 + r.size.width.0 * 0.5;
        assert!(
            (cx - card_cx).abs() <= 1.0,
            "{name} center {cx} deviated from gauge_card center {card_cx} by > 1.0px"
        );
    }

    let meth_r = h.rect_of(ov.methodology_btn.root());
    assert!(meth_r.size.width.0 > 0.0 && meth_r.size.height.0 > 0.0);
    assert!(meth_r.origin.x.0 >= card_r.origin.x.0 + card_r.size.width.0 * 0.5);
    assert!(meth_r.origin.y.0 <= card_r.origin.y.0 + card_r.size.height.0 * 0.5);
}

#[test]
fn arc_gauge_centering_kpi_three_tier_and_factors_no_header_with_tooltips() {
    let (mut harness, rig) = spawn_rig(
        Ok(build_snapshot(true, 450, 7200)),
        true,
        true,
        FearAndGreedConfig::default(),
    );
    rig.kytrix.hub.set_entitlements(Some(entitled(true)));
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).snapshot().is_some() && widget_ref(h).last_overview_base().is_some()
    });
    harness.pump_until_idle(60);

    assert_gauge_five_layer_centering(&harness);

    harness.resize(520.0, 800.0);
    harness.pump_frames(3, 16.6);
    assert!(!widget_ref(&harness).overview_view().expect("ov").wide_top);
    assert_gauge_five_layer_centering(&harness);

    harness.resize(1280.0, 800.0);
    harness.pump_frames(3, 16.6);
    assert!(widget_ref(&harness).overview_view().expect("ov").wide_top);

    for locale in [Locale::En, Locale::ZhCn] {
        harness.set_language(locale);
        harness.pump_frames(2, 16.6);
        let ov = widget_ref(&harness).overview_view().expect("ov");
        let win = harness.window();
        for card in &ov.kpi_cards {
            let children = win.children(card.root);
            assert_eq!(children.len(), 3);
            let top_row = children[0];
            assert_eq!(children[1], card.score_node);
            let bot_row = children[2];

            assert!(win.is_same_or_ancestor(top_row, card.label));
            assert!(win.is_same_or_ancestor(top_row, card.date));
            assert!(win.is_same_or_ancestor(bot_row, card.level_node));
            assert!(win.is_same_or_ancestor(bot_row, card.delta_node));

            let top_r = harness.rect_of(top_row);
            let score_r = harness.rect_of(card.score_node);
            let bot_r = harness.rect_of(bot_row);
            assert!(top_r.size.height.0 > 0.0 && score_r.size.height.0 > 0.0);
            assert!(top_r.origin.y.0 + top_r.size.height.0 <= score_r.origin.y.0 + 0.5);
            assert!(score_r.origin.y.0 + score_r.size.height.0 <= bot_r.origin.y.0 + 0.5);
        }
        assert_no_visible_text_overlap(harness.window());
    }

    harness.click_node(widget_ref(&harness).header_tabs()[1]);
    harness.pump_frames(2, 16.6);
    widget_ref(&harness).push_action(ViewAction::SelectUsView(UsStocksViewMode::Factors));
    harness.pump_frames(4, 16.6);

    let fv = widget_ref(&harness).factors_view().expect("factors");
    let root_children = harness.window().children(fv.root_col);
    assert_eq!(root_children, vec![fv.cards_grid, fv.chart.root()]);
    let grid_r = harness.rect_of(fv.cards_grid);
    let chart_r = harness.rect_of(fv.chart.root());
    assert!(grid_r.origin.y.0 + grid_r.size.height.0 <= chart_r.origin.y.0 + 1.0);
    assert!(chart_r.size.height.0 >= 230.0);

    for card in &fv.cards {
        let tip = harness
            .window()
            .resolve_tooltip(card.root)
            .expect("factor card must retain tooltip");
        assert!(!tip.text.is_empty());
    }
}

#[test]
fn cursor_y_tracking_wheel_and_xaxis_zoom_methodology_and_disabled_controls() {
    let (mut harness, rig) = spawn_rig(
        Ok(build_snapshot(true, 450, 7200)),
        true,
        true,
        FearAndGreedConfig {
            range_preset: SentimentRangePreset::D90,
            show_price_overlay: false,
            ..FearAndGreedConfig::default()
        },
    );
    rig.kytrix.hub.set_entitlements(Some(entitled(true)));
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).snapshot().is_some() && widget_ref(h).last_overview_base().is_some()
    });
    harness.pump_until_idle(60);

    let meth_btn = widget_ref(&harness)
        .overview_view()
        .expect("ov")
        .methodology_btn
        .root();
    let method_title = harness
        .host
        .language
        .text("widget.fear_and_greed.method.crypto_title");
    assert_not_contains_text(harness.window(), method_title.as_str());
    harness.click_node(meth_btn);
    harness.pump_frames(2, 16.6);
    assert_contains_text(harness.window(), method_title.as_str());
    harness.click_node(meth_btn);
    harness.pump_until_idle(30);
    assert_not_contains_text(harness.window(), method_title.as_str());

    harness.click_node(widget_ref(&harness).toolbar().layers_btn.root());
    harness.pump_frames(2, 16.6);
    let (sym_disabled, reset_disabled, scale_disabled, reset_label_en, price_sw) =
        widget_ref(&harness)
            .layers_popover()
            .expect("layers")
            .with_ui(|ui| {
                let lbl = ui
                    .reset_btn
                    .label_node()
                    .and_then(|n| harness.window().text(n))
                    .unwrap_or("")
                    .to_owned();
                (
                    ui.symbol_btn.disabled(),
                    ui.reset_btn.disabled(),
                    ui.scale_radio.disabled(),
                    lbl,
                    ui.price_switch.root(),
                )
            })
            .expect("ui");
    assert!(sym_disabled);
    assert!(reset_disabled);
    assert!(scale_disabled);
    assert_eq!(reset_label_en, "Reset");

    let picker_before = harness.spy.picker_requests().len();
    harness
        .spy
        .queue_picker_selection(InstrumentSelection::new(rig.eth_key.clone()));
    widget_ref(&harness).push_action(ViewAction::OpenOverlayPicker);
    widget_ref(&harness).push_action(ViewAction::ResetOverlaySymbol);
    harness.pump_frames(2, 16.6);
    assert_eq!(harness.spy.picker_requests().len(), picker_before);
    assert!(!widget_ref(&harness).config().show_price_overlay);

    harness.click_node(price_sw);
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).active_price_series().is_some()
    });
    let (sym_dis_on, reset_dis_on, scale_dis_on) = widget_ref(&harness)
        .layers_popover()
        .expect("layers")
        .with_ui(|ui| {
            (
                ui.symbol_btn.disabled(),
                ui.reset_btn.disabled(),
                ui.scale_radio.disabled(),
            )
        })
        .expect("ui");
    assert!(!sym_dis_on);
    assert!(reset_dis_on);
    assert!(!scale_dis_on);

    harness
        .spy
        .queue_picker_selection(InstrumentSelection::new(rig.eth_key.clone()));
    let sym_btn = widget_ref(&harness)
        .layers_popover()
        .expect("layers")
        .with_ui(|ui| ui.symbol_btn.root())
        .expect("ui");
    harness.click_node(sym_btn);
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).price_status() == &PriceOverlayStatus::Ready(rig.eth_key.clone())
    });

    harness.set_language(Locale::ZhCn);
    harness.pump_frames(2, 16.6);
    harness.click_node(widget_ref(&harness).toolbar().layers_btn.root());
    harness.pump_frames(2, 16.6);
    let (reset_dis_custom, reset_label_zh, reset_btn_node) = widget_ref(&harness)
        .layers_popover()
        .expect("layers")
        .with_ui(|ui| {
            let lbl = ui
                .reset_btn
                .label_node()
                .and_then(|n| harness.window().text(n))
                .unwrap_or("")
                .to_owned();
            (ui.reset_btn.disabled(), lbl, ui.reset_btn.root())
        })
        .expect("ui");
    assert!(!reset_dis_custom);
    assert_eq!(reset_label_zh, "重置");

    harness.click_node(reset_btn_node);
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).price_status() == &PriceOverlayStatus::Ready(rig.btc_key.clone())
    });
    assert!(
        widget_ref(&harness)
            .layers_popover()
            .expect("layers")
            .with_ui(|ui| ui.reset_btn.disabled())
            .expect("ui")
    );
    widget_ref(&harness).push_action(ViewAction::ToggleLayersPopover);
    harness.pump_frames(2, 16.6);
    harness.set_language(Locale::En);
    harness.pump_frames(2, 16.6);

    let (plot_r, snapped_x) = {
        let ov = widget_ref(&harness).overview_view().expect("ov");
        let r = harness.rect_of(ov.chart.plot_host());
        let base = widget_ref(&harness).last_overview_base().expect("base");
        let mid_idx = (base.visible.0 + base.visible.1) / 2;
        (r, r.origin.x.0 + base.proj.index_to_x(mid_idx as f64))
    };

    let y_top = plot_r.origin.y.0 + plot_r.size.height.0 * 0.25;
    let y_bot = plot_r.origin.y.0 + plot_r.size.height.0 * 0.75;
    harness.hover(snapped_x, y_top);
    let (ch1, rp1, lp1, hc1, r_txt1, l_txt1) = {
        let ov = widget_ref(&harness).overview_view().expect("ov");
        let win = harness.window();
        (
            win.node_motion(ov.chart.crosshair_h()).translate.y,
            win.node_motion(ov.chart.hover_right_pill()).translate.y,
            win.node_motion(ov.chart.hover_left_pill()).translate.y,
            harness
                .visual_rect_of(ov.hover_card.handle.root())
                .origin
                .y
                .0,
            win.text(win.children(ov.chart.hover_right_pill())[0])
                .unwrap_or("")
                .to_owned(),
            win.text(win.children(ov.chart.hover_left_pill())[0])
                .unwrap_or("")
                .to_owned(),
        )
    };
    harness.hover(snapped_x, y_bot);
    let (ch2, rp2, lp2, hc2, r_txt2, l_txt2) = {
        let ov = widget_ref(&harness).overview_view().expect("ov");
        let win = harness.window();
        (
            win.node_motion(ov.chart.crosshair_h()).translate.y,
            win.node_motion(ov.chart.hover_right_pill()).translate.y,
            win.node_motion(ov.chart.hover_left_pill()).translate.y,
            harness
                .visual_rect_of(ov.hover_card.handle.root())
                .origin
                .y
                .0,
            win.text(win.children(ov.chart.hover_right_pill())[0])
                .unwrap_or("")
                .to_owned(),
            win.text(win.children(ov.chart.hover_left_pill())[0])
                .unwrap_or("")
                .to_owned(),
        )
    };
    assert!(ch2 > ch1 + 20.0);
    assert!(rp2 > rp1 + 20.0);
    assert!(lp2 > lp1 + 20.0);
    assert!(hc2 > hc1 + 10.0);
    assert_ne!(r_txt1, r_txt2);
    assert_ne!(l_txt1, l_txt2);
    harness.hover(4.0, 4.0);

    let mid_x = plot_r.origin.x.0 + plot_r.size.width.0 * 0.5;
    let mid_y = plot_r.origin.y.0 + plot_r.size.height.0 * 0.5;
    let span0 = {
        let vp = widget_ref(&harness).active_viewport();
        vp.end_idx - vp.start_idx
    };
    harness.wheel_px(mid_x, mid_y, -120.0, 0.0, Default::default());
    let span_hx_in = {
        let vp = widget_ref(&harness).active_viewport();
        vp.end_idx - vp.start_idx
    };
    assert!(span_hx_in < span0);

    harness.wheel_px(mid_x, mid_y, 120.0, 0.0, Default::default());
    let span_hx_out = {
        let vp = widget_ref(&harness).active_viewport();
        vp.end_idx - vp.start_idx
    };
    assert!(span_hx_out > span_hx_in);

    let x_row_r = harness.rect_of(
        widget_ref(&harness)
            .overview_view()
            .expect("ov")
            .chart
            .x_axis_row(),
    );
    let x_mid = x_row_r.origin.x.0 + x_row_r.size.width.0 * 0.5;
    let x_y = x_row_r.origin.y.0 + x_row_r.size.height.0 * 0.5;
    let span_before_drag = {
        let vp = widget_ref(&harness).active_viewport();
        vp.end_idx - vp.start_idx
    };
    harness.drag((x_mid, x_y), (x_mid - 60.0, x_y), 3);
    let span_after_drag_in = {
        let vp = widget_ref(&harness).active_viewport();
        vp.end_idx - vp.start_idx
    };
    assert!(span_after_drag_in < span_before_drag);

    harness.drag((x_mid, x_y), (x_mid + 60.0, x_y), 3);
    let span_after_drag_out = {
        let vp = widget_ref(&harness).active_viewport();
        vp.end_idx - vp.start_idx
    };
    assert!(span_after_drag_out > span_after_drag_in);

    harness.click_node(widget_ref(&harness).header_tabs()[1]);
    harness.pump_frames(2, 16.6);
    widget_ref(&harness).push_action(ViewAction::SelectUsView(UsStocksViewMode::Factors));
    harness.pump_frames(4, 16.6);

    let us_method_title = harness
        .host
        .language
        .text("widget.fear_and_greed.method.us_title");
    widget_ref(&harness).push_action(ViewAction::ToggleMethodologyPopover);
    harness.pump_frames(2, 16.6);
    assert_not_contains_text(harness.window(), us_method_title.as_str());

    let (f_plot_r, f_snapped_x) = {
        let fv = widget_ref(&harness).factors_view().expect("factors");
        let r = harness.rect_of(fv.chart.plot_host());
        let base = widget_ref(&harness).last_factor_base().expect("f_base");
        let mid_idx = base.proj.total_len / 2;
        (r, r.origin.x.0 + base.proj.index_to_x(mid_idx as f64))
    };
    let fy1 = f_plot_r.origin.y.0 + f_plot_r.size.height.0 * 0.25;
    let fy2 = f_plot_r.origin.y.0 + f_plot_r.size.height.0 * 0.75;
    harness.hover(f_snapped_x, fy1);
    let (f_ch1, f_rp1, f_hc1, f_txt1) = {
        let fv = widget_ref(&harness).factors_view().expect("factors");
        let win = harness.window();
        (
            win.node_motion(fv.chart.crosshair_h()).translate.y,
            win.node_motion(fv.chart.hover_right_pill()).translate.y,
            harness
                .visual_rect_of(fv.hover_card.handle.root())
                .origin
                .y
                .0,
            win.text(win.children(fv.chart.hover_right_pill())[0])
                .unwrap_or("")
                .to_owned(),
        )
    };
    harness.hover(f_snapped_x, fy2);
    let (f_ch2, f_rp2, f_hc2, f_txt2) = {
        let fv = widget_ref(&harness).factors_view().expect("factors");
        let win = harness.window();
        (
            win.node_motion(fv.chart.crosshair_h()).translate.y,
            win.node_motion(fv.chart.hover_right_pill()).translate.y,
            harness
                .visual_rect_of(fv.hover_card.handle.root())
                .origin
                .y
                .0,
            win.text(win.children(fv.chart.hover_right_pill())[0])
                .unwrap_or("")
                .to_owned(),
        )
    };
    assert!(f_ch2 > f_ch1 + 20.0);
    assert!(f_rp2 > f_rp1 + 20.0);
    assert!(f_hc2 > f_hc1 + 10.0);
    assert_ne!(f_txt1, f_txt2);
}

struct PaginatedMarketHub {
    inner: Arc<InMemoryMarketHub>,
    page_size: usize,
    candle_queries: Mutex<Vec<CandleQuery>>,
}

impl PaginatedMarketHub {
    fn new(inner: Arc<InMemoryMarketHub>, page_size: usize) -> Self {
        Self {
            inner,
            page_size,
            candle_queries: Mutex::new(Vec::new()),
        }
    }

    fn queries(&self) -> Vec<CandleQuery> {
        self.candle_queries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

impl VenueDirectory for PaginatedMarketHub {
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

impl CatalogReader for PaginatedMarketHub {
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

impl MarketDataSource for PaginatedMarketHub {
    fn candles(&self, query: CandleQuery) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        self.candle_queries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(query.clone());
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
fn paginated_backfill_90d_to_1y_to_all_and_zero_extra_fetches_in_range() {
    let paginated_slot: Arc<Mutex<Option<Arc<PaginatedMarketHub>>>> = Arc::new(Mutex::new(None));
    let slot_init = Arc::clone(&paginated_slot);
    let btc_slot: Arc<Mutex<Option<ListingKey>>> = Arc::new(Mutex::new(None));
    let btc_init = Arc::clone(&btc_slot);

    let mut harness = WidgetHarness::for_widget::<FearAndGreedWidget>(
        i18n_locales::catalog::embedded(),
        FearAndGreedConfig {
            range_preset: SentimentRangePreset::D90,
            show_price_overlay: true,
            ..FearAndGreedConfig::default()
        },
        move |_rt, services, host| {
            let kytrix = Arc::new(InMemoryKytrixHub::new());
            kytrix.set_entitlements(Some(entitled(true)));
            kytrix.state.write().fear_and_greed = Ok(Some(build_snapshot(true, 500, 7100)));

            let inner = Arc::new(InMemoryMarketHub::new());
            let binance = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
            let btc = spot_listing(binance, "BTC", "USDT", "BTCUSDT");
            inner.set_catalog(Vec::new(), vec![btc.clone()]);
            inner.set_venue_state(VenueId::Binance, VenueLoadState::Loaded);
            inner
                .state
                .write()
                .candles
                .insert(btc.key.clone(), Ok(make_daily_candles(500, 40_000)));

            let paginated = Arc::new(PaginatedMarketHub::new(Arc::clone(&inner), 120));
            services
                .insert::<dyn KytrixDataSource>(Arc::clone(&kytrix) as Arc<dyn KytrixDataSource>);
            services.insert::<dyn MarketDataSource>(
                Arc::clone(&paginated) as Arc<dyn MarketDataSource>
            );
            services.insert::<dyn CatalogReader>(Arc::clone(&paginated) as Arc<dyn CatalogReader>);
            services
                .insert::<dyn VenueDirectory>(Arc::clone(&paginated) as Arc<dyn VenueDirectory>);
            host.venue_states.sync_from_directory(paginated.as_ref());
            host.account.set(Some(SmolStr::new_static("page-acct")));

            *slot_init.lock().expect("paginated") = Some(paginated);
            *btc_init.lock().expect("btc") = Some(btc.key);
        },
    );
    let paginated = paginated_slot
        .lock()
        .expect("paginated")
        .take()
        .expect("init");
    let btc_key = btc_slot.lock().expect("btc").take().expect("btc");

    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).price_status() == &PriceOverlayStatus::Ready(btc_key.clone())
            && widget_ref(h).active_price_series().is_some()
    });
    let q_90d = paginated.queries();
    assert_eq!(q_90d.len(), 1);
    assert!(q_90d[0].end.is_some());
    let series_90d = widget_ref(&harness).active_price_series().expect("90d");
    assert_eq!(series_90d.earliest_candle_day, Some(END_EPOCH_DAY - 119));
    assert!(series_90d.valid_count >= 120 && series_90d.valid_count <= 124);

    widget_ref(&harness).push_action(ViewAction::SelectRange(SentimentRangePreset::Y1));
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).price_status() == &PriceOverlayStatus::Ready(btc_key.clone())
            && widget_ref(h)
                .active_price_series()
                .is_some_and(|s| s.valid_count >= 480)
    });
    let q_1y = paginated.queries();
    assert!(q_1y.len() >= 4);
    for w in q_1y.windows(2) {
        assert!(w[1].end.expect("end") < w[0].end.expect("end"));
    }

    widget_ref(&harness).push_action(ViewAction::SelectRange(SentimentRangePreset::All));
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).price_status() == &PriceOverlayStatus::Ready(btc_key.clone())
            && widget_ref(h)
                .active_price_series()
                .is_some_and(|s| s.valid_count == 500)
    });
    let series_all = widget_ref(&harness).active_price_series().expect("all");
    assert_eq!(series_all.earliest_candle_day, Some(END_EPOCH_DAY - 499));
    let queries_after_all = paginated.queries().len();

    let plot_r = harness.rect_of(
        widget_ref(&harness)
            .overview_view()
            .expect("ov")
            .chart
            .plot_host(),
    );
    let mid_x = plot_r.origin.x.0 + plot_r.size.width.0 * 0.5;
    let mid_y = plot_r.origin.y.0 + plot_r.size.height.0 * 0.5;
    harness.wheel_px(mid_x, mid_y, 0.0, -120.0, Default::default());
    harness.drag((mid_x, mid_y), (mid_x + 80.0, mid_y), 3);
    widget_ref(&harness).push_action(ViewAction::SelectRange(SentimentRangePreset::D90));
    harness.pump_frames(3, 16.6);
    widget_ref(&harness).push_action(ViewAction::SelectRange(SentimentRangePreset::Y1));
    harness.pump_frames(3, 16.6);
    assert_eq!(paginated.queries().len(), queries_after_all);
}

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use data_core::{download::BoxFuture, stream::DataStream, time::UnixMillis};
use kytrix_model::{
    domains::{
        CalendarDate, CnnIndicatorKind, CnnIndicatorPoint, CnnIndicatorSeries, CryptoEtfSnapshot,
        CryptoFearAndGreedSeries, EconomicCalendarDetail, EconomicCalendarRange,
        EconomicCalendarSnapshot, FearAndGreedHistoryPoint,
        FearAndGreedSnapshot as ModelFearAndGreedSnapshot, MarketIndexQuote, MarketIndicesCatalog,
        NewsEvent, PentagonPizzaIndexSnapshot, ShippingArea, ShippingUpdate,
        UsStocksFearAndGreedSeries, WalletChain, WalletSelection, WalletTransfer, XFeedEvent,
        XPostsBatch, XSelection, XUserProfile,
    },
    error::{KytrixError, MutationOutcome},
    memory::InMemoryKytrixHub,
    ports::KytrixDataSource,
    session::{PlanCode, PlanFeatures, SessionEntitlements},
};
use market_model::{
    error::VenueLoadState,
    instrument::{Instrument, ListingInfo, ListingKey, ListingStatus, QuantityKind},
    market::Candle,
    memory::InMemoryMarketHub,
    ports::{CatalogReader, MarketDataSource, VenueDirectory},
    venue::{BINANCE_SPOT, CapabilityId, CapabilitySet, LONGBRIDGE_US, VenueId, VenueRoute},
};
use rust_decimal::Decimal;
use smol_str::SmolStr;
use tokio::sync::{Notify, watch};
use ui::math::px;
use widget::{
    contract::Widget,
    descriptor::{InstrumentRole, WidgetCategory},
    headless::{
        assertions::{assert_contains_text, assert_not_contains_text, find_node_by_text},
        harness::WidgetHarness,
    },
    persistence::{VersionedWidgetConfig, WidgetConfig},
};
use widget_fear_and_greed::{
    analytics::MS_PER_DAY,
    config::{FearAndGreedConfig, SentimentMarket, SentimentRangePreset, UsStocksViewMode},
    service::PriceOverlayStatus,
    view::shell::{ResponsiveTier, ViewAction},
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
                        let reference = matches!(
                            kind,
                            CnnIndicatorKind::MarketMomentumSp500
                                | CnnIndicatorKind::MarketVolatilityVix
                        )
                        .then_some(val - 3.5);
                        CnnIndicatorPoint {
                            date: day_date(day),
                            value: val,
                            reference,
                        }
                    })
                    .collect();
                CnnIndicatorSeries {
                    kind,
                    current_score_bps: 5200 + (k_idx as u16) * 300,
                    latest_value: ind_hist.last().map(|p| p.value),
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

    fn subscribe_pentagon_pizza_index(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<PentagonPizzaIndexSnapshot>, KytrixError>> {
        self.hub.subscribe_pentagon_pizza_index()
    }

    fn subscribe_news(&self) -> BoxFuture<'_, Result<DataStream<NewsEvent>, KytrixError>> {
        self.hub.subscribe_news()
    }

    fn subscribe_market_indices(
        &self,
        codes: Vec<SmolStr>,
    ) -> BoxFuture<'_, Result<DataStream<MarketIndexQuote>, KytrixError>> {
        self.hub.subscribe_market_indices(codes)
    }

    fn subscribe_shipping_chokepoint(
        &self,
        area: ShippingArea,
    ) -> BoxFuture<'_, Result<DataStream<ShippingUpdate>, KytrixError>> {
        self.hub.subscribe_shipping_chokepoint(area)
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

    fn search_x_users(
        &self,
        query: SmolStr,
    ) -> BoxFuture<'_, Result<Vec<XUserProfile>, KytrixError>> {
        self.hub.search_x_users(query)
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
    ListingInfo {
        key: ListingKey::new(route, symbol),
        instrument: Instrument::Spot {
            base: SmolStr::new(base),
            quote: SmolStr::new(quote),
            disambiguator: None,
        },
        status: ListingStatus::Trading,
        description: Some(SmolStr::new(format!("{base}/{quote}"))),
        native_symbol: SmolStr::new(symbol),
        price_tick: Decimal::new(1, 2),
        qty_step: Decimal::new(1, 4),
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: CapabilitySet::bit(CapabilityId::Candlesticks),
    }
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
            let spy = spot_listing(lb_us, "SPY", "USD", "SPY.US");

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
        .plot_host;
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

    let plot_node = widget_ref(&harness).overview_view().expect("ov").plot_host;
    let plot_rect = harness.rect_of(plot_node);
    let mid_x = plot_rect.origin.x.value() + plot_rect.size.width.value() * 0.5;
    let mid_y = plot_rect.origin.y.value() + plot_rect.size.height.value() * 0.5;

    harness.wheel_px(mid_x, mid_y, 0.0, 120.0, Default::default());
    let span_after_zoom = {
        let vp = widget_ref(&harness).active_viewport();
        vp.end_idx - vp.start_idx
    };
    assert!(span_after_zoom < 31.0);

    harness.drag((mid_x, mid_y), (mid_x + 90.0, mid_y), 3);
    assert!(!widget_ref(&harness).active_viewport().is_following_latest);

    let jump_btn = widget_ref(&harness).toolbar().jump_btn.root();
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

    let eth_idx = widget_ref(&harness)
        .overlay_candidates()
        .iter()
        .position(|c| c.listing == rig.eth_key)
        .expect("ETH candidate");
    widget_ref(&harness).push_action(ViewAction::SelectOverlayCandidate(Some(eth_idx)));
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
        &PriceOverlayStatus::Unavailable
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

    assert_eq!(ResponsiveTier::from_width(1280.0), ResponsiveTier::Wide);
    assert_eq!(ResponsiveTier::from_width(600.0), ResponsiveTier::Medium);
    assert_eq!(ResponsiveTier::from_width(400.0), ResponsiveTier::Narrow);

    harness.resize(600.0, 720.0);
    harness.pump_frames(2, 16.6);
    assert_eq!(
        widget_ref(&harness).overview_view().expect("ov").tier,
        ResponsiveTier::Medium
    );

    harness.resize(400.0, 720.0);
    harness.pump_frames(2, 16.6);
    assert_eq!(
        widget_ref(&harness).overview_view().expect("ov").tier,
        ResponsiveTier::Narrow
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

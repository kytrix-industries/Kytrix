use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use data_core::time::UnixMillis;
use kytrix_model::{
    domains::{
        CalendarDate, CnnIndicatorKind, CnnIndicatorPoint, CnnIndicatorSeries,
        CryptoFearAndGreedSeries, FearAndGreedHistoryPoint,
        FearAndGreedSnapshot as ModelFearAndGreedSnapshot, FiniteF64, OptFiniteF64,
        UsStocksFearAndGreedSeries,
    },
    memory::InMemoryKytrixHub,
    ports::KytrixDataSource,
    session::{PlanCode, PlanFeatures, SessionEntitlements},
};
use market_model::{
    error::VenueLoadState,
    instrument::{
        Instrument, InstrumentSelection, ListingInfo, ListingKey, ListingStatus, QuantityKind,
    },
    market::Candle,
    memory::InMemoryMarketHub,
    ports::{CatalogReader, MarketDataSource, VenueDirectory},
    venue::{BINANCE_SPOT, CapabilityId, CapabilitySet, LONGBRIDGE_US, VenueId, VenueRoute},
};
use rust_decimal::Decimal;
use smol_str::SmolStr;
use ui::{
    app::FrameOutcome,
    event::{InputKind, Modifiers},
    math::{LogicalPoint, px},
};
use widget::headless::harness::WidgetHarness;
use widget_fear_and_greed::{
    analytics::MS_PER_DAY,
    config::{FearAndGreedConfig, SentimentRangePreset},
    service::PriceOverlayStatus,
    view::shell::ViewAction,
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

fn make_full_snapshot(len: usize, latest_bps: u16) -> ModelFearAndGreedSnapshot {
    let start_day = END_EPOCH_DAY - (len as i32) + 1;
    let crypto_hist: Vec<FearAndGreedHistoryPoint> = (0..len)
        .map(|i| FearAndGreedHistoryPoint {
            date: day_date(start_day + i as i32),
            score_bps: if i + 1 == len {
                latest_bps
            } else {
                3500 + ((i as u16 * 31) % 4500)
            },
        })
        .collect();
    let us_hist: Vec<FearAndGreedHistoryPoint> = (0..len)
        .map(|i| FearAndGreedHistoryPoint {
            date: day_date(start_day + i as i32),
            score_bps: 4000 + ((i as u16 * 23) % 4000),
        })
        .collect();
    let indicators: Vec<CnnIndicatorSeries> = CnnIndicatorKind::ALL
        .iter()
        .enumerate()
        .map(|(k_idx, &kind)| {
            let ind_hist: Vec<CnnIndicatorPoint> = (0..260)
                .map(|j| {
                    let day = END_EPOCH_DAY - 259 + j;
                    let val = 100.0 + f64::from(j) * 0.4 + (k_idx as f64) * 4.0;
                    CnnIndicatorPoint {
                        date: day_date(day),
                        value: FiniteF64::new(val).expect("finite"),
                        reference: OptFiniteF64::some(val - 2.0).expect("finite"),
                    }
                })
                .collect();
            CnnIndicatorSeries {
                kind,
                current_score_bps: 5200 + (k_idx as u16) * 200,
                latest_value: OptFiniteF64::from_option(ind_hist.last().map(|p| p.value.get()))
                    .expect("finite"),
                history: ind_hist,
                updated_at_ms: ts_ms(i64::from(END_EPOCH_DAY) * MS_PER_DAY),
            }
        })
        .collect();
    ModelFearAndGreedSnapshot {
        crypto: Some(CryptoFearAndGreedSeries {
            current_score_bps: latest_bps,
            history: crypto_hist,
            updated_at_ms: ts_ms(i64::from(END_EPOCH_DAY) * MS_PER_DAY),
        }),
        us_stocks: Some(UsStocksFearAndGreedSeries {
            current_score_bps: us_hist.last().map_or(5000, |p| p.score_bps),
            history: us_hist,
            indicators,
            updated_at_ms: ts_ms(i64::from(END_EPOCH_DAY) * MS_PER_DAY),
        }),
        updated_at_ms: ts_ms(i64::from(END_EPOCH_DAY) * MS_PER_DAY),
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

struct PerfRig {
    kytrix: Arc<InMemoryKytrixHub>,
    btc_key: ListingKey,
    eth_key: ListingKey,
    crypto_keys: Vec<ListingKey>,
}

fn spawn_perf_harness() -> (WidgetHarness, PerfRig) {
    let slot: Arc<Mutex<Option<PerfRig>>> = Arc::new(Mutex::new(None));
    let slot_init = Arc::clone(&slot);
    let harness = WidgetHarness::for_widget::<FearAndGreedWidget>(
        i18n_locales::catalog::embedded(),
        FearAndGreedConfig::default(),
        move |_rt, services, host| {
            let kytrix = Arc::new(InMemoryKytrixHub::new());
            kytrix.set_entitlements(Some(SessionEntitlements {
                revision: 1,
                plan: PlanCode::Pro,
                features: PlanFeatures {
                    fear_and_greed: true,
                    ..PlanFeatures::default()
                },
                next_change_at: None,
            }));
            kytrix.state.write().fear_and_greed = Ok(Some(make_full_snapshot(500, 6800)));

            let market = Arc::new(InMemoryMarketHub::new());
            let binance = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
            let lb_us = VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US);
            let btc = spot_listing(binance.clone(), "BTC", "USDT", "BTCUSDT");
            let eth = spot_listing(binance.clone(), "ETH", "USDT", "ETHUSDT");
            let spy = spot_listing(lb_us, "SPY", "USD", "SPY/USD");
            let mut listings = vec![eth.clone(), btc.clone(), spy.clone()];
            let mut crypto_keys = vec![btc.key.clone(), eth.key.clone()];
            for i in 2..10 {
                let sym = format!("SYM{i}USDT");
                let info = spot_listing(binance.clone(), &format!("SYM{i}"), "USDT", &sym);
                crypto_keys.push(info.key.clone());
                listings.push(info);
            }
            market.set_catalog(Vec::new(), listings);
            market.set_venue_state(VenueId::Binance, VenueLoadState::Loaded);
            market.set_venue_state(VenueId::Longbridge, VenueLoadState::Loaded);
            {
                let mut st = market.state.write();
                for (i, key) in crypto_keys.iter().enumerate() {
                    st.candles.insert(
                        key.clone(),
                        Ok(make_daily_candles(500, 2_500 + (i as i64) * 500)),
                    );
                }
                st.candles.insert(spy.key, Ok(make_daily_candles(500, 500)));
            }

            services
                .insert::<dyn KytrixDataSource>(Arc::clone(&kytrix) as Arc<dyn KytrixDataSource>);
            services
                .insert::<dyn MarketDataSource>(Arc::clone(&market) as Arc<dyn MarketDataSource>);
            services.insert::<dyn CatalogReader>(Arc::clone(&market) as Arc<dyn CatalogReader>);
            services.insert::<dyn VenueDirectory>(Arc::clone(&market) as Arc<dyn VenueDirectory>);
            host.venue_states.sync_from_directory(market.as_ref());
            host.account.set(Some(SmolStr::new_static("perf-acct")));

            *slot_init.lock().expect("rig") = Some(PerfRig {
                kytrix,
                btc_key: btc.key,
                eth_key: eth.key,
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

#[derive(Clone, Copy)]
struct Counters {
    base_chart: u64,
    hover_chart: u64,
    factor_base: u64,
    factor_hover: u64,
    analytics: u64,
    price_fetches: u64,
    gauge: u64,
    overview_mounts: u64,
    factors_mounts: u64,
    toolbar_mounts: u64,
    churn: u64,
}

fn snapshot_counters(w: &FearAndGreedWidget) -> Counters {
    Counters {
        base_chart: w.base_chart_builds(),
        hover_chart: w.hover_chart_updates(),
        factor_base: w.factor_base_builds(),
        factor_hover: w.factor_hover_updates(),
        analytics: w.analytics_rebuilds(),
        price_fetches: w.price_fetches(),
        gauge: w.gauge_state_updates(),
        overview_mounts: w.overview_view_mounts(),
        factors_mounts: w.factors_view_mounts(),
        toolbar_mounts: w.toolbar_mounts(),
        churn: w.node_churn_count(),
    }
}

#[test]
fn twenty_one_zero_churn_structural_invariants() {
    let (mut harness, rig) = spawn_perf_harness();
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).snapshot().is_some() && widget_ref(h).overview_view().is_some()
    });
    harness.pump_until_idle(60);

    let plot_rect = harness.rect_of(
        widget_ref(&harness)
            .overview_view()
            .expect("ov")
            .chart
            .plot_host(),
    );

    let dom_len_steady = harness.dom_nodes().len();
    let c_steady = snapshot_counters(widget_ref(&harness));
    let same_snap = make_full_snapshot(500, 6800);
    {
        let mut st = rig.kytrix.state.write();
        st.fear_and_greed = Ok(Some(same_snap.clone()));
        for prod in &st.fear_and_greed_producers {
            let _ = prod.try_push(same_snap.clone());
        }
    }
    let steady_out = harness.pump_frame(16.6);
    assert!(!steady_out.did_layout && !steady_out.did_paint);
    assert_eq!(harness.dom_nodes().len(), dom_len_steady);
    let c_steady_after = snapshot_counters(widget_ref(&harness));
    assert_eq!(c_steady_after.base_chart, c_steady.base_chart);
    assert_eq!(c_steady_after.gauge, c_steady.gauge);
    assert_eq!(c_steady_after.overview_mounts, c_steady.overview_mounts);
    assert_eq!(c_steady_after.churn, c_steady.churn);

    let (ov_gauge_ids, arc_ver_before, needle_ver_before) = {
        let g = &widget_ref(&harness).overview_view().expect("ov").gauge;
        let w = harness.window();
        (
            (
                g.root(),
                g.arc_node(),
                g.needle_node(),
                g.value_node(),
                g.label_node(),
            ),
            w.canvas_content(g.arc_node()).map(|c| c.version),
            w.canvas_content(g.needle_node()).map(|c| c.version),
        )
    };
    harness.set_reduce_motion(true);
    let snap_same_band = make_full_snapshot(500, 7200);
    {
        let mut st = rig.kytrix.state.write();
        st.fear_and_greed = Ok(Some(snap_same_band.clone()));
        for prod in &st.fear_and_greed_producers {
            let _ = prod.try_push(snap_same_band.clone());
        }
    }
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).gauge_state_updates() > c_steady_after.gauge
    });
    {
        let g = &widget_ref(&harness).overview_view().expect("ov").gauge;
        let w = harness.window();
        assert_eq!(
            w.canvas_content(g.arc_node()).map(|c| c.version),
            arc_ver_before
        );
        assert_eq!(
            w.canvas_content(g.needle_node()).map(|c| c.version),
            needle_ver_before
        );
        assert_eq!(
            widget_ref(&harness).node_churn_count(),
            c_steady_after.churn
        );
    }

    let c_before_cross_band = snapshot_counters(widget_ref(&harness));
    let snap_gauge = make_full_snapshot(500, 8100);
    {
        let mut st = rig.kytrix.state.write();
        st.fear_and_greed = Ok(Some(snap_gauge.clone()));
        for prod in &st.fear_and_greed_producers {
            let _ = prod.try_push(snap_gauge.clone());
        }
    }
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).gauge_state_updates() > c_before_cross_band.gauge
    });
    assert!(!harness.window().has_active_animations());
    {
        let g = &widget_ref(&harness).overview_view().expect("ov").gauge;
        let w = harness.window();
        assert_eq!(
            (
                g.root(),
                g.arc_node(),
                g.needle_node(),
                g.value_node(),
                g.label_node(),
            ),
            ov_gauge_ids
        );
        assert_ne!(
            w.canvas_content(g.arc_node()).map(|c| c.version),
            arc_ver_before
        );
        assert_eq!(
            w.canvas_content(g.needle_node()).map(|c| c.version),
            needle_ver_before
        );
        assert_eq!(
            widget_ref(&harness).node_churn_count(),
            c_before_cross_band.churn
        );
    }

    widget_ref(&harness).push_action(ViewAction::SelectRange(SentimentRangePreset::All));
    harness.pump_frames(2, 16.6);

    let dom_len_hover = harness.dom_nodes().len();
    let c0 = snapshot_counters(widget_ref(&harness));
    for step in 0..60 {
        let frac = 0.02 + 0.9 * (step as f32 / 59.0);
        let out = hover_frame(
            &mut harness,
            plot_rect.origin.x.value() + plot_rect.size.width.value() * frac,
            plot_rect.origin.y.value() + plot_rect.size.height.value() * 0.5,
        );
        assert!(!out.did_layout);
    }
    let c1 = snapshot_counters(widget_ref(&harness));
    assert!(c1.hover_chart > c0.hover_chart);
    assert_eq!(c1.base_chart, c0.base_chart);
    assert_eq!(c1.analytics, c0.analytics);
    assert_eq!(c1.price_fetches, c0.price_fetches);
    assert_eq!(c1.overview_mounts, c0.overview_mounts);
    assert_eq!(c1.toolbar_mounts, c0.toolbar_mounts);
    assert_eq!(c1.churn, c0.churn);
    assert_eq!(harness.dom_nodes().len(), dom_len_hover);

    let same_x = {
        let base = widget_ref(&harness).last_overview_base().expect("base");
        let mid_idx = (base.visible.0 + base.visible.1) / 2;
        plot_rect.origin.x.value() + base.proj.index_to_x(mid_idx as f64)
    };
    let base_y = plot_rect.origin.y.value() + plot_rect.size.height.value() * 0.3;
    let _ = hover_frame(&mut harness, same_x, base_y);
    harness.pump_until_idle(20);
    let c_same_before = snapshot_counters(widget_ref(&harness));
    for (dx, dy) in [(0.15_f32, 0.15_f32), (-0.15, -0.15), (0.1, -0.1)] {
        let out = hover_frame(&mut harness, same_x + dx, base_y + dy);
        assert!(!out.did_layout);
        assert!(!out.did_paint);
    }
    let c_subpixel_after = snapshot_counters(widget_ref(&harness));
    assert_eq!(c_subpixel_after.hover_chart, c_same_before.hover_chart);
    assert_eq!(c_subpixel_after.churn, c_same_before.churn);

    for y_frac in [0.4_f32, 0.55, 0.7, 0.45] {
        let ch_before = {
            let ov = widget_ref(&harness).overview_view().expect("ov");
            harness
                .window()
                .node_motion(ov.chart.crosshair_h())
                .translate
                .y
        };
        let out = hover_frame(
            &mut harness,
            same_x,
            plot_rect.origin.y.value() + plot_rect.size.height.value() * y_frac,
        );
        assert!(!out.did_layout);
        assert!(out.did_paint);
        let ch_after = {
            let ov = widget_ref(&harness).overview_view().expect("ov");
            harness
                .window()
                .node_motion(ov.chart.crosshair_h())
                .translate
                .y
        };
        assert_ne!(ch_after, ch_before);
    }
    let c_same_after = snapshot_counters(widget_ref(&harness));
    assert_eq!(c_same_after.hover_chart, c_same_before.hover_chart);
    assert_eq!(c_same_after.base_chart, c_same_before.base_chart);
    assert_eq!(c_same_after.churn, c_same_before.churn);

    let exit_out = hover_frame(&mut harness, 4.0, 4.0);
    assert!(!exit_out.did_layout);
    let c2 = snapshot_counters(widget_ref(&harness));
    assert!(c2.hover_chart > c_same_after.hover_chart);
    assert_eq!(c2.base_chart, c_same_after.base_chart);
    assert_eq!(c2.analytics, c_same_after.analytics);
    assert_eq!(c2.churn, c_same_after.churn);
    assert_eq!(harness.dom_nodes().len(), dom_len_hover);

    harness.wheel_px(
        plot_rect.origin.x.value() + plot_rect.size.width.value() * 0.5,
        plot_rect.origin.y.value() + plot_rect.size.height.value() * 0.5,
        0.0,
        -120.0,
        Default::default(),
    );
    harness.drag(
        (
            plot_rect.origin.x.value() + plot_rect.size.width.value() * 0.5,
            plot_rect.origin.y.value() + plot_rect.size.height.value() * 0.5,
        ),
        (
            plot_rect.origin.x.value() + plot_rect.size.width.value() * 0.7,
            plot_rect.origin.y.value() + plot_rect.size.height.value() * 0.5,
        ),
        3,
    );
    let c3 = snapshot_counters(widget_ref(&harness));
    assert!(c3.base_chart > c2.base_chart);
    assert_eq!(c3.analytics, c2.analytics);
    assert_eq!(c3.price_fetches, c2.price_fetches);
    assert_eq!(c3.gauge, c2.gauge);
    assert_eq!(c3.churn, c2.churn);

    widget_ref(&harness).push_action(ViewAction::TogglePriceOverlay);
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).price_status() == &PriceOverlayStatus::Ready(rig.btc_key.clone())
    });
    let c_ov_ready = snapshot_counters(widget_ref(&harness));
    widget_ref(&harness).push_action(ViewAction::SetPriceLogScale(true));
    harness.pump_frames(2, 16.6);
    let c4 = snapshot_counters(widget_ref(&harness));
    assert!(c4.base_chart > c_ov_ready.base_chart);
    assert_eq!(c4.price_fetches, c_ov_ready.price_fetches);
    assert_eq!(c4.analytics, c_ov_ready.analytics);
    assert_eq!(c4.churn, c_ov_ready.churn);

    harness.wheel_px(
        plot_rect.origin.x.value() + plot_rect.size.width.value() * 0.5,
        plot_rect.origin.y.value() + plot_rect.size.height.value() * 0.5,
        0.0,
        -120.0,
        Default::default(),
    );
    harness.drag(
        (
            plot_rect.origin.x.value() + plot_rect.size.width.value() * 0.5,
            plot_rect.origin.y.value() + plot_rect.size.height.value() * 0.5,
        ),
        (
            plot_rect.origin.x.value() + plot_rect.size.width.value() * 0.65,
            plot_rect.origin.y.value() + plot_rect.size.height.value() * 0.5,
        ),
        3,
    );
    let c_local_pan_zoom = snapshot_counters(widget_ref(&harness));
    assert!(c_local_pan_zoom.base_chart > c4.base_chart);
    assert_eq!(c_local_pan_zoom.price_fetches, c4.price_fetches);
    assert_eq!(c_local_pan_zoom.churn, c4.churn);

    harness.click_node(widget_ref(&harness).toolbar().layers_btn.root());
    harness.pump_frames(2, 16.6);
    let c4_pop_open = snapshot_counters(widget_ref(&harness));
    let (zone_sw, ma7_sw, ma30_sw, cross_sw) = widget_ref(&harness)
        .layers_popover()
        .expect("layers popover")
        .with_ui(|ui| {
            (
                ui.zone_switch.root(),
                ui.ma7_switch.root(),
                ui.ma30_switch.root(),
                ui.cross_switch.root(),
            )
        })
        .expect("ui");
    for sw in [zone_sw, ma7_sw, ma30_sw, cross_sw] {
        harness.click_node(sw);
    }
    harness.pump_frames(2, 16.6);
    let c5 = snapshot_counters(widget_ref(&harness));
    assert!(c5.base_chart > c4_pop_open.base_chart);
    assert_eq!(c5.price_fetches, c4_pop_open.price_fetches);
    assert_eq!(c5.analytics, c4_pop_open.analytics);
    assert_eq!(c5.churn, c4_pop_open.churn);
    assert!(widget_ref(&harness).layers_popover().is_some());
    widget_ref(&harness).push_action(ViewAction::ToggleLayersPopover);
    harness.pump_frames(2, 16.6);

    widget_ref(&harness).push_action(ViewAction::SelectRange(SentimentRangePreset::D30));
    harness.pump_frames(2, 16.6);
    let c6 = snapshot_counters(widget_ref(&harness));
    assert!(c6.base_chart > c5.base_chart);
    assert_eq!(c6.analytics, c5.analytics);
    assert_eq!(c6.price_fetches, c5.price_fetches);
    assert_eq!(c6.churn, c5.churn);

    widget_ref(&harness).push_action(ViewAction::LocateHistoryIdx(200));
    harness.pump_frames(2, 16.6);
    let c7 = snapshot_counters(widget_ref(&harness));
    assert!(c7.base_chart > c6.base_chart);
    assert_eq!(c7.analytics, c6.analytics);
    assert_eq!(c7.churn, c6.churn);

    harness
        .spy
        .queue_picker_selection(InstrumentSelection::new(rig.eth_key.clone()));
    widget_ref(&harness).push_action(ViewAction::OpenOverlayPicker);
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).price_status() == &PriceOverlayStatus::Ready(rig.eth_key.clone())
    });
    let c8_before = snapshot_counters(widget_ref(&harness));
    harness
        .spy
        .queue_picker_selection(InstrumentSelection::new(rig.btc_key.clone()));
    widget_ref(&harness).push_action(ViewAction::OpenOverlayPicker);
    harness.pump_frames(2, 16.6);
    let c8 = snapshot_counters(widget_ref(&harness));
    assert_eq!(c8.price_fetches, c8_before.price_fetches);
    assert_eq!(c8.analytics, c8_before.analytics);

    widget_ref(&harness).push_action(ViewAction::SetPriceLogScale(true));
    harness.pump_frames(2, 16.6);
    harness
        .spy
        .queue_picker_selection(InstrumentSelection::new(rig.btc_key.clone()));
    widget_ref(&harness).push_action(ViewAction::OpenOverlayPicker);
    harness.pump_frames(2, 16.6);
    let c7_repeat = snapshot_counters(widget_ref(&harness));
    assert_eq!(c7_repeat.base_chart, c8.base_chart);
    assert_eq!(c7_repeat.price_fetches, c8.price_fetches);
    assert_eq!(c7_repeat.analytics, c8.analytics);
    assert_eq!(c7_repeat.churn, c8.churn);

    widget_ref(&harness).push_action(ViewAction::TogglePriceOverlay);
    harness.pump_frames(2, 16.6);
    widget_ref(&harness).push_action(ViewAction::TogglePriceOverlay);
    harness.pump_frames(2, 16.6);
    let c7_toggle_roundtrip = snapshot_counters(widget_ref(&harness));
    assert_eq!(c7_toggle_roundtrip.price_fetches, c8.price_fetches);

    harness.bump_catalog();
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).price_status() == &PriceOverlayStatus::Ready(rig.btc_key.clone())
    });
    let c8_bumped = snapshot_counters(widget_ref(&harness));
    assert_eq!(c8_bumped.price_fetches, c8.price_fetches + 1);
    assert_eq!(widget_ref(&harness).price_cache().len(), 1);

    for key in &rig.crypto_keys {
        harness
            .spy
            .queue_picker_selection(InstrumentSelection::new(key.clone()));
        widget_ref(&harness).push_action(ViewAction::OpenOverlayPicker);
        harness.pump_until(Duration::from_secs(2), |h| {
            widget_ref(h).price_status() == &PriceOverlayStatus::Ready(key.clone())
        });
    }
    assert!(widget_ref(&harness).price_cache().len() <= 8);
    assert_eq!(widget_ref(&harness).price_cache().len(), 8);

    widget_ref(&harness).push_action(ViewAction::TogglePriceOverlay);
    harness.pump_frames(2, 16.6);

    let c9_before = snapshot_counters(widget_ref(&harness));
    harness.click_node(widget_ref(&harness).header_tabs()[1]);
    harness.pump_frames(2, 16.6);
    harness.click_node(widget_ref(&harness).header_tabs()[0]);
    harness.pump_frames(2, 16.6);
    let c9 = snapshot_counters(widget_ref(&harness));
    assert_eq!(c9.overview_mounts, c9_before.overview_mounts);
    assert_eq!(c9.factors_mounts, 0);
    assert_eq!(c9.analytics, c9_before.analytics);
    assert_eq!(c9.churn, c9_before.churn);

    let header_tabs_before = widget_ref(&harness).header_tabs().to_vec();
    let toolbar_root_before = widget_ref(&harness).toolbar().root;
    harness.click_node(widget_ref(&harness).header_tabs()[1]);
    harness.pump_frames(2, 16.6);
    widget_ref(&harness).push_action(ViewAction::SelectUsView(
        widget_fear_and_greed::config::UsStocksViewMode::Factors,
    ));
    harness.pump_frames(2, 16.6);
    let c10_mounted = snapshot_counters(widget_ref(&harness));
    assert_eq!(c10_mounted.factors_mounts, 1);
    widget_ref(&harness).push_action(ViewAction::SelectUsView(
        widget_fear_and_greed::config::UsStocksViewMode::Overview,
    ));
    harness.pump_frames(2, 16.6);
    widget_ref(&harness).push_action(ViewAction::SelectUsView(
        widget_fear_and_greed::config::UsStocksViewMode::Factors,
    ));
    harness.pump_frames(2, 16.6);
    let c10 = snapshot_counters(widget_ref(&harness));
    assert_eq!(c10.factors_mounts, 1);
    assert_eq!(c10.toolbar_mounts, c10_mounted.toolbar_mounts);
    assert_eq!(widget_ref(&harness).toolbar().root, toolbar_root_before);
    assert_eq!(
        widget_ref(&harness).header_tabs(),
        header_tabs_before.as_slice()
    );
    assert_eq!(c10.analytics, c10_mounted.analytics);

    let c11_before = snapshot_counters(widget_ref(&harness));
    for kind in CnnIndicatorKind::ALL {
        widget_ref(&harness).push_action(ViewAction::SelectCnnIndicator(kind));
        harness.pump_frames(2, 16.6);
    }
    let c11 = snapshot_counters(widget_ref(&harness));
    assert!(c11.factor_base > c11_before.factor_base);
    assert_eq!(c11.factors_mounts, c11_before.factors_mounts);
    assert_eq!(c11.analytics, c11_before.analytics);
    assert_eq!(c11.churn, c11_before.churn);

    let factor_rect = harness.rect_of(
        widget_ref(&harness)
            .factors_view()
            .expect("factors")
            .chart
            .plot_host(),
    );
    let c12_before = snapshot_counters(widget_ref(&harness));
    for kind in [
        CnnIndicatorKind::MarketMomentumSp500,
        CnnIndicatorKind::PutCallOptions,
    ] {
        widget_ref(&harness).push_action(ViewAction::SelectCnnIndicator(kind));
        harness.pump_frames(2, 16.6);
        let c_fbase = widget_ref(&harness).factor_base_builds();
        for step in 0..15 {
            let frac = 0.1 + 0.8 * (step as f32 / 14.0);
            let out = hover_frame(
                &mut harness,
                factor_rect.origin.x.value() + factor_rect.size.width.value() * frac,
                factor_rect.origin.y.value() + factor_rect.size.height.value() * 0.5,
            );
            assert!(!out.did_layout);
        }
        assert_eq!(widget_ref(&harness).factor_base_builds(), c_fbase);
    }
    let c12 = snapshot_counters(widget_ref(&harness));
    assert!(c12.factor_hover > c12_before.factor_hover);
    assert_eq!(c12.churn, c12_before.churn);

    let f_same_x = {
        let base = widget_ref(&harness).last_factor_base().expect("f_base");
        let mid_idx = base.proj.total_len / 2;
        factor_rect.origin.x.value() + base.proj.index_to_x(mid_idx as f64)
    };
    let f_base_y = factor_rect.origin.y.value() + factor_rect.size.height.value() * 0.35;
    let _ = hover_frame(&mut harness, f_same_x, f_base_y);
    harness.pump_until_idle(20);
    let c_f_same_before = snapshot_counters(widget_ref(&harness));
    for (dx, dy) in [(0.15_f32, 0.15_f32), (-0.15, -0.15), (0.1, -0.1)] {
        let out = hover_frame(&mut harness, f_same_x + dx, f_base_y + dy);
        assert!(!out.did_layout);
        assert!(!out.did_paint);
    }
    for y_frac in [0.45_f32, 0.65, 0.3] {
        let ch_before = {
            let fv = widget_ref(&harness).factors_view().expect("factors");
            harness
                .window()
                .node_motion(fv.chart.crosshair_h())
                .translate
                .y
        };
        let out = hover_frame(
            &mut harness,
            f_same_x,
            factor_rect.origin.y.value() + factor_rect.size.height.value() * y_frac,
        );
        assert!(!out.did_layout);
        assert!(out.did_paint);
        let ch_after = {
            let fv = widget_ref(&harness).factors_view().expect("factors");
            harness
                .window()
                .node_motion(fv.chart.crosshair_h())
                .translate
                .y
        };
        assert_ne!(ch_after, ch_before);
    }
    let c_f_same_after = snapshot_counters(widget_ref(&harness));
    assert_eq!(c_f_same_after.factor_hover, c_f_same_before.factor_hover);
    assert_eq!(c_f_same_after.factor_base, c_f_same_before.factor_base);
    assert_eq!(c_f_same_after.churn, c_f_same_before.churn);

    widget_ref(&harness).push_action(ViewAction::SelectUsView(
        widget_fear_and_greed::config::UsStocksViewMode::Overview,
    ));
    harness.click_node(widget_ref(&harness).header_tabs()[0]);
    harness.pump_frames(2, 16.6);
    harness.drag(
        (
            plot_rect.origin.x.value() + plot_rect.size.width.value() * 0.5,
            plot_rect.origin.y.value() + plot_rect.size.height.value() * 0.5,
        ),
        (
            plot_rect.origin.x.value() + plot_rect.size.width.value() * 0.75,
            plot_rect.origin.y.value() + plot_rect.size.height.value() * 0.5,
        ),
        3,
    );
    assert!(!widget_ref(&harness).active_viewport().is_following_latest);

    let c13_before = snapshot_counters(widget_ref(&harness));
    let pushed = make_full_snapshot(501, 7900);
    {
        let mut st = rig.kytrix.state.write();
        st.fear_and_greed = Ok(Some(pushed.clone()));
        for prod in &st.fear_and_greed_producers {
            let _ = prod.try_push(pushed.clone());
        }
    }
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).analytics_rebuilds() > c13_before.analytics
    });
    let c13 = snapshot_counters(widget_ref(&harness));
    assert!(!widget_ref(&harness).active_viewport().is_following_latest);
    assert_eq!(c13.overview_mounts, c13_before.overview_mounts);
    assert_eq!(c13.toolbar_mounts, c13_before.toolbar_mounts);
    assert_eq!(c13.churn, c13_before.churn);

    let resize_gauge_ids = {
        let g = &widget_ref(&harness).overview_view().expect("ov").gauge;
        (
            g.root(),
            g.arc_node(),
            g.needle_node(),
            g.value_node(),
            g.label_node(),
        )
    };
    let dom_len_resize = harness.dom_nodes().len();
    let c14_before = snapshot_counters(widget_ref(&harness));
    harness.resize(620.0, 720.0);
    harness.pump_frames(2, 16.6);
    let resize_gauge_med = {
        let g = &widget_ref(&harness).overview_view().expect("ov").gauge;
        (
            g.root(),
            g.arc_node(),
            g.needle_node(),
            g.value_node(),
            g.label_node(),
        )
    };
    assert_eq!(resize_gauge_med, resize_gauge_ids);
    assert_eq!(harness.dom_nodes().len(), dom_len_resize);

    harness.resize(400.0, 720.0);
    harness.pump_frames(2, 16.6);
    let resize_gauge_narrow = {
        let g = &widget_ref(&harness).overview_view().expect("ov").gauge;
        (
            g.root(),
            g.arc_node(),
            g.needle_node(),
            g.value_node(),
            g.label_node(),
        )
    };
    assert_eq!(resize_gauge_narrow, resize_gauge_ids);
    assert_eq!(harness.dom_nodes().len(), dom_len_resize);

    harness.resize(1280.0, 800.0);
    harness.pump_frames(2, 16.6);
    let resize_gauge_wide = {
        let g = &widget_ref(&harness).overview_view().expect("ov").gauge;
        (
            g.root(),
            g.arc_node(),
            g.needle_node(),
            g.value_node(),
            g.label_node(),
        )
    };
    assert_eq!(resize_gauge_wide, resize_gauge_ids);
    assert_eq!(harness.dom_nodes().len(), dom_len_resize);

    let c14 = snapshot_counters(widget_ref(&harness));
    assert_eq!(c14.overview_mounts, c14_before.overview_mounts);
    assert_eq!(c14.toolbar_mounts, c14_before.toolbar_mounts);
    assert_eq!(c14.price_fetches, c14_before.price_fetches);
    assert_eq!(c14.analytics, c14_before.analytics);
    assert_eq!(c14.churn, c14_before.churn);

    widget_ref(&harness).push_action(ViewAction::TogglePriceOverlay);
    harness.pump_until(Duration::from_secs(2), |h| {
        widget_ref(h).active_price_series().is_some()
    });
    let c_disc_before = snapshot_counters(widget_ref(&harness));
    harness.set_venue_state(VenueId::Binance, VenueLoadState::Unloaded);
    harness.pump_frames(3, 16.6);
    let c_disc = snapshot_counters(widget_ref(&harness));
    assert!(widget_ref(&harness).overview_view().is_some());
    assert_eq!(c_disc.analytics, c_disc_before.analytics);
    assert_eq!(c_disc.overview_mounts, c_disc_before.overview_mounts);
    assert_eq!(c_disc.churn, c_disc_before.churn);
}

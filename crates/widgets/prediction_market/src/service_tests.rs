use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use data_core::{
    decimal::Decimal,
    download::BoxFuture,
    time::UnixMillis,
    translation::{LocalTranslationService, LocalTranslationStatus, LocalTranslator},
};
use i18n::locale::Locale;
use market_model::{
    error::VenueLoadState,
    market::OrderBookLevel,
    memory::InMemoryMarketHub,
    ports::MarketDataSource,
    prediction::{
        PredictionCategory, PredictionEventCard, PredictionEventRef, PredictionEventsPage,
        PredictionLegRef, PredictionMarketRef, PredictionOracleStatus, PredictionOrderBook,
        PredictionRange,
    },
    venue::{HYPERLIQUID_CORE_PERP, POLYMARKET_PREDICT, VenueId, VenueRoute},
};
use smol_str::SmolStr;
use tokio::sync::watch;
use ui::runtime::types::Dispatcher;
use widget::services::VenueStateTracker;

use crate::{
    clock::ManualPredictionClock,
    config::ScannerFilterConfig,
    service::{
        PredictionMarketService, PredictionServiceEvent, SeriesSlotKind, TranslationFailureKind,
        compute_backoff_ms,
    },
};

struct StubTranslator {
    status: LocalTranslationStatus,
    fail_error: Option<SmolStr>,
    batches: Arc<AtomicUsize>,
    status_tx: watch::Sender<LocalTranslationStatus>,
}

impl StubTranslator {
    fn new(status: LocalTranslationStatus, fail_error: Option<&str>) -> Self {
        let (status_tx, _) = watch::channel(status);
        Self {
            status,
            fail_error: fail_error.map(SmolStr::new),
            batches: Arc::new(AtomicUsize::new(0)),
            status_tx,
        }
    }
}

impl LocalTranslator for StubTranslator {
    fn is_build_supported(&self) -> bool {
        self.status != LocalTranslationStatus::Unavailable
    }

    fn is_model_loaded(&self) -> bool {
        self.status == LocalTranslationStatus::Ready
    }

    fn translate_batch<'a>(
        &'a self,
        target_language: &'a str,
        items: Vec<(SmolStr, String)>,
    ) -> BoxFuture<'a, Result<Vec<(SmolStr, String)>, SmolStr>> {
        let fail = self.fail_error.clone();
        let batches = Arc::clone(&self.batches);
        let lang = target_language.to_owned();
        Box::pin(async move {
            batches.fetch_add(1, Ordering::Relaxed);
            if let Some(err) = fail {
                return Err(err);
            }
            Ok(items
                .into_iter()
                .map(|(k, v)| (k, format!("[{lang}]{v}")))
                .collect())
        })
    }
}

impl LocalTranslationService for StubTranslator {
    fn status(&self) -> LocalTranslationStatus {
        self.status
    }

    fn subscribe_status(&self) -> watch::Receiver<LocalTranslationStatus> {
        self.status_tx.subscribe()
    }
}

fn drain_wait(
    rt: &tokio::runtime::Runtime,
    svc: &mut PredictionMarketService,
    min_events: usize,
) -> Vec<PredictionServiceEvent> {
    let mut collected = Vec::new();
    let mut scratch = Vec::new();
    for _ in 0..80 {
        rt.block_on(async {
            tokio::time::sleep(Duration::from_millis(5)).await;
        });
        svc.drain_into(&mut scratch);
        collected.append(&mut scratch);
        if collected.len() >= min_events {
            break;
        }
    }
    collected
}

#[test]
fn scanner_parallel_fetch_skips_disconnected_venues_and_respects_30s_clock() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let clock = Arc::new(ManualPredictionClock::new(100_000));
    let mut svc = PredictionMarketService::new(
        rt.handle().clone(),
        Dispatcher::new(),
        Arc::clone(&clock) as _,
    );

    let hub = Arc::new(InMemoryMarketHub::new());
    {
        let mut st = hub.state.write();
        st.prediction_pages.insert(
            VenueId::Polymarket,
            Ok(PredictionEventsPage {
                events: vec![PredictionEventCard {
                    event: PredictionEventRef {
                        route: VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
                        event_id: SmolStr::new_static("pm-1"),
                    },
                    title: SmolStr::new_static("PM Event"),
                    category: PredictionCategory {
                        key: SmolStr::new_static("macro"),
                        label: SmolStr::new_static("Macro"),
                    },
                    tags: Vec::new(),
                    oracle_status: PredictionOracleStatus::Active,
                    options: Vec::new(),
                    volume: None,
                    volume_24h: None,
                    change_24h: None,
                    best_bid: None,
                    best_ask: None,
                    spread: None,
                    liquidity: None,
                    open_interest: None,
                    end_time: None,
                }],
                categories: Vec::new(),
                next_cursor: None,
            }),
        );
        st.prediction_pages.insert(
            VenueId::Hyperliquid,
            Ok(PredictionEventsPage {
                events: vec![PredictionEventCard {
                    event: PredictionEventRef {
                        route: VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP),
                        event_id: SmolStr::new_static("hl-1"),
                    },
                    title: SmolStr::new_static("HL Event"),
                    category: PredictionCategory {
                        key: SmolStr::new_static("crypto"),
                        label: SmolStr::new_static("Crypto"),
                    },
                    tags: Vec::new(),
                    oracle_status: PredictionOracleStatus::Active,
                    options: Vec::new(),
                    volume: None,
                    volume_24h: None,
                    change_24h: None,
                    best_bid: None,
                    best_ask: None,
                    spread: None,
                    liquidity: None,
                    open_interest: None,
                    end_time: None,
                }],
                categories: Vec::new(),
                next_cursor: None,
            }),
        );
    }

    let tracker = VenueStateTracker::new();
    tracker.set_venue_state(VenueId::Polymarket, VenueLoadState::Loaded);
    tracker.set_venue_state(VenueId::Hyperliquid, VenueLoadState::Loaded);
    tracker.set_venue_state(VenueId::Kalshi, VenueLoadState::Unloaded);

    let source: Arc<dyn MarketDataSource> = Arc::clone(&hub) as _;
    let filter = ScannerFilterConfig::default();

    assert!(
        svc.poll_scanner_auto_refresh(false, &source, &tracker, &filter)
            .is_empty()
    );
    let launched = svc.poll_scanner_auto_refresh(true, &source, &tracker, &filter);
    assert_eq!(launched, vec![VenueId::Polymarket, VenueId::Hyperliquid]);

    let events = drain_wait(&rt, &mut svc, 2);
    assert_eq!(events.len(), 2);

    clock.advance_secs(29);
    assert!(
        svc.poll_scanner_auto_refresh(true, &source, &tracker, &filter)
            .is_empty()
    );
    clock.advance_secs(1);
    assert_eq!(
        svc.poll_scanner_auto_refresh(true, &source, &tracker, &filter),
        vec![VenueId::Polymarket, VenueId::Hyperliquid]
    );
    svc.shutdown();
}

#[test]
fn book_stream_handles_gap_detected_resync_without_blanking() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let clock = Arc::new(ManualPredictionClock::new(0));
    let mut svc = PredictionMarketService::new(rt.handle().clone(), Dispatcher::new(), clock);

    let hub = Arc::new(InMemoryMarketHub::new());
    let ev = PredictionEventRef {
        route: VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        event_id: SmolStr::new_static("ev-gap"),
    };
    let leg = PredictionLegRef {
        market: PredictionMarketRef {
            event: ev.clone(),
            market_id: SmolStr::new_static("m-1"),
        },
        leg_id: SmolStr::new_static("yes"),
    };
    hub.state.write().prediction_books.insert(
        leg.clone(),
        Ok(PredictionOrderBook {
            leg: leg.clone(),
            tick_size: Decimal::new(1, 2),
            bids: vec![OrderBookLevel {
                price: Decimal::new(49, 2),
                quantity: Decimal::new(500, 0),
            }],
            asks: vec![OrderBookLevel {
                price: Decimal::new(51, 2),
                quantity: Decimal::new(500, 0),
            }],
            last_trade_price: Some(Decimal::new(50, 2)),
            timestamp: UnixMillis::new(10_000).expect("ts"),
        }),
    );

    let source: Arc<dyn MarketDataSource> = Arc::clone(&hub) as _;
    svc.sync_book_subscription(source, ev, vec![leg.clone()], leg, true);
    assert!(svc.is_book_stream_running());

    let initial = drain_wait(&rt, &mut svc, 1);
    assert!(
        initial
            .iter()
            .any(|e| matches!(e, PredictionServiceEvent::BookLoaded { .. }))
    );

    for _ in 0..40 {
        if !hub.state.read().pred_book_producers.is_empty() {
            break;
        }
        rt.block_on(async {
            tokio::time::sleep(Duration::from_millis(5)).await;
        });
    }
    hub.state.read().pred_book_producers[0].mark_gap();

    let after_gap = drain_wait(&rt, &mut svc, 2);
    assert!(
        after_gap
            .iter()
            .any(|e| matches!(e, PredictionServiceEvent::BookGapDetected { .. }))
    );
    assert!(
        after_gap
            .iter()
            .any(|e| matches!(e, PredictionServiceEvent::BookLoaded { .. }))
    );
    svc.shutdown();
}

#[test]
fn translation_skips_en_reports_statuses_and_chunks_batches() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let clock = Arc::new(ManualPredictionClock::new(0));
    let mut svc = PredictionMarketService::new(rt.handle().clone(), Dispatcher::new(), clock);

    let items: Vec<(SmolStr, String)> = (0..10)
        .map(|i| (SmolStr::new(format!("k{i}")), format!("Text {i}")))
        .collect();

    assert_eq!(
        svc.request_translation(None, Locale::En, items.clone()),
        None
    );
    assert_eq!(
        svc.request_translation(None, Locale::ZhCn, items.clone()),
        Some(TranslationFailureKind::Unavailable)
    );

    let unset: Arc<dyn LocalTranslationService> = Arc::new(StubTranslator::new(
        LocalTranslationStatus::ModelNotLoaded,
        None,
    ));
    assert_eq!(
        svc.request_translation(Some(unset), Locale::ZhCn, items.clone()),
        Some(TranslationFailureKind::ModelUnset)
    );

    let ready = Arc::new(StubTranslator::new(LocalTranslationStatus::Ready, None));
    let batches_ref = Arc::clone(&ready.batches);
    assert_eq!(
        svc.request_translation(
            Some(ready as Arc<dyn LocalTranslationService>),
            Locale::ZhCn,
            items
        ),
        None
    );

    let events = drain_wait(&rt, &mut svc, 3);
    assert_eq!(batches_ref.load(Ordering::Relaxed), 2);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, PredictionServiceEvent::TranslationChunk { .. }))
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, PredictionServiceEvent::TranslationCompleted { .. }))
    );
    let failing: Arc<dyn LocalTranslationService> = Arc::new(StubTranslator::new(
        LocalTranslationStatus::Ready,
        Some("backend error"),
    ));
    assert_eq!(
        svc.request_translation(
            Some(failing),
            Locale::ZhCn,
            vec![(SmolStr::new_static("a"), String::from("Hello"))],
        ),
        None
    );
    let fail_events = drain_wait(&rt, &mut svc, 1);
    assert!(fail_events.iter().any(|e| matches!(
        e,
        PredictionServiceEvent::TranslationStatus {
            failure: TranslationFailureKind::Failed(_),
            ..
        }
    )));

    assert_eq!(compute_backoff_ms(1), 400);
    assert_eq!(compute_backoff_ms(2), 800);
    assert_eq!(compute_backoff_ms(10), 12_000);
    svc.shutdown();
}

#[test]
fn series_and_trades_streams_resync_on_gap_and_support_collapsed_keep_alive() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let clock = Arc::new(ManualPredictionClock::new(0));
    let mut svc = PredictionMarketService::new(rt.handle().clone(), Dispatcher::new(), clock);
    let hub = Arc::new(InMemoryMarketHub::new());
    let ev = PredictionEventRef {
        route: VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        event_id: SmolStr::new_static("ev-streams"),
    };
    let leg = PredictionLegRef {
        market: PredictionMarketRef {
            event: ev.clone(),
            market_id: SmolStr::new_static("m-1"),
        },
        leg_id: SmolStr::new_static("yes"),
    };
    let source: Arc<dyn MarketDataSource> = Arc::clone(&hub) as _;

    svc.sync_series_stream(
        Arc::clone(&source),
        ev.clone(),
        vec![leg.clone()],
        PredictionRange::Day1,
    );
    svc.sync_trades_subscription(
        Arc::clone(&source),
        ev.clone(),
        vec![leg.clone()],
        leg.clone(),
        true,
    );
    assert!(svc.is_series_stream_running());
    assert!(svc.is_trades_stream_running());

    for _ in 0..40 {
        let ready = {
            let st = hub.state.read();
            !st.pred_series_producers.is_empty() && !st.pred_trade_producers.is_empty()
        };
        if ready {
            break;
        }
        rt.block_on(async {
            tokio::time::sleep(Duration::from_millis(5)).await;
        });
    }
    let _ = drain_wait(&rt, &mut svc, 1);

    {
        let st = hub.state.read();
        st.pred_series_producers[0].mark_gap();
        st.pred_trade_producers[0].mark_gap();
    }
    let resynced = drain_wait(&rt, &mut svc, 4);
    assert!(
        resynced
            .iter()
            .any(|e| matches!(e, PredictionServiceEvent::SeriesGapDetected { .. }))
    );
    assert!(resynced.iter().any(|e| matches!(
        e,
        PredictionServiceEvent::SeriesLoaded {
            slot: SeriesSlotKind::Main,
            requested_legs,
            ..
        } if requested_legs == std::slice::from_ref(&leg)
    )));
    assert!(
        resynced
            .iter()
            .any(|e| matches!(e, PredictionServiceEvent::TradesGapDetected { .. }))
    );
    assert!(
        resynced
            .iter()
            .any(|e| matches!(e, PredictionServiceEvent::TradesLoaded { .. }))
    );

    let leg_no = PredictionLegRef {
        market: PredictionMarketRef {
            event: ev.clone(),
            market_id: SmolStr::new_static("m-1"),
        },
        leg_id: SmolStr::new_static("no"),
    };
    svc.fetch_series(
        Arc::clone(&source),
        ev.clone(),
        vec![leg.clone()],
        PredictionRange::Day1,
    );
    svc.fetch_detail_series(
        Arc::clone(&source),
        ev.clone(),
        vec![leg_no.clone()],
        PredictionRange::Day1,
    );
    svc.cancel_detail_series();
    let rpc_events = drain_wait(&rt, &mut svc, 1);
    assert!(rpc_events.iter().any(|e| matches!(
        e,
        PredictionServiceEvent::SeriesLoaded {
            slot: SeriesSlotKind::Main,
            requested_legs,
            ..
        } if requested_legs == std::slice::from_ref(&leg)
    )));
    assert!(!rpc_events.iter().any(|e| matches!(
        e,
        PredictionServiceEvent::SeriesLoaded {
            slot: SeriesSlotKind::Detail,
            ..
        }
    )));

    svc.fetch_detail_series(
        Arc::clone(&source),
        ev.clone(),
        vec![leg_no.clone()],
        PredictionRange::Day1,
    );
    let detail_events = drain_wait(&rt, &mut svc, 1);
    assert!(detail_events.iter().any(|e| matches!(
        e,
        PredictionServiceEvent::SeriesLoaded {
            slot: SeriesSlotKind::Detail,
            requested_legs,
            ..
        } if requested_legs == std::slice::from_ref(&leg_no)
    )));

    svc.sync_trades_subscription(source, ev, vec![leg.clone()], leg, false);
    assert!(!svc.is_trades_stream_running());
    svc.stop_book_subscription();
    svc.stop_trades_subscription();
    assert!(!svc.is_book_stream_running());
    assert!(!svc.is_trades_stream_running());
    svc.stop_monitor_streams();
    assert!(!svc.is_series_stream_running());
}

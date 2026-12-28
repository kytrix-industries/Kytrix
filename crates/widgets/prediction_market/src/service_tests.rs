use std::{
    sync::{
        Arc, Mutex,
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
        PredictionMarketService, PredictionServiceEvent, SeriesSlotKind, TRANSLATION_BATCH_TIMEOUT,
        TranslationFailureKind, TranslationRequestOutcome, compute_backoff_ms,
    },
};

struct StubTranslator {
    status: Mutex<LocalTranslationStatus>,
    ensure_next: Option<LocalTranslationStatus>,
    build_supported: bool,
    fail_error: Option<SmolStr>,
    delay: Option<Duration>,
    batches: Arc<AtomicUsize>,
    ensure_calls: Arc<AtomicUsize>,
    status_tx: watch::Sender<LocalTranslationStatus>,
}

impl StubTranslator {
    fn new(status: LocalTranslationStatus, fail_error: Option<&str>) -> Self {
        let (status_tx, _) = watch::channel(status);
        Self {
            status: Mutex::new(status),
            ensure_next: None,
            build_supported: status != LocalTranslationStatus::Unavailable,
            fail_error: fail_error.map(SmolStr::new),
            delay: None,
            batches: Arc::new(AtomicUsize::new(0)),
            ensure_calls: Arc::new(AtomicUsize::new(0)),
            status_tx,
        }
    }

    fn with_ensure_next(mut self, next: LocalTranslationStatus) -> Self {
        self.ensure_next = Some(next);
        self
    }

    fn with_delay(mut self, delay: Duration) -> Self {
        self.delay = Some(delay);
        self
    }

    fn set_status(&self, next: LocalTranslationStatus) {
        *self.status.lock().expect("status lock") = next;
        let _ = self.status_tx.send(next);
    }
}

impl LocalTranslator for StubTranslator {
    fn is_build_supported(&self) -> bool {
        self.build_supported
    }

    fn is_model_loaded(&self) -> bool {
        *self.status.lock().expect("status lock") == LocalTranslationStatus::Ready
    }

    fn translate_batch<'a>(
        &'a self,
        target_language: &'a str,
        items: Vec<(SmolStr, String)>,
    ) -> BoxFuture<'a, Result<Vec<(SmolStr, String)>, SmolStr>> {
        let fail = self.fail_error.clone();
        let delay = self.delay;
        let batches = Arc::clone(&self.batches);
        let lang = target_language.to_owned();
        Box::pin(async move {
            batches.fetch_add(1, Ordering::Relaxed);
            if let Some(wait) = delay {
                tokio::time::sleep(wait).await;
            }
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
        *self.status.lock().expect("status lock")
    }

    fn subscribe_status(&self) -> watch::Receiver<LocalTranslationStatus> {
        self.status_tx.subscribe()
    }

    fn ensure_model_loaded(&self) -> LocalTranslationStatus {
        self.ensure_calls.fetch_add(1, Ordering::Relaxed);
        let mut guard = self.status.lock().expect("status lock");
        if let Some(next) = self.ensure_next {
            *guard = next;
            let _ = self.status_tx.send(next);
        }
        *guard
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

    let standby_en = Arc::new(
        StubTranslator::new(LocalTranslationStatus::Standby, None)
            .with_ensure_next(LocalTranslationStatus::Loading),
    );
    let standby_en_calls = Arc::clone(&standby_en.ensure_calls);
    assert_eq!(
        svc.request_translation(
            Some(standby_en as Arc<dyn LocalTranslationService>),
            Locale::En,
            items.clone(),
            true,
        ),
        TranslationRequestOutcome::NoOp
    );
    assert_eq!(standby_en_calls.load(Ordering::Relaxed), 0);

    assert_eq!(
        svc.request_translation(None, Locale::ZhCn, Vec::new(), false),
        TranslationRequestOutcome::Failure(TranslationFailureKind::Unavailable)
    );

    let unavailable: Arc<dyn LocalTranslationService> = Arc::new(StubTranslator::new(
        LocalTranslationStatus::Unavailable,
        None,
    ));
    assert_eq!(
        svc.request_translation(Some(unavailable), Locale::ZhCn, Vec::new(), true),
        TranslationRequestOutcome::Failure(TranslationFailureKind::Unavailable)
    );

    let unset = Arc::new(StubTranslator::new(
        LocalTranslationStatus::ModelUnset,
        None,
    ));
    let unset_calls = Arc::clone(&unset.ensure_calls);
    assert_eq!(
        svc.request_translation(
            Some(unset as Arc<dyn LocalTranslationService>),
            Locale::ZhCn,
            Vec::new(),
            true,
        ),
        TranslationRequestOutcome::Failure(TranslationFailureKind::ModelUnset)
    );
    assert_eq!(unset_calls.load(Ordering::Relaxed), 0);

    let missing_auto = Arc::new(
        StubTranslator::new(LocalTranslationStatus::ModelFileMissing, None)
            .with_ensure_next(LocalTranslationStatus::Loading),
    );
    let missing_auto_calls = Arc::clone(&missing_auto.ensure_calls);
    assert_eq!(
        svc.request_translation(
            Some(Arc::clone(&missing_auto) as Arc<dyn LocalTranslationService>),
            Locale::ZhCn,
            items.clone(),
            false,
        ),
        TranslationRequestOutcome::Failure(TranslationFailureKind::ModelFileMissing)
    );
    assert_eq!(missing_auto_calls.load(Ordering::Relaxed), 0);
    assert_eq!(
        svc.request_translation(
            Some(missing_auto as Arc<dyn LocalTranslationService>),
            Locale::ZhCn,
            Vec::new(),
            true,
        ),
        TranslationRequestOutcome::LoadingModel
    );
    assert_eq!(missing_auto_calls.load(Ordering::Relaxed), 1);

    let missing_stuck: Arc<dyn LocalTranslationService> = Arc::new(StubTranslator::new(
        LocalTranslationStatus::ModelFileMissing,
        None,
    ));
    assert_eq!(
        svc.request_translation(Some(missing_stuck), Locale::ZhCn, items.clone(), true),
        TranslationRequestOutcome::Failure(TranslationFailureKind::ModelFileMissing)
    );

    let failed_stub = Arc::new(
        StubTranslator::new(LocalTranslationStatus::Failed, None)
            .with_ensure_next(LocalTranslationStatus::Loading),
    );
    let failed_calls = Arc::clone(&failed_stub.ensure_calls);
    assert_eq!(
        svc.request_translation(
            Some(Arc::clone(&failed_stub) as Arc<dyn LocalTranslationService>),
            Locale::ZhCn,
            items.clone(),
            false,
        ),
        TranslationRequestOutcome::Failure(TranslationFailureKind::Failed(SmolStr::new_static(
            "model load failed",
        )))
    );
    assert_eq!(failed_calls.load(Ordering::Relaxed), 0);
    assert_eq!(
        svc.request_translation(
            Some(failed_stub as Arc<dyn LocalTranslationService>),
            Locale::ZhCn,
            items.clone(),
            true,
        ),
        TranslationRequestOutcome::LoadingModel
    );
    assert_eq!(failed_calls.load(Ordering::Relaxed), 1);

    let standby = Arc::new(
        StubTranslator::new(LocalTranslationStatus::Standby, None)
            .with_ensure_next(LocalTranslationStatus::Loading),
    );
    let standby_calls = Arc::clone(&standby.ensure_calls);
    let standby_batches = Arc::clone(&standby.batches);
    assert_eq!(
        svc.request_translation(
            Some(standby as Arc<dyn LocalTranslationService>),
            Locale::ZhCn,
            Vec::new(),
            false,
        ),
        TranslationRequestOutcome::LoadingModel
    );
    assert_eq!(standby_calls.load(Ordering::Relaxed), 1);
    assert_eq!(standby_batches.load(Ordering::Relaxed), 0);

    let standby_stuck: Arc<dyn LocalTranslationService> =
        Arc::new(StubTranslator::new(LocalTranslationStatus::Standby, None));
    assert_eq!(
        svc.request_translation(Some(standby_stuck), Locale::ZhCn, items.clone(), false),
        TranslationRequestOutcome::Failure(TranslationFailureKind::Failed(SmolStr::new_static(
            "model not ready",
        )))
    );

    let loading = Arc::new(StubTranslator::new(LocalTranslationStatus::Loading, None));
    let loading_calls = Arc::clone(&loading.ensure_calls);
    assert_eq!(
        svc.request_translation(
            Some(loading as Arc<dyn LocalTranslationService>),
            Locale::ZhCn,
            items.clone(),
            true,
        ),
        TranslationRequestOutcome::LoadingModel
    );
    assert_eq!(loading_calls.load(Ordering::Relaxed), 0);

    let ready = Arc::new(StubTranslator::new(LocalTranslationStatus::Ready, None));
    let batches_ref = Arc::clone(&ready.batches);
    assert_eq!(
        svc.request_translation(
            Some(Arc::clone(&ready) as Arc<dyn LocalTranslationService>),
            Locale::ZhCn,
            Vec::new(),
            false,
        ),
        TranslationRequestOutcome::NoOp
    );
    assert_eq!(batches_ref.load(Ordering::Relaxed), 0);

    let outcome = svc.request_translation(
        Some(ready as Arc<dyn LocalTranslationService>),
        Locale::ZhCn,
        items,
        false,
    );
    let started_gen = match outcome {
        TranslationRequestOutcome::Started(g) => g,
        other => panic!("expected Started, got {other:?}"),
    };
    assert_eq!(started_gen, svc.translation_generation());

    let events = drain_wait(&rt, &mut svc, 3);
    assert_eq!(batches_ref.load(Ordering::Relaxed), 2);
    assert!(events.iter().any(|e| matches!(
        e,
        PredictionServiceEvent::TranslationChunk { generation, .. } if *generation == started_gen
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        PredictionServiceEvent::TranslationCompleted { generation, .. } if *generation == started_gen
    )));

    let failing: Arc<dyn LocalTranslationService> = Arc::new(StubTranslator::new(
        LocalTranslationStatus::Ready,
        Some("backend error"),
    ));
    let fail_outcome = svc.request_translation(
        Some(failing),
        Locale::ZhCn,
        vec![(SmolStr::new_static("a"), String::from("Hello"))],
        false,
    );
    let fail_gen = match fail_outcome {
        TranslationRequestOutcome::Started(g) => g,
        other => panic!("expected Started, got {other:?}"),
    };
    assert!(fail_gen > started_gen);
    let fail_events = drain_wait(&rt, &mut svc, 1);
    assert!(fail_events.iter().any(|e| matches!(
        e,
        PredictionServiceEvent::TranslationStatus {
            generation,
            failure: TranslationFailureKind::Failed(_),
        } if *generation == fail_gen
    )));

    assert_eq!(compute_backoff_ms(1), 400);
    assert_eq!(compute_backoff_ms(2), 800);
    assert_eq!(compute_backoff_ms(10), 12_000);
    svc.shutdown();
}

#[test]
fn translation_status_stream_survives_monitor_stop_and_stops_on_shutdown() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let clock = Arc::new(ManualPredictionClock::new(0));
    let mut svc = PredictionMarketService::new(rt.handle().clone(), Dispatcher::new(), clock);

    let stub = Arc::new(StubTranslator::new(LocalTranslationStatus::Standby, None));
    svc.start_translation_status(Arc::clone(&stub) as Arc<dyn LocalTranslationService>);
    assert!(svc.is_translation_status_running());

    let initial = drain_wait(&rt, &mut svc, 1);
    assert!(initial.iter().any(|e| matches!(
        e,
        PredictionServiceEvent::TranslationRuntimeStatus(LocalTranslationStatus::Standby)
    )));

    stub.set_status(LocalTranslationStatus::Loading);
    let loading = drain_wait(&rt, &mut svc, 1);
    assert!(loading.iter().any(|e| matches!(
        e,
        PredictionServiceEvent::TranslationRuntimeStatus(LocalTranslationStatus::Loading)
    )));

    svc.stop_monitor_streams();
    assert!(svc.is_translation_status_running());

    stub.set_status(LocalTranslationStatus::Ready);
    let ready = drain_wait(&rt, &mut svc, 1);
    assert!(ready.iter().any(|e| matches!(
        e,
        PredictionServiceEvent::TranslationRuntimeStatus(LocalTranslationStatus::Ready)
    )));

    svc.stop_translation_status();
    assert!(!svc.is_translation_status_running());

    svc.start_translation_status(stub as Arc<dyn LocalTranslationService>);
    assert!(svc.is_translation_status_running());
    svc.shutdown();
    assert!(!svc.is_translation_status_running());
}

#[test]
fn translation_cancel_bumps_generation_and_timeout_reports_failure() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .build()
        .expect("rt");
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let clock = Arc::new(ManualPredictionClock::new(0));
        let mut svc = PredictionMarketService::new(handle, Dispatcher::new(), clock);
        let slow: Arc<dyn LocalTranslationService> = Arc::new(
            StubTranslator::new(LocalTranslationStatus::Ready, None)
                .with_delay(TRANSLATION_BATCH_TIMEOUT + Duration::from_secs(5)),
        );

        let g1 = match svc.request_translation(
            Some(Arc::clone(&slow)),
            Locale::ZhCn,
            vec![(SmolStr::new_static("k1"), String::from("Slow 1"))],
            true,
        ) {
            TranslationRequestOutcome::Started(g) => g,
            other => panic!("expected Started, got {other:?}"),
        };
        tokio::task::yield_now().await;
        svc.cancel_translation();
        assert!(svc.translation_generation() > g1);

        tokio::time::advance(TRANSLATION_BATCH_TIMEOUT + Duration::from_secs(10)).await;
        tokio::task::yield_now().await;
        let mut events = Vec::new();
        svc.drain_into(&mut events);
        assert!(events.is_empty());

        let g2 = match svc.request_translation(
            Some(slow),
            Locale::ZhCn,
            vec![(SmolStr::new_static("k2"), String::from("Slow 2"))],
            true,
        ) {
            TranslationRequestOutcome::Started(g) => g,
            other => panic!("expected Started, got {other:?}"),
        };
        tokio::task::yield_now().await;
        tokio::time::advance(TRANSLATION_BATCH_TIMEOUT + Duration::from_secs(1)).await;
        tokio::task::yield_now().await;
        svc.drain_into(&mut events);
        assert!(events.iter().any(|e| matches!(
            e,
            PredictionServiceEvent::TranslationStatus {
                generation,
                failure: TranslationFailureKind::Failed(msg),
            } if *generation == g2 && msg.as_str() == "translation timed out"
        )));
        svc.shutdown();
    });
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
    assert!(svc.sync_trades_subscription(
        Arc::clone(&source),
        ev.clone(),
        vec![leg.clone()],
        leg.clone(),
        true,
    ));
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

    assert!(!svc.sync_trades_subscription(source, ev, vec![leg.clone()], leg, false));
    assert!(!svc.is_trades_stream_running());
    svc.stop_book_subscription();
    svc.stop_trades_subscription();
    assert!(!svc.is_book_stream_running());
    assert!(!svc.is_trades_stream_running());
    svc.stop_monitor_streams();
    assert!(!svc.is_series_stream_running());
}

#[test]
fn sync_trades_subscription_returns_true_only_on_fresh_start_and_reset_restarts_same_leg() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let clock = Arc::new(ManualPredictionClock::new(0));
    let mut svc = PredictionMarketService::new(rt.handle().clone(), Dispatcher::new(), clock);
    let hub = Arc::new(InMemoryMarketHub::new());
    let ev = PredictionEventRef {
        route: VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        event_id: SmolStr::new_static("ev-trades-sync"),
    };
    let leg_yes = PredictionLegRef {
        market: PredictionMarketRef {
            event: ev.clone(),
            market_id: SmolStr::new_static("m-1"),
        },
        leg_id: SmolStr::new_static("yes"),
    };
    let leg_no = PredictionLegRef {
        market: PredictionMarketRef {
            event: ev.clone(),
            market_id: SmolStr::new_static("m-1"),
        },
        leg_id: SmolStr::new_static("no"),
    };
    let all_legs = vec![leg_yes.clone(), leg_no.clone()];
    let source: Arc<dyn MarketDataSource> = Arc::clone(&hub) as _;

    assert!(!svc.sync_trades_subscription(
        Arc::clone(&source),
        ev.clone(),
        all_legs.clone(),
        leg_yes.clone(),
        false,
    ));
    assert_eq!(svc.active_trades_leg(), None);

    assert!(svc.sync_trades_subscription(
        Arc::clone(&source),
        ev.clone(),
        all_legs.clone(),
        leg_yes.clone(),
        true,
    ));
    assert_eq!(svc.active_trades_leg(), Some(&leg_yes));
    assert!(svc.is_trades_stream_running());

    assert!(!svc.sync_trades_subscription(
        Arc::clone(&source),
        ev.clone(),
        all_legs.clone(),
        leg_yes,
        true,
    ));

    assert!(svc.sync_trades_subscription(
        Arc::clone(&source),
        ev.clone(),
        all_legs.clone(),
        leg_no.clone(),
        true,
    ));
    assert_eq!(svc.active_trades_leg(), Some(&leg_no));

    svc.stop_trades_subscription();
    assert_eq!(svc.active_trades_leg(), None);
    assert!(!svc.is_trades_stream_running());

    assert!(svc.sync_trades_subscription(
        Arc::clone(&source),
        ev.clone(),
        all_legs.clone(),
        leg_no.clone(),
        true,
    ));
    assert_eq!(svc.active_trades_leg(), Some(&leg_no));

    assert!(!svc.sync_trades_subscription(source, ev, all_legs, leg_no, false));
    assert_eq!(svc.active_trades_leg(), None);
    svc.shutdown();
}

#[test]
fn cancel_series_except_drops_superseded_ranges() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let clock = Arc::new(ManualPredictionClock::new(0));
    let mut svc = PredictionMarketService::new(rt.handle().clone(), Dispatcher::new(), clock);
    let hub = Arc::new(InMemoryMarketHub::new());
    let ev = PredictionEventRef {
        route: VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        event_id: SmolStr::new_static("ev-cancel-except"),
    };
    let leg_yes = PredictionLegRef {
        market: PredictionMarketRef {
            event: ev.clone(),
            market_id: SmolStr::new_static("m-1"),
        },
        leg_id: SmolStr::new_static("yes"),
    };
    let leg_no = PredictionLegRef {
        market: PredictionMarketRef {
            event: ev.clone(),
            market_id: SmolStr::new_static("m-1"),
        },
        leg_id: SmolStr::new_static("no"),
    };
    let source: Arc<dyn MarketDataSource> = Arc::clone(&hub) as _;

    svc.fetch_series(
        Arc::clone(&source),
        ev.clone(),
        vec![leg_yes.clone()],
        PredictionRange::Hour1,
    );
    svc.fetch_series(
        Arc::clone(&source),
        ev.clone(),
        vec![leg_yes.clone()],
        PredictionRange::Day1,
    );
    svc.cancel_main_series_except(Some(PredictionRange::Day1));

    let main_events = drain_wait(&rt, &mut svc, 1);
    assert!(main_events.iter().any(|e| matches!(
        e,
        PredictionServiceEvent::SeriesLoaded {
            slot: SeriesSlotKind::Main,
            range: PredictionRange::Day1,
            ..
        }
    )));
    assert!(!main_events.iter().any(|e| matches!(
        e,
        PredictionServiceEvent::SeriesLoaded {
            slot: SeriesSlotKind::Main,
            range: PredictionRange::Hour1,
            ..
        }
    )));

    svc.fetch_detail_series(
        Arc::clone(&source),
        ev.clone(),
        vec![leg_no.clone()],
        PredictionRange::Hour1,
    );
    svc.fetch_detail_series(
        Arc::clone(&source),
        ev.clone(),
        vec![leg_no.clone()],
        PredictionRange::Week1,
    );
    svc.cancel_detail_series_except(Some(PredictionRange::Week1));

    let detail_events = drain_wait(&rt, &mut svc, 1);
    assert!(detail_events.iter().any(|e| matches!(
        e,
        PredictionServiceEvent::SeriesLoaded {
            slot: SeriesSlotKind::Detail,
            range: PredictionRange::Week1,
            ..
        }
    )));
    assert!(!detail_events.iter().any(|e| matches!(
        e,
        PredictionServiceEvent::SeriesLoaded {
            slot: SeriesSlotKind::Detail,
            range: PredictionRange::Hour1,
            ..
        }
    )));

    svc.fetch_series(
        Arc::clone(&source),
        ev.clone(),
        vec![leg_yes],
        PredictionRange::Day1,
    );
    svc.fetch_detail_series(source, ev, vec![leg_no], PredictionRange::Day1);
    svc.cancel_main_series_except(None);

    let isolated_events = drain_wait(&rt, &mut svc, 1);
    assert!(isolated_events.iter().any(|e| matches!(
        e,
        PredictionServiceEvent::SeriesLoaded {
            slot: SeriesSlotKind::Detail,
            range: PredictionRange::Day1,
            ..
        }
    )));
    assert!(!isolated_events.iter().any(|e| matches!(
        e,
        PredictionServiceEvent::SeriesLoaded {
            slot: SeriesSlotKind::Main,
            ..
        }
    )));
    svc.shutdown();
}

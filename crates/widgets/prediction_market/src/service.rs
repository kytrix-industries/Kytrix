use std::{sync::Arc, time::Duration};

use data_core::{
    stream::{StreamEvent, StreamState},
    translation::{LocalTranslationService, LocalTranslationStatus},
};
use i18n::locale::Locale;
use market_model::{
    error::MarketError,
    ports::MarketDataSource,
    prediction::{
        PredictionEventDetail, PredictionEventRef, PredictionEventsPage, PredictionEventsQuery,
        PredictionLegRef, PredictionOrderBook, PredictionOrderBookUpdate, PredictionRange,
        PredictionSeries, PredictionTrade,
    },
    venue::VenueId,
};
use smol_str::SmolStr;
use tokio::runtime::Handle;
use ui::runtime::types::Dispatcher;
use widget::{
    async_bridge::{KeyedRpcRunner, StreamScope, WidgetChannel},
    services::VenueStateTracker,
};

use crate::{
    clock::{PredictionClock, ScannerRefreshSchedule},
    config::{PREDICTION_VENUES, ScannerFilterConfig},
};

pub const CHANNEL_CAPACITY: usize = 256;
pub const STREAM_BACKOFF_INITIAL_MS: u64 = 400;
pub const STREAM_BACKOFF_MAX_MS: u64 = 12_000;
pub const STREAM_MAX_CONSECUTIVE_FAILURES: u32 = 8;
pub const TRANSLATION_CHUNK_SIZE: usize = 8;
pub const TRANSLATION_BATCH_TIMEOUT: Duration = Duration::from_secs(20);
pub const SCANNER_PAGE_SIZE: usize = 60;
pub const TRADES_SNAPSHOT_LIMIT: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RpcSlot {
    ScannerVenue(VenueId),
    EventDetail,
    Series(PredictionRange),
    DetailSeries(PredictionRange),
    BookSnapshot,
    TradesSnapshot,
    Translation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SeriesSlotKind {
    Main,
    Detail,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StreamKey {
    Series,
    Book,
    Trades,
    TranslationStatus,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TranslationFailureKind {
    Unavailable,
    ModelUnset,
    ModelFileMissing,
    Failed(SmolStr),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TranslationRequestOutcome {
    NoOp,
    LoadingModel,
    Started(u64),
    Failure(TranslationFailureKind),
}

#[derive(Clone, Debug)]
pub enum PredictionServiceEvent {
    ScannerVenueLoaded {
        venue: VenueId,
        page: PredictionEventsPage,
    },
    ScannerVenueFailed {
        venue: VenueId,
        error: MarketError,
    },
    EventDetailLoaded {
        event: PredictionEventRef,
        detail: PredictionEventDetail,
    },
    EventDetailFailed {
        event: PredictionEventRef,
        error: MarketError,
    },
    SeriesLoaded {
        slot: SeriesSlotKind,
        event: PredictionEventRef,
        range: PredictionRange,
        requested_legs: Vec<PredictionLegRef>,
        series: Vec<PredictionSeries>,
    },
    SeriesFailed {
        slot: SeriesSlotKind,
        event: PredictionEventRef,
        range: PredictionRange,
        error: MarketError,
    },
    SeriesLive {
        event: PredictionEventRef,
        series: Vec<PredictionSeries>,
    },
    SeriesGapDetected {
        event: PredictionEventRef,
    },
    SeriesStreamStatus {
        event: PredictionEventRef,
        state: StreamState,
    },
    BookLoaded {
        leg: PredictionLegRef,
        book: PredictionOrderBook,
    },
    BookFailed {
        leg: PredictionLegRef,
        error: MarketError,
    },
    BookLive {
        leg: PredictionLegRef,
        updates: Vec<PredictionOrderBookUpdate>,
    },
    BookGapDetected {
        leg: PredictionLegRef,
    },
    BookStreamStatus {
        leg: PredictionLegRef,
        state: StreamState,
    },
    TradesLoaded {
        leg: PredictionLegRef,
        trades: Vec<PredictionTrade>,
    },
    TradesFailed {
        leg: PredictionLegRef,
        error: MarketError,
    },
    TradesLive {
        leg: PredictionLegRef,
        trades: Vec<PredictionTrade>,
    },
    TradesGapDetected {
        leg: PredictionLegRef,
    },
    TradesStreamStatus {
        leg: PredictionLegRef,
        state: StreamState,
    },
    TranslationChunk {
        locale: Locale,
        generation: u64,
        items: Vec<(SmolStr, SmolStr)>,
    },
    TranslationCompleted {
        locale: Locale,
        generation: u64,
    },
    TranslationStatus {
        generation: u64,
        failure: TranslationFailureKind,
    },
    TranslationRuntimeStatus(LocalTranslationStatus),
}

pub struct PredictionMarketService {
    rpcs: KeyedRpcRunner<RpcSlot, PredictionServiceEvent>,
    streams: StreamScope<StreamKey>,
    channel: WidgetChannel<PredictionServiceEvent>,
    scanner_schedule: ScannerRefreshSchedule,
    clock: Arc<dyn PredictionClock>,
    active_series_key: Option<(PredictionEventRef, Vec<PredictionLegRef>, PredictionRange)>,
    active_book_leg: Option<PredictionLegRef>,
    active_trades_leg: Option<PredictionLegRef>,
    translation_gen: u64,
}

impl PredictionMarketService {
    pub fn new(runtime: Handle, dispatcher: Dispatcher, clock: Arc<dyn PredictionClock>) -> Self {
        Self {
            rpcs: KeyedRpcRunner::new(runtime.clone(), dispatcher.clone()),
            streams: StreamScope::new(runtime),
            channel: WidgetChannel::new(CHANNEL_CAPACITY, dispatcher),
            scanner_schedule: ScannerRefreshSchedule::default(),
            clock,
            active_series_key: None,
            active_book_leg: None,
            active_trades_leg: None,
            translation_gen: 0,
        }
    }

    pub fn clock(&self) -> &Arc<dyn PredictionClock> {
        &self.clock
    }

    pub const fn scanner_schedule(&self) -> &ScannerRefreshSchedule {
        &self.scanner_schedule
    }

    pub const fn translation_generation(&self) -> u64 {
        self.translation_gen
    }

    pub fn has_pending(&self) -> bool {
        self.channel.has_pending()
    }

    pub fn active_book_leg(&self) -> Option<&PredictionLegRef> {
        self.active_book_leg.as_ref()
    }

    pub fn active_trades_leg(&self) -> Option<&PredictionLegRef> {
        self.active_trades_leg.as_ref()
    }

    pub fn is_book_stream_running(&mut self) -> bool {
        self.streams.is_active(&StreamKey::Book)
    }

    pub fn is_trades_stream_running(&mut self) -> bool {
        self.streams.is_active(&StreamKey::Trades)
    }

    pub fn is_series_stream_running(&mut self) -> bool {
        self.streams.is_active(&StreamKey::Series)
    }

    pub fn is_translation_status_running(&mut self) -> bool {
        self.streams.is_active(&StreamKey::TranslationStatus)
    }

    pub fn start_translation_status(&mut self, service: Arc<dyn LocalTranslationService>) {
        let sender = self.channel.sender();
        self.streams.start_or_replace(
            StreamKey::TranslationStatus,
            move |_epoch, cancel| async move {
                let mut rx = service.subscribe_status();
                let initial = *rx.borrow_and_update();
                if sender
                    .send_event(PredictionServiceEvent::TranslationRuntimeStatus(initial))
                    .await
                    .is_err()
                {
                    return;
                }
                loop {
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => break,
                        changed = rx.changed() => {
                            if changed.is_err() {
                                break;
                            }
                            let next = *rx.borrow_and_update();
                            if sender
                                .send_event(PredictionServiceEvent::TranslationRuntimeStatus(next))
                                .await
                                .is_err()
                            {
                                break;
                            }
                        }
                    }
                }
            },
        );
    }

    pub fn stop_translation_status(&mut self) {
        self.streams.stop(&StreamKey::TranslationStatus);
    }

    pub fn cancel_translation(&mut self) {
        self.translation_gen = self.translation_gen.wrapping_add(1).max(1);
        self.rpcs.cancel_slot(&RpcSlot::Translation);
    }

    pub fn drain_into(&mut self, out: &mut Vec<PredictionServiceEvent>) {
        out.clear();
        for completion in self.rpcs.drain() {
            out.push(completion.result);
        }
        self.channel.drain_events_into(CHANNEL_CAPACITY, out);
    }

    pub fn poll_scanner_auto_refresh(
        &mut self,
        visible: bool,
        source: &Arc<dyn MarketDataSource>,
        venue_states: &VenueStateTracker,
        filter: &ScannerFilterConfig,
    ) -> Vec<VenueId> {
        let now_ms = self.clock.now_ms();
        if !self.scanner_schedule.is_due(now_ms, visible) {
            return Vec::new();
        }
        self.fetch_scanner_venues(source, venue_states, filter)
    }

    pub fn fetch_scanner_venues(
        &mut self,
        source: &Arc<dyn MarketDataSource>,
        venue_states: &VenueStateTracker,
        filter: &ScannerFilterConfig,
    ) -> Vec<VenueId> {
        let now_ms = self.clock.now_ms();
        self.scanner_schedule.mark_refreshed(now_ms);
        let mask = filter.effective_venue_mask();
        let mut launched = Vec::with_capacity(PREDICTION_VENUES.len());

        for venue in PREDICTION_VENUES {
            if !mask.contains(venue) || !venue_states.is_loaded(venue) {
                self.rpcs.cancel_slot(&RpcSlot::ScannerVenue(venue));
                continue;
            }
            let src = Arc::clone(source);
            let query = PredictionEventsQuery {
                venue,
                category: filter.category.clone(),
                search: if filter.search.trim().is_empty() {
                    None
                } else {
                    Some(filter.search.clone())
                },
                sort: filter.sort,
                cursor: None,
                page_size: SCANNER_PAGE_SIZE,
            };
            self.rpcs
                .call(RpcSlot::ScannerVenue(venue), move |_cancel| async move {
                    match src.prediction_events(query).await {
                        Ok(page) => PredictionServiceEvent::ScannerVenueLoaded { venue, page },
                        Err(error) => PredictionServiceEvent::ScannerVenueFailed { venue, error },
                    }
                });
            launched.push(venue);
        }
        launched
    }

    pub fn fetch_event_detail(
        &mut self,
        source: Arc<dyn MarketDataSource>,
        event: PredictionEventRef,
    ) {
        self.rpcs
            .call(RpcSlot::EventDetail, move |_cancel| async move {
                match source.prediction_event(event.clone()).await {
                    Ok(detail) => PredictionServiceEvent::EventDetailLoaded { event, detail },
                    Err(error) => PredictionServiceEvent::EventDetailFailed { event, error },
                }
            });
    }

    pub fn fetch_series(
        &mut self,
        source: Arc<dyn MarketDataSource>,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        range: PredictionRange,
    ) {
        self.rpcs
            .call(RpcSlot::Series(range), move |_cancel| async move {
                let requested_legs = legs.clone();
                match source.prediction_series(event.clone(), legs, range).await {
                    Ok(series) => PredictionServiceEvent::SeriesLoaded {
                        slot: SeriesSlotKind::Main,
                        event,
                        range,
                        requested_legs,
                        series,
                    },
                    Err(error) => PredictionServiceEvent::SeriesFailed {
                        slot: SeriesSlotKind::Main,
                        event,
                        range,
                        error,
                    },
                }
            });
    }

    pub fn fetch_detail_series(
        &mut self,
        source: Arc<dyn MarketDataSource>,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        range: PredictionRange,
    ) {
        if legs.is_empty() {
            return;
        }
        self.rpcs
            .call(RpcSlot::DetailSeries(range), move |_cancel| async move {
                let requested_legs = legs.clone();
                match source.prediction_series(event.clone(), legs, range).await {
                    Ok(series) => PredictionServiceEvent::SeriesLoaded {
                        slot: SeriesSlotKind::Detail,
                        event,
                        range,
                        requested_legs,
                        series,
                    },
                    Err(error) => PredictionServiceEvent::SeriesFailed {
                        slot: SeriesSlotKind::Detail,
                        event,
                        range,
                        error,
                    },
                }
            });
    }

    pub fn cancel_main_series_except(&mut self, keep: Option<PredictionRange>) {
        for range in PredictionRange::ALL {
            if keep != Some(range) {
                self.rpcs.cancel_slot(&RpcSlot::Series(range));
            }
        }
    }

    pub fn cancel_detail_series_except(&mut self, keep: Option<PredictionRange>) {
        for range in PredictionRange::ALL {
            if keep != Some(range) {
                self.rpcs.cancel_slot(&RpcSlot::DetailSeries(range));
            }
        }
    }

    pub fn cancel_detail_series(&mut self) {
        self.cancel_detail_series_except(None);
    }

    pub fn sync_series_stream(
        &mut self,
        source: Arc<dyn MarketDataSource>,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        active_range: PredictionRange,
    ) {
        if legs.is_empty() {
            self.streams.stop(&StreamKey::Series);
            self.active_series_key = None;
            return;
        }
        let next_key = (event.clone(), legs.clone(), active_range);
        if self.active_series_key.as_ref() == Some(&next_key)
            && self.streams.is_active(&StreamKey::Series)
        {
            return;
        }
        self.active_series_key = Some(next_key);
        let sender = self.channel.sender();
        self.streams
            .start_or_replace(StreamKey::Series, move |_epoch, cancel| async move {
                let mut attempt: u32 = 0;
                loop {
                    if cancel.is_cancelled() {
                        break;
                    }
                    let sub_res = tokio::select! {
                        biased;
                        _ = cancel.cancelled() => break,
                        res = source.subscribe_prediction_series(event.clone(), legs.clone()) => res,
                    };
                    match sub_res {
                        Ok(mut stream) => {
                            attempt = 0;
                            loop {
                                let item = tokio::select! {
                                    biased;
                                    _ = cancel.cancelled() => return,
                                    ev = stream.recv() => ev,
                                };
                                match item {
                                    Some(StreamEvent::Item(series)) => {
                                        if sender
                                            .send_event(PredictionServiceEvent::SeriesLive {
                                                event: event.clone(),
                                                series,
                                            })
                                            .await
                                            .is_err()
                                        {
                                            return;
                                        }
                                    }
                                    Some(StreamEvent::GapDetected) => {
                                        let _ = sender
                                            .send_event(PredictionServiceEvent::SeriesGapDetected {
                                                event: event.clone(),
                                            })
                                            .await;
                                        let resync = tokio::select! {
                                            biased;
                                            _ = cancel.cancelled() => return,
                                            res = source.prediction_series(
                                                event.clone(),
                                                legs.clone(),
                                                active_range,
                                            ) => res,
                                        };
                                        if let Ok(series) = resync {
                                            let _ = sender
                                                .send_event(PredictionServiceEvent::SeriesLoaded {
                                                    slot: SeriesSlotKind::Main,
                                                    event: event.clone(),
                                                    range: active_range,
                                                    requested_legs: legs.clone(),
                                                    series,
                                                })
                                                .await;
                                        }
                                    }
                                    Some(StreamEvent::Status(state)) => {
                                        let _ = sender
                                            .send_event(PredictionServiceEvent::SeriesStreamStatus {
                                                event: event.clone(),
                                                state,
                                            })
                                            .await;
                                    }
                                    None => break,
                                }
                            }
                        }
                        Err(err) => {
                            if is_fatal_stream_error(&err) {
                                let _ = sender
                                    .send_event(PredictionServiceEvent::SeriesFailed {
                                        slot: SeriesSlotKind::Main,
                                        event: event.clone(),
                                        range: active_range,
                                        error: err,
                                    })
                                    .await;
                                break;
                            }
                        }
                    }

                    attempt = attempt.saturating_add(1);
                    if attempt > STREAM_MAX_CONSECUTIVE_FAILURES {
                        break;
                    }
                    let _ = sender
                        .send_event(PredictionServiceEvent::SeriesStreamStatus {
                            event: event.clone(),
                            state: StreamState::Reconnecting { attempt },
                        })
                        .await;
                    let delay = Duration::from_millis(compute_backoff_ms(attempt));
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => break,
                        _ = tokio::time::sleep(delay) => {}
                    }
                }
            });
    }

    pub fn stop_book_subscription(&mut self) {
        self.streams.stop(&StreamKey::Book);
        self.rpcs.cancel_slot(&RpcSlot::BookSnapshot);
        self.active_book_leg = None;
    }

    pub fn sync_book_subscription(
        &mut self,
        source: Arc<dyn MarketDataSource>,
        event: PredictionEventRef,
        all_legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
        should_be_active: bool,
    ) -> bool {
        if !should_be_active {
            self.stop_book_subscription();
            return false;
        }
        if self.active_book_leg.as_ref() == Some(&leg) && self.streams.is_active(&StreamKey::Book) {
            return false;
        }
        self.active_book_leg = Some(leg.clone());

        let snap_src = Arc::clone(&source);
        let snap_event = event.clone();
        let snap_legs = all_legs.clone();
        let snap_leg = leg.clone();
        self.rpcs
            .call(RpcSlot::BookSnapshot, move |_cancel| async move {
                match snap_src
                    .prediction_order_book(snap_event, snap_legs, snap_leg.clone())
                    .await
                {
                    Ok(book) => PredictionServiceEvent::BookLoaded {
                        leg: snap_leg,
                        book,
                    },
                    Err(error) => PredictionServiceEvent::BookFailed {
                        leg: snap_leg,
                        error,
                    },
                }
            });

        let sender = self.channel.sender();
        self.streams
            .start_or_replace(StreamKey::Book, move |_epoch, cancel| async move {
                let mut attempt: u32 = 0;
                loop {
                    if cancel.is_cancelled() {
                        break;
                    }
                    let sub_res = tokio::select! {
                        biased;
                        _ = cancel.cancelled() => break,
                        res = source.subscribe_prediction_order_book(
                            event.clone(),
                            all_legs.clone(),
                            leg.clone(),
                        ) => res,
                    };
                    match sub_res {
                        Ok(mut stream) => {
                            attempt = 0;
                            loop {
                                let item = tokio::select! {
                                    biased;
                                    _ = cancel.cancelled() => return,
                                    ev = stream.recv() => ev,
                                };
                                match item {
                                    Some(StreamEvent::Item(updates)) => {
                                        if sender
                                            .send_event(PredictionServiceEvent::BookLive {
                                                leg: leg.clone(),
                                                updates,
                                            })
                                            .await
                                            .is_err()
                                        {
                                            return;
                                        }
                                    }
                                    Some(StreamEvent::GapDetected) => {
                                        let _ = sender
                                            .send_event(PredictionServiceEvent::BookGapDetected {
                                                leg: leg.clone(),
                                            })
                                            .await;
                                        let resync = tokio::select! {
                                            biased;
                                            _ = cancel.cancelled() => return,
                                            res = source.prediction_order_book(
                                                event.clone(),
                                                all_legs.clone(),
                                                leg.clone(),
                                            ) => res,
                                        };
                                        if let Ok(book) = resync {
                                            let _ = sender
                                                .send_event(PredictionServiceEvent::BookLoaded {
                                                    leg: leg.clone(),
                                                    book,
                                                })
                                                .await;
                                        }
                                    }
                                    Some(StreamEvent::Status(state)) => {
                                        let _ = sender
                                            .send_event(PredictionServiceEvent::BookStreamStatus {
                                                leg: leg.clone(),
                                                state,
                                            })
                                            .await;
                                    }
                                    None => break,
                                }
                            }
                        }
                        Err(err) => {
                            if is_fatal_stream_error(&err) {
                                let _ = sender
                                    .send_event(PredictionServiceEvent::BookFailed {
                                        leg: leg.clone(),
                                        error: err,
                                    })
                                    .await;
                                break;
                            }
                        }
                    }

                    attempt = attempt.saturating_add(1);
                    if attempt > STREAM_MAX_CONSECUTIVE_FAILURES {
                        break;
                    }
                    let _ = sender
                        .send_event(PredictionServiceEvent::BookStreamStatus {
                            leg: leg.clone(),
                            state: StreamState::Reconnecting { attempt },
                        })
                        .await;
                    let delay = Duration::from_millis(compute_backoff_ms(attempt));
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => break,
                        _ = tokio::time::sleep(delay) => {}
                    }
                }
            });
        true
    }

    pub fn stop_trades_subscription(&mut self) {
        self.streams.stop(&StreamKey::Trades);
        self.rpcs.cancel_slot(&RpcSlot::TradesSnapshot);
        self.active_trades_leg = None;
    }

    pub fn sync_trades_subscription(
        &mut self,
        source: Arc<dyn MarketDataSource>,
        event: PredictionEventRef,
        all_legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
        should_be_active: bool,
    ) -> bool {
        if !should_be_active {
            self.stop_trades_subscription();
            return false;
        }
        if self.active_trades_leg.as_ref() == Some(&leg)
            && self.streams.is_active(&StreamKey::Trades)
        {
            return false;
        }
        self.active_trades_leg = Some(leg.clone());

        let snap_src = Arc::clone(&source);
        let snap_event = event.clone();
        let snap_legs = all_legs.clone();
        let snap_leg = leg.clone();
        self.rpcs
            .call(RpcSlot::TradesSnapshot, move |_cancel| async move {
                match snap_src
                    .prediction_trades(
                        snap_event,
                        snap_legs,
                        snap_leg.clone(),
                        TRADES_SNAPSHOT_LIMIT,
                    )
                    .await
                {
                    Ok(trades) => PredictionServiceEvent::TradesLoaded {
                        leg: snap_leg,
                        trades,
                    },
                    Err(error) => PredictionServiceEvent::TradesFailed {
                        leg: snap_leg,
                        error,
                    },
                }
            });

        let sender = self.channel.sender();
        self.streams
            .start_or_replace(StreamKey::Trades, move |_epoch, cancel| async move {
                let mut attempt: u32 = 0;
                loop {
                    if cancel.is_cancelled() {
                        break;
                    }
                    let sub_res = tokio::select! {
                        biased;
                        _ = cancel.cancelled() => break,
                        res = source.subscribe_prediction_trades(
                            event.clone(),
                            all_legs.clone(),
                            leg.clone(),
                        ) => res,
                    };
                    match sub_res {
                        Ok(mut stream) => {
                            attempt = 0;
                            loop {
                                let item = tokio::select! {
                                    biased;
                                    _ = cancel.cancelled() => return,
                                    ev = stream.recv() => ev,
                                };
                                match item {
                                    Some(StreamEvent::Item(trades)) => {
                                        if sender
                                            .send_event(PredictionServiceEvent::TradesLive {
                                                leg: leg.clone(),
                                                trades,
                                            })
                                            .await
                                            .is_err()
                                        {
                                            return;
                                        }
                                    }
                                    Some(StreamEvent::GapDetected) => {
                                        let _ = sender
                                            .send_event(PredictionServiceEvent::TradesGapDetected {
                                                leg: leg.clone(),
                                            })
                                            .await;
                                        let resync = tokio::select! {
                                            biased;
                                            _ = cancel.cancelled() => return,
                                            res = source.prediction_trades(
                                                event.clone(),
                                                all_legs.clone(),
                                                leg.clone(),
                                                TRADES_SNAPSHOT_LIMIT,
                                            ) => res,
                                        };
                                        if let Ok(trades) = resync {
                                            let _ = sender
                                                .send_event(PredictionServiceEvent::TradesLoaded {
                                                    leg: leg.clone(),
                                                    trades,
                                                })
                                                .await;
                                        }
                                    }
                                    Some(StreamEvent::Status(state)) => {
                                        let _ = sender
                                            .send_event(
                                                PredictionServiceEvent::TradesStreamStatus {
                                                    leg: leg.clone(),
                                                    state,
                                                },
                                            )
                                            .await;
                                    }
                                    None => break,
                                }
                            }
                        }
                        Err(err) => {
                            if is_fatal_stream_error(&err) {
                                let _ = sender
                                    .send_event(PredictionServiceEvent::TradesFailed {
                                        leg: leg.clone(),
                                        error: err,
                                    })
                                    .await;
                                break;
                            }
                        }
                    }

                    attempt = attempt.saturating_add(1);
                    if attempt > STREAM_MAX_CONSECUTIVE_FAILURES {
                        break;
                    }
                    let _ = sender
                        .send_event(PredictionServiceEvent::TradesStreamStatus {
                            leg: leg.clone(),
                            state: StreamState::Reconnecting { attempt },
                        })
                        .await;
                    let delay = Duration::from_millis(compute_backoff_ms(attempt));
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => break,
                        _ = tokio::time::sleep(delay) => {}
                    }
                }
            });
        true
    }

    pub fn request_translation(
        &mut self,
        translator: Option<Arc<dyn LocalTranslationService>>,
        locale: Locale,
        items: Vec<(SmolStr, String)>,
        user_initiated: bool,
    ) -> TranslationRequestOutcome {
        if locale == Locale::En {
            self.cancel_translation();
            return TranslationRequestOutcome::NoOp;
        }
        let Some(service) = translator else {
            self.cancel_translation();
            return TranslationRequestOutcome::Failure(TranslationFailureKind::Unavailable);
        };
        if !service.is_build_supported() {
            self.cancel_translation();
            return TranslationRequestOutcome::Failure(TranslationFailureKind::Unavailable);
        }

        let resolved_status = match service.status() {
            LocalTranslationStatus::Standby => service.ensure_model_loaded(),
            LocalTranslationStatus::Failed | LocalTranslationStatus::ModelFileMissing
                if user_initiated =>
            {
                service.ensure_model_loaded()
            }
            other => other,
        };

        match resolved_status {
            LocalTranslationStatus::Unavailable => {
                self.cancel_translation();
                return TranslationRequestOutcome::Failure(TranslationFailureKind::Unavailable);
            }
            LocalTranslationStatus::ModelUnset => {
                self.cancel_translation();
                return TranslationRequestOutcome::Failure(TranslationFailureKind::ModelUnset);
            }
            LocalTranslationStatus::ModelFileMissing => {
                self.cancel_translation();
                return TranslationRequestOutcome::Failure(
                    TranslationFailureKind::ModelFileMissing,
                );
            }
            LocalTranslationStatus::Failed => {
                self.cancel_translation();
                return TranslationRequestOutcome::Failure(TranslationFailureKind::Failed(
                    SmolStr::new_static("model load failed"),
                ));
            }
            LocalTranslationStatus::Standby => {
                self.cancel_translation();
                return TranslationRequestOutcome::Failure(TranslationFailureKind::Failed(
                    SmolStr::new_static("model not ready"),
                ));
            }
            LocalTranslationStatus::Loading => {
                self.cancel_translation();
                return TranslationRequestOutcome::LoadingModel;
            }
            LocalTranslationStatus::Ready => {}
        }

        if items.is_empty() {
            self.cancel_translation();
            return TranslationRequestOutcome::NoOp;
        }

        self.translation_gen = self.translation_gen.wrapping_add(1).max(1);
        let generation = self.translation_gen;
        let sender = self.channel.sender();
        let target_lang = locale.as_str();

        self.rpcs
            .call(RpcSlot::Translation, move |cancel| async move {
                let mut offset = 0usize;
                while offset < items.len() {
                    if cancel.is_cancelled() {
                        return PredictionServiceEvent::TranslationCompleted { locale, generation };
                    }
                    let end = (offset + TRANSLATION_CHUNK_SIZE).min(items.len());
                    let batch = items[offset..end].to_vec();
                    offset = end;

                    let translated = tokio::select! {
                        biased;
                        _ = cancel.cancelled() => {
                            return PredictionServiceEvent::TranslationCompleted {
                                locale,
                                generation,
                            };
                        }
                        timed = tokio::time::timeout(
                            TRANSLATION_BATCH_TIMEOUT,
                            service.translate_batch(target_lang, batch),
                        ) => {
                            match timed {
                                Ok(res) => res,
                                Err(_) => Err(SmolStr::new_static("translation timed out")),
                            }
                        }
                    };

                    if cancel.is_cancelled() {
                        return PredictionServiceEvent::TranslationCompleted { locale, generation };
                    }

                    match translated {
                        Ok(pairs) => {
                            let converted: Vec<(SmolStr, SmolStr)> = pairs
                                .into_iter()
                                .map(|(k, v)| (k, SmolStr::new(v)))
                                .collect();
                            if sender
                                .send_event(PredictionServiceEvent::TranslationChunk {
                                    locale,
                                    generation,
                                    items: converted,
                                })
                                .await
                                .is_err()
                            {
                                return PredictionServiceEvent::TranslationCompleted {
                                    locale,
                                    generation,
                                };
                            }
                        }
                        Err(err) => {
                            return PredictionServiceEvent::TranslationStatus {
                                generation,
                                failure: TranslationFailureKind::Failed(err),
                            };
                        }
                    }
                }
                PredictionServiceEvent::TranslationCompleted { locale, generation }
            });
        TranslationRequestOutcome::Started(generation)
    }

    pub fn stop_monitor_streams(&mut self) {
        self.streams.stop(&StreamKey::Series);
        self.streams.stop(&StreamKey::Book);
        self.streams.stop(&StreamKey::Trades);
        self.rpcs.cancel_slot(&RpcSlot::EventDetail);
        for range in PredictionRange::ALL {
            self.rpcs.cancel_slot(&RpcSlot::Series(range));
            self.rpcs.cancel_slot(&RpcSlot::DetailSeries(range));
        }
        self.rpcs.cancel_slot(&RpcSlot::BookSnapshot);
        self.rpcs.cancel_slot(&RpcSlot::TradesSnapshot);
        self.active_series_key = None;
        self.active_book_leg = None;
        self.active_trades_leg = None;
    }

    pub fn shutdown(&mut self) {
        self.streams.stop_all();
        self.rpcs.cancel_all();
        self.active_series_key = None;
        self.active_book_leg = None;
        self.active_trades_leg = None;
    }
}

pub fn compute_backoff_ms(attempt: u32) -> u64 {
    let shift = attempt.saturating_sub(1).min(6);
    STREAM_BACKOFF_INITIAL_MS
        .saturating_mul(1u64 << shift)
        .min(STREAM_BACKOFF_MAX_MS)
}

fn is_fatal_stream_error(err: &MarketError) -> bool {
    matches!(
        err,
        MarketError::CredentialsRequired(_)
            | MarketError::UnsupportedCapability(_)
            | MarketError::NoOrderBook
            | MarketError::InvalidRequest { .. }
            | MarketError::ServiceClosed
            | MarketError::Cancelled
    )
}

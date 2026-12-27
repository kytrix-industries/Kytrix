use std::{sync::Arc, time::Duration};

use data_core::{
    error::LocalizedError,
    stream::{DataStream, StreamCloseReason, StreamEvent, StreamState},
};
use kytrix_model::{
    calendar::MarketCalendarState,
    domains::{
        MarketIndexEvent, MarketIndexIntradaySeries, MarketIndexQuote, MarketIndicesCatalog,
    },
    error::KytrixError,
    ports::{KytrixDataSource, MarketCalendarSource},
    session::SessionEntitlements,
};
use smol_str::SmolStr;
use tokio::{
    runtime::Handle,
    time::{Instant, MissedTickBehavior},
};
use tokio_util::sync::CancellationToken;
use ui::runtime::types::Dispatcher;
use widget::{
    async_bridge::{ChannelSender, StreamScope, WidgetChannel},
    services::LanguageState,
    status::{FailureSpec, LocalizedText},
};

const CHANNEL_CAPACITY: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StreamKey {
    Entitlements,
    Catalog,
    Quotes,
    Calendar,
    Countdown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServiceError {
    Service(KytrixError),
    StreamClosed(StreamCloseReason),
}

impl ServiceError {
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Service(_) => "service",
            Self::StreamClosed(_) => "stream_closed",
        }
    }

    pub fn i18n_key(&self) -> &'static str {
        match self {
            Self::Service(err) => err.i18n_key(),
            Self::StreamClosed(reason) => reason.i18n_key(),
        }
    }

    pub fn to_failure_spec(&self, lang: &LanguageState) -> FailureSpec {
        let key = self.i18n_key();
        FailureSpec::new(
            self.code(),
            LocalizedText::Literal(lang.translate().text(key)),
        )
        .retry_enabled(true)
    }
}

#[derive(Clone, Debug)]
pub enum ServiceEvent {
    EntitlementsUpdated(Option<SessionEntitlements>),
    CatalogConnecting,
    CatalogLive,
    CatalogSnapshot(MarketIndicesCatalog),
    CatalogGapDetected,
    CatalogFailed(ServiceError),
    QuotesConnecting,
    QuotesLive,
    QuoteUpdate(MarketIndexQuote),
    IntradayUpdate(MarketIndexIntradaySeries),
    QuotesGapDetected,
    QuotesFailed(ServiceError),
    CalendarUpdated(Arc<MarketCalendarState>),
    CountdownTick,
}

#[derive(Clone, Debug)]
struct TaggedEvent {
    quotes_gen: Option<u64>,
    catalog_gen: Option<u64>,
    event: ServiceEvent,
}

pub struct MarketIndicesService {
    scope: StreamScope<StreamKey>,
    channel: WidgetChannel<TaggedEvent>,
    drain_scratch: Vec<TaggedEvent>,
    active_codes: Vec<SmolStr>,
    quotes_gen: u64,
    catalog_gen: u64,
    entitlements_running: bool,
    catalog_running: bool,
    quotes_running: bool,
    calendar_running: bool,
    countdown_active: bool,
}

impl MarketIndicesService {
    pub fn new(runtime: Handle, dispatcher: Dispatcher) -> Self {
        Self {
            scope: StreamScope::new(runtime),
            channel: WidgetChannel::new(CHANNEL_CAPACITY, dispatcher),
            drain_scratch: Vec::with_capacity(64),
            active_codes: Vec::new(),
            quotes_gen: 0,
            catalog_gen: 0,
            entitlements_running: false,
            catalog_running: false,
            quotes_running: false,
            calendar_running: false,
            countdown_active: false,
        }
    }

    pub fn has_pending(&self) -> bool {
        self.channel.has_pending()
    }

    pub fn active_codes(&self) -> &[SmolStr] {
        &self.active_codes
    }

    pub const fn is_entitlements_running(&self) -> bool {
        self.entitlements_running
    }

    pub const fn is_catalog_running(&self) -> bool {
        self.catalog_running
    }

    pub const fn is_quotes_running(&self) -> bool {
        self.quotes_running
    }

    pub const fn is_calendar_running(&self) -> bool {
        self.calendar_running
    }

    pub const fn is_countdown_active(&self) -> bool {
        self.countdown_active
    }

    pub fn start_entitlements(&mut self, source: Arc<dyn KytrixDataSource>) {
        self.entitlements_running = true;
        let sender = self.channel.sender();
        self.scope
            .start_or_replace(StreamKey::Entitlements, move |_epoch, cancel| async move {
                let mut rx = source.subscribe_entitlements();
                let initial = *rx.borrow_and_update();
                if sender
                    .send_event(TaggedEvent {
                        quotes_gen: None,
                        catalog_gen: None,
                        event: ServiceEvent::EntitlementsUpdated(initial),
                    })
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
                            if sender.send_event(TaggedEvent {
                                quotes_gen: None,
                                catalog_gen: None,
                                event: ServiceEvent::EntitlementsUpdated(next),
                            }).await.is_err() {
                                break;
                            }
                        }
                    }
                }
            });
    }

    pub fn stop_entitlements(&mut self) {
        self.scope.stop(&StreamKey::Entitlements);
        self.entitlements_running = false;
    }

    pub fn start_catalog(&mut self, source: Arc<dyn KytrixDataSource>) {
        self.catalog_gen = self.catalog_gen.wrapping_add(1).max(1);
        let stream_gen = self.catalog_gen;
        self.catalog_running = true;
        let sender = self.channel.sender();
        self.scope
            .start_or_replace(StreamKey::Catalog, move |_epoch, cancel| async move {
                if sender
                    .send_event(TaggedEvent {
                        quotes_gen: None,
                        catalog_gen: Some(stream_gen),
                        event: ServiceEvent::CatalogConnecting,
                    })
                    .await
                    .is_err()
                {
                    return;
                }
                let stream = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return,
                    res = source.subscribe_market_indices_catalog() => res,
                };
                let stream = match stream {
                    Ok(s) => s,
                    Err(err) => {
                        let _ = sender
                            .send_event(TaggedEvent {
                                quotes_gen: None,
                                catalog_gen: Some(stream_gen),
                                event: ServiceEvent::CatalogFailed(ServiceError::Service(err)),
                            })
                            .await;
                        return;
                    }
                };
                if sender
                    .send_event(TaggedEvent {
                        quotes_gen: None,
                        catalog_gen: Some(stream_gen),
                        event: ServiceEvent::CatalogLive,
                    })
                    .await
                    .is_err()
                {
                    return;
                }
                pump_catalog_stream(stream, sender, cancel, stream_gen).await;
            });
    }

    pub fn stop_catalog(&mut self) {
        self.catalog_gen = self.catalog_gen.wrapping_add(1).max(1);
        self.scope.stop(&StreamKey::Catalog);
        self.catalog_running = false;
    }

    pub fn start_quotes(
        &mut self,
        source: Arc<dyn KytrixDataSource>,
        codes: Vec<SmolStr>,
        force_restart: bool,
    ) {
        if codes.is_empty() {
            self.stop_quotes();
            return;
        }
        if !force_restart && self.quotes_running && self.active_codes == codes {
            return;
        }
        self.active_codes = codes.clone();
        self.quotes_gen = self.quotes_gen.wrapping_add(1).max(1);
        let stream_gen = self.quotes_gen;
        self.quotes_running = true;
        let sender = self.channel.sender();
        self.scope
            .start_or_replace(StreamKey::Quotes, move |_epoch, cancel| async move {
                if sender
                    .send_event(TaggedEvent {
                        quotes_gen: Some(stream_gen),
                        catalog_gen: None,
                        event: ServiceEvent::QuotesConnecting,
                    })
                    .await
                    .is_err()
                {
                    return;
                }
                let stream = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return,
                    res = source.subscribe_market_indices(codes) => res,
                };
                let stream = match stream {
                    Ok(s) => s,
                    Err(err) => {
                        let _ = sender
                            .send_event(TaggedEvent {
                                quotes_gen: Some(stream_gen),
                                catalog_gen: None,
                                event: ServiceEvent::QuotesFailed(ServiceError::Service(err)),
                            })
                            .await;
                        return;
                    }
                };
                if sender
                    .send_event(TaggedEvent {
                        quotes_gen: Some(stream_gen),
                        catalog_gen: None,
                        event: ServiceEvent::QuotesLive,
                    })
                    .await
                    .is_err()
                {
                    return;
                }
                pump_quotes_stream(stream, sender, cancel, stream_gen).await;
            });
    }

    pub fn restart_quotes(&mut self, source: Arc<dyn KytrixDataSource>) {
        let codes = self.active_codes.clone();
        self.start_quotes(source, codes, true);
    }

    pub fn stop_quotes(&mut self) {
        self.quotes_gen = self.quotes_gen.wrapping_add(1).max(1);
        self.scope.stop(&StreamKey::Quotes);
        self.active_codes.clear();
        self.quotes_running = false;
    }

    pub fn start_calendar(&mut self, calendar: Arc<dyn MarketCalendarSource>) {
        self.calendar_running = true;
        let sender = self.channel.sender();
        self.scope
            .start_or_replace(StreamKey::Calendar, move |_epoch, cancel| async move {
                let mut rx = calendar.subscribe();
                let initial = Arc::clone(&*rx.borrow_and_update());
                if sender
                    .send_event(TaggedEvent {
                        quotes_gen: None,
                        catalog_gen: None,
                        event: ServiceEvent::CalendarUpdated(initial),
                    })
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
                            let next = Arc::clone(&*rx.borrow_and_update());
                            if sender.send_event(TaggedEvent {
                                quotes_gen: None,
                                catalog_gen: None,
                                event: ServiceEvent::CalendarUpdated(next),
                            }).await.is_err() {
                                break;
                            }
                        }
                    }
                }
            });
    }

    pub fn stop_calendar(&mut self) {
        self.scope.stop(&StreamKey::Calendar);
        self.calendar_running = false;
    }

    pub fn set_countdown_active(&mut self, active: bool) {
        if self.countdown_active == active {
            return;
        }
        self.countdown_active = active;
        if !active {
            self.scope.stop(&StreamKey::Countdown);
            return;
        }
        let sender = self.channel.sender();
        self.scope
            .start_or_replace(StreamKey::Countdown, move |_epoch, cancel| async move {
                let start = Instant::now() + Duration::from_secs(1);
                let mut interval = tokio::time::interval_at(start, Duration::from_secs(1));
                interval.set_missed_tick_behavior(MissedTickBehavior::Skip);
                loop {
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => break,
                        _ = interval.tick() => {
                            let _ = sender.try_send_event(TaggedEvent {
                                quotes_gen: None,
                                catalog_gen: None,
                                event: ServiceEvent::CountdownTick,
                            });
                        }
                    }
                }
            });
    }

    pub fn stop_all(&mut self) {
        self.scope.stop_all();
        let _ = self.channel.advance_epoch();
        self.drain_scratch.clear();
        self.active_codes.clear();
        self.entitlements_running = false;
        self.catalog_running = false;
        self.quotes_running = false;
        self.calendar_running = false;
        self.countdown_active = false;
    }

    pub fn drain_events(&mut self, max_batch: usize, out: &mut Vec<ServiceEvent>) -> usize {
        out.clear();
        if !self.channel.has_pending() {
            return 0;
        }
        self.drain_scratch.clear();
        let _ = self
            .channel
            .drain_events_into(max_batch, &mut self.drain_scratch);
        for item in self.drain_scratch.drain(..) {
            if let Some(qgen) = item.quotes_gen
                && qgen != self.quotes_gen
            {
                continue;
            }
            if let Some(cgen) = item.catalog_gen
                && cgen != self.catalog_gen
            {
                continue;
            }
            out.push(item.event);
        }
        out.len()
    }
}

async fn pump_catalog_stream(
    mut stream: DataStream<MarketIndicesCatalog>,
    sender: ChannelSender<TaggedEvent>,
    cancel: CancellationToken,
    stream_gen: u64,
) {
    loop {
        let ev = tokio::select! {
            biased;
            _ = cancel.cancelled() => break,
            next = stream.recv() => next,
        };
        let Some(ev) = ev else {
            break;
        };
        match ev {
            StreamEvent::Item(catalog) => {
                if sender
                    .send_event(TaggedEvent {
                        quotes_gen: None,
                        catalog_gen: Some(stream_gen),
                        event: ServiceEvent::CatalogSnapshot(catalog),
                    })
                    .await
                    .is_err()
                {
                    break;
                }
            }
            StreamEvent::GapDetected => {
                let _ = sender
                    .send_event(TaggedEvent {
                        quotes_gen: None,
                        catalog_gen: Some(stream_gen),
                        event: ServiceEvent::CatalogGapDetected,
                    })
                    .await;
                break;
            }
            StreamEvent::Status(StreamState::Closed(reason)) => {
                if reason != StreamCloseReason::Cancelled {
                    let _ = sender
                        .send_event(TaggedEvent {
                            quotes_gen: None,
                            catalog_gen: Some(stream_gen),
                            event: ServiceEvent::CatalogFailed(ServiceError::StreamClosed(reason)),
                        })
                        .await;
                }
                break;
            }
            StreamEvent::Status(_) => {}
        }
    }
}

async fn pump_quotes_stream(
    mut stream: DataStream<MarketIndexEvent>,
    sender: ChannelSender<TaggedEvent>,
    cancel: CancellationToken,
    stream_gen: u64,
) {
    loop {
        let ev = tokio::select! {
            biased;
            _ = cancel.cancelled() => break,
            next = stream.recv() => next,
        };
        let Some(ev) = ev else {
            break;
        };
        match ev {
            StreamEvent::Item(MarketIndexEvent::Quote(quote)) => {
                if sender
                    .send_event(TaggedEvent {
                        quotes_gen: Some(stream_gen),
                        catalog_gen: None,
                        event: ServiceEvent::QuoteUpdate(quote),
                    })
                    .await
                    .is_err()
                {
                    break;
                }
            }
            StreamEvent::Item(MarketIndexEvent::Intraday(series)) => {
                if sender
                    .send_event(TaggedEvent {
                        quotes_gen: Some(stream_gen),
                        catalog_gen: None,
                        event: ServiceEvent::IntradayUpdate(series),
                    })
                    .await
                    .is_err()
                {
                    break;
                }
            }
            StreamEvent::GapDetected => {
                let _ = sender
                    .send_event(TaggedEvent {
                        quotes_gen: Some(stream_gen),
                        catalog_gen: None,
                        event: ServiceEvent::QuotesGapDetected,
                    })
                    .await;
                break;
            }
            StreamEvent::Status(StreamState::Closed(reason)) => {
                if reason != StreamCloseReason::Cancelled {
                    let _ = sender
                        .send_event(TaggedEvent {
                            quotes_gen: Some(stream_gen),
                            catalog_gen: None,
                            event: ServiceEvent::QuotesFailed(ServiceError::StreamClosed(reason)),
                        })
                        .await;
                }
                break;
            }
            StreamEvent::Status(_) => {}
        }
    }
}

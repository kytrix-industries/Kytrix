use std::{sync::Arc, time::Duration};

use data_core::{stream::StreamEvent, translation::LocalTranslator};
use market_model::{
    error::MarketError,
    ports::MarketDataSource,
    prediction::{
        PredictionEventDetail, PredictionEventRef, PredictionLegRef, PredictionOrderBook,
        PredictionOrderBookUpdate, PredictionSeries, PredictionTrade,
    },
};
use smol_str::SmolStr;
use tokio::runtime::Handle;
use ui::runtime::types::Dispatcher;
use widget::async_bridge::{KeyedRpcRunner, RpcCompletion, StreamScope, WidgetChannel};

use crate::config::{MAX_CHART_CURVES, PredictionRange};

const SERIES_BATCH_INTERVAL: Duration = Duration::from_millis(100);
const BOOK_BATCH_INTERVAL: Duration = Duration::from_millis(25);
const TRADES_BATCH_INTERVAL: Duration = Duration::from_millis(50);
const INITIAL_TRADES_LIMIT: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RpcSlot {
    Event,
    Series,
    ExtraLegs,
    Book,
    Trades,
    Translate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StreamKey {
    Series,
    Book,
    Trades,
}

#[derive(Clone, Debug)]
pub struct TranslateCompletion {
    pub event_id: SmolStr,
    pub target_lang: SmolStr,
    pub result: Result<Vec<(SmolStr, String)>, SmolStr>,
}

#[derive(Clone, Debug)]
pub enum RpcOutput {
    Event(
        PredictionEventRef,
        Result<PredictionEventDetail, MarketError>,
    ),
    Series(
        PredictionEventRef,
        PredictionRange,
        Result<Vec<PredictionSeries>, MarketError>,
    ),
    ExtraLegs(
        PredictionEventRef,
        PredictionRange,
        Result<Vec<PredictionSeries>, MarketError>,
    ),
    Book(PredictionLegRef, Result<PredictionOrderBook, MarketError>),
    Trades(PredictionLegRef, Result<Vec<PredictionTrade>, MarketError>),
    Translate(TranslateCompletion),
}

#[derive(Clone, Debug)]
pub enum StreamDelta {
    Series(Vec<PredictionSeries>),
    Book(Vec<PredictionOrderBookUpdate>),
    Trades(Vec<PredictionTrade>),
}

pub struct PredictionService {
    rpc: KeyedRpcRunner<RpcSlot, RpcOutput>,
    streams: StreamScope<StreamKey>,
    channel: WidgetChannel<StreamDelta>,
    source: Option<Arc<dyn MarketDataSource>>,
    translator: Option<Arc<dyn LocalTranslator>>,
    pub active_event: Option<PredictionEventRef>,
    pub active_range: Option<PredictionRange>,
    pub subscribed_series_legs: Vec<PredictionLegRef>,
    pub subscribed_book_leg: Option<PredictionLegRef>,
    pub subscribed_trades_leg: Option<PredictionLegRef>,
}

impl PredictionService {
    pub fn new(
        runtime: Handle,
        dispatcher: Dispatcher,
        source: Option<Arc<dyn MarketDataSource>>,
        translator: Option<Arc<dyn LocalTranslator>>,
    ) -> Self {
        Self {
            rpc: KeyedRpcRunner::new(runtime.clone(), dispatcher.clone()),
            streams: StreamScope::new(runtime),
            channel: WidgetChannel::new(64, dispatcher),
            source,
            translator,
            active_event: None,
            active_range: None,
            subscribed_series_legs: Vec::new(),
            subscribed_book_leg: None,
            subscribed_trades_leg: None,
        }
    }

    pub fn set_services(
        &mut self,
        source: Option<Arc<dyn MarketDataSource>>,
        translator: Option<Arc<dyn LocalTranslator>>,
    ) {
        self.source = source;
        self.translator = translator;
    }

    pub fn translator(&self) -> Option<&Arc<dyn LocalTranslator>> {
        self.translator.as_ref()
    }

    pub fn reset_for_event(&mut self, event: Option<PredictionEventRef>) {
        self.rpc.cancel_all();
        self.streams.stop_all();
        let _ = self.channel.advance_epoch();
        self.active_event = event;
        self.active_range = None;
        self.subscribed_series_legs.clear();
        self.subscribed_book_leg = None;
        self.subscribed_trades_leg = None;
    }

    pub fn request_event(&mut self, event: PredictionEventRef) {
        self.reset_for_event(Some(event.clone()));
        let Some(source) = self.source.clone() else {
            return;
        };
        self.rpc.call(RpcSlot::Event, move |token| async move {
            if token.is_cancelled() {
                return RpcOutput::Event(event, Err(MarketError::Cancelled));
            }
            let res = source.prediction_event(event.clone()).await;
            RpcOutput::Event(event, res)
        });
    }

    pub fn request_series(
        &mut self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        range: PredictionRange,
    ) {
        let capped: Vec<PredictionLegRef> = legs.into_iter().take(MAX_CHART_CURVES).collect();
        self.active_event = Some(event.clone());
        self.active_range = Some(range);
        self.subscribed_series_legs = capped.clone();
        self.streams.stop(&StreamKey::Series);

        let Some(source) = self.source.clone() else {
            return;
        };
        if capped.is_empty() {
            return;
        }
        let legs_for_rpc = capped.clone();
        let event_for_rpc = event.clone();
        self.rpc.call(RpcSlot::Series, move |token| async move {
            if token.is_cancelled() {
                return RpcOutput::Series(event_for_rpc, range, Err(MarketError::Cancelled));
            }
            let res = source
                .prediction_series(event_for_rpc.clone(), legs_for_rpc, range.to_market_range())
                .await;
            RpcOutput::Series(event_for_rpc, range, res)
        });

        self.start_series_stream(event, capped);
    }

    pub fn sync_visible_legs(
        &mut self,
        event: &PredictionEventRef,
        desired_legs: &[PredictionLegRef],
        range: PredictionRange,
    ) {
        let capped: Vec<PredictionLegRef> = desired_legs
            .iter()
            .take(MAX_CHART_CURVES)
            .cloned()
            .collect();
        if self.active_event.as_ref() != Some(event) || self.active_range != Some(range) {
            self.request_series(event.clone(), capped, range);
            return;
        }
        if self.subscribed_series_legs == capped {
            return;
        }

        let added: Vec<PredictionLegRef> = capped
            .iter()
            .filter(|leg| !self.subscribed_series_legs.contains(leg))
            .cloned()
            .collect();
        self.subscribed_series_legs = capped.clone();
        self.streams.stop(&StreamKey::Series);

        if !added.is_empty()
            && let Some(source) = self.source.clone()
        {
            let ev = event.clone();
            self.rpc.call(RpcSlot::ExtraLegs, move |token| async move {
                if token.is_cancelled() {
                    return RpcOutput::ExtraLegs(ev, range, Err(MarketError::Cancelled));
                }
                let res = source
                    .prediction_series(ev.clone(), added, range.to_market_range())
                    .await;
                RpcOutput::ExtraLegs(ev, range, res)
            });
        }

        if !capped.is_empty() {
            self.start_series_stream(event.clone(), capped);
        }
    }

    fn start_series_stream(&mut self, event: PredictionEventRef, legs: Vec<PredictionLegRef>) {
        let Some(source) = self.source.clone() else {
            return;
        };
        let sender = self.channel.sender();
        self.streams
            .start_or_replace(StreamKey::Series, move |_epoch, token| async move {
                let Ok(mut stream) = source.subscribe_prediction_series(event, legs).await else {
                    return;
                };
                let mut pending: Vec<PredictionSeries> = Vec::new();
                let flush_sleep = tokio::time::sleep(Duration::ZERO);
                tokio::pin!(flush_sleep);
                let mut flush_armed = false;
                loop {
                    tokio::select! {
                        biased;
                        () = token.cancelled() => {
                            stream.cancel();
                            break;
                        }
                        () = &mut flush_sleep, if flush_armed => {
                            flush_armed = false;
                            if !pending.is_empty() {
                                let batch = std::mem::take(&mut pending);
                                let _ = sender.send_event(StreamDelta::Series(batch)).await;
                            }
                        }
                        item = stream.recv() => {
                            match item {
                                Some(StreamEvent::Item(batch)) => {
                                    if !batch.is_empty() {
                                        pending.extend(batch);
                                        if !flush_armed {
                                            flush_sleep
                                                .as_mut()
                                                .reset(tokio::time::Instant::now() + SERIES_BATCH_INTERVAL);
                                            flush_armed = true;
                                        }
                                    }
                                }
                                Some(StreamEvent::GapDetected | StreamEvent::Status(_)) => {}
                                None => {
                                    if !pending.is_empty() {
                                        let batch = std::mem::take(&mut pending);
                                        let _ = sender.send_event(StreamDelta::Series(batch)).await;
                                    }
                                    break;
                                }
                            }
                        }
                    }
                }
            });
    }

    pub fn sync_sub_panel_streams(
        &mut self,
        event: &PredictionEventRef,
        all_legs: &[PredictionLegRef],
        focused_leg: Option<&PredictionLegRef>,
        need_book: bool,
        need_trades: bool,
    ) {
        let Some(leg) = focused_leg else {
            self.stop_sub_panel_streams();
            return;
        };

        if need_book {
            let book_changed = self.subscribed_book_leg.as_ref() != Some(leg);
            if book_changed || !self.streams.is_active(&StreamKey::Book) {
                self.request_book(event.clone(), all_legs.to_vec(), leg.clone());
            }
        } else {
            self.stop_book_stream();
        }

        if need_trades {
            let trades_changed = self.subscribed_trades_leg.as_ref() != Some(leg);
            if trades_changed || !self.streams.is_active(&StreamKey::Trades) {
                self.request_trades(event.clone(), all_legs.to_vec(), leg.clone());
            }
        } else {
            self.stop_trades_stream();
        }
    }

    pub fn stop_book_stream(&mut self) {
        self.rpc.cancel_slot(&RpcSlot::Book);
        self.streams.stop(&StreamKey::Book);
        self.subscribed_book_leg = None;
    }

    pub fn stop_trades_stream(&mut self) {
        self.rpc.cancel_slot(&RpcSlot::Trades);
        self.streams.stop(&StreamKey::Trades);
        self.subscribed_trades_leg = None;
    }

    pub fn stop_sub_panel_streams(&mut self) {
        self.stop_book_stream();
        self.stop_trades_stream();
    }

    pub fn request_book(
        &mut self,
        event: PredictionEventRef,
        all_legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) {
        self.subscribed_book_leg = Some(leg.clone());
        self.streams.stop(&StreamKey::Book);
        let Some(source) = self.source.clone() else {
            return;
        };

        let src_rpc = Arc::clone(&source);
        let ev_rpc = event.clone();
        let legs_rpc = all_legs.clone();
        let leg_rpc = leg.clone();
        self.rpc.call(RpcSlot::Book, move |token| async move {
            if token.is_cancelled() {
                return RpcOutput::Book(leg_rpc, Err(MarketError::Cancelled));
            }
            let res = src_rpc
                .prediction_order_book(ev_rpc, legs_rpc, leg_rpc.clone())
                .await;
            RpcOutput::Book(leg_rpc, res)
        });

        let sender = self.channel.sender();
        self.streams
            .start_or_replace(StreamKey::Book, move |_epoch, token| async move {
                let Ok(mut stream) = source
                    .subscribe_prediction_order_book(event, all_legs, leg)
                    .await
                else {
                    return;
                };
                let mut pending: Vec<PredictionOrderBookUpdate> = Vec::new();
                let flush_sleep = tokio::time::sleep(Duration::ZERO);
                tokio::pin!(flush_sleep);
                let mut flush_armed = false;
                loop {
                    tokio::select! {
                        biased;
                        () = token.cancelled() => {
                            stream.cancel();
                            break;
                        }
                        () = &mut flush_sleep, if flush_armed => {
                            flush_armed = false;
                            if !pending.is_empty() {
                                let batch = std::mem::take(&mut pending);
                                let _ = sender.send_event(StreamDelta::Book(batch)).await;
                            }
                        }
                        item = stream.recv() => {
                            match item {
                                Some(StreamEvent::Item(batch)) => {
                                    if !batch.is_empty() {
                                        pending.extend(batch);
                                        if !flush_armed {
                                            flush_sleep
                                                .as_mut()
                                                .reset(tokio::time::Instant::now() + BOOK_BATCH_INTERVAL);
                                            flush_armed = true;
                                        }
                                    }
                                }
                                Some(StreamEvent::GapDetected | StreamEvent::Status(_)) => {}
                                None => {
                                    if !pending.is_empty() {
                                        let batch = std::mem::take(&mut pending);
                                        let _ = sender.send_event(StreamDelta::Book(batch)).await;
                                    }
                                    break;
                                }
                            }
                        }
                    }
                }
            });
    }

    pub fn request_trades(
        &mut self,
        event: PredictionEventRef,
        all_legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) {
        self.subscribed_trades_leg = Some(leg.clone());
        self.streams.stop(&StreamKey::Trades);
        let Some(source) = self.source.clone() else {
            return;
        };

        let src_rpc = Arc::clone(&source);
        let ev_rpc = event.clone();
        let legs_rpc = all_legs.clone();
        let leg_rpc = leg.clone();
        self.rpc.call(RpcSlot::Trades, move |token| async move {
            if token.is_cancelled() {
                return RpcOutput::Trades(leg_rpc, Err(MarketError::Cancelled));
            }
            let res = src_rpc
                .prediction_trades(ev_rpc, legs_rpc, leg_rpc.clone(), INITIAL_TRADES_LIMIT)
                .await;
            RpcOutput::Trades(leg_rpc, res)
        });

        let sender = self.channel.sender();
        self.streams
            .start_or_replace(StreamKey::Trades, move |_epoch, token| async move {
                let Ok(mut stream) = source
                    .subscribe_prediction_trades(event, all_legs, leg)
                    .await
                else {
                    return;
                };
                let mut pending: Vec<PredictionTrade> = Vec::new();
                let flush_sleep = tokio::time::sleep(Duration::ZERO);
                tokio::pin!(flush_sleep);
                let mut flush_armed = false;
                loop {
                    tokio::select! {
                        biased;
                        () = token.cancelled() => {
                            stream.cancel();
                            break;
                        }
                        () = &mut flush_sleep, if flush_armed => {
                            flush_armed = false;
                            if !pending.is_empty() {
                                let batch = std::mem::take(&mut pending);
                                let _ = sender.send_event(StreamDelta::Trades(batch)).await;
                            }
                        }
                        item = stream.recv() => {
                            match item {
                                Some(StreamEvent::Item(batch)) => {
                                    if !batch.is_empty() {
                                        pending.extend(batch);
                                        if !flush_armed {
                                            flush_sleep
                                                .as_mut()
                                                .reset(tokio::time::Instant::now() + TRADES_BATCH_INTERVAL);
                                            flush_armed = true;
                                        }
                                    }
                                }
                                Some(StreamEvent::GapDetected | StreamEvent::Status(_)) => {}
                                None => {
                                    if !pending.is_empty() {
                                        let batch = std::mem::take(&mut pending);
                                        let _ = sender.send_event(StreamDelta::Trades(batch)).await;
                                    }
                                    break;
                                }
                            }
                        }
                    }
                }
            });
    }

    pub fn request_translation(
        &mut self,
        event_id: SmolStr,
        target_lang: SmolStr,
        items: Vec<(SmolStr, String)>,
    ) -> bool {
        let Some(translator) = self.translator.clone() else {
            return false;
        };
        if !translator.is_build_supported() || !translator.is_model_loaded() {
            return false;
        }
        self.rpc.call(RpcSlot::Translate, move |token| async move {
            if token.is_cancelled() {
                return RpcOutput::Translate(TranslateCompletion {
                    event_id,
                    target_lang,
                    result: Err(SmolStr::new_static("cancelled")),
                });
            }
            let result = translator
                .translate_batch(target_lang.as_str(), items)
                .await;
            RpcOutput::Translate(TranslateCompletion {
                event_id,
                target_lang,
                result,
            })
        });
        true
    }

    pub fn drain_rpcs(&mut self) -> Vec<RpcCompletion<RpcSlot, RpcOutput>> {
        self.rpc.drain()
    }

    pub fn drain_streams(&mut self) -> Vec<StreamDelta> {
        self.channel.drain_events()
    }

    pub fn is_series_stream_active(&self) -> bool {
        self.streams.epoch_of(&StreamKey::Series).is_some()
    }

    pub fn is_book_stream_active(&self) -> bool {
        self.streams.epoch_of(&StreamKey::Book).is_some()
    }

    pub fn is_trades_stream_active(&self) -> bool {
        self.streams.epoch_of(&StreamKey::Trades).is_some()
    }

    pub fn active_stream_count(&mut self) -> usize {
        self.streams.active_count()
    }

    pub fn is_event_loading(&self) -> bool {
        self.rpc.is_in_flight(&RpcSlot::Event)
    }

    pub fn is_series_loading(&self) -> bool {
        self.rpc.is_in_flight(&RpcSlot::Series)
    }
}

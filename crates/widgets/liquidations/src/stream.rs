use std::{sync::Arc, time::Instant};

use ahash::{AHashMap, AHashSet};
use arc_swap::ArcSwap;
use audio::hub::AudioHub;
use data_core::{
    error::LocalizedError as _,
    stream::{StreamCloseReason, StreamEvent, StreamState},
};
use market_model::{
    error::MarketError, instrument::ListingKey, market::ForceOrder, ports::MarketDataSource,
    venue::VenueRoute,
};
use smol_str::{SmolStr, format_smolstr};
use thiserror::Error;
use tokio::{runtime::Handle, sync::mpsc, task::JoinSet};
use tokio_util::sync::CancellationToken;
use ui::runtime::types::Dispatcher;
use widget::{
    async_bridge::{ChannelSender, WidgetChannel},
    services::LanguageState,
    status::{FailureSpec, LocalizedText},
};

use crate::{
    engine::WHALE_FIXED_USD,
    format::{route_display_label, venue_display_name},
    sound::{AlertToneKind, CascadeSoundThrottle, LiquidationAudioFilter},
};

const CHANNEL_CAPACITY: usize = 2_048;
const MERGED_ROUTE_QUEUE_CAPACITY: usize = 512;
const MAX_COALESCED_BATCH: usize = 64;

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum LiquidationsError {
    #[error(transparent)]
    Market(#[from] MarketError),
    #[error("liquidations stream closed: {0:?}")]
    StreamClosed(StreamCloseReason),
}

impl LiquidationsError {
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Market(MarketError::VenueNotLoaded(_)) => "market_not_loaded",
            Self::Market(MarketError::CredentialsRequired(_)) => "credentials_required",
            Self::Market(MarketError::UnsupportedCapability { .. }) => "unsupported_capability",
            Self::Market(MarketError::ListingNotFound(_)) => "listing_not_found",
            Self::Market(MarketError::NoOrderBook) => "no_order_book",
            Self::Market(MarketError::RateLimited) => "rate_limited",
            Self::Market(MarketError::Network { .. }) => "network",
            Self::Market(MarketError::Timeout) => "timeout",
            Self::Market(MarketError::Protocol { .. }) => "protocol",
            Self::Market(MarketError::InvalidRequest { .. }) => "invalid_request",
            Self::Market(MarketError::Cancelled) => "cancelled",
            Self::Market(MarketError::ServiceClosed) => "service_closed",
            Self::StreamClosed(_) => "disconnected",
        }
    }

    pub fn localized_message(&self, lang: &LanguageState) -> SmolStr {
        match self {
            Self::Market(error) => localize_market_error(error, lang),
            Self::StreamClosed(reason) => {
                if let Some(text) = lang.translate().try_text(reason.i18n_key()) {
                    text
                } else {
                    let cause = format_smolstr!("{reason:?}");
                    lang.translate()
                        .format("error.market.disconnected", &[("cause", &cause)])
                }
            }
        }
    }

    pub fn to_failure_spec(&self, lang: &LanguageState) -> FailureSpec {
        FailureSpec::new(
            SmolStr::new_static(self.code()),
            LocalizedText::literal(self.localized_message(lang)),
        )
    }
}

fn localize_market_error(error: &MarketError, lang: &LanguageState) -> SmolStr {
    let key = error.i18n_key();
    match error {
        MarketError::VenueNotLoaded(_) => lang.text("instrument_selector.market_not_loaded"),
        MarketError::CredentialsRequired(venue) => {
            let market = venue_display_name(*venue, lang);
            lang.translate().format(key, &[("market", &market)])
        }
        MarketError::UnsupportedCapability(details) => {
            let route_label = route_display_label(&details.route, lang);
            let cap_label = format_smolstr!("{:?}", details.capability);
            lang.translate()
                .format(key, &[("capability", &cap_label), ("route", &route_label)])
        }
        MarketError::Network { reason, .. } => lang.translate().format(key, &[("cause", reason)]),
        MarketError::Protocol { reason } => lang.translate().format(key, &[("operation", reason)]),
        _ => lang.text(key),
    }
}

#[derive(Clone, Debug)]
pub enum LiquidationsStreamEvent {
    RouteConnected {
        route: VenueRoute,
        generation: u64,
    },
    OrderBatch(Vec<(VenueRoute, u64, ForceOrder)>),
    RouteFailed {
        route: VenueRoute,
        generation: u64,
        error: LiquidationsError,
    },
}

enum RouteWorkerMessage {
    Connected,
    Order(ForceOrder),
    Failed(LiquidationsError),
}

struct RouteTaggedMessage {
    route: VenueRoute,
    generation: u64,
    message: RouteWorkerMessage,
}

enum StreamCommand {
    StartRoute {
        route: VenueRoute,
        generation: u64,
        allowed_listings: Arc<AHashSet<ListingKey>>,
    },
    StopRoute {
        route: VenueRoute,
    },
    SetAudio(Option<Arc<AudioHub>>),
    ResetAudioThrottle,
}

struct ActiveRouteWorker {
    generation: u64,
    cancel: CancellationToken,
}

pub struct LiquidationsStreamService {
    channel: WidgetChannel<LiquidationsStreamEvent>,
    commands: mpsc::UnboundedSender<StreamCommand>,
    root_token: CancellationToken,
}

impl LiquidationsStreamService {
    pub fn new(
        market: Arc<dyn MarketDataSource>,
        runtime: Handle,
        dispatcher: Dispatcher,
        audio: Option<Arc<AudioHub>>,
        audio_filter: Arc<ArcSwap<LiquidationAudioFilter>>,
    ) -> Self {
        let channel = WidgetChannel::new(CHANNEL_CAPACITY, dispatcher);
        let sender = channel.sender();
        let (commands, command_rx) = mpsc::unbounded_channel();
        let root_token = CancellationToken::new();
        let supervisor_token = root_token.clone();

        runtime.spawn(run_supervisor(
            market,
            command_rx,
            sender,
            audio,
            audio_filter,
            supervisor_token,
        ));

        Self {
            channel,
            commands,
            root_token,
        }
    }

    pub fn start_route(
        &self,
        route: VenueRoute,
        generation: u64,
        allowed_listings: Arc<AHashSet<ListingKey>>,
    ) {
        let _ = self.commands.send(StreamCommand::StartRoute {
            route,
            generation,
            allowed_listings,
        });
    }

    pub fn stop_route(&self, route: &VenueRoute) {
        let _ = self.commands.send(StreamCommand::StopRoute {
            route: route.clone(),
        });
    }

    pub fn set_audio(&self, audio: Option<Arc<AudioHub>>) {
        let _ = self.commands.send(StreamCommand::SetAudio(audio));
    }

    pub fn reset_audio_throttle(&self) {
        let _ = self.commands.send(StreamCommand::ResetAudioThrottle);
    }

    pub fn drain_events(&mut self, out: &mut Vec<LiquidationsStreamEvent>) {
        out.clear();
        out.extend(self.channel.drain_events());
    }

    pub fn shutdown(&mut self) {
        self.root_token.cancel();
        let _ = self.channel.advance_epoch();
    }
}

impl Drop for LiquidationsStreamService {
    fn drop(&mut self) {
        self.root_token.cancel();
    }
}

async fn run_supervisor(
    market: Arc<dyn MarketDataSource>,
    mut command_rx: mpsc::UnboundedReceiver<StreamCommand>,
    sender: ChannelSender<LiquidationsStreamEvent>,
    mut audio: Option<Arc<AudioHub>>,
    audio_filter: Arc<ArcSwap<LiquidationAudioFilter>>,
    root_token: CancellationToken,
) {
    let mut workers: AHashMap<VenueRoute, ActiveRouteWorker> = AHashMap::with_capacity(4);
    let (merged_tx, mut merged_rx) =
        mpsc::channel::<RouteTaggedMessage>(MERGED_ROUTE_QUEUE_CAPACITY);
    let mut join_set: JoinSet<()> = JoinSet::new();
    let mut audio_throttle = CascadeSoundThrottle::new();

    loop {
        tokio::select! {
            biased;
            () = root_token.cancelled() => {
                cancel_all_workers(&mut workers, &mut join_set).await;
                break;
            }
            command = command_rx.recv() => {
                match command {
                    Some(StreamCommand::StartRoute {
                        route,
                        generation,
                        allowed_listings,
                    }) => {
                        stop_worker(&mut workers, &route);
                        let token = root_token.child_token();
                        workers.insert(
                            route.clone(),
                            ActiveRouteWorker {
                                generation,
                                cancel: token.clone(),
                            },
                        );
                        let worker_market = Arc::clone(&market);
                        let tx = merged_tx.clone();
                        join_set.spawn(async move {
                            run_route_worker(
                                worker_market,
                                route,
                                generation,
                                allowed_listings,
                                tx,
                                token,
                            )
                            .await;
                        });
                    }
                    Some(StreamCommand::StopRoute { route }) => {
                        stop_worker(&mut workers, &route);
                    }
                    Some(StreamCommand::SetAudio(next_audio)) => {
                        audio = next_audio;
                    }
                    Some(StreamCommand::ResetAudioThrottle) => {
                        audio_throttle.reset();
                    }
                    None => {
                        cancel_all_workers(&mut workers, &mut join_set).await;
                        break;
                    }
                }
            }
            Some(_) = join_set.join_next(), if !join_set.is_empty() => {}
            Some(first) = merged_rx.recv() => {
                let mut order_batch: Vec<(VenueRoute, u64, ForceOrder)> = Vec::new();
                let mut pending_control: Option<LiquidationsStreamEvent> = None;

                let mut current = Some(first);
                let mut drained = 0usize;
                while let Some(tagged) = current.take() {
                    if workers
                        .get(&tagged.route)
                        .is_some_and(|worker| worker.generation == tagged.generation)
                    {
                        match tagged.message {
                            RouteWorkerMessage::Connected => {
                                pending_control = Some(LiquidationsStreamEvent::RouteConnected {
                                    route: tagged.route,
                                    generation: tagged.generation,
                                });
                                break;
                            }
                            RouteWorkerMessage::Order(order) => {
                                play_order_audio(&audio, &audio_filter, &mut audio_throttle, &order);
                                order_batch.push((tagged.route, tagged.generation, order));
                                drained += 1;
                            }
                            RouteWorkerMessage::Failed(error) => {
                                workers.remove(&tagged.route);
                                pending_control = Some(LiquidationsStreamEvent::RouteFailed {
                                    route: tagged.route,
                                    generation: tagged.generation,
                                    error,
                                });
                                break;
                            }
                        }
                    }
                    if drained >= MAX_COALESCED_BATCH {
                        break;
                    }
                    current = merged_rx.try_recv().ok();
                }

                if !order_batch.is_empty()
                    && sender
                        .send_event(LiquidationsStreamEvent::OrderBatch(order_batch))
                        .await
                        .is_err()
                {
                    cancel_all_workers(&mut workers, &mut join_set).await;
                    break;
                }
                if let Some(ctrl) = pending_control
                    && sender.send_event(ctrl).await.is_err()
                {
                    cancel_all_workers(&mut workers, &mut join_set).await;
                    break;
                }
            }
        }
    }
}

fn play_order_audio(
    audio: &Option<Arc<AudioHub>>,
    audio_filter: &Arc<ArcSwap<LiquidationAudioFilter>>,
    audio_throttle: &mut CascadeSoundThrottle,
    order: &ForceOrder,
) {
    if let Some(audio_hub) = audio {
        let filter = audio_filter.load();
        if let Some(notional_usd) = filter.matches_notional(order) {
            let is_whale = notional_usd >= WHALE_FIXED_USD;
            let tone = AlertToneKind::from_side_whale(order.position_side, is_whale);
            if audio_throttle.allows(Instant::now(), tone) {
                let _ = audio_hub.play_cue(tone.cue_id().as_str());
            }
        }
    }
}

fn stop_worker(workers: &mut AHashMap<VenueRoute, ActiveRouteWorker>, route: &VenueRoute) {
    if let Some(prev) = workers.remove(route) {
        prev.cancel.cancel();
    }
}

async fn cancel_all_workers(
    workers: &mut AHashMap<VenueRoute, ActiveRouteWorker>,
    join_set: &mut JoinSet<()>,
) {
    for (_, worker) in workers.drain() {
        worker.cancel.cancel();
    }
    join_set.abort_all();
    while join_set.join_next().await.is_some() {}
}

async fn run_route_worker(
    market: Arc<dyn MarketDataSource>,
    route: VenueRoute,
    generation: u64,
    allowed_listings: Arc<AHashSet<ListingKey>>,
    tx: mpsc::Sender<RouteTaggedMessage>,
    cancel: CancellationToken,
) {
    let subscribed = tokio::select! {
        biased;
        () = cancel.cancelled() => return,
        res = market.subscribe_force_orders(route.clone()) => res,
    };

    let mut stream = match subscribed {
        Ok(stream) => stream,
        Err(error) => {
            if !cancel.is_cancelled() {
                let _ = tx
                    .send(RouteTaggedMessage {
                        route,
                        generation,
                        message: RouteWorkerMessage::Failed(LiquidationsError::Market(error)),
                    })
                    .await;
            }
            return;
        }
    };

    if tx
        .send(RouteTaggedMessage {
            route: route.clone(),
            generation,
            message: RouteWorkerMessage::Connected,
        })
        .await
        .is_err()
    {
        return;
    }

    loop {
        tokio::select! {
            biased;
            () = cancel.cancelled() => return,
            next = stream.recv() => {
                match next {
                    Some(StreamEvent::Item(order)) => {
                        if !allowed_listings.contains(&order.listing) {
                            continue;
                        }
                        if tx
                            .send(RouteTaggedMessage {
                                route: route.clone(),
                                generation,
                                message: RouteWorkerMessage::Order(order),
                            })
                            .await
                            .is_err()
                        {
                            return;
                        }
                    }
                    Some(StreamEvent::GapDetected) => {}
                    Some(StreamEvent::Status(StreamState::Closed(reason))) => {
                        if !cancel.is_cancelled() {
                            let error = match reason {
                                StreamCloseReason::ServiceClosed => {
                                    LiquidationsError::Market(MarketError::ServiceClosed)
                                }
                                other => LiquidationsError::StreamClosed(other),
                            };
                            let _ = tx
                                .send(RouteTaggedMessage {
                                    route,
                                    generation,
                                    message: RouteWorkerMessage::Failed(error),
                                })
                                .await;
                        }
                        return;
                    }
                    Some(StreamEvent::Status(_)) => {}
                    None => {
                        if !cancel.is_cancelled() {
                            let _ = tx
                                .send(RouteTaggedMessage {
                                    route,
                                    generation,
                                    message: RouteWorkerMessage::Failed(
                                        LiquidationsError::StreamClosed(
                                            StreamCloseReason::Disconnected,
                                        ),
                                    ),
                                })
                                .await;
                        }
                        return;
                    }
                }
            }
        }
    }
}

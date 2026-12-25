use std::{collections::VecDeque, sync::Arc, time::Duration};

use ahash::AHashMap;
use data_core::{
    download::{LocalTranslationService, LocalTranslationStatus},
    stream::{StreamCloseReason, StreamEvent, StreamState},
};
use kytrix_model::{
    domains::{XFeedEvent, XPostsBatch, XSelection, XUserProfile},
    error::{KytrixError, MutationOutcome},
    ports::{KytrixDataSource, MediaStore},
    session::SessionEntitlements,
};
use smol_str::{SmolStr, format_smolstr};
use tokio::{
    runtime::Handle,
    sync::{mpsc, watch},
    task::{Id as TaskId, JoinSet},
};
use tokio_util::sync::CancellationToken;
use ui::{
    resources::{DecodedImage, ResourceId},
    runtime::types::Dispatcher,
};
use widget::async_bridge::{
    ChannelSender, KeyedRpcRunner, RpcCompletion, StreamScope, WidgetChannel,
};

use crate::{
    engine::{HISTORY_FETCH_LIMIT, SelectionData, XFeedError, extract_entitlement_quota},
    media::{
        DecodedMediaAsset, MediaTier, XMediaError, fetch_and_decode_for_tier, plausible_media_url,
    },
};

const TIMELINE_EVENT_CAPACITY: usize = 256;
const ENTITLEMENTS_EVENT_CAPACITY: usize = 16;
const MEDIA_EVENT_CAPACITY: usize = 256;
const AVAILABILITY_EVENT_CAPACITY: usize = 16;
const TRANSLATION_EVENT_CAPACITY: usize = 128;
const CLOCK_EVENT_CAPACITY: usize = 4;
const MEDIA_CONCURRENCY: usize = 4;
const MAX_PENDING_MEDIA: usize = 128;
pub const TRANSLATION_AUTO_QUEUE_CAP: usize = 16;
pub const TRANSLATION_BATCH_SIZE: usize = 4;
pub const TRANSLATION_TIMEOUT: Duration = Duration::from_secs(20);
pub const INITIAL_BACKOFF: Duration = Duration::from_millis(500);
pub const MAX_BACKOFF: Duration = Duration::from_secs(30);
pub const RELATIVE_CLOCK_STEP: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum StreamSlot {
    Entitlements,
    Timeline,
    Media,
    TranslatorAvailability,
    Translation,
    RelativeClock,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum XRpcSlot {
    FetchSelections,
    ResolveHandle,
    MutateSelection,
    FetchUserPosts,
    ResyncAllPosts,
}

pub enum XRpcOutput {
    Selections(Result<SelectionData, KytrixError>),
    ResolvedProfile {
        handle_or_url: SmolStr,
        resolve_seq: u64,
        result: Result<XUserProfile, KytrixError>,
    },
    Added {
        x_user_id: u64,
        username: SmolStr,
        outcome: MutationOutcome<Vec<XSelection>>,
    },
    Deleted {
        x_user_id: u64,
        outcome: MutationOutcome<Vec<XSelection>>,
    },
    UserPosts {
        x_user_id: u64,
        result: Result<XPostsBatch, KytrixError>,
    },
    ResyncPosts(Result<XPostsBatch, KytrixError>),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EntitlementSnapshot {
    pub revision: u64,
    pub quota: u32,
}

pub enum TimelineEvent {
    Connecting,
    Subscribed,
    History(XPostsBatch),
    Active,
    Event(XFeedEvent),
    Failed(XFeedError),
}

pub enum MediaUpdate {
    Loading(SmolStr),
    Ready {
        url: SmolStr,
        resource_id: ResourceId,
        image: Arc<DecodedImage>,
        tier: MediaTier,
    },
    Failed(SmolStr),
}

enum MediaCommand {
    Ensure { url: SmolStr, tier: MediaTier },
    Retry { url: SmolStr, tier: MediaTier },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TranslationRequest {
    pub tweet_id: u64,
    pub target_lang: SmolStr,
    pub main_text: String,
    pub quote_text: Option<String>,
    pub manual: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TranslationUpdate {
    Started {
        tweet_id: u64,
        target_lang: SmolStr,
    },
    Ready {
        tweet_id: u64,
        target_lang: SmolStr,
        main: SmolStr,
        quote: Option<SmolStr>,
    },
    Failed {
        tweet_id: u64,
        target_lang: SmolStr,
        reason: SmolStr,
    },
    Dropped {
        tweet_id: u64,
        target_lang: SmolStr,
    },
}

pub struct XService {
    source: Arc<dyn KytrixDataSource>,
    media_store: Option<Arc<dyn MediaStore>>,
    translator: Option<Arc<dyn LocalTranslationService>>,
    runtime: Handle,
    streams: StreamScope<StreamSlot>,
    rpc: KeyedRpcRunner<XRpcSlot, XRpcOutput>,
    timeline_channel: WidgetChannel<TimelineEvent, (), ()>,
    entitlements_channel: WidgetChannel<Option<EntitlementSnapshot>, (), ()>,
    media_channel: WidgetChannel<MediaUpdate, (), ()>,
    availability_channel: WidgetChannel<LocalTranslationStatus, (), ()>,
    translation_channel: WidgetChannel<TranslationUpdate, (), ()>,
    clock_channel: WidgetChannel<(), (), ()>,
    media_tx: Option<mpsc::UnboundedSender<MediaCommand>>,
    translation_tx: Option<mpsc::UnboundedSender<TranslationRequest>>,
    clock_tx: Option<watch::Sender<Option<tokio::time::Instant>>>,
    relative_clock_active: bool,
    scheduled_clock_target_ms: Option<i64>,
}

impl XService {
    pub fn new(
        source: Arc<dyn KytrixDataSource>,
        media_store: Option<Arc<dyn MediaStore>>,
        runtime: Handle,
        dispatcher: Dispatcher,
    ) -> Self {
        Self {
            source,
            media_store,
            translator: None,
            runtime: runtime.clone(),
            streams: StreamScope::new(runtime.clone()),
            rpc: KeyedRpcRunner::new(runtime, dispatcher.clone()),
            timeline_channel: WidgetChannel::new(TIMELINE_EVENT_CAPACITY, dispatcher.clone()),
            entitlements_channel: WidgetChannel::new(
                ENTITLEMENTS_EVENT_CAPACITY,
                dispatcher.clone(),
            ),
            media_channel: WidgetChannel::new(MEDIA_EVENT_CAPACITY, dispatcher.clone()),
            availability_channel: WidgetChannel::new(
                AVAILABILITY_EVENT_CAPACITY,
                dispatcher.clone(),
            ),
            translation_channel: WidgetChannel::new(TRANSLATION_EVENT_CAPACITY, dispatcher.clone()),
            clock_channel: WidgetChannel::new(CLOCK_EVENT_CAPACITY, dispatcher),
            media_tx: None,
            translation_tx: None,
            clock_tx: None,
            relative_clock_active: false,
            scheduled_clock_target_ms: None,
        }
    }

    pub fn set_media_store(&mut self, media_store: Arc<dyn MediaStore>) {
        self.media_store = Some(media_store);
        self.stop_media();
    }

    pub fn stop_media(&mut self) {
        self.streams.stop(&StreamSlot::Media);
        self.media_tx = None;
        let _ = self.media_channel.advance_epoch();
    }

    pub fn set_translator(&mut self, translator: Option<Arc<dyn LocalTranslationService>>) {
        let same = match (&self.translator, &translator) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        self.translator = translator;
        self.cancel_translations();
        self.streams.stop(&StreamSlot::TranslatorAvailability);
        let _ = self.availability_channel.advance_epoch();
    }

    pub fn current_translator_availability(&self) -> LocalTranslationStatus {
        self.translator
            .as_ref()
            .map_or(LocalTranslationStatus::Unavailable, |tr| tr.status())
    }

    pub fn start_translator_watch(&mut self) {
        if self.streams.is_active(&StreamSlot::TranslatorAvailability) {
            return;
        }
        let Some(translator) = self.translator.clone() else {
            return;
        };
        let epoch = self.availability_channel.advance_epoch();
        let sender = self.availability_channel.sender_for_epoch(epoch);
        self.streams.start_or_replace(
            StreamSlot::TranslatorAvailability,
            move |_epoch, token| async move {
                run_availability_watch(translator, sender, token).await;
            },
        );
    }

    pub fn ensure_translation_worker(&mut self) -> bool {
        if self.streams.is_active(&StreamSlot::Translation) && self.translation_tx.is_some() {
            return true;
        }
        let Some(translator) = self.translator.clone() else {
            return false;
        };
        let epoch = self.translation_channel.advance_epoch();
        let sender = self.translation_channel.sender_for_epoch(epoch);
        let (tx, rx) = mpsc::unbounded_channel();
        self.translation_tx = Some(tx);
        self.streams
            .start_or_replace(StreamSlot::Translation, move |_epoch, token| async move {
                run_translation_worker(translator, rx, sender, token).await;
            });
        true
    }

    pub fn request_translation(&mut self, request: TranslationRequest) -> bool {
        if !self.ensure_translation_worker() {
            return false;
        }
        self.translation_tx
            .as_ref()
            .is_some_and(|tx| tx.send(request).is_ok())
    }

    pub fn cancel_translations(&mut self) {
        self.streams.stop(&StreamSlot::Translation);
        self.translation_tx = None;
        let _ = self.translation_channel.advance_epoch();
    }

    pub fn current_entitlements(&self) -> Option<EntitlementSnapshot> {
        let rx = self.source.subscribe_entitlements();
        read_entitlement_snapshot(&rx)
    }

    pub fn start_entitlements_watch(&mut self) {
        if self.streams.is_active(&StreamSlot::Entitlements) {
            return;
        }
        let epoch = self.entitlements_channel.advance_epoch();
        let sender = self.entitlements_channel.sender_for_epoch(epoch);
        let source = Arc::clone(&self.source);
        self.streams
            .start_or_replace(StreamSlot::Entitlements, move |_epoch, token| async move {
                run_entitlements_watch(source, sender, token).await;
            });
    }

    pub fn ensure_media_worker(&mut self) {
        if self.streams.is_active(&StreamSlot::Media) && self.media_tx.is_some() {
            return;
        }
        let Some(media_store) = self.media_store.clone() else {
            return;
        };
        let epoch = self.media_channel.advance_epoch();
        let sender = self.media_channel.sender_for_epoch(epoch);
        let (tx, rx) = mpsc::unbounded_channel();
        self.media_tx = Some(tx);
        let runtime = self.runtime.clone();
        self.streams
            .start_or_replace(StreamSlot::Media, move |_epoch, token| async move {
                run_media_worker(media_store, runtime, rx, sender, token).await;
            });
    }

    pub fn request_media(&mut self, url: SmolStr) -> bool {
        self.request_media_with_tier(url, MediaTier::FeedTile)
    }

    pub fn request_media_with_tier(&mut self, url: SmolStr, tier: MediaTier) -> bool {
        if !plausible_media_url(url.as_str()) {
            return false;
        }
        self.ensure_media_worker();
        if let Some(tx) = self.media_tx.as_ref() {
            tx.send(MediaCommand::Ensure { url, tier }).is_ok()
        } else {
            false
        }
    }

    pub fn retry_media(&mut self, url: SmolStr) -> bool {
        self.retry_media_with_tier(url, MediaTier::FeedTile)
    }

    pub fn retry_media_with_tier(&mut self, url: SmolStr, tier: MediaTier) -> bool {
        if !plausible_media_url(url.as_str()) {
            return false;
        }
        self.ensure_media_worker();
        if let Some(tx) = self.media_tx.as_ref() {
            tx.send(MediaCommand::Retry { url, tier }).is_ok()
        } else {
            false
        }
    }

    pub fn start_timeline(&mut self) {
        self.stop_timeline();
        self.ensure_media_worker();
        let epoch = self.timeline_channel.advance_epoch();
        let sender = self.timeline_channel.sender_for_epoch(epoch);
        let source = Arc::clone(&self.source);
        self.streams
            .start_or_replace(StreamSlot::Timeline, move |_epoch, token| async move {
                run_timeline_stream(source, sender, token).await;
            });
    }

    pub fn stop_timeline(&mut self) {
        self.streams.stop(&StreamSlot::Timeline);
        let _ = self.timeline_channel.advance_epoch();
    }

    pub fn set_relative_clock_active(&mut self, active: bool) {
        if active {
            self.schedule_relative_clock(Some((0, RELATIVE_CLOCK_STEP)));
        } else {
            self.schedule_relative_clock(None);
        }
    }

    pub fn schedule_relative_clock(&mut self, target: Option<(i64, Duration)>) {
        let Some((target_ms, delay)) = target else {
            if self.relative_clock_active
                || self.scheduled_clock_target_ms.is_some()
                || self.clock_tx.is_some()
            {
                self.relative_clock_active = false;
                self.scheduled_clock_target_ms = None;
                self.clock_tx = None;
                self.streams.stop(&StreamSlot::RelativeClock);
                let _ = self.clock_channel.advance_epoch();
            }
            return;
        };

        if self.relative_clock_active
            && self.scheduled_clock_target_ms == Some(target_ms)
            && self.streams.is_active(&StreamSlot::RelativeClock)
        {
            return;
        }
        self.relative_clock_active = true;
        self.scheduled_clock_target_ms = Some(target_ms);
        let sleep_dur = delay.max(Duration::from_millis(50));
        let deadline = tokio::time::Instant::now() + sleep_dur;
        if self.streams.is_active(&StreamSlot::RelativeClock)
            && let Some(tx) = self.clock_tx.as_ref()
        {
            let _ = tx.send_replace(Some(deadline));
            return;
        }
        let (tx, rx) = watch::channel(Some(deadline));
        self.clock_tx = Some(tx);
        let epoch = self.clock_channel.advance_epoch();
        let sender = self.clock_channel.sender_for_epoch(epoch);
        self.streams
            .start_or_replace(StreamSlot::RelativeClock, move |_epoch, token| async move {
                run_relative_clock_loop(rx, sender, token).await;
            });
    }

    pub fn is_relative_clock_active(&mut self) -> bool {
        self.relative_clock_active && self.streams.is_active(&StreamSlot::RelativeClock)
    }

    pub fn fetch_selections(&mut self) {
        let source = Arc::clone(&self.source);
        self.rpc
            .call(XRpcSlot::FetchSelections, move |token| async move {
                let response = tokio::select! {
                    biased;
                    () = token.cancelled() => return XRpcOutput::Selections(Err(KytrixError::Cancelled)),
                    result = source.x_selections() => result,
                };
                XRpcOutput::Selections(response.map(SelectionData::from_vec))
            });
    }

    pub fn fetch_posts_for_user(&mut self, x_user_id: u64) {
        let source = Arc::clone(&self.source);
        self.rpc
            .call(XRpcSlot::FetchUserPosts, move |token| async move {
                let result = tokio::select! {
                    biased;
                    () = token.cancelled() => Err(KytrixError::Cancelled),
                    result = source.fetch_x_posts(Some(x_user_id), Some(HISTORY_FETCH_LIMIT)) => result,
                };
                XRpcOutput::UserPosts { x_user_id, result }
            });
    }

    pub fn resync_posts(&mut self) {
        let source = Arc::clone(&self.source);
        self.rpc
            .call(XRpcSlot::ResyncAllPosts, move |token| async move {
                let result = tokio::select! {
                    biased;
                    () = token.cancelled() => Err(KytrixError::Cancelled),
                    result = source.fetch_x_posts(None, Some(HISTORY_FETCH_LIMIT)) => result,
                };
                XRpcOutput::ResyncPosts(result)
            });
    }

    pub fn cancel_selections_fetch(&mut self) {
        self.rpc.cancel_slot(&XRpcSlot::FetchSelections);
    }

    pub fn resolve_handle(&mut self, handle_or_url: SmolStr, resolve_seq: u64) {
        let source = Arc::clone(&self.source);
        self.rpc
            .call(XRpcSlot::ResolveHandle, move |token| async move {
                let query = handle_or_url.clone();
                let result = tokio::select! {
                    biased;
                    () = token.cancelled() => Err(KytrixError::Cancelled),
                    result = source.resolve_x_handle(query) => result,
                };
                XRpcOutput::ResolvedProfile {
                    handle_or_url,
                    resolve_seq,
                    result,
                }
            });
    }

    pub fn add_selection(&mut self, x_user_id: u64, username: SmolStr) {
        let source = Arc::clone(&self.source);
        self.rpc
            .call(XRpcSlot::MutateSelection, move |token| async move {
                let outcome = tokio::select! {
                    biased;
                    () = token.cancelled() => MutationOutcome::Rejected(KytrixError::Cancelled),
                    outcome = source.add_x_selection(x_user_id) => outcome,
                };
                XRpcOutput::Added {
                    x_user_id,
                    username,
                    outcome,
                }
            });
    }

    pub fn delete_selection(&mut self, x_user_id: u64) {
        let source = Arc::clone(&self.source);
        self.rpc
            .call(XRpcSlot::MutateSelection, move |token| async move {
                let outcome = tokio::select! {
                    biased;
                    () = token.cancelled() => MutationOutcome::Rejected(KytrixError::Cancelled),
                    outcome = source.remove_x_selection(x_user_id) => outcome,
                };
                XRpcOutput::Deleted { x_user_id, outcome }
            });
    }

    pub fn stop_all(&mut self) {
        self.relative_clock_active = false;
        self.scheduled_clock_target_ms = None;
        self.clock_tx = None;
        self.rpc.cancel_all();
        self.streams.stop_all();
        self.media_tx = None;
        self.translation_tx = None;
        let _ = self.timeline_channel.advance_epoch();
        let _ = self.entitlements_channel.advance_epoch();
        let _ = self.media_channel.advance_epoch();
        let _ = self.availability_channel.advance_epoch();
        let _ = self.translation_channel.advance_epoch();
        let _ = self.clock_channel.advance_epoch();
    }

    pub fn drain_stream_events(&mut self) -> Vec<TimelineEvent> {
        self.timeline_channel.drain_events()
    }

    pub fn drain_rpc_results(&mut self) -> Vec<RpcCompletion<XRpcSlot, XRpcOutput>> {
        self.rpc.drain()
    }

    pub fn drain_entitlements(&mut self) -> Vec<Option<EntitlementSnapshot>> {
        self.entitlements_channel.drain_events()
    }

    pub fn drain_media_updates(&mut self) -> Vec<MediaUpdate> {
        self.media_channel.drain_events()
    }

    pub fn drain_availability_updates(&mut self) -> Vec<LocalTranslationStatus> {
        self.availability_channel.drain_events()
    }

    pub fn drain_translation_updates(&mut self) -> Vec<TranslationUpdate> {
        self.translation_channel.drain_events()
    }

    pub fn drain_relative_clock_ticks(&mut self) -> usize {
        self.clock_channel.drain_events().len()
    }

    pub fn shutdown(&mut self) {
        self.stop_all();
    }
}

impl Drop for XService {
    fn drop(&mut self) {
        self.rpc.cancel_all();
        self.streams.stop_all();
    }
}

fn read_entitlement_snapshot(
    rx: &watch::Receiver<Option<SessionEntitlements>>,
) -> Option<EntitlementSnapshot> {
    rx.borrow().as_ref().map(|state| EntitlementSnapshot {
        revision: state.revision,
        quota: extract_entitlement_quota(state),
    })
}

fn entitlement_allowed(rx: &watch::Receiver<Option<SessionEntitlements>>) -> bool {
    rx.borrow()
        .as_ref()
        .is_none_or(|ent| ent.features.x_feed > 0)
}

const fn is_terminal_kytrix_error(error: &KytrixError) -> bool {
    matches!(
        error,
        KytrixError::NotSignedIn
            | KytrixError::EntitlementRequired
            | KytrixError::AccountChanged
            | KytrixError::Authentication
            | KytrixError::Cancelled
    )
}

const fn is_terminal_close_reason(reason: StreamCloseReason) -> bool {
    matches!(
        reason,
        StreamCloseReason::Authentication
            | StreamCloseReason::EntitlementRequired
            | StreamCloseReason::Cancelled
            | StreamCloseReason::Completed
    )
}

async fn run_entitlements_watch(
    source: Arc<dyn KytrixDataSource>,
    sender: ChannelSender<Option<EntitlementSnapshot>, (), ()>,
    token: CancellationToken,
) {
    let mut rx = source.subscribe_entitlements();
    let mut last = rx
        .borrow_and_update()
        .as_ref()
        .map(|state| EntitlementSnapshot {
            revision: state.revision,
            quota: extract_entitlement_quota(state),
        });
    if last.is_some() && sender.send_event(last).await.is_err() {
        return;
    }
    loop {
        tokio::select! {
            biased;
            () = token.cancelled() => return,
            changed = rx.changed() => {
                if changed.is_err() {
                    return;
                }
                let next = rx.borrow_and_update().as_ref().map(|state| EntitlementSnapshot {
                    revision: state.revision,
                    quota: extract_entitlement_quota(state),
                });
                if next != last {
                    last = next;
                    if sender.send_event(next).await.is_err() {
                        return;
                    }
                }
            }
        }
    }
}

async fn run_availability_watch(
    translator: Arc<dyn LocalTranslationService>,
    sender: ChannelSender<LocalTranslationStatus, (), ()>,
    token: CancellationToken,
) {
    let mut rx = translator.subscribe_status();
    let mut last = *rx.borrow_and_update();
    if sender.send_event(last).await.is_err() {
        return;
    }
    loop {
        tokio::select! {
            biased;
            () = token.cancelled() => return,
            changed = rx.changed() => {
                if changed.is_err() {
                    tokio::select! {
                        biased;
                        () = token.cancelled() => return,
                        () = std::future::pending::<()>() => return,
                    }
                }
                let next = *rx.borrow_and_update();
                if next != last {
                    last = next;
                    if sender.send_event(next).await.is_err() {
                        return;
                    }
                }
            }
        }
    }
}

async fn run_relative_clock_loop(
    mut rx: watch::Receiver<Option<tokio::time::Instant>>,
    sender: ChannelSender<(), (), ()>,
    token: CancellationToken,
) {
    loop {
        let deadline = *rx.borrow_and_update();
        match deadline {
            Some(when) => {
                tokio::select! {
                    biased;
                    () = token.cancelled() => return,
                    changed = rx.changed() => {
                        if changed.is_err() {
                            return;
                        }
                    }
                    () = tokio::time::sleep_until(when) => {
                        let _ = sender.try_send_event(());
                        tokio::select! {
                            biased;
                            () = token.cancelled() => return,
                            changed = rx.changed() => {
                                if changed.is_err() {
                                    return;
                                }
                            }
                        }
                    }
                }
            }
            None => {
                tokio::select! {
                    biased;
                    () = token.cancelled() => return,
                    changed = rx.changed() => {
                        if changed.is_err() {
                            return;
                        }
                    }
                }
            }
        }
    }
}

async fn run_timeline_stream(
    source: Arc<dyn KytrixDataSource>,
    sender: ChannelSender<TimelineEvent, (), ()>,
    token: CancellationToken,
) {
    let mut ent_rx = source.subscribe_entitlements();
    let mut backoff = INITIAL_BACKOFF;

    loop {
        if !entitlement_allowed(&ent_rx) {
            if sender
                .send_event(TimelineEvent::Failed(XFeedError::Service(
                    KytrixError::EntitlementRequired,
                )))
                .await
                .is_err()
            {
                return;
            }
            loop {
                tokio::select! {
                    biased;
                    () = token.cancelled() => return,
                    changed = ent_rx.changed() => {
                        if changed.is_err() {
                            return;
                        }
                        if entitlement_allowed(&ent_rx) {
                            backoff = INITIAL_BACKOFF;
                            break;
                        }
                    }
                }
            }
        }

        if sender.send_event(TimelineEvent::Connecting).await.is_err() {
            return;
        }

        let subscription_result = tokio::select! {
            biased;
            () = token.cancelled() => return,
            result = source.subscribe_x() => result,
        };
        let mut stream = match subscription_result {
            Ok(stream) => stream,
            Err(error) => {
                let terminal = is_terminal_kytrix_error(&error);
                if sender
                    .send_event(TimelineEvent::Failed(XFeedError::Service(error)))
                    .await
                    .is_err()
                    || terminal
                {
                    return;
                }
                if !wait_reconnect_backoff(&mut backoff, &token).await {
                    return;
                }
                continue;
            }
        };

        if sender.send_event(TimelineEvent::Subscribed).await.is_err() {
            return;
        }

        let history_limit = Some(HISTORY_FETCH_LIMIT);
        let history_result = tokio::select! {
            biased;
            () = token.cancelled() => return,
            result = source.fetch_x_posts(None, history_limit) => result,
        };
        match history_result {
            Ok(batch) => {
                if sender
                    .send_event(TimelineEvent::History(batch))
                    .await
                    .is_err()
                {
                    return;
                }
            }
            Err(error) => {
                let terminal = is_terminal_kytrix_error(&error);
                if sender
                    .send_event(TimelineEvent::Failed(XFeedError::Service(error)))
                    .await
                    .is_err()
                    || terminal
                {
                    return;
                }
                if !wait_reconnect_backoff(&mut backoff, &token).await {
                    return;
                }
                continue;
            }
        }

        let mut published_active = false;
        let mut should_reconnect = false;
        match handle_stream_state(stream.state(), &sender, &mut published_active).await {
            StreamStateAction::Continue => {
                if published_active {
                    backoff = INITIAL_BACKOFF;
                }
            }
            StreamStateAction::Reconnect => should_reconnect = true,
            StreamStateAction::Stop => return,
        }

        while !should_reconnect {
            let received = tokio::select! {
                biased;
                () = token.cancelled() => return,
                changed = ent_rx.changed() => {
                    if changed.is_ok() && !entitlement_allowed(&ent_rx) {
                        break;
                    }
                    continue;
                }
                event = stream.recv() => event,
            };
            match received {
                Some(StreamEvent::Item(item)) => {
                    backoff = INITIAL_BACKOFF;
                    if !published_active {
                        published_active = true;
                        if sender.send_event(TimelineEvent::Active).await.is_err() {
                            return;
                        }
                    }
                    if sender.send_event(TimelineEvent::Event(item)).await.is_err() {
                        return;
                    }
                }
                Some(StreamEvent::GapDetected) => {
                    let resync_result = tokio::select! {
                        biased;
                        () = token.cancelled() => return,
                        result = source.fetch_x_posts(None, history_limit) => result,
                    };
                    match resync_result {
                        Ok(batch) => {
                            if sender
                                .send_event(TimelineEvent::History(batch))
                                .await
                                .is_err()
                            {
                                return;
                            }
                        }
                        Err(error) => {
                            let terminal = is_terminal_kytrix_error(&error);
                            if sender
                                .send_event(TimelineEvent::Failed(XFeedError::Service(error)))
                                .await
                                .is_err()
                                || terminal
                            {
                                return;
                            }
                            should_reconnect = true;
                        }
                    }
                }
                Some(StreamEvent::Status(state)) => {
                    match handle_stream_state(state, &sender, &mut published_active).await {
                        StreamStateAction::Continue => {
                            if published_active {
                                backoff = INITIAL_BACKOFF;
                            }
                        }
                        StreamStateAction::Reconnect => should_reconnect = true,
                        StreamStateAction::Stop => return,
                    }
                }
                None => {
                    let reason = match stream.state() {
                        StreamState::Closed(reason) => reason,
                        _ => StreamCloseReason::Disconnected,
                    };
                    let terminal = is_terminal_close_reason(reason);
                    if sender
                        .send_event(TimelineEvent::Failed(XFeedError::StreamClosed(reason)))
                        .await
                        .is_err()
                        || terminal
                    {
                        return;
                    }
                    should_reconnect = true;
                }
            }
        }

        if !entitlement_allowed(&ent_rx) {
            continue;
        }
        if !wait_reconnect_backoff(&mut backoff, &token).await {
            return;
        }
    }
}

async fn wait_reconnect_backoff(backoff: &mut Duration, token: &CancellationToken) -> bool {
    let wait = *backoff;
    *backoff = (*backoff * 2).min(MAX_BACKOFF);
    tokio::select! {
        biased;
        () = token.cancelled() => false,
        () = tokio::time::sleep(wait) => true,
    }
}

enum StreamStateAction {
    Continue,
    Reconnect,
    Stop,
}

async fn handle_stream_state(
    state: StreamState,
    sender: &ChannelSender<TimelineEvent, (), ()>,
    published_active: &mut bool,
) -> StreamStateAction {
    match state {
        StreamState::Connecting | StreamState::Reconnecting { .. } | StreamState::Resyncing => {
            if *published_active {
                *published_active = false;
                if sender.send_event(TimelineEvent::Connecting).await.is_err() {
                    return StreamStateAction::Stop;
                }
            }
            StreamStateAction::Continue
        }
        StreamState::Live => {
            if !*published_active {
                *published_active = true;
                if sender.send_event(TimelineEvent::Active).await.is_err() {
                    return StreamStateAction::Stop;
                }
            }
            StreamStateAction::Continue
        }
        StreamState::Closed(reason) => {
            let terminal = is_terminal_close_reason(reason);
            if sender
                .send_event(TimelineEvent::Failed(XFeedError::StreamClosed(reason)))
                .await
                .is_err()
                || terminal
            {
                StreamStateAction::Stop
            } else {
                StreamStateAction::Reconnect
            }
        }
    }
}

async fn run_media_worker(
    media_store: Arc<dyn MediaStore>,
    runtime: Handle,
    mut commands: mpsc::UnboundedReceiver<MediaCommand>,
    sender: ChannelSender<MediaUpdate, (), ()>,
    token: CancellationToken,
) {
    let mut pending: VecDeque<(SmolStr, bool, MediaTier)> = VecDeque::with_capacity(64);
    let mut queued: AHashMap<SmolStr, MediaTier> = AHashMap::with_capacity(64);
    let mut active_tasks: AHashMap<TaskId, (SmolStr, MediaTier)> =
        AHashMap::with_capacity(MEDIA_CONCURRENCY);
    let mut active_urls: AHashMap<SmolStr, MediaTier> = AHashMap::with_capacity(MEDIA_CONCURRENCY);
    let mut retry_active: AHashMap<SmolStr, (bool, MediaTier)> =
        AHashMap::with_capacity(MEDIA_CONCURRENCY);
    let mut join_set: JoinSet<(SmolStr, Result<DecodedMediaAsset, XMediaError>)> = JoinSet::new();

    loop {
        while active_tasks.len() < MEDIA_CONCURRENCY {
            let Some((url, bypass_cache, tier)) = pending.pop_front() else {
                break;
            };
            queued.remove(&url);
            if active_urls.contains_key(&url) {
                continue;
            }
            let task_url = url.clone();
            let store = Arc::clone(&media_store);
            let rt = runtime.clone();
            let child = token.child_token();
            let handle = join_set.spawn(async move {
                let result = fetch_and_decode_for_tier(
                    store.as_ref(),
                    task_url.as_str(),
                    bypass_cache,
                    tier,
                    &rt,
                    &child,
                )
                .await;
                (task_url, result)
            });
            active_urls.insert(url.clone(), tier);
            active_tasks.insert(handle.id(), (url, tier));
        }

        tokio::select! {
            biased;
            () = token.cancelled() => {
                join_set.abort_all();
                return;
            }
            cmd = commands.recv() => {
                let Some(cmd) = cmd else {
                    join_set.abort_all();
                    return;
                };
                match cmd {
                    MediaCommand::Ensure { url, tier } => {
                        if let Some(&active_tier) = active_urls.get(&url) {
                            if tier > active_tier {
                                let entry = retry_active.entry(url).or_insert((false, tier));
                                if tier > entry.1 {
                                    entry.1 = tier;
                                }
                            }
                            continue;
                        }
                        if let Some(queued_tier) = queued.get_mut(&url) {
                            if tier > *queued_tier {
                                *queued_tier = tier;
                                for item in &mut pending {
                                    if item.0 == url {
                                        item.2 = tier;
                                        break;
                                    }
                                }
                            }
                            continue;
                        }
                        while pending.len() >= MAX_PENDING_MEDIA {
                            if let Some((dropped, _, _)) = pending.pop_front() {
                                queued.remove(&dropped);
                            } else {
                                break;
                            }
                        }
                        queued.insert(url.clone(), tier);
                        if tier == MediaTier::LightboxFull {
                            pending.push_front((url.clone(), false, tier));
                        } else {
                            pending.push_back((url.clone(), false, tier));
                        }
                        if sender.send_event(MediaUpdate::Loading(url)).await.is_err() {
                            join_set.abort_all();
                            return;
                        }
                    }
                    MediaCommand::Retry { url, tier } => {
                        if active_urls.contains_key(&url) {
                            let entry = retry_active.entry(url).or_insert((true, tier));
                            entry.0 = true;
                            if tier > entry.1 {
                                entry.1 = tier;
                            }
                            continue;
                        }
                        if queued.remove(&url).is_some() {
                            pending.retain(|(existing, _, _)| existing != &url);
                        }
                        queued.insert(url.clone(), tier);
                        pending.push_front((url.clone(), true, tier));
                        if sender.send_event(MediaUpdate::Loading(url)).await.is_err() {
                            join_set.abort_all();
                            return;
                        }
                    }
                }
            }
            finished = join_set.join_next_with_id(), if !join_set.is_empty() => {
                let Some(finished) = finished else {
                    continue;
                };
                match finished {
                    Ok((task_id, (url, result))) => {
                        active_tasks.remove(&task_id);
                        active_urls.remove(&url);
                        if let Some((bypass, next_tier)) = retry_active.remove(&url) {
                            if queued.remove(&url).is_some() {
                                pending.retain(|(existing, _, _)| existing != &url);
                            }
                            queued.insert(url.clone(), next_tier);
                            pending.push_front((url.clone(), bypass, next_tier));
                            if sender.send_event(MediaUpdate::Loading(url)).await.is_err() {
                                join_set.abort_all();
                                return;
                            }
                            continue;
                        }
                        match result {
                            Ok(asset) => {
                                let update = MediaUpdate::Ready {
                                    url,
                                    resource_id: asset.resource_id,
                                    image: asset.image,
                                    tier: asset.tier,
                                };
                                if sender.send_event(update).await.is_err() {
                                    join_set.abort_all();
                                    return;
                                }
                            }
                            Err(XMediaError::Cancelled) => {}
                            Err(_) => {
                                if sender.send_event(MediaUpdate::Failed(url)).await.is_err() {
                                    join_set.abort_all();
                                    return;
                                }
                            }
                        }
                    }
                    Err(join_error) => {
                        let task_id = join_error.id();
                        if let Some((url, prev_tier)) = active_tasks.remove(&task_id) {
                            active_urls.remove(&url);
                            if let Some((bypass, next_tier)) = retry_active.remove(&url) {
                                if !queued.contains_key(&url) {
                                    queued.insert(url.clone(), next_tier);
                                    pending.push_front((url.clone(), bypass, next_tier));
                                }
                                let _ = sender.send_event(MediaUpdate::Loading(url)).await;
                            } else {
                                let _ = prev_tier;
                                let _ = sender.send_event(MediaUpdate::Failed(url)).await;
                            }
                        }
                    }
                }
            }
        }
    }
}

async fn run_translation_worker(
    translator: Arc<dyn LocalTranslationService>,
    mut rx: mpsc::UnboundedReceiver<TranslationRequest>,
    sender: ChannelSender<TranslationUpdate, (), ()>,
    token: CancellationToken,
) {
    let mut manual_queue: VecDeque<TranslationRequest> = VecDeque::new();
    let mut auto_queue: VecDeque<TranslationRequest> =
        VecDeque::with_capacity(TRANSLATION_AUTO_QUEUE_CAP);
    let mut dropped: Vec<(u64, SmolStr)> = Vec::new();

    loop {
        if manual_queue.is_empty() && auto_queue.is_empty() {
            let first = tokio::select! {
                biased;
                () = token.cancelled() => return,
                msg = rx.recv() => msg,
            };
            let Some(req) = first else {
                return;
            };
            enqueue_translation_request(&mut manual_queue, &mut auto_queue, req, &mut dropped);
            while let Ok(more) = rx.try_recv() {
                enqueue_translation_request(&mut manual_queue, &mut auto_queue, more, &mut dropped);
            }
            for (tweet_id, target_lang) in dropped.drain(..) {
                if sender
                    .send_event(TranslationUpdate::Dropped {
                        tweet_id,
                        target_lang,
                    })
                    .await
                    .is_err()
                {
                    return;
                }
            }
        }

        let Some(batch) = pop_translation_batch(&mut manual_queue, &mut auto_queue) else {
            continue;
        };
        let target_lang = batch[0].target_lang.clone();
        let mut items: Vec<(SmolStr, String)> = Vec::with_capacity(batch.len() * 2);

        for req in &batch {
            if sender
                .send_event(TranslationUpdate::Started {
                    tweet_id: req.tweet_id,
                    target_lang: req.target_lang.clone(),
                })
                .await
                .is_err()
            {
                return;
            }
            if !req.main_text.trim().is_empty() {
                items.push((format_smolstr!("{}:m", req.tweet_id), req.main_text.clone()));
            }
            if let Some(quote) = req.quote_text.as_ref()
                && !quote.trim().is_empty()
            {
                items.push((format_smolstr!("{}:q", req.tweet_id), quote.clone()));
            }
        }

        if items.is_empty() {
            for req in batch {
                if sender
                    .send_event(TranslationUpdate::Ready {
                        tweet_id: req.tweet_id,
                        target_lang: req.target_lang,
                        main: SmolStr::new_static(""),
                        quote: req.quote_text.map(|_| SmolStr::new_static("")),
                    })
                    .await
                    .is_err()
                {
                    return;
                }
            }
            continue;
        }

        let translate_fut = translator.translate_batch(target_lang.as_str(), items);
        let result = tokio::select! {
            biased;
            () = token.cancelled() => return,
            timed = tokio::time::timeout(TRANSLATION_TIMEOUT, translate_fut) => timed,
        };

        while let Ok(more) = rx.try_recv() {
            enqueue_translation_request(&mut manual_queue, &mut auto_queue, more, &mut dropped);
        }
        for (tweet_id, target_lang) in dropped.drain(..) {
            if sender
                .send_event(TranslationUpdate::Dropped {
                    tweet_id,
                    target_lang,
                })
                .await
                .is_err()
            {
                return;
            }
        }

        match result {
            Ok(Ok(pairs)) => {
                let mut translated_map: AHashMap<SmolStr, SmolStr> =
                    AHashMap::with_capacity(pairs.len());
                for (k, v) in pairs {
                    translated_map.insert(k, SmolStr::new(v));
                }
                for req in batch {
                    let main_key = format_smolstr!("{}:m", req.tweet_id);
                    let quote_key = format_smolstr!("{}:q", req.tweet_id);
                    let main_out = if req.main_text.trim().is_empty() {
                        Some(SmolStr::new_static(""))
                    } else {
                        translated_map.remove(&main_key)
                    };
                    let quote_out = match req.quote_text {
                        None => None,
                        Some(ref q) if q.trim().is_empty() => Some(SmolStr::new_static("")),
                        Some(_) => translated_map.remove(&quote_key),
                    };
                    let update = match main_out {
                        Some(main) => TranslationUpdate::Ready {
                            tweet_id: req.tweet_id,
                            target_lang: req.target_lang,
                            main,
                            quote: quote_out,
                        },
                        None => TranslationUpdate::Failed {
                            tweet_id: req.tweet_id,
                            target_lang: req.target_lang,
                            reason: SmolStr::new_static("missing translation"),
                        },
                    };
                    if sender.send_event(update).await.is_err() {
                        return;
                    }
                }
            }
            Ok(Err(reason)) => {
                for req in batch {
                    if sender
                        .send_event(TranslationUpdate::Failed {
                            tweet_id: req.tweet_id,
                            target_lang: req.target_lang,
                            reason: reason.clone(),
                        })
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
            }
            Err(_) => {
                for req in batch {
                    if sender
                        .send_event(TranslationUpdate::Failed {
                            tweet_id: req.tweet_id,
                            target_lang: req.target_lang,
                            reason: SmolStr::new_static("timeout"),
                        })
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
            }
        }
    }
}

fn enqueue_translation_request(
    manual_queue: &mut VecDeque<TranslationRequest>,
    auto_queue: &mut VecDeque<TranslationRequest>,
    req: TranslationRequest,
    dropped: &mut Vec<(u64, SmolStr)>,
) {
    if req.manual {
        auto_queue
            .retain(|item| !(item.tweet_id == req.tweet_id && item.target_lang == req.target_lang));
        if manual_queue
            .iter()
            .any(|item| item.tweet_id == req.tweet_id && item.target_lang == req.target_lang)
        {
            return;
        }
        manual_queue.push_back(req);
        return;
    }

    if manual_queue
        .iter()
        .any(|item| item.tweet_id == req.tweet_id && item.target_lang == req.target_lang)
        || auto_queue
            .iter()
            .any(|item| item.tweet_id == req.tweet_id && item.target_lang == req.target_lang)
    {
        return;
    }
    while auto_queue.len() >= TRANSLATION_AUTO_QUEUE_CAP {
        if let Some(evicted) = auto_queue.pop_front() {
            dropped.push((evicted.tweet_id, evicted.target_lang));
        }
    }
    auto_queue.push_back(req);
}

fn pop_translation_batch(
    manual_queue: &mut VecDeque<TranslationRequest>,
    auto_queue: &mut VecDeque<TranslationRequest>,
) -> Option<Vec<TranslationRequest>> {
    let source_queue = if !manual_queue.is_empty() {
        manual_queue
    } else if !auto_queue.is_empty() {
        auto_queue
    } else {
        return None;
    };

    let first = source_queue.pop_front()?;
    let target_lang = first.target_lang.clone();
    let mut batch = Vec::with_capacity(TRANSLATION_BATCH_SIZE);
    batch.push(first);

    while batch.len() < TRANSLATION_BATCH_SIZE {
        let Some(next) = source_queue.front() else {
            break;
        };
        if next.target_lang != target_lang {
            break;
        }
        if let Some(item) = source_queue.pop_front() {
            batch.push(item);
        }
    }
    Some(batch)
}

use std::{pin::Pin, sync::Arc, time::Duration};

use data_core::{
    download::{LocalTranslationService, LocalTranslationStatus, LocalTranslator},
    error::LocalizedError,
    stream::{DataStream, StreamCloseReason, StreamEvent, StreamState},
};
use i18n::locale::Locale;
use kytrix_model::{
    domains::{XFeedEvent, XPost, XPostsBatch, XSelection, XUserProfile, parse_x_handle_or_url},
    error::{KytrixError, MutationOutcome},
    ports::KytrixDataSource,
    session::SessionEntitlements,
};
use smol_str::SmolStr;
use tokio::{runtime::Handle, sync::mpsc, time::Sleep};
use tokio_util::sync::CancellationToken;
use ui::runtime::types::Dispatcher;
use widget::{
    async_bridge::StreamScope,
    services::LanguageState,
    status::{FailureSpec, LocalizedText},
};

use crate::translation::TranslationBatchRequest;

pub const INITIAL_POSTS_LIMIT: u16 = 100;
pub const LIVE_COALESCE_WINDOW: Duration = Duration::from_millis(20);
pub const TRANSLATION_BATCH_TIMEOUT: Duration = Duration::from_secs(20);
const CHANNEL_CAPACITY: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StreamSlot {
    Entitlements,
    XStream,
    Selections,
    Backfill,
    ResolveHandle,
    Mutation,
    TranslationStatus,
    TranslationBatch,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum XFeedError {
    EntitlementRequired,
    Unavailable,
    Service(KytrixError),
    StreamClosed(StreamCloseReason),
}

impl XFeedError {
    pub const fn code(&self) -> &'static str {
        match self {
            Self::EntitlementRequired => "entitlement_required",
            Self::Unavailable => "unavailable",
            Self::Service(_) => "service",
            Self::StreamClosed(_) => "stream_closed",
        }
    }

    pub fn to_failure_spec(&self, lang: &LanguageState) -> FailureSpec {
        match self {
            Self::EntitlementRequired => {
                let mut spec = FailureSpec::new(
                    self.code(),
                    LocalizedText::key("error.kytrix.entitlement_required"),
                );
                spec.retry_label = Some(LocalizedText::key("widget.x_feed.upgrade_plans"));
                spec
            }
            Self::Unavailable => FailureSpec::new(
                self.code(),
                LocalizedText::key("widget.x_feed.stream_unavailable"),
            ),
            Self::Service(err) => {
                if matches!(err, KytrixError::EntitlementRequired) {
                    let mut spec = FailureSpec::new(
                        "entitlement_required",
                        LocalizedText::key("error.kytrix.entitlement_required"),
                    );
                    spec.retry_label = Some(LocalizedText::key("widget.x_feed.upgrade_plans"));
                    spec
                } else {
                    FailureSpec::new(
                        self.code(),
                        LocalizedText::Literal(lang.translate().text(err.i18n_key())),
                    )
                }
            }
            Self::StreamClosed(reason) => FailureSpec::new(
                self.code(),
                LocalizedText::Literal(lang.translate().text(reason.i18n_key())),
            ),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum XFeedStreamMessage {
    Connecting,
    Active,
    SelectionsLoaded(Result<Vec<XSelection>, KytrixError>),
    BackfillLoaded {
        x_user_id: Option<u64>,
        result: Result<XPostsBatch, KytrixError>,
    },
    LiveBatch {
        posts: Vec<XPost>,
        profiles: Vec<XUserProfile>,
    },
    ProfileUpdated(XUserProfile),
    Failed(XFeedError),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum XSelectionMutationKind {
    Add(u64),
    Remove(u64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct XSelectionMutationResult {
    pub kind: XSelectionMutationKind,
    pub outcome: MutationOutcome<Vec<XSelection>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct XHandleResolveResult {
    pub request_id: u64,
    pub query: SmolStr,
    pub result: Result<XUserProfile, KytrixError>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TranslationBatchCompletion {
    pub generation: u64,
    pub target_locale: Locale,
    pub post_ids: Vec<u64>,
    pub result: Result<Vec<(SmolStr, String)>, SmolStr>,
}

pub struct XFeedService {
    scope: StreamScope<StreamSlot>,
    dispatcher: Dispatcher,
    entitlements_tx: mpsc::Sender<Option<SessionEntitlements>>,
    entitlements_rx: mpsc::Receiver<Option<SessionEntitlements>>,
    stream_tx: mpsc::Sender<XFeedStreamMessage>,
    stream_rx: mpsc::Receiver<XFeedStreamMessage>,
    resolve_tx: mpsc::Sender<XHandleResolveResult>,
    resolve_rx: mpsc::Receiver<XHandleResolveResult>,
    mutation_tx: mpsc::Sender<XSelectionMutationResult>,
    mutation_rx: mpsc::Receiver<XSelectionMutationResult>,
    translation_status_tx: mpsc::Sender<LocalTranslationStatus>,
    translation_status_rx: mpsc::Receiver<LocalTranslationStatus>,
    translation_batch_tx: mpsc::Sender<TranslationBatchCompletion>,
    translation_batch_rx: mpsc::Receiver<TranslationBatchCompletion>,
    active_batch_cancel: Option<CancellationToken>,
    active_batch_generation: Option<u64>,
    next_resolve_id: u64,
    x_stream_running: bool,
    entitlements_running: bool,
    translation_status_running: bool,
    mutation_in_flight: bool,
}

impl XFeedService {
    pub fn new(runtime: Handle, dispatcher: Dispatcher) -> Self {
        let (entitlements_tx, entitlements_rx) = mpsc::channel(CHANNEL_CAPACITY);
        let (stream_tx, stream_rx) = mpsc::channel(CHANNEL_CAPACITY);
        let (resolve_tx, resolve_rx) = mpsc::channel(CHANNEL_CAPACITY);
        let (mutation_tx, mutation_rx) = mpsc::channel(CHANNEL_CAPACITY);
        let (translation_status_tx, translation_status_rx) = mpsc::channel(CHANNEL_CAPACITY);
        let (translation_batch_tx, translation_batch_rx) = mpsc::channel(CHANNEL_CAPACITY);
        Self {
            scope: StreamScope::new(runtime),
            dispatcher,
            entitlements_tx,
            entitlements_rx,
            stream_tx,
            stream_rx,
            resolve_tx,
            resolve_rx,
            mutation_tx,
            mutation_rx,
            translation_status_tx,
            translation_status_rx,
            translation_batch_tx,
            translation_batch_rx,
            active_batch_cancel: None,
            active_batch_generation: None,
            next_resolve_id: 1,
            x_stream_running: false,
            entitlements_running: false,
            translation_status_running: false,
            mutation_in_flight: false,
        }
    }

    pub const fn is_x_stream_running(&self) -> bool {
        self.x_stream_running
    }

    pub const fn is_entitlements_running(&self) -> bool {
        self.entitlements_running
    }

    pub const fn is_translation_status_running(&self) -> bool {
        self.translation_status_running
    }

    pub const fn is_mutation_in_flight(&self) -> bool {
        self.mutation_in_flight
    }

    pub fn is_translation_batch_in_flight(&self) -> bool {
        self.active_batch_cancel
            .as_ref()
            .is_some_and(|token| !token.is_cancelled())
    }

    pub const fn active_translation_generation(&self) -> Option<u64> {
        self.active_batch_generation
    }

    pub fn start_entitlements(&mut self, source: Arc<dyn KytrixDataSource>) {
        self.entitlements_running = true;
        let tx = self.entitlements_tx.clone();
        let disp = self.dispatcher.clone();
        self.scope
            .start_or_replace(StreamSlot::Entitlements, move |_epoch, cancel| async move {
                let mut rx = source.subscribe_entitlements();
                let initial = rx.borrow_and_update().clone();
                if tx.send(initial).await.is_err() {
                    return;
                }
                disp.wake();
                loop {
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => break,
                        changed = rx.changed() => {
                            if changed.is_err() {
                                break;
                            }
                            let next = rx.borrow_and_update().clone();
                            if tx.send(next).await.is_err() {
                                break;
                            }
                            disp.wake();
                        }
                    }
                }
            });
    }

    pub fn stop_entitlements(&mut self) {
        self.scope.stop(&StreamSlot::Entitlements);
        self.entitlements_running = false;
    }

    pub fn fetch_selections(&mut self, source: Arc<dyn KytrixDataSource>) {
        let tx = self.stream_tx.clone();
        let disp = self.dispatcher.clone();
        self.scope
            .start_or_replace(StreamSlot::Selections, move |_epoch, cancel| async move {
                let res = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return,
                    r = source.x_selections() => r,
                };
                if cancel.is_cancelled() {
                    return;
                }
                if tx
                    .send(XFeedStreamMessage::SelectionsLoaded(res))
                    .await
                    .is_ok()
                {
                    disp.wake();
                }
            });
    }

    pub fn fetch_backfill(
        &mut self,
        source: Arc<dyn KytrixDataSource>,
        x_user_id: Option<u64>,
        limit: Option<u16>,
    ) {
        let tx = self.stream_tx.clone();
        let disp = self.dispatcher.clone();
        let eff_limit = Some(limit.unwrap_or(INITIAL_POSTS_LIMIT));
        self.scope
            .start_or_replace(StreamSlot::Backfill, move |_epoch, cancel| async move {
                let res = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return,
                    r = source.fetch_x_posts(x_user_id, eff_limit) => r,
                };
                if cancel.is_cancelled() {
                    return;
                }
                let marked = res.map(mark_batch_backfill);
                if tx
                    .send(XFeedStreamMessage::BackfillLoaded {
                        x_user_id,
                        result: marked,
                    })
                    .await
                    .is_ok()
                {
                    disp.wake();
                }
            });
    }

    pub fn start_x_stream(&mut self, source: Arc<dyn KytrixDataSource>) {
        self.x_stream_running = true;
        let tx = self.stream_tx.clone();
        let disp = self.dispatcher.clone();
        self.scope
            .start_or_replace(StreamSlot::XStream, move |_epoch, cancel| async move {
                if tx.send(XFeedStreamMessage::Connecting).await.is_err() {
                    return;
                }
                disp.wake();

                let stream_res = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return,
                    res = source.subscribe_x() => res,
                };
                let stream = match stream_res {
                    Ok(stream) => stream,
                    Err(err) => {
                        let mapped = match err {
                            KytrixError::EntitlementRequired => XFeedError::EntitlementRequired,
                            other => XFeedError::Service(other),
                        };
                        let _ = tx.send(XFeedStreamMessage::Failed(mapped)).await;
                        disp.wake();
                        return;
                    }
                };
                if tx.send(XFeedStreamMessage::Active).await.is_err() {
                    return;
                }
                disp.wake();

                let initial_backfill = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return,
                    r = source.fetch_x_posts(None, Some(INITIAL_POSTS_LIMIT)) => r,
                };
                if !cancel.is_cancelled() {
                    let marked = initial_backfill.map(mark_batch_backfill);
                    if tx
                        .send(XFeedStreamMessage::BackfillLoaded {
                            x_user_id: None,
                            result: marked,
                        })
                        .await
                        .is_err()
                    {
                        return;
                    }
                    disp.wake();
                }

                pump_x_stream(stream, source, tx, disp, cancel).await;
            });
    }

    pub fn stop_x_stream(&mut self) {
        self.scope.stop(&StreamSlot::XStream);
        self.x_stream_running = false;
        let _ = drain_channel(&mut self.stream_rx);
    }

    pub fn resolve_handle(
        &mut self,
        source: Arc<dyn KytrixDataSource>,
        raw_input: SmolStr,
    ) -> Result<u64, KytrixError> {
        let canonical = parse_x_handle_or_url(raw_input.as_str())?;
        let request_id = self.next_resolve_id;
        self.next_resolve_id = self.next_resolve_id.wrapping_add(1).max(1);
        let tx = self.resolve_tx.clone();
        let disp = self.dispatcher.clone();
        self.scope.start_or_replace(
            StreamSlot::ResolveHandle,
            move |_epoch, cancel| async move {
                let res = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return,
                    r = source.resolve_x_handle(canonical.clone()) => r,
                };
                if cancel.is_cancelled() {
                    return;
                }
                if tx
                    .send(XHandleResolveResult {
                        request_id,
                        query: canonical,
                        result: res,
                    })
                    .await
                    .is_ok()
                {
                    disp.wake();
                }
            },
        );
        Ok(request_id)
    }

    pub fn cancel_resolve(&mut self) {
        self.scope.stop(&StreamSlot::ResolveHandle);
    }

    pub fn add_selection(&mut self, source: Arc<dyn KytrixDataSource>, x_user_id: u64) {
        self.run_selection_mutation(source, XSelectionMutationKind::Add(x_user_id));
    }

    pub fn remove_selection(&mut self, source: Arc<dyn KytrixDataSource>, x_user_id: u64) {
        self.run_selection_mutation(source, XSelectionMutationKind::Remove(x_user_id));
    }

    fn run_selection_mutation(
        &mut self,
        source: Arc<dyn KytrixDataSource>,
        kind: XSelectionMutationKind,
    ) {
        self.mutation_in_flight = true;
        let mut_tx = self.mutation_tx.clone();
        let stream_tx = self.stream_tx.clone();
        let disp = self.dispatcher.clone();
        self.scope
            .start_or_replace(StreamSlot::Mutation, move |_epoch, cancel| async move {
                let outcome = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return,
                    res = async {
                        match kind {
                            XSelectionMutationKind::Add(uid) => source.add_x_selection(uid).await,
                            XSelectionMutationKind::Remove(uid) => source.remove_x_selection(uid).await,
                        }
                    } => res,
                };
                if cancel.is_cancelled() {
                    return;
                }
                let needs_resync = matches!(outcome, MutationOutcome::Unknown(_));
                if mut_tx
                    .send(XSelectionMutationResult { kind, outcome })
                    .await
                    .is_ok()
                {
                    disp.wake();
                }
                if needs_resync {
                    let resync = tokio::select! {
                        biased;
                        _ = cancel.cancelled() => return,
                        r = source.x_selections() => r,
                    };
                    if !cancel.is_cancelled()
                        && stream_tx
                            .send(XFeedStreamMessage::SelectionsLoaded(resync))
                            .await
                            .is_ok()
                    {
                        disp.wake();
                    }
                }
            });
    }

    pub fn start_translation_status(&mut self, service: Arc<dyn LocalTranslationService>) {
        self.translation_status_running = true;
        let tx = self.translation_status_tx.clone();
        let disp = self.dispatcher.clone();
        self.scope.start_or_replace(
            StreamSlot::TranslationStatus,
            move |_epoch, cancel| async move {
                let mut rx = service.subscribe_status();
                let initial = *rx.borrow_and_update();
                if tx.send(initial).await.is_err() {
                    return;
                }
                disp.wake();
                loop {
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => break,
                        changed = rx.changed() => {
                            if changed.is_err() {
                                break;
                            }
                            let next = *rx.borrow_and_update();
                            if tx.send(next).await.is_err() {
                                break;
                            }
                            disp.wake();
                        }
                    }
                }
            },
        );
    }

    pub fn stop_translation_status(&mut self) {
        self.scope.stop(&StreamSlot::TranslationStatus);
        self.translation_status_running = false;
    }

    pub fn start_translation_batch(
        &mut self,
        translator: Arc<dyn LocalTranslator>,
        request: TranslationBatchRequest,
    ) {
        self.cancel_translation_batch();
        let batch_token = CancellationToken::new();
        let batch_token_clone = batch_token.clone();
        self.active_batch_cancel = Some(batch_token);
        self.active_batch_generation = Some(request.generation);
        let tx = self.translation_batch_tx.clone();
        let disp = self.dispatcher.clone();
        let target_language = match request.target_locale {
            Locale::En => "en",
            Locale::ZhCn => "zh",
        };

        self.scope.start_or_replace(
            StreamSlot::TranslationBatch,
            move |_epoch, slot_cancel| async move {
                let result = tokio::select! {
                    biased;
                    _ = slot_cancel.cancelled() => return,
                    _ = batch_token_clone.cancelled() => return,
                    timed = tokio::time::timeout(
                        TRANSLATION_BATCH_TIMEOUT,
                        translator.translate_batch(target_language, request.payload),
                    ) => {
                        match timed {
                            Ok(res) => res,
                            Err(_) => Err(SmolStr::new_static("translation timed out")),
                        }
                    }
                };
                if slot_cancel.is_cancelled() || batch_token_clone.is_cancelled() {
                    return;
                }
                if tx
                    .send(TranslationBatchCompletion {
                        generation: request.generation,
                        target_locale: request.target_locale,
                        post_ids: request.post_ids,
                        result,
                    })
                    .await
                    .is_ok()
                {
                    disp.wake();
                }
            },
        );
    }

    pub fn cancel_translation_batch(&mut self) {
        if let Some(token) = self.active_batch_cancel.take() {
            token.cancel();
        }
        self.active_batch_generation = None;
        self.scope.stop(&StreamSlot::TranslationBatch);
    }

    pub fn stop_all(&mut self) {
        self.cancel_translation_batch();
        self.scope.stop_all();
        self.x_stream_running = false;
        self.entitlements_running = false;
        self.translation_status_running = false;
        self.mutation_in_flight = false;
        let _ = drain_channel(&mut self.entitlements_rx);
        let _ = drain_channel(&mut self.stream_rx);
        let _ = drain_channel(&mut self.resolve_rx);
        let _ = drain_channel(&mut self.mutation_rx);
        let _ = drain_channel(&mut self.translation_status_rx);
        let _ = drain_channel(&mut self.translation_batch_rx);
    }

    pub fn drain_entitlements(&mut self) -> Vec<Option<SessionEntitlements>> {
        drain_channel(&mut self.entitlements_rx)
    }

    pub fn drain_stream(&mut self) -> Vec<XFeedStreamMessage> {
        drain_channel(&mut self.stream_rx)
    }

    pub fn drain_resolve(&mut self) -> Vec<XHandleResolveResult> {
        drain_channel(&mut self.resolve_rx)
    }

    pub fn drain_mutations(&mut self) -> Vec<XSelectionMutationResult> {
        let items = drain_channel(&mut self.mutation_rx);
        if !items.is_empty() {
            self.mutation_in_flight = false;
        }
        items
    }

    pub fn drain_translation_status(&mut self) -> Vec<LocalTranslationStatus> {
        drain_channel(&mut self.translation_status_rx)
    }

    pub fn drain_translation_batches(&mut self) -> Vec<TranslationBatchCompletion> {
        let items = drain_channel(&mut self.translation_batch_rx);
        if let Some(last) = items.last()
            && self.active_batch_generation == Some(last.generation)
        {
            self.active_batch_cancel = None;
            self.active_batch_generation = None;
        }
        items
    }
}

fn mark_batch_backfill(mut batch: XPostsBatch) -> XPostsBatch {
    for post in &mut batch.posts {
        post.is_backfill = true;
    }
    batch
}

fn drain_channel<T>(rx: &mut mpsc::Receiver<T>) -> Vec<T> {
    let mut out = Vec::new();
    while let Ok(item) = rx.try_recv() {
        out.push(item);
    }
    out
}

async fn pump_x_stream(
    mut stream: DataStream<XFeedEvent>,
    source: Arc<dyn KytrixDataSource>,
    tx: mpsc::Sender<XFeedStreamMessage>,
    disp: Dispatcher,
    cancel: CancellationToken,
) {
    let mut pending_posts: Vec<XPost> = Vec::new();
    let mut pending_profiles: Vec<XUserProfile> = Vec::new();
    let mut flush_timer: Option<Pin<Box<Sleep>>> = None;
    let mut saw_disconnect = false;

    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => break,
            _ = async {
                if let Some(timer) = flush_timer.as_mut() {
                    timer.as_mut().await;
                }
            }, if flush_timer.is_some() => {
                flush_timer = None;
                if !pending_posts.is_empty() {
                    let posts = std::mem::take(&mut pending_posts);
                    let profiles = std::mem::take(&mut pending_profiles);
                    if tx.send(XFeedStreamMessage::LiveBatch { posts, profiles }).await.is_err() {
                        break;
                    }
                    disp.wake();
                }
            }
            next = stream.recv() => {
                match next {
                    Some(StreamEvent::Item(XFeedEvent::Post { post, profiles })) => {
                        pending_posts.push(post);
                        pending_profiles.extend(profiles);
                        if flush_timer.is_none() {
                            flush_timer = Some(Box::pin(tokio::time::sleep(LIVE_COALESCE_WINDOW)));
                        }
                    }
                    Some(StreamEvent::Item(XFeedEvent::Profile(profile))) => {
                        if tx.send(XFeedStreamMessage::ProfileUpdated(profile)).await.is_err() {
                            break;
                        }
                        disp.wake();
                    }
                    Some(StreamEvent::GapDetected) => {
                        let res = tokio::select! {
                            biased;
                            _ = cancel.cancelled() => break,
                            r = source.fetch_x_posts(None, Some(INITIAL_POSTS_LIMIT)) => r,
                        };
                        let marked = res.map(mark_batch_backfill);
                        if tx
                            .send(XFeedStreamMessage::BackfillLoaded {
                                x_user_id: None,
                                result: marked,
                            })
                            .await
                            .is_err()
                        {
                            break;
                        }
                        disp.wake();
                    }
                    Some(StreamEvent::Status(StreamState::Live)) => {
                        if tx.send(XFeedStreamMessage::Active).await.is_err() {
                            break;
                        }
                        disp.wake();
                        if saw_disconnect {
                            saw_disconnect = false;
                            let res = tokio::select! {
                                biased;
                                _ = cancel.cancelled() => break,
                                r = source.fetch_x_posts(None, Some(INITIAL_POSTS_LIMIT)) => r,
                            };
                            let marked = res.map(mark_batch_backfill);
                            if tx
                                .send(XFeedStreamMessage::BackfillLoaded {
                                    x_user_id: None,
                                    result: marked,
                                })
                                .await
                                .is_err()
                            {
                                break;
                            }
                            disp.wake();
                        }
                    }
                    Some(StreamEvent::Status(
                        StreamState::Connecting
                        | StreamState::Reconnecting { .. }
                        | StreamState::Resyncing,
                    )) => {
                        saw_disconnect = true;
                        if tx.send(XFeedStreamMessage::Connecting).await.is_err() {
                            break;
                        }
                        disp.wake();
                    }
                    Some(StreamEvent::Status(StreamState::Closed(reason))) => {
                        if !pending_posts.is_empty() {
                            let posts = std::mem::take(&mut pending_posts);
                            let profiles = std::mem::take(&mut pending_profiles);
                            let _ = tx.send(XFeedStreamMessage::LiveBatch { posts, profiles }).await;
                        }
                        let _ = tx
                            .send(XFeedStreamMessage::Failed(XFeedError::StreamClosed(reason)))
                            .await;
                        disp.wake();
                        break;
                    }
                    None => {
                        if !pending_posts.is_empty() {
                            let posts = std::mem::take(&mut pending_posts);
                            let profiles = std::mem::take(&mut pending_profiles);
                            let _ = tx.send(XFeedStreamMessage::LiveBatch { posts, profiles }).await;
                        }
                        let _ = tx
                            .send(XFeedStreamMessage::Failed(XFeedError::Unavailable))
                            .await;
                        disp.wake();
                        break;
                    }
                }
            }
        }
    }
}

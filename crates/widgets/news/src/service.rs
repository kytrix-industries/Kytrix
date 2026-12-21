use std::{pin::Pin, sync::Arc, time::Duration};

use data_core::{
    download::{LocalTranslationService, LocalTranslationStatus, LocalTranslator},
    error::LocalizedError,
    stream::{DataStream, StreamCloseReason, StreamEvent, StreamState},
};
use i18n::locale::Locale;
use kytrix_model::{
    domains::{NewsEvent, NewsItem},
    error::KytrixError,
    ports::KytrixDataSource,
    session::SessionEntitlements,
};
use smol_str::SmolStr;
use tokio::{runtime::Handle, sync::mpsc, time::Sleep};
use tokio_util::sync::CancellationToken;
use widget::{
    async_bridge::StreamScope,
    services::LanguageState,
    status::{FailureSpec, LocalizedText},
};

use crate::translation::TranslationBatchRequest;

pub const LIVE_COALESCE_WINDOW: Duration = Duration::from_millis(20);
pub const TRANSLATION_BATCH_TIMEOUT: Duration = Duration::from_secs(20);
const CHANNEL_CAPACITY: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StreamSlot {
    Entitlements,
    News,
    TranslationStatus,
    TranslationBatch,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NewsError {
    EntitlementRequired,
    Unavailable,
    Service(KytrixError),
    StreamClosed(StreamCloseReason),
}

impl NewsError {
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
                spec.retry_label = Some(LocalizedText::key("widget.news.view_plans"));
                spec
            }
            Self::Unavailable => FailureSpec::new(
                self.code(),
                LocalizedText::key("error.kytrix.upstream_unavailable"),
            ),
            Self::Service(err) => {
                if matches!(err, KytrixError::EntitlementRequired) {
                    let mut spec = FailureSpec::new(
                        "entitlement_required",
                        LocalizedText::key("error.kytrix.entitlement_required"),
                    );
                    spec.retry_label = Some(LocalizedText::key("widget.news.view_plans"));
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

#[derive(Clone, Debug, PartialEq)]
pub enum NewsStreamMessage {
    Connecting,
    Active,
    Snapshot(Vec<NewsItem>),
    LiveBatch(Vec<NewsItem>),
    Failed(NewsError),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TranslationBatchCompletion {
    pub generation: u64,
    pub target_locale: Locale,
    pub wire_ids: Vec<SmolStr>,
    pub result: Result<Vec<(SmolStr, String)>, SmolStr>,
}

pub struct NewsService {
    scope: StreamScope<StreamSlot>,
    entitlements_tx: mpsc::Sender<Option<SessionEntitlements>>,
    entitlements_rx: mpsc::Receiver<Option<SessionEntitlements>>,
    stream_tx: mpsc::Sender<NewsStreamMessage>,
    stream_rx: mpsc::Receiver<NewsStreamMessage>,
    translation_status_tx: mpsc::Sender<LocalTranslationStatus>,
    translation_status_rx: mpsc::Receiver<LocalTranslationStatus>,
    translation_batch_tx: mpsc::Sender<TranslationBatchCompletion>,
    translation_batch_rx: mpsc::Receiver<TranslationBatchCompletion>,
    active_batch_cancel: Option<CancellationToken>,
    active_batch_generation: Option<u64>,
    news_running: bool,
    entitlements_running: bool,
    translation_status_running: bool,
}

impl NewsService {
    pub fn new(runtime: Handle) -> Self {
        let (entitlements_tx, entitlements_rx) = mpsc::channel(CHANNEL_CAPACITY);
        let (stream_tx, stream_rx) = mpsc::channel(CHANNEL_CAPACITY);
        let (translation_status_tx, translation_status_rx) = mpsc::channel(CHANNEL_CAPACITY);
        let (translation_batch_tx, translation_batch_rx) = mpsc::channel(CHANNEL_CAPACITY);
        Self {
            scope: StreamScope::new(runtime),
            entitlements_tx,
            entitlements_rx,
            stream_tx,
            stream_rx,
            translation_status_tx,
            translation_status_rx,
            translation_batch_tx,
            translation_batch_rx,
            active_batch_cancel: None,
            active_batch_generation: None,
            news_running: false,
            entitlements_running: false,
            translation_status_running: false,
        }
    }

    pub fn is_news_running(&self) -> bool {
        self.news_running
    }

    pub fn is_entitlements_running(&self) -> bool {
        self.entitlements_running
    }

    pub fn is_translation_status_running(&self) -> bool {
        self.translation_status_running
    }

    pub fn is_translation_batch_in_flight(&self) -> bool {
        self.active_batch_cancel
            .as_ref()
            .is_some_and(|token| !token.is_cancelled())
    }

    pub fn active_translation_generation(&self) -> Option<u64> {
        self.active_batch_generation
    }

    pub fn start_entitlements(&mut self, source: Arc<dyn KytrixDataSource>) {
        self.entitlements_running = true;
        let tx = self.entitlements_tx.clone();
        self.scope
            .start_or_replace(StreamSlot::Entitlements, move |_epoch, cancel| async move {
                let mut rx = source.subscribe_entitlements();
                let initial = rx.borrow_and_update().clone();
                if tx.send(initial).await.is_err() {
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
                            let next = rx.borrow_and_update().clone();
                            if tx.send(next).await.is_err() {
                                break;
                            }
                        }
                    }
                }
            });
    }

    pub fn stop_entitlements(&mut self) {
        self.scope.stop(&StreamSlot::Entitlements);
        self.entitlements_running = false;
    }

    pub fn start_news(&mut self, source: Arc<dyn KytrixDataSource>) {
        self.news_running = true;
        let tx = self.stream_tx.clone();
        self.scope
            .start_or_replace(StreamSlot::News, move |_epoch, cancel| async move {
                if tx.send(NewsStreamMessage::Connecting).await.is_err() {
                    return;
                }
                let stream = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return,
                    res = source.subscribe_news() => res,
                };
                let stream = match stream {
                    Ok(stream) => stream,
                    Err(err) => {
                        let mapped = match err {
                            KytrixError::EntitlementRequired => NewsError::EntitlementRequired,
                            other => NewsError::Service(other),
                        };
                        let _ = tx.send(NewsStreamMessage::Failed(mapped)).await;
                        return;
                    }
                };
                if tx.send(NewsStreamMessage::Active).await.is_err() {
                    return;
                }
                pump_news_stream(stream, tx, cancel).await;
            });
    }

    pub fn stop_news(&mut self) {
        self.scope.stop(&StreamSlot::News);
        self.news_running = false;
        let _ = drain_channel(&mut self.stream_rx);
    }

    pub fn start_translation_status(&mut self, service: Arc<dyn LocalTranslationService>) {
        self.translation_status_running = true;
        let tx = self.translation_status_tx.clone();
        self.scope.start_or_replace(
            StreamSlot::TranslationStatus,
            move |_epoch, cancel| async move {
                let mut rx = service.subscribe_status();
                let initial = *rx.borrow_and_update();
                if tx.send(initial).await.is_err() {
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
                            if tx.send(next).await.is_err() {
                                break;
                            }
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
                let _ = tx
                    .send(TranslationBatchCompletion {
                        generation: request.generation,
                        target_locale: request.target_locale,
                        wire_ids: request.wire_ids,
                        result,
                    })
                    .await;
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
        self.news_running = false;
        self.entitlements_running = false;
        self.translation_status_running = false;
        let _ = drain_channel(&mut self.entitlements_rx);
        let _ = drain_channel(&mut self.stream_rx);
        let _ = drain_channel(&mut self.translation_status_rx);
        let _ = drain_channel(&mut self.translation_batch_rx);
    }

    pub fn drain_entitlements(&mut self) -> Vec<Option<SessionEntitlements>> {
        drain_channel(&mut self.entitlements_rx)
    }

    pub fn drain_news(&mut self) -> Vec<NewsStreamMessage> {
        drain_channel(&mut self.stream_rx)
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

fn drain_channel<T>(rx: &mut mpsc::Receiver<T>) -> Vec<T> {
    let mut out = Vec::new();
    while let Ok(item) = rx.try_recv() {
        out.push(item);
    }
    out
}

async fn pump_news_stream(
    mut stream: DataStream<NewsEvent>,
    tx: mpsc::Sender<NewsStreamMessage>,
    cancel: CancellationToken,
) {
    let mut pending_batch: Vec<NewsItem> = Vec::new();
    let mut flush_timer: Option<Pin<Box<Sleep>>> = None;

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
                if !pending_batch.is_empty() {
                    let batch = std::mem::take(&mut pending_batch);
                    if tx.send(NewsStreamMessage::LiveBatch(batch)).await.is_err() {
                        break;
                    }
                }
            }
            next = stream.recv() => {
                match next {
                    Some(StreamEvent::Item(NewsEvent::Snapshot(items))) => {
                        flush_timer = None;
                        if !pending_batch.is_empty() {
                            let batch = std::mem::take(&mut pending_batch);
                            if tx.send(NewsStreamMessage::LiveBatch(batch)).await.is_err() {
                                break;
                            }
                        }
                        if tx.send(NewsStreamMessage::Snapshot(items)).await.is_err() {
                            break;
                        }
                    }
                    Some(StreamEvent::Item(NewsEvent::Item(item))) => {
                        pending_batch.push(item);
                        if flush_timer.is_none() {
                            flush_timer = Some(Box::pin(tokio::time::sleep(LIVE_COALESCE_WINDOW)));
                        }
                    }
                    Some(StreamEvent::GapDetected) => {}
                    Some(StreamEvent::Status(StreamState::Live)) => {
                        if tx.send(NewsStreamMessage::Active).await.is_err() {
                            break;
                        }
                    }
                    Some(StreamEvent::Status(
                        StreamState::Connecting
                        | StreamState::Reconnecting { .. }
                        | StreamState::Resyncing,
                    )) => {
                        if tx.send(NewsStreamMessage::Connecting).await.is_err() {
                            break;
                        }
                    }
                    Some(StreamEvent::Status(StreamState::Closed(reason))) => {
                        if !pending_batch.is_empty() {
                            let batch = std::mem::take(&mut pending_batch);
                            let _ = tx.send(NewsStreamMessage::LiveBatch(batch)).await;
                        }
                        let _ = tx
                            .send(NewsStreamMessage::Failed(NewsError::StreamClosed(reason)))
                            .await;
                        break;
                    }
                    None => {
                        if !pending_batch.is_empty() {
                            let batch = std::mem::take(&mut pending_batch);
                            let _ = tx.send(NewsStreamMessage::LiveBatch(batch)).await;
                        }
                        let _ = tx
                            .send(NewsStreamMessage::Failed(NewsError::Unavailable))
                            .await;
                        break;
                    }
                }
            }
        }
    }
}

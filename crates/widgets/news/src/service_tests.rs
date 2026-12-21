use std::{sync::Arc, time::Duration};

use data_core::{
    download::{BoxFuture, LocalTranslationService, LocalTranslationStatus, LocalTranslator},
    stream::{DataStream, StreamCloseReason, StreamProducer, data_stream_channel},
    time::UnixMillis,
};
use i18n::{locale::Locale, translate::Translate};
use i18n_locales::catalog::embedded;
use kytrix_model::{
    domains::{
        CalendarDate, CryptoEtfSnapshot, EconomicCalendarDetail, EconomicCalendarRange,
        EconomicCalendarSnapshot, FearAndGreedSnapshot, MarketIndexEvent, MarketIndicesCatalog,
        NewsEvent, NewsItem, NewsKind, NewsSource, PentagonPizzaIndexSnapshot, ShippingArea,
        ShippingUpdate, WalletChain, WalletSelection, WalletTransfer, XFeedEvent, XPostsBatch,
        XSelection, XUserProfile,
    },
    error::{KytrixError, MutationOutcome},
    ports::KytrixDataSource,
    session::{PlanCode, PlanFeatures, SessionEntitlements},
};
use smol_str::SmolStr;
use tokio::sync::watch;
use ui::reactive::ReactiveRuntime;
use widget::services::LanguageState;

use crate::{
    service::{
        LIVE_COALESCE_WINDOW, NewsError, NewsService, NewsStreamMessage, TRANSLATION_BATCH_TIMEOUT,
    },
    translation::TranslationBatchRequest,
};

struct MockKytrixSource {
    entitlements_rx: watch::Receiver<Option<SessionEntitlements>>,
    news_stream: std::sync::Mutex<Option<DataStream<NewsEvent>>>,
    subscribe_error: Option<KytrixError>,
}

impl MockKytrixSource {
    fn with_stream(
        entitlements_rx: watch::Receiver<Option<SessionEntitlements>>,
        news_stream: DataStream<NewsEvent>,
    ) -> Self {
        Self {
            entitlements_rx,
            news_stream: std::sync::Mutex::new(Some(news_stream)),
            subscribe_error: None,
        }
    }

    fn with_error(
        entitlements_rx: watch::Receiver<Option<SessionEntitlements>>,
        err: KytrixError,
    ) -> Self {
        Self {
            entitlements_rx,
            news_stream: std::sync::Mutex::new(None),
            subscribe_error: Some(err),
        }
    }
}

impl KytrixDataSource for MockKytrixSource {
    fn account_portal_url(&self) -> &str {
        "https://example.invalid/plans"
    }

    fn subscribe_entitlements(&self) -> watch::Receiver<Option<SessionEntitlements>> {
        self.entitlements_rx.clone()
    }

    fn subscribe_news(&self) -> BoxFuture<'_, Result<DataStream<NewsEvent>, KytrixError>> {
        let err = self.subscribe_error.clone();
        let stream = self.news_stream.lock().expect("lock poisoned").take();
        Box::pin(async move {
            if let Some(err) = err {
                return Err(err);
            }
            stream.ok_or(KytrixError::UpstreamUnavailable)
        })
    }

    fn subscribe_market_indices_catalog(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<MarketIndicesCatalog>, KytrixError>> {
        Box::pin(async { Err(KytrixError::UpstreamUnavailable) })
    }

    fn fetch_economic_calendar_range(
        &self,
        _from: CalendarDate,
        _to: CalendarDate,
    ) -> BoxFuture<'_, Result<EconomicCalendarRange, KytrixError>> {
        Box::pin(async { Err(KytrixError::UpstreamUnavailable) })
    }

    fn fetch_economic_calendar_detail(
        &self,
        _event_id: SmolStr,
        _country: Option<SmolStr>,
        _importance: Option<u16>,
    ) -> BoxFuture<'_, Result<EconomicCalendarDetail, KytrixError>> {
        Box::pin(async { Err(KytrixError::UpstreamUnavailable) })
    }

    fn subscribe_pentagon_pizza_index(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<PentagonPizzaIndexSnapshot>, KytrixError>> {
        Box::pin(async { Err(KytrixError::UpstreamUnavailable) })
    }

    fn subscribe_market_indices(
        &self,
        _codes: Vec<SmolStr>,
    ) -> BoxFuture<'_, Result<DataStream<MarketIndexEvent>, KytrixError>> {
        Box::pin(async { Err(KytrixError::UpstreamUnavailable) })
    }

    fn subscribe_shipping_chokepoint(
        &self,
        _area: ShippingArea,
    ) -> BoxFuture<'_, Result<DataStream<ShippingUpdate>, KytrixError>> {
        Box::pin(async { Err(KytrixError::UpstreamUnavailable) })
    }

    fn subscribe_economic_calendar(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<EconomicCalendarSnapshot>, KytrixError>> {
        Box::pin(async { Err(KytrixError::UpstreamUnavailable) })
    }

    fn subscribe_crypto_etf(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<CryptoEtfSnapshot>, KytrixError>> {
        Box::pin(async { Err(KytrixError::UpstreamUnavailable) })
    }

    fn subscribe_fear_and_greed(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<FearAndGreedSnapshot>, KytrixError>> {
        Box::pin(async { Err(KytrixError::UpstreamUnavailable) })
    }

    fn wallet_selections(
        &self,
        _chain: WalletChain,
    ) -> BoxFuture<'_, Result<Vec<WalletSelection>, KytrixError>> {
        Box::pin(async { Err(KytrixError::UpstreamUnavailable) })
    }

    fn add_wallet_selection(
        &self,
        _chain: WalletChain,
        _address: SmolStr,
    ) -> BoxFuture<'_, MutationOutcome<Vec<WalletSelection>>> {
        Box::pin(async { MutationOutcome::Rejected(KytrixError::UpstreamUnavailable) })
    }

    fn remove_wallet_selection(
        &self,
        _chain: WalletChain,
        _address: SmolStr,
    ) -> BoxFuture<'_, MutationOutcome<Vec<WalletSelection>>> {
        Box::pin(async { MutationOutcome::Rejected(KytrixError::UpstreamUnavailable) })
    }

    fn subscribe_wallet_transfers(
        &self,
        _chain: WalletChain,
    ) -> BoxFuture<'_, Result<DataStream<WalletTransfer>, KytrixError>> {
        Box::pin(async { Err(KytrixError::UpstreamUnavailable) })
    }

    fn search_x_users(
        &self,
        _query: SmolStr,
    ) -> BoxFuture<'_, Result<Vec<XUserProfile>, KytrixError>> {
        Box::pin(async { Err(KytrixError::UpstreamUnavailable) })
    }

    fn x_selections(&self) -> BoxFuture<'_, Result<Vec<XSelection>, KytrixError>> {
        Box::pin(async { Err(KytrixError::UpstreamUnavailable) })
    }

    fn add_x_selection(&self, _user_id: u64) -> BoxFuture<'_, MutationOutcome<Vec<XSelection>>> {
        Box::pin(async { MutationOutcome::Rejected(KytrixError::UpstreamUnavailable) })
    }

    fn remove_x_selection(&self, _user_id: u64) -> BoxFuture<'_, MutationOutcome<Vec<XSelection>>> {
        Box::pin(async { MutationOutcome::Rejected(KytrixError::UpstreamUnavailable) })
    }

    fn fetch_x_posts(
        &self,
        _before_id: Option<u64>,
        _limit: Option<u16>,
    ) -> BoxFuture<'_, Result<XPostsBatch, KytrixError>> {
        Box::pin(async { Err(KytrixError::UpstreamUnavailable) })
    }

    fn subscribe_x(&self) -> BoxFuture<'_, Result<DataStream<XFeedEvent>, KytrixError>> {
        Box::pin(async { Err(KytrixError::UpstreamUnavailable) })
    }
}

struct MockTranslationService {
    status_rx: watch::Receiver<LocalTranslationStatus>,
    delay: Option<Duration>,
    fail_with: Option<SmolStr>,
}

impl LocalTranslator for MockTranslationService {
    fn translate_batch<'a>(
        &'a self,
        _target_language: &'a str,
        items: Vec<(SmolStr, String)>,
    ) -> BoxFuture<'a, Result<Vec<(SmolStr, String)>, SmolStr>> {
        let delay = self.delay;
        let fail_with = self.fail_with.clone();
        Box::pin(async move {
            if let Some(delay) = delay {
                tokio::time::sleep(delay).await;
            }
            if let Some(err) = fail_with {
                return Err(err);
            }
            Ok(items
                .into_iter()
                .map(|(k, v)| (k, format!("TR:{v}")))
                .collect())
        })
    }
}

impl LocalTranslationService for MockTranslationService {
    fn status(&self) -> LocalTranslationStatus {
        *self.status_rx.borrow()
    }

    fn subscribe_status(&self) -> watch::Receiver<LocalTranslationStatus> {
        self.status_rx.clone()
    }
}

fn sample_entitlements(news: bool) -> SessionEntitlements {
    SessionEntitlements {
        plan: PlanCode::Pro,
        features: PlanFeatures {
            news,
            ..PlanFeatures::default()
        },
        ..SessionEntitlements::default()
    }
}

fn sample_news_item(id: &str, ts_ms: i64) -> NewsItem {
    NewsItem {
        id: SmolStr::new(id),
        kind: NewsKind::Crypto,
        source: NewsSource::Telegram,
        channel: Some(SmolStr::new_static("wire")),
        title: Some(SmolStr::new(format!("Title {id}"))),
        content: SmolStr::new(format!("Content {id}")),
        url: None,
        published_at_ms: UnixMillis::new(ts_ms).expect("ts"),
    }
}

fn build_runtime(start_paused: bool) -> tokio::runtime::Runtime {
    let mut builder = tokio::runtime::Builder::new_current_thread();
    builder.enable_all();
    if start_paused {
        builder.start_paused(true);
    }
    builder.build().expect("runtime")
}

#[test]
fn entitlements_stream_delivers_initial_and_updates() {
    let rt = build_runtime(false);
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let (ent_tx, ent_rx) = watch::channel(Some(sample_entitlements(false)));
        let (_prod, stream) = data_stream_channel(8);
        let source: Arc<dyn KytrixDataSource> =
            Arc::new(MockKytrixSource::with_stream(ent_rx, stream));

        let mut service = NewsService::new(handle);
        service.start_entitlements(source);
        assert!(service.is_entitlements_running());

        tokio::task::yield_now().await;
        let first = service.drain_entitlements();
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].as_ref().map(|e| e.features.news), Some(false));

        ent_tx.send(Some(sample_entitlements(true))).expect("send");
        tokio::task::yield_now().await;
        let second = service.drain_entitlements();
        assert_eq!(second.len(), 1);
        assert_eq!(second[0].as_ref().map(|e| e.features.news), Some(true));

        service.stop_entitlements();
        assert!(!service.is_entitlements_running());
    });
}

#[test]
fn snapshot_and_burst_live_items_coalesce_without_cloning_feed() {
    let rt = build_runtime(false);
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let (_ent_tx, ent_rx) = watch::channel(Some(sample_entitlements(true)));
        let (prod, stream): (StreamProducer<NewsEvent>, DataStream<NewsEvent>) =
            data_stream_channel(32);
        let source: Arc<dyn KytrixDataSource> =
            Arc::new(MockKytrixSource::with_stream(ent_rx, stream));

        let mut service = NewsService::new(handle);
        service.start_news(source);
        assert!(service.is_news_running());

        let _ = prod.try_push(NewsEvent::Snapshot(vec![
            sample_news_item("s1", 1_750_000_001_000),
            sample_news_item("s2", 1_750_000_002_000),
        ]));
        let _ = prod.try_push(NewsEvent::Item(sample_news_item("l1", 1_750_000_003_000)));
        let _ = prod.try_push(NewsEvent::Item(sample_news_item("l2", 1_750_000_004_000)));
        let _ = prod.try_push(NewsEvent::Item(sample_news_item("l3", 1_750_000_005_000)));

        tokio::time::sleep(LIVE_COALESCE_WINDOW + Duration::from_millis(25)).await;
        drop(prod);
        tokio::time::sleep(Duration::from_millis(10)).await;

        let messages = service.drain_news();
        assert!(matches!(
            messages.first(),
            Some(NewsStreamMessage::Connecting)
        ));
        assert!(
            messages
                .iter()
                .any(|m| matches!(m, NewsStreamMessage::Active))
        );
        assert!(
            messages
                .iter()
                .any(|m| matches!(m, NewsStreamMessage::Snapshot(items) if items.len() == 2))
        );
        let live_batches: Vec<&Vec<NewsItem>> = messages
            .iter()
            .filter_map(|m| match m {
                NewsStreamMessage::LiveBatch(items) => Some(items),
                _ => None,
            })
            .collect();
        assert_eq!(live_batches.len(), 1);
        assert_eq!(live_batches[0].len(), 3);
        assert_eq!(live_batches[0][0].id.as_str(), "l1");
        assert_eq!(live_batches[0][2].id.as_str(), "l3");
        assert!(
            messages
                .iter()
                .any(|m| matches!(m, NewsStreamMessage::Failed(NewsError::Unavailable)))
        );
    });
}

#[test]
fn entitlement_and_stream_error_mapping() {
    let rt = build_runtime(false);
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let mut reactive = ReactiveRuntime::new();
        let lang = LanguageState::new(&mut reactive, Translate::new(embedded(), Locale::En));
        let spec = NewsError::EntitlementRequired.to_failure_spec(&lang);
        assert_eq!(spec.code.as_str(), "entitlement_required");
        assert!(spec.retry_label.is_some());

        let (_ent_tx, ent_rx) = watch::channel(Some(sample_entitlements(true)));
        let source: Arc<dyn KytrixDataSource> = Arc::new(MockKytrixSource::with_error(
            ent_rx,
            KytrixError::EntitlementRequired,
        ));

        let mut service = NewsService::new(handle);
        service.start_news(source);
        tokio::time::sleep(Duration::from_millis(10)).await;

        let messages = service.drain_news();
        assert!(
            messages
                .iter()
                .any(|m| matches!(m, NewsStreamMessage::Failed(NewsError::EntitlementRequired)))
        );

        let (_ent_tx2, ent_rx2) = watch::channel(Some(sample_entitlements(true)));
        let (prod2, stream2) = data_stream_channel(8);
        let source2: Arc<dyn KytrixDataSource> =
            Arc::new(MockKytrixSource::with_stream(ent_rx2, stream2));
        service.start_news(source2);
        prod2.close(StreamCloseReason::Disconnected);
        tokio::time::sleep(Duration::from_millis(10)).await;
        let msgs2 = service.drain_news();
        assert!(msgs2.iter().any(|m| matches!(
            m,
            NewsStreamMessage::Failed(NewsError::StreamClosed(StreamCloseReason::Disconnected))
        )));
    });
}

#[test]
fn translation_status_watch_and_batch_completion() {
    let rt = build_runtime(false);
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let (status_tx, status_rx) = watch::channel(LocalTranslationStatus::ModelNotLoaded);
        let translator = Arc::new(MockTranslationService {
            status_rx,
            delay: None,
            fail_with: None,
        });
        let svc_status: Arc<dyn LocalTranslationService> = translator.clone();
        let svc_batch: Arc<dyn LocalTranslator> = translator;

        let mut service = NewsService::new(handle);
        service.start_translation_status(svc_status);
        tokio::task::yield_now().await;
        assert_eq!(
            service.drain_translation_status(),
            vec![LocalTranslationStatus::ModelNotLoaded]
        );

        status_tx
            .send(LocalTranslationStatus::Ready)
            .expect("ready");
        tokio::task::yield_now().await;
        assert_eq!(
            service.drain_translation_status(),
            vec![LocalTranslationStatus::Ready]
        );

        let req = TranslationBatchRequest {
            generation: 7,
            target_locale: Locale::ZhCn,
            wire_ids: vec![SmolStr::new_static("w1")],
            payload: vec![(SmolStr::new_static("w1:c"), "hello".to_owned())],
        };
        service.start_translation_batch(svc_batch, req);
        assert!(service.is_translation_batch_in_flight());
        assert_eq!(service.active_translation_generation(), Some(7));

        tokio::time::sleep(Duration::from_millis(10)).await;
        let done = service.drain_translation_batches();
        assert_eq!(done.len(), 1);
        assert_eq!(done[0].generation, 7);
        assert!(!service.is_translation_batch_in_flight());
        let pairs = done[0].result.as_ref().expect("translated");
        assert_eq!(
            pairs,
            &vec![(SmolStr::new_static("w1:c"), "TR:hello".to_owned())]
        );
    });
}

#[test]
fn translation_batch_cancellation_and_timeout() {
    let rt = build_runtime(true);
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let (_status_tx, status_rx) = watch::channel(LocalTranslationStatus::Ready);
        let slow: Arc<dyn LocalTranslator> = Arc::new(MockTranslationService {
            status_rx,
            delay: Some(TRANSLATION_BATCH_TIMEOUT + Duration::from_secs(5)),
            fail_with: None,
        });

        let mut service = NewsService::new(handle);
        let req1 = TranslationBatchRequest {
            generation: 1,
            target_locale: Locale::ZhCn,
            wire_ids: vec![SmolStr::new_static("w1")],
            payload: vec![(SmolStr::new_static("w1:c"), "a".to_owned())],
        };
        service.start_translation_batch(slow.clone(), req1);
        service.cancel_translation_batch();
        assert!(!service.is_translation_batch_in_flight());
        tokio::time::advance(Duration::from_secs(30)).await;
        tokio::task::yield_now().await;
        assert!(service.drain_translation_batches().is_empty());

        let req2 = TranslationBatchRequest {
            generation: 2,
            target_locale: Locale::ZhCn,
            wire_ids: vec![SmolStr::new_static("w2")],
            payload: vec![(SmolStr::new_static("w2:c"), "b".to_owned())],
        };
        service.start_translation_batch(slow, req2);
        tokio::task::yield_now().await;
        tokio::time::advance(TRANSLATION_BATCH_TIMEOUT + Duration::from_secs(1)).await;
        tokio::task::yield_now().await;
        let completions = service.drain_translation_batches();
        assert_eq!(completions.len(), 1);
        assert_eq!(completions[0].generation, 2);
        assert!(completions[0].result.is_err());
    });
}

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use data_core::{
    download::{BoxFuture, LocalTranslationService, LocalTranslationStatus, LocalTranslator},
    stream::{DataStream, data_stream_channel},
    time::UnixMillis,
};
use kytrix_model::{
    domains::{
        XFeedEvent, XPost, XPostContent, XPostsBatch, XSelection, XSelectionStatus, XTextSegment,
        XUserProfile,
    },
    error::{KytrixError, MutationOutcome},
    memory::InMemoryKytrixHub,
    ports::KytrixDataSource,
    session::{PlanCode, PlanFeatures, SessionEntitlements},
};
use smol_str::SmolStr;
use tokio::sync::watch;
use ui::runtime::types::Dispatcher;

use super::service::*;
use crate::engine::{HISTORY_FETCH_LIMIT, XFeedError};

fn test_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime")
}

fn entitled_session(x_feed_quota: u32) -> SessionEntitlements {
    SessionEntitlements {
        revision: 1,
        plan: PlanCode::Pro,
        features: PlanFeatures {
            x_feed: x_feed_quota,
            ..PlanFeatures::default()
        },
        next_change_at: None,
    }
}

fn sample_post(id: u64, user_id: u64) -> XPost {
    XPost {
        content: XPostContent {
            post_id: id,
            timestamp_ms: UnixMillis::new(1_750_000_000_000 + id as i64 * 1_000).expect("ts"),
            x_user_id: user_id,
            text_segments: vec![XTextSegment {
                text: SmolStr::new(format!("Post {id}")),
                url: None,
            }],
            media: Vec::new(),
        },
        edit_root_id: id,
        is_self_thread: false,
        is_backfill: false,
        stage: 1,
        reference: None,
    }
}

struct MockDataSource {
    portal_url: SmolStr,
    ent_tx: watch::Sender<Option<SessionEntitlements>>,
    fetch_calls: Mutex<Vec<(Option<u64>, Option<u16>)>>,
    subscribe_calls: AtomicUsize,
    subscribe_error: Mutex<Option<KytrixError>>,
    posts_batch: Mutex<XPostsBatch>,
}

impl MockDataSource {
    fn new(subscribe_error: Option<KytrixError>) -> Self {
        let (ent_tx, _) = watch::channel(Some(entitled_session(5)));
        Self {
            portal_url: SmolStr::new_static("https://account.kytrix.xyz"),
            ent_tx,
            fetch_calls: Mutex::new(Vec::new()),
            subscribe_calls: AtomicUsize::new(0),
            subscribe_error: Mutex::new(subscribe_error),
            posts_batch: Mutex::new(XPostsBatch::default()),
        }
    }
}

impl KytrixDataSource for MockDataSource {
    fn account_portal_url(&self) -> &str {
        self.portal_url.as_str()
    }

    fn subscribe_entitlements(&self) -> watch::Receiver<Option<SessionEntitlements>> {
        self.ent_tx.subscribe()
    }

    fn subscribe_crypto_etf(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<kytrix_model::domains::CryptoEtfSnapshot>, KytrixError>>
    {
        Box::pin(async { Err(KytrixError::Closed) })
    }

    fn subscribe_market_indices_catalog(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<kytrix_model::domains::MarketIndicesCatalog>, KytrixError>>
    {
        Box::pin(async { Err(KytrixError::Closed) })
    }

    fn subscribe_economic_calendar(
        &self,
    ) -> BoxFuture<
        '_,
        Result<DataStream<kytrix_model::domains::EconomicCalendarSnapshot>, KytrixError>,
    > {
        Box::pin(async { Err(KytrixError::Closed) })
    }

    fn fetch_economic_calendar_range(
        &self,
        _from: kytrix_model::domains::CalendarDate,
        _to: kytrix_model::domains::CalendarDate,
    ) -> BoxFuture<'_, Result<kytrix_model::domains::EconomicCalendarRange, KytrixError>> {
        Box::pin(async { Err(KytrixError::Closed) })
    }

    fn fetch_economic_calendar_detail(
        &self,
        _event_id: SmolStr,
        _series_id: Option<SmolStr>,
        _history_limit: Option<u16>,
    ) -> BoxFuture<'_, Result<kytrix_model::domains::EconomicCalendarDetail, KytrixError>> {
        Box::pin(async { Err(KytrixError::Closed) })
    }

    fn subscribe_fear_and_greed(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<kytrix_model::domains::FearAndGreedSnapshot>, KytrixError>>
    {
        Box::pin(async { Err(KytrixError::Closed) })
    }

    fn subscribe_news(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<kytrix_model::domains::NewsEvent>, KytrixError>> {
        Box::pin(async { Err(KytrixError::Closed) })
    }

    fn subscribe_market_indices(
        &self,
        _codes: Vec<SmolStr>,
    ) -> BoxFuture<'_, Result<DataStream<kytrix_model::domains::MarketIndexEvent>, KytrixError>>
    {
        Box::pin(async { Err(KytrixError::Closed) })
    }

    fn wallet_selections(
        &self,
        _chain: kytrix_model::domains::WalletChain,
    ) -> BoxFuture<'_, Result<Vec<kytrix_model::domains::WalletSelection>, KytrixError>> {
        Box::pin(async { Err(KytrixError::Closed) })
    }

    fn add_wallet_selection(
        &self,
        _chain: kytrix_model::domains::WalletChain,
        _address: SmolStr,
    ) -> BoxFuture<'_, MutationOutcome<Vec<kytrix_model::domains::WalletSelection>>> {
        Box::pin(async { MutationOutcome::Rejected(KytrixError::Closed) })
    }

    fn remove_wallet_selection(
        &self,
        _chain: kytrix_model::domains::WalletChain,
        _address: SmolStr,
    ) -> BoxFuture<'_, MutationOutcome<Vec<kytrix_model::domains::WalletSelection>>> {
        Box::pin(async { MutationOutcome::Rejected(KytrixError::Closed) })
    }

    fn subscribe_wallet_transfers(
        &self,
        _chain: kytrix_model::domains::WalletChain,
    ) -> BoxFuture<'_, Result<DataStream<kytrix_model::domains::WalletTransfer>, KytrixError>> {
        Box::pin(async { Err(KytrixError::Closed) })
    }

    fn resolve_x_handle(
        &self,
        _handle_or_url: SmolStr,
    ) -> BoxFuture<'_, Result<XUserProfile, KytrixError>> {
        Box::pin(async { Err(KytrixError::NotFound) })
    }

    fn x_selections(&self) -> BoxFuture<'_, Result<Vec<XSelection>, KytrixError>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn add_x_selection(&self, _x_user_id: u64) -> BoxFuture<'_, MutationOutcome<Vec<XSelection>>> {
        Box::pin(async { MutationOutcome::Rejected(KytrixError::Closed) })
    }

    fn remove_x_selection(
        &self,
        _x_user_id: u64,
    ) -> BoxFuture<'_, MutationOutcome<Vec<XSelection>>> {
        Box::pin(async { MutationOutcome::Rejected(KytrixError::Closed) })
    }

    fn fetch_x_posts(
        &self,
        x_user_id: Option<u64>,
        limit: Option<u16>,
    ) -> BoxFuture<'_, Result<XPostsBatch, KytrixError>> {
        self.fetch_calls
            .lock()
            .expect("lock")
            .push((x_user_id, limit));
        let batch = self.posts_batch.lock().expect("lock").clone();
        Box::pin(async move { Ok(batch) })
    }

    fn subscribe_x(&self) -> BoxFuture<'_, Result<DataStream<XFeedEvent>, KytrixError>> {
        self.subscribe_calls.fetch_add(1, Ordering::AcqRel);
        let err = self.subscribe_error.lock().expect("lock").clone();
        Box::pin(async move {
            if let Some(error) = err {
                return Err(error);
            }
            let (_prod, stream) = data_stream_channel(8);
            Ok(stream)
        })
    }
}

struct StubTranslatorDefaultAvail {
    calls: Mutex<Vec<(String, Vec<(SmolStr, String)>)>>,
    fail: bool,
    delay: Duration,
}

impl LocalTranslator for StubTranslatorDefaultAvail {
    fn translate_batch<'a>(
        &'a self,
        target_language: &'a str,
        items: Vec<(SmolStr, String)>,
    ) -> BoxFuture<'a, Result<Vec<(SmolStr, String)>, SmolStr>> {
        self.calls
            .lock()
            .expect("lock")
            .push((target_language.to_owned(), items.clone()));
        let fail = self.fail;
        let delay = self.delay;
        Box::pin(async move {
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            if fail {
                return Err(SmolStr::new_static("model failed"));
            }
            Ok(items
                .into_iter()
                .map(|(k, v)| (k, format!("[tr] {v}")))
                .collect())
        })
    }
}

impl LocalTranslationService for StubTranslatorDefaultAvail {
    fn status(&self) -> LocalTranslationStatus {
        LocalTranslationStatus::Ready
    }

    fn subscribe_status(&self) -> watch::Receiver<LocalTranslationStatus> {
        let (_, rx) = watch::channel(LocalTranslationStatus::Ready);
        rx
    }
}

struct StubTranslatorWithWatch {
    avail_tx: watch::Sender<LocalTranslationStatus>,
}

impl LocalTranslator for StubTranslatorWithWatch {
    fn translate_batch<'a>(
        &'a self,
        _target_language: &'a str,
        items: Vec<(SmolStr, String)>,
    ) -> BoxFuture<'a, Result<Vec<(SmolStr, String)>, SmolStr>> {
        Box::pin(async move { Ok(items) })
    }
}

impl LocalTranslationService for StubTranslatorWithWatch {
    fn status(&self) -> LocalTranslationStatus {
        *self.avail_tx.borrow()
    }

    fn subscribe_status(&self) -> watch::Receiver<LocalTranslationStatus> {
        self.avail_tx.subscribe()
    }
}

#[test]
fn timeline_fetches_100_on_initial_and_gap_and_handles_add_selection_fetch() {
    let rt = test_runtime();
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let hub = Arc::new(InMemoryKytrixHub::new());
        hub.set_entitlements(Some(entitled_session(5)));
        {
            let mut st = hub.state.write();
            st.x_posts = Ok(XPostsBatch {
                posts: vec![sample_post(1, 10)],
                profiles: Vec::new(),
            });
            st.x_selections = Ok(vec![XSelection {
                x_user_id: 10,
                status: XSelectionStatus::Active,
                swaps_used_30d: 0,
                swaps_limit_30d: 30,
                created_at_ms: UnixMillis::ZERO,
                updated_at_ms: UnixMillis::ZERO,
                profile: None,
            }]);
        }

        let mut service = XService::new(hub.clone(), None, handle, Dispatcher::new());
        service.start_timeline();

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut saw_history = false;
        while Instant::now() < deadline {
            for ev in service.drain_stream_events() {
                if let TimelineEvent::History(batch) = ev {
                    assert_eq!(batch.posts.len(), 1);
                    saw_history = true;
                }
            }
            if saw_history {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(saw_history);

        {
            let mut st = hub.state.write();
            st.x_posts = Ok(XPostsBatch {
                posts: vec![sample_post(2, 10)],
                profiles: Vec::new(),
            });
            for prod in &st.x_producers {
                prod.mark_gap();
            }
        }

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut saw_gap_history = false;
        while Instant::now() < deadline {
            for ev in service.drain_stream_events() {
                if let TimelineEvent::History(batch) = ev
                    && batch.posts.iter().any(|p| p.content.post_id == 2)
                {
                    saw_gap_history = true;
                }
            }
            if saw_gap_history {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(saw_gap_history);

        service.fetch_posts_for_user(10);
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut got_user_posts = false;
        while Instant::now() < deadline {
            for done in service.drain_rpc_results() {
                if let XRpcOutput::UserPosts { x_user_id, result } = done.result {
                    assert_eq!(x_user_id, 10);
                    assert!(result.is_ok());
                    got_user_posts = true;
                }
            }
            if got_user_posts {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(got_user_posts);
        service.shutdown();
    });
}

#[test]
fn timeline_verifies_history_limit_100_and_stops_immediately_on_terminal_errors() {
    let rt = test_runtime();
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let ok_source = Arc::new(MockDataSource::new(None));
        let mut svc_ok = XService::new(ok_source.clone(), None, handle.clone(), Dispatcher::new());
        svc_ok.start_timeline();

        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if !ok_source.fetch_calls.lock().expect("lock").is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(
            ok_source.fetch_calls.lock().expect("lock").as_slice(),
            &[(None, Some(HISTORY_FETCH_LIMIT))]
        );
        svc_ok.shutdown();

        for terminal_err in [
            KytrixError::NotSignedIn,
            KytrixError::EntitlementRequired,
            KytrixError::AccountChanged,
            KytrixError::Authentication,
        ] {
            let term_source = Arc::new(MockDataSource::new(Some(terminal_err.clone())));
            let mut svc =
                XService::new(term_source.clone(), None, handle.clone(), Dispatcher::new());
            svc.start_timeline();
            let deadline = Instant::now() + Duration::from_secs(2);
            let mut failed_ev = None;
            while Instant::now() < deadline {
                for ev in svc.drain_stream_events() {
                    if let TimelineEvent::Failed(err) = ev {
                        failed_ev = Some(err);
                    }
                }
                if failed_ev.is_some() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert_eq!(failed_ev, Some(XFeedError::Service(terminal_err)));
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert_eq!(term_source.subscribe_calls.load(Ordering::Acquire), 1);
            svc.shutdown();
        }
    });
}

#[test]
fn translator_availability_watch_handles_dropped_default_sender_without_busy_spin() {
    let rt = test_runtime();
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let hub = Arc::new(InMemoryKytrixHub::new());
        let mut service = XService::new(hub, None, handle, Dispatcher::new());
        assert_eq!(
            service.current_translator_availability(),
            LocalTranslationStatus::Unavailable
        );

        let default_tr = Arc::new(StubTranslatorDefaultAvail {
            calls: Mutex::new(Vec::new()),
            fail: false,
            delay: Duration::ZERO,
        });
        service.set_translator(Some(default_tr));
        assert_eq!(
            service.current_translator_availability(),
            LocalTranslationStatus::Ready
        );
        service.start_translator_watch();

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut updates = Vec::new();
        while Instant::now() < deadline {
            updates.extend(service.drain_availability_updates());
            if !updates.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(updates, vec![LocalTranslationStatus::Ready]);
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(service.drain_availability_updates().is_empty());

        let (avail_tx, _) = watch::channel(LocalTranslationStatus::ModelNotLoaded);
        let watched_tr = Arc::new(StubTranslatorWithWatch {
            avail_tx: avail_tx.clone(),
        });
        service.set_translator(Some(watched_tr));
        service.start_translator_watch();
        let _ = avail_tx.send_replace(LocalTranslationStatus::Loading);
        let _ = avail_tx.send_replace(LocalTranslationStatus::Ready);

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut saw_ready = false;
        while Instant::now() < deadline {
            for state in service.drain_availability_updates() {
                if state == LocalTranslationStatus::Ready {
                    saw_ready = true;
                }
            }
            if saw_ready {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(saw_ready);
        service.shutdown();
    });
}

#[test]
fn translation_worker_preempts_auto_queue_with_manual_and_caps_auto_at_16() {
    let rt = test_runtime();
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let hub = Arc::new(InMemoryKytrixHub::new());
        let tr = Arc::new(StubTranslatorDefaultAvail {
            calls: Mutex::new(Vec::new()),
            fail: false,
            delay: Duration::from_millis(20),
        });
        let mut service = XService::new(hub, None, handle, Dispatcher::new());
        service.set_translator(Some(tr.clone()));
        assert!(service.ensure_translation_worker());

        for id in 1..=20_u64 {
            assert!(service.request_translation(TranslationRequest {
                tweet_id: id,
                target_lang: SmolStr::new_static("zh"),
                main_text: format!("auto {id}"),
                quote_text: None,
                manual: false,
            }));
        }
        assert!(service.request_translation(TranslationRequest {
            tweet_id: 999,
            target_lang: SmolStr::new_static("zh"),
            main_text: "manual urgent".to_owned(),
            quote_text: Some("manual quote".to_owned()),
            manual: true,
        }));

        let deadline = Instant::now() + Duration::from_secs(3);
        let mut ready_ids = Vec::new();
        while Instant::now() < deadline {
            for ev in service.drain_translation_updates() {
                if let TranslationUpdate::Ready {
                    tweet_id,
                    main,
                    quote,
                    ..
                } = ev
                {
                    if tweet_id == 999 {
                        assert_eq!(main, "[tr] manual urgent");
                        assert_eq!(quote.as_deref(), Some("[tr] manual quote"));
                    }
                    ready_ids.push(tweet_id);
                }
            }
            if ready_ids.contains(&999) && ready_ids.len() >= 17 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(ready_ids.first().copied(), Some(999));
        assert!(ready_ids.len() <= TRANSLATION_AUTO_QUEUE_CAP + 1);
        service.shutdown();
    });
}

#[test]
fn translation_auto_queue_overflow_emits_dropped_updates() {
    let rt = test_runtime();
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let hub = Arc::new(InMemoryKytrixHub::new());
        let tr = Arc::new(StubTranslatorDefaultAvail {
            calls: Mutex::new(Vec::new()),
            fail: false,
            delay: Duration::from_millis(60),
        });
        let mut service = XService::new(hub, None, handle, Dispatcher::new());
        service.set_translator(Some(tr));
        assert!(service.ensure_translation_worker());

        for id in 1..=26_u64 {
            assert!(service.request_translation(TranslationRequest {
                tweet_id: id,
                target_lang: SmolStr::new_static("zh"),
                main_text: format!("auto overflow {id}"),
                quote_text: None,
                manual: false,
            }));
        }

        let deadline = Instant::now() + Duration::from_secs(3);
        let mut dropped_ids = Vec::new();
        while Instant::now() < deadline {
            for ev in service.drain_translation_updates() {
                if let TranslationUpdate::Dropped { tweet_id, .. } = ev {
                    dropped_ids.push(tweet_id);
                }
            }
            if !dropped_ids.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!dropped_ids.is_empty());
        service.shutdown();
    });
}

#[test]
fn adaptive_relative_clock_toggles_cleanly() {
    let rt = test_runtime();
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let hub = Arc::new(InMemoryKytrixHub::new());
        let mut service = XService::new(hub, None, handle, Dispatcher::new());
        assert!(!service.is_relative_clock_active());

        service.set_relative_clock_active(true);
        assert!(service.is_relative_clock_active());

        service.set_relative_clock_active(false);
        assert!(!service.is_relative_clock_active());
        assert_eq!(service.drain_relative_clock_ticks(), 0);

        service.schedule_relative_clock(Some((1_000, Duration::from_secs(60))));
        assert!(service.is_relative_clock_active());
        service.schedule_relative_clock(None);
        assert!(!service.is_relative_clock_active());
        service.shutdown();
    });
}

#[test]
fn media_worker_refetches_evicted_url_and_stop_media_clears_epoch() {
    let rt = test_runtime();
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let hub = Arc::new(InMemoryKytrixHub::new());
        let url = SmolStr::new_static("https://pbs.twimg.com/media/re_fetch.png");
        let img = image::RgbaImage::from_pixel(2, 2, image::Rgba([0, 255, 0, 255]));
        let mut png = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .expect("png");
        hub.state
            .write()
            .media
            .insert(url.clone(), bytes::Bytes::from(png));

        let mut service = XService::new(hub.clone(), Some(hub.clone()), handle, Dispatcher::new());
        assert!(service.request_media(url.clone()));

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut ready_count = 0usize;
        while Instant::now() < deadline {
            for upd in service.drain_media_updates() {
                if let MediaUpdate::Ready { url: got, .. } = upd
                    && got == url
                {
                    ready_count += 1;
                }
            }
            if ready_count >= 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(ready_count, 1);

        assert!(service.request_media(url.clone()));
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            for upd in service.drain_media_updates() {
                if let MediaUpdate::Ready { url: got, .. } = upd
                    && got == url
                {
                    ready_count += 1;
                }
            }
            if ready_count >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(ready_count, 2);

        assert!(service.request_media(url));
        service.stop_media();
        assert!(service.drain_media_updates().is_empty());
        service.shutdown();
    });
}

#[test]
fn resolve_handle_and_concurrent_resync_posts_use_disjoint_rpc_slots() {
    let rt = test_runtime();
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let hub = Arc::new(InMemoryKytrixHub::new());
        hub.set_entitlements(Some(entitled_session(5)));
        {
            let mut st = hub.state.write();
            st.x_resolved_profiles.insert(
                SmolStr::new_static("alice"),
                Ok(XUserProfile {
                    x_user_id: 42,
                    username: SmolStr::new_static("alice"),
                    display_name: SmolStr::new_static("Alice"),
                    avatar_url: SmolStr::new_static("https://pbs.twimg.com/profile/42.png"),
                    verified: true,
                    revision: 1,
                    description: SmolStr::new_static("Bio"),
                    followers_count: 100,
                    following_count: 10,
                    protected: false,
                }),
            );
            st.x_posts = Ok(XPostsBatch {
                posts: vec![sample_post(1, 42), sample_post(2, 99)],
                profiles: Vec::new(),
            });
        }

        let mut service = XService::new(hub, None, handle, Dispatcher::new());
        service.resolve_handle(SmolStr::new_static("https://x.com/Alice"), 7);
        service.fetch_posts_for_user(42);
        service.resync_posts();

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut got_resolve = false;
        let mut got_user_posts = false;
        let mut got_resync = false;
        while Instant::now() < deadline {
            for done in service.drain_rpc_results() {
                match done.result {
                    XRpcOutput::ResolvedProfile {
                        resolve_seq,
                        result,
                        ..
                    } => {
                        assert_eq!(resolve_seq, 7);
                        assert_eq!(result.expect("profile").x_user_id, 42);
                        got_resolve = true;
                    }
                    XRpcOutput::UserPosts { x_user_id, result } => {
                        assert_eq!(x_user_id, 42);
                        assert_eq!(result.expect("user posts").posts.len(), 1);
                        got_user_posts = true;
                    }
                    XRpcOutput::ResyncPosts(result) => {
                        assert_eq!(result.expect("resync posts").posts.len(), 2);
                        got_resync = true;
                    }
                    _ => {}
                }
            }
            if got_resolve && got_user_posts && got_resync {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(got_resolve);
        assert!(got_user_posts);
        assert!(got_resync);
        service.shutdown();
    });
}

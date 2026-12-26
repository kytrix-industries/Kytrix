use std::{sync::Arc, time::Duration};

use data_core::{
    download::BoxFuture,
    stream::{DataStream, StreamState},
    time::UnixMillis,
};
use kytrix_model::{
    domains::{
        CalendarDate, CryptoEtfSnapshot, EconomicCalendarDetail, EconomicCalendarRange,
        EconomicCalendarSnapshot, FearAndGreedSnapshot, MarketIndexEvent, MarketIndicesCatalog,
        NewsEvent, WalletChain, WalletSelection, WalletTransfer, XFeedEvent, XPost, XPostContent,
        XPostsBatch, XSelection, XTextSegment, XUserProfile,
    },
    error::{KytrixError, MutationOutcome, MutationUnknown},
    memory::InMemoryKytrixHub,
    ports::KytrixDataSource,
    session::{PlanCode, PlanFeatures, SessionEntitlements},
};
use smol_str::SmolStr;
use tokio::sync::watch;
use ui::runtime::types::Dispatcher;

use crate::service::{XFeedService, XFeedStreamMessage, XSelectionMutationKind};

struct UnknownMutationSource {
    inner: Arc<InMemoryKytrixHub>,
}

impl KytrixDataSource for UnknownMutationSource {
    fn account_portal_url(&self) -> &str {
        self.inner.account_portal_url()
    }
    fn subscribe_entitlements(&self) -> watch::Receiver<Option<SessionEntitlements>> {
        self.inner.subscribe_entitlements()
    }
    fn subscribe_crypto_etf(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<CryptoEtfSnapshot>, KytrixError>> {
        self.inner.subscribe_crypto_etf()
    }
    fn subscribe_market_indices_catalog(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<MarketIndicesCatalog>, KytrixError>> {
        self.inner.subscribe_market_indices_catalog()
    }
    fn subscribe_economic_calendar(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<EconomicCalendarSnapshot>, KytrixError>> {
        self.inner.subscribe_economic_calendar()
    }
    fn fetch_economic_calendar_range(
        &self,
        from: CalendarDate,
        to: CalendarDate,
    ) -> BoxFuture<'_, Result<EconomicCalendarRange, KytrixError>> {
        self.inner.fetch_economic_calendar_range(from, to)
    }
    fn fetch_economic_calendar_detail(
        &self,
        event_id: SmolStr,
        series_id: Option<SmolStr>,
        history_limit: Option<u16>,
    ) -> BoxFuture<'_, Result<EconomicCalendarDetail, KytrixError>> {
        self.inner
            .fetch_economic_calendar_detail(event_id, series_id, history_limit)
    }
    fn subscribe_fear_and_greed(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<FearAndGreedSnapshot>, KytrixError>> {
        self.inner.subscribe_fear_and_greed()
    }
    fn subscribe_news(&self) -> BoxFuture<'_, Result<DataStream<NewsEvent>, KytrixError>> {
        self.inner.subscribe_news()
    }
    fn subscribe_market_indices(
        &self,
        codes: Vec<SmolStr>,
    ) -> BoxFuture<'_, Result<DataStream<MarketIndexEvent>, KytrixError>> {
        self.inner.subscribe_market_indices(codes)
    }
    fn wallet_selections(
        &self,
        chain: WalletChain,
    ) -> BoxFuture<'_, Result<Vec<WalletSelection>, KytrixError>> {
        self.inner.wallet_selections(chain)
    }
    fn add_wallet_selection(
        &self,
        chain: WalletChain,
        address: SmolStr,
    ) -> BoxFuture<'_, MutationOutcome<Vec<WalletSelection>>> {
        self.inner.add_wallet_selection(chain, address)
    }
    fn remove_wallet_selection(
        &self,
        chain: WalletChain,
        address: SmolStr,
    ) -> BoxFuture<'_, MutationOutcome<Vec<WalletSelection>>> {
        self.inner.remove_wallet_selection(chain, address)
    }
    fn subscribe_wallet_transfers(
        &self,
        chain: WalletChain,
    ) -> BoxFuture<'_, Result<DataStream<WalletTransfer>, KytrixError>> {
        self.inner.subscribe_wallet_transfers(chain)
    }
    fn resolve_x_handle(
        &self,
        handle_or_url: SmolStr,
    ) -> BoxFuture<'_, Result<XUserProfile, KytrixError>> {
        self.inner.resolve_x_handle(handle_or_url)
    }
    fn x_selections(&self) -> BoxFuture<'_, Result<Vec<XSelection>, KytrixError>> {
        self.inner.x_selections()
    }
    fn add_x_selection(&self, _x_user_id: u64) -> BoxFuture<'_, MutationOutcome<Vec<XSelection>>> {
        Box::pin(async { MutationOutcome::Unknown(MutationUnknown::Timeout) })
    }
    fn remove_x_selection(
        &self,
        _x_user_id: u64,
    ) -> BoxFuture<'_, MutationOutcome<Vec<XSelection>>> {
        Box::pin(async { MutationOutcome::Rejected(KytrixError::RateLimited) })
    }
    fn fetch_x_posts(
        &self,
        x_user_id: Option<u64>,
        limit: Option<u16>,
    ) -> BoxFuture<'_, Result<XPostsBatch, KytrixError>> {
        self.inner.fetch_x_posts(x_user_id, limit)
    }
    fn subscribe_x(&self) -> BoxFuture<'_, Result<DataStream<XFeedEvent>, KytrixError>> {
        self.inner.subscribe_x()
    }
}

fn sample_profile(id: u64, username: &str) -> XUserProfile {
    XUserProfile {
        x_user_id: id,
        username: SmolStr::new(username),
        display_name: SmolStr::new(username),
        avatar_url: SmolStr::default(),
        verified: true,
        revision: 1,
        description: SmolStr::default(),
        followers_count: 1000,
        following_count: 50,
        protected: false,
    }
}

fn sample_post(id: u64, user_id: u64, text: &str) -> XPost {
    XPost {
        content: XPostContent {
            post_id: id,
            timestamp_ms: UnixMillis::new(1_766_137_267_000).expect("ts"),
            x_user_id: user_id,
            text_segments: vec![XTextSegment {
                text: SmolStr::new(text),
                url: None,
            }],
            media: Vec::new(),
        },
        edit_root_id: 0,
        is_self_thread: false,
        is_backfill: false,
        stage: 0,
        reference: None,
    }
}

#[test]
fn service_drives_entitlements_resolve_stream_backfill_and_live_push() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(SessionEntitlements {
        revision: 1,
        plan: PlanCode::Pro,
        features: PlanFeatures {
            x_feed: 10,
            ..PlanFeatures::default()
        },
        next_change_at: None,
    }));
    {
        let mut st = hub.state.write();
        st.x_resolved_profiles.insert(
            SmolStr::new_static("tier10k"),
            Ok(sample_profile(77, "tier10k")),
        );
        st.x_posts = Ok(XPostsBatch {
            posts: vec![sample_post(100, 77, "Initial backfill post")],
            profiles: vec![sample_profile(77, "tier10k")],
        });
    }

    let source: Arc<dyn KytrixDataSource> = Arc::clone(&hub) as Arc<dyn KytrixDataSource>;
    let mut svc = XFeedService::new(rt.handle().clone(), Dispatcher::new());

    assert_eq!(
        svc.resolve_handle(
            Arc::clone(&source),
            SmolStr::new_static("https://evil.com/user")
        ),
        Err(KytrixError::InvalidXHandleOrUrl)
    );
    let req_id = svc
        .resolve_handle(
            Arc::clone(&source),
            SmolStr::new_static("https://x.com/Tier10k"),
        )
        .expect("valid url");

    svc.start_entitlements(Arc::clone(&source));
    svc.start_x_stream(Arc::clone(&source));

    let mut saw_entitlement = false;
    let mut saw_backfill = false;
    let mut saw_resolved = false;

    rt.block_on(async {
        for _ in 0..30 {
            tokio::time::sleep(Duration::from_millis(10)).await;
            if svc
                .drain_entitlements()
                .into_iter()
                .any(|e| e.is_some_and(|s| s.features.x_feed == 10))
            {
                saw_entitlement = true;
            }
            for res in svc.drain_resolve() {
                if res.request_id == req_id && res.result.as_ref().is_ok_and(|p| p.x_user_id == 77)
                {
                    saw_resolved = true;
                }
            }
            for msg in svc.drain_stream() {
                if let XFeedStreamMessage::BackfillLoaded {
                    result: Ok(batch), ..
                } = msg
                {
                    assert_eq!(batch.posts.len(), 1);
                    assert!(batch.posts[0].is_backfill);
                    saw_backfill = true;
                }
            }
            if saw_entitlement && saw_backfill && saw_resolved {
                break;
            }
        }
    });
    assert!(saw_entitlement);
    assert!(saw_backfill);
    assert!(saw_resolved);

    {
        let st = hub.state.read();
        for prod in &st.x_producers {
            let _ = prod.try_push(XFeedEvent::Post {
                post: sample_post(200, 77, "Live BTC alert"),
                profiles: vec![sample_profile(77, "tier10k")],
            });
            prod.set_state(StreamState::Reconnecting { attempt: 1 });
        }
    }

    let mut saw_live = false;
    let mut saw_reconnecting = false;
    rt.block_on(async {
        for _ in 0..40 {
            tokio::time::sleep(Duration::from_millis(10)).await;
            for msg in svc.drain_stream() {
                match msg {
                    XFeedStreamMessage::LiveBatch { posts, .. } => {
                        if posts.iter().any(|p| p.content.post_id == 200) {
                            saw_live = true;
                        }
                    }
                    XFeedStreamMessage::Connecting => {
                        saw_reconnecting = true;
                    }
                    _ => {}
                }
            }
            if saw_live && saw_reconnecting {
                break;
            }
        }
    });
    assert!(saw_live);
    assert!(saw_reconnecting);

    {
        let st = hub.state.read();
        for prod in &st.x_producers {
            prod.set_state(StreamState::Live);
        }
    }

    let mut saw_reconnect_backfill = false;
    rt.block_on(async {
        for _ in 0..40 {
            tokio::time::sleep(Duration::from_millis(10)).await;
            for msg in svc.drain_stream() {
                if let XFeedStreamMessage::BackfillLoaded {
                    result: Ok(batch), ..
                } = msg
                    && !batch.posts.is_empty()
                {
                    saw_reconnect_backfill = true;
                }
            }
            if saw_reconnect_backfill {
                break;
            }
        }
    });
    assert!(saw_reconnect_backfill);

    {
        let st = hub.state.read();
        for prod in &st.x_producers {
            prod.mark_gap();
        }
    }

    let mut saw_gap_backfill = false;
    rt.block_on(async {
        for _ in 0..40 {
            tokio::time::sleep(Duration::from_millis(10)).await;
            for msg in svc.drain_stream() {
                if let XFeedStreamMessage::BackfillLoaded {
                    result: Ok(batch), ..
                } = msg
                    && !batch.posts.is_empty()
                {
                    saw_gap_backfill = true;
                }
            }
            if saw_gap_backfill {
                break;
            }
        }
    });
    assert!(saw_gap_backfill);
    svc.stop_all();
}

#[test]
fn unknown_mutation_automatically_resyncs_x_selections() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let hub = Arc::new(InMemoryKytrixHub::new());
    let wrapped: Arc<dyn KytrixDataSource> = Arc::new(UnknownMutationSource {
        inner: Arc::clone(&hub),
    });
    let mut svc = XFeedService::new(rt.handle().clone(), Dispatcher::new());

    svc.add_selection(Arc::clone(&wrapped), 99);
    let mut saw_unknown = false;
    let mut saw_resync = false;
    rt.block_on(async {
        for _ in 0..30 {
            tokio::time::sleep(Duration::from_millis(10)).await;
            for m in svc.drain_mutations() {
                if m.kind == XSelectionMutationKind::Add(99)
                    && matches!(
                        m.outcome,
                        MutationOutcome::Unknown(MutationUnknown::Timeout)
                    )
                {
                    saw_unknown = true;
                }
            }
            for s in svc.drain_stream() {
                if matches!(s, XFeedStreamMessage::SelectionsLoaded(Ok(_))) {
                    saw_resync = true;
                }
            }
            if saw_unknown && saw_resync {
                break;
            }
        }
    });

    assert!(saw_unknown);
    assert!(saw_resync);
    assert_eq!(hub.state.read().x_selections_fetches, 1);

    svc.remove_selection(Arc::clone(&wrapped), 99);
    let mut saw_rejected = false;
    rt.block_on(async {
        for _ in 0..20 {
            tokio::time::sleep(Duration::from_millis(10)).await;
            for m in svc.drain_mutations() {
                if m.kind == XSelectionMutationKind::Remove(99)
                    && matches!(
                        m.outcome,
                        MutationOutcome::Rejected(KytrixError::RateLimited)
                    )
                {
                    saw_rejected = true;
                }
            }
            if saw_rejected {
                break;
            }
        }
    });
    assert!(saw_rejected);
    assert_eq!(hub.state.read().x_selections_fetches, 1);
}

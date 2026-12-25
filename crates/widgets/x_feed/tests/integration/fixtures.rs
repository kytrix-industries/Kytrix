use std::{
    io::Cursor,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use audio::{
    catalog::preset_index,
    hub::AudioHub,
    types::{AudioPolicyConfig, CueRoute},
};
use bytes::Bytes;
use data_core::{
    download::{BoxFuture, LocalTranslationService, LocalTranslationStatus, LocalTranslator},
    time::UnixMillis,
};
use image::{ImageFormat, Rgba, RgbaImage};
use kytrix_model::{
    domains::{
        XFeedEvent, XMedia, XPost, XPostContent, XPostReference, XPostsBatch, XRepostedPost,
        XSelection, XSelectionStatus, XTextSegment, XUserProfile,
    },
    memory::InMemoryKytrixHub,
    ports::{KytrixDataSource, MediaStore},
    session::{PlanCode, PlanFeatures, SessionEntitlements},
};
use platform_audio::api::MemoryAudioBackend;
use smol_str::{SmolStr, format_smolstr};
use tokio::sync::watch;
use ui::{
    event::{InputKind, Modifiers, PointerButton},
    headless::HeadlessBackend,
    math::{LogicalPoint, LogicalSize, px},
    tree::NodeId,
};
use widget::{
    contract::Widget,
    headless::harness::WidgetHarness,
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, SplitOrientation, SplitRatio, VersionedWidgetConfig,
        WORKSPACES_SCHEMA_VERSION, WorkspaceEntry, WorkspaceId, WorkspaceLayout,
        WorkspacesDocument,
    },
    registry::WidgetRegistry,
};
use widget_x_feed::{
    clock::{ManualXFeedClock, XFeedClock},
    config::XFeedConfig,
    sound::X_FEED_SOUND_CUES,
    widget::XFeedWidget,
};

pub fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms).expect("valid unix millis")
}

pub fn default_now_ms() -> UnixMillis {
    ts(1_750_000_000_000)
}

pub fn entitled_session(x_feed_quota: u32) -> SessionEntitlements {
    SessionEntitlements {
        revision: 1,
        plan: PlanCode::Pro,
        features: PlanFeatures {
            economic_calendar: true,
            news: true,
            crypto_etf: true,
            fear_and_greed: true,
            market_indices: 10,
            ethereum_wallet: 10,
            solana_wallet: 10,
            x_feed: x_feed_quota,
        },
        next_change_at: None,
    }
}

pub fn make_test_audio_hub() -> Arc<AudioHub> {
    let initial_cues = X_FEED_SOUND_CUES
        .iter()
        .map(|desc| {
            (
                desc.cue_id,
                CueRoute {
                    preset_idx: preset_index(desc.default_preset).expect("valid audio preset"),
                    priority: desc.priority,
                },
            )
        })
        .collect();
    Arc::new(
        AudioHub::new(
            Arc::new(MemoryAudioBackend::default()),
            initial_cues,
            AudioPolicyConfig::default(),
        )
        .expect("audio hub")
        .with_cue_recording(),
    )
}

pub fn encode_png_bytes(width: u32, height: u32, rgba: [u8; 4]) -> Bytes {
    let img = RgbaImage::from_pixel(width, height, Rgba(rgba));
    let mut buf = Vec::new();
    img.write_to(&mut Cursor::new(&mut buf), ImageFormat::Png)
        .expect("encode png");
    Bytes::from(buf)
}

pub fn sample_profile(id: u64, username: &str, display_name: &str) -> XUserProfile {
    XUserProfile {
        x_user_id: id,
        username: SmolStr::new(username),
        display_name: SmolStr::new(display_name),
        avatar_url: format_smolstr!("https://pbs.twimg.com/profile/{id}.png"),
        verified: true,
        revision: 1,
        description: format_smolstr!("Researcher and macro analyst #{id}"),
        followers_count: 12_500 + id * 100,
        following_count: 250 + id,
        protected: false,
    }
}

pub fn sample_selection(profile: XUserProfile, status: XSelectionStatus) -> XSelection {
    let now = default_now_ms();
    XSelection {
        x_user_id: profile.x_user_id,
        status,
        swaps_used_30d: 0,
        swaps_limit_30d: 30,
        created_at_ms: now,
        updated_at_ms: now,
        profile: Some(profile),
    }
}

pub fn plain_segments(text: &str) -> Vec<XTextSegment> {
    vec![XTextSegment {
        text: SmolStr::new(text),
        url: None,
    }]
}

pub fn sample_post(post_id: u64, timestamp_ms: i64, user_id: u64, text: &str) -> XPost {
    XPost {
        content: XPostContent {
            post_id,
            timestamp_ms: ts(timestamp_ms),
            x_user_id: user_id,
            text_segments: plain_segments(text),
            media: Vec::new(),
        },
        edit_root_id: post_id,
        is_self_thread: false,
        is_backfill: false,
        stage: 1,
        reference: None,
    }
}

pub fn sample_post_with_link(
    post_id: u64,
    timestamp_ms: i64,
    user_id: u64,
    prefix: &str,
    link_text: &str,
    url: &str,
) -> XPost {
    XPost {
        content: XPostContent {
            post_id,
            timestamp_ms: ts(timestamp_ms),
            x_user_id: user_id,
            text_segments: vec![
                XTextSegment {
                    text: SmolStr::new(prefix),
                    url: None,
                },
                XTextSegment {
                    text: SmolStr::new(link_text),
                    url: Some(SmolStr::new(url)),
                },
            ],
            media: Vec::new(),
        },
        edit_root_id: post_id,
        is_self_thread: false,
        is_backfill: false,
        stage: 1,
        reference: None,
    }
}

pub fn sample_repost(
    outer_id: u64,
    outer_ts_ms: i64,
    outer_user_id: u64,
    inner_post_id: u64,
    inner_user_id: u64,
    inner_text: &str,
) -> XPost {
    XPost {
        content: XPostContent {
            post_id: outer_id,
            timestamp_ms: ts(outer_ts_ms),
            x_user_id: outer_user_id,
            text_segments: Vec::new(),
            media: Vec::new(),
        },
        edit_root_id: outer_id,
        is_self_thread: false,
        is_backfill: false,
        stage: 1,
        reference: Some(XPostReference::Repost(XRepostedPost {
            content: XPostContent {
                post_id: inner_post_id,
                timestamp_ms: ts(outer_ts_ms - 5_000),
                x_user_id: inner_user_id,
                text_segments: plain_segments(inner_text),
                media: Vec::new(),
            },
            quote: None,
        })),
    }
}

pub fn sample_quote_post(
    post_id: u64,
    timestamp_ms: i64,
    user_id: u64,
    text: &str,
    quote_id: u64,
    quote_user_id: u64,
    quote_text: &str,
) -> XPost {
    XPost {
        content: XPostContent {
            post_id,
            timestamp_ms: ts(timestamp_ms),
            x_user_id: user_id,
            text_segments: plain_segments(text),
            media: Vec::new(),
        },
        edit_root_id: post_id,
        is_self_thread: false,
        is_backfill: false,
        stage: 1,
        reference: Some(XPostReference::Quote(XPostContent {
            post_id: quote_id,
            timestamp_ms: ts(timestamp_ms - 10_000),
            x_user_id: quote_user_id,
            text_segments: plain_segments(quote_text),
            media: Vec::new(),
        })),
    }
}

pub fn make_500_posts(now_ms: i64) -> (Vec<XPost>, Vec<XUserProfile>) {
    let mut profiles = Vec::with_capacity(12);
    for uid in 1..=12_u64 {
        profiles.push(sample_profile(
            uid,
            &format!("trader_{uid}"),
            &format!("Trader {uid}"),
        ));
    }
    let mut posts = Vec::with_capacity(500);
    for i in 0..500_u64 {
        let post_id = 1_000 + i;
        let uid = (i % 12) + 1;
        let ts_ms = now_ms - (500 - i as i64) * 1_000;
        let body = if i.is_multiple_of(3) {
            format!(
                "Macro update #{i} BTC ETF liquidity shift and rate expectations across global desks"
            )
        } else if i % 3 == 1 {
            format!("Alert #{i}: CPI print surprise triggers volatility spike")
        } else {
            format!("Desk note #{i}: steady volume on major venues")
        };
        let mut p = sample_post(post_id, ts_ms, uid, &body);
        if i % 10 == 0 {
            p.content.media.push(XMedia::Image {
                image_url: format_smolstr!("https://pbs.twimg.com/media/{post_id}.png"),
                width: 800,
                height: 600,
            });
        }
        posts.push(p);
    }
    (posts, profiles)
}

pub struct MockLocalTranslator {
    avail_tx: watch::Sender<LocalTranslationStatus>,
    pub calls: Mutex<Vec<(String, Vec<(SmolStr, String)>)>>,
    pub fail_next: AtomicBool,
    pub delay_ms: AtomicU64,
}

impl MockLocalTranslator {
    pub fn new(initial: LocalTranslationStatus) -> Self {
        let (avail_tx, _) = watch::channel(initial);
        Self {
            avail_tx,
            calls: Mutex::new(Vec::new()),
            fail_next: AtomicBool::new(false),
            delay_ms: AtomicU64::new(0),
        }
    }

    pub fn set_availability(&self, next: LocalTranslationStatus) {
        let _ = self.avail_tx.send_replace(next);
    }

    pub fn call_count(&self) -> usize {
        self.calls.lock().expect("lock").len()
    }
}

impl LocalTranslationService for MockLocalTranslator {
    fn status(&self) -> LocalTranslationStatus {
        *self.avail_tx.borrow()
    }

    fn subscribe_status(&self) -> watch::Receiver<LocalTranslationStatus> {
        self.avail_tx.subscribe()
    }
}

impl LocalTranslator for MockLocalTranslator {
    fn translate_batch<'a>(
        &'a self,
        target_language: &'a str,
        items: Vec<(SmolStr, String)>,
    ) -> BoxFuture<'a, Result<Vec<(SmolStr, String)>, SmolStr>> {
        self.calls
            .lock()
            .expect("lock")
            .push((target_language.to_owned(), items.clone()));
        let fail = self.fail_next.load(Ordering::Acquire);
        let delay = self.delay_ms.load(Ordering::Acquire);
        Box::pin(async move {
            if delay > 0 {
                tokio::time::sleep(Duration::from_millis(delay)).await;
            }
            if fail {
                return Err(SmolStr::new_static("mock translation error"));
            }
            Ok(items
                .into_iter()
                .map(|(k, v)| (k, format!("[{target_language}] {v}")))
                .collect())
        })
    }
}

pub fn setup_hub(
    posts: Vec<XPost>,
    profiles: Vec<XUserProfile>,
    selections: Vec<XSelection>,
) -> Arc<InMemoryKytrixHub> {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session(10)));
    {
        let mut st = hub.state.write();
        st.x_selections = Ok(selections);
        st.x_posts = Ok(XPostsBatch { posts, profiles });
    }
    hub
}

pub fn push_live_post(hub: &InMemoryKytrixHub, post: XPost, profiles: Vec<XUserProfile>) {
    let st = hub.state.read();
    for prod in &st.x_producers {
        let _ = prod.try_push(XFeedEvent::Post {
            post: post.clone(),
            profiles: profiles.clone(),
        });
    }
}

pub fn make_x_feed_harness(
    hub: Arc<InMemoryKytrixHub>,
    clock: Arc<ManualXFeedClock>,
    audio: Arc<AudioHub>,
    translator: Option<Arc<dyn LocalTranslationService>>,
    config: XFeedConfig,
    size: (f32, f32),
    account_id: Option<&str>,
) -> WidgetHarness {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<XFeedWidget>()
        .expect("register x_feed");
    let pane_id = PaneId::generate();
    let pane = PaneSpec {
        id: pane_id,
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new(XFeedWidget::DESCRIPTOR.id.as_str()),
            config: Some(VersionedWidgetConfig::encode(&config).expect("encode config")),
        },
        follow_group: None,
    };
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("XFeedTest"),
            layout: WorkspaceLayout::Pane { pane },
        }],
        widget_defaults: Default::default(),
    };
    let acct = account_id.map(SmolStr::new);
    WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(size.0), px(size.1)),
        HeadlessBackend::Auto,
        move |_, services, host| {
            host.account.set(acct);
            services.insert::<dyn KytrixDataSource>(Arc::clone(&hub) as Arc<dyn KytrixDataSource>);
            services.insert::<dyn MediaStore>(Arc::clone(&hub) as Arc<dyn MediaStore>);
            services.insert::<dyn XFeedClock>(Arc::clone(&clock) as Arc<dyn XFeedClock>);
            services.insert(audio);
            if let Some(tr) = translator {
                services.insert::<dyn LocalTranslationService>(tr);
            }
        },
    )
}

pub fn make_two_pane_harness(
    hub: Arc<InMemoryKytrixHub>,
    clock: Arc<ManualXFeedClock>,
    audio: Arc<AudioHub>,
    cfg_left: XFeedConfig,
    cfg_right: XFeedConfig,
) -> (WidgetHarness, PaneId, PaneId) {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<XFeedWidget>()
        .expect("register x_feed");
    let left_id = PaneId::generate();
    let right_id = PaneId::generate();
    let left_pane = PaneSpec {
        id: left_id.clone(),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new(XFeedWidget::DESCRIPTOR.id.as_str()),
            config: Some(VersionedWidgetConfig::encode(&cfg_left).expect("encode left")),
        },
        follow_group: None,
    };
    let right_pane = PaneSpec {
        id: right_id.clone(),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new(XFeedWidget::DESCRIPTOR.id.as_str()),
            config: Some(VersionedWidgetConfig::encode(&cfg_right).expect("encode right")),
        },
        follow_group: None,
    };
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("XFeedTwoPaneTest"),
            layout: WorkspaceLayout::Split {
                orientation: SplitOrientation::Horizontal,
                ratio: SplitRatio::HALF,
                head: Box::new(WorkspaceLayout::Pane { pane: left_pane }),
                tail: Box::new(WorkspaceLayout::Pane { pane: right_pane }),
            },
        }],
        widget_defaults: Default::default(),
    };
    let harness = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(1280.0), px(760.0)),
        HeadlessBackend::Auto,
        move |_, services, host| {
            host.account.set(Some(SmolStr::new_static("acct_1")));
            services.insert::<dyn KytrixDataSource>(Arc::clone(&hub) as Arc<dyn KytrixDataSource>);
            services.insert::<dyn MediaStore>(Arc::clone(&hub) as Arc<dyn MediaStore>);
            services.insert::<dyn XFeedClock>(Arc::clone(&clock) as Arc<dyn XFeedClock>);
            services.insert(audio);
        },
    );
    (harness, left_id, right_id)
}

pub fn widget_ref(h: &WidgetHarness) -> &XFeedWidget {
    h.manager
        .stage()
        .pane_widget_ref::<XFeedWidget>(&h.primary_pane)
        .expect("x_feed widget mounted")
}

pub fn pane_widget_ref<'a>(h: &'a WidgetHarness, pane_id: &PaneId) -> &'a XFeedWidget {
    h.manager
        .stage()
        .pane_widget_ref::<XFeedWidget>(pane_id)
        .expect("x_feed pane widget mounted")
}

pub fn wait_until_loaded(h: &mut WidgetHarness) {
    h.pump_until(Duration::from_secs(3), |harness| {
        let w = widget_ref(harness);
        !w.engine().is_empty() && w.selections().is_some()
    });
    h.pump_until_idle(80);
}

pub fn is_descendant(window: &ui::app::Window, mut node: NodeId, ancestor: NodeId) -> bool {
    loop {
        if node == ancestor {
            return true;
        }
        let Some(parent) = window.parent(node) else {
            return false;
        };
        node = parent;
    }
}

pub fn click_text_in_subtree(h: &mut WidgetHarness, root: NodeId, needle: &str) {
    let node = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && is_descendant(h.window(), n.id, root)
                && n.text.as_deref().is_some_and(|t| t.contains(needle))
        })
        .unwrap_or_else(|| panic!("no visible text {needle:?} in subtree {root:?}"));
    let r = h.visual_rect_of(node.id);
    h.click(
        r.origin.x.value() + r.size.width.value() * 0.5,
        r.origin.y.value() + r.size.height.value() * 0.5,
    );
    h.pump_frames(6, 16.6);
}

pub fn find_slot_for_tweet(h: &WidgetHarness, tweet_id: u64) -> Option<usize> {
    widget_ref(h)
        .view()
        .slot_pool()
        .bound_tweet_ids()
        .iter()
        .position(|&id| id == Some(tweet_id))
}

pub fn visual_rect_in_list(h: &WidgetHarness, node: NodeId) -> (f32, f32, f32, f32) {
    let slot_ty = widget_ref(h)
        .view()
        .slot_pool()
        .slots()
        .iter()
        .find(|s| is_descendant(h.window(), node, s.root()))
        .map_or(0.0, |s| s.translate_y());
    let r = h.rect_of(node);
    (
        r.origin.x.value(),
        r.origin.y.value() + slot_ty,
        r.size.width.value(),
        r.size.height.value(),
    )
}

pub fn slot_visual_center(h: &WidgetHarness, slot_idx: usize) -> (f32, f32) {
    let root = widget_ref(h).view().slot_pool().slots()[slot_idx].root();
    let (x, y, w, height) = visual_rect_in_list(h, root);
    (x + w * 0.5, y + height * 0.5)
}

pub fn click_list_node_visual(h: &mut WidgetHarness, node: NodeId) {
    let (x, y, w, height) = visual_rect_in_list(h, node);
    h.click(x + w * 0.5, y + height * 0.5);
    h.pump_frames(6, 16.6);
}

pub fn hover_list_node_visual(h: &mut WidgetHarness, node: NodeId) {
    let (x, y, w, height) = visual_rect_in_list(h, node);
    h.hover(x + w * 0.5, y + height * 0.5);
    h.pump_frames(4, 16.6);
}

pub fn right_click_point(h: &mut WidgetHarness, x: f32, y: f32) {
    let pos = LogicalPoint::new(px(x), px(y));
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: pos,
            modifiers: Modifiers::empty(),
        },
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: pos,
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerUp {
            position: pos,
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_frames(6, 16.6);
}

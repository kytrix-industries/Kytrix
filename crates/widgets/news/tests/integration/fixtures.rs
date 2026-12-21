use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use audio::{
    catalog::preset_index,
    hub::AudioHub,
    types::{AudioPolicyConfig, CueRoute},
};
use data_core::{
    download::{BoxFuture, LocalTranslationService, LocalTranslationStatus, LocalTranslator},
    time::UnixMillis,
};
use kytrix_model::{
    domains::{NewsEvent, NewsItem, NewsKind, NewsSource},
    memory::InMemoryKytrixHub,
    ports::KytrixDataSource,
    session::{PlanCode, PlanFeatures, SessionEntitlements},
};
use platform_audio::api::MemoryAudioBackend;
use smol_str::{SmolStr, format_smolstr};
use tokio::sync::watch;
use ui::{
    app::Window,
    event::{InputKind, Modifiers, PointerButton},
    headless::HeadlessBackend,
    math::{LogicalPoint, LogicalSize, px},
    tree::NodeId,
};
use widget::{
    contract::Widget,
    headless::harness::WidgetHarness,
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION,
        WorkspaceEntry, WorkspaceId, WorkspaceLayout, WorkspacesDocument,
    },
    registry::WidgetRegistry,
};
use widget_news::{
    clock::{ManualNewsClock, NewsClock},
    config::NewsConfig,
    sound::NEWS_SOUND_CUES,
    widget::NewsWidget,
};

pub fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms).expect("valid unix millis")
}

pub fn default_now_ms() -> UnixMillis {
    ts(1_750_000_000_000)
}

pub fn make_test_audio_hub() -> Arc<AudioHub> {
    let initial_cues = NEWS_SOUND_CUES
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

pub fn entitled_session(news_enabled: bool) -> SessionEntitlements {
    SessionEntitlements {
        revision: 1,
        plan: PlanCode::Pro,
        features: PlanFeatures {
            economic_calendar: true,
            news: news_enabled,
            crypto_etf: true,
            fear_and_greed: true,
            pentagon_pizza_index: true,
            shipping_chokepoints: true,
            market_indices: 10,
            ethereum_wallet: 10,
            solana_wallet: 10,
            x_feed: 10,
        },
        next_change_at: None,
    }
}

pub struct MockLocalTranslationService {
    status_tx: watch::Sender<LocalTranslationStatus>,
    calls: AtomicUsize,
    last_items: Mutex<Vec<(SmolStr, String)>>,
    delay: Mutex<Option<Duration>>,
    fail_with: Mutex<Option<SmolStr>>,
}

impl MockLocalTranslationService {
    pub fn new(initial: LocalTranslationStatus) -> Self {
        let (status_tx, _) = watch::channel(initial);
        Self {
            status_tx,
            calls: AtomicUsize::new(0),
            last_items: Mutex::new(Vec::new()),
            delay: Mutex::new(None),
            fail_with: Mutex::new(None),
        }
    }

    pub fn set_status(&self, status: LocalTranslationStatus) {
        let _ = self.status_tx.send(status);
    }

    pub fn set_delay(&self, delay: Option<Duration>) {
        *self.delay.lock().expect("delay lock") = delay;
    }

    pub fn set_fail(&self, err: Option<&str>) {
        *self.fail_with.lock().expect("fail lock") = err.map(SmolStr::new);
    }

    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::Acquire)
    }

    pub fn reset_calls(&self) {
        self.calls.store(0, Ordering::Release);
        self.last_items.lock().expect("items lock").clear();
    }

    pub fn last_items(&self) -> Vec<(SmolStr, String)> {
        self.last_items.lock().expect("items lock").clone()
    }
}

impl LocalTranslator for MockLocalTranslationService {
    fn translate_batch<'a>(
        &'a self,
        target_language: &'a str,
        items: Vec<(SmolStr, String)>,
    ) -> BoxFuture<'a, Result<Vec<(SmolStr, String)>, SmolStr>> {
        self.calls.fetch_add(1, Ordering::AcqRel);
        *self.last_items.lock().expect("items lock") = items.clone();
        let delay = *self.delay.lock().expect("delay lock");
        let fail_with = self.fail_with.lock().expect("fail lock").clone();
        let lang = target_language.to_owned();
        Box::pin(async move {
            if let Some(d) = delay {
                tokio::time::sleep(d).await;
            }
            if let Some(err) = fail_with {
                return Err(err);
            }
            Ok(items
                .into_iter()
                .map(|(k, v)| (k, format!("[TR:{lang}] {v}")))
                .collect())
        })
    }
}

impl LocalTranslationService for MockLocalTranslationService {
    fn status(&self) -> LocalTranslationStatus {
        *self.status_tx.borrow()
    }

    fn subscribe_status(&self) -> watch::Receiver<LocalTranslationStatus> {
        self.status_tx.subscribe()
    }
}

pub struct NewsItemBuilder {
    item: NewsItem,
}

impl NewsItemBuilder {
    pub fn new(id: &str, ts_ms: i64, content: &str) -> Self {
        Self {
            item: NewsItem {
                id: SmolStr::new(id),
                kind: NewsKind::General,
                source: NewsSource::Telegram,
                channel: Some(SmolStr::new_static("AlphaWire")),
                title: None,
                content: SmolStr::new(content),
                url: None,
                published_at_ms: ts(ts_ms),
            },
        }
    }

    pub fn kind(mut self, kind: NewsKind) -> Self {
        self.item.kind = kind;
        self
    }

    pub fn source(mut self, source: NewsSource) -> Self {
        self.item.source = source;
        self
    }

    pub fn channel(mut self, channel: Option<&str>) -> Self {
        self.item.channel = channel.map(SmolStr::new);
        self
    }

    pub fn title(mut self, title: Option<&str>) -> Self {
        self.item.title = title.map(SmolStr::new);
        self
    }

    pub fn url(mut self, url: Option<&str>) -> Self {
        self.item.url = url.map(SmolStr::new);
        self
    }

    pub fn build(self) -> NewsItem {
        self.item
    }
}

pub fn make_1k_news(now_ms: UnixMillis) -> Vec<NewsItem> {
    let base = now_ms.as_i64();
    let channels = [
        "AlphaWire",
        "BlockDesk",
        "MacroPulse",
        "FinJuice",
        "FedWatch",
        "ChainAlert",
    ];
    let kinds = [NewsKind::General, NewsKind::Crypto, NewsKind::Political];
    let sources = [NewsSource::Telegram, NewsSource::FinancialJuice];
    let topics = [
        "Federal Reserve officials discuss inflation trajectory and Treasury liquidity conditions",
        "Bitcoin spot ETF net inflows accelerate across institutional custody desks today",
        "European Central Bank policymakers signal cautious data-dependent rate stance",
        "Senate banking committee schedules digital asset market structure markup session",
        "Crude oil futures edge higher following Red Sea shipping lane disruption reports",
        "Treasury yields steady ahead of core PCE deflator and nonfarm payrolls release",
    ];

    let mut out = Vec::with_capacity(1_000);
    for i in 0..1_000usize {
        let ts_ms = if i < 600 {
            base - ((i as i64) * 35_000 + 30_000)
        } else {
            base - 86_400_000 - (((i - 600) as i64) * 60_000)
        };
        let kind = kinds[i % kinds.len()];
        let source = sources[i % sources.len()];
        let channel = channels[i % channels.len()];
        let topic = topics[(i / 3) % topics.len()];
        let prefix = if i % 25 == 0 {
            "[BREAKING] "
        } else if source == NewsSource::FinancialJuice && i % 30 == 1 {
            "*"
        } else {
            ""
        };
        let title = (i % 8 == 0).then(|| format_smolstr!("Headline #{i:04}"));
        let url = (i % 7 == 0).then(|| format_smolstr!("https://example.com/news/{i}"));
        let content = format_smolstr!("{prefix}{topic} item #{i:04}");
        out.push(NewsItem {
            id: format_smolstr!("nw_{i:04}"),
            kind,
            source,
            channel: Some(SmolStr::new_static(channel)),
            title,
            content,
            url,
            published_at_ms: ts(ts_ms),
        });
    }
    out
}

pub fn setup_hub() -> Arc<InMemoryKytrixHub> {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session(true)));
    hub
}

pub fn push_news_snapshot(hub: &InMemoryKytrixHub, items: Vec<NewsItem>) {
    let st = hub.state.read();
    for prod in &st.news_producers {
        let _ = prod.try_push(NewsEvent::Snapshot(items.clone()));
    }
}

pub fn push_news_item(hub: &InMemoryKytrixHub, item: NewsItem) {
    let st = hub.state.read();
    for prod in &st.news_producers {
        let _ = prod.try_push(NewsEvent::Item(item.clone()));
    }
}

pub fn make_news_harness(
    hub: Arc<InMemoryKytrixHub>,
    clock: Arc<ManualNewsClock>,
    audio: Arc<AudioHub>,
    translator: Option<Arc<MockLocalTranslationService>>,
    config: NewsConfig,
    size: (f32, f32),
    account_id: Option<&str>,
) -> WidgetHarness {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<NewsWidget>()
        .expect("register news");
    let pane_id = PaneId::generate();
    let pane = PaneSpec {
        id: pane_id,
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new(NewsWidget::DESCRIPTOR.id.as_str()),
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
            name: SmolStr::new_static("NewsTest"),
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
            services.insert::<dyn NewsClock>(Arc::clone(&clock) as Arc<dyn NewsClock>);
            services.insert(audio);
            if let Some(tr) = translator {
                services
                    .insert::<dyn LocalTranslationService>(tr as Arc<dyn LocalTranslationService>);
            }
        },
    )
}

pub fn widget_ref(h: &WidgetHarness) -> &NewsWidget {
    h.manager
        .stage()
        .pane_widget_ref::<NewsWidget>(&h.primary_pane)
        .expect("news widget mounted")
}

pub fn wait_for_subscription(h: &mut WidgetHarness, hub: &InMemoryKytrixHub, expected_len: usize) {
    h.pump_until(Duration::from_secs(3), |_| {
        hub.state.read().news_producers.len() >= expected_len
    });
}

pub fn wait_for_items(h: &mut WidgetHarness, min_items: usize) {
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).engine().items.len() >= min_items
    });
    h.pump_until_idle(60);
}

pub fn is_descendant(window: &Window, mut node: NodeId, ancestor: NodeId) -> bool {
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

pub fn node_visual_center(h: &WidgetHarness, node: NodeId) -> (f32, f32) {
    let r = h.rect_of(node);
    let mut tx = 0.0f32;
    let mut ty = 0.0f32;
    let mut cur = node;
    loop {
        let m = h.window().node_motion(cur);
        tx += m.translate.x;
        ty += m.translate.y;
        let Some(parent) = h.window().parent(cur) else {
            break;
        };
        let off = h.window().scroll_offset(parent);
        tx -= off.x.0;
        ty -= off.y.0;
        cur = parent;
    }
    (
        r.origin.x.value() + tx + r.size.width.value() * 0.5,
        r.origin.y.value() + ty + r.size.height.value() * 0.5,
    )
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
        .unwrap_or_else(|| panic!("no text node containing {needle:?} inside {root:?}"));
    let (cx, cy) = node_visual_center(h, node.id);
    h.click(cx, cy);
    h.pump_frames(6, 16.6);
}

pub fn find_slot_for_wire(h: &WidgetHarness, wire_id: &str) -> Option<usize> {
    let view = widget_ref(h).view()?;
    (0..view.row_slot_count()).find(|&idx| view.row_slot_wire_id(idx).as_deref() == Some(wire_id))
}

pub fn first_visible_item_slot(h: &WidgetHarness) -> usize {
    let view = widget_ref(h).view().expect("view");
    let vp = h.rect_of(view.rows_viewport());
    let vp_top = vp.origin.y.value();
    let vp_bottom = vp_top + vp.size.height.value();
    (0..view.row_slot_count())
        .filter(|&idx| view.row_slot_wire_id(idx).is_some())
        .filter_map(|idx| {
            let (_, y, _, height) = slot_visual_rect(h, idx);
            let cy = y + height * 0.5;
            (cy >= vp_top + 1.0 && cy <= vp_bottom - 1.0).then_some((y, idx))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, idx)| idx)
        .or_else(|| (0..view.row_slot_count()).find(|&idx| view.row_slot_wire_id(idx).is_some()))
        .expect("visible item slot")
}

pub fn slot_visual_rect(h: &WidgetHarness, slot_idx: usize) -> (f32, f32, f32, f32) {
    let view = widget_ref(h).view().expect("view");
    let root = view.row_slot_root(slot_idx).expect("slot root");
    let layer_ty = h.window().node_motion(view.rows_layer()).translate.y;
    let slot_ty = h.window().node_motion(root).translate.y;
    let r = h.rect_of(root);
    (
        r.origin.x.value(),
        r.origin.y.value() + layer_ty + slot_ty,
        r.size.width.value(),
        r.size.height.value(),
    )
}

pub fn slot_visual_center(h: &WidgetHarness, slot_idx: usize) -> (f32, f32) {
    let (x, y, w, height) = slot_visual_rect(h, slot_idx);
    (x + w * 0.5, y + height * 0.5)
}

pub fn click_slot_visual(h: &mut WidgetHarness, slot_idx: usize) {
    let (sx, sy) = slot_visual_center(h, slot_idx);
    h.click(sx, sy);
    h.pump_until_idle(40);
}

pub fn right_click_slot(h: &mut WidgetHarness, slot_idx: usize) {
    let (sx, sy) = slot_visual_center(h, slot_idx);
    let pos = LogicalPoint::new(px(sx), px(sy));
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
    h.pump_until_idle(40);
}

pub fn wheel_feed_down(h: &mut WidgetHarness, steps: usize, step_dy: f32) {
    let slot = first_visible_item_slot(h);
    let (sx, sy) = slot_visual_center(h, slot);
    for _ in 0..steps {
        h.wheel_px(sx, sy, 0.0, step_dy, Modifiers::empty());
    }
}

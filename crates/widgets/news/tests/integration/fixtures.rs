use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use ahash::AHashMap;
use audio::{
    catalog::preset_index,
    hub::AudioHub,
    types::{AudioPolicyConfig, CueRoute},
};
use data_core::{
    download::BoxFuture,
    time::UnixMillis,
    translation::{LocalTranslationService, LocalTranslationStatus, LocalTranslator},
};
use kytrix_model::{
    domains::{NewsEvent, NewsItem, NewsKind},
    memory::InMemoryKytrixHub,
    ports::KytrixDataSource,
    session::{PlanCode, PlanFeatures, SessionEntitlements},
};
use platform_audio::api::MemoryAudioBackend;
use smol_str::{SmolStr, format_smolstr};
use tokio::sync::watch;
use ui::{
    app::Window,
    event::{InputKind, KeyCode, Modifiers, PointerButton},
    headless::{DomDumpNode, HeadlessBackend, dump_dom_nodes, node_text_style},
    math::{LogicalPoint, LogicalSize, px},
    style::Clip,
    text::shaper::TextShaper,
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
    config::{NewsConfig, NewsViewMode},
    sound::NEWS_SOUND_CUES,
    toolbar::ToolbarPopoverKind,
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
    ensure_calls: AtomicUsize,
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
            ensure_calls: AtomicUsize::new(0),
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

    pub fn ensure_calls(&self) -> usize {
        self.ensure_calls.load(Ordering::Acquire)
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

    fn ensure_model_loaded(&self) -> LocalTranslationStatus {
        self.ensure_calls.fetch_add(1, Ordering::AcqRel);
        let current = *self.status_tx.borrow();
        if matches!(
            current,
            LocalTranslationStatus::Standby
                | LocalTranslationStatus::Failed
                | LocalTranslationStatus::ModelFileMissing
        ) {
            let _ = self.status_tx.send(LocalTranslationStatus::Loading);
            LocalTranslationStatus::Loading
        } else {
            current
        }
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
        "MacroDesk",
        "FedWatch",
        "ChainAlert",
    ];
    let kinds = [NewsKind::General, NewsKind::Crypto, NewsKind::Political];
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
        let channel = channels[i % channels.len()];
        let topic = topics[(i / 3) % topics.len()];
        let prefix = if i % 25 == 0 {
            "[BREAKING] "
        } else if i % 30 == 1 {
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
        hub.state
            .read()
            .news_producers
            .iter()
            .filter(|p| !p.is_closed())
            .count()
            >= expected_len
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

pub fn node_by_a11y_label(h: &WidgetHarness, label_needle: &str) -> NodeId {
    h.dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_label
                    .as_deref()
                    .is_some_and(|l| l.contains(label_needle))
        })
        .unwrap_or_else(|| panic!("no visible a11y node containing {label_needle:?}"))
        .id
}

pub fn open_toolbar_popover(h: &mut WidgetHarness, kind: ToolbarPopoverKind) -> NodeId {
    let view = widget_ref(h).view().expect("view");
    if view.active_toolbar_popover_kind() == Some(kind)
        && let Some(panel) = view.active_toolbar_popover_panel()
    {
        return panel;
    }
    if view.active_toolbar_popover_panel().is_some() {
        close_toolbar_popover(h);
    }
    let view = widget_ref(h).view().expect("view");
    let btn = match kind {
        ToolbarPopoverKind::Filter => view.filter_trigger_node(),
        ToolbarPopoverKind::Alerts => view.alerts_trigger_node(),
        ToolbarPopoverKind::Ai => view.ai_trigger_node(),
    };
    h.click_node(btn);
    h.pump_until_idle(60);
    let view = widget_ref(h).view().expect("view");
    assert_eq!(view.active_toolbar_popover_kind(), Some(kind));
    view.active_toolbar_popover_panel()
        .expect("toolbar popover open")
}

pub fn close_toolbar_popover(h: &mut WidgetHarness) {
    if widget_ref(h)
        .view()
        .and_then(|v| v.active_toolbar_popover_panel())
        .is_some()
    {
        h.key_tap(KeyCode::Escape, Modifiers::empty());
        h.pump_until_idle(60);
    }
}

pub fn select_view_mode(h: &mut WidgetHarness, mode: NewsViewMode) {
    let idx = match mode {
        NewsViewMode::Feed => 0,
        NewsViewMode::Headlines => 1,
    };
    let btn = widget_ref(h).view().expect("view").view_mode_buttons()[idx];
    h.click_node(btn);
    h.pump_until_idle(60);
}

pub fn click_switch_in_popover(h: &mut WidgetHarness, popover_panel: NodeId, a11y_label: &str) {
    let nodes = h.dom_nodes();
    let label_node = nodes
        .iter()
        .find(|n| {
            n.visible
                && n.kind == "Text"
                && is_descendant(h.window(), n.id, popover_panel)
                && n.text.as_deref() == Some(a11y_label)
        })
        .unwrap_or_else(|| {
            panic!("no visible SettingRow label {a11y_label:?} inside {popover_panel:?}")
        })
        .id;
    let switch_node = nodes
        .iter()
        .find(|n| {
            n.visible
                && is_descendant(h.window(), n.id, popover_panel)
                && n.a11y_role == Some(accesskit::Role::Switch)
                && n.a11y_label.as_deref() == Some(a11y_label)
        })
        .unwrap_or_else(|| {
            panic!("no visible Switch with a11y_label {a11y_label:?} inside {popover_panel:?}")
        })
        .id;
    let lr = h.rect_of(label_node);
    let sr = h.rect_of(switch_node);
    assert!(
        lr.origin.x.value() + lr.size.width.value() <= sr.origin.x.value() + 1.0,
        "SettingRow label {a11y_label:?} overlaps switch: label={lr:?} switch={sr:?}"
    );
    let l_cy = lr.origin.y.value() + lr.size.height.value() * 0.5;
    let s_cy = sr.origin.y.value() + sr.size.height.value() * 0.5;
    assert!(
        (l_cy - s_cy).abs() < 8.0,
        "SettingRow label {a11y_label:?} misaligned with switch: l_cy={l_cy:.1} s_cy={s_cy:.1}"
    );
    let (cx, cy) = node_visual_center(h, switch_node);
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
    h.pump_until_idle(160);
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

fn painted_unclipped_rect(window: &Window, node: NodeId) -> [f32; 4] {
    let geom = window.node_geometry(node).expect("node geometry");
    let wr = geom.world_rect;
    let mut tx = 0.0f32;
    let mut ty = 0.0f32;
    let mut sx = 0.0f32;
    let mut sy = 0.0f32;
    let mut cur = Some(node);
    let mut is_self = true;
    while let Some(anc) = cur {
        let m = window.node_motion(anc);
        tx += m.translate.x;
        ty += m.translate.y;
        if !is_self {
            let off = window.scroll_offset(anc);
            sx += off.x.0;
            sy += off.y.0;
        }
        is_self = false;
        cur = window.parent(anc);
    }
    let x0 = wr.origin.x.value() + tx - sx;
    let y0 = wr.origin.y.value() + ty - sy;
    [
        x0,
        y0,
        x0 + wr.size.width.value(),
        y0 + wr.size.height.value(),
    ]
}

fn painted_clipped_rect(window: &Window, node: NodeId) -> Option<[f32; 4]> {
    let mut r = painted_unclipped_rect(window, node);
    let mut cur = window.parent(node);
    while let Some(anc) = cur {
        if let Some(ls) = window.layout_style(anc)
            && matches!(ls.clip, Clip::Bounds | Clip::Rounded(_))
        {
            let cr = painted_unclipped_rect(window, anc);
            r[0] = r[0].max(cr[0]);
            r[1] = r[1].max(cr[1]);
            r[2] = r[2].min(cr[2]);
            r[3] = r[3].min(cr[3]);
        }
        cur = window.parent(anc);
    }
    ((r[2] - r[0]) > 1.0 && (r[3] - r[1]) > 1.0).then_some(r)
}

fn is_motion_visible(window: &Window, mut node: NodeId) -> bool {
    loop {
        if window
            .node_motion(node)
            .opacity
            .is_some_and(|op| op <= 0.001)
        {
            return false;
        }
        let Some(parent) = window.parent(node) else {
            return true;
        };
        node = parent;
    }
}

fn layer_partition(
    window: &Window,
    node_map: &AHashMap<NodeId, DomDumpNode>,
    portal_children: &[NodeId],
    node: NodeId,
) -> (usize, i32) {
    let portal_idx = portal_children
        .iter()
        .position(|&pc| is_descendant(window, node, pc))
        .map_or(0, |idx| idx + 1);
    let mut max_z = 0i32;
    let mut cur = Some(node);
    while let Some(id) = cur {
        if let Some(dn) = node_map.get(&id) {
            max_z = max_z.max(dn.z_index);
            cur = dn.parent;
        } else {
            break;
        }
    }
    (portal_idx, max_z)
}

pub fn find_scroll_viewport(window: &Window, root: NodeId) -> Option<NodeId> {
    if window.scroll_viewport(root).height.0 > 0.5
        || window.scroll_content_size(root).height.0 > 0.5
    {
        return Some(root);
    }
    for child in window.children(root) {
        if let Some(found) = find_scroll_viewport(window, child) {
            return Some(found);
        }
    }
    None
}

pub fn assert_no_painted_text_overflow_or_overlap(h: &WidgetHarness) {
    let window = h.window();
    let all_nodes = dump_dom_nodes(window);
    let node_map: AHashMap<NodeId, DomDumpNode> =
        all_nodes.iter().map(|n| (n.id, n.clone())).collect();
    let portal_children = window.children(window.portal_root());
    let active_portal_layer = if portal_children.is_empty() {
        None
    } else {
        Some(portal_children.len())
    };

    let mut shaper = TextShaper::new();
    shaper.set_locale(window.locale());

    let mut visible_texts: Vec<(NodeId, String, (usize, i32), [f32; 4])> = Vec::new();
    for dn in &all_nodes {
        if !dn.visible || dn.kind != "Text" || !is_motion_visible(window, dn.id) {
            continue;
        }
        let Some(tc) = window.text_content(dn.id) else {
            continue;
        };
        if tc.text.trim().is_empty() {
            continue;
        }
        let Some(geom) = window.node_geometry(dn.id) else {
            continue;
        };
        let Some(clipped) = painted_clipped_rect(window, dn.id) else {
            continue;
        };
        let local_w = geom.local_rect.size.width.0;
        let local_h = geom.local_rect.size.height.0;
        assert!(
            local_w > 1.0 && local_h > 1.0,
            "squished non-empty visible text node {:?} ({:?}): local_w={local_w:.2} local_h={local_h:.2}",
            dn.id,
            tc.text
        );
        let style = node_text_style(window, dn.id).expect("text style");
        let max_w = Some(local_w.max(1.0) + 0.01);
        let shaped = shaper.shape(&tc.text, &tc.spans, &style, max_w);
        assert!(
            shaped.height <= local_h + 1.0,
            "painted text height overflow on {:?} ({:?}): shaped.height={:.2} > local_h={:.2} (local_w={:.2})",
            dn.id,
            tc.text,
            shaped.height,
            local_h,
            local_w
        );
        let part = layer_partition(window, &node_map, &portal_children, dn.id);
        visible_texts.push((dn.id, tc.text.to_string(), part, clipped));
    }

    for i in 0..visible_texts.len() {
        for j in (i + 1)..visible_texts.len() {
            let (id_a, txt_a, part_a, ra) = &visible_texts[i];
            let (id_b, txt_b, part_b, rb) = &visible_texts[j];
            if part_a != part_b {
                continue;
            }
            if let Some(top_portal) = active_portal_layer
                && part_a.0 != 0
                && part_a.0 != top_portal
            {
                continue;
            }
            let ox = ra[2].min(rb[2]) - ra[0].max(rb[0]);
            let oy = ra[3].min(rb[3]) - ra[1].max(rb[1]);
            assert!(
                ox <= 1.0 || oy <= 1.0,
                "overlapping painted texts in layer {:?}: {:?} ({id_a:?} [{:.1},{:.1},{:.1},{:.1}]) vs {:?} ({id_b:?} [{:.1},{:.1},{:.1},{:.1}]) ox={:.2} oy={:.2}",
                part_a,
                txt_a,
                ra[0],
                ra[1],
                ra[2],
                ra[3],
                txt_b,
                rb[0],
                rb[1],
                rb[2],
                rb[3],
                ox,
                oy
            );
        }
    }

    let widget = widget_ref(h);
    if let Some(view) = widget.view() {
        for slot_idx in 0..view.row_slot_count() {
            let Some(slot_root) = view.row_slot_root(slot_idx) else {
                continue;
            };
            let Some(slot_dn) = node_map.get(&slot_root) else {
                continue;
            };
            if !slot_dn.visible || !is_motion_visible(window, slot_root) {
                continue;
            }
            let slot_rect = painted_unclipped_rect(window, slot_root);
            for (tid, txt, _, _) in &visible_texts {
                if !is_descendant(window, *tid, slot_root) {
                    continue;
                }
                let tr = painted_unclipped_rect(window, *tid);
                assert!(
                    tr[1] >= slot_rect[1] - 0.5 && tr[3] <= slot_rect[3] + 0.5,
                    "slot {slot_idx} text {txt:?} escaped vertical slot bounds [{:.1}, {:.1}]: [{:.1}, {:.1}]",
                    slot_rect[1],
                    slot_rect[3],
                    tr[1],
                    tr[3]
                );
            }
        }

        if widget.inspector_open() {
            let insp_root = if view.modal_inspector_open() {
                view.modal_panel_node()
            } else if view.docked_inspector_open() {
                Some(view.inspector_slot_node())
            } else {
                None
            };
            if let Some(insp_node) = insp_root
                && let Some(vp) = find_scroll_viewport(window, insp_node)
                && let Some(&content_col) = window.children(vp).first()
            {
                let mut child_rects = Vec::new();
                for child in window.children(content_col) {
                    if let Some(dn) = node_map.get(&child)
                        && dn.visible
                        && is_motion_visible(window, child)
                    {
                        child_rects.push((child, painted_unclipped_rect(window, child)));
                    }
                }
                let mut cumulative_h = 0.0f32;
                for (idx, (cid, r)) in child_rects.iter().enumerate() {
                    cumulative_h += (r[3] - r[1]).max(0.0);
                    if idx > 0 {
                        let (prev_id, prev_r) = &child_rects[idx - 1];
                        assert!(
                            prev_r[3] <= r[1] + 0.5,
                            "inspector children overlap or out-of-order: {prev_id:?} bottom={:.2} > {cid:?} top={:.2}",
                            prev_r[3],
                            r[1]
                        );
                    }
                }
                let content_sz = window.scroll_content_size(vp);
                assert!(
                    content_sz.height.0 + 0.5 >= cumulative_h,
                    "inspector scroll_content_size height {:.2} < cumulative child height {:.2}",
                    content_sz.height.0,
                    cumulative_h
                );
            }
        }
    }
}

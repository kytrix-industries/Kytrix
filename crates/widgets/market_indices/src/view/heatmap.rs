use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use ahash::AHashMap;
use i18n::locale::Locale;
use kytrix_model::domains::MarketIndexAssetClass;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    app::Window,
    context::UiContext,
    controls::{
        icon::IconName,
        surface::EmptyState,
        treemap::{
            TreemapCallbacks, TreemapClickCallback, TreemapColorValue, TreemapContextMenuCallback,
            TreemapFitMode, TreemapGroup, TreemapHoverCallback, TreemapItem, TreemapPool,
        },
    },
    interaction::{EventPhase, Propagation, RoutedEvent},
    math::{LogicalEdges, LogicalPoint, LogicalSize, clamp_f64, px},
    runtime::types::Dispatcher,
    style::{LayoutStyle, VisualStyle},
    theme::Theme,
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::{
    config::HeatmapSizing,
    engine::MarketIndicesEngine,
    format::{format_change_pct, format_compare_value, format_price},
    model::{CategoryIdx, TopicIdx},
    view::actions::{ActionSink, ViewAction, push_action},
};

const WEIGHT_FLOOR: f64 = 0.05;
const WEIGHT_CEIL: f64 = 100.0;
const WEIGHT_COOLDOWN_MS: i64 = 1000;
const WEIGHT_HYSTERESIS_REL: f64 = 0.12;
const WEIGHT_HYSTERESIS_ABS: f64 = 0.05;
const POINTER_MOVE_EPSILON_PX: f32 = 1.0;

#[derive(Clone, Copy, Debug)]
pub struct HeatmapSyncOptions {
    pub now_ms: i64,
    pub hovered_topic: Option<TopicIdx>,
    pub stage_size: LogicalSize,
}

#[derive(Clone, Debug)]
struct CachedHeatmapItem {
    quote_ver: u64,
    is_zh: bool,
    weight_bits: u64,
    item: TreemapItem,
}

pub struct HeatmapViewDom {
    root: NodeId,
    stage_inner: NodeId,
    treemap_pool: TreemapPool,
    empty_wrap: NodeId,
    empty_title_node: NodeId,
    treemap_items: Vec<TreemapItem>,
    treemap_groups: Vec<TreemapGroup>,
    buckets_scratch: Vec<Vec<TopicIdx>>,
    uncat_scratch: Vec<TopicIdx>,
    item_cache: AHashMap<TopicIdx, CachedHeatmapItem>,
    tile_topics: Rc<RefCell<Vec<TopicIdx>>>,
    hovered_tile_cell: Rc<Cell<Option<usize>>>,
    last_pointer_pos_cell: Rc<Cell<Option<LogicalPoint>>>,
    stage_size_cell: Rc<Cell<Option<LogicalSize>>>,
    committed_weights: AHashMap<TopicIdx, f64>,
    last_weight_commit_ms: i64,
    last_sizing: Option<HeatmapSizing>,
    treemap_visible: bool,
    empty_visible: bool,
    last_empty_text: SmolStr,
    visible: bool,
}

impl HeatmapViewDom {
    pub fn mount(
        parent: NodeId,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        actions: &ActionSink,
        dispatcher: &Dispatcher,
    ) -> Self {
        let root = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .padding(LogicalEdges::all(px(1.0)))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let stage_inner = ctx.mount_box(
            root,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let stage_size_cell: Rc<Cell<Option<LogicalSize>>> = Rc::new(Cell::new(None));
        let ss_obs = Rc::clone(&stage_size_cell);
        let a_hm = Rc::clone(actions);
        let d_hm = dispatcher.clone();
        ctx.window.on_layout_change(stage_inner, move |geom, _| {
            let s = geom.world_rect.size;
            if s.is_finite() && s.width.0 > 1.0 && s.height.0 > 1.0 {
                let changed = ss_obs.get().is_none_or(|prev| {
                    (s.width.0 - prev.width.0).abs() > 0.25
                        || (s.height.0 - prev.height.0).abs() > 0.25
                });
                if changed {
                    ss_obs.set(Some(s));
                    push_action(&a_hm, &d_hm, ViewAction::HeatmapViewportResized);
                }
            }
        });

        let tile_topics: Rc<RefCell<Vec<TopicIdx>>> = Rc::new(RefCell::new(Vec::new()));
        let hovered_tile_cell: Rc<Cell<Option<usize>>> = Rc::new(Cell::new(None));
        let last_pointer_pos_cell: Rc<Cell<Option<LogicalPoint>>> = Rc::new(Cell::new(None));

        let a_hov = Rc::clone(actions);
        let d_hov = dispatcher.clone();
        let tt_hov = Rc::clone(&tile_topics);
        let ht_hov = Rc::clone(&hovered_tile_cell);
        let lp_hov = Rc::clone(&last_pointer_pos_cell);
        let on_hover: TreemapHoverCallback = Rc::new(RefCell::new(move |idx: Option<usize>| {
            if ht_hov.replace(idx) == idx {
                return;
            }
            if idx.is_none() {
                lp_hov.set(None);
            }
            let topic = idx.and_then(|i| tt_hov.borrow().get(i).copied());
            let pt = lp_hov.get();
            push_action(
                &a_hov,
                &d_hov,
                ViewAction::HoverTopic {
                    topic,
                    anchor: None,
                    point: pt,
                    enable_preview: true,
                },
            );
        }));

        let a_clk = Rc::clone(actions);
        let d_clk = dispatcher.clone();
        let tt_clk = Rc::clone(&tile_topics);
        let on_click: TreemapClickCallback = Rc::new(RefCell::new(move |idx: usize| {
            if let Some(&topic) = tt_clk.borrow().get(idx) {
                push_action(&a_clk, &d_clk, ViewAction::InspectTopic(topic));
            }
        }));

        let a_ctx = Rc::clone(actions);
        let d_ctx = dispatcher.clone();
        let tt_ctx = Rc::clone(&tile_topics);
        let on_context_menu: TreemapContextMenuCallback =
            Rc::new(RefCell::new(move |idx: usize, pos: LogicalPoint| {
                if let Some(&topic) = tt_ctx.borrow().get(idx) {
                    push_action(&a_ctx, &d_ctx, ViewAction::OpenContextMenu { topic, pos });
                }
            }));

        let mut treemap_pool = TreemapPool::mount(
            ctx,
            stage_inner,
            TreemapCallbacks {
                on_hover: Some(on_hover),
                on_click: Some(on_click),
                on_context_menu: Some(on_context_menu),
                on_group_click: None,
            },
        );
        treemap_pool.set_visible(ctx.window, false);
        let treemap_root = treemap_pool.root();

        let a_lv = Rc::clone(actions);
        let d_lv = dispatcher.clone();
        let ht_lv = Rc::clone(&hovered_tile_cell);
        let lp_lv = Rc::clone(&last_pointer_pos_cell);
        ctx.window
            .on_event(treemap_root, EventPhase::Target, move |ev, _| {
                if matches!(ev.event, RoutedEvent::PointerLeave) {
                    let had_h = ht_lv.replace(None).is_some();
                    let had_p = lp_lv.replace(None).is_some();
                    if had_h || had_p {
                        push_action(
                            &a_lv,
                            &d_lv,
                            ViewAction::HoverTopic {
                                topic: None,
                                anchor: None,
                                point: None,
                                enable_preview: true,
                            },
                        );
                    }
                }
                Propagation::Continue
            });

        let a_mv = Rc::clone(actions);
        let d_mv = dispatcher.clone();
        let ht_mv = Rc::clone(&hovered_tile_cell);
        let lp_mv = Rc::clone(&last_pointer_pos_cell);
        let tt_mv = Rc::clone(&tile_topics);
        ctx.window
            .on_event(stage_inner, EventPhase::Capture, move |ev, _| {
                if let RoutedEvent::PointerMove { position, .. } = ev.event
                    && let Some(idx) = ht_mv.get()
                {
                    let moved = lp_mv.get().is_none_or(|prev| {
                        (prev.x.0 - position.x.0).abs() > POINTER_MOVE_EPSILON_PX
                            || (prev.y.0 - position.y.0).abs() > POINTER_MOVE_EPSILON_PX
                    });
                    if moved {
                        lp_mv.set(Some(position));
                        let topic = tt_mv.borrow().get(idx).copied();
                        push_action(
                            &a_mv,
                            &d_mv,
                            ViewAction::HoverTopic {
                                topic,
                                anchor: None,
                                point: Some(position),
                                enable_preview: true,
                            },
                        );
                    }
                }
                Propagation::Continue
            });

        let empty_wrap = ctx.mount_box(
            stage_inner,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let empty_title = lang.text("widget.market_indices.empty_no_matches");
        let empty_root = EmptyState::new(empty_title.clone())
            .icon(Some(IconName::Search))
            .mount(ctx, empty_wrap);
        let empty_title_node = ctx
            .window
            .children(empty_root)
            .into_iter()
            .last()
            .expect("empty state title node");

        Self {
            root,
            stage_inner,
            treemap_pool,
            empty_wrap,
            empty_title_node,
            treemap_items: Vec::with_capacity(64),
            treemap_groups: Vec::with_capacity(16),
            buckets_scratch: Vec::with_capacity(16),
            uncat_scratch: Vec::with_capacity(16),
            item_cache: AHashMap::with_capacity(64),
            tile_topics,
            hovered_tile_cell,
            last_pointer_pos_cell,
            stage_size_cell,
            committed_weights: AHashMap::with_capacity(64),
            last_weight_commit_ms: 0,
            last_sizing: None,
            treemap_visible: false,
            empty_visible: false,
            last_empty_text: empty_title,
            visible: true,
        }
    }

    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn stage_inner(&self) -> NodeId {
        self.stage_inner
    }

    pub const fn treemap_pool(&self) -> &TreemapPool {
        &self.treemap_pool
    }

    pub fn treemap_items(&self) -> &[TreemapItem] {
        &self.treemap_items
    }

    pub fn treemap_groups(&self) -> &[TreemapGroup] {
        &self.treemap_groups
    }

    pub fn tile_topic(&self, idx: usize) -> Option<TopicIdx> {
        self.tile_topics.borrow().get(idx).copied()
    }

    pub fn set_visible(&mut self, window: &mut Window, visible: bool) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        let lay = if visible {
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .padding(LogicalEdges::all(px(1.0)))
                .overflow_hidden()
        } else {
            LayoutStyle::default().display_none()
        };
        let _ = window.set_layout_style(self.root, lay);
        if !visible {
            self.stage_size_cell.set(None);
            self.hovered_tile_cell.set(None);
            self.last_pointer_pos_cell.set(None);
            if self.treemap_visible {
                self.treemap_visible = false;
                self.treemap_pool.set_visible(window, false);
            }
        }
    }

    pub fn set_hovered(&mut self, window: &mut Window, theme: &Theme, topic: Option<TopicIdx>) {
        let hovered_idx =
            topic.and_then(|t| self.tile_topics.borrow().iter().position(|&x| x == t));
        self.treemap_pool
            .set_hovered(window, theme, &self.treemap_items, hovered_idx);
    }

    pub fn sync(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        engine: &MarketIndicesEngine,
        opts: HeatmapSyncOptions,
    ) {
        if !self.visible {
            return;
        }

        let filtered = &engine.projection().filtered_topics;
        if filtered.is_empty() {
            if self.treemap_visible {
                self.treemap_visible = false;
                self.treemap_pool.set_visible(ctx.window, false);
            }
            let msg = lang.text("widget.market_indices.empty_no_matches");
            if !self.empty_visible || self.last_empty_text != msg {
                self.empty_visible = true;
                self.last_empty_text = msg.clone();
                ctx.set_text(self.empty_title_node, msg);
                ctx.set_layout_style(
                    self.empty_wrap,
                    LayoutStyle::default()
                        .column()
                        .fill()
                        .align_center()
                        .justify_center(),
                );
            }
            self.treemap_items.clear();
            self.treemap_groups.clear();
            self.tile_topics.borrow_mut().clear();
            return;
        }

        if self.empty_visible {
            self.empty_visible = false;
            ctx.set_layout_style(self.empty_wrap, LayoutStyle::default().display_none());
        }
        if !self.treemap_visible {
            self.treemap_visible = true;
            self.treemap_pool.set_visible(ctx.window, true);
        }

        let stage_size = self
            .stage_size_cell
            .get()
            .filter(|s| s.is_finite() && s.width.0 > 1.0 && s.height.0 > 1.0)
            .unwrap_or_else(|| {
                let r = ctx.window.node_screen_rect(self.stage_inner);
                if r.size.is_finite() && r.size.width.0 > 1.0 && r.size.height.0 > 1.0 {
                    r.size
                } else if opts.stage_size.is_finite() {
                    LogicalSize::new(
                        px((opts.stage_size.width.0 - 2.0).max(0.0)),
                        px((opts.stage_size.height.0 - 2.0).max(0.0)),
                    )
                } else {
                    LogicalSize::ZERO
                }
            });
        if !(stage_size.is_finite() && stage_size.width.0 > 1.0 && stage_size.height.0 > 1.0) {
            return;
        }

        let sizing = engine.config.heatmap_sizing;
        let sizing_changed = self.last_sizing != Some(sizing);
        self.last_sizing = Some(sizing);

        let cooldown_elapsed = sizing_changed
            || opts.now_ms.saturating_sub(self.last_weight_commit_ms) >= WEIGHT_COOLDOWN_MS
            || self.last_weight_commit_ms == 0;
        let mut any_weight_updated = false;

        let resolve_weight = |topic: TopicIdx,
                              engine: &MarketIndicesEngine,
                              committed: &mut AHashMap<TopicIdx, f64>,
                              any_updated: &mut bool|
         -> f64 {
            match sizing {
                HeatmapSizing::Equal => {
                    committed.insert(topic, 1.0);
                    1.0
                }
                HeatmapSizing::VolatilityWeighted => {
                    let raw = engine
                        .topic(topic)
                        .and_then(|r| r.quote)
                        .map_or(0.0, |q| q.normalized_move.abs());
                    let cand = clamp_f64(raw, WEIGHT_FLOOR, WEIGHT_CEIL);
                    match committed.get(&topic).copied() {
                        None => {
                            committed.insert(topic, cand);
                            *any_updated = true;
                            cand
                        }
                        Some(prev) => {
                            if cooldown_elapsed {
                                let abs_diff = (cand - prev).abs();
                                let rel_diff = abs_diff / prev.max(WEIGHT_FLOOR);
                                if rel_diff >= WEIGHT_HYSTERESIS_REL
                                    && abs_diff >= WEIGHT_HYSTERESIS_ABS
                                {
                                    committed.insert(topic, cand);
                                    *any_updated = true;
                                    return cand;
                                }
                            }
                            prev
                        }
                    }
                }
            }
        };

        self.treemap_items.clear();
        self.treemap_groups.clear();
        let mut ordered_topics = self.tile_topics.borrow_mut();
        ordered_topics.clear();

        if engine.config.group_by_category && !engine.categories().is_empty() {
            let cat_len = engine.categories().len();
            if self.buckets_scratch.len() < cat_len {
                self.buckets_scratch.resize_with(cat_len, Vec::new);
            }
            for bucket in &mut self.buckets_scratch[..cat_len] {
                bucket.clear();
            }
            self.uncat_scratch.clear();
            for &topic in filtered {
                if let Some(cat_idx) = engine.topic(topic).and_then(|r| r.category_idx)
                    && (cat_idx.0 as usize) < cat_len
                {
                    self.buckets_scratch[cat_idx.0 as usize].push(topic);
                } else {
                    self.uncat_scratch.push(topic);
                }
            }

            let is_zh = lang.current() == Locale::ZhCn;
            for cat_i in 0..cat_len {
                let bucket = &self.buckets_scratch[cat_i];
                if bucket.is_empty() {
                    continue;
                }
                let cat_idx = CategoryIdx(cat_i as u16);
                let start = self.treemap_items.len();
                let mut group_weight = 0.0f64;
                let mut sum_move = 0.0f64;
                let mut move_count = 0usize;

                for &topic in bucket {
                    let w = resolve_weight(
                        topic,
                        engine,
                        &mut self.committed_weights,
                        &mut any_weight_updated,
                    );
                    group_weight += w;
                    if let Some(item) =
                        get_or_build_treemap_item(&mut self.item_cache, engine, topic, is_zh, w)
                    {
                        if let Some(q) = engine.topic(topic).and_then(|r| r.quote) {
                            sum_move += q.normalized_move;
                            move_count += 1;
                        }
                        self.treemap_items.push(item);
                        ordered_topics.push(topic);
                    }
                }
                let end = self.treemap_items.len();
                if end > start {
                    let cat_rec = engine.category(cat_idx).expect("valid category");
                    let title = if is_zh && !cat_rec.name.zh.is_empty() {
                        cat_rec.name.zh.clone()
                    } else {
                        cat_rec.name.en.clone()
                    };
                    let avg_move = if move_count > 0 {
                        sum_move / move_count as f64
                    } else {
                        0.0
                    };
                    let meta = if move_count > 0 {
                        format_change_pct(avg_move)
                    } else {
                        format_smolstr!("{}", end - start)
                    };
                    let color = if move_count > 0 {
                        TreemapColorValue::diverging(avg_move, 4.0)
                    } else {
                        TreemapColorValue::Neutral
                    };
                    self.treemap_groups.push(TreemapGroup {
                        id: cat_rec.code.clone(),
                        title,
                        meta,
                        color,
                        weight: group_weight.max(WEIGHT_FLOOR),
                        items_range: start..end,
                    });
                }
            }

            if !self.uncat_scratch.is_empty() {
                let start = self.treemap_items.len();
                let mut group_weight = 0.0f64;
                for &topic in &self.uncat_scratch {
                    let w = resolve_weight(
                        topic,
                        engine,
                        &mut self.committed_weights,
                        &mut any_weight_updated,
                    );
                    group_weight += w;
                    if let Some(item) =
                        get_or_build_treemap_item(&mut self.item_cache, engine, topic, is_zh, w)
                    {
                        self.treemap_items.push(item);
                        ordered_topics.push(topic);
                    }
                }
                let end = self.treemap_items.len();
                if end > start {
                    self.treemap_groups.push(TreemapGroup {
                        id: SmolStr::new_static("other"),
                        title: lang.text("widget.market_indices.asset_classes.other"),
                        meta: format_smolstr!("{}", end - start),
                        color: TreemapColorValue::Neutral,
                        weight: group_weight.max(WEIGHT_FLOOR),
                        items_range: start..end,
                    });
                }
            }
        } else {
            let is_zh = lang.current() == Locale::ZhCn;
            for &topic in filtered {
                let w = resolve_weight(
                    topic,
                    engine,
                    &mut self.committed_weights,
                    &mut any_weight_updated,
                );
                if let Some(item) =
                    get_or_build_treemap_item(&mut self.item_cache, engine, topic, is_zh, w)
                {
                    self.treemap_items.push(item);
                    ordered_topics.push(topic);
                }
            }
        }

        if cooldown_elapsed
            && (any_weight_updated || sizing_changed || self.last_weight_commit_ms == 0)
        {
            self.last_weight_commit_ms = opts.now_ms;
        }

        let hovered_idx = opts
            .hovered_topic
            .and_then(|t| ordered_topics.iter().position(|&x| x == t));
        drop(ordered_topics);

        let max_tiles = self.treemap_items.len().max(1);
        self.treemap_pool.sync_with_mode(
            ctx,
            &self.treemap_items,
            &self.treemap_groups,
            stage_size,
            max_tiles,
            TreemapFitMode::KeepAllHideOverflowLabels,
            hovered_idx,
        );
    }

    pub fn on_theme_or_locale(&mut self, ctx: &mut UiContext<'_>, lang: &LanguageState) {
        self.item_cache.clear();
        let msg = lang.text("widget.market_indices.empty_no_matches");
        self.last_empty_text = msg.clone();
        ctx.set_text(self.empty_title_node, msg);
    }
}

fn get_or_build_treemap_item(
    cache: &mut AHashMap<TopicIdx, CachedHeatmapItem>,
    engine: &MarketIndicesEngine,
    topic: TopicIdx,
    is_zh: bool,
    weight: f64,
) -> Option<TreemapItem> {
    let rec = engine.topic(topic)?;
    let safe_weight = if weight.is_finite() && weight >= WEIGHT_FLOOR {
        weight
    } else {
        WEIGHT_FLOOR
    };
    let quote_ver = rec.quote.map_or(0, |q| q.version);
    let weight_bits = safe_weight.to_bits();
    if let Some(cached) = cache.get(&topic)
        && cached.quote_ver == quote_ver
        && cached.is_zh == is_zh
        && cached.weight_bits == weight_bits
        && cached.item.id == rec.code
    {
        return Some(cached.item.clone());
    }
    let item = build_treemap_item(engine, topic, is_zh, safe_weight)?;
    cache.insert(
        topic,
        CachedHeatmapItem {
            quote_ver,
            is_zh,
            weight_bits,
            item: item.clone(),
        },
    );
    Some(item)
}

fn build_treemap_item(
    engine: &MarketIndicesEngine,
    topic: TopicIdx,
    is_zh: bool,
    weight: f64,
) -> Option<TreemapItem> {
    let rec = engine.topic(topic)?;
    let safe_weight = if weight.is_finite() && weight >= WEIGHT_FLOOR {
        weight
    } else {
        WEIGHT_FLOOR
    };
    let (subtitle, detail, color) = if let Some(q) = rec.quote {
        let clamp_scale = if rec.asset_class == MarketIndexAssetClass::BondYield {
            25.0
        } else {
            4.0
        };
        (
            format_compare_value(q.normalized_move, rec.asset_class),
            format_price(q.last_price, rec.clamped_decimals(), rec.asset_class),
            TreemapColorValue::diverging(q.normalized_move, clamp_scale),
        )
    } else {
        (
            SmolStr::new_static("--"),
            SmolStr::new(rec.localized_name(is_zh)),
            TreemapColorValue::Neutral,
        )
    };
    Some(TreemapItem {
        id: rec.code.clone(),
        title: rec.code.clone(),
        subtitle,
        detail,
        weight: safe_weight,
        color,
        highlighted: false,
        dimmed: false,
    })
}

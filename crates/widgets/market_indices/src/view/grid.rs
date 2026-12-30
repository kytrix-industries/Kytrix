use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use ahash::AHashMap;
use i18n::locale::Locale;
use kytrix_model::calendar::MarketSessionKind;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    animation::{Easing, PropertyKind, RepeatMode},
    app::{LocalLayer, Window},
    color::Color,
    context::UiContext,
    controls::{
        button::{Button, ButtonHandle, ButtonStyle, ButtonTintColors},
        feedback::{Badge, BadgeHandle, BadgeTone},
        icon::{Icon, IconName},
        sparkline::{Sparkline, SparklineData, SparklineHandle, SparklineStyle},
        surface::EmptyState,
        text::{RetainedText, RetainedTextHandle, RetainedTextMode, RetainedTextUpdate},
        virtual_list::{
            RowBindMeta, RowExtent, RowSlot, RowSlotHost, VirtualList, VirtualListConfig,
            VirtualListHandle,
        },
    },
    event::{KeyCode, PointerButton},
    interaction::{EventPhase, Propagation, RoutedEvent},
    math::{LogicalEdges, LogicalPoint, LogicalRect, LogicalSize, clamp_f32, px},
    runtime::types::Dispatcher,
    style::{Cursor, LayoutStyle, NodeStateStyle, StateStyleTarget, VisualStyle},
    text::shaper::{TextAlign, TextContent, TextOverflow, TextStyle, TextWrap},
    theme::{
        ControlSize, IconSize, MarketColorScheme, SurfaceRole, TerminalPalette, TextRole, Theme,
    },
    tree::{FocusPolicy, LayoutGeometry, NodeId},
};
use widget::services::LanguageState;

use crate::{
    engine::{MarketIndicesEngine, ProjectedRow},
    flash::{SlotFlashAction, TickFlashDirection, TickFlashTracker},
    format::{format_change_pct, format_price, format_session_state, format_signed_change},
    model::{CategoryIdx, QuotaStatus, TopicIdx, session_badge_tone},
    scene::resolve_topic_sparkline,
    view::actions::{ActionSink, DragSurfaceKind, ViewAction, push_action},
};

pub const CARD_HEIGHT_PX: f32 = 124.0;
pub const CAT_HEADER_HEIGHT_PX: f32 = 26.0;

const PAD_PX: f32 = 8.0;
const CARD_GAP_PX: f32 = 8.0;
const CAT_HEADER_GAP_PX: f32 = 6.0;
const DRAG_THRESHOLD_PX: f32 = 5.0;
const CARD_POOL_OVERSCAN_ROWS: usize = 1;
const MIN_CARD_WIDTH_PX: f32 = 188.0;
const MAX_CARD_WIDTH_PX: f32 = 260.0;
const IDEAL_CARD_WIDTH_PX: f32 = 216.0;
const COMPARE_DOT_PX: f32 = 6.0;
const DRAG_INDICATOR_W_PX: f32 = 2.0;
const CHART_REL_H: f32 = 28.0;

pub fn solve_grid_columns(inner_w: f32, prev_cols: usize) -> (usize, f32) {
    let w = if inner_w.is_finite() {
        inner_w.max(120.0)
    } else {
        320.0
    };
    let max_fit = ((w + CARD_GAP_PX) / (MIN_CARD_WIDTH_PX + CARD_GAP_PX))
        .floor()
        .max(1.0) as usize;
    let min_fit = ((w + CARD_GAP_PX) / (MAX_CARD_WIDTH_PX + CARD_GAP_PX))
        .ceil()
        .max(1.0) as usize;
    let cols = if min_fit <= max_fit {
        if prev_cols >= min_fit && prev_cols <= max_fit {
            prev_cols
        } else if prev_cols == 0 {
            let ideal = ((w + CARD_GAP_PX) / (IDEAL_CARD_WIDTH_PX + CARD_GAP_PX))
                .round()
                .max(1.0) as usize;
            ideal.clamp(min_fit, max_fit)
        } else {
            prev_cols.clamp(min_fit, max_fit)
        }
    } else {
        max_fit
    };
    let card_w =
        ((w - CARD_GAP_PX * (cols.saturating_sub(1) as f32)) / cols as f32).min(MAX_CARD_WIDTH_PX);
    (cols, card_w)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum GridBandKey {
    CategoryHeader(CategoryIdx),
    CardRow(usize),
}

#[derive(Clone, Copy, Debug)]
struct GridItemPlacement {
    topic: TopicIdx,
    band_idx: usize,
    visible_pos: usize,
    x: f32,
    y: f32,
}

#[derive(Clone, Copy, Debug)]
enum GridLayoutRow {
    CategoryHeader {
        category: CategoryIdx,
        count: usize,
        collapsed: bool,
        y: f32,
    },
    CardRow {
        start: usize,
        count: usize,
    },
}

struct GridActionCtx {
    viewport: NodeId,
    shared: Rc<RefCell<GridSharedInteraction>>,
    actions: ActionSink,
    dispatcher: Dispatcher,
}

struct CategoryHeaderSlot {
    root: NodeId,
    chevron_icon: NodeId,
    title_lbl: NodeId,
    count_lbl: NodeId,
    bound_cat: Rc<Cell<Option<CategoryIdx>>>,
    hidden: bool,
    width_px: f32,
    last_x: f32,
    last_y: f32,
    last_collapsed: Option<bool>,
    last_title: SmolStr,
    last_count: usize,
}

struct GridCardSlot {
    root: NodeId,
    flash_overlay: NodeId,
    drag_handle: NodeId,
    drag_icon: NodeId,
    name_lbl: NodeId,
    compare_dot: NodeId,
    session_badge: BadgeHandle,
    pin_btn: ButtonHandle,
    code_lbl: RetainedTextHandle,
    overflow_badge_slot: NodeId,
    overflow_badge: BadgeHandle,
    price_lbl: NodeId,
    pct_lbl: RetainedTextHandle,
    delta_lbl: RetainedTextHandle,
    sparkline: SparklineHandle,
    bound_topic: Rc<Cell<Option<TopicIdx>>>,
    can_drag_cell: Rc<Cell<bool>>,
    hidden: bool,
    width_px: f32,
    last_x: f32,
    last_y: f32,
    drag_handle_visible: bool,
    last_name: SmolStr,
    last_price: SmolStr,
    last_price_color: Option<Color>,
    last_pct_color: Option<Color>,
    last_delta_color: Option<Color>,
    last_session: Option<(MarketSessionKind, Locale)>,
    last_pinned: Option<(bool, Locale)>,
    last_compare: Option<bool>,
    last_overflow: Option<(bool, Locale)>,
    last_quote_ver: u64,
    last_scheme: Option<MarketColorScheme>,
    last_spark_key: Option<(u64, u64, MarketColorScheme, u64)>,
    last_spark_w: f32,
    spark_has_content: bool,
    last_is_zh: bool,
    last_source_dimmed: bool,
    flash_active: bool,
}

#[derive(Clone, Debug)]
struct LiveSparkSnapshot {
    intraday_ver: u64,
    quote_ver: u64,
    palette_hash: u64,
    prices: Vec<f64>,
    reference: Option<f64>,
    style: SparklineStyle,
}

#[derive(Clone, Copy, Debug)]
struct PendingCardPress {
    topic: TopicIdx,
    can_drag: bool,
    start_pos: LogicalPoint,
}

#[derive(Default)]
struct GridSharedInteraction {
    pending_press: Option<PendingCardPress>,
    active_drag: bool,
    dragging_flag: Rc<Cell<bool>>,
}

struct GridLiveLayout {
    visible: bool,
    cols: usize,
    card_w: f32,
    vp_size: LogicalSize,
    total_content_h: f32,
    baked_scroll_y: f32,
    scroll_y: f32,
    rows_layer: NodeId,
    projected_rows: Vec<ProjectedRow>,
    projected_item_count: usize,
    rows_scratch: Vec<GridLayoutRow>,
    keys_scratch: Vec<GridBandKey>,
    heights_scratch: Vec<f32>,
    placements_scratch: Vec<GridItemPlacement>,
    item_rects: Vec<LogicalRect>,
    live_headers: Vec<(usize, NodeId, CategoryIdx)>,
    matched_headers_scratch: Vec<bool>,
    header_geom_scratch: Vec<(f32, f32, f32)>,
    card_nodes: Vec<NodeId>,
    card_sparklines: Vec<SparklineHandle>,
    bound_card_topics: Vec<Option<TopicIdx>>,
    topic_sparks: AHashMap<TopicIdx, LiveSparkSnapshot>,
    palette: TerminalPalette,
    relayout_applied: bool,
    last_layout_win_vp: LogicalSize,
    actions: ActionSink,
    dispatcher: Dispatcher,
    matched_cards_scratch: Vec<bool>,
    card_geom_scratch: Vec<(f32, f32, f32)>,
}

impl GridLiveLayout {
    fn new(
        palette: TerminalPalette,
        rows_layer: NodeId,
        actions: ActionSink,
        dispatcher: Dispatcher,
    ) -> Self {
        Self {
            visible: true,
            cols: 0,
            card_w: IDEAL_CARD_WIDTH_PX,
            vp_size: LogicalSize::ZERO,
            total_content_h: 0.0,
            baked_scroll_y: 0.0,
            scroll_y: 0.0,
            rows_layer,
            projected_rows: Vec::with_capacity(64),
            projected_item_count: 0,
            rows_scratch: Vec::with_capacity(32),
            keys_scratch: Vec::with_capacity(32),
            heights_scratch: Vec::with_capacity(32),
            placements_scratch: Vec::with_capacity(64),
            item_rects: Vec::with_capacity(64),
            live_headers: Vec::with_capacity(16),
            matched_headers_scratch: Vec::with_capacity(16),
            header_geom_scratch: Vec::with_capacity(16),
            card_nodes: Vec::with_capacity(64),
            card_sparklines: Vec::with_capacity(64),
            bound_card_topics: Vec::with_capacity(64),
            topic_sparks: AHashMap::with_capacity(64),
            palette,
            relayout_applied: false,
            last_layout_win_vp: LogicalSize::ZERO,
            actions,
            dispatcher,
            matched_cards_scratch: Vec::with_capacity(64),
            card_geom_scratch: Vec::with_capacity(64),
        }
    }
}

struct GridLayoutOut<'a> {
    rows: &'a mut Vec<GridLayoutRow>,
    keys: &'a mut Vec<GridBandKey>,
    heights: &'a mut Vec<f32>,
    placements: &'a mut Vec<GridItemPlacement>,
    item_rects: &'a mut Vec<LogicalRect>,
}

struct HeaderSyncParams<'a> {
    lang: &'a LanguageState,
    engine: &'a MarketIndicesEngine,
    category: CategoryIdx,
    count: usize,
    collapsed: bool,
    width_px: f32,
    tx: f32,
    ty: f32,
    force_layout: bool,
}

struct CardSyncParams<'a> {
    lang: &'a LanguageState,
    is_zh: bool,
    engine: &'a MarketIndicesEngine,
    entry: GridItemPlacement,
    card_w: f32,
    local_y: f32,
    can_drag: bool,
    force_layout: bool,
    palette_hash: u64,
}

struct GridBandRowSlot {
    row_node: NodeId,
}

impl RowSlot for GridBandRowSlot {
    type Item<'a> = ();
    type Context<'a> = ();

    fn mount_slot(ctx: &mut UiContext<'_>, host: RowSlotHost) -> Self {
        ctx.set_a11y(host.row_node, accesskit::Role::GenericContainer, "", None);
        ctx.window.set_pointer_transparent(host.row_node, true);
        Self {
            row_node: host.row_node,
        }
    }

    fn bind_slot(
        &mut self,
        ctx: &mut UiContext<'_>,
        _meta: &RowBindMeta,
        _item: Self::Item<'_>,
        _user: &mut Self::Context<'_>,
    ) {
        ctx.window.set_pointer_transparent(self.row_node, true);
    }

    fn deactivate_slot(&mut self, _window: &mut Window) {}

    fn sync_theme(&mut self, _window: &mut Window, _theme: &Theme) {}
}

#[derive(Clone, Copy, Debug)]
pub struct GridSyncOptions {
    pub scroll_px: f32,
    pub now_s: f64,
    pub reduce_motion: bool,
    pub dragging: Option<(TopicIdx, usize, usize, usize)>,
    pub stage_size: LogicalSize,
}

pub struct GridViewDom {
    root: NodeId,
    viewport: NodeId,
    list: VirtualListHandle<GridBandKey, GridBandRowSlot>,
    cards_layer: NodeId,
    card_action_ctx: Rc<RefCell<Option<GridActionCtx>>>,
    header_slots: Vec<CategoryHeaderSlot>,
    card_slots: Vec<GridCardSlot>,
    topic_to_slot: AHashMap<TopicIdx, usize>,
    slot_topics: Vec<Option<TopicIdx>>,
    slot_retained: Vec<bool>,
    free_slots_scratch: Vec<usize>,
    pending_entries_scratch: Vec<GridItemPlacement>,
    assigned_entries_scratch: Vec<(usize, GridItemPlacement)>,
    drag_indicator: NodeId,
    empty_wrap: NodeId,
    empty_title_node: NodeId,
    layout_rows: Vec<GridLayoutRow>,
    band_keys: Vec<GridBandKey>,
    band_heights: Vec<f32>,
    card_placements: Vec<GridItemPlacement>,
    item_rects: Vec<LogicalRect>,
    visible_topics_scratch: Vec<Option<TopicIdx>>,
    prev_topics_scratch: Vec<Option<TopicIdx>>,
    flash_actions_scratch: Vec<SlotFlashAction>,
    live_headers_scratch: Vec<(usize, NodeId, CategoryIdx)>,
    sparkline_updates_total: u64,
    last_proj_ver: u64,
    last_data_ver: u64,
    last_sync_locale: Option<Locale>,
    last_sync_scheme: Option<MarketColorScheme>,
    last_proj_cols: usize,
    last_proj_card_w: f32,
    total_content_h: f32,
    viewport_size: LogicalSize,
    cols: usize,
    card_w: f32,
    empty_visible: bool,
    last_empty_text: SmolStr,
    drag_indicator_visible: bool,
    shared: Rc<RefCell<GridSharedInteraction>>,
    live: Rc<RefCell<GridLiveLayout>>,
    actions: ActionSink,
    dispatcher: Dispatcher,
    visible: bool,
}

impl GridViewDom {
    pub fn mount(
        parent: NodeId,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        actions: &ActionSink,
        dispatcher: &Dispatcher,
    ) -> Self {
        let p = ctx.theme.palette;
        let shared = Rc::new(RefCell::new(GridSharedInteraction::default()));

        let root = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let viewport = ctx.mount_box(
            root,
            LayoutStyle::default()
                .relative()
                .flex_grow(1.0)
                .flex_basis(px(0.0))
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let a_sc = Rc::clone(actions);
        let d_sc = dispatcher.clone();
        let list_cfg = VirtualListConfig::<GridBandKey>::new("Market indices grid")
            .extent(RowExtent::Variable)
            .overscan(CARD_POOL_OVERSCAN_ROWS)
            .on_scroll(move |next_px| {
                push_action(&a_sc, &d_sc, ViewAction::ScrollGridPx(next_px));
            });
        let list = VirtualList::<GridBandKey, GridBandRowSlot>::mount(ctx, viewport, list_cfg);

        let cards_layer = ctx.mount_box(
            list.rows_layer(),
            LayoutStyle::default().absolute().inset_all(px(0.0)),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(cards_layer, true);
        let card_action_ctx = Rc::new(RefCell::new(Some(GridActionCtx {
            viewport,
            shared: Rc::clone(&shared),
            actions: Rc::clone(actions),
            dispatcher: dispatcher.clone(),
        })));

        let drag_indicator = ctx.mount_box(
            viewport,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .size(px(DRAG_INDICATOR_W_PX), px(CARD_HEIGHT_PX)),
            VisualStyle::default().with_background(p.accent),
        );
        ctx.set_local_layer(drag_indicator, LocalLayer::Hud);
        ctx.window.set_pointer_transparent(drag_indicator, true);
        ctx.set_a11y_hidden(drag_indicator, true);
        ctx.window.set_motion_rect(drag_indicator, [0.0; 4]);
        ctx.window
            .set_motion_scalar(drag_indicator, PropertyKind::Opacity, 0.0);

        let empty_wrap = ctx.mount_box(
            viewport,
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

        let live = Rc::new(RefCell::new(GridLiveLayout::new(
            p,
            list.rows_layer(),
            Rc::clone(actions),
            dispatcher.clone(),
        )));

        let live_obs = Rc::clone(&live);
        ctx.window.on_layout_change(viewport, move |geom, win| {
            handle_viewport_layout_change(&live_obs, geom, win);
        });

        wire_viewport_drag_events(ctx, viewport, Rc::clone(&shared), actions, dispatcher);

        Self {
            root,
            viewport,
            list,
            cards_layer,
            card_action_ctx,
            header_slots: Vec::with_capacity(8),
            card_slots: Vec::with_capacity(64),
            topic_to_slot: AHashMap::with_capacity(64),
            slot_topics: Vec::with_capacity(64),
            slot_retained: Vec::with_capacity(64),
            free_slots_scratch: Vec::with_capacity(64),
            pending_entries_scratch: Vec::with_capacity(64),
            assigned_entries_scratch: Vec::with_capacity(64),
            drag_indicator,
            empty_wrap,
            empty_title_node,
            layout_rows: Vec::with_capacity(32),
            band_keys: Vec::with_capacity(32),
            band_heights: Vec::with_capacity(32),
            card_placements: Vec::with_capacity(64),
            item_rects: Vec::with_capacity(64),
            visible_topics_scratch: Vec::with_capacity(64),
            prev_topics_scratch: Vec::with_capacity(64),
            flash_actions_scratch: Vec::with_capacity(64),
            live_headers_scratch: Vec::with_capacity(16),
            sparkline_updates_total: 0,
            last_proj_ver: 0,
            last_data_ver: u64::MAX,
            last_sync_locale: None,
            last_sync_scheme: None,
            last_proj_cols: 0,
            last_proj_card_w: 0.0,
            total_content_h: 0.0,
            viewport_size: LogicalSize::ZERO,
            cols: 0,
            card_w: IDEAL_CARD_WIDTH_PX,
            empty_visible: false,
            last_empty_text: empty_title,
            drag_indicator_visible: false,
            shared,
            live,
            actions: Rc::clone(actions),
            dispatcher: dispatcher.clone(),
            visible: true,
        }
    }

    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn viewport(&self) -> NodeId {
        self.viewport
    }

    pub fn visible_sparkline_nodes(&self) -> Vec<(NodeId, NodeId)> {
        let live = self.live.borrow();
        let use_live = live.relayout_applied;
        self.card_slots
            .iter()
            .enumerate()
            .filter(|&(idx, c)| {
                if use_live {
                    live.matched_cards_scratch
                        .get(idx)
                        .copied()
                        .unwrap_or(false)
                } else {
                    !c.hidden
                }
            })
            .map(|(_, c)| (c.root, c.sparkline.node()))
            .collect()
    }

    pub const fn sparkline_updates_total(&self) -> u64 {
        self.sparkline_updates_total
    }

    pub const fn drag_indicator_node(&self) -> NodeId {
        self.drag_indicator
    }

    pub fn mounted_card_slots(&self) -> usize {
        self.card_slots.len()
    }

    pub fn total_content_height(&self) -> f32 {
        self.list.total_height()
    }

    pub fn viewport_height(&self) -> f32 {
        let h = self.list.viewport_height();
        if h.is_finite() && h > 0.0 {
            h
        } else {
            self.live.borrow().vp_size.height.0
        }
    }

    pub fn max_scroll_px(&self) -> f32 {
        self.list.max_scroll()
    }

    pub fn item_rect(&self, visible_pos: usize) -> Option<LogicalRect> {
        self.live.borrow().item_rects.get(visible_pos).copied()
    }

    pub fn set_visible(&mut self, window: &mut Window, visible: bool) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        {
            let mut live = self.live.borrow_mut();
            live.visible = visible;
            if !visible {
                live.vp_size = LogicalSize::ZERO;
            }
        }
        let lay = if visible {
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden()
        } else {
            LayoutStyle::default().display_none()
        };
        let _ = window.set_layout_style(self.root, lay);
        if !visible {
            self.cancel_drag(window);
        }
    }

    pub fn attach_escape_handler(&self, window: &mut Window, body_root: NodeId) {
        let shared = Rc::clone(&self.shared);
        let actions = Rc::clone(&self.actions);
        let dispatcher = self.dispatcher.clone();
        let viewport = self.viewport;
        let drag_ind = self.drag_indicator;
        window.on_event(body_root, EventPhase::Capture, move |ev, win| {
            if let RoutedEvent::KeyDown {
                key: KeyCode::Escape,
                ..
            } = ev.event
                && shared.borrow().dragging_flag.get()
            {
                let mut st = shared.borrow_mut();
                st.pending_press = None;
                st.active_drag = false;
                st.dragging_flag.set(false);
                drop(st);
                win.release_pointer(viewport);
                win.set_motion_rect(drag_ind, [0.0; 4]);
                win.set_motion_scalar(drag_ind, PropertyKind::Opacity, 0.0);
                push_action(&actions, &dispatcher, ViewAction::CancelDrag);
                return Propagation::Stop;
            }
            Propagation::Continue
        });
    }

    pub fn cancel_drag(&mut self, window: &mut Window) {
        {
            let mut st = self.shared.borrow_mut();
            st.pending_press = None;
            st.active_drag = false;
            st.dragging_flag.set(false);
        }
        window.release_pointer(self.viewport);
        self.sync_drag_indicator(window, None, None);
    }

    pub fn target_vis_pos_from_point(
        &self,
        window: &Window,
        engine: &MarketIndicesEngine,
        band_idx: usize,
        scroll_px: f32,
        point: LogicalPoint,
    ) -> Option<usize> {
        let band = engine.projection().bands.get(band_idx)?;
        if band.start >= band.end {
            return None;
        }
        let vp_rect = window.node_screen_rect(self.viewport);
        let rel_x = point.x.0 - vp_rect.origin.x.0;
        let rel_y = point.y.0 - vp_rect.origin.y.0 + scroll_px;
        let st = self.live.borrow();
        let mut best_pos = band.start;
        let mut best_dist = f32::INFINITY;
        for pos in band.start..band.end {
            let Some(r) = st.item_rects.get(pos) else {
                continue;
            };
            let cx = r.origin.x.0 + r.size.width.0 * 0.5;
            let cy = r.origin.y.0 + r.size.height.0 * 0.5;
            let dx = rel_x - cx;
            let dy = rel_y - cy;
            let dist = dx * dx + dy * dy;
            if dist < best_dist {
                best_dist = dist;
                best_pos = pos;
            }
        }
        Some(best_pos.clamp(band.start, band.end - 1))
    }

    pub fn sync_drag_indicator(
        &mut self,
        window: &mut Window,
        engine: Option<&MarketIndicesEngine>,
        drag: Option<(TopicIdx, usize, usize, usize, f32)>,
    ) {
        let Some((source_topic, band_idx, source_vis_pos, target_vis_pos, scroll_px)) = drag else {
            if self.drag_indicator_visible {
                self.drag_indicator_visible = false;
                window.set_motion_rect(self.drag_indicator, [0.0; 4]);
                window.set_motion_scalar(self.drag_indicator, PropertyKind::Opacity, 0.0);
            }
            for card in &mut self.card_slots {
                if card.last_source_dimmed {
                    card.last_source_dimmed = false;
                    window.set_motion_scalar(card.root, PropertyKind::Opacity, 1.0);
                }
            }
            return;
        };

        for card in &mut self.card_slots {
            let should_dim = !card.hidden && card.bound_topic.get() == Some(source_topic);
            if card.last_source_dimmed != should_dim {
                card.last_source_dimmed = should_dim;
                window.set_motion_scalar(
                    card.root,
                    PropertyKind::Opacity,
                    if should_dim { 0.45 } else { 1.0 },
                );
            }
        }

        let clamped_target = if let Some(eng) = engine
            && let Some(band) = eng.projection().bands.get(band_idx)
            && band.start < band.end
        {
            target_vis_pos.clamp(band.start, band.end - 1)
        } else {
            target_vis_pos
        };

        let (vp_w, rect) = {
            let st = self.live.borrow();
            (
                st.vp_size.width.0,
                st.item_rects.get(clamped_target).copied(),
            )
        };
        let Some(rect) = rect else {
            return;
        };
        let insert_after = clamped_target > source_vis_pos;
        let raw_x = if insert_after {
            rect.origin.x.0 + rect.size.width.0 + CARD_GAP_PX * 0.5 - DRAG_INDICATOR_W_PX * 0.5
        } else {
            rect.origin.x.0 - CARD_GAP_PX * 0.5 - DRAG_INDICATOR_W_PX * 0.5
        };
        let vp_rect = window.node_screen_rect(self.viewport);
        let max_ind_x = (2.0 + (vp_w - DRAG_INDICATOR_W_PX - 4.0).max(0.0)).max(2.0);
        let ind_x = clamp_f32(raw_x, 2.0, max_ind_x);
        let ind_y = rect.origin.y.0 - scroll_px;
        window.set_motion_rect(
            self.drag_indicator,
            [
                vp_rect.origin.x.0 + ind_x,
                vp_rect.origin.y.0 + ind_y,
                DRAG_INDICATOR_W_PX,
                CARD_HEIGHT_PX,
            ],
        );
        window.set_motion_scalar(self.drag_indicator, PropertyKind::Opacity, 1.0);
        self.drag_indicator_visible = true;
    }

    pub fn sync(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        engine: &mut MarketIndicesEngine,
        flash: &mut TickFlashTracker,
        opts: GridSyncOptions,
    ) {
        if !self.visible {
            return;
        }

        let cur_win_vp = ctx.window.viewport();
        let scheme = ctx.theme.config.market_scheme;
        let stale_window_resize = {
            let st = self.live.borrow();
            st.relayout_applied
                && st.last_layout_win_vp.width.0 > 1.0
                && ((cur_win_vp.width.0 - st.last_layout_win_vp.width.0).abs() > 0.5
                    || (cur_win_vp.height.0 - st.last_layout_win_vp.height.0).abs() > 0.5)
        };
        if stale_window_resize
            && self.last_proj_ver == engine.projection_version()
            && self.last_proj_ver != 0
            && self.last_data_ver == engine.data_version()
            && self.last_sync_locale == Some(lang.current())
            && self.last_sync_scheme == Some(scheme)
            && !flash.has_active(opts.now_s, opts.reduce_motion)
            && opts.dragging.is_none()
            && !self.drag_indicator_visible
        {
            return;
        }

        let relayout_applied = {
            let mut st = self.live.borrow_mut();
            let applied = std::mem::replace(&mut st.relayout_applied, false);
            if applied {
                let live_chart_w = (st.card_w - 20.0).max(4.0);
                for (pos, &(hdr_slot_idx, _, _)) in st.live_headers.iter().enumerate() {
                    if let Some(hdr) = self.header_slots.get_mut(hdr_slot_idx) {
                        let matched = st
                            .matched_headers_scratch
                            .get(pos)
                            .copied()
                            .unwrap_or(false);
                        hdr.hidden = !matched;
                        if matched && let Some(&(x, y, w)) = st.header_geom_scratch.get(pos) {
                            hdr.last_x = x;
                            hdr.last_y = y;
                            hdr.width_px = w;
                        }
                    }
                }
                for (idx, (card, &live_spark)) in self
                    .card_slots
                    .iter_mut()
                    .zip(st.card_sparklines.iter())
                    .enumerate()
                {
                    card.sparkline = live_spark;
                    let matched = st.matched_cards_scratch.get(idx).copied().unwrap_or(false);
                    card.hidden = !matched;
                    if matched {
                        card.last_spark_w = live_chart_w;
                        if let Some(&(x, y, w)) = st.card_geom_scratch.get(idx) {
                            card.last_x = x;
                            card.last_y = y;
                            card.width_px = w;
                        }
                    }
                }
            }
            applied
        };

        let vp_rect = ctx.window.node_screen_rect(self.viewport);
        let vp_w = if vp_rect.size.width.0.is_finite() && vp_rect.size.width.0 > 1.0 {
            vp_rect.size.width.0
        } else if opts.stage_size.width.0.is_finite() && opts.stage_size.width.0 > 1.0 {
            opts.stage_size.width.0
        } else {
            320.0
        };
        let vp_h = if vp_rect.size.height.0.is_finite() && vp_rect.size.height.0 > 1.0 {
            vp_rect.size.height.0
        } else if opts.stage_size.height.0.is_finite() && opts.stage_size.height.0 > 1.0 {
            opts.stage_size.height.0
        } else {
            200.0
        };
        self.viewport_size = LogicalSize::new(px(vp_w), px(vp_h));

        let inner_w = (vp_w - PAD_PX * 2.0).max(120.0);
        let (cols, card_w) = solve_grid_columns(inner_w, self.cols);
        self.cols = cols;
        self.card_w = card_w;

        let proj_ver = engine.projection_version();
        let mut live_layout_reused = false;
        let rebuilt_layout =
            if relayout_applied && self.last_proj_ver == proj_ver && proj_ver != 0 && {
                let st = self.live.borrow();
                st.cols == cols && (st.card_w - card_w).abs() <= 0.1
            } {
                let st = self.live.borrow();
                self.last_proj_cols = cols;
                self.last_proj_card_w = card_w;
                self.total_content_h = st.total_content_h;
                self.layout_rows.clear();
                self.layout_rows.extend_from_slice(&st.rows_scratch);
                self.band_keys.clear();
                self.band_keys.extend_from_slice(&st.keys_scratch);
                self.band_heights.clear();
                self.band_heights.extend_from_slice(&st.heights_scratch);
                self.card_placements.clear();
                self.card_placements
                    .extend_from_slice(&st.placements_scratch);
                self.item_rects.clear();
                self.item_rects.extend_from_slice(&st.item_rects);
                live_layout_reused = true;
                false
            } else {
                let need_rebuild = relayout_applied
                    || self.last_proj_ver != proj_ver
                    || proj_ver == 0
                    || self.last_proj_cols != cols
                    || (self.last_proj_card_w - card_w).abs() > 0.1;
                if need_rebuild {
                    self.last_proj_ver = proj_ver;
                    self.last_proj_cols = cols;
                    self.last_proj_card_w = card_w;
                    let proj = engine.projection();
                    self.total_content_h = rebuild_grid_layout(
                        &proj.rows,
                        proj.visible_items.len(),
                        cols,
                        card_w,
                        &mut GridLayoutOut {
                            rows: &mut self.layout_rows,
                            keys: &mut self.band_keys,
                            heights: &mut self.band_heights,
                            placements: &mut self.card_placements,
                            item_rects: &mut self.item_rects,
                        },
                    );
                }
                need_rebuild
            };

        let is_empty = self.layout_rows.is_empty();
        if is_empty {
            let msg = lang.text("widget.market_indices.empty_no_matches");
            if !self.empty_visible || self.last_empty_text != msg {
                self.empty_visible = true;
                self.last_empty_text = msg.clone();
                ctx.set_text(self.empty_title_node, msg);
                ctx.set_layout_style(
                    self.empty_wrap,
                    LayoutStyle::default()
                        .column()
                        .absolute()
                        .inset_all(px(0.0))
                        .align_center()
                        .justify_center(),
                );
            }
        } else if self.empty_visible {
            self.empty_visible = false;
            ctx.set_layout_style(self.empty_wrap, LayoutStyle::default().display_none());
        }

        let max_scroll = (self.total_content_h - vp_h).max(0.0);
        let desired_scroll = clamp_f32(opts.scroll_px, 0.0, max_scroll);
        if (self.list.scroll_y() - desired_scroll).abs() > 0.01 {
            self.list.set_scroll_y(ctx.window, desired_scroll);
        }

        let palette_hash = palette_spark_hash(&ctx.theme.palette, scheme);

        self.live_headers_scratch.clear();
        let mut unit_ctx = ();
        if rebuilt_layout || live_layout_reused || self.list.row_count() != self.band_keys.len() {
            self.list.sync_variable(
                ctx,
                &self.band_keys,
                &self.band_heights,
                &[],
                |_| (),
                &mut unit_ctx,
            );
        } else if !self.list.sync_scroll_motion_only(ctx.window, &[]) {
            let _ = self.list.sync_scroll(ctx, &[], |_| (), &mut unit_ctx);
        }

        let vis_range = self.list.visible_range();
        let baked = self.list.baked_scroll_y();
        let scroll_y = self.list.scroll_y();

        self.slot_retained.resize(self.card_slots.len(), false);
        self.slot_retained.fill(false);
        self.free_slots_scratch.clear();
        self.pending_entries_scratch.clear();
        self.assigned_entries_scratch.clear();

        let mut hdr_used = 0usize;
        let vis_end = vis_range.end.min(self.layout_rows.len());
        if vis_range.start < vis_end {
            for row in &self.layout_rows[vis_range.start..vis_end] {
                match *row {
                    GridLayoutRow::CategoryHeader {
                        category,
                        count,
                        collapsed,
                        y,
                    } => {
                        if hdr_used >= self.header_slots.len() {
                            let slot = mount_category_header_slot(
                                ctx,
                                self.cards_layer,
                                &self.card_action_ctx,
                            );
                            self.header_slots.push(slot);
                        }
                        let hdr_slot_idx = hdr_used;
                        let hdr = &mut self.header_slots[hdr_slot_idx];
                        hdr_used += 1;
                        sync_header_slot(
                            ctx.window,
                            &ctx.theme,
                            hdr,
                            &HeaderSyncParams {
                                lang,
                                engine,
                                category,
                                count,
                                collapsed,
                                width_px: inner_w,
                                tx: PAD_PX,
                                ty: y - baked,
                                force_layout: false,
                            },
                        );
                        self.live_headers_scratch
                            .push((hdr_slot_idx, hdr.root, category));
                    }
                    GridLayoutRow::CardRow { start, count } => {
                        let end = start.saturating_add(count).min(self.card_placements.len());
                        for &entry in &self.card_placements[start..end] {
                            if let Some(&slot_idx) = self.topic_to_slot.get(&entry.topic)
                                && !self.slot_retained[slot_idx]
                            {
                                self.slot_retained[slot_idx] = true;
                                self.assigned_entries_scratch.push((slot_idx, entry));
                            } else {
                                self.pending_entries_scratch.push(entry);
                            }
                        }
                    }
                }
            }
        }
        for hdr in &mut self.header_slots[hdr_used..] {
            hide_header_slot(ctx.window, hdr);
        }

        let mut idle_start = 0usize;
        for slot_idx in 0..self.card_slots.len() {
            if !self.slot_retained[slot_idx] {
                if let Some(old_topic) = self.slot_topics[slot_idx].take() {
                    self.topic_to_slot.remove(&old_topic);
                    self.free_slots_scratch.insert(idle_start, slot_idx);
                    idle_start += 1;
                } else {
                    self.free_slots_scratch.push(slot_idx);
                }
            }
        }

        let mut free_cursor = 0usize;
        for i in 0..self.pending_entries_scratch.len() {
            let entry = self.pending_entries_scratch[i];
            let slot_idx = if free_cursor < self.free_slots_scratch.len() {
                let s = self.free_slots_scratch[free_cursor];
                free_cursor += 1;
                s
            } else {
                let s = self.card_slots.len();
                let card = mount_card_slot(ctx, self.cards_layer, &self.card_action_ctx);
                self.card_slots.push(card);
                self.slot_topics.push(None);
                self.slot_retained.push(true);
                s
            };
            self.slot_topics[slot_idx] = Some(entry.topic);
            self.topic_to_slot.insert(entry.topic, slot_idx);
            self.slot_retained[slot_idx] = true;
            self.assigned_entries_scratch.push((slot_idx, entry));
        }

        for &slot_idx in &self.free_slots_scratch[free_cursor..] {
            hide_card_slot(ctx.window, &mut self.card_slots[slot_idx]);
        }

        let total_slots = self.card_slots.len();
        self.visible_topics_scratch.clear();
        self.visible_topics_scratch.resize(total_slots, None);
        if self.prev_topics_scratch.len() < total_slots {
            self.prev_topics_scratch.resize(total_slots, None);
        }

        let can_reorder_global = engine.config.sort.is_none() && !engine.has_active_filter();
        let is_zh = lang.current() == Locale::ZhCn;
        let bands = &engine.projection().bands;

        for &(slot_idx, entry) in &self.assigned_entries_scratch {
            let can_drag = can_reorder_global
                && bands
                    .get(entry.band_idx)
                    .is_some_and(|b| b.end.saturating_sub(b.start) >= 2);
            let card = &mut self.card_slots[slot_idx];
            if sync_card_slot(
                ctx.window,
                &ctx.theme,
                card,
                &CardSyncParams {
                    lang,
                    is_zh,
                    engine,
                    entry,
                    card_w,
                    local_y: entry.y - baked,
                    can_drag,
                    force_layout: false,
                    palette_hash,
                },
            ) {
                self.sparkline_updates_total = self.sparkline_updates_total.wrapping_add(1);
            }
            self.visible_topics_scratch[slot_idx] = Some(entry.topic);
        }

        flash.reconcile_slots(
            &self.visible_topics_scratch,
            &self.prev_topics_scratch,
            opts.now_s,
            opts.reduce_motion,
            &mut self.flash_actions_scratch,
        );

        for (slot_idx, card) in self.card_slots.iter_mut().enumerate() {
            if !card.hidden {
                let action = self
                    .flash_actions_scratch
                    .get(slot_idx)
                    .copied()
                    .unwrap_or(SlotFlashAction::EnsureOff);
                apply_card_flash(ctx.window, &ctx.theme, card, action);
            }
        }

        self.prev_topics_scratch.clear();
        self.prev_topics_scratch
            .extend_from_slice(&self.visible_topics_scratch);

        {
            let mut st = self.live.borrow_mut();
            st.visible = self.visible;
            st.vp_size = LogicalSize::new(px(vp_w), px(vp_h));
            st.cols = self.cols;
            st.card_w = self.card_w;
            st.total_content_h = self.list.total_height();
            st.baked_scroll_y = baked;
            st.scroll_y = scroll_y;
            st.palette = ctx.theme.palette;
            if rebuilt_layout {
                let proj = engine.projection();
                st.projected_rows.clear();
                st.projected_rows.extend_from_slice(&proj.rows);
                st.projected_item_count = proj.visible_items.len();
                st.item_rects.clear();
                st.item_rects.extend_from_slice(&self.item_rects);
            }
            st.live_headers.clear();
            st.live_headers
                .extend_from_slice(&self.live_headers_scratch);
            if st.card_nodes.len() != self.card_slots.len()
                || st.bound_card_topics.as_slice() != self.slot_topics.as_slice()
            {
                st.card_nodes.clear();
                st.card_nodes.extend(self.card_slots.iter().map(|c| c.root));
                st.card_sparklines.clear();
                st.card_sparklines
                    .extend(self.card_slots.iter().map(|c| c.sparkline));
                st.bound_card_topics.clear();
                st.bound_card_topics
                    .extend(self.slot_topics.iter().copied());
            }

            for &(_, entry) in &self.assigned_entries_scratch {
                if let Some(rec) = engine.topic(entry.topic) {
                    let iver = rec.intraday.version;
                    let qver = if rec.intraday.prices.len() >= 2 {
                        let pos_bit = u64::from(rec.quote.is_none_or(|q| q.change_pct >= 0.0));
                        let allow_non_pos = rec.asset_class
                            == kytrix_model::domains::MarketIndexAssetClass::BondYield;
                        let intra_ref_ok = rec.intraday.prev_close_price.is_finite()
                            && (allow_non_pos || rec.intraday.prev_close_price > 0.0);
                        let ref_bits = if intra_ref_ok {
                            0u64
                        } else {
                            rec.quote.map_or(0, |q| q.prev_close_price.to_bits())
                        };
                        (ref_bits & !1u64) | pos_bit
                    } else {
                        rec.quote.map_or(0, |q| q.version)
                    };
                    let up_to_date = st.topic_sparks.get(&entry.topic).is_some_and(|s| {
                        s.intraday_ver == iver
                            && s.quote_ver == qver
                            && s.palette_hash == palette_hash
                    });
                    if !up_to_date {
                        let sp = resolve_topic_sparkline(rec, &ctx.theme.palette);
                        if sp.is_empty() {
                            st.topic_sparks.remove(&entry.topic);
                        } else if let Some(existing) = st.topic_sparks.get_mut(&entry.topic) {
                            existing.intraday_ver = iver;
                            existing.quote_ver = qver;
                            existing.palette_hash = palette_hash;
                            existing.prices.clear();
                            existing.prices.extend_from_slice(sp.values());
                            existing.reference = sp.reference;
                            existing.style = sp.style;
                        } else {
                            st.topic_sparks.insert(
                                entry.topic,
                                LiveSparkSnapshot {
                                    intraday_ver: iver,
                                    quote_ver: qver,
                                    palette_hash,
                                    prices: sp.values().to_vec(),
                                    reference: sp.reference,
                                    style: sp.style,
                                },
                            );
                        }
                    }
                }
            }
        }

        self.last_data_ver = engine.data_version();
        self.last_sync_locale = Some(lang.current());
        self.last_sync_scheme = Some(scheme);

        if opts.dragging.is_some() || self.drag_indicator_visible {
            let drag_tuple = opts.dragging.map(|(topic, band_idx, src_pos, tgt_pos)| {
                (topic, band_idx, src_pos, tgt_pos, scroll_y)
            });
            self.sync_drag_indicator(ctx.window, Some(engine), drag_tuple);
        }
    }

    pub fn on_theme_or_locale(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        engine: &MarketIndicesEngine,
    ) {
        {
            let mut st = self.live.borrow_mut();
            st.palette = ctx.theme.palette;
            st.topic_sparks.clear();
        }
        self.list.sync_theme(ctx.window, &ctx.theme);
        for hdr in &mut self.header_slots {
            ctx.window
                .set_state_style(hdr.root, cat_header_state_style(&ctx.theme));
            hdr.last_collapsed = None;
            hdr.last_title = SmolStr::new_static("");
            hdr.last_count = usize::MAX;
        }
        let p = ctx.theme.palette;
        for card in &mut self.card_slots {
            ctx.window
                .set_state_style(card.root, card_state_style(&ctx.theme));
            card.pin_btn.sync_theme(ctx.window, &ctx.theme);
            Icon::new(IconName::DotsSixVertical)
                .icon_size(IconSize::Xs)
                .color(p.text_muted)
                .update_node(ctx.window, card.drag_icon, p.text_muted);
            let _ = ctx.window.set_visual_style(
                card.compare_dot,
                VisualStyle::default()
                    .with_background(p.accent)
                    .with_radius(ctx.theme.radius.pill),
            );
            card.code_lbl
                .sync_theme(ctx.window, &ctx.theme, p.text_primary);
            card.pct_lbl
                .sync_theme(ctx.window, &ctx.theme, p.text_muted);
            card.delta_lbl
                .sync_theme(ctx.window, &ctx.theme, p.text_muted);
            card.last_name = SmolStr::new_static("");
            card.last_price = SmolStr::new_static("");
            card.last_price_color = None;
            card.last_pct_color = None;
            card.last_delta_color = None;
            card.last_session = None;
            card.last_pinned = None;
            card.last_compare = None;
            card.last_overflow = None;
            card.last_quote_ver = u64::MAX;
            card.last_scheme = None;
            card.last_spark_key = None;
        }
        let _ = ctx.window.set_visual_style(
            self.drag_indicator,
            VisualStyle::default().with_background(ctx.theme.palette.accent),
        );
        let empty_msg = lang.text("widget.market_indices.empty_no_matches");
        self.last_empty_text = empty_msg.clone();
        ctx.set_text(self.empty_title_node, empty_msg);
        let _ = engine;
    }
}

fn handle_viewport_layout_change(
    live: &Rc<RefCell<GridLiveLayout>>,
    geom: &LayoutGeometry,
    win: &mut Window,
) {
    let vp_w = geom.world_rect.size.width.0;
    let vp_h = geom.world_rect.size.height.0;
    if !(vp_w.is_finite() && vp_h.is_finite() && vp_w > 1.0 && vp_h > 1.0) {
        return;
    }

    let mut st = live.borrow_mut();
    if !st.visible {
        return;
    }
    if st.cols > 0
        && (vp_w - st.vp_size.width.0).abs() <= 0.25
        && (vp_h - st.vp_size.height.0).abs() <= 0.25
    {
        return;
    }

    let inner_w = (vp_w - PAD_PX * 2.0).max(120.0);
    let (new_cols, new_card_w) = solve_grid_columns(inner_w, st.cols);
    st.vp_size = LogicalSize::new(px(vp_w), px(vp_h));
    st.cols = new_cols;
    st.card_w = new_card_w;

    let st_ref: &mut GridLiveLayout = &mut st;
    let total_content_h = rebuild_grid_layout(
        &st_ref.projected_rows,
        st_ref.projected_item_count,
        new_cols,
        new_card_w,
        &mut GridLayoutOut {
            rows: &mut st_ref.rows_scratch,
            keys: &mut st_ref.keys_scratch,
            heights: &mut st_ref.heights_scratch,
            placements: &mut st_ref.placements_scratch,
            item_rects: &mut st_ref.item_rects,
        },
    );
    st_ref.total_content_h = total_content_h;
    let new_scroll = clamp_f32(st_ref.scroll_y, 0.0, (total_content_h - vp_h).max(0.0));
    if (new_scroll - st_ref.scroll_y).abs() > 0.01 {
        st_ref.scroll_y = new_scroll;
        if win.is_alive(st_ref.rows_layer) {
            win.set_motion_scalar(
                st_ref.rows_layer,
                PropertyKind::TranslateY,
                -(new_scroll - st_ref.baked_scroll_y),
            );
        }
    }

    let vis_top = new_scroll;
    let vis_bot = new_scroll + vp_h;
    let hdr_len = st_ref.live_headers.len();
    st_ref.matched_headers_scratch.clear();
    st_ref.matched_headers_scratch.resize(hdr_len, false);
    st_ref.header_geom_scratch.clear();
    st_ref
        .header_geom_scratch
        .resize(hdr_len, (-1.0e9, -1.0e9, -1.0));
    let card_len = st_ref
        .card_nodes
        .len()
        .min(st_ref.bound_card_topics.len())
        .min(st_ref.card_sparklines.len());
    st_ref.matched_cards_scratch.clear();
    st_ref.matched_cards_scratch.resize(card_len, false);
    st_ref.card_geom_scratch.clear();
    st_ref
        .card_geom_scratch
        .resize(card_len, (-1.0e9, -1.0e9, -1.0));

    for row in &st_ref.rows_scratch {
        if let GridLayoutRow::CategoryHeader { category, y, .. } = *row {
            if y + CAT_HEADER_HEIGHT_PX < vis_top - (CARD_HEIGHT_PX + CARD_GAP_PX)
                || y > vis_bot + (CARD_HEIGHT_PX + CARD_GAP_PX)
            {
                continue;
            }
            if let Some(pos) = (0..hdr_len).find(|&i| {
                !st_ref.matched_headers_scratch[i] && st_ref.live_headers[i].2 == category
            }) {
                st_ref.matched_headers_scratch[pos] = true;
                let hdr_node = st_ref.live_headers[pos].1;
                if win.is_alive(hdr_node) {
                    let local_y = y - st_ref.baked_scroll_y;
                    st_ref.header_geom_scratch[pos] = (PAD_PX, local_y, inner_w);
                    let _ =
                        win.set_layout_style(hdr_node, cat_header_layout(PAD_PX, local_y, inner_w));
                    win.set_a11y_hidden(hdr_node, false);
                }
            }
        }
    }
    for (idx, &matched) in st_ref.matched_headers_scratch.iter().enumerate() {
        if !matched {
            let hdr_node = st_ref.live_headers[idx].1;
            if win.is_alive(hdr_node) {
                let _ = win.set_layout_style(hdr_node, LayoutStyle::default().display_none());
                win.set_a11y_hidden(hdr_node, true);
            }
        }
    }

    let chart_w = (new_card_w - 20.0).max(4.0);
    let fallback_style = SparklineStyle::line(st_ref.palette.text_muted);
    let mut card_hint = 0usize;
    for entry in &st_ref.placements_scratch {
        if entry.y + CARD_HEIGHT_PX < vis_top - (CARD_HEIGHT_PX + CARD_GAP_PX)
            || entry.y > vis_bot + (CARD_HEIGHT_PX + CARD_GAP_PX)
        {
            continue;
        }
        let matched = if card_hint < card_len
            && !st_ref.matched_cards_scratch[card_hint]
            && st_ref.bound_card_topics[card_hint] == Some(entry.topic)
        {
            Some(card_hint)
        } else {
            (0..card_len).find(|&i| {
                !st_ref.matched_cards_scratch[i] && st_ref.bound_card_topics[i] == Some(entry.topic)
            })
        };
        card_hint = card_hint.saturating_add(1);
        if let Some(slot_idx) = matched {
            st_ref.matched_cards_scratch[slot_idx] = true;
            let card_node = st_ref.card_nodes[slot_idx];
            if win.is_alive(card_node) {
                let local_y = entry.y - st_ref.baked_scroll_y;
                st_ref.card_geom_scratch[slot_idx] = (entry.x, local_y, new_card_w);
                let _ = win.set_layout_style(card_node, card_layout(entry.x, local_y, new_card_w));
                win.set_a11y_hidden(card_node, false);
                if let Some(snap) = st_ref.topic_sparks.get(&entry.topic) {
                    let data = SparklineData::new(&snap.prices).reference(snap.reference);
                    st_ref.card_sparklines[slot_idx].set_width_paint_only(
                        win,
                        px(chart_w),
                        data,
                        snap.style,
                    );
                } else {
                    st_ref.card_sparklines[slot_idx].set_width_paint_only(
                        win,
                        px(chart_w),
                        SparklineData::new(&[]),
                        fallback_style,
                    );
                }
            }
        }
    }

    for (slot_idx, &matched) in st_ref.matched_cards_scratch.iter().enumerate() {
        if !matched {
            let card_node = st_ref.card_nodes[slot_idx];
            if win.is_alive(card_node) {
                let _ = win.set_layout_style(card_node, LayoutStyle::default().display_none());
                win.set_a11y_hidden(card_node, true);
            }
        }
    }

    st_ref.last_layout_win_vp = win.viewport();
    st_ref.relayout_applied = true;
    push_action(
        &st_ref.actions,
        &st_ref.dispatcher,
        ViewAction::GridViewportResized,
    );
}

fn rebuild_grid_layout(
    projected_rows: &[ProjectedRow],
    visible_item_count: usize,
    cols: usize,
    card_w: f32,
    out: &mut GridLayoutOut<'_>,
) -> f32 {
    out.rows.clear();
    out.keys.clear();
    out.heights.clear();
    out.placements.clear();
    out.item_rects.clear();
    out.item_rects.resize(visible_item_count, LogicalRect::ZERO);

    let cols = cols.max(1);
    let mut y = PAD_PX;
    let mut row_start = 0usize;
    let mut row_count = 0usize;
    let mut card_row_seq = 0usize;

    let flush_cards = |rows: &mut Vec<GridLayoutRow>,
                       keys: &mut Vec<GridBandKey>,
                       placements: &mut [GridItemPlacement],
                       item_rects: &mut [LogicalRect],
                       y: &mut f32,
                       row_start: &mut usize,
                       row_count: &mut usize,
                       card_row_seq: &mut usize| {
        if *row_count == 0 {
            return;
        }
        let row_y = *y;
        let end = *row_start + *row_count;
        for entry in &mut placements[*row_start..end] {
            entry.y = row_y;
            if let Some(slot) = item_rects.get_mut(entry.visible_pos) {
                *slot = LogicalRect::new(px(entry.x), px(row_y), px(card_w), px(CARD_HEIGHT_PX));
            }
        }
        rows.push(GridLayoutRow::CardRow {
            start: *row_start,
            count: *row_count,
        });
        keys.push(GridBandKey::CardRow(*card_row_seq));
        *card_row_seq += 1;
        *row_start = end;
        *row_count = 0;
        *y += CARD_HEIGHT_PX + CARD_GAP_PX;
    };

    for &prow in projected_rows {
        match prow {
            ProjectedRow::CategoryHeader {
                category,
                count,
                collapsed,
            } => {
                flush_cards(
                    out.rows,
                    out.keys,
                    out.placements,
                    out.item_rects,
                    &mut y,
                    &mut row_start,
                    &mut row_count,
                    &mut card_row_seq,
                );
                out.rows.push(GridLayoutRow::CategoryHeader {
                    category,
                    count,
                    collapsed,
                    y,
                });
                out.keys.push(GridBandKey::CategoryHeader(category));
                y += CAT_HEADER_HEIGHT_PX + CAT_HEADER_GAP_PX;
            }
            ProjectedRow::Item {
                topic,
                band_idx,
                visible_pos,
            } => {
                let col_idx = row_count;
                let x = PAD_PX + col_idx as f32 * (card_w + CARD_GAP_PX);
                out.placements.push(GridItemPlacement {
                    topic,
                    band_idx,
                    visible_pos,
                    x,
                    y,
                });
                row_count += 1;
                if row_count >= cols {
                    flush_cards(
                        out.rows,
                        out.keys,
                        out.placements,
                        out.item_rects,
                        &mut y,
                        &mut row_start,
                        &mut row_count,
                        &mut card_row_seq,
                    );
                }
            }
        }
    }
    flush_cards(
        out.rows,
        out.keys,
        out.placements,
        out.item_rects,
        &mut y,
        &mut row_start,
        &mut row_count,
        &mut card_row_seq,
    );

    let total_rows = out.rows.len();
    let mut total_h = 0.0_f32;
    for (idx, row) in out.rows.iter().enumerate() {
        let top_pad = if idx == 0 { PAD_PX } else { 0.0 };
        let is_last = idx + 1 == total_rows;
        let h = match row {
            GridLayoutRow::CategoryHeader { .. } => {
                top_pad + CAT_HEADER_HEIGHT_PX + if is_last { PAD_PX } else { CAT_HEADER_GAP_PX }
            }
            GridLayoutRow::CardRow { .. } => {
                top_pad + CARD_HEIGHT_PX + if is_last { PAD_PX } else { CARD_GAP_PX }
            }
        };
        out.heights.push(h);
        total_h += h;
    }
    total_h
}

fn wire_viewport_drag_events(
    ctx: &mut UiContext<'_>,
    viewport: NodeId,
    shared: Rc<RefCell<GridSharedInteraction>>,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
) {
    for phase in [EventPhase::Capture, EventPhase::Target] {
        let sh_move = Rc::clone(&shared);
        let a_move = Rc::clone(actions);
        let d_move = dispatcher.clone();
        ctx.window.on_event(viewport, phase, move |ev, win| {
            if let RoutedEvent::PointerMove { position, .. } = ev.event {
                let mut st = sh_move.borrow_mut();
                if st.active_drag {
                    drop(st);
                    push_action(&a_move, &d_move, ViewAction::MoveDrag(position));
                    return Propagation::Stop;
                }
                if let Some(pending) = st.pending_press {
                    let dx = position.x.0 - pending.start_pos.x.0;
                    let dy = position.y.0 - pending.start_pos.y.0;
                    if pending.can_drag && (dx * dx + dy * dy).sqrt() >= DRAG_THRESHOLD_PX {
                        st.pending_press = None;
                        st.active_drag = true;
                        st.dragging_flag.set(true);
                        drop(st);
                        win.capture_pointer_with_cursor(viewport, Cursor::Grabbing);
                        push_action(
                            &a_move,
                            &d_move,
                            ViewAction::BeginDrag {
                                source: pending.topic,
                                target_kind: DragSurfaceKind::Grid,
                                pointer_pos: pending.start_pos,
                            },
                        );
                        push_action(&a_move, &d_move, ViewAction::MoveDrag(position));
                        return Propagation::Stop;
                    }
                }
            }
            Propagation::Continue
        });
    }

    let sh_up = Rc::clone(&shared);
    let a_up = Rc::clone(actions);
    let d_up = dispatcher.clone();
    for phase in [EventPhase::Capture, EventPhase::Target] {
        let sh = Rc::clone(&sh_up);
        let a = Rc::clone(&a_up);
        let d = d_up.clone();
        ctx.window
            .on_event(viewport, phase, move |ev, win| match ev.event {
                RoutedEvent::PointerUp {
                    position,
                    button: PointerButton::Primary,
                    ..
                } => {
                    let mut st = sh.borrow_mut();
                    if st.active_drag {
                        st.active_drag = false;
                        st.pending_press = None;
                        st.dragging_flag.set(false);
                        drop(st);
                        win.release_pointer(viewport);
                        push_action(&a, &d, ViewAction::EndDrag(position));
                        return Propagation::Stop;
                    }
                    if phase == EventPhase::Capture
                        && let Some(pending) = st.pending_press.take()
                    {
                        drop(st);
                        push_action(&a, &d, ViewAction::InspectTopic(pending.topic));
                        return Propagation::Stop;
                    }
                    Propagation::Continue
                }
                RoutedEvent::PointerCancel => {
                    let mut st = sh.borrow_mut();
                    let was_dragging = st.active_drag;
                    st.active_drag = false;
                    st.pending_press = None;
                    st.dragging_flag.set(false);
                    drop(st);
                    if was_dragging {
                        win.release_pointer(viewport);
                        push_action(&a, &d, ViewAction::CancelDrag);
                        return Propagation::Stop;
                    }
                    Propagation::Continue
                }
                RoutedEvent::PointerLeave if phase == EventPhase::Target => {
                    let mut st = sh.borrow_mut();
                    if !st.active_drag {
                        st.pending_press = None;
                    }
                    Propagation::Continue
                }
                _ => Propagation::Continue,
            });
    }
}

fn mount_category_header_slot(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    action_ctx: &Rc<RefCell<Option<GridActionCtx>>>,
) -> CategoryHeaderSlot {
    let p = ctx.theme.palette;
    let root = ctx.mount_box(
        parent,
        LayoutStyle::default().display_none(),
        VisualStyle::default().with_radius(ctx.theme.radius.base),
    );
    ctx.set_cursor(root, Cursor::Pointer);
    ctx.set_focusable(root, FocusPolicy::TabStop);
    ctx.set_a11y(root, accesskit::Role::Button, "", None);
    ctx.set_a11y_hidden(root, true);
    ctx.window
        .set_state_style(root, cat_header_state_style(&ctx.theme));

    let chevron_icon = Icon::new(IconName::ChevronDown)
        .icon_size(IconSize::Xs)
        .color(p.text_muted)
        .mount(ctx, root);
    ctx.window.set_pointer_transparent(chevron_icon, true);

    let title_lbl = ctx.mount_text_styled(
        root,
        SmolStr::new_static(""),
        cat_title_style(&ctx.theme, p.text_secondary),
        LayoutStyle::default().flex_shrink(1.0).min_width(px(0.0)),
    );
    ctx.window.set_pointer_transparent(title_lbl, true);

    let count_lbl = ctx.mount_text_styled(
        root,
        SmolStr::new_static(""),
        cat_count_style(&ctx.theme, p.text_muted),
        LayoutStyle::default().flex_shrink(0.0),
    );
    ctx.window.set_pointer_transparent(count_lbl, true);

    let bound_cat: Rc<Cell<Option<CategoryIdx>>> = Rc::new(Cell::new(None));
    let bc = Rc::clone(&bound_cat);
    let act = Rc::clone(action_ctx);
    ctx.window.on_event(root, EventPhase::Target, move |ev, _| {
        if matches!(
            ev.event,
            RoutedEvent::Click {
                button: PointerButton::Primary,
                ..
            } | RoutedEvent::KeyDown {
                key: KeyCode::Enter | KeyCode::Space,
                ..
            }
        ) && let Some(cat) = bc.get()
            && let Some(g) = act.borrow().as_ref()
        {
            push_action(
                &g.actions,
                &g.dispatcher,
                ViewAction::ToggleCategoryCollapse(cat),
            );
            return Propagation::Stop;
        }
        Propagation::Continue
    });

    CategoryHeaderSlot {
        root,
        chevron_icon,
        title_lbl,
        count_lbl,
        bound_cat,
        hidden: true,
        width_px: -1.0,
        last_x: -1.0e9,
        last_y: -1.0e9,
        last_collapsed: None,
        last_title: SmolStr::new_static(""),
        last_count: usize::MAX,
    }
}

fn sync_header_slot(
    window: &mut Window,
    theme: &Theme,
    slot: &mut CategoryHeaderSlot,
    params: &HeaderSyncParams<'_>,
) {
    let p = theme.palette;
    slot.bound_cat.set(Some(params.category));

    if params.force_layout
        || slot.hidden
        || (slot.width_px - params.width_px).abs() > 0.5
        || (slot.last_x - params.tx).abs() > 0.25
        || (slot.last_y - params.ty).abs() > 0.25
    {
        slot.hidden = false;
        slot.width_px = params.width_px;
        slot.last_x = params.tx;
        slot.last_y = params.ty;
        let _ = window.set_layout_style(
            slot.root,
            cat_header_layout(params.tx, params.ty, params.width_px),
        );
        window.set_a11y_hidden(slot.root, false);
    }

    if slot.last_collapsed != Some(params.collapsed) {
        slot.last_collapsed = Some(params.collapsed);
        let icon = if params.collapsed {
            IconName::ChevronRight
        } else {
            IconName::ChevronDown
        };
        Icon::new(icon)
            .icon_size(IconSize::Xs)
            .color(p.text_muted)
            .update_node(window, slot.chevron_icon, p.text_muted);
        window.set_a11y_expanded(slot.root, Some(!params.collapsed));
    }

    let title = params.engine.category(params.category).map_or("", |c| {
        if params.lang.current() == Locale::ZhCn && !c.name.zh.is_empty() {
            c.name.zh.as_str()
        } else {
            c.name.en.as_str()
        }
    });

    if slot.last_title.as_str() != title || slot.last_count != params.count {
        let title_smol = SmolStr::new(title);
        slot.last_title = title_smol.clone();
        slot.last_count = params.count;
        window.set_text_content(
            slot.title_lbl,
            TextContent::styled(title_smol, cat_title_style(theme, p.text_secondary)),
        );
        let cnt_txt = format_smolstr!("({})", params.count);
        window.set_text_content(
            slot.count_lbl,
            TextContent::styled(cnt_txt, cat_count_style(theme, p.text_muted)),
        );
        window.set_a11y_label(slot.root, format_smolstr!("{title} ({})", params.count));
    }
}

fn hide_header_slot(window: &mut Window, slot: &mut CategoryHeaderSlot) {
    slot.bound_cat.set(None);
    if !slot.hidden {
        slot.hidden = true;
        let _ = window.set_layout_style(slot.root, LayoutStyle::default().display_none());
        window.set_a11y_hidden(slot.root, true);
    }
}

fn mount_card_slot(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    action_ctx: &Rc<RefCell<Option<GridActionCtx>>>,
) -> GridCardSlot {
    let p = ctx.theme.palette;
    let sp = ctx.theme.spacing;

    let root = ctx.mount_surface(
        parent,
        SurfaceRole::SectionCard,
        LayoutStyle::default().display_none(),
    );
    ctx.set_cursor(root, Cursor::Pointer);
    ctx.set_focusable(root, FocusPolicy::TabStop);
    ctx.set_a11y(root, accesskit::Role::Button, "", None);
    ctx.set_a11y_hidden(root, true);
    ctx.window
        .set_state_style(root, card_state_style(&ctx.theme));

    let flash_overlay = ctx.mount_box(
        root,
        LayoutStyle::default().absolute().inset_all(px(0.0)),
        VisualStyle::default()
            .with_background(Color::TRANSPARENT)
            .with_radius(ctx.theme.radius.base),
    );
    ctx.window.set_pointer_transparent(flash_overlay, true);
    ctx.set_a11y_hidden(flash_overlay, true);

    let top_row = ctx.mount_box(
        root,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .height(px(20.0))
            .align_center()
            .justify_between()
            .gap(sp.xs, px(0.0))
            .flex_shrink(0.0),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(top_row, true);

    let top_left = ctx.mount_box(
        top_row,
        LayoutStyle::default()
            .row()
            .flex_grow(1.0)
            .flex_basis(px(0.0))
            .min_width(px(0.0))
            .align_center()
            .gap(sp.xs, px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(top_left, true);

    let drag_handle = ctx.mount_box(
        top_left,
        LayoutStyle::default().display_none(),
        VisualStyle::default(),
    );
    ctx.set_local_layer(drag_handle, LocalLayer::Overlay);
    ctx.set_cursor(drag_handle, Cursor::Grab);
    ctx.window.set_pointer_transparent(drag_handle, true);
    ctx.set_a11y_hidden(drag_handle, true);
    let drag_icon = Icon::new(IconName::DotsSixVertical)
        .icon_size(IconSize::Xs)
        .color(p.text_muted)
        .mount(ctx, drag_handle);
    ctx.window.set_pointer_transparent(drag_icon, true);

    let code_lbl = RetainedText::new(
        RetainedTextMode::IntrinsicTabularSans,
        TextRole::ControlLabel,
        p.text_primary,
    )
    .tabular(false)
    .wrap(TextWrap::NoWrap)
    .overflow(TextOverflow::Ellipsis)
    .max_lines(Some(1))
    .pointer_transparent(true)
    .layout(LayoutStyle::default().flex_shrink(1.0).min_width(px(0.0)))
    .mount(ctx, top_left, "");

    let compare_dot = ctx.mount_box(
        top_left,
        LayoutStyle::default().display_none(),
        VisualStyle::default()
            .with_background(p.accent)
            .with_radius(ctx.theme.radius.pill),
    );
    ctx.window.set_pointer_transparent(compare_dot, true);
    ctx.set_a11y_hidden(compare_dot, true);

    let top_right = ctx.mount_box(
        top_row,
        LayoutStyle::default()
            .row()
            .align_center()
            .gap(sp.xs, px(0.0))
            .flex_shrink(0.0),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(top_right, true);

    let session_badge = Badge::new("")
        .tone(BadgeTone::Neutral)
        .tabular(true)
        .mount(ctx, top_right);
    ctx.window
        .set_pointer_transparent(session_badge.root(), true);

    let bound_topic: Rc<Cell<Option<TopicIdx>>> = Rc::new(Cell::new(None));
    let can_drag_cell: Rc<Cell<bool>> = Rc::new(Cell::new(false));

    let bt_pin = Rc::clone(&bound_topic);
    let act_pin = Rc::clone(action_ctx);
    let pin_btn = Button::icon(IconName::Pin, "Pin")
        .style(ButtonStyle::TintOnly)
        .size(ControlSize::Xs)
        .icon_size(IconSize::Xs.px())
        .tint_colors(ButtonTintColors::muted(&ctx.theme))
        .mount_with(ctx, top_right, move || {
            if let Some(topic) = bt_pin.get()
                && let Some(g) = act_pin.borrow().as_ref()
            {
                push_action(&g.actions, &g.dispatcher, ViewAction::TogglePin(topic));
            }
        });
    ctx.window
        .on_event(pin_btn.root(), EventPhase::Target, |ev, _| {
            if matches!(
                ev.event,
                RoutedEvent::PointerDown {
                    button: PointerButton::Primary,
                    ..
                }
            ) {
                return Propagation::Stop;
            }
            Propagation::Continue
        });

    let sub_row = ctx.mount_box(
        root,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .height(px(16.0))
            .align_center()
            .justify_between()
            .gap(sp.xs, px(0.0))
            .flex_shrink(0.0),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(sub_row, true);

    let name_lbl = ctx.mount_text_styled(
        sub_row,
        SmolStr::new_static(""),
        card_name_style(&ctx.theme, p.text_muted),
        LayoutStyle::default()
            .flex_grow(1.0)
            .flex_basis(px(0.0))
            .min_width(px(0.0)),
    );
    ctx.window.set_pointer_transparent(name_lbl, true);

    let overflow_badge_slot = ctx.mount_box(
        sub_row,
        LayoutStyle::default().display_none(),
        VisualStyle::default(),
    );
    ctx.window
        .set_pointer_transparent(overflow_badge_slot, true);
    let overflow_badge = Badge::new("")
        .tone(BadgeTone::Warning)
        .mount(ctx, overflow_badge_slot);
    ctx.window
        .set_pointer_transparent(overflow_badge.root(), true);

    let mid_row = ctx.mount_box(
        root,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .height(px(28.0))
            .align_center()
            .justify_between()
            .gap(sp.xs, px(0.0))
            .flex_shrink(0.0),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(mid_row, true);

    let price_lbl = ctx.mount_text_styled(
        mid_row,
        SmolStr::new_static("--"),
        card_price_style(&ctx.theme, p.text_muted),
        LayoutStyle::default()
            .flex_grow(1.0)
            .flex_basis(px(0.0))
            .min_width(px(0.0)),
    );
    ctx.window.set_pointer_transparent(price_lbl, true);

    let change_col = ctx.mount_box(
        mid_row,
        LayoutStyle::default().column().flex_shrink(0.0),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(change_col, true);

    let pct_lbl = RetainedText::new(
        RetainedTextMode::IntrinsicTabularSans,
        TextRole::NumericCompact,
        p.text_muted,
    )
    .tabular(true)
    .align(TextAlign::End)
    .wrap(TextWrap::NoWrap)
    .overflow(TextOverflow::Clip)
    .max_lines(Some(1))
    .pointer_transparent(true)
    .layout(LayoutStyle::default().flex_shrink(0.0))
    .mount(ctx, change_col, "--");

    let delta_lbl = RetainedText::new(
        RetainedTextMode::IntrinsicTabularSans,
        TextRole::Meta,
        p.text_muted,
    )
    .tabular(true)
    .align(TextAlign::End)
    .wrap(TextWrap::NoWrap)
    .overflow(TextOverflow::Clip)
    .max_lines(Some(1))
    .pointer_transparent(true)
    .layout(LayoutStyle::default().flex_shrink(0.0))
    .mount(ctx, change_col, "--");

    let init_spark_w = (IDEAL_CARD_WIDTH_PX - 20.0).max(4.0);
    let sparkline = Sparkline::new(px(init_spark_w), px(CHART_REL_H), p.text_muted)
        .fill_width(true)
        .mount(ctx, root, SparklineData::new(&[]));

    let bt_dh = Rc::clone(&bound_topic);
    let cd_dh = Rc::clone(&can_drag_cell);
    let act_dh = Rc::clone(action_ctx);
    ctx.window
        .on_event(drag_handle, EventPhase::Target, move |ev, win| {
            if let RoutedEvent::PointerDown {
                button: PointerButton::Primary,
                position,
                ..
            } = ev.event
                && cd_dh.get()
                && let Some(topic) = bt_dh.get()
                && let Some(g) = act_dh.borrow().as_ref()
            {
                {
                    let mut st = g.shared.borrow_mut();
                    st.pending_press = None;
                    st.active_drag = true;
                    st.dragging_flag.set(true);
                }
                win.capture_pointer_with_cursor(g.viewport, Cursor::Grabbing);
                push_action(
                    &g.actions,
                    &g.dispatcher,
                    ViewAction::BeginDrag {
                        source: topic,
                        target_kind: DragSurfaceKind::Grid,
                        pointer_pos: position,
                    },
                );
                return Propagation::Stop;
            }
            Propagation::Continue
        });

    let bt_card = Rc::clone(&bound_topic);
    let cd_card = Rc::clone(&can_drag_cell);
    let act_card = Rc::clone(action_ctx);
    ctx.window
        .on_event(root, EventPhase::Target, move |ev, _| match ev.event {
            RoutedEvent::PointerEnter { .. } => {
                let borrow = act_card.borrow();
                let Some(g) = borrow.as_ref() else {
                    return Propagation::Continue;
                };
                {
                    let st = g.shared.borrow();
                    if st.dragging_flag.get() || st.pending_press.is_some() {
                        return Propagation::Continue;
                    }
                }
                if let Some(topic) = bt_card.get() {
                    push_action(
                        &g.actions,
                        &g.dispatcher,
                        ViewAction::HoverTopic {
                            topic: Some(topic),
                            anchor: Some(root),
                            point: None,
                            enable_preview: false,
                        },
                    );
                }
                Propagation::Continue
            }
            RoutedEvent::PointerLeave => {
                if let Some(g) = act_card.borrow().as_ref()
                    && !g.shared.borrow().dragging_flag.get()
                {
                    push_action(
                        &g.actions,
                        &g.dispatcher,
                        ViewAction::HoverTopic {
                            topic: None,
                            anchor: None,
                            point: None,
                            enable_preview: false,
                        },
                    );
                }
                Propagation::Continue
            }
            RoutedEvent::PointerDown {
                button: PointerButton::Primary,
                position,
                ..
            } => {
                if let Some(topic) = bt_card.get()
                    && let Some(g) = act_card.borrow().as_ref()
                {
                    g.shared.borrow_mut().pending_press = Some(PendingCardPress {
                        topic,
                        can_drag: cd_card.get(),
                        start_pos: position,
                    });
                }
                Propagation::Stop
            }
            RoutedEvent::PointerDown {
                button: PointerButton::Secondary,
                position,
                ..
            } => {
                if let Some(topic) = bt_card.get()
                    && let Some(g) = act_card.borrow().as_ref()
                {
                    push_action(
                        &g.actions,
                        &g.dispatcher,
                        ViewAction::OpenContextMenu {
                            topic,
                            pos: position,
                        },
                    );
                    return Propagation::Stop;
                }
                Propagation::Continue
            }
            RoutedEvent::KeyDown {
                key: KeyCode::Enter | KeyCode::Space,
                ..
            } => {
                if let Some(topic) = bt_card.get()
                    && let Some(g) = act_card.borrow().as_ref()
                {
                    push_action(&g.actions, &g.dispatcher, ViewAction::InspectTopic(topic));
                    return Propagation::Stop;
                }
                Propagation::Continue
            }
            _ => Propagation::Continue,
        });

    GridCardSlot {
        root,
        flash_overlay,
        drag_handle,
        drag_icon,
        name_lbl,
        compare_dot,
        session_badge,
        pin_btn,
        code_lbl,
        overflow_badge_slot,
        overflow_badge,
        price_lbl,
        pct_lbl,
        delta_lbl,
        sparkline,
        bound_topic,
        can_drag_cell,
        hidden: true,
        width_px: -1.0,
        last_x: -1.0e9,
        last_y: -1.0e9,
        drag_handle_visible: false,
        last_name: SmolStr::new_static(""),
        last_price: SmolStr::new_static("--"),
        last_price_color: None,
        last_pct_color: None,
        last_delta_color: None,
        last_session: None,
        last_pinned: None,
        last_compare: Some(false),
        last_overflow: None,
        last_quote_ver: u64::MAX,
        last_scheme: None,
        last_spark_key: None,
        last_spark_w: init_spark_w,
        spark_has_content: false,
        last_is_zh: false,
        last_source_dimmed: false,
        flash_active: false,
    }
}

fn sync_card_slot(
    window: &mut Window,
    theme: &Theme,
    slot: &mut GridCardSlot,
    params: &CardSyncParams<'_>,
) -> bool {
    let Some(rec) = params.engine.topic(params.entry.topic) else {
        hide_card_slot(window, slot);
        return false;
    };

    let p = theme.palette;
    let rebind = slot.hidden || slot.bound_topic.get() != Some(params.entry.topic);
    slot.bound_topic.set(Some(params.entry.topic));
    slot.can_drag_cell.set(params.can_drag);

    if params.force_layout
        || slot.hidden
        || (slot.width_px - params.card_w).abs() > 0.5
        || (slot.last_x - params.entry.x).abs() > 0.25
        || (slot.last_y - params.local_y).abs() > 0.25
    {
        slot.hidden = false;
        slot.width_px = params.card_w;
        slot.last_x = params.entry.x;
        slot.last_y = params.local_y;
        let _ = window.set_layout_style(
            slot.root,
            card_layout(params.entry.x, params.local_y, params.card_w),
        );
        window.set_a11y_hidden(slot.root, false);
    }

    if slot.drag_handle_visible != params.can_drag {
        slot.drag_handle_visible = params.can_drag;
        window.set_pointer_transparent(slot.drag_handle, !params.can_drag);
        let _ = window.set_layout_style(
            slot.drag_handle,
            if params.can_drag {
                drag_handle_layout()
            } else {
                LayoutStyle::default().display_none()
            },
        );
    }

    let mut a11y_needs_update = false;
    if slot.code_lbl.set_text(window, rec.code.as_str()) != RetainedTextUpdate::Unchanged {
        a11y_needs_update = true;
    }

    if rebind || slot.last_is_zh != params.is_zh || slot.last_name.is_empty() {
        slot.last_is_zh = params.is_zh;
        let name = SmolStr::new(rec.localized_name(params.is_zh));
        if slot.last_name != name {
            slot.last_name = name.clone();
            let _ = window.set_text_content_paint_only(
                slot.name_lbl,
                TextContent::styled(name, card_name_style(theme, p.text_muted)),
            );
            a11y_needs_update = true;
        }
    }

    if a11y_needs_update {
        window.set_a11y_label(
            slot.root,
            format_smolstr!("{} ({})", slot.last_name, slot.code_lbl.last_text()),
        );
    }

    if slot.last_compare != Some(rec.in_compare) {
        slot.last_compare = Some(rec.in_compare);
        let _ = window.set_layout_style(
            slot.compare_dot,
            if rec.in_compare {
                LayoutStyle::default()
                    .size(px(COMPARE_DOT_PX), px(COMPARE_DOT_PX))
                    .flex_shrink(0.0)
            } else {
                LayoutStyle::default().display_none()
            },
        );
    }

    let locale = params.lang.current();
    let pin_key = (rec.pinned, locale);
    if slot.last_pinned != Some(pin_key) {
        slot.last_pinned = Some(pin_key);
        slot.pin_btn.set_active(window, rec.pinned, theme);
        let pin_icon = if rec.pinned {
            IconName::PinFill
        } else {
            IconName::Pin
        };
        let pin_tip = params.lang.text(if rec.pinned {
            "widget.market_indices.context.unpin"
        } else {
            "widget.market_indices.context.pin"
        });
        slot.pin_btn.set_icon(window, pin_icon, theme);
        slot.pin_btn.set_label(window, pin_tip.clone());
        window.set_tooltip(slot.pin_btn.root(), Some(pin_tip));
        slot.pin_btn.set_tint_colors(
            window,
            Some(if rec.pinned {
                ButtonTintColors::accent(theme)
            } else {
                ButtonTintColors::muted(theme)
            }),
            theme,
        );
    }

    let session_key = (rec.session.status, locale);
    if slot.last_session != Some(session_key) {
        slot.last_session = Some(session_key);
        slot.session_badge.set_content(
            window,
            format_session_state(params.lang, rec.session.status),
            session_badge_tone(rec.session.status),
            theme,
        );
    }

    let is_overflow = rec.quota == QuotaStatus::Overflow;
    let overflow_key = (is_overflow, locale);
    if slot.last_overflow != Some(overflow_key) {
        let prev_is_overflow = slot.last_overflow.map(|(ov, _)| ov);
        slot.last_overflow = Some(overflow_key);
        if is_overflow {
            if prev_is_overflow != Some(true) {
                let _ = window.set_layout_style(
                    slot.overflow_badge_slot,
                    LayoutStyle::default().row().align_center().flex_shrink(0.0),
                );
            }
            slot.overflow_badge.set_content(
                window,
                params
                    .lang
                    .text("widget.market_indices.quota_overflow_badge"),
                BadgeTone::Warning,
                theme,
            );
        } else if prev_is_overflow != Some(false) {
            let _ = window.set_layout_style(
                slot.overflow_badge_slot,
                LayoutStyle::default().display_none(),
            );
        }
    }

    let quote_ver = rec.quote.map_or(0, |q| q.version);
    let scheme = theme.config.market_scheme;
    if rebind || slot.last_quote_ver != quote_ver || slot.last_scheme != Some(scheme) {
        slot.last_quote_ver = quote_ver;
        slot.last_scheme = Some(scheme);

        let (price_txt, pct_txt, delta_txt, price_col, delta_col) = if let Some(q) = rec.quote {
            let dir_col = match q.direction {
                crate::model::MoveDirection::Up => p.market_up,
                crate::model::MoveDirection::Down => p.market_down,
                crate::model::MoveDirection::Flat => p.text_secondary,
            };
            let p_col = match q.direction {
                crate::model::MoveDirection::Up => p.market_up,
                crate::model::MoveDirection::Down => p.market_down,
                crate::model::MoveDirection::Flat => p.text_primary,
            };
            (
                format_price(q.last_price, rec.clamped_decimals(), rec.asset_class),
                format_change_pct(q.change_pct),
                format_signed_change(q.delta, rec.clamped_decimals(), rec.asset_class),
                p_col,
                dir_col,
            )
        } else {
            let muted = p.text_muted;
            (
                SmolStr::new_static("--"),
                SmolStr::new_static("--"),
                SmolStr::new_static("--"),
                muted,
                muted,
            )
        };

        if slot.last_price_color != Some(price_col) {
            slot.last_price_color = Some(price_col);
            slot.last_price = price_txt.clone();
            let _ = window.set_text_content_paint_only(
                slot.price_lbl,
                TextContent::styled(price_txt, card_price_style(theme, price_col)),
            );
        } else if slot.last_price != price_txt {
            slot.last_price = price_txt.clone();
            let _ = window.set_text_paint_only(slot.price_lbl, price_txt);
        }

        if slot.last_pct_color != Some(delta_col) {
            slot.last_pct_color = Some(delta_col);
            let _ = slot
                .pct_lbl
                .set_text_and_color(window, pct_txt.as_str(), delta_col);
        } else {
            let _ = slot.pct_lbl.set_text(window, pct_txt.as_str());
        }

        if slot.last_delta_color != Some(delta_col) {
            slot.last_delta_color = Some(delta_col);
            let _ = slot
                .delta_lbl
                .set_text_and_color(window, delta_txt.as_str(), delta_col);
        } else {
            let _ = slot.delta_lbl.set_text(window, delta_txt.as_str());
        }
    }

    let chart_w = (params.card_w - 20.0).max(4.0);
    let spark_quote_sig = if rec.intraday.prices.len() >= 2 {
        let pos_bit = u64::from(rec.quote.is_none_or(|q| q.change_pct >= 0.0));
        let allow_non_pos =
            rec.asset_class == kytrix_model::domains::MarketIndexAssetClass::BondYield;
        let intra_ref_ok = rec.intraday.prev_close_price.is_finite()
            && (allow_non_pos || rec.intraday.prev_close_price > 0.0);
        let ref_bits = if intra_ref_ok {
            0u64
        } else {
            rec.quote.map_or(0, |q| q.prev_close_price.to_bits())
        };
        (ref_bits & !1u64) | pos_bit
    } else {
        quote_ver
    };
    let spark_key = (
        rec.intraday.version,
        spark_quote_sig,
        scheme,
        params.palette_hash,
    );
    let width_changed = (slot.last_spark_w - chart_w).abs() > 0.1;
    let data_changed = rebind || slot.last_spark_key != Some(spark_key);
    if width_changed || data_changed {
        let sp = resolve_topic_sparkline(rec, &p);
        if sp.is_empty() {
            if width_changed {
                slot.sparkline.set_width_paint_only(
                    window,
                    px(chart_w),
                    SparklineData::new(&[]),
                    sp.style,
                );
            } else if slot.spark_has_content {
                slot.sparkline.clear(window);
            }
            slot.spark_has_content = false;
        } else {
            if width_changed {
                slot.sparkline
                    .set_width_paint_only(window, px(chart_w), sp.data(), sp.style);
            } else {
                slot.sparkline.update(window, sp.data(), sp.style);
            }
            slot.spark_has_content = true;
        }
        slot.last_spark_w = chart_w;
        slot.last_spark_key = Some(spark_key);
        return true;
    }
    false
}

fn hide_card_slot(window: &mut Window, slot: &mut GridCardSlot) {
    slot.bound_topic.set(None);
    if !slot.hidden {
        slot.hidden = true;
        let _ = window.set_layout_style(slot.root, LayoutStyle::default().display_none());
        window.set_a11y_hidden(slot.root, true);
    }
    if slot.last_source_dimmed {
        slot.last_source_dimmed = false;
        window.set_motion_scalar(slot.root, PropertyKind::Opacity, 1.0);
    }
    if slot.flash_active {
        slot.flash_active = false;
        window.cancel_node_animations(slot.flash_overlay);
        window.animate_color(
            Some(slot.flash_overlay),
            PropertyKind::Fill,
            Color::TRANSPARENT,
            Color::TRANSPARENT,
            0.0,
            Easing::Linear,
            RepeatMode::Once,
            0.0,
        );
    }
}

fn apply_card_flash(
    window: &mut Window,
    theme: &Theme,
    slot: &mut GridCardSlot,
    action: SlotFlashAction,
) {
    match action {
        SlotFlashAction::TriggerFresh {
            direction,
            peak_opacity,
            duration_s,
        } => {
            let col = theme
                .market_color(direction == TickFlashDirection::Up)
                .with_opacity(peak_opacity);
            window.cancel_node_animations(slot.flash_overlay);
            window.animate_color(
                Some(slot.flash_overlay),
                PropertyKind::Fill,
                col,
                Color::TRANSPARENT,
                duration_s,
                Easing::EaseOut,
                RepeatMode::Once,
                0.0,
            );
            slot.flash_active = true;
        }
        SlotFlashAction::KeepRunning => {
            slot.flash_active = true;
        }
        SlotFlashAction::TransferRemaining {
            direction,
            from_opacity,
            remaining_s,
        } => {
            let col = theme
                .market_color(direction == TickFlashDirection::Up)
                .with_opacity(from_opacity);
            window.cancel_node_animations(slot.flash_overlay);
            window.animate_color(
                Some(slot.flash_overlay),
                PropertyKind::Fill,
                col,
                Color::TRANSPARENT,
                remaining_s,
                Easing::EaseOut,
                RepeatMode::Once,
                0.0,
            );
            slot.flash_active = true;
        }
        SlotFlashAction::EnsureOff => {
            if slot.flash_active {
                slot.flash_active = false;
                window.cancel_node_animations(slot.flash_overlay);
                window.animate_color(
                    Some(slot.flash_overlay),
                    PropertyKind::Fill,
                    Color::TRANSPARENT,
                    Color::TRANSPARENT,
                    0.0,
                    Easing::Linear,
                    RepeatMode::Once,
                    0.0,
                );
            }
        }
    }
}

fn cat_header_layout(x: f32, y: f32, width_px: f32) -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .absolute()
        .inset_xy(px(x), px(y))
        .size(px(width_px), px(CAT_HEADER_HEIGHT_PX))
        .padding(LogicalEdges::xy(px(6.0), px(0.0)))
        .align_center()
        .gap(px(6.0), px(0.0))
        .overflow_hidden()
}

fn cat_header_state_style(theme: &Theme) -> NodeStateStyle {
    let p = theme.palette;
    let m = theme.motion;
    NodeStateStyle::default()
        .with_rest(StateStyleTarget::default().with_fill(Color::TRANSPARENT))
        .with_hover(StateStyleTarget::default().with_fill(p.hover_veil))
        .with_pressed(StateStyleTarget::default().with_fill(p.active_veil))
        .with_focus_ring(theme.focus_ring())
        .with_durations(m.hover_duration_s, m.press_duration_s)
}

fn drag_handle_layout() -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .size(px(14.0), px(18.0))
        .align_center()
        .justify_center()
        .flex_shrink(0.0)
}

fn card_layout(x: f32, y: f32, card_w: f32) -> LayoutStyle {
    LayoutStyle::default()
        .column()
        .absolute()
        .inset_xy(px(x), px(y))
        .size(px(card_w), px(CARD_HEIGHT_PX))
        .padding(LogicalEdges::all(px(10.0)))
        .gap(px(0.0), px(4.0))
        .overflow_hidden()
}

fn card_state_style(theme: &Theme) -> NodeStateStyle {
    let p = theme.palette;
    let m = theme.motion;
    NodeStateStyle::default()
        .with_rest(StateStyleTarget::default().with_fill(p.section_card))
        .with_hover(StateStyleTarget::default().with_fill(p.control_hover))
        .with_pressed(StateStyleTarget::default().with_fill(p.active_veil))
        .with_focus_ring(theme.focus_ring())
        .with_durations(m.hover_duration_s, m.press_duration_s)
}

fn cat_title_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::SectionTitle, color);
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

fn cat_count_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Meta, color).tabular();
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts.max_lines = Some(1);
    ts
}

fn card_name_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Meta, color);
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

fn card_price_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::DisplayKpi, color);
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts.max_lines = Some(1);
    ts
}

#[inline(always)]
fn fnv_mix(hash: u64, value: u64) -> u64 {
    (hash ^ value).wrapping_mul(0x100000001b3)
}

#[inline(always)]
fn color_key_u64(color: Color) -> u64 {
    u32::from_le_bytes(color.to_srgb_u8()) as u64
}

#[inline(always)]
fn palette_spark_hash(p: &TerminalPalette, scheme: MarketColorScheme) -> u64 {
    let scheme_u8: u64 = match scheme {
        MarketColorScheme::International => 0,
        MarketColorScheme::Asia => 1,
    };
    let mut h = 0xcbf29ce484222325u64;
    h = fnv_mix(h, scheme_u8);
    h = fnv_mix(h, color_key_u64(p.market_up));
    h = fnv_mix(h, color_key_u64(p.market_down));
    h = fnv_mix(h, color_key_u64(p.text_muted));
    fnv_mix(h, color_key_u64(p.divider))
}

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
    chart::ChartContent,
    color::Color,
    controls::{
        button::{Button, ButtonHandle, ButtonStyle, ButtonTintColors},
        feedback::{Badge, BadgeHandle, BadgeTone},
        scrollbar::{OverlayScrollbar, OverlayScrollbarHandle},
    },
    event::{KeyCode, PointerButton},
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        surface::EmptyState,
    },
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
    scene::{SparklineCache, SparklineSlot, UnitSparkSnapshot, batch_from_unit_snapshots},
    view::{
        actions::{ActionSink, DragSurfaceKind, ViewAction, push_action},
        text_sync::{set_text_content_shape_aware, set_text_shape_aware},
    },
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
const CHART_REL_X: f32 = 10.0;
const CHART_REL_Y: f32 = 86.0;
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
        y: f32,
        start: usize,
        count: usize,
    },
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
    code_lbl: NodeId,
    overflow_badge_slot: NodeId,
    overflow_badge: BadgeHandle,
    price_lbl: NodeId,
    pct_lbl: NodeId,
    delta_lbl: NodeId,
    bound_topic: Rc<Cell<Option<TopicIdx>>>,
    can_drag_cell: Rc<Cell<bool>>,
    hidden: bool,
    width_px: f32,
    last_x: f32,
    last_y: f32,
    drag_handle_visible: bool,
    last_name: SmolStr,
    last_code: SmolStr,
    last_price: SmolStr,
    last_pct: SmolStr,
    last_delta: SmolStr,
    last_price_color: Option<Color>,
    last_pct_color: Option<Color>,
    last_delta_color: Option<Color>,
    last_session: Option<(MarketSessionKind, Locale)>,
    last_pinned: Option<(bool, Locale)>,
    last_compare: Option<bool>,
    last_overflow: Option<(bool, Locale)>,
    last_quote_ver: u64,
    last_scheme: Option<MarketColorScheme>,
    last_is_zh: bool,
    last_source_dimmed: bool,
    flash_active: bool,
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
    projected_rows: Vec<ProjectedRow>,
    projected_item_count: usize,
    visible: bool,
    cols: usize,
    card_w: f32,
    vp_size: LogicalSize,
    scroll_px: f32,
    total_content_h: f32,
    rows: Vec<GridLayoutRow>,
    card_placements: Vec<GridItemPlacement>,
    item_rects: Vec<LogicalRect>,
    header_nodes: Vec<NodeId>,
    bound_header_cats: Vec<Option<CategoryIdx>>,
    header_shown: Vec<bool>,
    header_geom: Vec<(f32, f32, f32)>,
    card_nodes: Vec<NodeId>,
    bound_card_topics: Vec<Option<TopicIdx>>,
    card_shown: Vec<bool>,
    card_geom: Vec<(f32, f32, f32)>,
    unit_sparks: AHashMap<TopicIdx, UnitSparkSnapshot>,
    palette: TerminalPalette,
    scheme_u8: u8,
    chart_version: u64,
    chart_has_content: bool,
    chart_sig: u64,
    matched_all_visible: bool,
    chart_content_scratch: ChartContent,
    relayout_applied: bool,
    last_layout_win_vp: LogicalSize,
    grid_chart_canvas: NodeId,
    scroll_px_cell: Rc<Cell<f32>>,
    max_scroll_cell: Rc<Cell<f32>>,
    actions: ActionSink,
    dispatcher: Dispatcher,
    matched_headers_scratch: Vec<bool>,
    matched_cards_scratch: Vec<bool>,
    matched_sparks_scratch: Vec<(TopicIdx, f32, f32)>,
}

impl GridLiveLayout {
    fn new(
        palette: TerminalPalette,
        grid_chart_canvas: NodeId,
        scroll_px_cell: Rc<Cell<f32>>,
        max_scroll_cell: Rc<Cell<f32>>,
        actions: ActionSink,
        dispatcher: Dispatcher,
    ) -> Self {
        Self {
            projected_rows: Vec::with_capacity(32),
            projected_item_count: 0,
            visible: true,
            cols: 0,
            card_w: IDEAL_CARD_WIDTH_PX,
            vp_size: LogicalSize::ZERO,
            scroll_px: 0.0,
            total_content_h: 0.0,
            rows: Vec::with_capacity(32),
            card_placements: Vec::with_capacity(64),
            item_rects: Vec::with_capacity(64),
            header_nodes: Vec::with_capacity(8),
            bound_header_cats: Vec::with_capacity(8),
            header_shown: Vec::with_capacity(8),
            header_geom: Vec::with_capacity(8),
            card_nodes: Vec::with_capacity(16),
            bound_card_topics: Vec::with_capacity(16),
            card_shown: Vec::with_capacity(16),
            card_geom: Vec::with_capacity(16),
            unit_sparks: AHashMap::with_capacity(64),
            palette,
            scheme_u8: 0,
            chart_version: 0,
            chart_has_content: false,
            chart_sig: 0,
            matched_all_visible: false,
            chart_content_scratch: ChartContent::new(),
            relayout_applied: false,
            last_layout_win_vp: LogicalSize::ZERO,
            grid_chart_canvas,
            scroll_px_cell,
            max_scroll_cell,
            actions,
            dispatcher,
            matched_headers_scratch: Vec::with_capacity(8),
            matched_cards_scratch: Vec::with_capacity(24),
            matched_sparks_scratch: Vec::with_capacity(24),
        }
    }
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
    grid_chart_canvas: NodeId,
    headers_layer: NodeId,
    cards_layer: NodeId,
    drag_indicator: NodeId,
    empty_wrap: NodeId,
    empty_title_node: NodeId,
    scrollbar: OverlayScrollbarHandle,
    header_slots: Vec<CategoryHeaderSlot>,
    card_slots: Vec<GridCardSlot>,
    layout_rows: Vec<GridLayoutRow>,
    card_placements: Vec<GridItemPlacement>,
    item_rects: Vec<LogicalRect>,
    visible_topics_scratch: Vec<Option<TopicIdx>>,
    prev_topics_scratch: Vec<Option<TopicIdx>>,
    pending_headers_scratch: Vec<(CategoryIdx, usize, bool, f32)>,
    header_slot_used_scratch: Vec<bool>,
    header_assigned_slot_scratch: Vec<usize>,
    pending_cards_scratch: Vec<GridItemPlacement>,
    card_slot_used_scratch: Vec<bool>,
    card_assigned_slot_scratch: Vec<usize>,
    flash_actions_scratch: Vec<SlotFlashAction>,
    spark_slots_scratch: Vec<SparklineSlot>,
    chart_content_scratch: ChartContent,
    chart_has_content: bool,
    chart_version: u64,
    last_chart_sig: u64,
    last_unit_sparks_resamples: u64,
    last_proj_ver: u64,
    last_data_ver: u64,
    last_sync_locale: Option<Locale>,
    last_sync_scheme: Option<MarketColorScheme>,
    any_card_flash_or_dim: bool,
    last_proj_cols: usize,
    last_proj_card_w: f32,
    last_sb_vp_h: f32,
    last_sb_content_h: f32,
    last_sb_scroll_px: f32,
    total_content_h: f32,
    viewport_size: LogicalSize,
    cols: usize,
    card_w: f32,
    empty_visible: bool,
    last_empty_text: SmolStr,
    drag_indicator_visible: bool,
    shared: Rc<RefCell<GridSharedInteraction>>,
    live: Rc<RefCell<GridLiveLayout>>,
    scroll_px_cell: Rc<Cell<f32>>,
    max_scroll_cell: Rc<Cell<f32>>,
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

        let grid_chart_canvas = ctx.mount_chart(
            viewport,
            ChartContent::new(),
            LayoutStyle::default()
                .absolute()
                .inset_all(px(0.0))
                .overflow_hidden(),
        );
        ctx.set_local_layer(grid_chart_canvas, LocalLayer::Raised);
        ctx.window.set_pointer_transparent(grid_chart_canvas, true);
        ctx.set_a11y_hidden(grid_chart_canvas, true);

        let headers_layer = ctx.mount_box(
            viewport,
            LayoutStyle::default()
                .absolute()
                .inset_all(px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(headers_layer, true);

        let cards_layer = ctx.mount_box(
            viewport,
            LayoutStyle::default()
                .absolute()
                .inset_all(px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(cards_layer, true);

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

        let scroll_px_cell = Rc::new(Cell::new(0.0));
        let max_scroll_cell = Rc::new(Cell::new(0.0));

        let a_sc = Rc::clone(actions);
        let d_sc = dispatcher.clone();
        let scrollbar = OverlayScrollbar::vertical().mount(ctx, viewport, move |next_px| {
            push_action(&a_sc, &d_sc, ViewAction::ScrollGridPx(next_px));
        });

        let live = Rc::new(RefCell::new(GridLiveLayout::new(
            p,
            grid_chart_canvas,
            Rc::clone(&scroll_px_cell),
            Rc::clone(&max_scroll_cell),
            Rc::clone(actions),
            dispatcher.clone(),
        )));

        let live_obs = Rc::clone(&live);
        ctx.window.on_layout_change(viewport, move |geom, win| {
            handle_viewport_layout_change(&live_obs, geom, win);
        });

        wire_viewport_events(
            ctx,
            viewport,
            Rc::clone(&shared),
            Rc::clone(&scroll_px_cell),
            Rc::clone(&max_scroll_cell),
            actions,
            dispatcher,
        );

        Self {
            root,
            viewport,
            grid_chart_canvas,
            headers_layer,
            cards_layer,
            drag_indicator,
            empty_wrap,
            empty_title_node,
            scrollbar,
            header_slots: Vec::with_capacity(8),
            card_slots: Vec::with_capacity(16),
            layout_rows: Vec::with_capacity(32),
            card_placements: Vec::with_capacity(64),
            item_rects: Vec::with_capacity(64),
            visible_topics_scratch: Vec::with_capacity(24),
            prev_topics_scratch: Vec::with_capacity(24),
            pending_headers_scratch: Vec::with_capacity(8),
            header_slot_used_scratch: Vec::with_capacity(8),
            header_assigned_slot_scratch: Vec::with_capacity(8),
            pending_cards_scratch: Vec::with_capacity(24),
            card_slot_used_scratch: Vec::with_capacity(24),
            card_assigned_slot_scratch: Vec::with_capacity(24),
            flash_actions_scratch: Vec::with_capacity(24),
            spark_slots_scratch: Vec::with_capacity(24),
            chart_content_scratch: ChartContent::new(),
            chart_has_content: false,
            chart_version: 0,
            last_chart_sig: 0,
            last_unit_sparks_resamples: u64::MAX,
            last_proj_ver: 0,
            last_data_ver: 0,
            last_sync_locale: None,
            last_sync_scheme: None,
            any_card_flash_or_dim: false,
            last_proj_cols: 0,
            last_proj_card_w: 0.0,
            last_sb_vp_h: -1.0,
            last_sb_content_h: -1.0,
            last_sb_scroll_px: -1.0,
            total_content_h: 0.0,
            viewport_size: LogicalSize::ZERO,
            cols: 0,
            card_w: IDEAL_CARD_WIDTH_PX,
            empty_visible: false,
            last_empty_text: empty_title,
            drag_indicator_visible: false,
            shared,
            live,
            scroll_px_cell,
            max_scroll_cell,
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

    pub const fn grid_chart_node(&self) -> NodeId {
        self.grid_chart_canvas
    }

    pub const fn drag_indicator_node(&self) -> NodeId {
        self.drag_indicator
    }

    pub fn mounted_card_slots(&self) -> usize {
        self.card_slots.len()
    }

    pub fn total_content_height(&self) -> f32 {
        self.live.borrow().total_content_h
    }

    pub fn viewport_height(&self) -> f32 {
        self.live.borrow().vp_size.height.0
    }

    pub fn max_scroll_px(&self) -> f32 {
        let st = self.live.borrow();
        (st.total_content_h - st.vp_size.height.0).max(0.0)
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
            for slot in &mut self.card_slots {
                if slot.last_source_dimmed {
                    slot.last_source_dimmed = false;
                    window.set_motion_scalar(slot.root, PropertyKind::Opacity, 1.0);
                }
            }
            return;
        };

        for slot in &mut self.card_slots {
            let should_dim = !slot.hidden && slot.bound_topic.get() == Some(source_topic);
            if slot.last_source_dimmed != should_dim {
                slot.last_source_dimmed = should_dim;
                window.set_motion_scalar(
                    slot.root,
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
        scene: &mut SparklineCache,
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

        let mut live_layout_reused = false;
        let (relayout_applied, live_matched_all) = {
            let mut st = self.live.borrow_mut();
            let applied = std::mem::replace(&mut st.relayout_applied, false);
            let matched_all = st.matched_all_visible;
            if applied {
                self.cols = st.cols;
                self.chart_version = st.chart_version;
                self.chart_has_content = st.chart_has_content;
                self.last_chart_sig = if matched_all { st.chart_sig } else { 0 };
                for (i, slot) in self.header_slots.iter_mut().enumerate() {
                    let shown = st.header_shown.get(i).copied().unwrap_or(!slot.hidden);
                    slot.hidden = !shown;
                    if shown && let Some(&(gx, gy, gw)) = st.header_geom.get(i) {
                        slot.last_x = gx;
                        slot.last_y = gy;
                        slot.width_px = gw;
                    } else {
                        slot.bound_cat.set(None);
                        slot.width_px = -1.0;
                        slot.last_x = -1.0e9;
                        slot.last_y = -1.0e9;
                    }
                }
                for (i, slot) in self.card_slots.iter_mut().enumerate() {
                    let shown = st.card_shown.get(i).copied().unwrap_or(!slot.hidden);
                    slot.hidden = !shown;
                    if shown && let Some(&(gx, gy, gw)) = st.card_geom.get(i) {
                        slot.last_x = gx;
                        slot.last_y = gy;
                        slot.width_px = gw;
                    } else {
                        slot.bound_topic.set(None);
                        slot.width_px = -1.0;
                        slot.last_x = -1.0e9;
                        slot.last_y = -1.0e9;
                    }
                }
            }
            (applied, matched_all)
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
                self.layout_rows.extend_from_slice(&st.rows);
                self.card_placements.clear();
                self.card_placements.extend_from_slice(&st.card_placements);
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
                        &mut self.layout_rows,
                        &mut self.card_placements,
                        &mut self.item_rects,
                    );
                }
                need_rebuild
            };

        let max_scroll = (self.total_content_h - vp_h).max(0.0);
        let scroll_px = clamp_f32(opts.scroll_px, 0.0, max_scroll);
        self.scroll_px_cell.set(scroll_px);
        self.max_scroll_cell.set(max_scroll);

        let is_empty = self.layout_rows.is_empty();
        if live_layout_reused
            && live_matched_all
            && !is_empty
            && !self.empty_visible
            && self.last_data_ver == engine.data_version()
            && self.last_sync_locale == Some(lang.current())
            && self.last_sync_scheme == Some(scheme)
            && !flash.has_active(opts.now_s, opts.reduce_motion)
            && !self.any_card_flash_or_dim
            && opts.dragging.is_none()
            && !self.drag_indicator_visible
        {
            if (self.last_sb_vp_h - vp_h).abs() > 0.1
                || (self.last_sb_content_h - self.total_content_h).abs() > 0.1
                || (self.last_sb_scroll_px - scroll_px).abs() > 0.1
            {
                self.last_sb_vp_h = vp_h;
                self.last_sb_content_h = self.total_content_h;
                self.last_sb_scroll_px = scroll_px;
                self.scrollbar
                    .sync(ctx.window, vp_h, self.total_content_h, scroll_px);
            }
            return;
        }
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
                        .fill()
                        .align_center()
                        .justify_center(),
                );
            }
        } else if self.empty_visible {
            self.empty_visible = false;
            ctx.set_layout_style(self.empty_wrap, LayoutStyle::default().display_none());
        }

        let vis_top = scroll_px;
        let vis_bot = scroll_px + vp_h;
        let mut first_row_idx = self
            .layout_rows
            .partition_point(|r| row_bottom_y(r) < vis_top);
        first_row_idx = first_row_idx.saturating_sub(CARD_POOL_OVERSCAN_ROWS);
        let mut last_row_idx = self
            .layout_rows
            .partition_point(|r| row_top_y(r) <= vis_bot);
        last_row_idx = (last_row_idx + CARD_POOL_OVERSCAN_ROWS).min(self.layout_rows.len());

        let mut needed_headers = 0usize;
        let mut needed_cards = 0usize;
        for row in &self.layout_rows[first_row_idx..last_row_idx] {
            match row {
                GridLayoutRow::CategoryHeader { .. } => needed_headers += 1,
                GridLayoutRow::CardRow { count, .. } => needed_cards += *count,
            }
        }

        let prev_header_len = self.header_slots.len();
        let prev_card_len = self.card_slots.len();

        while self.header_slots.len() < needed_headers {
            let slot = mount_category_header_slot(
                ctx,
                self.headers_layer,
                inner_w,
                &self.actions,
                &self.dispatcher,
            );
            self.header_slots.push(slot);
        }

        while self.card_slots.len() < needed_cards {
            let slot_idx = self.card_slots.len();
            let slot = mount_card_slot(
                ctx,
                self.cards_layer,
                self.viewport,
                slot_idx,
                card_w,
                &self.shared,
                &self.actions,
                &self.dispatcher,
            );
            self.card_slots.push(slot);
        }

        let mut slots_dirty = relayout_applied
            || rebuilt_layout
            || self.header_slots.len() != prev_header_len
            || self.card_slots.len() != prev_card_len;

        self.pending_headers_scratch.clear();
        self.pending_cards_scratch.clear();
        for row in &self.layout_rows[first_row_idx..last_row_idx] {
            match *row {
                GridLayoutRow::CategoryHeader {
                    category,
                    count,
                    collapsed,
                    y,
                } => {
                    self.pending_headers_scratch
                        .push((category, count, collapsed, y));
                }
                GridLayoutRow::CardRow { start, count, .. } => {
                    let end = start.saturating_add(count).min(self.card_placements.len());
                    self.pending_cards_scratch
                        .extend_from_slice(&self.card_placements[start..end]);
                }
            }
        }

        let n_hdr_slots = self.header_slots.len();
        self.header_slot_used_scratch.clear();
        self.header_slot_used_scratch.resize(n_hdr_slots, false);
        self.header_assigned_slot_scratch.clear();
        self.header_assigned_slot_scratch
            .resize(self.pending_headers_scratch.len(), usize::MAX);
        let mut hdr_hint = 0usize;
        for (i, &(category, _, _, _)) in self.pending_headers_scratch.iter().enumerate() {
            let matched = if hdr_hint < n_hdr_slots
                && !self.header_slot_used_scratch[hdr_hint]
                && !self.header_slots[hdr_hint].hidden
                && self.header_slots[hdr_hint].bound_cat.get() == Some(category)
            {
                Some(hdr_hint)
            } else {
                (0..n_hdr_slots).find(|&s| {
                    !self.header_slot_used_scratch[s]
                        && !self.header_slots[s].hidden
                        && self.header_slots[s].bound_cat.get() == Some(category)
                })
            };
            if let Some(s) = matched {
                self.header_slot_used_scratch[s] = true;
                self.header_assigned_slot_scratch[i] = s;
                hdr_hint = s + 1;
            }
        }
        let mut hdr_free = 0usize;
        for i in 0..self.pending_headers_scratch.len() {
            if self.header_assigned_slot_scratch[i] == usize::MAX {
                while hdr_free < n_hdr_slots && self.header_slot_used_scratch[hdr_free] {
                    hdr_free += 1;
                }
                self.header_slot_used_scratch[hdr_free] = true;
                self.header_assigned_slot_scratch[i] = hdr_free;
                hdr_free += 1;
            }
        }
        for (i, &(category, count, collapsed, y)) in self.pending_headers_scratch.iter().enumerate()
        {
            let slot_idx = self.header_assigned_slot_scratch[i];
            let slot = &mut self.header_slots[slot_idx];
            if slot.hidden || slot.bound_cat.get() != Some(category) {
                slots_dirty = true;
            }
            sync_header_slot(
                ctx.window,
                &ctx.theme,
                lang,
                engine,
                slot,
                category,
                count,
                collapsed,
                inner_w,
                PAD_PX,
                y - scroll_px,
            );
        }

        let n_card_slots = self.card_slots.len();
        self.prev_topics_scratch.clear();
        for slot in &self.card_slots {
            self.prev_topics_scratch.push(if slot.hidden {
                None
            } else {
                slot.bound_topic.get()
            });
        }
        self.card_slot_used_scratch.clear();
        self.card_slot_used_scratch.resize(n_card_slots, false);
        self.card_assigned_slot_scratch.clear();
        self.card_assigned_slot_scratch
            .resize(self.pending_cards_scratch.len(), usize::MAX);
        let mut card_hint = 0usize;
        for (i, entry) in self.pending_cards_scratch.iter().enumerate() {
            let target = Some(entry.topic);
            let matched = if card_hint < n_card_slots
                && !self.card_slot_used_scratch[card_hint]
                && self.prev_topics_scratch[card_hint] == target
            {
                Some(card_hint)
            } else {
                (0..n_card_slots).find(|&s| {
                    !self.card_slot_used_scratch[s] && self.prev_topics_scratch[s] == target
                })
            };
            if let Some(s) = matched {
                self.card_slot_used_scratch[s] = true;
                self.card_assigned_slot_scratch[i] = s;
                card_hint = s + 1;
            }
        }
        let mut card_free = 0usize;
        for i in 0..self.pending_cards_scratch.len() {
            if self.card_assigned_slot_scratch[i] == usize::MAX {
                while card_free < n_card_slots && self.card_slot_used_scratch[card_free] {
                    card_free += 1;
                }
                self.card_slot_used_scratch[card_free] = true;
                self.card_assigned_slot_scratch[i] = card_free;
                card_free += 1;
            }
        }

        self.visible_topics_scratch.clear();
        self.visible_topics_scratch.resize(n_card_slots, None);
        for (i, entry) in self.pending_cards_scratch.iter().enumerate() {
            self.visible_topics_scratch[self.card_assigned_slot_scratch[i]] = Some(entry.topic);
        }

        flash.reconcile_slots(
            &self.visible_topics_scratch,
            &self.prev_topics_scratch,
            opts.now_s,
            opts.reduce_motion,
            &mut self.flash_actions_scratch,
        );

        let can_reorder_global = engine.config.sort.is_none() && !engine.has_active_filter();
        let is_zh = lang.current() == Locale::ZhCn;
        let scheme_u8: u8 = match scheme {
            MarketColorScheme::International => 0,
            MarketColorScheme::Asia => 1,
        };
        self.spark_slots_scratch.clear();
        let mut chart_sig = 0xcbf29ce484222325u64;
        chart_sig = fnv_mix(chart_sig, scheme_u8 as u64);
        chart_sig = fnv_mix(chart_sig, color_key_u64(ctx.theme.palette.market_up));
        chart_sig = fnv_mix(chart_sig, color_key_u64(ctx.theme.palette.market_down));
        chart_sig = fnv_mix(chart_sig, color_key_u64(ctx.theme.palette.text_muted));

        let chart_w = (card_w - 20.0).max(4.0);
        let bands = &engine.projection().bands;
        for (i, &entry) in self.pending_cards_scratch.iter().enumerate() {
            let slot_idx = self.card_assigned_slot_scratch[i];
            let can_drag = can_reorder_global
                && bands
                    .get(entry.band_idx)
                    .is_some_and(|b| b.end.saturating_sub(b.start) >= 2);
            let flash_action = self
                .flash_actions_scratch
                .get(slot_idx)
                .copied()
                .unwrap_or(SlotFlashAction::EnsureOff);
            let slot = &mut self.card_slots[slot_idx];
            if slot.hidden || slot.bound_topic.get() != Some(entry.topic) {
                slots_dirty = true;
            }
            let local_y = entry.y - scroll_px;
            sync_card_slot(
                ctx.window,
                &ctx.theme,
                lang,
                is_zh,
                engine,
                slot,
                entry,
                card_w,
                local_y,
                can_drag,
                flash_action,
            );
            let ox = entry.x + CHART_REL_X;
            let oy = local_y + CHART_REL_Y;
            let cw = chart_w;
            let ch = CHART_REL_H;
            let (qver, iver) = engine.topic(entry.topic).map_or((0, 0), |r| {
                (r.quote.map_or(0, |q| q.version), r.intraday.version)
            });
            chart_sig = fnv_mix(chart_sig, entry.topic.0 as u64);
            chart_sig = fnv_mix(chart_sig, qver);
            chart_sig = fnv_mix(chart_sig, iver);
            chart_sig = fnv_mix(chart_sig, ox.to_bits() as u64);
            chart_sig = fnv_mix(chart_sig, oy.to_bits() as u64);
            chart_sig = fnv_mix(chart_sig, cw.to_bits() as u64);
            chart_sig = fnv_mix(chart_sig, ch.to_bits() as u64);
            self.spark_slots_scratch.push(SparklineSlot {
                topic: entry.topic,
                chart_origin: LogicalPoint::new(px(ox), px(oy)),
                chart_size: LogicalSize::new(px(cw), px(ch)),
            });
        }

        for (slot_idx, &used) in self.header_slot_used_scratch.iter().enumerate() {
            if !used {
                let slot = &mut self.header_slots[slot_idx];
                if !slot.hidden || slot.bound_cat.get().is_some() {
                    slots_dirty = true;
                }
                hide_header_slot(ctx.window, slot);
            }
        }
        for (slot_idx, &used) in self.card_slot_used_scratch.iter().enumerate() {
            if !used {
                let slot = &mut self.card_slots[slot_idx];
                if !slot.hidden || slot.bound_topic.get().is_some() {
                    slots_dirty = true;
                }
                hide_card_slot(ctx.window, slot);
            }
        }

        let mut chart_rebuilt = false;
        if self.spark_slots_scratch.is_empty() {
            if self.chart_has_content {
                ctx.window
                    .set_chart(self.grid_chart_canvas, ChartContent::new());
                self.chart_has_content = false;
                self.last_chart_sig = 0;
                self.last_unit_sparks_resamples = u64::MAX;
                chart_rebuilt = true;
            }
        } else if !self.chart_has_content || self.last_chart_sig != chart_sig {
            scene.build_viewport_batch_into(
                engine.topics(),
                &self.spark_slots_scratch,
                &ctx.theme.palette,
                scheme,
                &mut self.chart_content_scratch,
            );
            self.chart_version = self.chart_version.wrapping_add(1).max(1);
            let mut content = std::mem::take(&mut self.chart_content_scratch);
            content.version = self.chart_version;
            ctx.window.set_chart(self.grid_chart_canvas, content);
            self.chart_has_content = true;
            self.last_chart_sig = chart_sig;
            chart_rebuilt = true;
        }

        if (self.last_sb_vp_h - vp_h).abs() > 0.1
            || (self.last_sb_content_h - self.total_content_h).abs() > 0.1
            || (self.last_sb_scroll_px - scroll_px).abs() > 0.1
        {
            self.last_sb_vp_h = vp_h;
            self.last_sb_content_h = self.total_content_h;
            self.last_sb_scroll_px = scroll_px;
            self.scrollbar
                .sync(ctx.window, vp_h, self.total_content_h, scroll_px);
        }

        {
            let mut st = self.live.borrow_mut();
            st.visible = self.visible;
            st.vp_size = self.viewport_size;
            st.cols = self.cols;
            st.card_w = self.card_w;
            st.scroll_px = scroll_px;
            st.total_content_h = self.total_content_h;
            st.chart_version = self.chart_version;
            st.chart_has_content = self.chart_has_content;
            st.palette = ctx.theme.palette;
            st.scheme_u8 = scheme_u8;

            if rebuilt_layout && !live_layout_reused {
                let proj = engine.projection();
                st.projected_rows.clear();
                st.projected_rows.extend_from_slice(&proj.rows);
                st.projected_item_count = proj.visible_items.len();
                st.rows.clear();
                st.rows.extend_from_slice(&self.layout_rows);
                st.card_placements.clear();
                st.card_placements.extend_from_slice(&self.card_placements);
                st.item_rects.clear();
                st.item_rects.extend_from_slice(&self.item_rects);
            }

            if slots_dirty {
                st.header_nodes.clear();
                st.bound_header_cats.clear();
                st.header_shown.clear();
                st.header_geom.clear();
                for slot in &self.header_slots {
                    st.header_nodes.push(slot.root);
                    st.bound_header_cats.push(slot.bound_cat.get());
                    st.header_shown.push(!slot.hidden);
                    st.header_geom
                        .push((slot.last_x, slot.last_y, slot.width_px));
                }

                st.card_nodes.clear();
                st.bound_card_topics.clear();
                st.card_shown.clear();
                st.card_geom.clear();
                for slot in &self.card_slots {
                    st.card_nodes.push(slot.root);
                    st.bound_card_topics.push(slot.bound_topic.get());
                    st.card_shown.push(!slot.hidden);
                    st.card_geom.push((slot.last_x, slot.last_y, slot.width_px));
                }
            } else {
                st.header_geom
                    .resize(self.header_slots.len(), (0.0, 0.0, 0.0));
                for (dst, slot) in st.header_geom.iter_mut().zip(&self.header_slots) {
                    *dst = (slot.last_x, slot.last_y, slot.width_px);
                }
                st.card_geom.resize(self.card_slots.len(), (0.0, 0.0, 0.0));
                for (dst, slot) in st.card_geom.iter_mut().zip(&self.card_slots) {
                    *dst = (slot.last_x, slot.last_y, slot.width_px);
                }
            }

            if chart_rebuilt || rebuilt_layout {
                let visible_items = &engine.projection().visible_items;
                if visible_items.is_empty() {
                    st.unit_sparks.clear();
                    self.last_unit_sparks_resamples = u64::MAX;
                } else {
                    let resamples = scene.resamples_total();
                    if rebuilt_layout
                        || self.last_unit_sparks_resamples != resamples
                        || st.unit_sparks.is_empty()
                    {
                        scene.sync_unit_snapshots(visible_items, &mut st.unit_sparks);
                        self.last_unit_sparks_resamples = resamples;
                    }
                }
            }
        }

        if opts.dragging.is_some() || self.drag_indicator_visible {
            let drag_tuple = opts.dragging.map(|(topic, band_idx, src_pos, tgt_pos)| {
                (topic, band_idx, src_pos, tgt_pos, scroll_px)
            });
            self.sync_drag_indicator(ctx.window, Some(engine), drag_tuple);
        }

        self.last_data_ver = engine.data_version();
        self.last_sync_locale = Some(lang.current());
        self.last_sync_scheme = Some(scheme);
        self.any_card_flash_or_dim = self
            .card_slots
            .iter()
            .any(|s| s.flash_active || s.last_source_dimmed);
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
            st.unit_sparks.clear();
        }
        self.scrollbar.sync_theme(ctx.window, &ctx.theme);
        let _ = ctx.window.set_visual_style(
            self.drag_indicator,
            VisualStyle::default().with_background(ctx.theme.palette.accent),
        );
        let empty_msg = lang.text("widget.market_indices.empty_no_matches");
        self.last_empty_text = empty_msg.clone();
        ctx.set_text(self.empty_title_node, empty_msg);

        for slot in &mut self.header_slots {
            ctx.window
                .set_state_style(slot.root, cat_header_state_style(&ctx.theme));
            slot.last_collapsed = None;
            slot.last_title = SmolStr::new_static("");
            slot.last_count = usize::MAX;
        }
        let p = ctx.theme.palette;
        for slot in &mut self.card_slots {
            ctx.window
                .set_state_style(slot.root, card_state_style(&ctx.theme));
            slot.pin_btn.sync_theme(ctx.window, &ctx.theme);
            Icon::new(IconName::DotsSixVertical)
                .icon_size(IconSize::Xs)
                .color(p.text_muted)
                .update_node(ctx.window, slot.drag_icon, p.text_muted);
            let _ = ctx.window.set_visual_style(
                slot.compare_dot,
                VisualStyle::default()
                    .with_background(p.accent)
                    .with_radius(ctx.theme.radius.pill),
            );
            slot.last_name = SmolStr::new_static("");
            slot.last_code = SmolStr::new_static("");
            slot.last_price = SmolStr::new_static("");
            slot.last_pct = SmolStr::new_static("");
            slot.last_delta = SmolStr::new_static("");
            slot.last_price_color = None;
            slot.last_pct_color = None;
            slot.last_delta_color = None;
            slot.last_session = None;
            slot.last_pinned = None;
            slot.last_compare = None;
            slot.last_overflow = None;
            slot.last_quote_ver = u64::MAX;
            slot.last_scheme = None;
        }
        self.last_chart_sig = 0;
        self.last_unit_sparks_resamples = u64::MAX;
        self.last_sb_vp_h = -1.0;
        self.last_sb_content_h = -1.0;
        self.last_sb_scroll_px = -1.0;
        self.last_sync_locale = None;
        self.last_sync_scheme = None;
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
    let (cols, card_w) = solve_grid_columns(inner_w, st.cols);
    st.vp_size = LogicalSize::new(px(vp_w), px(vp_h));
    st.cols = cols;
    st.card_w = card_w;

    let st_ref: &mut GridLiveLayout = &mut st;
    let total_content_h = rebuild_grid_layout(
        &st_ref.projected_rows,
        st_ref.projected_item_count,
        cols,
        card_w,
        &mut st_ref.rows,
        &mut st_ref.card_placements,
        &mut st_ref.item_rects,
    );
    st_ref.total_content_h = total_content_h;

    let max_scroll = (total_content_h - vp_h).max(0.0);
    let scroll_px = clamp_f32(st_ref.scroll_px, 0.0, max_scroll);
    st_ref.scroll_px = scroll_px;
    st_ref.scroll_px_cell.set(scroll_px);
    st_ref.max_scroll_cell.set(max_scroll);

    let vis_top = scroll_px;
    let vis_bot = scroll_px + vp_h;
    let mut first_row_idx = st_ref.rows.partition_point(|r| row_bottom_y(r) < vis_top);
    first_row_idx = first_row_idx.saturating_sub(CARD_POOL_OVERSCAN_ROWS);
    let mut last_row_idx = st_ref.rows.partition_point(|r| row_top_y(r) <= vis_bot);
    last_row_idx = (last_row_idx + CARD_POOL_OVERSCAN_ROWS).min(st_ref.rows.len());

    let hdr_len = st_ref
        .header_nodes
        .len()
        .min(st_ref.bound_header_cats.len());
    let card_len = st_ref.card_nodes.len().min(st_ref.bound_card_topics.len());
    st_ref.matched_headers_scratch.clear();
    st_ref.matched_headers_scratch.resize(hdr_len, false);
    st_ref.matched_cards_scratch.clear();
    st_ref.matched_cards_scratch.resize(card_len, false);
    st_ref.header_shown.resize(hdr_len, false);
    st_ref.header_geom.resize(hdr_len, (-1.0e9, -1.0e9, -1.0));
    st_ref.card_shown.resize(card_len, false);
    st_ref.card_geom.resize(card_len, (-1.0e9, -1.0e9, -1.0));
    st_ref.matched_sparks_scratch.clear();

    let mut all_matched = true;
    let mut hdr_hint = 0usize;
    let mut card_hint = 0usize;
    for row in &st_ref.rows[first_row_idx..last_row_idx] {
        match *row {
            GridLayoutRow::CategoryHeader { category, y, .. } => {
                let matched_idx = if hdr_hint < hdr_len
                    && !st_ref.matched_headers_scratch[hdr_hint]
                    && st_ref.bound_header_cats[hdr_hint] == Some(category)
                {
                    Some(hdr_hint)
                } else {
                    (0..hdr_len).find(|&i| {
                        !st_ref.matched_headers_scratch[i]
                            && st_ref.bound_header_cats[i] == Some(category)
                    })
                };
                hdr_hint += 1;
                if let Some(slot_idx) = matched_idx {
                    st_ref.matched_headers_scratch[slot_idx] = true;
                    let node = st_ref.header_nodes[slot_idx];
                    let local_y = y - scroll_px;
                    let (gx, gy, gw) = st_ref.header_geom[slot_idx];
                    if !st_ref.header_shown[slot_idx]
                        || (gx - PAD_PX).abs() > 0.25
                        || (gy - local_y).abs() > 0.25
                        || (gw - inner_w).abs() > 0.5
                    {
                        let _ =
                            win.set_layout_style(node, cat_header_layout(PAD_PX, local_y, inner_w));
                        st_ref.header_geom[slot_idx] = (PAD_PX, local_y, inner_w);
                    }
                    if !st_ref.header_shown[slot_idx] {
                        win.set_a11y_hidden(node, false);
                        st_ref.header_shown[slot_idx] = true;
                    }
                } else {
                    all_matched = false;
                }
            }
            GridLayoutRow::CardRow { y, start, count } => {
                let end = start
                    .saturating_add(count)
                    .min(st_ref.card_placements.len());
                for entry in &st_ref.card_placements[start..end] {
                    let matched_idx = if card_hint < card_len
                        && !st_ref.matched_cards_scratch[card_hint]
                        && st_ref.bound_card_topics[card_hint] == Some(entry.topic)
                    {
                        Some(card_hint)
                    } else {
                        (0..card_len).find(|&i| {
                            !st_ref.matched_cards_scratch[i]
                                && st_ref.bound_card_topics[i] == Some(entry.topic)
                        })
                    };
                    card_hint += 1;
                    if let Some(slot_idx) = matched_idx {
                        st_ref.matched_cards_scratch[slot_idx] = true;
                        let node = st_ref.card_nodes[slot_idx];
                        let local_y = y - scroll_px;
                        let (gx, gy, gw) = st_ref.card_geom[slot_idx];
                        if !st_ref.card_shown[slot_idx]
                            || (gx - entry.x).abs() > 0.25
                            || (gy - local_y).abs() > 0.25
                            || (gw - card_w).abs() > 0.5
                        {
                            let _ =
                                win.set_layout_style(node, card_layout(entry.x, local_y, card_w));
                            st_ref.card_geom[slot_idx] = (entry.x, local_y, card_w);
                        }
                        if !st_ref.card_shown[slot_idx] {
                            win.set_a11y_hidden(node, false);
                            st_ref.card_shown[slot_idx] = true;
                        }
                        if st_ref.unit_sparks.contains_key(&entry.topic) {
                            st_ref.matched_sparks_scratch.push((
                                entry.topic,
                                entry.x + CHART_REL_X,
                                local_y + CHART_REL_Y,
                            ));
                        } else {
                            all_matched = false;
                        }
                    } else {
                        all_matched = false;
                    }
                }
            }
        }
    }

    for (slot_idx, &matched) in st_ref.matched_headers_scratch.iter().enumerate() {
        if !matched && st_ref.header_shown[slot_idx] {
            let node = st_ref.header_nodes[slot_idx];
            let _ = win.set_layout_style(node, LayoutStyle::default().display_none());
            win.set_a11y_hidden(node, true);
            st_ref.header_shown[slot_idx] = false;
            st_ref.bound_header_cats[slot_idx] = None;
            st_ref.header_geom[slot_idx] = (-1.0e9, -1.0e9, -1.0);
        }
    }

    for (slot_idx, &matched) in st_ref.matched_cards_scratch.iter().enumerate() {
        if !matched && st_ref.card_shown[slot_idx] {
            let node = st_ref.card_nodes[slot_idx];
            let _ = win.set_layout_style(node, LayoutStyle::default().display_none());
            win.set_a11y_hidden(node, true);
            st_ref.card_shown[slot_idx] = false;
            st_ref.bound_card_topics[slot_idx] = None;
            st_ref.card_geom[slot_idx] = (-1.0e9, -1.0e9, -1.0);
        }
    }

    let mut chart_sig = 0xcbf29ce484222325u64;
    if st_ref.matched_sparks_scratch.is_empty() {
        if st_ref.chart_has_content {
            win.set_chart(st_ref.grid_chart_canvas, ChartContent::new());
            st_ref.chart_has_content = false;
            st_ref.chart_version = st_ref.chart_version.wrapping_add(1).max(1);
        }
        st_ref.chart_sig = 0;
    } else {
        let chart_w = (card_w - 20.0).max(4.0);
        chart_sig = fnv_mix(chart_sig, st_ref.scheme_u8 as u64);
        chart_sig = fnv_mix(chart_sig, color_key_u64(st_ref.palette.market_up));
        chart_sig = fnv_mix(chart_sig, color_key_u64(st_ref.palette.market_down));
        chart_sig = fnv_mix(chart_sig, color_key_u64(st_ref.palette.text_muted));
        let mut snap_slots: Vec<(LogicalPoint, LogicalSize, &UnitSparkSnapshot)> =
            Vec::with_capacity(st_ref.matched_sparks_scratch.len());
        for &(topic, ox, oy) in &st_ref.matched_sparks_scratch {
            if let Some(snap) = st_ref.unit_sparks.get(&topic) {
                chart_sig = fnv_mix(chart_sig, topic.0 as u64);
                chart_sig = fnv_mix(chart_sig, snap.quote_ver);
                chart_sig = fnv_mix(chart_sig, snap.intraday_ver);
                chart_sig = fnv_mix(chart_sig, ox.to_bits() as u64);
                chart_sig = fnv_mix(chart_sig, oy.to_bits() as u64);
                chart_sig = fnv_mix(chart_sig, chart_w.to_bits() as u64);
                chart_sig = fnv_mix(chart_sig, CHART_REL_H.to_bits() as u64);
                snap_slots.push((
                    LogicalPoint::new(px(ox), px(oy)),
                    LogicalSize::new(px(chart_w), px(CHART_REL_H)),
                    snap,
                ));
            }
        }
        batch_from_unit_snapshots(
            &snap_slots,
            &st_ref.palette,
            &mut st_ref.chart_content_scratch,
        );
        drop(snap_slots);
        st_ref.chart_version = st_ref.chart_version.wrapping_add(1).max(1);
        let mut content = std::mem::take(&mut st_ref.chart_content_scratch);
        content.version = st_ref.chart_version;
        win.set_chart(st_ref.grid_chart_canvas, content);
        st_ref.chart_has_content = true;
        st_ref.chart_sig = chart_sig;
    }

    st_ref.matched_all_visible = all_matched;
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
    rows_out: &mut Vec<GridLayoutRow>,
    placements_out: &mut Vec<GridItemPlacement>,
    item_rects_out: &mut Vec<LogicalRect>,
) -> f32 {
    rows_out.clear();
    placements_out.clear();
    item_rects_out.clear();
    item_rects_out.resize(visible_item_count, LogicalRect::ZERO);

    let cols = cols.max(1);
    let mut y = PAD_PX;
    let mut row_start = 0usize;
    let mut row_count = 0usize;

    let flush_cards = |rows: &mut Vec<GridLayoutRow>,
                       placements: &mut [GridItemPlacement],
                       item_rects: &mut [LogicalRect],
                       y: &mut f32,
                       row_start: &mut usize,
                       row_count: &mut usize| {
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
            y: row_y,
            start: *row_start,
            count: *row_count,
        });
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
                    rows_out,
                    placements_out,
                    item_rects_out,
                    &mut y,
                    &mut row_start,
                    &mut row_count,
                );
                rows_out.push(GridLayoutRow::CategoryHeader {
                    category,
                    count,
                    collapsed,
                    y,
                });
                y += CAT_HEADER_HEIGHT_PX + CAT_HEADER_GAP_PX;
            }
            ProjectedRow::Item {
                topic,
                band_idx,
                visible_pos,
            } => {
                let col_idx = row_count;
                let x = PAD_PX + col_idx as f32 * (card_w + CARD_GAP_PX);
                placements_out.push(GridItemPlacement {
                    topic,
                    band_idx,
                    visible_pos,
                    x,
                    y,
                });
                row_count += 1;
                if row_count >= cols {
                    flush_cards(
                        rows_out,
                        placements_out,
                        item_rects_out,
                        &mut y,
                        &mut row_start,
                        &mut row_count,
                    );
                }
            }
        }
    }
    flush_cards(
        rows_out,
        placements_out,
        item_rects_out,
        &mut y,
        &mut row_start,
        &mut row_count,
    );

    if rows_out.is_empty() {
        0.0
    } else {
        (y - CARD_GAP_PX + PAD_PX).max(PAD_PX)
    }
}

fn row_top_y(row: &GridLayoutRow) -> f32 {
    match row {
        GridLayoutRow::CategoryHeader { y, .. } | GridLayoutRow::CardRow { y, .. } => *y,
    }
}

fn row_bottom_y(row: &GridLayoutRow) -> f32 {
    match row {
        GridLayoutRow::CategoryHeader { y, .. } => *y + CAT_HEADER_HEIGHT_PX,
        GridLayoutRow::CardRow { y, .. } => *y + CARD_HEIGHT_PX,
    }
}

fn wire_viewport_events(
    ctx: &mut UiContext<'_>,
    viewport: NodeId,
    shared: Rc<RefCell<GridSharedInteraction>>,
    scroll_px_cell: Rc<Cell<f32>>,
    max_scroll_cell: Rc<Cell<f32>>,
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
    let sp_b = Rc::clone(&scroll_px_cell);
    let ms_b = Rc::clone(&max_scroll_cell);
    for phase in [EventPhase::Capture, EventPhase::Target] {
        let sh = Rc::clone(&sh_up);
        let a = Rc::clone(&a_up);
        let d = d_up.clone();
        let sp_p = Rc::clone(&sp_b);
        let ms_p = Rc::clone(&ms_b);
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
                RoutedEvent::Scroll { delta_y, .. } if phase == EventPhase::Target => {
                    if delta_y.is_finite() && delta_y.abs() > 0.01 {
                        let next = clamp_f32(sp_p.get() + delta_y, 0.0, ms_p.get());
                        sp_p.set(next);
                        push_action(&a, &d, ViewAction::ScrollGridPx(next));
                        return Propagation::Stop;
                    }
                    Propagation::Continue
                }
                _ => Propagation::Continue,
            });
    }

    let a_wh = Rc::clone(actions);
    let d_wh = dispatcher.clone();
    let sp_t = Rc::clone(&scroll_px_cell);
    let ms_t = Rc::clone(&max_scroll_cell);
    ctx.window
        .on_event(viewport, EventPhase::Bubble, move |ev, _| {
            if let RoutedEvent::Scroll { delta_y, .. } = ev.event
                && delta_y.is_finite()
                && delta_y.abs() > 0.01
            {
                let next = clamp_f32(sp_t.get() + delta_y, 0.0, ms_t.get());
                sp_t.set(next);
                push_action(&a_wh, &d_wh, ViewAction::ScrollGridPx(next));
                return Propagation::Stop;
            }
            Propagation::Continue
        });
}

fn mount_category_header_slot(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    width_px: f32,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
) -> CategoryHeaderSlot {
    let p = ctx.theme.palette;
    let root = ctx.mount_box(
        parent,
        cat_header_layout(0.0, 0.0, width_px),
        VisualStyle::default().with_radius(ctx.theme.radius.base),
    );
    ctx.set_cursor(root, Cursor::Pointer);
    ctx.set_focusable(root, FocusPolicy::TabStop);
    ctx.set_a11y(root, accesskit::Role::Button, "", None);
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
    let a = Rc::clone(actions);
    let d = dispatcher.clone();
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
        {
            push_action(&a, &d, ViewAction::ToggleCategoryCollapse(cat));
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
        hidden: false,
        width_px,
        last_x: 0.0,
        last_y: 0.0,
        last_collapsed: None,
        last_title: SmolStr::new_static(""),
        last_count: usize::MAX,
    }
}

fn sync_header_slot(
    window: &mut Window,
    theme: &Theme,
    lang: &LanguageState,
    engine: &MarketIndicesEngine,
    slot: &mut CategoryHeaderSlot,
    category: CategoryIdx,
    count: usize,
    collapsed: bool,
    width_px: f32,
    tx: f32,
    ty: f32,
) {
    let p = theme.palette;
    slot.bound_cat.set(Some(category));

    if slot.hidden
        || (slot.width_px - width_px).abs() > 0.5
        || (slot.last_x - tx).abs() > 0.25
        || (slot.last_y - ty).abs() > 0.25
    {
        slot.hidden = false;
        slot.width_px = width_px;
        slot.last_x = tx;
        slot.last_y = ty;
        let _ = window.set_layout_style(slot.root, cat_header_layout(tx, ty, width_px));
        window.set_a11y_hidden(slot.root, false);
    }

    if slot.last_collapsed != Some(collapsed) {
        slot.last_collapsed = Some(collapsed);
        let icon = if collapsed {
            IconName::ChevronRight
        } else {
            IconName::ChevronDown
        };
        Icon::new(icon)
            .icon_size(IconSize::Xs)
            .color(p.text_muted)
            .update_node(window, slot.chevron_icon, p.text_muted);
        window.set_a11y_expanded(slot.root, Some(!collapsed));
    }

    let title = engine.category(category).map_or("", |c| {
        if lang.current() == Locale::ZhCn && !c.name.zh.is_empty() {
            c.name.zh.as_str()
        } else {
            c.name.en.as_str()
        }
    });

    if slot.last_title.as_str() != title || slot.last_count != count {
        let title_smol = SmolStr::new(title);
        slot.last_title = title_smol.clone();
        slot.last_count = count;
        window.set_text_content(
            slot.title_lbl,
            TextContent::styled(title_smol, cat_title_style(theme, p.text_secondary)),
        );
        let cnt_txt = format_smolstr!("({count})");
        window.set_text_content(
            slot.count_lbl,
            TextContent::styled(cnt_txt, cat_count_style(theme, p.text_muted)),
        );
        window.set_a11y_label(slot.root, format_smolstr!("{title} ({count})"));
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
    viewport: NodeId,
    _slot_idx: usize,
    card_w: f32,
    shared: &Rc<RefCell<GridSharedInteraction>>,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
) -> GridCardSlot {
    let p = ctx.theme.palette;
    let sp = ctx.theme.spacing;

    let root = ctx.mount_surface(
        parent,
        SurfaceRole::SectionCard,
        card_layout(0.0, 0.0, card_w),
    );
    ctx.set_cursor(root, Cursor::Pointer);
    ctx.set_focusable(root, FocusPolicy::TabStop);
    ctx.set_a11y(root, accesskit::Role::Button, "", None);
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

    let code_lbl = ctx.mount_text_styled(
        top_left,
        SmolStr::new_static(""),
        card_code_style(&ctx.theme, p.text_primary),
        LayoutStyle::default().flex_shrink(1.0).min_width(px(0.0)),
    );
    ctx.window.set_pointer_transparent(code_lbl, true);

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
    let a_pin = Rc::clone(actions);
    let d_pin = dispatcher.clone();
    let pin_btn = Button::icon(IconName::Pin, "Pin")
        .style(ButtonStyle::TintOnly)
        .size(ControlSize::Xs)
        .icon_size(IconSize::Xs.px())
        .tint_colors(ButtonTintColors::muted(&ctx.theme))
        .mount_with(ctx, top_right, move || {
            if let Some(topic) = bt_pin.get() {
                push_action(&a_pin, &d_pin, ViewAction::TogglePin(topic));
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

    let pct_lbl = ctx.mount_text_styled(
        change_col,
        SmolStr::new_static("--"),
        card_pct_style(&ctx.theme, p.text_muted),
        LayoutStyle::default().flex_shrink(0.0),
    );
    ctx.window.set_pointer_transparent(pct_lbl, true);

    let delta_lbl = ctx.mount_text_styled(
        change_col,
        SmolStr::new_static("--"),
        card_delta_style(&ctx.theme, p.text_muted),
        LayoutStyle::default().flex_shrink(0.0),
    );
    ctx.window.set_pointer_transparent(delta_lbl, true);

    let chart_box = ctx.mount_box(
        root,
        LayoutStyle::default()
            .width_percent(1.0)
            .height(px(CHART_REL_H))
            .flex_shrink(0.0),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(chart_box, true);
    ctx.set_a11y_hidden(chart_box, true);

    let bt_dh = Rc::clone(&bound_topic);
    let cd_dh = Rc::clone(&can_drag_cell);
    let sh_dh = Rc::clone(shared);
    let a_dh = Rc::clone(actions);
    let d_dh = dispatcher.clone();
    ctx.window
        .on_event(drag_handle, EventPhase::Target, move |ev, win| {
            if let RoutedEvent::PointerDown {
                button: PointerButton::Primary,
                position,
                ..
            } = ev.event
                && cd_dh.get()
                && let Some(topic) = bt_dh.get()
            {
                {
                    let mut st = sh_dh.borrow_mut();
                    st.pending_press = None;
                    st.active_drag = true;
                    st.dragging_flag.set(true);
                }
                win.capture_pointer_with_cursor(viewport, Cursor::Grabbing);
                push_action(
                    &a_dh,
                    &d_dh,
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
    let sh_card = Rc::clone(shared);
    let a_card = Rc::clone(actions);
    let d_card = dispatcher.clone();
    ctx.window
        .on_event(root, EventPhase::Target, move |ev, _| match ev.event {
            RoutedEvent::PointerEnter { .. } => {
                {
                    let st = sh_card.borrow();
                    if st.dragging_flag.get() || st.pending_press.is_some() {
                        return Propagation::Continue;
                    }
                }
                if let Some(topic) = bt_card.get() {
                    push_action(
                        &a_card,
                        &d_card,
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
                if !sh_card.borrow().dragging_flag.get() {
                    push_action(
                        &a_card,
                        &d_card,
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
                if let Some(topic) = bt_card.get() {
                    sh_card.borrow_mut().pending_press = Some(PendingCardPress {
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
                if let Some(topic) = bt_card.get() {
                    push_action(
                        &a_card,
                        &d_card,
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
                if let Some(topic) = bt_card.get() {
                    push_action(&a_card, &d_card, ViewAction::InspectTopic(topic));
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
        bound_topic,
        can_drag_cell,
        hidden: false,
        width_px: card_w,
        last_x: 0.0,
        last_y: 0.0,
        drag_handle_visible: false,
        last_name: SmolStr::new_static(""),
        last_code: SmolStr::new_static(""),
        last_price: SmolStr::new_static("--"),
        last_pct: SmolStr::new_static("--"),
        last_delta: SmolStr::new_static("--"),
        last_price_color: None,
        last_pct_color: None,
        last_delta_color: None,
        last_session: None,
        last_pinned: None,
        last_compare: Some(false),
        last_overflow: None,
        last_quote_ver: u64::MAX,
        last_scheme: None,
        last_is_zh: false,
        last_source_dimmed: false,
        flash_active: false,
    }
}

fn sync_card_slot(
    window: &mut Window,
    theme: &Theme,
    lang: &LanguageState,
    is_zh: bool,
    engine: &MarketIndicesEngine,
    slot: &mut GridCardSlot,
    entry: GridItemPlacement,
    card_w: f32,
    local_y: f32,
    can_drag: bool,
    flash_action: SlotFlashAction,
) {
    let Some(rec) = engine.topic(entry.topic) else {
        hide_card_slot(window, slot);
        return;
    };

    let p = theme.palette;
    let rebind = slot.hidden || slot.bound_topic.get() != Some(entry.topic);
    slot.bound_topic.set(Some(entry.topic));
    slot.can_drag_cell.set(can_drag);

    if slot.hidden
        || (slot.width_px - card_w).abs() > 0.5
        || (slot.last_x - entry.x).abs() > 0.25
        || (slot.last_y - local_y).abs() > 0.25
    {
        slot.hidden = false;
        slot.width_px = card_w;
        slot.last_x = entry.x;
        slot.last_y = local_y;
        let _ = window.set_layout_style(slot.root, card_layout(entry.x, local_y, card_w));
        window.set_a11y_hidden(slot.root, false);
    }

    if slot.drag_handle_visible != can_drag {
        slot.drag_handle_visible = can_drag;
        window.set_pointer_transparent(slot.drag_handle, !can_drag);
        let _ = window.set_layout_style(
            slot.drag_handle,
            if can_drag {
                drag_handle_layout()
            } else {
                LayoutStyle::default().display_none()
            },
        );
    }

    let mut a11y_needs_update = false;
    let force_code_style = slot.last_code.is_empty();
    if (force_code_style || slot.last_code != rec.code)
        && set_text_content_shape_aware(
            window,
            slot.code_lbl,
            &mut slot.last_code,
            rec.code.clone(),
            card_code_style(theme, p.text_primary),
            force_code_style,
        )
    {
        a11y_needs_update = true;
    }

    if rebind || slot.last_is_zh != is_zh || slot.last_name.is_empty() {
        slot.last_is_zh = is_zh;
        let name = SmolStr::new(rec.localized_name(is_zh));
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
            format_smolstr!("{} ({})", slot.last_name, slot.last_code),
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

    let locale = lang.current();
    let pin_key = (rec.pinned, locale);
    if slot.last_pinned != Some(pin_key) {
        slot.last_pinned = Some(pin_key);
        slot.pin_btn.set_active(window, rec.pinned, theme);
        let pin_icon = if rec.pinned {
            IconName::PinFill
        } else {
            IconName::Pin
        };
        let pin_tip = lang.text(if rec.pinned {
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
            format_session_state(lang, rec.session.status),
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
                lang.text("widget.market_indices.quota_overflow_badge"),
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
            let _ = set_text_content_shape_aware(
                window,
                slot.pct_lbl,
                &mut slot.last_pct,
                pct_txt,
                card_pct_style(theme, delta_col),
                true,
            );
        } else {
            let _ = set_text_shape_aware(window, slot.pct_lbl, &mut slot.last_pct, pct_txt);
        }

        if slot.last_delta_color != Some(delta_col) {
            slot.last_delta_color = Some(delta_col);
            let _ = set_text_content_shape_aware(
                window,
                slot.delta_lbl,
                &mut slot.last_delta,
                delta_txt,
                card_delta_style(theme, delta_col),
                true,
            );
        } else {
            let _ = set_text_shape_aware(window, slot.delta_lbl, &mut slot.last_delta, delta_txt);
        }
    }

    apply_card_flash(window, theme, slot, flash_action);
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

fn card_code_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::ControlLabel, color);
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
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

fn card_pct_style(theme: &Theme, color: Color) -> TextStyle {
    theme
        .text_style(TextRole::NumericCompact, color)
        .with_align(TextAlign::End)
        .with_wrap(TextWrap::NoWrap)
        .with_overflow(TextOverflow::Clip)
        .with_max_lines(Some(1))
}

fn card_delta_style(theme: &Theme, color: Color) -> TextStyle {
    theme
        .text_style(TextRole::Meta, color)
        .tabular()
        .with_align(TextAlign::End)
        .with_wrap(TextWrap::NoWrap)
        .with_overflow(TextOverflow::Clip)
        .with_max_lines(Some(1))
}

#[inline(always)]
fn fnv_mix(hash: u64, value: u64) -> u64 {
    (hash ^ value).wrapping_mul(0x100000001b3)
}

#[inline(always)]
fn color_key_u64(color: Color) -> u64 {
    u32::from_le_bytes(color.to_srgb_u8()) as u64
}

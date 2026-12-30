use std::{
    cell::{Cell, RefCell},
    hash::Hash,
    ops::Range,
    rc::Rc,
};

use smol_str::SmolStr;

use crate::{
    animation::PropertyKind,
    app::{LocalLayer, Window},
    context::UiContext,
    controls::{
        scrollbar::{OverlayScrollbar, OverlayScrollbarHandle},
        virtual_list::KeyedSlotPool,
    },
    event::{KeyCode, Modifiers, PointerButton},
    interaction::{EventPhase, Propagation, RoutedEvent},
    internal::layout_helpers::ls,
    math::{LogicalPoint, LogicalRect, LogicalSize, clamp_f32, fin_f32, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    theme::Theme,
    tree::{LayoutGeometry, NodeId},
};

const GRID_PARK_OFFSCREEN_Y: f32 = -10_000.0;

pub type CardGridColumnSolver = fn(f32, usize) -> (usize, f32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardGridInputRow<HK, K> {
    Header {
        key: HK,
    },
    Item {
        key: K,
        band_id: usize,
        visible_pos: usize,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CardGridPlacement<K> {
    pub key: K,
    pub band_id: usize,
    pub visible_pos: usize,
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CardGridLayoutRow<HK> {
    Header { key: HK, y: f32 },
    Cards { start: usize, count: usize, y: f32 },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CardGridDragEvent<K> {
    Started {
        source: K,
        pointer_pos: LogicalPoint,
    },
    Moved {
        source: K,
        pointer_pos: LogicalPoint,
    },
    Committed {
        source: K,
        pointer_pos: LogicalPoint,
    },
    Cancelled {
        source: K,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct CardGridDragIndicator<K> {
    pub source: K,
    pub band_range: Range<usize>,
    pub source_vis_pos: usize,
    pub target_vis_pos: usize,
    pub scroll_px: f32,
}

pub struct CardGridDragConfig<K> {
    pub body_threshold_px: f32,
    pub handle_threshold_px: f32,
    pub indicator_width_px: f32,
    pub on_event: Rc<dyn Fn(CardGridDragEvent<K>)>,
    pub on_click: Option<Rc<dyn Fn(K)>>,
}

pub struct CardGridConfig<K> {
    pub a11y_label: SmolStr,
    pub padding_px: f32,
    pub card_gap_px: f32,
    pub header_gap_px: f32,
    pub card_height_px: f32,
    pub header_height_px: f32,
    pub overscan_rows: usize,
    pub column_solver: CardGridColumnSolver,
    pub drag: Option<CardGridDragConfig<K>>,
    pub on_scroll: Option<Rc<dyn Fn(f32)>>,
    pub on_viewport_resized: Option<Rc<dyn Fn()>>,
}

pub trait CardGridHeaderSlot {
    fn root(&self) -> NodeId;
    fn apply_width(&mut self, window: &mut Window, width_px: f32);
    fn deactivate_slot(&mut self, window: &mut Window);
}

pub trait CardGridCardSlot {
    fn root(&self) -> NodeId;
    fn drag_handle(&self) -> Option<NodeId> {
        None
    }
    fn apply_width(&mut self, window: &mut Window, width_px: f32);
    fn deactivate_slot(&mut self, window: &mut Window);
}

#[derive(Clone, Copy, Debug)]
pub struct CardGridSyncMeta<K> {
    pub key: K,
    pub band_id: usize,
    pub visible_pos: usize,
    pub slot_idx: usize,
    pub reused: bool,
    pub card_w: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct CardGridSyncParams<'a, HK, K> {
    pub input_rows: &'a [CardGridInputRow<HK, K>],
    pub visible_item_count: usize,
    pub scroll_px: f32,
    pub fallback_stage_size: LogicalSize,
    pub force_layout_rebuild: bool,
}

pub struct CardGridSyncCallbacks<MH, MC, BH, BC> {
    pub mount_header: MH,
    pub mount_card: MC,
    pub bind_header: BH,
    pub bind_card: BC,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CardGridSyncOutcome {
    pub cols: usize,
    pub card_w: f32,
    pub scroll_y: f32,
    pub total_content_h: f32,
    pub layout_rebuilt: bool,
}

#[derive(Clone, Copy, Debug)]
struct PendingDragPress<K> {
    key: K,
    can_drag: bool,
    start_pos: LogicalPoint,
    threshold_px: f32,
}

struct DragShared<K> {
    pending: Option<PendingDragPress<K>>,
    active_source: Option<K>,
    dragging_flag: Cell<bool>,
    body_threshold_px: f32,
    handle_threshold_px: f32,
    on_event: Rc<dyn Fn(CardGridDragEvent<K>)>,
    on_click: Option<Rc<dyn Fn(K)>>,
}

struct MountedHeader<HK, H> {
    slot: H,
    active: bool,
    last_key: Option<HK>,
    width_px: f32,
    last_x: f32,
    last_y: f32,
}

struct MountedCard<K, C> {
    slot: C,
    active: bool,
    last_key: Option<K>,
    bound_key_cell: Rc<Cell<Option<K>>>,
    can_drag_cell: Rc<Cell<bool>>,
    width_px: f32,
    last_x: f32,
    last_y: f32,
    source_dimmed: bool,
}

struct CardGridLive<HK, K, H, C>
where
    HK: Copy + Eq + Hash + 'static,
    K: Copy + Eq + Hash + 'static,
{
    rows_layer: NodeId,
    scrollbar: OverlayScrollbarHandle,
    padding_px: f32,
    card_gap_px: f32,
    header_gap_px: f32,
    card_height_px: f32,
    header_height_px: f32,
    overscan_rows: usize,
    column_solver: CardGridColumnSolver,
    on_scroll: Option<Rc<dyn Fn(f32)>>,
    on_viewport_resized: Option<Rc<dyn Fn()>>,
    visible: bool,
    reentrant_guard: bool,
    relayout_applied: bool,
    last_layout_win_vp: LogicalSize,
    vp_size: LogicalSize,
    cols: usize,
    card_w: f32,
    scroll_y: f32,
    total_content_h: f32,
    last_rows_ty: f32,
    input_rows: Vec<CardGridInputRow<HK, K>>,
    visible_item_count: usize,
    layout_rows: Vec<CardGridLayoutRow<HK>>,
    band_starts: Vec<f32>,
    band_ends: Vec<f32>,
    placements: Vec<CardGridPlacement<K>>,
    item_rects: Vec<LogicalRect>,
    header_pool: KeyedSlotPool<HK>,
    card_pool: KeyedSlotPool<K>,
    headers: Vec<MountedHeader<HK, H>>,
    cards: Vec<MountedCard<K, C>>,
    vis_headers_scratch: Vec<(HK, f32)>,
    vis_cards_scratch: Vec<CardGridPlacement<K>>,
    vis_card_keys_scratch: Vec<K>,
    vis_hdr_keys_scratch: Vec<HK>,
    matched_hdr_scratch: Vec<bool>,
    matched_card_scratch: Vec<bool>,
}

impl<HK, K, H, C> CardGridLive<HK, K, H, C>
where
    HK: Copy + Eq + Hash + 'static,
    K: Copy + Eq + Hash + 'static,
    H: CardGridHeaderSlot,
    C: CardGridCardSlot,
{
    fn max_scroll(&self) -> f32 {
        (fin_f32(self.total_content_h, 0.0) - fin_f32(self.vp_size.height.0, 0.0)).max(0.0)
    }

    fn apply_rows_scroll_motion(&mut self, win: &mut Window) {
        let ty = -fin_f32(self.scroll_y, 0.0);
        if (self.last_rows_ty - ty).abs() > 0.005 {
            self.last_rows_ty = ty;
            if win.is_alive(self.rows_layer) {
                win.set_motion_scalar(self.rows_layer, PropertyKind::TranslateY, ty);
            }
        }
    }

    fn rebuild_layout(&mut self, cols: usize, card_w: f32) {
        self.cols = cols.max(1);
        self.card_w = card_w.max(1.0);
        self.layout_rows.clear();
        self.band_starts.clear();
        self.band_ends.clear();
        self.placements.clear();
        self.item_rects.clear();
        self.item_rects
            .resize(self.visible_item_count, LogicalRect::ZERO);

        let pad = fin_f32(self.padding_px, 0.0).max(0.0);
        let card_gap = fin_f32(self.card_gap_px, 0.0).max(0.0);
        let hdr_gap = fin_f32(self.header_gap_px, 0.0).max(0.0);
        let card_h = fin_f32(self.card_height_px, 1.0).max(1.0);
        let hdr_h = fin_f32(self.header_height_px, 1.0).max(1.0);

        let mut y = pad;
        let mut row_start = 0usize;
        let mut row_count = 0usize;

        let flush_cards = |layout_rows: &mut Vec<CardGridLayoutRow<HK>>,
                           band_starts: &mut Vec<f32>,
                           band_ends: &mut Vec<f32>,
                           placements: &mut [CardGridPlacement<K>],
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
                    *slot = LogicalRect::new(px(entry.x), px(row_y), px(self.card_w), px(card_h));
                }
            }
            layout_rows.push(CardGridLayoutRow::Cards {
                start: *row_start,
                count: *row_count,
                y: row_y,
            });
            band_starts.push(row_y);
            band_ends.push(row_y + card_h);
            *row_start = end;
            *row_count = 0;
            *y += card_h + card_gap;
        };

        for &row in &self.input_rows {
            match row {
                CardGridInputRow::Header { key } => {
                    flush_cards(
                        &mut self.layout_rows,
                        &mut self.band_starts,
                        &mut self.band_ends,
                        &mut self.placements,
                        &mut self.item_rects,
                        &mut y,
                        &mut row_start,
                        &mut row_count,
                    );
                    self.layout_rows.push(CardGridLayoutRow::Header { key, y });
                    self.band_starts.push(y);
                    self.band_ends.push(y + hdr_h);
                    y += hdr_h + hdr_gap;
                }
                CardGridInputRow::Item {
                    key,
                    band_id,
                    visible_pos,
                } => {
                    let col_idx = row_count;
                    let x = pad + (col_idx as f32) * (self.card_w + card_gap);
                    self.placements.push(CardGridPlacement {
                        key,
                        band_id,
                        visible_pos,
                        x,
                        y,
                    });
                    row_count += 1;
                    if row_count >= self.cols {
                        flush_cards(
                            &mut self.layout_rows,
                            &mut self.band_starts,
                            &mut self.band_ends,
                            &mut self.placements,
                            &mut self.item_rects,
                            &mut y,
                            &mut row_start,
                            &mut row_count,
                        );
                    }
                }
            }
        }
        flush_cards(
            &mut self.layout_rows,
            &mut self.band_starts,
            &mut self.band_ends,
            &mut self.placements,
            &mut self.item_rects,
            &mut y,
            &mut row_start,
            &mut row_count,
        );

        self.total_content_h = match self.band_ends.last().copied() {
            Some(last_end) => last_end + pad,
            None => 0.0,
        };
    }

    fn visible_band_range(&self) -> Range<usize> {
        self.visible_band_range_with_overscan(self.overscan_rows)
    }

    fn visible_band_range_with_overscan(&self, overscan: usize) -> Range<usize> {
        let len = self.layout_rows.len();
        if len == 0 {
            return 0..0;
        }
        let vp_h = fin_f32(self.vp_size.height.0, 0.0).max(1.0);
        let vis_top = fin_f32(self.scroll_y, 0.0).max(0.0);
        let vis_bot = vis_top + vp_h;
        let first = self.band_ends.partition_point(|&end| end < vis_top);
        let last = self.band_starts.partition_point(|&start| start <= vis_bot);
        let start = first.saturating_sub(overscan).min(len);
        let end = last.saturating_add(overscan).min(len);
        start..end
    }

    fn handle_layout_change(&mut self, geom: &LayoutGeometry, win: &mut Window) {
        if self.reentrant_guard || !self.visible {
            return;
        }
        let vp_w = geom.world_rect.size.width.0;
        let vp_h = geom.world_rect.size.height.0;
        if !(vp_w.is_finite() && vp_h.is_finite() && vp_w > 1.0 && vp_h > 1.0) {
            return;
        }
        if self.cols > 0
            && (vp_w - self.vp_size.width.0).abs() <= 0.25
            && (vp_h - self.vp_size.height.0).abs() <= 0.25
        {
            return;
        }
        self.reentrant_guard = true;

        let pad = fin_f32(self.padding_px, 0.0).max(0.0);
        let inner_w = (vp_w - pad * 2.0).max(120.0);
        let (new_cols, new_card_w) = (self.column_solver)(inner_w, self.cols);
        self.vp_size = LogicalSize::new(px(vp_w), px(vp_h));
        self.rebuild_layout(new_cols, new_card_w);

        let max_s = self.max_scroll();
        self.scroll_y = clamp_f32(self.scroll_y, 0.0, max_s);
        self.apply_rows_scroll_motion(win);
        self.scrollbar
            .sync(win, vp_h, self.total_content_h, self.scroll_y);

        let vis_range = self.visible_band_range_with_overscan(0);
        let hdr_len = self.headers.len();
        let card_len = self.cards.len();
        self.matched_hdr_scratch.clear();
        self.matched_hdr_scratch.resize(hdr_len, false);
        self.matched_card_scratch.clear();
        self.matched_card_scratch.resize(card_len, false);

        let mut hdr_hint = 0usize;
        let mut card_hint = 0usize;
        for row_idx in vis_range {
            match self.layout_rows[row_idx] {
                CardGridLayoutRow::Header { key, y } => {
                    let matched = if hdr_hint < hdr_len
                        && !self.matched_hdr_scratch[hdr_hint]
                        && self.headers[hdr_hint].last_key == Some(key)
                    {
                        Some(hdr_hint)
                    } else {
                        (0..hdr_len).find(|&i| {
                            !self.matched_hdr_scratch[i] && self.headers[i].last_key == Some(key)
                        })
                    };
                    hdr_hint = hdr_hint.saturating_add(1);
                    if let Some(slot_idx) = matched {
                        self.matched_hdr_scratch[slot_idx] = true;
                        activate_header_slot(
                            win,
                            &mut self.headers[slot_idx],
                            key,
                            pad,
                            y,
                            inner_w,
                        );
                    }
                }
                CardGridLayoutRow::Cards { start, count, .. } => {
                    let end = start.saturating_add(count).min(self.placements.len());
                    for idx in start..end {
                        let entry = self.placements[idx];
                        let matched = if card_hint < card_len
                            && !self.matched_card_scratch[card_hint]
                            && self.cards[card_hint].last_key == Some(entry.key)
                        {
                            Some(card_hint)
                        } else {
                            (0..card_len).find(|&i| {
                                !self.matched_card_scratch[i]
                                    && self.cards[i].last_key == Some(entry.key)
                            })
                        };
                        card_hint = card_hint.saturating_add(1);
                        if let Some(slot_idx) = matched {
                            self.matched_card_scratch[slot_idx] = true;
                            activate_card_slot(
                                win,
                                &mut self.cards[slot_idx],
                                entry.key,
                                entry.x,
                                entry.y,
                                new_card_w,
                            );
                        }
                    }
                }
            }
        }

        for (slot_idx, &matched) in self.matched_hdr_scratch.iter().enumerate() {
            if !matched {
                park_header_slot(win, &mut self.headers[slot_idx]);
            }
        }
        for (slot_idx, &matched) in self.matched_card_scratch.iter().enumerate() {
            if !matched {
                park_card_slot(win, &mut self.cards[slot_idx]);
            }
        }

        self.last_layout_win_vp = win.viewport();
        self.relayout_applied = true;
        self.reentrant_guard = false;
    }
}

fn blur_if_inside_subtree(win: &mut Window, root: NodeId) {
    if let Some(focused) = win.focused_node()
        && win.tree().is_same_or_ancestor(root, focused)
    {
        win.blur_focus();
    }
}

fn park_header_slot<HK, H: CardGridHeaderSlot>(
    win: &mut Window,
    mounted: &mut MountedHeader<HK, H>,
) {
    if !mounted.active {
        return;
    }
    let root = mounted.slot.root();
    mounted.slot.deactivate_slot(win);
    blur_if_inside_subtree(win, root);
    let _ = win.set_node_opacity_paint_only(root, 0.0);
    win.set_motion_scalar(root, PropertyKind::TranslateY, GRID_PARK_OFFSCREEN_Y);
    win.set_pointer_transparent(root, true);
    win.set_a11y_hidden(root, true);
    mounted.active = false;
    mounted.last_y = GRID_PARK_OFFSCREEN_Y;
}

fn activate_header_slot<HK: Copy, H: CardGridHeaderSlot>(
    win: &mut Window,
    mounted: &mut MountedHeader<HK, H>,
    key: HK,
    x: f32,
    y: f32,
    width_px: f32,
) {
    let root = mounted.slot.root();
    if (mounted.width_px - width_px).abs() > 0.25 {
        mounted.width_px = width_px;
        mounted.slot.apply_width(win, width_px);
    }
    if !mounted.active {
        let _ = win.set_node_opacity_paint_only(root, 1.0);
        win.set_pointer_transparent(root, false);
        win.set_a11y_hidden(root, false);
        mounted.active = true;
    }
    if (mounted.last_x - x).abs() > 0.01 {
        mounted.last_x = x;
        win.set_motion_scalar(root, PropertyKind::TranslateX, x);
    }
    if (mounted.last_y - y).abs() > 0.01 {
        mounted.last_y = y;
        win.set_motion_scalar(root, PropertyKind::TranslateY, y);
    }
    mounted.last_key = Some(key);
}

fn park_card_slot<K, C: CardGridCardSlot>(win: &mut Window, mounted: &mut MountedCard<K, C>) {
    if !mounted.active {
        return;
    }
    let root = mounted.slot.root();
    mounted.slot.deactivate_slot(win);
    blur_if_inside_subtree(win, root);
    let _ = win.set_node_opacity_paint_only(root, 0.0);
    win.set_motion_scalar(root, PropertyKind::TranslateY, GRID_PARK_OFFSCREEN_Y);
    win.set_pointer_transparent(root, true);
    win.set_a11y_hidden(root, true);
    if mounted.source_dimmed {
        mounted.source_dimmed = false;
        win.set_motion_scalar(root, PropertyKind::Opacity, 1.0);
    }
    mounted.bound_key_cell.set(None);
    mounted.can_drag_cell.set(false);
    mounted.active = false;
    mounted.last_y = GRID_PARK_OFFSCREEN_Y;
}

fn activate_card_slot<K: Copy, C: CardGridCardSlot>(
    win: &mut Window,
    mounted: &mut MountedCard<K, C>,
    key: K,
    x: f32,
    y: f32,
    width_px: f32,
) {
    let root = mounted.slot.root();
    if (mounted.width_px - width_px).abs() > 0.25 {
        mounted.width_px = width_px;
        mounted.slot.apply_width(win, width_px);
    }
    if !mounted.active {
        let _ = win.set_node_opacity_paint_only(root, 1.0);
        win.set_pointer_transparent(root, false);
        win.set_a11y_hidden(root, false);
        mounted.active = true;
    }
    if (mounted.last_x - x).abs() > 0.01 {
        mounted.last_x = x;
        win.set_motion_scalar(root, PropertyKind::TranslateX, x);
    }
    if (mounted.last_y - y).abs() > 0.01 {
        mounted.last_y = y;
        win.set_motion_scalar(root, PropertyKind::TranslateY, y);
    }
    mounted.last_key = Some(key);
    mounted.bound_key_cell.set(Some(key));
}

pub struct CardGridHandle<HK, K, H, C>
where
    HK: Copy + Eq + Hash + 'static,
    K: Copy + Eq + Hash + 'static,
{
    root: NodeId,
    viewport: NodeId,
    rows_layer: NodeId,
    drag_indicator: NodeId,
    indicator_width_px: f32,
    drag_indicator_visible: bool,
    drag_shared: Option<Rc<RefCell<DragShared<K>>>>,
    live: Rc<RefCell<CardGridLive<HK, K, H, C>>>,
}

impl<HK, K, H, C> CardGridHandle<HK, K, H, C>
where
    HK: Copy + Eq + Hash + 'static,
    K: Copy + Eq + Hash + 'static,
    H: CardGridHeaderSlot + 'static,
    C: CardGridCardSlot + 'static,
{
    pub fn mount(ctx: &mut UiContext<'_>, parent: NodeId, config: CardGridConfig<K>) -> Self {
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
        ctx.set_a11y(
            viewport,
            accesskit::Role::List,
            config.a11y_label.as_str(),
            None,
        );

        let rows_layer = ctx.mount_box(
            viewport,
            ls().absolute().inset_all(px(0.0)),
            VisualStyle::default(),
        );
        ctx.set_pointer_transparent(rows_layer);

        let indicator_width_px = config
            .drag
            .as_ref()
            .map_or(2.0, |d| fin_f32(d.indicator_width_px, 2.0).max(1.0));
        let drag_indicator = ctx.mount_box(
            viewport,
            ls().absolute()
                .inset_xy(px(0.0), px(0.0))
                .size(px(indicator_width_px), px(config.card_height_px.max(1.0))),
            VisualStyle::default().with_background(ctx.theme.palette.accent),
        );
        ctx.set_local_layer(drag_indicator, LocalLayer::Hud);
        ctx.set_pointer_transparent(drag_indicator);
        ctx.set_a11y_hidden(drag_indicator, true);
        ctx.window.set_motion_rect(drag_indicator, [0.0; 4]);
        ctx.window
            .set_motion_scalar(drag_indicator, PropertyKind::Opacity, 0.0);

        let on_scroll_sb = config.on_scroll.clone();
        let scrollbar = OverlayScrollbar::vertical().mount(ctx, viewport, move |next_y| {
            if let Some(cb) = &on_scroll_sb {
                cb(next_y);
            }
        });

        let drag_shared = config.drag.map(|d| {
            Rc::new(RefCell::new(DragShared {
                pending: None,
                active_source: None,
                dragging_flag: Cell::new(false),
                body_threshold_px: fin_f32(d.body_threshold_px, 5.0).max(0.0),
                handle_threshold_px: fin_f32(d.handle_threshold_px, 0.0).max(0.0),
                on_event: d.on_event,
                on_click: d.on_click,
            }))
        });

        let live = Rc::new(RefCell::new(CardGridLive {
            rows_layer,
            scrollbar,
            padding_px: fin_f32(config.padding_px, 8.0).max(0.0),
            card_gap_px: fin_f32(config.card_gap_px, 8.0).max(0.0),
            header_gap_px: fin_f32(config.header_gap_px, 6.0).max(0.0),
            card_height_px: fin_f32(config.card_height_px, 120.0).max(1.0),
            header_height_px: fin_f32(config.header_height_px, 26.0).max(1.0),
            overscan_rows: config.overscan_rows.max(1),
            column_solver: config.column_solver,
            on_scroll: config.on_scroll,
            on_viewport_resized: config.on_viewport_resized,
            visible: true,
            reentrant_guard: false,
            relayout_applied: false,
            last_layout_win_vp: LogicalSize::ZERO,
            vp_size: LogicalSize::ZERO,
            cols: 0,
            card_w: 0.0,
            scroll_y: 0.0,
            total_content_h: 0.0,
            last_rows_ty: 0.0,
            input_rows: Vec::new(),
            visible_item_count: 0,
            layout_rows: Vec::new(),
            band_starts: Vec::new(),
            band_ends: Vec::new(),
            placements: Vec::new(),
            item_rects: Vec::new(),
            header_pool: KeyedSlotPool::with_capacity(0),
            card_pool: KeyedSlotPool::with_capacity(0),
            headers: Vec::new(),
            cards: Vec::new(),
            vis_headers_scratch: Vec::new(),
            vis_cards_scratch: Vec::new(),
            vis_card_keys_scratch: Vec::new(),
            vis_hdr_keys_scratch: Vec::new(),
            matched_hdr_scratch: Vec::new(),
            matched_card_scratch: Vec::new(),
        }));

        let live_lay = Rc::clone(&live);
        ctx.window.on_layout_change(viewport, move |geom, win| {
            let cb = {
                let mut st = live_lay.borrow_mut();
                st.handle_layout_change(geom, win);
                if st.relayout_applied {
                    st.on_viewport_resized.clone()
                } else {
                    None
                }
            };
            if let Some(cb) = cb {
                cb();
            }
        });

        for phase in [EventPhase::Target, EventPhase::Bubble] {
            let live_sc = Rc::clone(&live);
            ctx.window.on_event(viewport, phase, move |ev, win| {
                if let RoutedEvent::Scroll {
                    delta_y, modifiers, ..
                } = ev.event
                {
                    if modifiers.contains(Modifiers::SHIFT) {
                        return Propagation::Continue;
                    }
                    let (changed, next_y, cb) = {
                        let mut st = live_sc.borrow_mut();
                        let max_s = st.max_scroll();
                        let next = clamp_f32(st.scroll_y + fin_f32(delta_y, 0.0), 0.0, max_s);
                        if (next - st.scroll_y).abs() > 0.01 {
                            st.scroll_y = next;
                            st.apply_rows_scroll_motion(win);
                            let vp_h = st.vp_size.height.0;
                            let content_h = st.total_content_h;
                            st.scrollbar.sync(win, vp_h, content_h, next);
                            (true, next, st.on_scroll.clone())
                        } else {
                            (false, st.scroll_y, None)
                        }
                    };
                    if changed {
                        if let Some(cb) = cb {
                            cb(next_y);
                        }
                        return Propagation::Stop;
                    }
                }
                Propagation::Continue
            });
        }

        if let Some(drag) = &drag_shared {
            wire_viewport_drag(ctx, viewport, Rc::clone(drag));
        }

        Self {
            root,
            viewport,
            rows_layer,
            drag_indicator,
            indicator_width_px,
            drag_indicator_visible: false,
            drag_shared,
            live,
        }
    }

    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn viewport(&self) -> NodeId {
        self.viewport
    }

    pub const fn rows_layer(&self) -> NodeId {
        self.rows_layer
    }

    pub const fn drag_indicator_node(&self) -> NodeId {
        self.drag_indicator
    }

    pub fn is_dragging(&self) -> bool {
        self.drag_shared
            .as_ref()
            .is_some_and(|d| d.borrow().dragging_flag.get())
    }

    pub fn mounted_card_slots(&self) -> usize {
        self.live.borrow().cards.len()
    }

    pub fn total_content_height(&self) -> f32 {
        self.live.borrow().total_content_h
    }

    pub fn viewport_height(&self) -> f32 {
        self.live.borrow().vp_size.height.0
    }

    pub fn max_scroll_px(&self) -> f32 {
        self.live.borrow().max_scroll()
    }

    pub fn scroll_y(&self) -> f32 {
        self.live.borrow().scroll_y
    }

    pub fn cols(&self) -> usize {
        self.live.borrow().cols
    }

    pub fn card_width(&self) -> f32 {
        self.live.borrow().card_w
    }

    pub fn item_rect(&self, visible_pos: usize) -> Option<LogicalRect> {
        self.live.borrow().item_rects.get(visible_pos).copied()
    }

    pub fn is_stale_window_resize(&self, cur_win_vp: LogicalSize) -> bool {
        let st = self.live.borrow();
        st.relayout_applied
            && st.last_layout_win_vp.width.0 > 1.0
            && ((cur_win_vp.width.0 - st.last_layout_win_vp.width.0).abs() > 0.5
                || (cur_win_vp.height.0 - st.last_layout_win_vp.height.0).abs() > 0.5)
    }

    pub fn set_visible(&mut self, window: &mut Window, visible: bool) {
        let changed = {
            let mut st = self.live.borrow_mut();
            if st.visible == visible {
                false
            } else {
                st.visible = visible;
                true
            }
        };
        if !changed {
            return;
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

    pub fn set_visible_paint_only(&mut self, window: &mut Window, visible: bool) {
        let changed = {
            let mut st = self.live.borrow_mut();
            if st.visible == visible {
                false
            } else {
                st.visible = visible;
                true
            }
        };
        if !changed {
            return;
        }
        let _ = window.set_node_opacity_paint_only(self.root, if visible { 1.0 } else { 0.0 });
        window.set_pointer_transparent(self.root, !visible);
        window.set_a11y_hidden(self.root, !visible);
        if !visible {
            blur_if_inside_subtree(window, self.root);
            self.cancel_drag(window);
        }
    }

    pub fn attach_escape_handler(&self, window: &mut Window, scope_root: NodeId) {
        let Some(drag) = self.drag_shared.as_ref().map(Rc::clone) else {
            return;
        };
        let viewport = self.viewport;
        let drag_ind = self.drag_indicator;
        window.on_event(scope_root, EventPhase::Capture, move |ev, win| {
            if let RoutedEvent::KeyDown {
                key: KeyCode::Escape,
                ..
            } = ev.event
                && drag.borrow().dragging_flag.get()
            {
                let (source, on_event) = {
                    let mut st = drag.borrow_mut();
                    st.pending = None;
                    st.dragging_flag.set(false);
                    (st.active_source.take(), Rc::clone(&st.on_event))
                };
                win.release_pointer(viewport);
                win.set_motion_rect(drag_ind, [0.0; 4]);
                win.set_motion_scalar(drag_ind, PropertyKind::Opacity, 0.0);
                if let Some(src) = source {
                    on_event(CardGridDragEvent::Cancelled { source: src });
                }
                return Propagation::Stop;
            }
            Propagation::Continue
        });
    }

    pub fn cancel_drag(&mut self, window: &mut Window) {
        if let Some(drag) = &self.drag_shared {
            let mut st = drag.borrow_mut();
            st.pending = None;
            st.active_source = None;
            st.dragging_flag.set(false);
        }
        window.release_pointer(self.viewport);
        self.sync_drag_indicator(window, None);
    }

    pub fn target_vis_pos_from_point(
        &self,
        window: &Window,
        band_range: Range<usize>,
        scroll_px: f32,
        point: LogicalPoint,
    ) -> Option<usize> {
        if band_range.start >= band_range.end {
            return None;
        }
        let vp_rect = window.node_screen_rect(self.viewport);
        let rel_x = point.x.0 - vp_rect.origin.x.0;
        let rel_y = point.y.0 - vp_rect.origin.y.0 + fin_f32(scroll_px, 0.0);
        let st = self.live.borrow();
        let mut best_pos = band_range.start;
        let mut best_dist = f32::INFINITY;
        for pos in band_range.clone() {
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
        Some(best_pos.clamp(band_range.start, band_range.end - 1))
    }

    pub fn sync_drag_indicator(
        &mut self,
        window: &mut Window,
        drag: Option<CardGridDragIndicator<K>>,
    ) {
        let Some(ind) = drag else {
            if self.drag_indicator_visible {
                self.drag_indicator_visible = false;
                window.set_motion_rect(self.drag_indicator, [0.0; 4]);
                window.set_motion_scalar(self.drag_indicator, PropertyKind::Opacity, 0.0);
            }
            let mut st = self.live.borrow_mut();
            for card in &mut st.cards {
                if card.source_dimmed {
                    card.source_dimmed = false;
                    window.set_motion_scalar(card.slot.root(), PropertyKind::Opacity, 1.0);
                }
            }
            return;
        };

        let (vp_w, card_gap, card_h, rect) = {
            let mut st = self.live.borrow_mut();
            for card in &mut st.cards {
                let should_dim = card.active && card.bound_key_cell.get() == Some(ind.source);
                if card.source_dimmed != should_dim {
                    card.source_dimmed = should_dim;
                    window.set_motion_scalar(
                        card.slot.root(),
                        PropertyKind::Opacity,
                        if should_dim { 0.45 } else { 1.0 },
                    );
                }
            }
            let clamped = if ind.band_range.start < ind.band_range.end {
                ind.target_vis_pos
                    .clamp(ind.band_range.start, ind.band_range.end - 1)
            } else {
                ind.target_vis_pos
            };
            (
                st.vp_size.width.0,
                st.card_gap_px,
                st.card_height_px,
                st.item_rects.get(clamped).copied(),
            )
        };

        let Some(rect) = rect else {
            return;
        };
        let insert_after = ind.target_vis_pos > ind.source_vis_pos;
        let ind_w = self.indicator_width_px;
        let raw_x = if insert_after {
            rect.origin.x.0 + rect.size.width.0 + card_gap * 0.5 - ind_w * 0.5
        } else {
            rect.origin.x.0 - card_gap * 0.5 - ind_w * 0.5
        };
        let vp_rect = window.node_screen_rect(self.viewport);
        let max_ind_x = (2.0 + (vp_w - ind_w - 4.0).max(0.0)).max(2.0);
        let ind_x = clamp_f32(raw_x, 2.0, max_ind_x);
        let ind_y = rect.origin.y.0 - fin_f32(ind.scroll_px, 0.0);
        window.set_motion_rect(
            self.drag_indicator,
            [
                vp_rect.origin.x.0 + ind_x,
                vp_rect.origin.y.0 + ind_y,
                ind_w,
                card_h,
            ],
        );
        window.set_motion_scalar(self.drag_indicator, PropertyKind::Opacity, 1.0);
        self.drag_indicator_visible = true;
    }

    pub fn for_each_header_slot_mut(&mut self, mut f: impl FnMut(&mut H, bool)) {
        let mut st = self.live.borrow_mut();
        for h in &mut st.headers {
            f(&mut h.slot, h.active);
        }
    }

    pub fn for_each_card_slot_mut(&mut self, mut f: impl FnMut(usize, &mut C, bool, Option<K>)) {
        let mut st = self.live.borrow_mut();
        for (idx, c) in st.cards.iter_mut().enumerate() {
            f(idx, &mut c.slot, c.active, c.bound_key_cell.get());
        }
    }

    pub fn for_each_active_card_slot(&self, mut f: impl FnMut(usize, &C, K)) {
        let st = self.live.borrow();
        for (idx, c) in st.cards.iter().enumerate() {
            if c.active
                && let Some(k) = c.bound_key_cell.get()
            {
                f(idx, &c.slot, k);
            }
        }
    }

    pub fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        let st = self.live.borrow();
        st.scrollbar.sync_theme(window, theme);
        let _ = window.set_visual_style(
            self.drag_indicator,
            VisualStyle::default().with_background(theme.palette.accent),
        );
    }

    pub fn sync<MH, MC, BH, BC>(
        &mut self,
        ctx: &mut UiContext<'_>,
        params: CardGridSyncParams<'_, HK, K>,
        mut cb: CardGridSyncCallbacks<MH, MC, BH, BC>,
    ) -> CardGridSyncOutcome
    where
        MH: FnMut(&mut UiContext<'_>, NodeId, f32) -> H,
        MC: FnMut(&mut UiContext<'_>, NodeId, f32, f32) -> C,
        BH: FnMut(&mut Window, &Theme, &HK, &mut H, bool),
        BC: FnMut(&mut Window, &Theme, CardGridSyncMeta<K>, &mut C) -> bool,
    {
        let CardGridSyncParams {
            input_rows,
            visible_item_count,
            scroll_px,
            fallback_stage_size,
            force_layout_rebuild,
        } = params;
        let mut st = self.live.borrow_mut();
        if !st.visible {
            return CardGridSyncOutcome {
                cols: st.cols,
                card_w: st.card_w,
                scroll_y: st.scroll_y,
                total_content_h: st.total_content_h,
                layout_rebuilt: false,
            };
        }

        let relayout_applied = std::mem::replace(&mut st.relayout_applied, false);
        let vp_rect = ctx.window.node_screen_rect(self.viewport);
        let vp_w = if vp_rect.size.width.0.is_finite() && vp_rect.size.width.0 > 1.0 {
            vp_rect.size.width.0
        } else if fallback_stage_size.width.0.is_finite() && fallback_stage_size.width.0 > 1.0 {
            fallback_stage_size.width.0
        } else {
            320.0
        };
        let vp_h = if vp_rect.size.height.0.is_finite() && vp_rect.size.height.0 > 1.0 {
            vp_rect.size.height.0
        } else if fallback_stage_size.height.0.is_finite() && fallback_stage_size.height.0 > 1.0 {
            fallback_stage_size.height.0
        } else {
            200.0
        };
        st.vp_size = LogicalSize::new(px(vp_w), px(vp_h));

        let pad = st.padding_px;
        let inner_w = (vp_w - pad * 2.0).max(120.0);
        let (cols, card_w) = (st.column_solver)(inner_w, st.cols);
        let card_h = st.card_height_px;

        let inputs_changed = force_layout_rebuild
            || st.visible_item_count != visible_item_count
            || st.input_rows.as_slice() != input_rows;
        let geom_changed = st.cols != cols || (st.card_w - card_w).abs() > 0.1;

        let layout_rebuilt = if inputs_changed || geom_changed || st.cols == 0 {
            if inputs_changed {
                st.input_rows.clear();
                st.input_rows.extend_from_slice(input_rows);
                st.visible_item_count = visible_item_count;
            }
            st.rebuild_layout(cols, card_w);
            true
        } else {
            relayout_applied
        };

        let max_s = st.max_scroll();
        let desired_scroll = clamp_f32(fin_f32(scroll_px, 0.0), 0.0, max_s);
        st.scroll_y = desired_scroll;
        st.apply_rows_scroll_motion(ctx.window);
        let total_content_h = st.total_content_h;
        st.scrollbar
            .sync(ctx.window, vp_h, total_content_h, desired_scroll);

        let vis_range = st.visible_band_range();
        let st_ref: &mut CardGridLive<HK, K, H, C> = &mut st;
        st_ref.vis_headers_scratch.clear();
        st_ref.vis_hdr_keys_scratch.clear();
        st_ref.vis_cards_scratch.clear();
        st_ref.vis_card_keys_scratch.clear();

        for row_idx in vis_range {
            match st_ref.layout_rows[row_idx] {
                CardGridLayoutRow::Header { key, y } => {
                    st_ref.vis_headers_scratch.push((key, y));
                    st_ref.vis_hdr_keys_scratch.push(key);
                }
                CardGridLayoutRow::Cards { start, count, .. } => {
                    let end = start.saturating_add(count).min(st_ref.placements.len());
                    for entry in &st_ref.placements[start..end] {
                        st_ref.vis_cards_scratch.push(*entry);
                        st_ref.vis_card_keys_scratch.push(entry.key);
                    }
                }
            }
        }

        let need_hdrs = st_ref.vis_hdr_keys_scratch.len();
        while st_ref.headers.len() < need_hdrs {
            let slot = (cb.mount_header)(ctx, self.rows_layer, inner_w);
            let root = slot.root();
            let _ = ctx.window.set_node_opacity_paint_only(root, 0.0);
            ctx.window
                .set_motion_scalar(root, PropertyKind::TranslateY, GRID_PARK_OFFSCREEN_Y);
            ctx.window.set_pointer_transparent(root, true);
            ctx.window.set_a11y_hidden(root, true);
            st_ref.headers.push(MountedHeader {
                slot,
                active: false,
                last_key: None,
                width_px: inner_w,
                last_x: -1.0e9,
                last_y: GRID_PARK_OFFSCREEN_Y,
            });
        }
        st_ref.header_pool.ensure_capacity(st_ref.headers.len());
        if !st_ref
            .header_pool
            .mark_all_reused_if_matching(&st_ref.vis_hdr_keys_scratch)
        {
            st_ref
                .header_pool
                .reconcile_with_affinity(st_ref.vis_hdr_keys_scratch.iter().copied(), |_, _| false);
        }
        for &slot_idx in st_ref.header_pool.vacated() {
            park_header_slot(ctx.window, &mut st_ref.headers[slot_idx]);
        }
        for binding in st_ref.header_pool.bindings() {
            let (key, y) = st_ref.vis_headers_scratch[binding.visible_index];
            let mounted = &mut st_ref.headers[binding.slot];
            activate_header_slot(ctx.window, mounted, key, pad, y, inner_w);
            (cb.bind_header)(
                ctx.window,
                &ctx.theme,
                &key,
                &mut mounted.slot,
                binding.reused,
            );
        }

        let need_cards = st_ref.vis_card_keys_scratch.len();
        while st_ref.cards.len() < need_cards {
            let slot = (cb.mount_card)(ctx, self.rows_layer, card_w, card_h);
            let root = slot.root();
            let drag_handle = slot.drag_handle();
            let bound_key_cell = Rc::new(Cell::new(None));
            let can_drag_cell = Rc::new(Cell::new(false));
            if let Some(drag) = &self.drag_shared {
                wire_card_drag(
                    ctx,
                    self.viewport,
                    root,
                    drag_handle,
                    Rc::clone(&bound_key_cell),
                    Rc::clone(&can_drag_cell),
                    Rc::clone(drag),
                );
            }
            let _ = ctx.window.set_node_opacity_paint_only(root, 0.0);
            ctx.window
                .set_motion_scalar(root, PropertyKind::TranslateY, GRID_PARK_OFFSCREEN_Y);
            ctx.window.set_pointer_transparent(root, true);
            ctx.window.set_a11y_hidden(root, true);
            st_ref.cards.push(MountedCard {
                slot,
                active: false,
                last_key: None,
                bound_key_cell,
                can_drag_cell,
                width_px: card_w,
                last_x: -1.0e9,
                last_y: GRID_PARK_OFFSCREEN_Y,
                source_dimmed: false,
            });
        }
        st_ref.card_pool.ensure_capacity(st_ref.cards.len());
        if !st_ref
            .card_pool
            .mark_all_reused_if_matching(&st_ref.vis_card_keys_scratch)
        {
            st_ref
                .card_pool
                .reconcile_with_affinity(st_ref.vis_card_keys_scratch.iter().copied(), |_, _| {
                    false
                });
        }
        for &slot_idx in st_ref.card_pool.vacated() {
            park_card_slot(ctx.window, &mut st_ref.cards[slot_idx]);
        }
        for binding in st_ref.card_pool.bindings() {
            let entry = st_ref.vis_cards_scratch[binding.visible_index];
            let mounted = &mut st_ref.cards[binding.slot];
            activate_card_slot(ctx.window, mounted, entry.key, entry.x, entry.y, card_w);
            let can_drag = (cb.bind_card)(
                ctx.window,
                &ctx.theme,
                CardGridSyncMeta {
                    key: entry.key,
                    band_id: entry.band_id,
                    visible_pos: entry.visible_pos,
                    slot_idx: binding.slot,
                    reused: binding.reused,
                    card_w,
                },
                &mut mounted.slot,
            );
            mounted.can_drag_cell.set(can_drag);
        }

        CardGridSyncOutcome {
            cols,
            card_w,
            scroll_y: desired_scroll,
            total_content_h,
            layout_rebuilt,
        }
    }
}

fn wire_card_drag<K: Copy + 'static>(
    ctx: &mut UiContext<'_>,
    viewport: NodeId,
    card_root: NodeId,
    drag_handle: Option<NodeId>,
    bound_key: Rc<Cell<Option<K>>>,
    can_drag: Rc<Cell<bool>>,
    drag: Rc<RefCell<DragShared<K>>>,
) {
    if let Some(handle) = drag_handle {
        let bk = Rc::clone(&bound_key);
        let cd = Rc::clone(&can_drag);
        let dg = Rc::clone(&drag);
        ctx.window
            .on_event(handle, EventPhase::Target, move |ev, win| {
                if let RoutedEvent::PointerDown {
                    button: PointerButton::Primary,
                    position,
                    ..
                } = ev.event
                    && cd.get()
                    && let Some(key) = bk.get()
                {
                    let (start_now, on_event) = {
                        let mut st = dg.borrow_mut();
                        if st.handle_threshold_px <= 0.01 {
                            st.pending = None;
                            st.active_source = Some(key);
                            st.dragging_flag.set(true);
                            (true, Some(Rc::clone(&st.on_event)))
                        } else {
                            let threshold_px = st.handle_threshold_px;
                            st.pending = Some(PendingDragPress {
                                key,
                                can_drag: true,
                                start_pos: position,
                                threshold_px,
                            });
                            (false, None)
                        }
                    };
                    if start_now {
                        win.capture_pointer_with_cursor(viewport, Cursor::Grabbing);
                        if let Some(cb) = on_event {
                            cb(CardGridDragEvent::Started {
                                source: key,
                                pointer_pos: position,
                            });
                        }
                    }
                    return Propagation::Stop;
                }
                Propagation::Continue
            });
    }

    for phase in [EventPhase::Target, EventPhase::Bubble] {
        let bk = Rc::clone(&bound_key);
        let cd = Rc::clone(&can_drag);
        let dg = Rc::clone(&drag);
        ctx.window.on_event(card_root, phase, move |ev, _| {
            if let RoutedEvent::PointerDown {
                button: PointerButton::Primary,
                position,
                ..
            } = ev.event
                && let Some(key) = bk.get()
            {
                let mut st = dg.borrow_mut();
                let threshold_px = st.body_threshold_px;
                st.pending = Some(PendingDragPress {
                    key,
                    can_drag: cd.get(),
                    start_pos: position,
                    threshold_px,
                });
                return Propagation::Stop;
            }
            Propagation::Continue
        });
    }
}

fn wire_viewport_drag<K: Copy + 'static>(
    ctx: &mut UiContext<'_>,
    viewport: NodeId,
    drag: Rc<RefCell<DragShared<K>>>,
) {
    for phase in [EventPhase::Capture, EventPhase::Target] {
        let dg = Rc::clone(&drag);
        ctx.window.on_event(viewport, phase, move |ev, win| {
            if let RoutedEvent::PointerMove { position, .. } = ev.event {
                let (active_cb, started_cb) = {
                    let mut st = dg.borrow_mut();
                    if let Some(src) = st.active_source {
                        (Some((src, Rc::clone(&st.on_event))), None)
                    } else if let Some(pending) = st.pending {
                        let dx = position.x.0 - pending.start_pos.x.0;
                        let dy = position.y.0 - pending.start_pos.y.0;
                        if pending.can_drag && (dx * dx + dy * dy).sqrt() >= pending.threshold_px {
                            st.pending = None;
                            st.active_source = Some(pending.key);
                            st.dragging_flag.set(true);
                            (
                                None,
                                Some((pending.key, pending.start_pos, Rc::clone(&st.on_event))),
                            )
                        } else {
                            (None, None)
                        }
                    } else {
                        (None, None)
                    }
                };
                if let Some((src, cb)) = active_cb {
                    cb(CardGridDragEvent::Moved {
                        source: src,
                        pointer_pos: position,
                    });
                    return Propagation::Stop;
                }
                if let Some((src, start_pos, cb)) = started_cb {
                    win.capture_pointer_with_cursor(viewport, Cursor::Grabbing);
                    cb(CardGridDragEvent::Started {
                        source: src,
                        pointer_pos: start_pos,
                    });
                    cb(CardGridDragEvent::Moved {
                        source: src,
                        pointer_pos: position,
                    });
                    return Propagation::Stop;
                }
            }
            Propagation::Continue
        });
    }

    for phase in [EventPhase::Capture, EventPhase::Target] {
        let dg = Rc::clone(&drag);
        ctx.window
            .on_event(viewport, phase, move |ev, win| match ev.event {
                RoutedEvent::PointerUp {
                    position,
                    button: PointerButton::Primary,
                    ..
                } => {
                    let (committed, clicked) = {
                        let mut st = dg.borrow_mut();
                        if let Some(src) = st.active_source.take() {
                            st.pending = None;
                            st.dragging_flag.set(false);
                            (Some((src, Rc::clone(&st.on_event))), None)
                        } else if phase == EventPhase::Capture
                            && let Some(pending) = st.pending.take()
                        {
                            (
                                None,
                                st.on_click.as_ref().map(|cb| (pending.key, Rc::clone(cb))),
                            )
                        } else {
                            (None, None)
                        }
                    };
                    if let Some((src, cb)) = committed {
                        win.release_pointer(viewport);
                        cb(CardGridDragEvent::Committed {
                            source: src,
                            pointer_pos: position,
                        });
                        return Propagation::Stop;
                    }
                    if let Some((key, cb)) = clicked {
                        cb(key);
                        return Propagation::Stop;
                    }
                    Propagation::Continue
                }
                RoutedEvent::PointerCancel => {
                    let cancelled = {
                        let mut st = dg.borrow_mut();
                        st.pending = None;
                        st.dragging_flag.set(false);
                        st.active_source
                            .take()
                            .map(|src| (src, Rc::clone(&st.on_event)))
                    };
                    if let Some((src, cb)) = cancelled {
                        win.release_pointer(viewport);
                        cb(CardGridDragEvent::Cancelled { source: src });
                        return Propagation::Stop;
                    }
                    Propagation::Continue
                }
                RoutedEvent::PointerLeave if phase == EventPhase::Target => {
                    let mut st = dg.borrow_mut();
                    if st.active_source.is_none() {
                        st.pending = None;
                    }
                    Propagation::Continue
                }
                _ => Propagation::Continue,
            });
    }
}

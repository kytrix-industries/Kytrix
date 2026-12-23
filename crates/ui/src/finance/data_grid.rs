use std::{
    cell::{Cell, RefCell},
    ops::Range,
    rc::Rc,
    sync::Arc,
};

use smol_str::{SmolStr, format_smolstr};
use taffy::style::LengthPercentageAuto;

use crate::{
    animation::PropertyKind,
    app::Window,
    color::Color,
    controls::{
        scrollbar::{OverlayScrollbar, OverlayScrollbarHandle},
        virtual_list::KeyedSlotPool,
    },
    kit::{
        context::{UiContext, fill_col, ls, row_bar, row_c},
        interactive::{attach_row_motion, wire_click_handler, wire_scroll_bubble},
        surface::Separator,
    },
    math::{LogicalEdges, LogicalPx, clamp_f32, px},
    style::{Cursor, LayoutStyle, NodeStateStyle, VisualStyle},
    text::shaper::{TextAlign, TextContent},
    theme::{SurfaceRole, TextRole, Theme},
    tree::{FocusPolicy, NodeId, VirtualListState},
};

pub type RowClickCallback = Rc<RefCell<dyn FnMut(usize)>>;
pub type GridScrollCallback = Rc<RefCell<dyn FnMut(f32)>>;

#[derive(Clone, Debug)]
pub enum DataGridRowKind {
    Cells,
    SpanHeader(SmolStr),
    SpanNotice(SmolStr),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ColumnAlign {
    #[default]
    Left,
    Center,
    Right,
}

#[derive(Clone, Debug)]
pub struct GridColumn {
    pub id: SmolStr,
    pub label: SmolStr,
    pub width_flex: f32,
    pub fixed_width: Option<LogicalPx>,
    pub align: ColumnAlign,
    pub numeric: bool,
}

impl GridColumn {
    pub fn new(id: impl Into<SmolStr>, label: impl Into<SmolStr>, width_flex: f32) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            width_flex,
            fixed_width: None,
            align: ColumnAlign::Left,
            numeric: false,
        }
    }
    pub const fn fixed(mut self, width: LogicalPx) -> Self {
        self.fixed_width = Some(width);
        self
    }
    pub const fn right(mut self) -> Self {
        self.align = ColumnAlign::Right;
        self
    }
    pub const fn center(mut self) -> Self {
        self.align = ColumnAlign::Center;
        self
    }
    pub const fn numeric(mut self) -> Self {
        (self.numeric, self.align) = (true, ColumnAlign::Right);
        self
    }
    fn apply_sizing(&self, base: LayoutStyle) -> LayoutStyle {
        let s = match self.fixed_width {
            Some(w) => base.width(w).flex_shrink(0.0),
            None => base.flex_grow(self.width_flex),
        };
        match self.align {
            ColumnAlign::Left => s,
            ColumnAlign::Center => s.justify_center(),
            ColumnAlign::Right => s.justify_end(),
        }
    }
}

pub struct DataGridModel {
    pub list: VirtualListState,
    pub scroll_y: LogicalPx,
    pub viewport_height: LogicalPx,
    pub selected_row: Option<usize>,
}

impl DataGridModel {
    pub fn uniform(row_count: usize, row_height: LogicalPx, viewport_height: LogicalPx) -> Self {
        Self {
            list: VirtualListState::uniform(row_count, row_height, 2),
            scroll_y: LogicalPx::ZERO,
            viewport_height,
            selected_row: None,
        }
    }
    pub fn scroll_to(&mut self, y: LogicalPx) {
        let v = if y.0.is_finite() { y.0 } else { 0.0 };
        let max_y = (self.list.total_height().0 - self.viewport_height.0).max(0.0);
        self.scroll_y = px(clamp_f32(v, 0.0, max_y));
    }
    pub fn visible_range(&self) -> Range<usize> {
        self.list
            .compute_visible_range(self.scroll_y, self.viewport_height)
    }
}

widget_struct! {
    pub struct DataGrid {
        sticky_header: bool = true,
        on_row_click: Option<RowClickCallback> = None,
        on_scroll: Option<GridScrollCallback> = None,
        on_scroll_to: Option<GridScrollCallback> = None,
    }
    new(columns: Vec<GridColumn> => columns: Vec<GridColumn> = columns)
    setters {
        val on_row_click: Option<RowClickCallback>;
        val on_scroll: Option<GridScrollCallback>;
        val on_scroll_to: Option<GridScrollCallback>;
    }
}

fn pooled_grid_row_layout(top_px: f32, row_h: LogicalPx) -> LayoutStyle {
    let mut lay = row_bar(row_h, px(8.0), 6.0).absolute().overflow_hidden();
    lay.taffy.inset.left = LengthPercentageAuto::length(0.0);
    lay.taffy.inset.right = LengthPercentageAuto::length(0.0);
    lay.taffy.inset.top = LengthPercentageAuto::length(top_px);
    lay
}

fn span_host_layout(centered: bool) -> LayoutStyle {
    let base = ls()
        .row()
        .absolute()
        .inset_all(px(0.0))
        .padding(LogicalEdges::xy(px(8.0), px(0.0)))
        .align_center()
        .overflow_hidden();
    if centered {
        base.justify_center()
    } else {
        base
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SlotMode {
    Cells,
    SpanHeader,
    SpanNotice,
}

struct DataGridSlot {
    row: NodeId,
    cells: Vec<NodeId>,
    span_host: Option<(NodeId, NodeId)>,
    click_state: Option<(Rc<Cell<Option<usize>>>, Rc<Cell<bool>>)>,
    visible: bool,
    fresh: bool,
    mode: SlotMode,
    selected: bool,
    row_h: f32,
    last_y: f32,
}

struct DataGridPoolState {
    pool: KeyedSlotPool<usize>,
    slots: Vec<DataGridSlot>,
}

impl DataGridPoolState {
    fn new() -> Self {
        Self {
            pool: KeyedSlotPool::with_capacity(0),
            slots: Vec::new(),
        }
    }

    fn hide_slot(window: &mut Window, slot: &mut DataGridSlot) {
        if !slot.visible {
            return;
        }
        let _ = window.set_visual_style(slot.row, VisualStyle::default().with_opacity(0.0));
        window.set_pointer_transparent(slot.row, true);
        window.set_a11y_hidden(slot.row, true);
        window.set_focus_policy(slot.row, FocusPolicy::None);
        if let Some((bound_row_idx, clickable)) = &slot.click_state {
            bound_row_idx.set(None);
            clickable.set(false);
        }
        slot.visible = false;
        slot.fresh = false;
    }

    fn ensure_slots(
        &mut self,
        ctx: &mut UiContext<'_>,
        rows_slot: NodeId,
        col_lays: &[Rc<LayoutStyle>],
        on_row_click: &Option<RowClickCallback>,
        flat_vis: &Arc<VisualStyle>,
        needed: usize,
        row_h: f32,
    ) {
        self.pool.ensure_capacity(needed);
        if self.slots.len() >= needed {
            return;
        }
        let def_vis = VisualStyle::default_arc();
        self.slots.reserve(needed - self.slots.len());
        while self.slots.len() < needed {
            let base_top = self.slots.len() as f32 * row_h;
            let row = ctx.mount_box_rc(
                rows_slot,
                Rc::new(pooled_grid_row_layout(base_top, px(row_h))),
                Arc::clone(flat_vis),
            );
            attach_row_motion(ctx, row, Color::TRANSPARENT, false);
            let click_state = on_row_click.as_ref().map(|click_cb| {
                let bound_row_idx = Rc::new(Cell::new(None));
                let clickable = Rc::new(Cell::new(false));
                let cb = Rc::clone(click_cb);
                let idx_cell = Rc::clone(&bound_row_idx);
                let clk_cell = Rc::clone(&clickable);
                wire_click_handler(ctx, row, false, move || {
                    if clk_cell.get()
                        && let Some(row_idx) = idx_cell.get()
                    {
                        (cb.borrow_mut())(row_idx);
                    }
                });
                (bound_row_idx, clickable)
            });
            let mut cells = Vec::with_capacity(col_lays.len());
            for lay in col_lays {
                let cell = ctx.mount_box_rc(row, Rc::clone(lay), Arc::clone(&def_vis));
                cells.push(cell);
            }
            self.slots.push(DataGridSlot {
                row,
                cells,
                span_host: None,
                click_state,
                visible: true,
                fresh: true,
                mode: SlotMode::Cells,
                selected: false,
                row_h,
                last_y: 0.0,
            });
        }
    }
}

#[derive(Clone)]
pub struct DataGridHandle {
    root: NodeId,
    body_host: NodeId,
    rows_slot: NodeId,
    scrollbar: OverlayScrollbarHandle,
    columns: Vec<GridColumn>,
    col_lays: Vec<Rc<LayoutStyle>>,
    on_row_click: Option<RowClickCallback>,
    state: Rc<RefCell<DataGridPoolState>>,
}

impl DataGridHandle {
    pub fn root(&self) -> NodeId {
        self.root
    }

    pub fn body_host(&self) -> NodeId {
        self.body_host
    }

    pub fn scrollbar(&self) -> &OverlayScrollbarHandle {
        &self.scrollbar
    }

    pub fn invalidate_rows(&self) {
        self.state.borrow_mut().pool.clear();
    }

    pub fn sync_rows<
        K: FnMut(usize) -> DataGridRowKind,
        F: FnMut(&mut UiContext<'_>, NodeId, usize, usize, &GridColumn),
    >(
        &self,
        ctx: &mut UiContext<'_>,
        model: &DataGridModel,
        mut row_kind: K,
        mut render_cell: F,
    ) -> (Range<usize>, Vec<NodeId>) {
        self.sync_rows_dyn(ctx, model, &mut row_kind, &mut render_cell)
    }

    fn sync_rows_dyn(
        &self,
        ctx: &mut UiContext<'_>,
        model: &DataGridModel,
        row_kind: &mut dyn FnMut(usize) -> DataGridRowKind,
        render_cell: &mut dyn FnMut(&mut UiContext<'_>, NodeId, usize, usize, &GridColumn),
    ) -> (Range<usize>, Vec<NodeId>) {
        let range = model.visible_range();
        let row_h = model.list.item_height.0.max(1.0);
        let scroll_y = if model.scroll_y.0.is_finite() {
            model.scroll_y.0.max(0.0)
        } else {
            0.0
        };
        let p = ctx.theme.palette;
        let flat_vis = ctx.theme.surface_visual(SurfaceRole::FlatRow);
        let flat_vis_arc = Arc::new(flat_vis.clone());
        let sel_vis = flat_vis
            .clone()
            .with_background(p.accent_soft)
            .with_radius(ctx.theme.radius.base);
        let hdr_vis = VisualStyle::default().with_background(p.section_card);
        let has_click = self.on_row_click.is_some();
        let a11y_active = ctx.window.is_a11y_active();

        let mut st = self.state.borrow_mut();
        let mut mounted = Vec::with_capacity(range.len());
        if range.is_empty() {
            st.pool.clear();
            for slot in &mut st.slots {
                DataGridPoolState::hide_slot(ctx.window, slot);
            }
        } else {
            st.ensure_slots(
                ctx,
                self.rows_slot,
                &self.col_lays,
                &self.on_row_click,
                &flat_vis_arc,
                range.len(),
                row_h,
            );
            st.pool.reconcile(range.clone());
            let st_ref = &mut *st;
            for &vac in st_ref.pool.vacated() {
                DataGridPoolState::hide_slot(ctx.window, &mut st_ref.slots[vac]);
            }
            for &binding in st_ref.pool.bindings() {
                let slot = &mut st_ref.slots[binding.slot];
                let row_idx = binding.key;
                let base_top = binding.slot as f32 * row_h;
                if (slot.row_h - row_h).abs() > 0.01 {
                    ctx.set_layout_style(slot.row, pooled_grid_row_layout(base_top, px(row_h)));
                    slot.row_h = row_h;
                }
                let y = row_idx as f32 * row_h - scroll_y - base_top;
                if !slot.visible || (slot.last_y - y).abs() > 0.01 {
                    ctx.window
                        .set_motion_scalar(slot.row, PropertyKind::TranslateY, y);
                    slot.last_y = y;
                }
                let was_visible = slot.visible;
                let was_fresh = slot.fresh;
                slot.fresh = false;
                if !was_visible {
                    ctx.window.set_pointer_transparent(slot.row, false);
                    ctx.window.set_a11y_hidden(slot.row, false);
                    slot.visible = true;
                }
                if let Some((bound_row_idx, _)) = &slot.click_state {
                    bound_row_idx.set(Some(row_idx));
                }

                if binding.reused {
                    if slot.mode == SlotMode::Cells {
                        let is_sel = model.selected_row == Some(row_idx);
                        if !was_visible || slot.selected != is_sel {
                            ctx.set_visual_style(
                                slot.row,
                                if is_sel {
                                    sel_vis.clone()
                                } else {
                                    flat_vis.clone()
                                },
                            );
                            attach_row_motion(
                                ctx,
                                slot.row,
                                if is_sel {
                                    p.accent_soft
                                } else {
                                    Color::TRANSPARENT
                                },
                                false,
                            );
                            slot.selected = is_sel;
                        }
                    }
                    mounted.push(slot.row);
                    continue;
                }

                match row_kind(row_idx) {
                    DataGridRowKind::Cells => {
                        let prev_mode = slot.mode;
                        let is_sel = model.selected_row == Some(row_idx);
                        slot.mode = SlotMode::Cells;
                        if let Some((_, clickable)) = &slot.click_state {
                            clickable.set(has_click);
                        }
                        if prev_mode != SlotMode::Cells {
                            for &cell in &slot.cells {
                                ctx.set_visual_style(cell, VisualStyle::default());
                            }
                            if let Some((span_host, _)) = slot.span_host {
                                ctx.set_visual_style(
                                    span_host,
                                    VisualStyle::default().with_opacity(0.0),
                                );
                            }
                        }
                        if !was_visible || prev_mode != SlotMode::Cells || slot.selected != is_sel {
                            ctx.set_visual_style(
                                slot.row,
                                if is_sel {
                                    sel_vis.clone()
                                } else {
                                    flat_vis.clone()
                                },
                            );
                            attach_row_motion(
                                ctx,
                                slot.row,
                                if is_sel {
                                    p.accent_soft
                                } else {
                                    Color::TRANSPARENT
                                },
                                false,
                            );
                            slot.selected = is_sel;
                        }
                        if has_click {
                            ctx.set_cursor(slot.row, Cursor::Pointer);
                            ctx.set_focusable(slot.row, FocusPolicy::TabStop);
                        }
                        if a11y_active {
                            ctx.set_a11y(
                                slot.row,
                                accesskit::Role::Row,
                                format_smolstr!("row {row_idx}"),
                                None,
                            );
                        }
                        for (ci, (col, &cell)) in self.columns.iter().zip(&slot.cells).enumerate() {
                            if !was_fresh {
                                ctx.window.clear_children(cell);
                            }
                            render_cell(ctx, cell, row_idx, ci, col);
                        }
                    }
                    DataGridRowKind::SpanHeader(title) => {
                        apply_span_slot(
                            ctx,
                            slot,
                            SlotMode::SpanHeader,
                            title,
                            hdr_vis.clone(),
                            accesskit::Role::RowHeader,
                            TextRole::ControlLabel,
                            p.text_secondary,
                            false,
                        );
                    }
                    DataGridRowKind::SpanNotice(title) => {
                        apply_span_slot(
                            ctx,
                            slot,
                            SlotMode::SpanNotice,
                            title,
                            flat_vis.clone(),
                            accesskit::Role::Row,
                            TextRole::Meta,
                            p.text_muted,
                            true,
                        );
                    }
                }
                mounted.push(slot.row);
            }
        }
        drop(st);
        self.scrollbar.sync(
            ctx.window,
            model.viewport_height.0,
            model.list.total_height().0,
            scroll_y,
        );
        (range, mounted)
    }

    pub fn sync_theme(&self, window: &mut Window, theme: &Theme) {
        self.scrollbar.sync_theme(window, theme);
        let p = theme.palette;
        let flat_vis = theme.surface_visual(SurfaceRole::FlatRow);
        let sel_vis = theme
            .surface_visual(SurfaceRole::FlatRow)
            .with_background(p.accent_soft)
            .with_radius(theme.radius.base);
        let hdr_vis = VisualStyle::default().with_background(p.section_card);
        let st = self.state.borrow();
        for slot in &st.slots {
            if !slot.visible || !window.is_alive(slot.row) {
                continue;
            }
            let vis = match slot.mode {
                SlotMode::Cells => {
                    if slot.selected {
                        sel_vis.clone()
                    } else {
                        flat_vis.clone()
                    }
                }
                SlotMode::SpanHeader => hdr_vis.clone(),
                SlotMode::SpanNotice => flat_vis.clone(),
            };
            let _ = window.set_visual_style(slot.row, vis);
        }
    }
}

fn apply_span_slot(
    ctx: &mut UiContext<'_>,
    slot: &mut DataGridSlot,
    next_mode: SlotMode,
    title: SmolStr,
    row_vis: VisualStyle,
    role: accesskit::Role,
    text_role: TextRole,
    text_color: Color,
    centered: bool,
) {
    let prev_mode = slot.mode;
    slot.mode = next_mode;
    slot.selected = false;
    if let Some((_, clickable)) = &slot.click_state {
        clickable.set(false);
    }
    if prev_mode == SlotMode::Cells {
        for &cell in &slot.cells {
            ctx.set_visual_style(cell, VisualStyle::default().with_opacity(0.0));
        }
    }
    ctx.set_visual_style(slot.row, row_vis);
    ctx.window
        .set_state_style(slot.row, NodeStateStyle::default());
    ctx.set_cursor(slot.row, Cursor::Default);
    ctx.set_focusable(slot.row, FocusPolicy::None);
    ctx.set_a11y(slot.row, role, title.clone(), None);
    let ts = ctx.theme.text_style(text_role, text_color);
    match slot.span_host {
        Some((span_host, span_text)) => {
            if prev_mode != next_mode {
                ctx.set_layout_style(span_host, span_host_layout(centered));
            }
            ctx.set_visual_style(span_host, VisualStyle::default());
            ctx.window
                .set_text_content_paint_only(span_text, TextContent::styled(title, ts));
        }
        None => {
            let span_host = ctx.mount_box_plain(slot.row, span_host_layout(centered));
            ctx.set_pointer_transparent(span_host);
            let span_text = ctx.text_plain(span_host, title, ts);
            ctx.set_pointer_transparent(span_text);
            slot.span_host = Some((span_host, span_text));
        }
    }
}

impl DataGrid {
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> DataGridHandle {
        let root = ctx.mount_box_plain(parent, fill_col());
        ctx.set_a11y(root, accesskit::Role::Grid, "data grid", None);
        if let Some(cb) = self.on_scroll.as_ref().map(Rc::clone) {
            wire_scroll_bubble(ctx, root, cb);
        }
        let p = ctx.theme.palette;
        if self.sticky_header {
            let hdr = ctx.mount_box_plain(root, row_bar(px(24.0), px(8.0), 6.0).flex_shrink(0.0));
            let cvis = Arc::new(VisualStyle::default().with_radius(ctx.theme.radius.base));
            for col in &self.columns {
                let lay = col.apply_sizing(
                    row_c(3.0)
                        .height(px(20.0))
                        .padding(LogicalEdges::xy(px(3.0), px(0.0)))
                        .min_width(px(0.0)),
                );
                let cell = ctx.mount_box_rc(hdr, Rc::new(lay), Arc::clone(&cvis));
                let mut ts = ctx.theme.text_style(TextRole::Meta, p.text_muted);
                ts.align = match col.align {
                    ColumnAlign::Left => TextAlign::Start,
                    ColumnAlign::Center => TextAlign::Center,
                    ColumnAlign::Right => TextAlign::End,
                };
                ctx.text_plain(cell, col.label.clone(), ts);
            }
            Separator::horizontal().mount(ctx, root);
        }
        let body_host =
            ctx.mount_box_plain(root, fill_col().flex_grow(1.0).relative().overflow_hidden());
        let rows_slot = ctx.mount_box_plain(body_host, fill_col().relative().overflow_hidden());
        ctx.set_pointer_transparent(rows_slot);
        let on_scroll_to = self.on_scroll_to.as_ref().map(Rc::clone);
        let scrollbar = OverlayScrollbar::vertical().mount(ctx, body_host, move |next_off| {
            if let Some(cb) = &on_scroll_to {
                (cb.borrow_mut())(next_off);
            }
        });
        let col_lays = self
            .columns
            .iter()
            .map(|c| Rc::new(c.apply_sizing(row_c(0.0).min_width(px(0.0)).overflow_hidden())))
            .collect();
        DataGridHandle {
            root,
            body_host,
            rows_slot,
            scrollbar,
            columns: self.columns.clone(),
            col_lays,
            on_row_click: self.on_row_click.as_ref().map(Rc::clone),
            state: Rc::new(RefCell::new(DataGridPoolState::new())),
        }
    }
}

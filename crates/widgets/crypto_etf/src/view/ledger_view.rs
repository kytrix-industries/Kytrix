use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use smol_str::SmolStr;
use ui::{
    animation::PropertyKind,
    app::Window,
    color::Color,
    controls::scrollbar::{OverlayScrollbar, OverlayScrollbarHandle},
    event::{KeyCode, Modifiers},
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::{context::UiContext, interactive::attach_row_motion},
    math::{LogicalEdges, clamp_f32, px},
    runtime::types::Dispatcher,
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextOverflow, TextStyle, TextWrap},
    theme::{SurfaceRole, TextRole, Theme},
    tree::{FocusPolicy, NodeId},
};
use widget::services::LanguageState;

use crate::{
    analytics::{EtfProjection, LedgerSummaryStats},
    model::{EtfAssetMatrix, MAX_ETF_TICKERS, format_signed_money},
    scene::{flow_value_color, format_bar_period_label},
    view::shell::ViewAction,
};

pub const INITIAL_LEDGER_ROW_POOL: usize = 44;
pub const MAX_LEDGER_ROW_POOL: usize = 256;
pub const INITIAL_LEDGER_COL_POOL: usize = 20;
pub const MAX_LEDGER_COL_POOL: usize = MAX_ETF_TICKERS;
pub const LEDGER_ROW_HEIGHT_PX: f32 = 24.0;
pub const LEDGER_DATE_WIDTH_PX: f32 = 96.0;
pub const LEDGER_TOTAL_WIDTH_PX: f32 = 88.0;
pub const LEDGER_COL_WIDTH_PX: f32 = 78.0;
pub const LEDGER_FROZEN_WIDTH_PX: f32 = LEDGER_DATE_WIDTH_PX + LEDGER_TOTAL_WIDTH_PX + 1.0;
pub const LEDGER_SUMMARY_COLLAPSE_H_PX: f32 = 320.0;

#[derive(Clone, Copy)]
struct LedgerCellDom {
    box_node: NodeId,
    text_node: NodeId,
}

struct LedgerCellState {
    dom: LedgerCellDom,
    active: bool,
    last_text: SmolStr,
    last_fg: Option<Color>,
    last_bg: Option<Color>,
}

struct LedgerRowDom {
    root: NodeId,
    date_text: NodeId,
    total_box: NodeId,
    total_text: NodeId,
    col_divider: NodeId,
    cols_inner: NodeId,
    cells: Vec<LedgerCellState>,
    bound_bar: Rc<Cell<Option<usize>>>,
    active: bool,
    last_date: SmolStr,
    last_total_text: SmolStr,
    last_total_fg: Option<Color>,
    last_total_bg: Option<Color>,
}

pub struct LedgerHeaderSyncArgs<'a> {
    pub matrix: &'a EtfAssetMatrix,
    pub proj: &'a EtfProjection,
    pub summary: &'a LedgerSummaryStats,
    pub pane_w: f32,
    pub pane_h: f32,
    pub data_epoch: u64,
}

pub struct LedgerRowsSyncArgs<'a> {
    pub matrix: &'a EtfAssetMatrix,
    pub proj: &'a EtfProjection,
    pub summary: &'a LedgerSummaryStats,
    pub pane_w: f32,
    pub pane_h: f32,
    pub data_epoch: u64,
}

pub struct LedgerView {
    root: NodeId,
    header_date_text: NodeId,
    header_total_text: NodeId,
    header_col_divider: NodeId,
    header_cols_inner: NodeId,
    header_cells: Vec<LedgerCellState>,
    header_divider: NodeId,

    summary_rows: Vec<LedgerRowDom>,
    summary_divider: NodeId,

    rows_viewport: NodeId,
    rows_inner: NodeId,
    rows: Vec<LedgerRowDom>,
    v_scrollbar: OverlayScrollbarHandle,
    h_scrollbar: OverlayScrollbarHandle,

    scroll_x: f32,
    scroll_y: f32,
    total_bars: usize,
    col_capacity: usize,
    visible_tickers: Vec<usize>,
    last_visible_mask: Option<u64>,
    last_visible_ticker_count: usize,
    last_summary_collapsed: Option<bool>,
    last_header_col_start: Option<usize>,
    last_header_vis_cols: usize,
    last_header_epoch: u64,
    last_rows_row_start: Option<usize>,
    last_rows_col_start: Option<usize>,
    last_rows_vis_count: usize,
    last_rows_vis_cols: usize,
    last_rows_total_bars: usize,
    last_rows_epoch: u64,
    last_rows_sub_x: f32,
    actions: Rc<RefCell<Vec<ViewAction>>>,
}

impl LedgerView {
    pub fn mount(
        parent: NodeId,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        actions: &Rc<RefCell<Vec<ViewAction>>>,
        dispatcher: Dispatcher,
    ) -> Self {
        let theme = ctx.theme.clone();
        let p = theme.palette;

        let root = ctx.mount_box(
            parent,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );

        let header_row = ctx.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(LEDGER_ROW_HEIGHT_PX))
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                .align_center()
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let hdr_start_ts = header_text_style(&theme, p.text_muted, TextAlign::Start);
        let hdr_end_ts = header_text_style(&theme, p.text_muted, TextAlign::End);
        let header_date_text = ctx.mount_text_styled(
            header_row,
            lang.text("widget.crypto_etf.date"),
            hdr_start_ts,
            LayoutStyle::default()
                .width(px(LEDGER_DATE_WIDTH_PX))
                .flex_shrink(0.0),
        );
        let header_total_text = ctx.mount_text_styled(
            header_row,
            lang.text("widget.crypto_etf.col_total"),
            hdr_end_ts.clone(),
            LayoutStyle::default()
                .width(px(LEDGER_TOTAL_WIDTH_PX))
                .padding(LogicalEdges::xy(px(6.0), px(0.0)))
                .flex_shrink(0.0),
        );
        let header_col_divider = ctx.mount_box(
            header_row,
            LayoutStyle::default()
                .width(px(1.0))
                .height_percent(1.0)
                .flex_shrink(0.0),
            VisualStyle::default().with_background(p.divider),
        );
        let header_right_clip = ctx.mount_box(
            header_row,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .height_percent(1.0)
                .min_width(px(0.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let header_cols_inner = ctx.mount_box(
            header_right_clip,
            LayoutStyle::default()
                .row()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .height_percent(1.0),
            VisualStyle::default(),
        );
        let header_cells: Vec<LedgerCellState> = (0..INITIAL_LEDGER_COL_POOL)
            .map(|_| {
                let box_node = ctx.mount_box(
                    header_cols_inner,
                    LayoutStyle::default().display_none(),
                    VisualStyle::default(),
                );
                let text_node = ctx.mount_text_styled(
                    box_node,
                    "",
                    hdr_end_ts.clone(),
                    LayoutStyle::default().width_percent(1.0),
                );
                LedgerCellState {
                    dom: LedgerCellDom {
                        box_node,
                        text_node,
                    },
                    active: false,
                    last_text: SmolStr::new_static(""),
                    last_fg: None,
                    last_bg: None,
                }
            })
            .collect();

        let header_divider = ctx.mount_box(
            root,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(p.divider),
        );

        let summary_box = ctx.mount_box(
            root,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_shrink(0.0)
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let summary_rows: Vec<LedgerRowDom> = (0..4)
            .map(|_| mount_ledger_row(ctx, summary_box, false, INITIAL_LEDGER_COL_POOL, actions))
            .collect();

        let summary_divider = ctx.mount_box(
            root,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(p.divider),
        );

        let rows_viewport = ctx.mount_box(
            root,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.set_a11y(
            rows_viewport,
            accesskit::Role::Table,
            lang.text("widget.crypto_etf.view_ledger"),
            None,
        );

        let q_vp = Rc::clone(actions);
        let d_vp = dispatcher;
        let mut prev_vp = (0.0f32, 0.0f32);
        ctx.window.on_layout_change(rows_viewport, move |geom, _| {
            let w = geom.world_rect.size.width.value();
            let h = geom.world_rect.size.height.value();
            if w > 1.0 && h > 1.0 {
                let (pw, ph) = prev_vp;
                if (w - pw).abs() > 0.5 || (h - ph).abs() > 0.5 {
                    prev_vp = (w, h);
                    q_vp.borrow_mut().push(ViewAction::LedgerViewportResized {
                        width: w,
                        height: h,
                    });
                    d_vp.post(|| {});
                }
            }
        });

        let rows_inner = ctx.mount_box(
            rows_viewport,
            LayoutStyle::default()
                .column()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .width_percent(1.0),
            VisualStyle::default(),
        );
        let rows: Vec<LedgerRowDom> = (0..INITIAL_LEDGER_ROW_POOL)
            .map(|_| mount_ledger_row(ctx, rows_inner, true, INITIAL_LEDGER_COL_POOL, actions))
            .collect();

        let q_v = Rc::clone(actions);
        let v_scrollbar = OverlayScrollbar::vertical().corner_clearance(6.0).mount(
            ctx,
            rows_viewport,
            move |next_y| {
                q_v.borrow_mut().push(ViewAction::LedgerScrollYTo(next_y));
            },
        );
        let q_h = Rc::clone(actions);
        let h_scrollbar = OverlayScrollbar::horizontal().corner_clearance(6.0).mount(
            ctx,
            rows_viewport,
            move |next_x| {
                q_h.borrow_mut().push(ViewAction::LedgerScrollXTo(next_x));
            },
        );

        wire_ledger_wheel(ctx, rows_viewport, Rc::clone(actions));

        Self {
            root,
            header_date_text,
            header_total_text,
            header_col_divider,
            header_cols_inner,
            header_cells,
            header_divider,
            summary_rows,
            summary_divider,
            rows_viewport,
            rows_inner,
            rows,
            v_scrollbar,
            h_scrollbar,
            scroll_x: 0.0,
            scroll_y: 0.0,
            total_bars: 0,
            col_capacity: INITIAL_LEDGER_COL_POOL,
            visible_tickers: Vec::with_capacity(64),
            last_visible_mask: None,
            last_visible_ticker_count: 0,
            last_summary_collapsed: None,
            last_header_col_start: None,
            last_header_vis_cols: 0,
            last_header_epoch: 0,
            last_rows_row_start: None,
            last_rows_col_start: None,
            last_rows_vis_count: 0,
            last_rows_vis_cols: 0,
            last_rows_total_bars: 0,
            last_rows_epoch: 0,
            last_rows_sub_x: f32::NAN,
            actions: Rc::clone(actions),
        }
    }

    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn rows_viewport(&self) -> NodeId {
        self.rows_viewport
    }

    pub fn scroll_x(&self) -> f32 {
        self.scroll_x
    }

    pub fn scroll_y(&self) -> f32 {
        self.scroll_y
    }

    pub fn measure_viewport_size(&self, window: &Window) -> Option<(f32, f32)> {
        let geom = window.node_geometry(self.rows_viewport)?;
        let w = geom.world_rect.size.width.value();
        let h = geom.world_rect.size.height.value();
        (w > 1.0 && h > 1.0).then_some((w, h))
    }

    pub fn set_visible(&self, window: &mut Window, visible: bool) {
        let layout = if visible {
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden()
        } else {
            LayoutStyle::default().display_none()
        };
        let _ = window.set_layout_style(self.root, layout);
    }

    pub fn reset_scroll(&mut self) {
        self.scroll_x = 0.0;
        self.scroll_y = 0.0;
    }

    pub fn scroll_by(
        &mut self,
        window: &mut Window,
        delta_x: f32,
        delta_y: f32,
        shift: bool,
        pane_size: (f32, f32),
    ) -> (bool, bool) {
        let (dx, dy) = if shift && delta_y != 0.0 && delta_x == 0.0 {
            (delta_y, 0.0)
        } else {
            (delta_x, delta_y)
        };
        let (vp_w, vp_h) = self.right_viewport_size(window, pane_size);
        let max_x = ((self.visible_tickers.len() as f32) * LEDGER_COL_WIDTH_PX - vp_w).max(0.0);
        let max_y = ((self.total_bars as f32) * LEDGER_ROW_HEIGHT_PX - vp_h).max(0.0);

        let mut x_changed = false;
        let mut y_changed = false;
        if dx.is_finite() && dx != 0.0 {
            let next_x = clamp_f32(self.scroll_x + dx, 0.0, max_x);
            if (next_x - self.scroll_x).abs() > 0.25 {
                self.scroll_x = next_x;
                x_changed = true;
            }
        }
        if dy.is_finite() && dy != 0.0 {
            let next_y = clamp_f32(self.scroll_y + dy, 0.0, max_y);
            if (next_y - self.scroll_y).abs() > 0.25 {
                self.scroll_y = next_y;
                y_changed = true;
            }
        }
        (x_changed, y_changed)
    }

    pub fn set_scroll_x(
        &mut self,
        window: &mut Window,
        next_x: f32,
        pane_size: (f32, f32),
    ) -> bool {
        let (vp_w, _) = self.right_viewport_size(window, pane_size);
        let max_x = ((self.visible_tickers.len() as f32) * LEDGER_COL_WIDTH_PX - vp_w).max(0.0);
        let clamped = if next_x.is_finite() {
            clamp_f32(next_x, 0.0, max_x)
        } else {
            0.0
        };
        if (clamped - self.scroll_x).abs() > 0.25 {
            self.scroll_x = clamped;
            true
        } else {
            false
        }
    }

    pub fn set_scroll_y(
        &mut self,
        window: &mut Window,
        next_y: f32,
        pane_size: (f32, f32),
    ) -> bool {
        let (_, vp_h) = self.right_viewport_size(window, pane_size);
        let max_y = ((self.total_bars as f32) * LEDGER_ROW_HEIGHT_PX - vp_h).max(0.0);
        let clamped = if next_y.is_finite() {
            clamp_f32(next_y, 0.0, max_y)
        } else {
            0.0
        };
        if (clamped - self.scroll_y).abs() > 0.25 {
            self.scroll_y = clamped;
            true
        } else {
            false
        }
    }

    pub fn apply_theme_or_locale(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        locale_changed: bool,
    ) {
        let p = theme.palette;
        let div_vis = VisualStyle::default().with_background(p.divider);
        let _ = window.set_visual_style(self.header_col_divider, div_vis.clone());
        let _ = window.set_visual_style(self.header_divider, div_vis.clone());
        let _ = window.set_visual_style(self.summary_divider, div_vis.clone());

        window.set_text_color(self.header_date_text, p.text_muted);
        window.set_text_color(self.header_total_text, p.text_muted);
        for cell in &mut self.header_cells {
            cell.last_fg = None;
            cell.last_bg = None;
            window.set_text_color(cell.dom.text_node, p.text_muted);
        }

        for row in self.summary_rows.iter_mut().chain(self.rows.iter_mut()) {
            let _ = window.set_visual_style(row.col_divider, div_vis.clone());
            row.last_total_fg = None;
            row.last_total_bg = None;
            window.set_text_color(row.date_text, p.text_secondary);
            for cell in &mut row.cells {
                cell.last_fg = None;
                cell.last_bg = None;
            }
        }
        self.last_header_epoch = 0;
        self.last_rows_epoch = 0;

        self.v_scrollbar.sync_theme(window, theme);
        self.h_scrollbar.sync_theme(window, theme);

        if locale_changed {
            window.set_text(self.header_date_text, lang.text("widget.crypto_etf.date"));
            window.set_text(
                self.header_total_text,
                lang.text("widget.crypto_etf.col_total"),
            );
            window.set_a11y_label(
                self.rows_viewport,
                lang.text("widget.crypto_etf.view_ledger"),
            );
        }
    }

    pub fn sync_header_and_summary(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        args: LedgerHeaderSyncArgs<'_>,
    ) {
        let matrix = args.matrix;
        let proj = args.proj;
        let summary = args.summary;
        let data_epoch = args.data_epoch;

        self.rebuild_visible_tickers(matrix, proj.selected_mask);
        let (vp_w, _) = self.right_viewport_size(ctx.window, (args.pane_w, args.pane_h));
        let total_cols_w = (self.visible_tickers.len() as f32) * LEDGER_COL_WIDTH_PX;
        let max_x = (total_cols_w - vp_w).max(0.0);
        if self.scroll_x > max_x {
            self.scroll_x = max_x;
        }
        self.h_scrollbar
            .sync(ctx.window, vp_w, total_cols_w, self.scroll_x);

        let col_start = (self.scroll_x / LEDGER_COL_WIDTH_PX).floor().max(0.0) as usize;
        let sub_x = -(self.scroll_x % LEDGER_COL_WIDTH_PX);
        ctx.window
            .set_motion_scalar(self.header_cols_inner, PropertyKind::TranslateX, sub_x);

        let vis_col_count = ((vp_w / LEDGER_COL_WIDTH_PX).ceil().max(1.0) as usize + 2)
            .min(self.visible_tickers.len().max(1))
            .min(MAX_LEDGER_COL_POOL);
        self.ensure_capacity(ctx, 0, vis_col_count);

        let collapsed = args.pane_h < LEDGER_SUMMARY_COLLAPSE_H_PX;
        if self.last_header_col_start == Some(col_start)
            && self.last_header_vis_cols == vis_col_count
            && self.last_header_epoch == data_epoch
            && self.last_summary_collapsed == Some(collapsed)
        {
            for row_dom in self.summary_rows.iter() {
                if row_dom.active {
                    ctx.window.set_motion_scalar(
                        row_dom.cols_inner,
                        PropertyKind::TranslateX,
                        sub_x,
                    );
                }
            }
            return;
        }
        self.last_header_col_start = Some(col_start);
        self.last_header_vis_cols = vis_col_count;
        self.last_header_epoch = data_epoch;
        self.last_summary_collapsed = Some(collapsed);

        let active_cols = vis_col_count.min(self.visible_tickers.len().saturating_sub(col_start));
        for slot in 0..self.col_capacity {
            let cell = &mut self.header_cells[slot];
            if slot < active_cols {
                let ti = self.visible_tickers[col_start + slot];
                if !cell.active {
                    cell.active = true;
                    let _ = ctx
                        .window
                        .set_layout_style(cell.dom.box_node, ledger_cell_layout());
                }
                let ticker = &matrix.tickers[ti];
                if cell.last_text != *ticker {
                    cell.last_text = ticker.clone();
                    ctx.window
                        .set_text_paint_only(cell.dom.text_node, ticker.clone());
                }
            } else if cell.active {
                cell.active = false;
                cell.last_text = SmolStr::new_static("");
                let _ = ctx
                    .window
                    .set_layout_style(cell.dom.box_node, LayoutStyle::default().display_none());
            }
        }

        let labels = [
            lang.text("widget.crypto_etf.summary_total"),
            lang.text("widget.crypto_etf.summary_avg"),
            lang.text("widget.crypto_etf.summary_max"),
            lang.text("widget.crypto_etf.summary_min"),
        ];

        let theme = ctx.theme.clone();
        for (row_idx, row_dom) in self.summary_rows.iter_mut().enumerate() {
            if collapsed && row_idx > 0 {
                if row_dom.active {
                    row_dom.active = false;
                    let _ = ctx
                        .window
                        .set_layout_style(row_dom.root, LayoutStyle::default().display_none());
                }
                continue;
            }
            if !row_dom.active {
                row_dom.active = true;
                let _ = ctx
                    .window
                    .set_layout_style(row_dom.root, ledger_row_layout());
            }
            let lbl = &labels[row_idx];
            if row_dom.last_date != *lbl {
                row_dom.last_date = lbl.clone();
                ctx.window
                    .set_text_paint_only(row_dom.date_text, lbl.clone());
            }
            ctx.window
                .set_motion_scalar(row_dom.cols_inner, PropertyKind::TranslateX, sub_x);

            let total_opt = summary_value(&summary.total_col, row_idx);
            sync_summary_total_cell(ctx.window, &theme, row_dom, total_opt);

            for slot in 0..self.col_capacity {
                let cell = &mut row_dom.cells[slot];
                if slot < active_cols {
                    let ti = self.visible_tickers[col_start + slot];
                    let val_opt = summary
                        .ticker_cols
                        .get(ti)
                        .and_then(|c| summary_value(c, row_idx));
                    sync_cell_value(ctx.window, &theme, cell, val_opt, 0.0);
                } else if cell.active {
                    cell.active = false;
                    cell.last_text = SmolStr::new_static("");
                    let _ = ctx
                        .window
                        .set_layout_style(cell.dom.box_node, LayoutStyle::default().display_none());
                }
            }
        }
    }

    pub fn sync_rows(&mut self, ctx: &mut UiContext<'_>, args: LedgerRowsSyncArgs<'_>) {
        let matrix = args.matrix;
        let proj = args.proj;
        let summary = args.summary;
        let data_epoch = args.data_epoch;

        self.rebuild_visible_tickers(matrix, proj.selected_mask);
        let f = matrix.ticker_count();
        let len = proj.bars.len();
        self.total_bars = len;

        let (vp_w, vp_h) = self.right_viewport_size(ctx.window, (args.pane_w, args.pane_h));
        let total_cols_w = (self.visible_tickers.len() as f32) * LEDGER_COL_WIDTH_PX;
        let max_x = (total_cols_w - vp_w).max(0.0);
        if self.scroll_x > max_x {
            self.scroll_x = max_x;
        }
        let content_h = (len as f32) * LEDGER_ROW_HEIGHT_PX;
        let max_y = (content_h - vp_h).max(0.0);
        if self.scroll_y > max_y {
            self.scroll_y = max_y;
        }

        self.h_scrollbar
            .sync(ctx.window, vp_w, total_cols_w, self.scroll_x);
        self.v_scrollbar
            .sync(ctx.window, vp_h, content_h, self.scroll_y);

        let col_start = (self.scroll_x / LEDGER_COL_WIDTH_PX).floor().max(0.0) as usize;
        let sub_x = -(self.scroll_x % LEDGER_COL_WIDTH_PX);
        let row_start = (self.scroll_y / LEDGER_ROW_HEIGHT_PX).floor().max(0.0) as usize;
        let sub_y = -(self.scroll_y % LEDGER_ROW_HEIGHT_PX);
        ctx.window
            .set_motion_scalar(self.rows_inner, PropertyKind::TranslateY, sub_y);

        let vis_col_count = ((vp_w / LEDGER_COL_WIDTH_PX).ceil().max(1.0) as usize + 2)
            .min(self.visible_tickers.len().max(1))
            .min(MAX_LEDGER_COL_POOL);
        let vis_row_count = ((vp_h / LEDGER_ROW_HEIGHT_PX).ceil().max(1.0) as usize + 2)
            .min(len.max(1))
            .min(MAX_LEDGER_ROW_POOL);
        self.ensure_capacity(ctx, vis_row_count, vis_col_count);

        if self.last_rows_row_start == Some(row_start)
            && self.last_rows_col_start == Some(col_start)
            && self.last_rows_vis_count == vis_row_count
            && self.last_rows_vis_cols == vis_col_count
            && self.last_rows_total_bars == len
            && self.last_rows_epoch == data_epoch
        {
            if self.last_rows_sub_x != sub_x {
                self.last_rows_sub_x = sub_x;
                for row_dom in self.rows.iter().take(vis_row_count) {
                    if row_dom.active {
                        ctx.window.set_motion_scalar(
                            row_dom.cols_inner,
                            PropertyKind::TranslateX,
                            sub_x,
                        );
                    }
                }
            }
            return;
        }

        let sub_x_changed = self.last_rows_sub_x != sub_x;
        self.last_rows_row_start = Some(row_start);
        self.last_rows_col_start = Some(col_start);
        self.last_rows_vis_count = vis_row_count;
        self.last_rows_vis_cols = vis_col_count;
        self.last_rows_total_bars = len;
        self.last_rows_epoch = data_epoch;
        self.last_rows_sub_x = sub_x;

        let theme = ctx.theme.clone();
        let total_max_abs = summary.total_col.max_abs;
        let vis_cols_len = self
            .visible_tickers
            .len()
            .saturating_sub(col_start)
            .min(vis_col_count);

        for (slot_idx, row_dom) in self.rows.iter_mut().enumerate() {
            let rev_idx = row_start + slot_idx;
            if slot_idx >= vis_row_count || rev_idx >= len {
                if row_dom.active {
                    row_dom.active = false;
                    row_dom.bound_bar.set(None);
                    let _ = ctx
                        .window
                        .set_layout_style(row_dom.root, LayoutStyle::default().display_none());
                }
                continue;
            }
            let bar_idx = len - 1 - rev_idx;
            let bar = &proj.bars[bar_idx];
            let was_inactive = !row_dom.active;
            if was_inactive {
                row_dom.active = true;
                let _ = ctx
                    .window
                    .set_layout_style(row_dom.root, ledger_row_layout());
            }
            row_dom.bound_bar.set(Some(bar_idx));
            if sub_x_changed || was_inactive {
                ctx.window
                    .set_motion_scalar(row_dom.cols_inner, PropertyKind::TranslateX, sub_x);
            }

            let date_str = format_bar_period_label(proj.granularity, bar.start_date, bar.end_date);
            if row_dom.last_date != date_str {
                row_dom.last_date = date_str.clone();
                ctx.window.set_text_paint_only(row_dom.date_text, date_str);
            }

            let total_opt = bar.has_any_present.then_some(bar.net_flow);
            sync_data_total_cell(ctx.window, &theme, row_dom, total_opt, total_max_abs);

            for col_slot in 0..self.col_capacity {
                let cell = &mut row_dom.cells[col_slot];
                if col_slot < vis_cols_len {
                    let ti = self.visible_tickers[col_start + col_slot];
                    let val_opt = proj.bar_flow_for_ticker(bar_idx, ti, f);
                    let col_max_abs = summary.ticker_cols.get(ti).map_or(0.0, |c| c.max_abs);
                    sync_cell_value(ctx.window, &theme, cell, val_opt, col_max_abs);
                } else if cell.active {
                    cell.active = false;
                    cell.last_text = SmolStr::new_static("");
                    let _ = ctx
                        .window
                        .set_layout_style(cell.dom.box_node, LayoutStyle::default().display_none());
                }
            }
        }
    }

    fn ensure_capacity(&mut self, ctx: &mut UiContext<'_>, needed_rows: usize, needed_cols: usize) {
        let target_rows = needed_rows.min(MAX_LEDGER_ROW_POOL);
        let target_cols = needed_cols.min(MAX_LEDGER_COL_POOL);
        if target_rows <= self.rows.len() && target_cols <= self.col_capacity {
            return;
        }
        if target_cols > self.col_capacity {
            let theme = ctx.theme.clone();
            let p = theme.palette;
            let hdr_end_ts = header_text_style(&theme, p.text_muted, TextAlign::End);
            let num_end_ts = compact_numeric_style(&theme, p.text_primary, TextAlign::End);
            let add_cols = target_cols - self.col_capacity;
            self.header_cells.reserve(add_cols);
            for _ in 0..add_cols {
                let box_node = ctx.mount_box(
                    self.header_cols_inner,
                    LayoutStyle::default().display_none(),
                    VisualStyle::default(),
                );
                let text_node = ctx.mount_text_styled(
                    box_node,
                    "",
                    hdr_end_ts.clone(),
                    LayoutStyle::default().width_percent(1.0),
                );
                self.header_cells.push(LedgerCellState {
                    dom: LedgerCellDom {
                        box_node,
                        text_node,
                    },
                    active: false,
                    last_text: SmolStr::new_static(""),
                    last_fg: None,
                    last_bg: None,
                });
            }
            for row_dom in self.summary_rows.iter_mut().chain(self.rows.iter_mut()) {
                row_dom.cells.reserve(add_cols);
                for _ in 0..add_cols {
                    row_dom
                        .cells
                        .push(mount_ledger_cell(ctx, row_dom.cols_inner, &num_end_ts));
                }
            }
            self.col_capacity = target_cols;
        }
        if target_rows > self.rows.len() {
            self.rows.reserve(target_rows - self.rows.len());
            let cols = self.col_capacity;
            while self.rows.len() < target_rows {
                self.rows.push(mount_ledger_row(
                    ctx,
                    self.rows_inner,
                    true,
                    cols,
                    &self.actions,
                ));
            }
        }
    }

    fn rebuild_visible_tickers(&mut self, matrix: &EtfAssetMatrix, selected_mask: u64) {
        let f = matrix.ticker_count();
        if self.last_visible_mask == Some(selected_mask) && self.last_visible_ticker_count == f {
            return;
        }
        self.last_visible_mask = Some(selected_mask);
        self.last_visible_ticker_count = f;
        self.visible_tickers.clear();
        for ti in 0..f {
            if (selected_mask & (1u64 << ti)) != 0 {
                self.visible_tickers.push(ti);
            }
        }
    }

    fn right_viewport_size(&self, window: &Window, pane_size: (f32, f32)) -> (f32, f32) {
        if let Some((w, h)) = self.measure_viewport_size(window) {
            let right_w = (w - 16.0 - LEDGER_FROZEN_WIDTH_PX).max(1.0);
            return (right_w, h);
        }
        let (pane_w, pane_h) = pane_size;
        let total_w = if pane_w.is_finite() && pane_w > 1.0 {
            pane_w
        } else {
            window.viewport().width.value()
        };
        let est_pane_h = if pane_h.is_finite() && pane_h > 1.0 {
            pane_h
        } else {
            window.viewport().height.value()
        };
        let kpi_est = if est_pane_h < 260.0 {
            48.0
        } else if total_w < 520.0 {
            118.0
        } else {
            64.0
        };
        let summary_est = if est_pane_h < LEDGER_SUMMARY_COLLAPSE_H_PX {
            LEDGER_ROW_HEIGHT_PX + 1.0
        } else {
            4.0 * LEDGER_ROW_HEIGHT_PX + 1.0
        };
        let est_vp_h = (est_pane_h - 33.0 - kpi_est - (LEDGER_ROW_HEIGHT_PX + 1.0) - summary_est)
            .max(LEDGER_ROW_HEIGHT_PX);
        let right_w = (total_w - 16.0 - LEDGER_FROZEN_WIDTH_PX).max(1.0);
        (right_w, est_vp_h)
    }
}

fn mount_ledger_cell(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    num_end_ts: &TextStyle,
) -> LedgerCellState {
    let box_node = ctx.mount_box(
        parent,
        LayoutStyle::default().display_none(),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(box_node, true);
    let text_node = ctx.mount_text_styled(
        box_node,
        "",
        num_end_ts.clone(),
        LayoutStyle::default().width_percent(1.0),
    );
    ctx.window.set_pointer_transparent(text_node, true);
    LedgerCellState {
        dom: LedgerCellDom {
            box_node,
            text_node,
        },
        active: false,
        last_text: SmolStr::new_static(""),
        last_fg: None,
        last_bg: None,
    }
}

fn mount_ledger_row(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    clickable: bool,
    col_capacity: usize,
    actions: &Rc<RefCell<Vec<ViewAction>>>,
) -> LedgerRowDom {
    let theme = ctx.theme.clone();
    let p = theme.palette;
    let bound_bar: Rc<Cell<Option<usize>>> = Rc::new(Cell::new(None));

    let row = if clickable {
        let n = ctx.mount_surface(
            parent,
            SurfaceRole::FlatRow,
            LayoutStyle::default().display_none(),
        );
        ctx.set_a11y(n, accesskit::Role::Row, SmolStr::new_static(""), None);
        ctx.set_focusable(n, FocusPolicy::TabStop);
        ctx.set_cursor(n, Cursor::Pointer);
        attach_row_motion(ctx, n, Color::TRANSPARENT, false);
        let q = Rc::clone(actions);
        let b = Rc::clone(&bound_bar);
        for phase in [EventPhase::Target, EventPhase::Bubble] {
            let q_cb = Rc::clone(&q);
            let b_cb = Rc::clone(&b);
            ctx.window.on_event(n, phase, move |ev, _| {
                if is_activate(&ev.event) {
                    if let Some(bar_idx) = b_cb.get() {
                        q_cb.borrow_mut().push(ViewAction::JumpToLedgerBar(bar_idx));
                    }
                    Propagation::Stop
                } else {
                    Propagation::Continue
                }
            });
        }
        n
    } else {
        ctx.mount_box(
            parent,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        )
    };

    let mut date_ts = compact_numeric_style(&theme, p.text_secondary, TextAlign::Start);
    date_ts.overflow = TextOverflow::Ellipsis;
    date_ts.max_lines = Some(1);
    let date_text = ctx.mount_text_styled(
        row,
        "",
        date_ts,
        LayoutStyle::default()
            .width(px(LEDGER_DATE_WIDTH_PX))
            .flex_shrink(0.0),
    );
    ctx.window.set_pointer_transparent(date_text, true);

    let total_box = ctx.mount_box(
        row,
        LayoutStyle::default()
            .row()
            .width(px(LEDGER_TOTAL_WIDTH_PX))
            .height_percent(1.0)
            .padding(LogicalEdges::xy(px(6.0), px(0.0)))
            .align_center()
            .flex_shrink(0.0),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(total_box, true);
    let num_end_ts = compact_numeric_style(&theme, p.text_primary, TextAlign::End);
    let total_text = ctx.mount_text_styled(
        total_box,
        "",
        num_end_ts.clone(),
        LayoutStyle::default().width_percent(1.0),
    );
    ctx.window.set_pointer_transparent(total_text, true);

    let col_divider = ctx.mount_box(
        row,
        LayoutStyle::default()
            .width(px(1.0))
            .height_percent(1.0)
            .flex_shrink(0.0),
        VisualStyle::default().with_background(p.divider),
    );
    ctx.window.set_pointer_transparent(col_divider, true);

    let right_clip = ctx.mount_box(
        row,
        LayoutStyle::default()
            .row()
            .flex_grow(1.0)
            .height_percent(1.0)
            .min_width(px(0.0))
            .relative()
            .overflow_hidden(),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(right_clip, true);

    let cols_inner = ctx.mount_box(
        right_clip,
        LayoutStyle::default()
            .row()
            .absolute()
            .inset_xy(px(0.0), px(0.0))
            .height_percent(1.0),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(cols_inner, true);

    let cells: Vec<LedgerCellState> = (0..col_capacity)
        .map(|_| mount_ledger_cell(ctx, cols_inner, &num_end_ts))
        .collect();

    LedgerRowDom {
        root: row,
        date_text,
        total_box,
        total_text,
        col_divider,
        cols_inner,
        cells,
        bound_bar,
        active: false,
        last_date: SmolStr::new_static(""),
        last_total_text: SmolStr::new_static(""),
        last_total_fg: None,
        last_total_bg: None,
    }
}

fn wire_ledger_wheel(
    ctx: &mut UiContext<'_>,
    viewport: NodeId,
    actions: Rc<RefCell<Vec<ViewAction>>>,
) {
    for phase in [EventPhase::Target, EventPhase::Bubble] {
        let q = Rc::clone(&actions);
        ctx.window.on_event(viewport, phase, move |ev, _| {
            if let RoutedEvent::Scroll {
                delta_x,
                delta_y,
                modifiers,
                ..
            } = ev.event
                && (delta_x != 0.0 || delta_y != 0.0)
            {
                q.borrow_mut().push(ViewAction::LedgerScrollDelta {
                    delta_x,
                    delta_y,
                    shift: modifiers.contains(Modifiers::SHIFT),
                });
                return Propagation::Stop;
            }
            Propagation::Continue
        });
    }
}

fn summary_value(col: &crate::analytics::LedgerColumnSummary, row_idx: usize) -> Option<f64> {
    match row_idx {
        0 => (col.count > 0).then_some(col.total),
        1 => col.avg,
        2 => col.max,
        3 => col.min,
        _ => None,
    }
}

fn sync_summary_total_cell(
    window: &mut Window,
    theme: &Theme,
    row_dom: &mut LedgerRowDom,
    val_opt: Option<f64>,
) {
    let (txt, fg) = format_cell_text_color(val_opt, theme);
    if row_dom.last_total_text != txt {
        row_dom.last_total_text = txt.clone();
        window.set_text_paint_only(row_dom.total_text, txt);
    }
    if row_dom.last_total_fg != Some(fg) {
        row_dom.last_total_fg = Some(fg);
        window.set_text_color(row_dom.total_text, fg);
    }
    if row_dom.last_total_bg != Some(Color::TRANSPARENT) {
        row_dom.last_total_bg = Some(Color::TRANSPARENT);
        let _ = window.set_visual_style(row_dom.total_box, VisualStyle::default());
    }
}

fn sync_data_total_cell(
    window: &mut Window,
    theme: &Theme,
    row_dom: &mut LedgerRowDom,
    val_opt: Option<f64>,
    max_abs: f64,
) {
    let (txt, fg) = format_cell_text_color(val_opt, theme);
    let bg = heatmap_bg(val_opt, max_abs, theme);
    if row_dom.last_total_text != txt {
        row_dom.last_total_text = txt.clone();
        window.set_text_paint_only(row_dom.total_text, txt);
    }
    if row_dom.last_total_fg != Some(fg) {
        row_dom.last_total_fg = Some(fg);
        window.set_text_color(row_dom.total_text, fg);
    }
    if row_dom.last_total_bg != Some(bg) {
        row_dom.last_total_bg = Some(bg);
        let _ = window.set_visual_style(
            row_dom.total_box,
            VisualStyle::default().with_background(bg),
        );
    }
}

fn sync_cell_value(
    window: &mut Window,
    theme: &Theme,
    cell: &mut LedgerCellState,
    val_opt: Option<f64>,
    col_max_abs: f64,
) {
    if !cell.active {
        cell.active = true;
        let _ = window.set_layout_style(cell.dom.box_node, ledger_cell_layout());
    }
    let (txt, fg) = format_cell_text_color(val_opt, theme);
    let bg = heatmap_bg(val_opt, col_max_abs, theme);
    if cell.last_text != txt {
        cell.last_text = txt.clone();
        window.set_text_paint_only(cell.dom.text_node, txt);
    }
    if cell.last_fg != Some(fg) {
        cell.last_fg = Some(fg);
        window.set_text_color(cell.dom.text_node, fg);
    }
    if cell.last_bg != Some(bg) {
        cell.last_bg = Some(bg);
        let _ = window.set_visual_style(
            cell.dom.box_node,
            VisualStyle::default().with_background(bg),
        );
    }
}

fn format_cell_text_color(val_opt: Option<f64>, theme: &Theme) -> (SmolStr, Color) {
    match val_opt {
        Some(0.0) => (SmolStr::new_static("$0.00M"), theme.palette.text_secondary),
        Some(v) => (format_signed_money(v), flow_value_color(v, theme)),
        None => (SmolStr::new_static("--"), theme.palette.text_muted),
    }
}

fn heatmap_bg(val_opt: Option<f64>, col_max_abs: f64, theme: &Theme) -> Color {
    let Some(v) = val_opt else {
        return Color::TRANSPARENT;
    };
    if v == 0.0 || col_max_abs <= 0.0 {
        return Color::TRANSPARENT;
    }
    let intensity = (v.abs() / col_max_abs).sqrt().clamp(0.0, 1.0) as f32;
    theme
        .market_color(v > 0.0)
        .with_opacity(0.04 + 0.18 * intensity)
}

#[inline]
fn is_activate(ev: &RoutedEvent) -> bool {
    matches!(
        ev,
        RoutedEvent::Click { .. }
            | RoutedEvent::KeyDown {
                key: KeyCode::Enter | KeyCode::Space,
                repeat: false,
                ..
            }
    )
}

fn ledger_row_layout() -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .height(px(LEDGER_ROW_HEIGHT_PX))
        .flex_shrink(0.0)
        .padding(LogicalEdges::xy(px(8.0), px(0.0)))
        .align_center()
        .overflow_hidden()
}

fn ledger_cell_layout() -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .width(px(LEDGER_COL_WIDTH_PX))
        .height_percent(1.0)
        .padding(LogicalEdges::xy(px(6.0), px(0.0)))
        .align_center()
        .flex_shrink(0.0)
}

fn header_text_style(theme: &Theme, color: Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Meta, color);
    ts.align = align;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

fn compact_numeric_style(theme: &Theme, color: Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(TextRole::NumericCompact, color);
    ts.align = align;
    ts.tabular_nums = true;
    ts.wrap = TextWrap::NoWrap;
    ts
}

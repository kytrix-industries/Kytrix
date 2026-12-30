use std::{cell::RefCell, rc::Rc, sync::Arc};

use i18n::t;
use smol_str::SmolStr;
use ui::{
    app::Window,
    color::Color,
    context::UiContext,
    controls::{
        table::{
            grid::{PinnedSummarySlot, Table, TableConfig, TableHandle},
            spec::{ColumnAlign, ColumnSpec},
            text_cells::{NumericCell, NumericCellHandle},
        },
        text::{RetainedText, RetainedTextHandle, RetainedTextMode},
        virtual_list::{
            HoverOverlay, RowBindMeta, RowClickKind, RowSlot, RowSlotHost, VisibleCols,
        },
    },
    math::{LogicalEdges, px},
    runtime::types::Dispatcher,
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextOverflow, TextWrap},
    theme::{TextRole, Theme},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::{
    analytics::{EtfProjection, LedgerSummaryStats},
    config::EtfWindow,
    model::{EtfAssetMatrix, MAX_ETF_TICKERS, format_signed_money},
    scene::{flow_value_color, format_bar_period_label},
    view::shell::ViewAction,
    viewport::VisibleRange,
};

pub const MAX_LEDGER_COL_POOL: usize = MAX_ETF_TICKERS;
pub const LEDGER_ROW_HEIGHT_PX: f32 = 24.0;
pub const LEDGER_DATE_WIDTH_PX: f32 = 96.0;
pub const LEDGER_TOTAL_WIDTH_PX: f32 = 88.0;
pub const LEDGER_COL_WIDTH_PX: f32 = 78.0;
pub const LEDGER_FROZEN_WIDTH_PX: f32 = LEDGER_DATE_WIDTH_PX + LEDGER_TOTAL_WIDTH_PX + 1.0;
pub const LEDGER_SUMMARY_COLLAPSE_H_PX: f32 = 320.0;
const LEDGER_SUMMARY_HEIGHT_PX: f32 = LEDGER_ROW_HEIGHT_PX * 4.0;
const LEDGER_ROW_OVERSCAN: usize = 2;
const LEDGER_COL_OVERSCAN: usize = 2;

struct LedgerCellSlot {
    box_node: NodeId,
    text: NumericCellHandle,
    active: bool,
    rendered_ticker: Option<usize>,
    last_fg: Option<Color>,
    last_bg: Option<Color>,
}

impl LedgerCellSlot {
    fn mount(ctx: &mut UiContext<'_>, parent: NodeId) -> Self {
        let p = ctx.theme.palette;
        let box_node = ctx.mount_box(
            parent,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(box_node, true);
        let text = NumericCell::new(p.text_primary)
            .role(TextRole::NumericCompact)
            .align(TextAlign::End)
            .layout(LayoutStyle::default().width_percent(1.0))
            .mount(ctx, box_node, " ");
        Self {
            box_node,
            text,
            active: false,
            rendered_ticker: None,
            last_fg: None,
            last_bg: None,
        }
    }

    fn bind_value(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        val_opt: Option<f64>,
        col_max_abs: f64,
    ) {
        if !self.active {
            self.active = true;
            let _ = window.set_layout_style(self.box_node, ledger_cell_layout());
        }
        let (txt, fg) = format_cell_text_color(val_opt, theme);
        let bg = heatmap_bg(val_opt, col_max_abs, theme);
        self.text.set_text(window, txt.as_str());
        if self.last_fg != Some(fg) {
            self.last_fg = Some(fg);
            self.text.set_color(window, fg);
        }
        if self.last_bg != Some(bg) {
            self.last_bg = Some(bg);
            let _ =
                window.set_visual_style(self.box_node, VisualStyle::default().with_background(bg));
        }
    }

    fn deactivate(&mut self, window: &mut Window) {
        if self.active {
            self.active = false;
            self.rendered_ticker = None;
            let _ = window.set_layout_style(self.box_node, LayoutStyle::default().display_none());
        }
    }

    fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        self.rendered_ticker = None;
        self.last_fg = None;
        self.last_bg = None;
        self.text
            .sync_theme(window, theme, theme.palette.text_primary);
    }
}

struct LedgerRowBindCtx<'a> {
    matrix: &'a EtfAssetMatrix,
    proj: &'a EtfProjection,
    summary: &'a LedgerSummaryStats,
    visible_tickers: &'a [usize],
    target_col_pool: usize,
    vp_top: f32,
    vp_bottom: f32,
    data_epoch: u64,
    tickers_version: u64,
}

struct LedgerRowSlot {
    frozen_host: NodeId,
    scroll_host: NodeId,
    date_text: RetainedTextHandle,
    total_box: NodeId,
    total_text: NumericCellHandle,
    cells: Vec<LedgerCellSlot>,
    is_a11y_row: bool,
    rendered_bar: Option<usize>,
    rendered_col_start: usize,
    rendered_vis_cols: usize,
    rendered_epoch: u64,
    rendered_tickers_ver: u64,
    last_total_fg: Option<Color>,
    last_total_bg: Option<Color>,
}

impl LedgerRowSlot {
    fn ensure_col_capacity(&mut self, ctx: &mut UiContext<'_>, needed: usize) {
        let target = needed.min(MAX_LEDGER_COL_POOL);
        if self.cells.len() >= target {
            return;
        }
        self.cells.reserve(target - self.cells.len());
        while self.cells.len() < target {
            self.cells
                .push(LedgerCellSlot::mount(ctx, self.scroll_host));
        }
    }

    fn set_a11y_row_visible(&mut self, window: &mut Window, in_view: bool) {
        if self.is_a11y_row == in_view {
            return;
        }
        self.is_a11y_row = in_view;
        let role = if in_view {
            accesskit::Role::Row
        } else {
            accesskit::Role::GenericContainer
        };
        window.set_a11y(self.frozen_host, role, SmolStr::new_static(""), None);
    }
}

impl RowSlot for LedgerRowSlot {
    type Item<'a> = usize;
    type Context<'a> = LedgerRowBindCtx<'a>;

    fn mount_slot(ctx: &mut UiContext<'_>, host: RowSlotHost) -> Self {
        let p = ctx.theme.palette;
        let frozen_host = host.frozen_node.unwrap_or(host.row_node);
        ctx.set_a11y(
            frozen_host,
            accesskit::Role::GenericContainer,
            SmolStr::new_static(""),
            None,
        );

        let date_box = ctx.mount_box(
            frozen_host,
            LayoutStyle::default()
                .row()
                .width(px(LEDGER_DATE_WIDTH_PX))
                .height_percent(1.0)
                .padding(LogicalEdges::xy(px(6.0), px(0.0)))
                .align_center()
                .flex_shrink(0.0)
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(date_box, true);
        let date_text = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            p.text_secondary,
        )
        .align(TextAlign::Start)
        .tabular(true)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Ellipsis)
        .max_lines(Some(1))
        .pointer_transparent(true)
        .layout(LayoutStyle::default().width_percent(1.0))
        .mount(ctx, date_box, " ");

        let total_box = ctx.mount_box(
            frozen_host,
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
        let total_text = NumericCell::new(p.text_primary)
            .role(TextRole::NumericCompact)
            .align(TextAlign::End)
            .layout(LayoutStyle::default().width_percent(1.0))
            .mount(ctx, total_box, " ");

        Self {
            frozen_host,
            scroll_host: host.row_node,
            date_text,
            total_box,
            total_text,
            cells: Vec::new(),
            is_a11y_row: false,
            rendered_bar: None,
            rendered_col_start: 0,
            rendered_vis_cols: 0,
            rendered_epoch: 0,
            rendered_tickers_ver: 0,
            last_total_fg: None,
            last_total_bg: None,
        }
    }

    fn bind_slot(
        &mut self,
        ctx: &mut UiContext<'_>,
        meta: &RowBindMeta,
        bar_idx: usize,
        user: &mut LedgerRowBindCtx<'_>,
    ) {
        let row_center_y = meta.row_rect[1] + meta.row_rect[3] * 0.5;
        let in_view = user.vp_bottom <= user.vp_top
            || (row_center_y >= user.vp_top && row_center_y <= user.vp_bottom);
        self.set_a11y_row_visible(ctx.window, in_view);

        let col_start = meta.visible_cols.start.min(user.visible_tickers.len());
        let active_cols = meta
            .visible_cols
            .count
            .min(user.visible_tickers.len().saturating_sub(col_start))
            .min(MAX_LEDGER_COL_POOL);
        let target_cap = user.target_col_pool.max(active_cols);
        self.ensure_col_capacity(ctx, target_cap);

        let row_same_bar = self.rendered_bar == Some(bar_idx)
            && self.rendered_epoch == user.data_epoch
            && self.rendered_tickers_ver == user.tickers_version;
        if row_same_bar
            && self.rendered_col_start == col_start
            && self.rendered_vis_cols == active_cols
        {
            return;
        }

        self.rendered_bar = Some(bar_idx);
        self.rendered_col_start = col_start;
        self.rendered_vis_cols = active_cols;
        self.rendered_epoch = user.data_epoch;
        self.rendered_tickers_ver = user.tickers_version;

        let theme = ctx.theme.clone();
        if !row_same_bar {
            let bar = &user.proj.bars[bar_idx];
            let date_str =
                format_bar_period_label(user.proj.granularity, bar.start_date, bar.end_date);
            self.date_text.set_text(ctx.window, date_str.as_str());

            let total_opt = bar.has_any_present.then_some(bar.net_flow);
            let (txt, fg) = format_cell_text_color(total_opt, &theme);
            let bg = heatmap_bg(total_opt, user.summary.total_col.max_abs, &theme);
            self.total_text.set_text(ctx.window, txt.as_str());
            if self.last_total_fg != Some(fg) {
                self.last_total_fg = Some(fg);
                self.total_text.set_color(ctx.window, fg);
            }
            if self.last_total_bg != Some(bg) {
                self.last_total_bg = Some(bg);
                let _ = ctx
                    .window
                    .set_visual_style(self.total_box, VisualStyle::default().with_background(bg));
            }
        }

        let f = user.matrix.ticker_count();
        for slot_idx in 0..active_cols {
            let ti = user.visible_tickers[col_start + slot_idx];
            let cell = &mut self.cells[slot_idx];
            if row_same_bar && cell.active && cell.rendered_ticker == Some(ti) {
                continue;
            }
            cell.rendered_ticker = Some(ti);
            let val_opt = user.proj.bar_flow_for_ticker(bar_idx, ti, f);
            let col_max_abs = user.summary.ticker_cols.get(ti).map_or(0.0, |c| c.max_abs);
            cell.bind_value(ctx.window, &theme, val_opt, col_max_abs);
        }
        for cell in self.cells.iter_mut().skip(active_cols) {
            cell.deactivate(ctx.window);
        }
    }

    fn deactivate_slot(&mut self, window: &mut Window) {
        self.rendered_bar = None;
        self.set_a11y_row_visible(window, false);
    }

    fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        self.rendered_bar = None;
        self.rendered_epoch = 0;
        self.last_total_fg = None;
        self.last_total_bg = None;
        self.date_text
            .sync_theme(window, theme, theme.palette.text_secondary);
        self.total_text
            .sync_theme(window, theme, theme.palette.text_primary);
        for cell in &mut self.cells {
            cell.sync_theme(window, theme);
        }
    }
}

struct LedgerSummaryRow {
    label_text: RetainedTextHandle,
    total_text: NumericCellHandle,
    last_total_fg: Option<Color>,
    scroll_row: NodeId,
    cells: Vec<LedgerCellSlot>,
}

struct LedgerSummaryBind<'a> {
    summary: &'a LedgerSummaryStats,
    visible_tickers: &'a [usize],
    labels: [SmolStr; 4],
    window: EtfWindow,
    target_col_pool: usize,
    data_epoch: u64,
    tickers_version: u64,
}

struct LedgerSummarySlot {
    rows: [LedgerSummaryRow; 4],
    rendered_epoch: u64,
    rendered_tickers_ver: u64,
    rendered_window: Option<EtfWindow>,
    rendered_col_start: usize,
    rendered_vis_cols: usize,
}

impl LedgerSummarySlot {
    fn ensure_col_capacity(&mut self, ctx: &mut UiContext<'_>, needed: usize) {
        let target = needed.min(MAX_LEDGER_COL_POOL);
        for row in &mut self.rows {
            if row.cells.len() >= target {
                continue;
            }
            row.cells.reserve(target - row.cells.len());
            while row.cells.len() < target {
                row.cells.push(LedgerCellSlot::mount(ctx, row.scroll_row));
            }
        }
    }
}

impl PinnedSummarySlot for LedgerSummarySlot {
    type Summary<'a> = LedgerSummaryBind<'a>;

    fn mount_summary(ctx: &mut UiContext<'_>, frozen_host: NodeId, scroll_host: NodeId) -> Self {
        let p = ctx.theme.palette;
        let frozen_col = ctx.mount_box(
            frozen_host,
            LayoutStyle::default().column().fill().overflow_hidden(),
            VisualStyle::default(),
        );
        let scroll_col = ctx.mount_box(
            scroll_host,
            LayoutStyle::default()
                .column()
                .height_percent(1.0)
                .flex_shrink(0.0),
            VisualStyle::default(),
        );

        let rows = std::array::from_fn(|_| {
            let f_row = ctx.mount_box(
                frozen_col,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .height(px(LEDGER_ROW_HEIGHT_PX))
                    .align_center()
                    .flex_shrink(0.0)
                    .overflow_hidden(),
                VisualStyle::default(),
            );
            let label_box = ctx.mount_box(
                f_row,
                LayoutStyle::default()
                    .row()
                    .width(px(LEDGER_DATE_WIDTH_PX))
                    .height_percent(1.0)
                    .padding(LogicalEdges::xy(px(6.0), px(0.0)))
                    .align_center()
                    .flex_shrink(0.0)
                    .overflow_hidden(),
                VisualStyle::default(),
            );
            let label_text = RetainedText::new(
                RetainedTextMode::FixedBox,
                TextRole::NumericCompact,
                p.text_secondary,
            )
            .align(TextAlign::Start)
            .tabular(true)
            .wrap(TextWrap::NoWrap)
            .overflow(TextOverflow::Ellipsis)
            .max_lines(Some(1))
            .pointer_transparent(true)
            .layout(LayoutStyle::default().width_percent(1.0))
            .mount(ctx, label_box, " ");

            let total_box = ctx.mount_box(
                f_row,
                LayoutStyle::default()
                    .row()
                    .width(px(LEDGER_TOTAL_WIDTH_PX))
                    .height_percent(1.0)
                    .padding(LogicalEdges::xy(px(6.0), px(0.0)))
                    .align_center()
                    .flex_shrink(0.0),
                VisualStyle::default(),
            );
            let total_text = NumericCell::new(p.text_primary)
                .role(TextRole::NumericCompact)
                .align(TextAlign::End)
                .layout(LayoutStyle::default().width_percent(1.0))
                .mount(ctx, total_box, " ");

            let scroll_row = ctx.mount_box(
                scroll_col,
                LayoutStyle::default()
                    .row()
                    .height(px(LEDGER_ROW_HEIGHT_PX))
                    .align_center()
                    .flex_shrink(0.0),
                VisualStyle::default(),
            );

            LedgerSummaryRow {
                label_text,
                total_text,
                last_total_fg: None,
                scroll_row,
                cells: Vec::new(),
            }
        });

        Self {
            rows,
            rendered_epoch: 0,
            rendered_tickers_ver: 0,
            rendered_window: None,
            rendered_col_start: 0,
            rendered_vis_cols: 0,
        }
    }

    fn bind_summary(
        &mut self,
        ctx: &mut UiContext<'_>,
        visible_cols: VisibleCols,
        _cols_window_changed: bool,
        data: LedgerSummaryBind<'_>,
    ) {
        let col_start = visible_cols.start.min(data.visible_tickers.len());
        let active_cols = visible_cols
            .count
            .min(data.visible_tickers.len().saturating_sub(col_start))
            .min(MAX_LEDGER_COL_POOL);
        let target_cap = data.target_col_pool.max(active_cols);
        self.ensure_col_capacity(ctx, target_cap);

        if self.rendered_epoch == data.data_epoch
            && self.rendered_tickers_ver == data.tickers_version
            && self.rendered_window == Some(data.window)
            && self.rendered_col_start == col_start
            && self.rendered_vis_cols == active_cols
        {
            return;
        }
        self.rendered_epoch = data.data_epoch;
        self.rendered_tickers_ver = data.tickers_version;
        self.rendered_window = Some(data.window);
        self.rendered_col_start = col_start;
        self.rendered_vis_cols = active_cols;

        let theme = ctx.theme.clone();
        for (row_idx, row) in self.rows.iter_mut().enumerate() {
            row.label_text
                .set_text(ctx.window, data.labels[row_idx].as_str());
            let total_opt = summary_value(&data.summary.total_col, row_idx);
            let (txt, fg) = format_cell_text_color(total_opt, &theme);
            row.total_text.set_text(ctx.window, txt.as_str());
            if row.last_total_fg != Some(fg) {
                row.last_total_fg = Some(fg);
                row.total_text.set_color(ctx.window, fg);
            }

            for slot_idx in 0..active_cols {
                let ti = data.visible_tickers[col_start + slot_idx];
                let val_opt = data
                    .summary
                    .ticker_cols
                    .get(ti)
                    .and_then(|c| summary_value(c, row_idx));
                row.cells[slot_idx].bind_value(ctx.window, &theme, val_opt, 0.0);
            }
            for cell in row.cells.iter_mut().skip(active_cols) {
                cell.deactivate(ctx.window);
            }
        }
    }

    fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        self.rendered_epoch = 0;
        self.rendered_window = None;
        for row in &mut self.rows {
            row.last_total_fg = None;
            row.label_text
                .sync_theme(window, theme, theme.palette.text_secondary);
            row.total_text
                .sync_theme(window, theme, theme.palette.text_primary);
            for cell in &mut row.cells {
                cell.sync_theme(window, theme);
            }
        }
    }
}

pub struct LedgerHeaderSyncArgs<'a> {
    pub matrix: &'a EtfAssetMatrix,
    pub proj: &'a EtfProjection,
    pub summary: &'a LedgerSummaryStats,
    pub window: EtfWindow,
    pub pane_w: f32,
    pub pane_h: f32,
    pub data_epoch: u64,
}

pub struct LedgerRowsSyncArgs<'a> {
    pub matrix: &'a EtfAssetMatrix,
    pub proj: &'a EtfProjection,
    pub summary: &'a LedgerSummaryStats,
    pub bar_range: VisibleRange,
    pub pane_w: f32,
    pub pane_h: f32,
    pub data_epoch: u64,
}

pub struct LedgerView {
    root: NodeId,
    table: TableHandle<usize, LedgerRowSlot, LedgerSummarySlot>,
    visible_tickers: Vec<usize>,
    last_header_tickers: Vec<SmolStr>,
    row_keys: Vec<usize>,
    columns_dirty: bool,
    tickers_version: u64,
    last_visible_mask: Option<u64>,
    last_visible_ticker_count: usize,
    last_rows_range: Option<VisibleRange>,
    last_rows_epoch: u64,
    last_rows_tickers_ver: u64,
    last_rows_col_start: Option<usize>,
    last_rows_vis_cols: usize,
    last_slot_mounts: u64,
    last_col_pool: usize,
}

impl LedgerView {
    pub fn mount(
        parent: NodeId,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        initial_tickers: &[SmolStr],
        actions: &Rc<RefCell<Vec<ViewAction>>>,
        dispatcher: Dispatcher,
    ) -> Self {
        let root = ctx.mount_box(
            parent,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );

        let columns = build_ledger_columns(lang, initial_tickers);
        let q_click = Rc::clone(actions);
        let q_act = Rc::clone(actions);
        let q_sy = Rc::clone(actions);
        let q_sx = Rc::clone(actions);

        let table = Table::<usize, LedgerRowSlot, LedgerSummarySlot>::mount(
            ctx,
            root,
            TableConfig::new(lang.text("widget.crypto_etf.view_ledger"), columns)
                .frozen_leading_cols(2)
                .row_height(LEDGER_ROW_HEIGHT_PX)
                .header_height(LEDGER_ROW_HEIGHT_PX)
                .summary_height(LEDGER_SUMMARY_HEIGHT_PX)
                .summary_collapse_below(LEDGER_SUMMARY_COLLAPSE_H_PX)
                .overscan(LEDGER_ROW_OVERSCAN)
                .col_overscan(LEDGER_COL_OVERSCAN)
                .hover_overlay(HoverOverlay::SingleRow)
                .padding_x(0.0)
                .col_gap(0.0)
                .on_click(move |&bar_idx, _, kind| {
                    if matches!(kind, RowClickKind::Primary | RowClickKind::DoubleClick) {
                        q_click
                            .borrow_mut()
                            .push(ViewAction::JumpToLedgerBar(bar_idx));
                    }
                })
                .on_activate(move |&bar_idx, _| {
                    q_act
                        .borrow_mut()
                        .push(ViewAction::JumpToLedgerBar(bar_idx));
                })
                .on_scroll(move |_| {
                    q_sy.borrow_mut().push(ViewAction::LedgerScrolledY);
                })
                .on_scroll_x(move |_| {
                    q_sx.borrow_mut().push(ViewAction::LedgerScrolledX);
                }),
        );

        let rows_vp = table.list_root();
        let q_vp = Rc::clone(actions);
        let d_vp = dispatcher;
        let mut prev_vp = (0.0f32, 0.0f32);
        ctx.window.on_layout_change(rows_vp, move |geom, _| {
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

        Self {
            root,
            table,
            visible_tickers: Vec::with_capacity(64),
            last_header_tickers: initial_tickers.to_vec(),
            row_keys: Vec::new(),
            columns_dirty: false,
            tickers_version: 1,
            last_visible_mask: None,
            last_visible_ticker_count: 0,
            last_rows_range: None,
            last_rows_epoch: 0,
            last_rows_tickers_ver: 0,
            last_rows_col_start: None,
            last_rows_vis_cols: 0,
            last_slot_mounts: 0,
            last_col_pool: 0,
        }
    }

    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn rows_viewport(&self) -> NodeId {
        self.table.list_root()
    }

    pub fn scroll_x(&self) -> f32 {
        self.table.scroll_x()
    }

    pub fn scroll_y(&self) -> f32 {
        self.table.scroll_y()
    }

    pub fn measure_viewport_size(&self, window: &Window) -> Option<(f32, f32)> {
        let geom = window.node_geometry(self.table.list_root())?;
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

    pub fn reset_scroll(&mut self, window: &mut Window) {
        self.table.set_scroll_x(window, 0.0);
        self.table.set_scroll_y(window, 0.0);
        self.last_rows_epoch = 0;
    }

    pub fn reset_scroll_y(&mut self, window: &mut Window) {
        self.table.set_scroll_y(window, 0.0);
        self.last_rows_epoch = 0;
    }

    pub fn apply_theme_or_locale(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        lang: &LanguageState,
        locale_changed: bool,
    ) {
        self.table.sync_theme(window, theme);
        self.last_rows_epoch = 0;
        if locale_changed {
            let lbl = lang.text("widget.crypto_etf.view_ledger");
            window.set_a11y_label(self.table.root(), lbl.clone());
            window.set_a11y_label(self.table.list_root(), lbl);
            self.columns_dirty = true;
        }
    }

    pub fn sync_header_and_summary(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        args: LedgerHeaderSyncArgs<'_>,
    ) {
        self.sync_columns_if_needed(ctx, lang, args.matrix, args.proj.selected_mask);

        let tr = lang.translate();
        let win_lbl = args.window.localized_label(lang);
        let labels = [
            t!(
                tr,
                "widget.crypto_etf.summary_total_scoped",
                window = win_lbl
            ),
            lang.text("widget.crypto_etf.summary_avg"),
            lang.text("widget.crypto_etf.summary_max"),
            lang.text("widget.crypto_etf.summary_min"),
        ];
        let target_col_pool = self.target_col_pool(ctx.window, (args.pane_w, args.pane_h));
        self.table.sync_summary(
            ctx,
            LedgerSummaryBind {
                summary: args.summary,
                visible_tickers: &self.visible_tickers,
                labels,
                window: args.window,
                target_col_pool,
                data_epoch: args.data_epoch,
                tickers_version: self.tickers_version,
            },
        );
    }

    pub fn sync_rows(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        args: LedgerRowsSyncArgs<'_>,
    ) {
        self.sync_columns_if_needed(ctx, lang, args.matrix, args.proj.selected_mask);

        let total_proj_bars = args.proj.bars.len();
        let range_start = args.bar_range.start.min(total_proj_bars);
        let range_end = args.bar_range.end.clamp(range_start, total_proj_bars);
        let clamped_range = VisibleRange {
            start: range_start,
            end: range_end,
        };
        let vis_cols = self.table.visible_cols();

        if self.last_rows_range == Some(clamped_range)
            && self.last_rows_epoch == args.data_epoch
            && self.last_rows_tickers_ver == self.tickers_version
            && self.last_rows_col_start == Some(vis_cols.start)
            && self.last_rows_vis_cols == vis_cols.count
            && self.table.sync_scroll_motion_only(ctx.window)
        {
            let vp_rect = self.table.viewport_rect(ctx.window);
            let vp_h = vp_rect.size.height.0;
            if vp_h.is_finite() && vp_h > 0.5 {
                let sy = self.table.scroll_y();
                let window = &mut *ctx.window;
                self.table.for_each_visible_slot_mut(|row_index, slot| {
                    let row_center =
                        (row_index as f32) * LEDGER_ROW_HEIGHT_PX + LEDGER_ROW_HEIGHT_PX * 0.5 - sy;
                    slot.set_a11y_row_visible(window, row_center >= 0.0 && row_center <= vp_h);
                });
            }
            return;
        }

        let len = range_end - range_start;
        if self.last_rows_range != Some(clamped_range) || self.row_keys.len() != len {
            self.row_keys.clear();
            self.row_keys.reserve(len);
            for rev_idx in 0..len {
                self.row_keys.push(range_end - 1 - rev_idx);
            }
        }

        let target_col_pool = self.target_col_pool(ctx.window, (args.pane_w, args.pane_h));
        let vp_rect = self.table.viewport_rect(ctx.window);
        let vp_top = vp_rect.origin.y.0;
        let vp_bottom = if vp_rect.size.height.0.is_finite() && vp_rect.size.height.0 > 0.5 {
            vp_top + vp_rect.size.height.0
        } else {
            vp_top
        };
        let mut bind_ctx = LedgerRowBindCtx {
            matrix: args.matrix,
            proj: args.proj,
            summary: args.summary,
            visible_tickers: &self.visible_tickers,
            target_col_pool,
            vp_top,
            vp_bottom,
            data_epoch: args.data_epoch,
            tickers_version: self.tickers_version,
        };
        let keys = &self.row_keys;
        self.table
            .sync_rows(ctx, keys, |idx| keys[idx], &mut bind_ctx);

        let slot_mounts = self.table.stats().list.slot_mounts;
        if slot_mounts != self.last_slot_mounts || target_col_pool > self.last_col_pool {
            self.last_slot_mounts = slot_mounts;
            self.last_col_pool = self.last_col_pool.max(target_col_pool);
            let cap = self.last_col_pool;
            self.table.for_each_slot_mut(|slot| {
                slot.ensure_col_capacity(ctx, cap);
            });
        }

        let post_vis_cols = self.table.visible_cols();
        self.last_rows_range = Some(clamped_range);
        self.last_rows_epoch = args.data_epoch;
        self.last_rows_tickers_ver = self.tickers_version;
        self.last_rows_col_start = Some(post_vis_cols.start);
        self.last_rows_vis_cols = post_vis_cols.count;
    }

    fn sync_columns_if_needed(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        matrix: &EtfAssetMatrix,
        selected_mask: u64,
    ) {
        let f = matrix.ticker_count();
        let mask_changed =
            self.last_visible_mask != Some(selected_mask) || self.last_visible_ticker_count != f;
        if mask_changed {
            self.last_visible_mask = Some(selected_mask);
            self.last_visible_ticker_count = f;
            self.visible_tickers.clear();
            for ti in 0..f {
                if (selected_mask & (1u64 << ti)) != 0 {
                    self.visible_tickers.push(ti);
                }
            }
        }

        let names_changed = self.visible_tickers.len() != self.last_header_tickers.len()
            || self
                .visible_tickers
                .iter()
                .zip(&self.last_header_tickers)
                .any(|(&ti, prev)| matrix.tickers.get(ti).is_none_or(|cur| cur != prev));
        if self.columns_dirty || names_changed {
            self.columns_dirty = false;
            self.last_header_tickers.clear();
            self.last_header_tickers.extend(
                self.visible_tickers
                    .iter()
                    .filter_map(|&ti| matrix.tickers.get(ti).cloned()),
            );
            let cols = build_ledger_columns(lang, &self.last_header_tickers);
            self.table.set_columns(ctx, cols, 2);
            self.tickers_version = self.tickers_version.wrapping_add(1).max(1);
        }
    }

    fn target_col_pool(&self, window: &Window, pane_size: (f32, f32)) -> usize {
        let total_w = self
            .measure_viewport_size(window)
            .map(|(w, _)| w)
            .unwrap_or_else(|| {
                if pane_size.0.is_finite() && pane_size.0 > 1.0 {
                    pane_size.0
                } else {
                    window.viewport().width.value()
                }
            });
        let right_w = (total_w - LEDGER_FROZEN_WIDTH_PX).max(LEDGER_COL_WIDTH_PX);
        let vis = (right_w / LEDGER_COL_WIDTH_PX).ceil().max(1.0) as usize;
        (vis + LEDGER_COL_OVERSCAN * 2 + 2)
            .min(self.visible_tickers.len().max(1))
            .min(MAX_LEDGER_COL_POOL)
    }
}

fn build_ledger_columns(lang: &LanguageState, tickers: &[SmolStr]) -> Vec<ColumnSpec> {
    let mut cols = Vec::with_capacity(2 + tickers.len());
    cols.push(
        ColumnSpec::fixed(
            "date",
            lang.text("widget.crypto_etf.date"),
            LEDGER_DATE_WIDTH_PX,
        )
        .align(ColumnAlign::Start),
    );
    cols.push(
        ColumnSpec::fixed(
            "total",
            lang.text("widget.crypto_etf.col_total"),
            LEDGER_TOTAL_WIDTH_PX,
        )
        .align(ColumnAlign::End),
    );
    for ticker in tickers {
        cols.push(
            ColumnSpec::fixed("", ticker.clone(), LEDGER_COL_WIDTH_PX).align(ColumnAlign::End),
        );
    }
    cols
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
    if v == 0.0 || !(col_max_abs.is_finite() && col_max_abs > 0.0) {
        return Color::TRANSPARENT;
    }
    let intensity = (v.abs() / col_max_abs).sqrt().clamp(0.0, 1.0) as f32;
    theme
        .market_color(v > 0.0)
        .with_opacity(0.04 + 0.18 * intensity)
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

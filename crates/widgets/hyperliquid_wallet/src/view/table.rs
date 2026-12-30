use std::{cell::RefCell, collections::VecDeque, rc::Rc, sync::Arc};

use data_core::address::{EvmAddress, EvmTxHash};
use market_model::instrument::ListingKey;
use smol_str::SmolStr;
use ui::{
    animation::PropertyKind,
    app::Window,
    color::Color,
    context::UiContext,
    controls::{
        feedback::BadgeTone,
        overlay::{HoverCard, PersistentHoverCardHandle},
        row_flash::RowFlashHandle,
        table::{
            grid::{Table, TableConfig, TableHandle},
            spec::{
                ColumnAlign, ColumnSpec, SortDirection as TableSortDirection, TableBreakpoints,
                TableSortState,
            },
        },
        text::{RetainedTextHandle, RetainedTextMode},
        virtual_list::{
            HoverOverlay, RowBindMeta, RowClickKind, RowSlot, RowSlotHost, VisibleCols,
        },
    },
    math::{LogicalEdges, LogicalPoint, px},
    runtime::types::Dispatcher,
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextContent},
    theme::{SurfaceRole, TextRole, Theme},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::{
    config::{SortDirection, SortSpec, TableKind},
    engine::{ProjectionScratch, SortKey, ascii_contains_ignore_case},
    flash::{SlotFlashAction, TickFlashTracker, apply_row_flash_action},
    model::RowKey,
    view::{
        actions::{ActionSink, ViewAction, bump_counter, push_action},
        shell::single_line_ts,
    },
    viewport::{NARROW_BREAKPOINT_PX, WidthTier},
};

pub const MAX_TABLE_COLS: usize = 9;
pub const MAX_HOVER_FIELDS: usize = 6;
const HEADER_H_PX: f32 = 28.0;
const WIDE_ROW_H_PX: f32 = 32.0;
const NARROW_CARD_H_PX: f32 = 48.0;
const COL_IDS: [&str; MAX_TABLE_COLS] = ["c0", "c1", "c2", "c3", "c4", "c5", "c6", "c7", "c8"];

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CellTone {
    #[default]
    Primary,
    Secondary,
    Muted,
    Up,
    Down,
    Warning,
    Danger,
    Info,
    Accent,
}

impl CellTone {
    pub const fn color(self, theme: &Theme) -> Color {
        let p = theme.palette;
        match self {
            Self::Primary => p.text_primary,
            Self::Secondary => p.text_secondary,
            Self::Muted => p.text_muted,
            Self::Up => p.market_up,
            Self::Down => p.market_down,
            Self::Warning => p.warning,
            Self::Danger => p.danger,
            Self::Info => p.info,
            Self::Accent => p.accent,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct TableColDef {
    pub label_key: &'static str,
    pub min_w: f32,
    pub right_aligned: bool,
    pub show_medium: bool,
    pub sortable: bool,
    pub is_numeric: bool,
}

#[derive(Clone, Debug)]
pub struct TableRowData {
    pub key: RowKey,
    pub wallet: EvmAddress,
    pub listing: Option<ListingKey>,
    pub coin: Option<SmolStr>,
    pub tx_hash: Option<EvmTxHash>,
    pub search_haystack: SmolStr,
    pub cells: [SmolStr; MAX_TABLE_COLS],
    pub tones: [CellTone; MAX_TABLE_COLS],
    pub badge_text: Option<SmolStr>,
    pub badge_tone: BadgeTone,
    pub narrow_primary: SmolStr,
    pub narrow_secondary: SmolStr,
    pub narrow_right_top: SmolStr,
    pub narrow_right_bot: SmolStr,
    pub narrow_right_tone: CellTone,
    pub hover_title: SmolStr,
    pub hover_fields: [(SmolStr, SmolStr); MAX_HOVER_FIELDS],
    pub sort_keys: [SortKey; MAX_TABLE_COLS],
}

#[derive(Clone, Debug, Default)]
pub struct StakingSummaryData {
    pub visible: bool,
    pub staked_hype: SmolStr,
    pub pending_unstake: SmolStr,
    pub delegations_count: SmolStr,
    pub rewards_usd: SmolStr,
}

struct MainTableBindCtx<'a> {
    prewarm: bool,
    is_narrow: bool,
    force_layout_sync: bool,
    active_cols: &'a [TableColDef],
    col_visible: &'a [bool; MAX_TABLE_COLS],
    col_widths: &'a [f32; MAX_TABLE_COLS],
    vis_col_map: &'a [usize; MAX_TABLE_COLS],
    vis_col_count: usize,
    kind_has_badge: bool,
}

struct MainTableRowSlot {
    flash: RowFlashHandle,
    wide_row: NodeId,
    col0_box: NodeId,
    wide_badge_root: NodeId,
    wide_badge_text: RetainedTextHandle,
    wide_cells: [RetainedTextHandle; MAX_TABLE_COLS],
    last_cell_spec: [Option<(TextRole, TextAlign)>; MAX_TABLE_COLS],
    narrow_row: NodeId,
    narrow_badge_root: NodeId,
    narrow_badge_text: RetainedTextHandle,
    narrow_primary: RetainedTextHandle,
    narrow_secondary: RetainedTextHandle,
    narrow_right_top: RetainedTextHandle,
    narrow_right_bot: RetainedTextHandle,
    last_narrow: bool,
    last_key: Option<RowKey>,
    last_col_widths: [f32; MAX_TABLE_COLS],
    last_col_vis: [bool; MAX_TABLE_COLS],
    last_kind_has_badge: Option<bool>,
    last_wide_badge_vis: bool,
    last_wide_badge_tone: Option<BadgeTone>,
    last_narrow_badge_vis: bool,
    last_narrow_badge_tone: Option<BadgeTone>,
}

impl MainTableRowSlot {
    fn sync_mode_and_wide_columns(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        is_narrow: bool,
        active_cols: &[TableColDef],
        window_vis: &[bool; MAX_TABLE_COLS],
        col_widths: &[f32; MAX_TABLE_COLS],
        kind_has_badge: bool,
    ) {
        let sp = theme.spacing;
        if self.last_narrow != is_narrow {
            self.last_narrow = is_narrow;
            let _ = window.set_layout_style(
                self.wide_row,
                if is_narrow {
                    LayoutStyle::default().display_none()
                } else {
                    LayoutStyle::default()
                        .row()
                        .height_percent(1.0)
                        .align_center()
                        .padding(LogicalEdges::xy(sp.sm, px(0.0)))
                        .gap(sp.xs, px(0.0))
                        .flex_shrink(0.0)
                },
            );
            let _ = window.set_layout_style(
                self.narrow_row,
                if is_narrow {
                    LayoutStyle::default()
                        .row()
                        .fill()
                        .align_center()
                        .justify_between()
                        .padding(LogicalEdges::xy(sp.sm, sp.xs))
                        .gap(sp.sm, px(0.0))
                        .overflow_hidden()
                } else {
                    LayoutStyle::default().display_none()
                },
            );
        }

        if is_narrow {
            return;
        }

        if self.last_kind_has_badge != Some(kind_has_badge) {
            self.last_kind_has_badge = Some(kind_has_badge);
            let _ = window.set_layout_style(
                self.wide_badge_root,
                if kind_has_badge {
                    LayoutStyle::default()
                        .row()
                        .width(px(40.0))
                        .height(px(16.0))
                        .align_center()
                        .justify_center()
                        .flex_shrink(0.0)
                } else {
                    LayoutStyle::default().display_none()
                },
            );
        }

        for col_idx in 0..MAX_TABLE_COLS {
            let vis = window_vis[col_idx];
            let w = col_widths[col_idx];
            if self.last_col_vis[col_idx] != vis
                || (vis && (self.last_col_widths[col_idx] - w).abs() > 0.5)
            {
                self.last_col_vis[col_idx] = vis;
                self.last_col_widths[col_idx] = w;
                if col_idx == 0 {
                    let _ = window.set_layout_style(
                        self.col0_box,
                        if vis {
                            LayoutStyle::default()
                                .row()
                                .width(px(w))
                                .height(px(18.0))
                                .align_center()
                                .gap(sp.xs, px(0.0))
                                .flex_shrink(0.0)
                        } else {
                            LayoutStyle::default().display_none()
                        },
                    );
                } else {
                    let cell_node = self.wide_cells[col_idx].node();
                    let _ = window.set_layout_style(
                        cell_node,
                        if vis {
                            LayoutStyle::default()
                                .width(px(w))
                                .height(px(16.0))
                                .flex_shrink(0.0)
                        } else {
                            LayoutStyle::default().display_none()
                        },
                    );
                }
            }
            if vis {
                let def = active_cols.get(col_idx);
                let role = if def.is_some_and(|d| d.is_numeric) {
                    TextRole::NumericCompact
                } else {
                    TextRole::CompactLabel
                };
                let align = if def.is_some_and(|d| d.right_aligned) {
                    TextAlign::End
                } else {
                    TextAlign::Start
                };
                if self.last_cell_spec[col_idx] != Some((role, align)) {
                    self.last_cell_spec[col_idx] = Some((role, align));
                    self.wide_cells[col_idx].invalidate_style();
                    let prev = SmolStr::new(self.wide_cells[col_idx].last_text());
                    self.wide_cells[col_idx].set_text_content(
                        window,
                        TextContent::styled(
                            prev,
                            single_line_ts(theme, role, theme.palette.text_primary, align),
                        ),
                    );
                }
            }
        }
    }
}

impl RowSlot for MainTableRowSlot {
    type Item<'a> = &'a TableRowData;
    type Context<'a> = MainTableBindCtx<'a>;

    fn mount_slot(ctx: &mut UiContext<'_>, host: RowSlotHost) -> Self {
        let theme_arc = Arc::clone(&ctx.theme);
        let theme: &Theme = &theme_arc;
        let (p, sp) = (theme.palette, theme.spacing);

        ctx.set_a11y(host.row_node, accesskit::Role::Row, "", None);
        ctx.set_cursor(host.row_node, Cursor::Pointer);

        let flash = RowFlashHandle::mount_overlay(ctx, host.backdrop_slot.flash_host, p.market_up);

        let wide_row = ctx.mount_box(
            host.row_node,
            LayoutStyle::default()
                .row()
                .height_percent(1.0)
                .align_center()
                .padding(LogicalEdges::xy(sp.sm, px(0.0)))
                .gap(sp.xs, px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(wide_row, true);

        let col0_box = ctx.mount_box(
            wide_row,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(col0_box, true);

        let cell_ts = single_line_ts(
            theme,
            TextRole::CompactLabel,
            p.text_primary,
            TextAlign::Start,
        );
        let col0_text_n = ctx.mount_text_styled(
            col0_box,
            SmolStr::new_static(" "),
            cell_ts.clone(),
            LayoutStyle::default()
                .width(px(0.0))
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_width(px(0.0))
                .height(px(16.0)),
        );
        ctx.window.set_pointer_transparent(col0_text_n, true);

        let (wide_badge_root, wide_badge_text) = mount_pill_badge(ctx, col0_box, theme);
        ctx.set_layout_style(wide_badge_root, LayoutStyle::default().display_none());

        let mut cell_opt: [Option<RetainedTextHandle>; MAX_TABLE_COLS] =
            [const { None }; MAX_TABLE_COLS];
        cell_opt[0] = Some(RetainedTextHandle::adopt(
            col0_text_n,
            RetainedTextMode::FixedBox,
            TextRole::CompactLabel,
            SmolStr::new_static(" "),
            cell_ts.clone(),
        ));
        for slot_cell in &mut cell_opt[1..MAX_TABLE_COLS] {
            let n = ctx.mount_text_styled(
                wide_row,
                SmolStr::new_static(" "),
                cell_ts.clone(),
                LayoutStyle::default().display_none(),
            );
            ctx.window.set_pointer_transparent(n, true);
            *slot_cell = Some(RetainedTextHandle::adopt(
                n,
                RetainedTextMode::FixedBox,
                TextRole::CompactLabel,
                SmolStr::new_static(" "),
                cell_ts.clone(),
            ));
        }
        let wide_cells: [RetainedTextHandle; MAX_TABLE_COLS] =
            cell_opt.map(|o| o.expect("table cell"));

        let narrow_row = ctx.mount_box(
            host.row_node,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(narrow_row, true);

        let n_left = ctx.mount_box(
            narrow_row,
            LayoutStyle::default()
                .column()
                .width(px(0.0))
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_size(px(0.0), px(0.0))
                .gap(px(0.0), px(2.0)),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(n_left, true);
        let n_left_top = ctx.mount_box(
            n_left,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(16.0))
                .min_size(px(0.0), px(0.0))
                .align_center()
                .gap(sp.xs, px(0.0)),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(n_left_top, true);
        let (narrow_badge_root, narrow_badge_text) = mount_pill_badge(ctx, n_left_top, theme);
        let np_ts = single_line_ts(
            theme,
            TextRole::ControlLabel,
            p.text_primary,
            TextAlign::Start,
        );
        let np_n = ctx.mount_text_styled(
            n_left_top,
            SmolStr::new_static(" "),
            np_ts.clone(),
            LayoutStyle::default()
                .width(px(0.0))
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_width(px(0.0))
                .height(px(16.0)),
        );
        ctx.window.set_pointer_transparent(np_n, true);
        let ns_ts = single_line_ts(theme, TextRole::Meta, p.text_muted, TextAlign::Start);
        let ns_n = ctx.mount_text_styled(
            n_left,
            SmolStr::new_static(" "),
            ns_ts.clone(),
            LayoutStyle::default().width_percent(1.0).height(px(14.0)),
        );
        ctx.window.set_pointer_transparent(ns_n, true);

        let n_right = ctx.mount_box(
            narrow_row,
            LayoutStyle::default()
                .column()
                .width(px(116.0))
                .height(px(32.0))
                .min_size(px(0.0), px(0.0))
                .flex_shrink(0.0)
                .gap(px(0.0), px(2.0)),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(n_right, true);
        let nrt_ts = single_line_ts(
            theme,
            TextRole::NumericCompact,
            p.text_primary,
            TextAlign::End,
        );
        let nrt_n = ctx.mount_text_styled(
            n_right,
            SmolStr::new_static(" "),
            nrt_ts.clone(),
            LayoutStyle::default().width(px(116.0)).height(px(16.0)),
        );
        ctx.window.set_pointer_transparent(nrt_n, true);
        let nrb_ts = single_line_ts(
            theme,
            TextRole::NumericCompact,
            p.text_muted,
            TextAlign::End,
        );
        let nrb_n = ctx.mount_text_styled(
            n_right,
            SmolStr::new_static(" "),
            nrb_ts.clone(),
            LayoutStyle::default().width(px(116.0)).height(px(14.0)),
        );
        ctx.window.set_pointer_transparent(nrb_n, true);

        Self {
            flash,
            wide_row,
            col0_box,
            wide_badge_root,
            wide_badge_text,
            wide_cells,
            last_cell_spec: [None; MAX_TABLE_COLS],
            narrow_row,
            narrow_badge_root,
            narrow_badge_text,
            narrow_primary: RetainedTextHandle::adopt(
                np_n,
                RetainedTextMode::FixedBox,
                TextRole::ControlLabel,
                SmolStr::new_static(" "),
                np_ts,
            ),
            narrow_secondary: RetainedTextHandle::adopt(
                ns_n,
                RetainedTextMode::FixedBox,
                TextRole::Meta,
                SmolStr::new_static(" "),
                ns_ts,
            ),
            narrow_right_top: RetainedTextHandle::adopt(
                nrt_n,
                RetainedTextMode::FixedBox,
                TextRole::NumericCompact,
                SmolStr::new_static(" "),
                nrt_ts,
            ),
            narrow_right_bot: RetainedTextHandle::adopt(
                nrb_n,
                RetainedTextMode::FixedBox,
                TextRole::NumericCompact,
                SmolStr::new_static(" "),
                nrb_ts,
            ),
            last_narrow: false,
            last_key: None,
            last_col_widths: [0.0; MAX_TABLE_COLS],
            last_col_vis: [false; MAX_TABLE_COLS],
            last_kind_has_badge: None,
            last_wide_badge_vis: false,
            last_wide_badge_tone: None,
            last_narrow_badge_vis: false,
            last_narrow_badge_tone: None,
        }
    }

    fn bind_slot(
        &mut self,
        ctx: &mut UiContext<'_>,
        meta: &RowBindMeta,
        row: Self::Item<'_>,
        user: &mut Self::Context<'_>,
    ) {
        if user.prewarm {
            return;
        }
        let theme_arc = Arc::clone(&ctx.theme);
        let theme: &Theme = &theme_arc;
        let p = theme.palette;

        let is_narrow = user.is_narrow || meta.compact;
        let window_vis = resolve_window_col_mask(
            user.col_visible,
            user.vis_col_map,
            user.vis_col_count,
            meta.visible_cols,
        );
        if user.force_layout_sync
            || (!is_narrow && meta.cols_window_changed)
            || self.last_narrow != is_narrow
            || self.last_kind_has_badge != Some(user.kind_has_badge)
            || (!is_narrow && self.last_col_vis != window_vis)
        {
            self.sync_mode_and_wide_columns(
                ctx.window,
                theme,
                is_narrow,
                user.active_cols,
                &window_vis,
                user.col_widths,
                user.kind_has_badge,
            );
        }
        self.last_key = Some(row.key);

        if is_narrow {
            if let Some(bt) = &row.badge_text {
                if !self.last_narrow_badge_vis {
                    self.last_narrow_badge_vis = true;
                    let _ = ctx
                        .window
                        .set_node_opacity_paint_only(self.narrow_badge_root, 1.0);
                }
                sync_pill_badge(
                    ctx.window,
                    theme,
                    self.narrow_badge_root,
                    &mut self.narrow_badge_text,
                    &mut self.last_narrow_badge_tone,
                    bt.as_str(),
                    row.badge_tone,
                );
            } else if self.last_narrow_badge_vis {
                self.last_narrow_badge_vis = false;
                let _ = ctx
                    .window
                    .set_node_opacity_paint_only(self.narrow_badge_root, 0.0);
            }
            self.narrow_primary.set_text_and_color(
                ctx.window,
                row.narrow_primary.as_str(),
                p.text_primary,
            );
            self.narrow_secondary.set_text_and_color(
                ctx.window,
                row.narrow_secondary.as_str(),
                p.text_muted,
            );
            self.narrow_right_top.set_text_and_color(
                ctx.window,
                row.narrow_right_top.as_str(),
                row.narrow_right_tone.color(theme),
            );
            self.narrow_right_bot.set_text_and_color(
                ctx.window,
                row.narrow_right_bot.as_str(),
                p.text_muted,
            );
        } else {
            if user.kind_has_badge {
                if let Some(bt) = &row.badge_text {
                    if !self.last_wide_badge_vis {
                        self.last_wide_badge_vis = true;
                        let _ = ctx
                            .window
                            .set_node_opacity_paint_only(self.wide_badge_root, 1.0);
                    }
                    sync_pill_badge(
                        ctx.window,
                        theme,
                        self.wide_badge_root,
                        &mut self.wide_badge_text,
                        &mut self.last_wide_badge_tone,
                        bt.as_str(),
                        row.badge_tone,
                    );
                } else if self.last_wide_badge_vis {
                    self.last_wide_badge_vis = false;
                    let _ = ctx
                        .window
                        .set_node_opacity_paint_only(self.wide_badge_root, 0.0);
                }
            }
            for col_idx in 0..MAX_TABLE_COLS {
                if window_vis[col_idx] {
                    let def = user.active_cols.get(col_idx);
                    let role = if def.is_some_and(|d| d.is_numeric) {
                        TextRole::NumericCompact
                    } else {
                        TextRole::CompactLabel
                    };
                    let align = if def.is_some_and(|d| d.right_aligned) {
                        TextAlign::End
                    } else {
                        TextAlign::Start
                    };
                    let col = row.tones[col_idx].color(theme);
                    if self.last_cell_spec[col_idx] != Some((role, align)) {
                        self.last_cell_spec[col_idx] = Some((role, align));
                        self.wide_cells[col_idx].invalidate_style();
                        self.wide_cells[col_idx].set_text_content(
                            ctx.window,
                            TextContent::styled(
                                row.cells[col_idx].clone(),
                                single_line_ts(theme, role, col, align),
                            ),
                        );
                    } else {
                        self.wide_cells[col_idx].set_text_and_color(
                            ctx.window,
                            row.cells[col_idx].as_str(),
                            col,
                        );
                    }
                }
            }
        }
    }

    fn deactivate_slot(&mut self, window: &mut Window) {
        self.last_key = None;
        self.flash.reset(window, 0.0);
    }

    fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        let p = theme.palette;
        self.wide_badge_text
            .sync_theme(window, theme, p.text_secondary);
        self.last_wide_badge_tone = None;
        self.narrow_badge_text
            .sync_theme(window, theme, p.text_secondary);
        self.last_narrow_badge_tone = None;
        for c in &mut self.wide_cells {
            c.invalidate_style();
        }
        self.last_cell_spec = [None; MAX_TABLE_COLS];
        self.narrow_primary
            .sync_theme(window, theme, p.text_primary);
        self.narrow_secondary
            .sync_theme(window, theme, p.text_muted);
        self.narrow_right_top
            .sync_theme(window, theme, p.text_primary);
        self.narrow_right_bot
            .sync_theme(window, theme, p.text_muted);
    }
}

struct HoverCardFieldSlot {
    row: NodeId,
    label: RetainedTextHandle,
    value: RetainedTextHandle,
    visible: bool,
}

pub struct TableView {
    staking_strip: NodeId,
    staking_staked_lbl: RetainedTextHandle,
    staking_staked_val: RetainedTextHandle,
    staking_pending_lbl: RetainedTextHandle,
    staking_pending_val: RetainedTextHandle,
    staking_rewards_lbl: RetainedTextHandle,
    staking_rewards_val: RetainedTextHandle,
    staking_visible: bool,
    table: TableHandle<RowKey, MainTableRowSlot>,
    header_sep: Option<NodeId>,
    empty_label: RetainedTextHandle,
    empty_visible: bool,
    hover_card: PersistentHoverCardHandle,
    hc_title: RetainedTextHandle,
    hc_fields: [HoverCardFieldSlot; MAX_HOVER_FIELDS],
    last_hovered_key: Option<RowKey>,
    rows: VecDeque<TableRowData>,
    projected_indices: Vec<u32>,
    projected_keys: Vec<RowKey>,
    active_cols: Vec<TableColDef>,
    active_kind: Option<TableKind>,
    active_sort: Option<SortSpec>,
    col_widths: [f32; MAX_TABLE_COLS],
    col_visible: [bool; MAX_TABLE_COLS],
    vis_col_map: [usize; MAX_TABLE_COLS],
    vis_col_count: usize,
    viewport_w: f32,
    viewport_h: f32,
    viewport_w_override: Option<f32>,
    last_header_narrow: Option<bool>,
    last_layout_sig: u64,
    last_wide_cols_sig: u64,
    slots_layout_dirty: bool,
    prev_flash_keys: Vec<Option<RowKey>>,
    vis_flash_keys: Vec<Option<RowKey>>,
    flash_actions: Vec<SlotFlashAction>,
}

impl TableView {
    pub fn mount(
        parent: NodeId,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        actions: ActionSink,
        dispatcher: Dispatcher,
    ) -> Self {
        let theme = ctx.theme.clone();
        let (p, sp) = (theme.palette, theme.spacing);

        let staking_strip = ctx.mount_surface(
            parent,
            SurfaceRole::SectionCard,
            LayoutStyle::default().display_none(),
        );
        let meta_ts = single_line_ts(&theme, TextRole::Meta, p.text_muted, TextAlign::Start);
        let num_ts = single_line_ts(
            &theme,
            TextRole::NumericCompact,
            p.text_primary,
            TextAlign::Start,
        );
        let (staking_staked_lbl, staking_staked_val) = mount_staking_chip(
            ctx,
            staking_strip,
            lang.text("widget.hyperliquid_wallet.positions.staked_hype"),
            &meta_ts,
            &num_ts,
        );
        let (staking_pending_lbl, staking_pending_val) = mount_staking_chip(
            ctx,
            staking_strip,
            lang.text("widget.hyperliquid_wallet.positions.pending_unstake"),
            &meta_ts,
            &num_ts,
        );
        let (staking_rewards_lbl, staking_rewards_val) = mount_staking_chip(
            ctx,
            staking_strip,
            lang.text("widget.hyperliquid_wallet.positions.delegation_rewards"),
            &meta_ts,
            &num_ts,
        );

        let a_sort = Rc::clone(&actions);
        let d_sort = dispatcher.clone();
        let a_click = Rc::clone(&actions);
        let d_click = dispatcher.clone();
        let a_act = Rc::clone(&actions);
        let d_act = dispatcher.clone();
        let a_ctx = Rc::clone(&actions);
        let d_ctx = dispatcher.clone();
        let a_vsb = Rc::clone(&actions);
        let d_vsb = dispatcher.clone();
        let a_hsb = Rc::clone(&actions);
        let d_hsb = dispatcher.clone();
        let a_hov = Rc::clone(&actions);
        let d_hov = dispatcher.clone();
        let a_hov_move = Rc::clone(&actions);
        let d_hov_move = dispatcher.clone();

        let table_cfg =
            TableConfig::<RowKey>::new(lang.text("widget.names.hyperliquid_wallet"), Vec::new())
                .horizontal_scroll(true)
                .row_height(WIDE_ROW_H_PX)
                .header_height(HEADER_H_PX)
                .breakpoints(TableBreakpoints {
                    compact_below: Some(NARROW_BREAKPOINT_PX),
                    compact_row_height: Some(NARROW_CARD_H_PX),
                })
                .overscan(1)
                .hover_overlay(HoverOverlay::SingleRow)
                .padding_x(sp.sm.0)
                .col_gap(sp.xs.0)
                .on_sort(move |col_id, _dir| {
                    if let Some(col_idx) = COL_IDS.iter().position(|&id| id == col_id) {
                        push_action(&a_sort, &d_sort, ViewAction::TableSortColumn(col_idx as u8));
                    }
                })
                .on_click(move |key, _idx, kind| {
                    if matches!(kind, RowClickKind::Primary | RowClickKind::DoubleClick) {
                        push_action(&a_click, &d_click, ViewAction::TableRowClick(*key));
                    }
                })
                .on_activate(move |key, _idx| {
                    push_action(&a_act, &d_act, ViewAction::TableRowClick(*key));
                })
                .on_context_menu(move |key, _idx, pos| {
                    push_action(
                        &a_ctx,
                        &d_ctx,
                        ViewAction::TableRowContextMenu { key: *key, pos },
                    );
                })
                .on_scroll(move |off| {
                    push_action(&a_vsb, &d_vsb, ViewAction::TableScrollYTo(off));
                })
                .on_scroll_x(move |off| {
                    push_action(&a_hsb, &d_hsb, ViewAction::TableScrollXTo(off));
                })
                .on_hover(move |ev| match ev {
                    Some(hit) => {
                        push_action(
                            &a_hov,
                            &d_hov,
                            ViewAction::TableHoverChange {
                                key: Some(*hit.key),
                                point: Some(hit.cursor),
                            },
                        );
                    }
                    None => {
                        push_action(
                            &a_hov,
                            &d_hov,
                            ViewAction::TableHoverChange {
                                key: None,
                                point: None,
                            },
                        );
                    }
                })
                .on_hover_move(move |hit| {
                    push_action(
                        &a_hov_move,
                        &d_hov_move,
                        ViewAction::TableHoverMove {
                            key: *hit.key,
                            point: hit.cursor,
                        },
                    );
                });

        let table = Table::<RowKey, MainTableRowSlot>::mount(ctx, parent, table_cfg);
        if let Some(hdr) = table.header_node() {
            ctx.window.set_a11y(
                hdr,
                accesskit::Role::GenericContainer,
                SmolStr::new_static("Header"),
                None,
            );
        }
        let header_sep = ctx.window.children(table.root()).get(1).copied();

        let list_root = table.list_root();
        let a_vr = Rc::clone(&actions);
        let d_vr = dispatcher;
        ctx.window.on_layout_change(list_root, move |geom, _| {
            let w = geom.world_rect.size.width.0;
            let h = geom.world_rect.size.height.0;
            if w.is_finite() && h.is_finite() && w > 1.0 && h > 1.0 {
                push_action(
                    &a_vr,
                    &d_vr,
                    ViewAction::TableViewportResized {
                        width: w,
                        height: h,
                    },
                );
            }
        });

        let empty_ts = single_line_ts(&theme, TextRole::Meta, p.text_muted, TextAlign::Center);
        let empty_n = ctx.mount_text_styled(
            list_root,
            SmolStr::new_static(" "),
            empty_ts.clone(),
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(12.0))
                .width_percent(1.0)
                .height(px(28.0))
                .padding(LogicalEdges::xy(sp.lg, px(0.0))),
        );
        ctx.window.set_pointer_transparent(empty_n, true);
        ctx.window
            .set_motion_scalar(empty_n, PropertyKind::Opacity, 0.0);
        let empty_label = RetainedTextHandle::adopt(
            empty_n,
            RetainedTextMode::FixedBox,
            TextRole::Meta,
            SmolStr::new_static(" "),
            empty_ts,
        );

        let hc_title_cell: Rc<RefCell<Option<RetainedTextHandle>>> = Rc::new(RefCell::new(None));
        let hc_fields_cell: Rc<RefCell<Option<[HoverCardFieldSlot; MAX_HOVER_FIELDS]>>> =
            Rc::new(RefCell::new(None));
        let hct_ref = Rc::clone(&hc_title_cell);
        let hcf_ref = Rc::clone(&hc_fields_cell);
        let hover_card = HoverCard::cursor_follow()
            .width(px(236.0))
            .mount_persistent(ctx, move |c, root| {
                let t_ts = single_line_ts(
                    &c.theme,
                    TextRole::ControlLabel,
                    c.theme.palette.text_primary,
                    TextAlign::Start,
                );
                let tn = c.mount_text_styled(
                    root,
                    SmolStr::new_static(" "),
                    t_ts.clone(),
                    LayoutStyle::default().width_percent(1.0),
                );
                c.window.set_pointer_transparent(tn, true);
                *hct_ref.borrow_mut() = Some(RetainedTextHandle::adopt(
                    tn,
                    RetainedTextMode::FixedBox,
                    TextRole::ControlLabel,
                    SmolStr::new_static(" "),
                    t_ts,
                ));
                let l_ts = single_line_ts(
                    &c.theme,
                    TextRole::Meta,
                    c.theme.palette.text_muted,
                    TextAlign::Start,
                );
                let v_ts = single_line_ts(
                    &c.theme,
                    TextRole::NumericCompact,
                    c.theme.palette.text_primary,
                    TextAlign::End,
                );
                let fields: [HoverCardFieldSlot; MAX_HOVER_FIELDS] = std::array::from_fn(|_| {
                    let r = c.mount_box(
                        root,
                        LayoutStyle::default()
                            .row()
                            .width_percent(1.0)
                            .justify_between()
                            .gap(c.theme.spacing.sm, px(0.0)),
                        VisualStyle::default(),
                    );
                    c.window.set_pointer_transparent(r, true);
                    let ln = c.mount_text_styled(
                        r,
                        SmolStr::new_static(" "),
                        l_ts.clone(),
                        LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
                    );
                    c.window.set_pointer_transparent(ln, true);
                    let vn = c.mount_text_styled(
                        r,
                        SmolStr::new_static(" "),
                        v_ts.clone(),
                        LayoutStyle::default().flex_shrink(0.0),
                    );
                    c.window.set_pointer_transparent(vn, true);
                    HoverCardFieldSlot {
                        row: r,
                        label: RetainedTextHandle::adopt(
                            ln,
                            RetainedTextMode::FixedBox,
                            TextRole::Meta,
                            SmolStr::new_static(" "),
                            l_ts.clone(),
                        ),
                        value: RetainedTextHandle::adopt(
                            vn,
                            RetainedTextMode::FixedBox,
                            TextRole::NumericCompact,
                            SmolStr::new_static(" "),
                            v_ts.clone(),
                        ),
                        visible: true,
                    }
                });
                *hcf_ref.borrow_mut() = Some(fields);
            });
        let hc_title = hc_title_cell
            .borrow_mut()
            .take()
            .expect("table hover title");
        let hc_fields = hc_fields_cell
            .borrow_mut()
            .take()
            .expect("table hover fields");

        Self {
            staking_strip,
            staking_staked_lbl,
            staking_staked_val,
            staking_pending_lbl,
            staking_pending_val,
            staking_rewards_lbl,
            staking_rewards_val,
            staking_visible: false,
            table,
            header_sep,
            empty_label,
            empty_visible: false,
            hover_card,
            hc_title,
            hc_fields,
            last_hovered_key: None,
            rows: VecDeque::new(),
            projected_indices: Vec::new(),
            projected_keys: Vec::new(),
            active_cols: Vec::new(),
            active_kind: None,
            active_sort: None,
            col_widths: [0.0; MAX_TABLE_COLS],
            col_visible: [false; MAX_TABLE_COLS],
            vis_col_map: [0; MAX_TABLE_COLS],
            vis_col_count: 0,
            viewport_w: 640.0,
            viewport_h: 360.0,
            viewport_w_override: None,
            last_header_narrow: None,
            last_layout_sig: 0,
            last_wide_cols_sig: 0,
            slots_layout_dirty: false,
            prev_flash_keys: Vec::with_capacity(32),
            vis_flash_keys: Vec::with_capacity(32),
            flash_actions: Vec::with_capacity(32),
        }
    }

    pub const fn root(&self) -> NodeId {
        self.table.root()
    }

    pub const fn list_root(&self) -> NodeId {
        self.table.list_root()
    }

    pub fn scroll_y(&self) -> f32 {
        self.table.scroll_y()
    }

    pub fn scroll_x(&self) -> f32 {
        self.table.scroll_x()
    }

    pub fn projected_len(&self) -> usize {
        self.projected_indices.len()
    }

    pub fn current_projected_keys(&self) -> Vec<RowKey> {
        self.projected_indices
            .iter()
            .filter_map(|&idx| self.rows.get(idx as usize).map(|r| r.key))
            .collect()
    }

    pub fn find_row(&self, key: RowKey) -> Option<&TableRowData> {
        self.rows.iter().find(|r| r.key == key)
    }

    pub fn projected_rows_for_csv(&self) -> (&[TableColDef], Vec<&TableRowData>) {
        let rows: Vec<&TableRowData> = self
            .projected_indices
            .iter()
            .filter_map(|&idx| self.rows.get(idx as usize))
            .collect();
        (&self.active_cols, rows)
    }

    pub fn set_viewport(&mut self, width: f32, height: f32) -> (bool, bool) {
        let mut w_changed = false;
        let mut h_changed = false;
        if width.is_finite() && width > 1.0 {
            if (self.viewport_w - width).abs() > 0.5 {
                self.last_layout_sig = 0;
                w_changed = true;
            }
            self.viewport_w = width;
        }
        if height.is_finite() && height > 1.0 {
            if (self.viewport_h - height).abs() > 0.5 {
                h_changed = true;
            }
            self.viewport_h = height;
        }
        (w_changed, h_changed)
    }

    pub fn set_viewport_hint(&mut self, table_size: Option<(f32, f32)>, is_narrow: bool) {
        let clean =
            table_size.filter(|(w, h)| w.is_finite() && *w > 1.0 && h.is_finite() && *h > 1.0);
        self.viewport_w_override = clean.map(|(w, _)| w);
        let list_h = clean.map(|(_, h)| {
            let hdr_h = if is_narrow { 0.0 } else { HEADER_H_PX + 1.0 };
            (h - hdr_h).max(1.0)
        });
        if let Some((w, _)) = clean {
            if (self.viewport_w - w).abs() > 0.5 {
                self.viewport_w = w;
                self.last_layout_sig = 0;
            }
            if let Some(lh) = list_h {
                self.viewport_h = lh;
            }
        }
        self.table.set_viewport_hint(clean, list_h);
    }

    pub fn set_scroll_y(&mut self, window: &mut Window, y: f32) {
        self.table.set_scroll_y(window, y);
    }

    pub fn set_scroll_x(&mut self, window: &mut Window, x: f32) {
        self.table.set_scroll_x(window, x);
    }

    pub fn set_data_and_project(
        &mut self,
        window: &mut Window,
        kind: TableKind,
        cols: Vec<TableColDef>,
        rows: Vec<TableRowData>,
        sort: SortSpec,
        query: &str,
        scratch: &mut ProjectionScratch,
    ) {
        let kind_changed = self.active_kind != Some(kind);
        self.active_kind = Some(kind);
        self.active_cols = cols;
        self.rows = VecDeque::from(rows);
        self.active_sort = Some(sort);
        if kind_changed {
            self.table.set_scroll_y(window, 0.0);
            self.table.set_scroll_x(window, 0.0);
        }
        self.reproject_only(sort, query, scratch);
    }

    pub fn update_values_preserving_order(
        &mut self,
        rows: Vec<TableRowData>,
        sort: SortSpec,
        query: &str,
        allow_resort: bool,
        scratch: &mut ProjectionScratch,
    ) {
        let same_keys = self.rows.len() == rows.len()
            && self
                .rows
                .iter()
                .zip(rows.iter())
                .all(|(a, b)| a.key == b.key);
        self.rows = VecDeque::from(rows);
        if !same_keys || (allow_resort && !scratch.hover_frozen) {
            self.reproject_only(sort, query, scratch);
        }
    }

    pub fn prepend_live_feed_rows(
        &mut self,
        new_rows: Vec<TableRowData>,
        cap: usize,
        sort: SortSpec,
        query: &str,
        scratch: &mut ProjectionScratch,
    ) {
        if new_rows.is_empty() {
            return;
        }
        let added = new_rows.len();
        let was_descending = query.is_empty()
            && !scratch.hover_frozen
            && sort.column == 0
            && sort.direction == SortDirection::Desc
            && self.active_sort == Some(sort)
            && self.projected_indices.len() == self.rows.len();
        let new_descending = was_descending
            && new_rows.windows(2).all(|w| {
                w[0].sort_keys[0].cmp_with(w[1].sort_keys[0], SortDirection::Desc)
                    != std::cmp::Ordering::Greater
            })
            && match (new_rows.last(), self.rows.front()) {
                (Some(last_new), Some(first_old)) => {
                    last_new.sort_keys[0].cmp_with(first_old.sort_keys[0], SortDirection::Desc)
                        != std::cmp::Ordering::Greater
                }
                _ => true,
            };
        if self.rows.capacity() < cap {
            self.rows.reserve(cap - self.rows.len());
        }
        let keep_old = cap.saturating_sub(added);
        self.rows.truncate(keep_old);
        for row in new_rows.into_iter().rev() {
            if self.rows.len() < cap {
                self.rows.push_front(row);
            }
        }
        if new_descending {
            bump_counter(|c| c.sort_recomputes += 1);
            self.active_sort = Some(sort);
            let len = self.rows.len();
            if self.projected_indices.len() != len {
                self.projected_indices.clear();
                self.projected_indices.extend(0..len as u32);
            }
        } else {
            self.reproject_only(sort, query, scratch);
        }
    }

    pub fn reproject_only(&mut self, sort: SortSpec, query: &str, scratch: &mut ProjectionScratch) {
        if !scratch.hover_frozen {
            bump_counter(|c| c.sort_recomputes += 1);
        }
        self.active_sort = Some(sort);
        let col = (sort.column as usize).min(MAX_TABLE_COLS - 1);
        let needle = scratch.prepare_needle(query).to_vec();
        let slice = self.rows.make_contiguous();
        let indices = scratch.project_indices(
            slice,
            |r| {
                needle.is_empty() || ascii_contains_ignore_case(r.search_haystack.as_str(), &needle)
            },
            |r| r.key,
            |r| r.sort_keys[col],
            sort.direction,
        );
        self.projected_indices.clear();
        self.projected_indices.extend_from_slice(indices);
    }

    pub fn sync_staking_summary(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        data: &StakingSummaryData,
    ) {
        if self.staking_visible != data.visible {
            self.staking_visible = data.visible;
            let sp = theme.spacing;
            let _ = window.set_layout_style(
                self.staking_strip,
                if data.visible {
                    LayoutStyle::default()
                        .row()
                        .width_percent(1.0)
                        .align_center()
                        .gap(sp.lg, px(0.0))
                        .padding(LogicalEdges::xy(sp.sm, sp.xs))
                        .margin(LogicalEdges::xy(sp.sm, sp.xs))
                        .flex_shrink(0.0)
                } else {
                    LayoutStyle::default().display_none()
                },
            );
        }
        if data.visible {
            self.staking_staked_val
                .set_text(window, data.staked_hype.as_str());
            self.staking_pending_val
                .set_text(window, data.pending_unstake.as_str());
            self.staking_rewards_val
                .set_text(window, data.rewards_usd.as_str());
        }
    }

    pub fn sync_layout_and_header(
        &mut self,
        ctx: &mut UiContext<'_>,
        width_tier: WidthTier,
        lang: &LanguageState,
        sync_slots: bool,
    ) {
        let theme_arc = Arc::clone(&ctx.theme);
        let theme: &Theme = &theme_arc;
        let vp_w = if let Some(hint_w) = self.viewport_w_override {
            hint_w
        } else {
            let vp_rect = ctx.window.node_screen_rect(self.table.list_root());
            if vp_rect.size.width.0 > 1.0 {
                vp_rect.size.width.0
            } else {
                self.viewport_w.max(200.0)
            }
        };
        let mut slot_count = 0usize;
        self.table.for_each_slot_mut(|_| slot_count += 1);
        let sig_w = if width_tier == WidthTier::Narrow {
            0u64
        } else {
            (vp_w.round() as u64) & 0xFFFF
        };
        let mut sig = sig_w
            ^ ((width_tier as u64) << 16)
            ^ (self.active_kind.map_or(0xFFu64, |k| k as u64) << 20)
            ^ ((self.active_cols.len() as u64) << 28)
            ^ (u64::from(lang.current() as u8) << 36)
            ^ ((theme.config.market_scheme as u64) << 44)
            ^ ((slot_count as u64) << 48);
        if let Some(s) = self.active_sort {
            sig ^= (u64::from(s.column) << 56) ^ ((s.direction as u64) << 62);
        }
        for (i, c) in self.active_cols.iter().take(MAX_TABLE_COLS).enumerate() {
            sig = sig.rotate_left(3)
                ^ (c.min_w.to_bits() as u64)
                ^ ((c.label_key.len() as u64) << (i * 2))
                ^ (u64::from(c.is_numeric) << 1)
                ^ u64::from(c.right_aligned);
            if let Some(&b) = c.label_key.as_bytes().last() {
                sig ^= u64::from(b);
            }
        }
        if sig != 0 && self.last_layout_sig == sig {
            return;
        }
        self.last_layout_sig = sig;

        let is_narrow = width_tier == WidthTier::Narrow;
        if self.last_header_narrow != Some(is_narrow) {
            self.last_header_narrow = Some(is_narrow);
            if let Some(hdr) = self.table.header_node() {
                let _ = ctx.window.set_layout_style(
                    hdr,
                    if is_narrow {
                        LayoutStyle::default().display_none()
                    } else {
                        LayoutStyle::default()
                            .row()
                            .width_percent(1.0)
                            .height(px(HEADER_H_PX))
                            .flex_shrink(0.0)
                            .overflow_hidden()
                    },
                );
            }
            if let Some(sep) = self.header_sep {
                let _ = ctx.window.set_layout_style(
                    sep,
                    if is_narrow {
                        LayoutStyle::default().display_none()
                    } else {
                        LayoutStyle::default()
                            .width_percent(1.0)
                            .height(px(1.0))
                            .flex_shrink(0.0)
                    },
                );
            }
        }

        let sp = theme.spacing;
        let usable_w = (vp_w - sp.sm.0 * 2.0).max(160.0);

        self.col_widths = [0.0; MAX_TABLE_COLS];
        self.col_visible = [false; MAX_TABLE_COLS];
        self.vis_col_map = [0; MAX_TABLE_COLS];
        self.vis_col_count = 0;

        let tr = lang.translate();
        let mut col_specs = Vec::with_capacity(self.active_cols.len());

        if !is_narrow {
            let mut active_min_sum = 0.0f32;
            let mut vis_count = 0usize;
            for (i, def) in self.active_cols.iter().take(MAX_TABLE_COLS).enumerate() {
                let show = match width_tier {
                    WidthTier::Wide => true,
                    WidthTier::Medium => def.show_medium,
                    WidthTier::Narrow => false,
                };
                self.col_visible[i] = show;
                if show {
                    active_min_sum += def.min_w;
                    self.vis_col_map[vis_count] = i;
                    vis_count += 1;
                }
            }
            self.vis_col_count = vis_count;
            let gap_total = sp.xs.0 * (vis_count.saturating_sub(1) as f32);
            let target_w = if width_tier == WidthTier::Wide {
                (active_min_sum + gap_total).max(usable_w)
            } else {
                usable_w
            };
            let extra = (target_w - active_min_sum - gap_total).max(0.0);
            let scale = if width_tier == WidthTier::Medium && active_min_sum + gap_total > usable_w
            {
                ((usable_w - gap_total).max(80.0) / active_min_sum.max(1.0)).min(1.0)
            } else {
                1.0
            };
            let extra_per_col = if vis_count > 0 {
                extra / (vis_count as f32)
            } else {
                0.0
            };
            for (i, def) in self.active_cols.iter().take(MAX_TABLE_COLS).enumerate() {
                if self.col_visible[i] {
                    let w = (def.min_w * scale + extra_per_col).max(40.0);
                    self.col_widths[i] = w;
                    let align = if def.right_aligned {
                        ColumnAlign::End
                    } else {
                        ColumnAlign::Start
                    };
                    col_specs.push(
                        ColumnSpec::fixed(COL_IDS[i], tr.text(def.label_key), w)
                            .align(align)
                            .sortable(def.sortable),
                    );
                }
            }
        } else {
            self.table.set_scroll_x(ctx.window, 0.0);
        }

        if !is_narrow {
            if self.last_wide_cols_sig != sig {
                self.last_wide_cols_sig = sig;
                self.table.set_columns(ctx, col_specs, 0);
            }
            let sort_state = self.active_sort.and_then(|s| {
                let idx = s.column as usize;
                if idx < MAX_TABLE_COLS && self.col_visible[idx] {
                    Some(TableSortState {
                        column_id: COL_IDS[idx],
                        direction: match s.direction {
                            SortDirection::Asc => TableSortDirection::Asc,
                            SortDirection::Desc => TableSortDirection::Desc,
                        },
                    })
                } else {
                    None
                }
            });
            self.table.set_sort(ctx, sort_state);
        }

        if !sync_slots {
            self.slots_layout_dirty = true;
            return;
        }
        self.slots_layout_dirty = false;
        let kind_has_badge = table_kind_has_badge(self.active_kind);
        let vis_cols = if self.viewport_w_override.is_some() && !is_narrow {
            VisibleCols {
                start: 0,
                count: self.vis_col_count,
                sub_x: 0.0,
            }
        } else {
            self.table.visible_cols()
        };
        let window_vis = resolve_window_col_mask(
            &self.col_visible,
            &self.vis_col_map,
            self.vis_col_count,
            vis_cols,
        );
        let active_cols = &self.active_cols;
        let col_widths = &self.col_widths;
        self.table.for_each_visible_slot_mut(|_, slot| {
            slot.sync_mode_and_wide_columns(
                ctx.window,
                theme,
                is_narrow,
                active_cols,
                &window_vis,
                col_widths,
                kind_has_badge,
            );
        });
    }

    pub fn sync_viewport_and_rows(
        &mut self,
        ctx: &mut UiContext<'_>,
        flash: &mut TickFlashTracker,
        width_tier: WidthTier,
        empty_key: &str,
        now_s: f64,
        lang: &LanguageState,
    ) {
        let is_narrow = width_tier == WidthTier::Narrow;
        let total_rows = self.projected_indices.len();
        let show_empty = total_rows == 0;
        if self.empty_visible != show_empty {
            self.empty_visible = show_empty;
            ctx.window.set_motion_scalar(
                self.empty_label.node(),
                PropertyKind::Opacity,
                if show_empty { 1.0 } else { 0.0 },
            );
        }

        let kind_has_badge = table_kind_has_badge(self.active_kind);
        if show_empty {
            let empty_txt = lang.text(empty_key);
            self.empty_label.set_text(ctx.window, empty_txt.as_str());
            let vp_h = ctx
                .window
                .node_screen_rect(self.table.list_root())
                .size
                .height
                .0;
            let row_h = if is_narrow || self.table.is_compact() {
                NARROW_CARD_H_PX
            } else {
                WIDE_ROW_H_PX
            };
            let target_steady = if vp_h.is_finite() && vp_h > 1.0 {
                ((vp_h / row_h).ceil() as usize + 5).min(64)
            } else {
                0
            };
            let mut slot_count = 0usize;
            self.table.for_each_slot_mut(|_| slot_count += 1);
            if target_steady > slot_count {
                let dummy_keys: Vec<RowKey> = (0..target_steady as u64).map(RowKey).collect();
                let dummy_row = empty_dummy_row();
                let mut prewarm_ctx = MainTableBindCtx {
                    prewarm: true,
                    is_narrow,
                    force_layout_sync: false,
                    active_cols: &self.active_cols,
                    col_visible: &self.col_visible,
                    col_widths: &self.col_widths,
                    vis_col_map: &self.vis_col_map,
                    vis_col_count: self.vis_col_count,
                    kind_has_badge,
                };
                self.table
                    .sync_rows(ctx, &dummy_keys, |_| &dummy_row, &mut prewarm_ctx);
                self.table
                    .sync_rows(ctx, &[], |_| &dummy_row, &mut prewarm_ctx);
                let theme_arc = Arc::clone(&ctx.theme);
                let theme: &Theme = &theme_arc;
                let vis_cols = self.table.visible_cols();
                let window_vis = resolve_window_col_mask(
                    &self.col_visible,
                    &self.vis_col_map,
                    self.vis_col_count,
                    vis_cols,
                );
                let active_cols = &self.active_cols;
                let col_widths = &self.col_widths;
                let eff_narrow = is_narrow || self.table.is_compact();
                self.table.for_each_slot_mut(|slot| {
                    slot.sync_mode_and_wide_columns(
                        ctx.window,
                        theme,
                        eff_narrow,
                        active_cols,
                        &window_vis,
                        col_widths,
                        kind_has_badge,
                    );
                });
                return;
            }
            let mut bind_ctx = MainTableBindCtx {
                prewarm: false,
                is_narrow,
                force_layout_sync: false,
                active_cols: &self.active_cols,
                col_visible: &self.col_visible,
                col_widths: &self.col_widths,
                vis_col_map: &self.vis_col_map,
                vis_col_count: self.vis_col_count,
                kind_has_badge,
            };
            let rows = &self.rows;
            self.table
                .sync_rows(ctx, &[], |idx| &rows[idx], &mut bind_ctx);
            return;
        }

        self.projected_keys.clear();
        self.projected_keys.extend(
            self.projected_indices
                .iter()
                .map(|&idx| self.rows[idx as usize].key),
        );

        self.prev_flash_keys.clear();
        self.table.for_each_slot_mut(|slot| {
            self.prev_flash_keys.push(slot.last_key);
        });
        let prev_slot_count = self.prev_flash_keys.len();

        let force_layout_sync = std::mem::take(&mut self.slots_layout_dirty);
        let mut bind_ctx = MainTableBindCtx {
            prewarm: false,
            is_narrow,
            force_layout_sync,
            active_cols: &self.active_cols,
            col_visible: &self.col_visible,
            col_widths: &self.col_widths,
            vis_col_map: &self.vis_col_map,
            vis_col_count: self.vis_col_count,
            kind_has_badge,
        };
        let rows = &self.rows;
        let projected_indices = &self.projected_indices;
        self.table.sync_rows(
            ctx,
            &self.projected_keys,
            |vis_idx| &rows[projected_indices[vis_idx] as usize],
            &mut bind_ctx,
        );

        let theme_arc = Arc::clone(&ctx.theme);
        let theme: &Theme = &theme_arc;

        self.vis_flash_keys.clear();
        self.table.for_each_slot_mut(|slot| {
            self.vis_flash_keys.push(slot.last_key);
        });
        let cur_slot_count = self.vis_flash_keys.len();
        if cur_slot_count != prev_slot_count {
            let vis_cols = self.table.visible_cols();
            let window_vis = resolve_window_col_mask(
                &self.col_visible,
                &self.vis_col_map,
                self.vis_col_count,
                vis_cols,
            );
            let active_cols = &self.active_cols;
            let col_widths = &self.col_widths;
            let eff_narrow = is_narrow || self.table.is_compact();
            self.table.for_each_slot_mut(|slot| {
                slot.sync_mode_and_wide_columns(
                    ctx.window,
                    theme,
                    eff_narrow,
                    active_cols,
                    &window_vis,
                    col_widths,
                    kind_has_badge,
                );
            });
        }
        if self.prev_flash_keys.len() < cur_slot_count {
            self.prev_flash_keys.resize(cur_slot_count, None);
        }

        let reduce_motion = ctx.window.reduce_motion() || theme.config.reduce_motion;
        flash.reconcile_slots(
            &self.vis_flash_keys,
            &self.prev_flash_keys,
            now_s,
            reduce_motion,
            &mut self.flash_actions,
        );
        let mut action_idx = 0usize;
        self.table.for_each_slot_mut(|slot| {
            if let Some(&action) = self.flash_actions.get(action_idx) {
                apply_row_flash_action(ctx.window, &mut slot.flash, theme, action);
            }
            action_idx += 1;
        });
    }

    pub fn move_hover_card(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        key: RowKey,
        point: LogicalPoint,
    ) {
        if !(point.x.0.is_finite() && point.y.0.is_finite()) {
            self.last_hovered_key = None;
            self.hover_card.hide(window, theme);
            return;
        }
        if self.last_hovered_key == Some(key) && self.hover_card.is_visible() {
            self.hover_card.move_to(window, point, theme);
            return;
        }
        self.sync_hover_card(window, theme, Some(key), Some(point));
    }

    pub fn sync_hover_card(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        key: Option<RowKey>,
        point: Option<LogicalPoint>,
    ) {
        let Some(rk) = key else {
            self.last_hovered_key = None;
            self.hover_card.hide(window, theme);
            return;
        };
        let Some(pos) = point.filter(|p| p.x.0.is_finite() && p.y.0.is_finite()) else {
            self.last_hovered_key = None;
            self.hover_card.hide(window, theme);
            return;
        };
        if self.last_hovered_key == Some(rk) && self.hover_card.is_visible() {
            self.hover_card.move_to(window, pos, theme);
            return;
        }
        if self.last_hovered_key != Some(rk) {
            if let Some(row) = self.rows.iter().find(|r| r.key == rk) {
                self.last_hovered_key = Some(rk);
                self.hc_title.set_text(window, row.hover_title.as_str());
                for (slot, (lbl, val)) in self.hc_fields.iter_mut().zip(row.hover_fields.iter()) {
                    let show = !lbl.is_empty();
                    if slot.visible != show {
                        slot.visible = show;
                        let _ = window.set_layout_style(
                            slot.row,
                            if show {
                                LayoutStyle::default()
                                    .row()
                                    .width_percent(1.0)
                                    .justify_between()
                                    .gap(theme.spacing.sm, px(0.0))
                            } else {
                                LayoutStyle::default().display_none()
                            },
                        );
                    }
                    if show {
                        slot.label.set_text(window, lbl.as_str());
                        slot.value.set_text(window, val.as_str());
                    }
                }
            } else {
                self.last_hovered_key = None;
                self.hover_card.hide(window, theme);
                return;
            }
        }
        self.hover_card.show_at_point(window, pos, None, theme);
    }

    pub fn on_theme_or_locale(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        lang: &LanguageState,
    ) {
        self.last_layout_sig = 0;
        self.last_wide_cols_sig = 0;
        let p = theme.palette;
        let tr = lang.translate();
        self.staking_staked_lbl.set_text_content(
            window,
            TextContent::styled(
                tr.text("widget.hyperliquid_wallet.positions.staked_hype"),
                single_line_ts(theme, TextRole::Meta, p.text_muted, TextAlign::Start),
            ),
        );
        self.staking_pending_lbl.set_text_content(
            window,
            TextContent::styled(
                tr.text("widget.hyperliquid_wallet.positions.pending_unstake"),
                single_line_ts(theme, TextRole::Meta, p.text_muted, TextAlign::Start),
            ),
        );
        self.staking_rewards_lbl.set_text_content(
            window,
            TextContent::styled(
                tr.text("widget.hyperliquid_wallet.positions.delegation_rewards"),
                single_line_ts(theme, TextRole::Meta, p.text_muted, TextAlign::Start),
            ),
        );
        self.table.sync_theme(window, theme);
        self.hover_card.apply_theme(window, theme);
        self.hc_title.invalidate_style();
        for f in &mut self.hc_fields {
            f.label.invalidate_style();
            f.value.invalidate_style();
        }
    }

    pub fn unmount(&mut self, window: &mut Window) {
        self.hover_card.unmount(window);
    }
}

fn empty_dummy_row() -> TableRowData {
    TableRowData {
        key: RowKey(0),
        wallet: EvmAddress::from_bytes([0u8; 20]),
        listing: None,
        coin: None,
        tx_hash: None,
        search_haystack: SmolStr::default(),
        cells: std::array::from_fn(|_| SmolStr::default()),
        tones: [CellTone::Primary; MAX_TABLE_COLS],
        badge_text: None,
        badge_tone: BadgeTone::Neutral,
        narrow_primary: SmolStr::default(),
        narrow_secondary: SmolStr::default(),
        narrow_right_top: SmolStr::default(),
        narrow_right_bot: SmolStr::default(),
        narrow_right_tone: CellTone::Primary,
        hover_title: SmolStr::default(),
        hover_fields: std::array::from_fn(|_| (SmolStr::default(), SmolStr::default())),
        sort_keys: [SortKey::U64(0); MAX_TABLE_COLS],
    }
}

const fn table_kind_has_badge(kind: Option<TableKind>) -> bool {
    matches!(
        kind,
        Some(
            TableKind::Perps
                | TableKind::OpenOrders
                | TableKind::Twap
                | TableKind::HistoricalOrders
                | TableKind::LiveFeed
                | TableKind::Fills
        )
    )
}

fn resolve_window_col_mask(
    col_visible: &[bool; MAX_TABLE_COLS],
    vis_col_map: &[usize; MAX_TABLE_COLS],
    vis_col_count: usize,
    visible_cols: VisibleCols,
) -> [bool; MAX_TABLE_COLS] {
    if vis_col_count == 0 || visible_cols.count == 0 {
        return *col_visible;
    }
    let start = visible_cols.start.min(vis_col_count);
    let end = start.saturating_add(visible_cols.count).min(vis_col_count);
    let mut mask = [false; MAX_TABLE_COLS];
    for &col_idx in &vis_col_map[start..end] {
        if col_idx < MAX_TABLE_COLS {
            mask[col_idx] = true;
        }
    }
    mask
}

fn mount_staking_chip(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    label: SmolStr,
    lbl_ts: &ui::text::shaper::TextStyle,
    val_ts: &ui::text::shaper::TextStyle,
) -> (RetainedTextHandle, RetainedTextHandle) {
    let col = ctx.mount_box(
        parent,
        LayoutStyle::default().column().gap(px(0.0), px(1.0)),
        VisualStyle::default(),
    );
    let ln = ctx.mount_text_styled(col, label.clone(), lbl_ts.clone(), LayoutStyle::default());
    let vn = ctx.mount_text_styled(
        col,
        SmolStr::new_static("—"),
        val_ts.clone(),
        LayoutStyle::default(),
    );
    (
        RetainedTextHandle::adopt(
            ln,
            RetainedTextMode::FixedBox,
            TextRole::Meta,
            label,
            lbl_ts.clone(),
        ),
        RetainedTextHandle::adopt(
            vn,
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            SmolStr::new_static("—"),
            val_ts.clone(),
        ),
    )
}

fn pill_badge_colors(theme: &Theme, tone: BadgeTone) -> (Color, Color) {
    let p = theme.palette;
    match tone {
        BadgeTone::Neutral => (p.text_secondary, p.control),
        BadgeTone::Accent => (p.accent, p.accent_soft),
        BadgeTone::Success => (p.success, p.success_soft),
        BadgeTone::Up => (p.market_up, p.market_up_soft),
        BadgeTone::Down => (p.market_down, p.market_down_soft),
        BadgeTone::Warning => (p.warning, p.warning_soft),
        BadgeTone::Danger => (p.danger, p.danger_soft),
        BadgeTone::Info => (p.info, p.info_soft),
    }
}

fn mount_pill_badge(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    theme: &Theme,
) -> (NodeId, RetainedTextHandle) {
    let (fg, bg) = pill_badge_colors(theme, BadgeTone::Neutral);
    let root = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .width(px(40.0))
            .height(px(16.0))
            .align_center()
            .justify_center()
            .flex_shrink(0.0),
        VisualStyle::default()
            .with_background(bg)
            .with_radius(theme.radius.base)
            .with_opacity(0.0),
    );
    ctx.window.set_pointer_transparent(root, true);
    let ts = single_line_ts(theme, TextRole::CompactLabel, fg, TextAlign::Center);
    let tn = ctx.mount_text_styled(
        root,
        SmolStr::new_static(" "),
        ts.clone(),
        LayoutStyle::default()
            .width(px(36.0))
            .height(px(14.0))
            .flex_shrink(0.0),
    );
    ctx.window.set_pointer_transparent(tn, true);
    (
        root,
        RetainedTextHandle::adopt(
            tn,
            RetainedTextMode::FixedBox,
            TextRole::CompactLabel,
            SmolStr::new_static(" "),
            ts,
        ),
    )
}

fn sync_pill_badge(
    window: &mut Window,
    theme: &Theme,
    root: NodeId,
    text: &mut RetainedTextHandle,
    last_tone: &mut Option<BadgeTone>,
    label: &str,
    tone: BadgeTone,
) {
    let (fg, bg) = pill_badge_colors(theme, tone);
    if *last_tone != Some(tone) {
        *last_tone = Some(tone);
        let _ = window.set_visual_style(
            root,
            VisualStyle::default()
                .with_background(bg)
                .with_radius(theme.radius.base),
        );
    }
    text.set_text_and_color(window, label, fg);
}

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use i18n::locale::Locale;
use kytrix_model::calendar::MarketSessionKind;
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    animation::{Easing, PropertyKind, RepeatMode},
    app::{LocalLayer, Window},
    chart::ChartContent,
    color::Color,
    controls::{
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
    theme::{IconSize, MarketColorScheme, TextRole, Theme},
    tree::{FocusPolicy, NodeId},
};
use widget::services::LanguageState;

use crate::{
    clock::format_hhmmss,
    config::{SortColumn, SortDirection, TableSort},
    engine::{MarketIndicesEngine, ProjectedRow},
    flash::{SlotFlashAction, TickFlashDirection, TickFlashTracker},
    format::{format_change_pct, format_price, format_session_state, format_signed_change},
    model::{CategoryIdx, MoveDirection, QuotaStatus, TopicIdx, session_badge_tone},
    scene::{SparklineCache, SparklineSlot},
    view::{
        actions::{ActionSink, DragSurfaceKind, ViewAction, push_action},
        text_sync::effective_height,
    },
};

const HEADER_H_PX: f32 = 28.0;
pub const ROW_H_PX: f32 = 36.0;
pub const CAT_HEADER_H_PX: f32 = 26.0;
const CELL_EDGE_INSET_PX: f32 = 2.0;
const ROW_PAD_LEFT_PX: f32 = 16.0;
const ROW_PAD_RIGHT_PX: f32 = 8.0;
const COL_GAP_PX: f32 = 6.0;
const PIN_COL_W_PX: f32 = 18.0;
const PIN_ICON_PX: f32 = 10.0;
const SPARK_COL_W_PX: f32 = 68.0;
const SPARK_DRAW_W_PX: f32 = 60.0;
const SPARK_DRAW_H_PX: f32 = 22.0;
const RANGE_COL_W_PX: f32 = 60.0;
const RANGE_DRAW_W_PX: f32 = 52.0;
const RANGE_DRAW_H_PX: f32 = 10.0;
const RANGE_TRACK_H_PX: f32 = 3.0;
const RANGE_DOT_PX: f32 = 5.0;
const PCT_COL_W_PX: f32 = 72.0;
const HL_COL_W_PX: f32 = 92.0;
const SESSION_COL_W_PX: f32 = 88.0;
const UPDATED_COL_W_PX: f32 = 70.0;
const DRAG_HANDLE_W_PX: f32 = 14.0;
const DRAG_INDICATOR_H_PX: f32 = 2.0;
const HOVER_ROW_OPACITY: f32 = 0.045;
const HOVER_EDGE_OPACITY: f32 = 0.42;
const ROW_OVERSCAN: usize = 2;

const QUOTE_COL_CORE: u8 = 1 << 0;
const QUOTE_COL_CHANGE: u8 = 1 << 1;
const QUOTE_COL_HL: u8 = 1 << 2;
const QUOTE_COL_RANGE: u8 = 1 << 3;
const QUOTE_COL_UPDATED: u8 = 1 << 4;

const TIER1_BREAKPOINT_PX: f32 = 440.0;
const TIER2_BREAKPOINT_PX: f32 = 620.0;
const TIER3_BREAKPOINT_PX: f32 = 820.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TableWidthTier {
    Compact,
    Narrow,
    Medium,
    Wide,
}

impl TableWidthTier {
    pub fn from_width(w: f32) -> Self {
        if w >= TIER3_BREAKPOINT_PX {
            Self::Wide
        } else if w >= TIER2_BREAKPOINT_PX {
            Self::Medium
        } else if w >= TIER1_BREAKPOINT_PX {
            Self::Narrow
        } else {
            Self::Compact
        }
    }

    pub const fn shows_column(self, col: TableColumn) -> bool {
        match col {
            TableColumn::Pin | TableColumn::Name | TableColumn::Latest | TableColumn::ChangePct => {
                true
            }
            TableColumn::Change | TableColumn::Session => !matches!(self, Self::Compact),
            TableColumn::HighLow | TableColumn::Sparkline => {
                matches!(self, Self::Medium | Self::Wide)
            }
            TableColumn::RangeBar | TableColumn::UpdatedAt => matches!(self, Self::Wide),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum TableColumn {
    Pin = 0,
    Name = 1,
    Latest = 2,
    Change = 3,
    ChangePct = 4,
    HighLow = 5,
    Sparkline = 6,
    RangeBar = 7,
    Session = 8,
    UpdatedAt = 9,
}

impl TableColumn {
    pub const ALL: [Self; 10] = [
        Self::Pin,
        Self::Name,
        Self::Latest,
        Self::Change,
        Self::ChangePct,
        Self::HighLow,
        Self::Sparkline,
        Self::RangeBar,
        Self::Session,
        Self::UpdatedAt,
    ];

    pub const fn index(self) -> usize {
        self as usize
    }

    pub const fn sort_column(self) -> Option<SortColumn> {
        match self {
            Self::Name => Some(SortColumn::Name),
            Self::Latest => Some(SortColumn::Latest),
            Self::Change => Some(SortColumn::Change),
            Self::ChangePct => Some(SortColumn::ChangePct),
            Self::Session => Some(SortColumn::Status),
            Self::UpdatedAt => Some(SortColumn::UpdatedAt),
            Self::Pin | Self::HighLow | Self::Sparkline | Self::RangeBar => None,
        }
    }

    pub const fn is_right_aligned(self) -> bool {
        matches!(
            self,
            Self::Latest | Self::Change | Self::ChangePct | Self::HighLow | Self::UpdatedAt
        )
    }

    pub const fn header_key(self) -> Option<&'static str> {
        match self {
            Self::Pin => None,
            Self::Name => Some("widget.market_indices.index"),
            Self::Latest => Some("widget.market_indices.latest"),
            Self::Change => Some("widget.market_indices.change"),
            Self::ChangePct => Some("widget.market_indices.change_percent"),
            Self::HighLow => Some("widget.market_indices.high_low"),
            Self::Sparkline => Some("widget.market_indices.sparkline"),
            Self::RangeBar => Some("widget.market_indices.range"),
            Self::Session => Some("widget.market_indices.sort.status"),
            Self::UpdatedAt => Some("widget.market_indices.updated_at"),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum TableLayoutRow {
    CategoryHeader {
        category: CategoryIdx,
        count: usize,
        collapsed: bool,
        y: f32,
    },
    Item {
        topic: TopicIdx,
        band_idx: usize,
        y: f32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SlotKind {
    Hidden,
    CategoryHeader,
    Item,
}

struct HeaderColDom {
    col: TableColumn,
    root: NodeId,
    label: Option<NodeId>,
    sort_icon: Option<NodeId>,
    last_text: SmolStr,
    last_sort: Option<SortDirection>,
}

pub struct TableRowSlot {
    flash_bar: NodeId,
    row_node: NodeId,
    cat_box: NodeId,
    cat_chevron: NodeId,
    cat_title_lbl: NodeId,
    cat_count_lbl: NodeId,
    item_box: NodeId,
    cells: [NodeId; 10],
    pin_icon: NodeId,
    name_lbl: NodeId,
    code_lbl: NodeId,
    compare_dot: NodeId,
    overflow_dot: NodeId,
    latest_lbl: NodeId,
    change_lbl: NodeId,
    pct_lbl: NodeId,
    high_lbl: NodeId,
    low_lbl: NodeId,
    range_na_lbl: NodeId,
    range_overlay_wrap: NodeId,
    range_track: NodeId,
    range_dot: NodeId,
    session_badge: BadgeHandle,
    updated_lbl: NodeId,
    slot_kind: SlotKind,
    bound_topic: Option<TopicIdx>,
    last_tier: Option<TableWidthTier>,
    quote_synced_cols: u8,
    last_cat_collapsed: Option<bool>,
    last_cat_title: SmolStr,
    last_cat_count: usize,
    last_pinned: Option<bool>,
    last_compare: Option<bool>,
    last_overflow: Option<bool>,
    last_name: SmolStr,
    last_code: SmolStr,
    last_latest: SmolStr,
    last_change: SmolStr,
    last_pct: SmolStr,
    last_high: SmolStr,
    last_low: SmolStr,
    last_updated: SmolStr,
    last_range_na: Option<bool>,
    last_range_x: Option<f32>,
    last_range_dot_col: Option<Color>,
    last_price_color: Option<Color>,
    last_change_color: Option<Color>,
    last_pct_color: Option<Color>,
    last_hl_colors: Option<(Color, Color)>,
    last_updated_color: Option<Color>,
    last_hl_key: Option<(u64, u64, u8, u8)>,
    last_ts_key: Option<(i64, i32)>,
    last_session: Option<(MarketSessionKind, Locale)>,
    last_quote_ver: u64,
    last_scheme: Option<MarketColorScheme>,
    last_offset_secs: i32,
    last_is_zh: bool,
    last_eff_h: f32,
    last_flash_y: f32,
    last_span_local_y: f32,
    last_span_h: f32,
    last_span_input_y: f32,
    last_span_dpr: f32,
    flash_active: bool,
}

impl TableRowSlot {
    pub const fn row_node(&self) -> NodeId {
        self.row_node
    }

    pub const fn cells(&self) -> &[NodeId; 10] {
        &self.cells
    }

    pub const fn pin_icon(&self) -> NodeId {
        self.pin_icon
    }

    pub const fn high_lbl(&self) -> NodeId {
        self.high_lbl
    }

    pub const fn low_lbl(&self) -> NodeId {
        self.low_lbl
    }

    pub const fn range_na_lbl(&self) -> NodeId {
        self.range_na_lbl
    }

    pub const fn range_overlay_wrap(&self) -> NodeId {
        self.range_overlay_wrap
    }

    pub const fn range_track(&self) -> NodeId {
        self.range_track
    }

    pub const fn range_dot(&self) -> NodeId {
        self.range_dot
    }
}

struct TableLiveLayout {
    visible: bool,
    width_tier: TableWidthTier,
    tier_applied: bool,
    applied_row_count: usize,
    header_col_nodes: [NodeId; 10],
    chart_col_nodes: [NodeId; 10],
    row_cell_nodes: Vec<[NodeId; 10]>,
    row_item_visible: Vec<bool>,
    last_geom: (f32, f32, f32, f32),
}

#[derive(Clone, Copy, Debug)]
struct PendingTableClick {
    row_idx: usize,
    in_pin_col: bool,
}

#[derive(Clone, Copy, Debug)]
struct ActiveTableDrag {
    source_vis_pos: usize,
    band_start: usize,
    band_end: usize,
    slot_origin_x: f32,
    slot_origin_y: f32,
    last_target: usize,
    last_rect: [f32; 4],
}

struct TableSharedInteraction {
    layout_rows: Vec<TableLayoutRow>,
    item_y_positions: Vec<f32>,
    can_drag_bands: Vec<bool>,
    eff_row_h: f32,
    eff_cat_h: f32,
    viewport_w: f32,
    viewport_h: f32,
    scroll_px: f32,
    max_scroll_px: f32,
    hovered_row_idx: Option<usize>,
    hovered_topic: Option<TopicIdx>,
    hover_dirty: bool,
    pending_click: Option<PendingTableClick>,
    active_drag: bool,
    drag_info: Option<ActiveTableDrag>,
    dragging_flag: Rc<Cell<bool>>,
}

impl Default for TableSharedInteraction {
    fn default() -> Self {
        Self {
            layout_rows: Vec::new(),
            item_y_positions: Vec::with_capacity(64),
            can_drag_bands: Vec::new(),
            eff_row_h: ROW_H_PX,
            eff_cat_h: CAT_HEADER_H_PX,
            viewport_w: 0.0,
            viewport_h: 0.0,
            scroll_px: 0.0,
            max_scroll_px: 0.0,
            hovered_row_idx: None,
            hovered_topic: None,
            hover_dirty: false,
            pending_click: None,
            active_drag: false,
            drag_info: None,
            dragging_flag: Rc::new(Cell::new(false)),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct TableSyncOptions {
    pub scroll_px: f32,
    pub now_s: f64,
    pub reduce_motion: bool,
    pub offset: UtcOffset,
    pub dragging: Option<(TopicIdx, usize, usize, usize)>,
    pub stage_size: LogicalSize,
}

pub struct TableViewDom {
    root: NodeId,
    header_row: NodeId,
    header_cols: Vec<HeaderColDom>,
    header_divider: NodeId,
    table_slot: NodeId,
    backdrop_layer: NodeId,
    chart_columns_layer: NodeId,
    hover_veil: NodeId,
    hover_edge: NodeId,
    drag_source_scrim: NodeId,
    drag_indicator: NodeId,
    table_chart_canvas: NodeId,
    rows_layer: NodeId,
    hover_drag_handle: NodeId,
    hover_drag_icon: NodeId,
    empty_wrap: NodeId,
    empty_title_node: NodeId,
    scrollbar: OverlayScrollbarHandle,
    row_slots: Vec<TableRowSlot>,
    visible_topics_scratch: Vec<Option<TopicIdx>>,
    prev_topics_scratch: Vec<Option<TopicIdx>>,
    rows_snapshot_scratch: Vec<TableLayoutRow>,
    flash_actions_scratch: Vec<SlotFlashAction>,
    spark_slots_scratch: Vec<SparklineSlot>,
    chart_content_scratch: ChartContent,
    chart_has_content: bool,
    chart_version: u64,
    last_chart_sig: u64,
    last_proj_ver: u64,
    last_data_ver: u64,
    last_sync_locale: Option<Locale>,
    last_sync_scheme: Option<MarketColorScheme>,
    last_sync_offset: Option<i32>,
    last_sync_vp_h: f32,
    last_sync_scroll_px: f32,
    all_slots_wide_synced: bool,
    any_row_flash: bool,
    last_header_sort: Option<TableSort>,
    last_header_locale: Option<Locale>,
    last_hover_scroll_px: f32,
    last_sb_vp_h: f32,
    last_sb_content_h: f32,
    last_sb_scroll_px: f32,
    width_tier: TableWidthTier,
    total_content_h: f32,
    viewport_size: LogicalSize,
    last_rows_translate_y: f32,
    last_dpr: f32,
    hover_visible: bool,
    last_hover_y: f32,
    last_hover_edge_y: f32,
    drag_handle_visible: bool,
    last_drag_handle_y: f32,
    drag_scrim_visible: bool,
    last_drag_scrim_y: f32,
    drag_indicator_visible: bool,
    last_drag_rect: Option<[f32; 4]>,
    empty_visible: bool,
    last_empty_text: SmolStr,
    shared: Rc<RefCell<TableSharedInteraction>>,
    live: Rc<RefCell<TableLiveLayout>>,
    actions: ActionSink,
    dispatcher: Dispatcher,
    visible: bool,
}

impl TableViewDom {
    pub const ROW_H_PX: f32 = ROW_H_PX;
    pub const CAT_HEADER_H_PX: f32 = CAT_HEADER_H_PX;

    pub fn mount(
        parent: NodeId,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        actions: &ActionSink,
        dispatcher: &Dispatcher,
    ) -> Self {
        let p = ctx.theme.palette;
        let dpr = current_dpr(ctx.window);
        let eff_row_h = effective_height(ROW_H_PX, dpr);
        let eff_cat_h = effective_height(CAT_HEADER_H_PX, dpr);
        let eff_edge_h = effective_height(1.0, dpr);
        let shared = Rc::new(RefCell::new(TableSharedInteraction {
            eff_row_h,
            eff_cat_h,
            ..TableSharedInteraction::default()
        }));

        let root = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.set_a11y(
            root,
            accesskit::Role::Grid,
            lang.text("widget.market_indices.table"),
            None,
        );

        let initial_tier = TableWidthTier::from_width(ctx.window.viewport().width.0);
        let header_row = ctx.mount_box(root, row_bar_layout(HEADER_H_PX), VisualStyle::default());
        ctx.set_a11y(header_row, accesskit::Role::Row, "header", None);

        let mut header_cols = Vec::with_capacity(TableColumn::ALL.len());
        for col in TableColumn::ALL {
            header_cols.push(mount_header_col(
                ctx,
                header_row,
                col,
                initial_tier,
                lang,
                actions,
                dispatcher,
            ));
        }
        let header_col_nodes: [NodeId; 10] = std::array::from_fn(|i| header_cols[i].root);

        let header_divider = ctx.mount_box(
            root,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(p.divider),
        );
        ctx.window.set_pointer_transparent(header_divider, true);
        ctx.set_a11y_hidden(header_divider, true);

        let table_slot = ctx.mount_box(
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

        let backdrop_layer = ctx.mount_box(
            table_slot,
            LayoutStyle::default()
                .absolute()
                .inset_all(px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(backdrop_layer, true);
        ctx.set_a11y_hidden(backdrop_layer, true);

        let hover_veil = mount_overlay_bar(
            ctx,
            backdrop_layer,
            eff_row_h,
            VisualStyle::default().with_background(Color::WHITE.with_opacity(HOVER_ROW_OPACITY)),
        );
        let hover_edge = mount_overlay_bar(
            ctx,
            backdrop_layer,
            eff_edge_h,
            VisualStyle::default().with_background(p.accent.with_opacity(HOVER_EDGE_OPACITY)),
        );

        let drag_source_scrim = ctx.mount_box(
            table_slot,
            overlay_bar_layout(eff_row_h),
            VisualStyle::default().with_background(p.scrim),
        );
        ctx.set_local_layer(drag_source_scrim, LocalLayer::Overlay);
        ctx.window.set_pointer_transparent(drag_source_scrim, true);
        ctx.set_a11y_hidden(drag_source_scrim, true);
        ctx.window
            .set_motion_scalar(drag_source_scrim, PropertyKind::Opacity, 0.0);
        ctx.window
            .set_motion_scalar(drag_source_scrim, PropertyKind::TranslateY, 0.0);

        let drag_indicator = ctx.mount_box(
            backdrop_layer,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .width_percent(1.0)
                .height(px(DRAG_INDICATOR_H_PX)),
            VisualStyle::default().with_background(p.accent),
        );
        ctx.set_local_layer(drag_indicator, LocalLayer::Hud);
        ctx.window.set_pointer_transparent(drag_indicator, true);
        ctx.set_a11y_hidden(drag_indicator, true);
        ctx.window.set_motion_rect(drag_indicator, [0.0; 4]);
        ctx.window
            .set_motion_scalar(drag_indicator, PropertyKind::Opacity, 0.0);

        let chart_columns_layer = ctx.mount_box(
            table_slot,
            LayoutStyle::default()
                .row()
                .absolute()
                .inset_all(px(0.0))
                .width_percent(1.0)
                .height_percent(1.0)
                .min_width(px(0.0))
                .padding(LogicalEdges {
                    left: px(ROW_PAD_LEFT_PX),
                    right: px(ROW_PAD_RIGHT_PX),
                    top: px(0.0),
                    bottom: px(0.0),
                })
                .align_center()
                .gap(px(COL_GAP_PX), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.set_local_layer(chart_columns_layer, LocalLayer::Base);
        ctx.window
            .set_pointer_transparent(chart_columns_layer, true);
        ctx.set_a11y_hidden(chart_columns_layer, true);

        let chart_col_nodes: [NodeId; 10] = std::array::from_fn(|i| {
            let col = TableColumn::ALL[i];
            let col_node = ctx.mount_box(
                chart_columns_layer,
                row_col_layout(col, initial_tier),
                VisualStyle::default(),
            );
            ctx.window.set_pointer_transparent(col_node, true);
            ctx.set_a11y_hidden(col_node, true);
            col_node
        });

        let table_chart_canvas = ctx.mount_chart(
            chart_col_nodes[TableColumn::Sparkline.index()],
            ChartContent::new(),
            LayoutStyle::default().fill(),
        );
        ctx.set_local_layer(table_chart_canvas, LocalLayer::Base);
        ctx.window.set_pointer_transparent(table_chart_canvas, true);
        ctx.set_a11y_hidden(table_chart_canvas, true);

        let rows_layer = ctx.mount_box(
            table_slot,
            LayoutStyle::default()
                .column()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .width_percent(1.0),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(rows_layer, true);
        ctx.window
            .set_motion_scalar(rows_layer, PropertyKind::TranslateY, 0.0);

        let hover_drag_handle = ctx.mount_box(
            table_slot,
            hover_drag_handle_layout(eff_row_h),
            VisualStyle::default().with_opacity(0.0),
        );
        ctx.set_local_layer(hover_drag_handle, LocalLayer::Overlay);
        ctx.set_cursor(hover_drag_handle, Cursor::Grab);
        ctx.window.set_pointer_transparent(hover_drag_handle, true);
        ctx.set_a11y_hidden(hover_drag_handle, true);
        let hover_drag_icon = Icon::new(IconName::DotsSixVertical)
            .icon_size(IconSize::Xs)
            .color(p.text_primary)
            .mount(ctx, hover_drag_handle);
        ctx.window.set_pointer_transparent(hover_drag_icon, true);

        let empty_wrap = ctx.mount_box(
            table_slot,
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

        let a_sc = Rc::clone(actions);
        let d_sc = dispatcher.clone();
        let scrollbar = OverlayScrollbar::vertical().mount(ctx, table_slot, move |next_px| {
            push_action(&a_sc, &d_sc, ViewAction::ScrollTablePx(next_px));
        });

        wire_table_events(
            ctx,
            table_slot,
            hover_drag_handle,
            drag_indicator,
            Rc::clone(&shared),
            actions,
            dispatcher,
        );

        let live = Rc::new(RefCell::new(TableLiveLayout {
            visible: true,
            width_tier: initial_tier,
            tier_applied: false,
            applied_row_count: 0,
            header_col_nodes,
            chart_col_nodes,
            row_cell_nodes: Vec::with_capacity(28),
            row_item_visible: Vec::with_capacity(28),
            last_geom: (0.0, 0.0, 0.0, 0.0),
        }));
        let live_cb = Rc::clone(&live);
        let a_sz = Rc::clone(actions);
        let d_sz = dispatcher.clone();
        ctx.window.on_layout_change(table_slot, move |geom, win| {
            let w = geom.world_rect.size.width.0;
            let h = geom.world_rect.size.height.0;
            let pw = geom.physical_rect[2];
            let ph = geom.physical_rect[3];
            if !(w.is_finite() && h.is_finite() && w > 1.0 && h > 1.0) {
                return;
            }
            let mut st = live_cb.borrow_mut();
            if !st.visible {
                return;
            }
            let (lw, lh, lpw, lph) = st.last_geom;
            if (w - lw).abs() > 0.25
                || (h - lh).abs() > 0.25
                || (pw - lpw).abs() > 0.5
                || (ph - lph).abs() > 0.5
            {
                st.last_geom = (w, h, pw, ph);
                let next_tier = TableWidthTier::from_width(w);
                if next_tier != st.width_tier {
                    let prev_tier = st.width_tier;
                    st.width_tier = next_tier;
                    st.tier_applied = true;
                    st.applied_row_count = st.row_cell_nodes.len();
                    for col in TableColumn::ALL {
                        if prev_tier.shows_column(col) == next_tier.shows_column(col) {
                            continue;
                        }
                        let i = col.index();
                        let hnode = st.header_col_nodes[i];
                        let _ = win.set_layout_style(hnode, header_col_layout(col, next_tier));
                        win.set_a11y_hidden(
                            hnode,
                            col == TableColumn::Pin || !next_tier.shows_column(col),
                        );
                        let cnode = st.chart_col_nodes[i];
                        let row_lay = row_col_layout(col, next_tier);
                        let _ = win.set_layout_style(cnode, row_lay.clone());
                        for (row_idx, cells) in st.row_cell_nodes.iter().enumerate() {
                            if st.row_item_visible.get(row_idx).copied().unwrap_or(true) {
                                let _ = win.set_layout_style(cells[i], row_lay.clone());
                            }
                        }
                    }
                }
                drop(st);
                push_action(&a_sz, &d_sz, ViewAction::TableViewportResized);
            }
        });

        Self {
            root,
            header_row,
            header_cols,
            header_divider,
            table_slot,
            backdrop_layer,
            chart_columns_layer,
            hover_veil,
            hover_edge,
            drag_source_scrim,
            drag_indicator,
            table_chart_canvas,
            rows_layer,
            hover_drag_handle,
            hover_drag_icon,
            empty_wrap,
            empty_title_node,
            scrollbar,
            row_slots: Vec::with_capacity(28),
            visible_topics_scratch: Vec::with_capacity(28),
            prev_topics_scratch: Vec::with_capacity(28),
            rows_snapshot_scratch: Vec::with_capacity(28),
            flash_actions_scratch: Vec::with_capacity(28),
            spark_slots_scratch: Vec::with_capacity(28),
            chart_content_scratch: ChartContent::new(),
            chart_has_content: false,
            chart_version: 0,
            last_chart_sig: 0,
            last_proj_ver: 0,
            last_data_ver: 0,
            last_sync_locale: None,
            last_sync_scheme: None,
            last_sync_offset: None,
            last_sync_vp_h: -1.0,
            last_sync_scroll_px: -1.0,
            all_slots_wide_synced: false,
            any_row_flash: false,
            last_header_sort: None,
            last_header_locale: Some(lang.current()),
            last_hover_scroll_px: -1.0,
            last_sb_vp_h: -1.0,
            last_sb_content_h: -1.0,
            last_sb_scroll_px: -1.0,
            width_tier: initial_tier,
            total_content_h: 0.0,
            viewport_size: LogicalSize::ZERO,
            last_rows_translate_y: 0.0,
            last_dpr: dpr,
            hover_visible: false,
            last_hover_y: -1.0,
            last_hover_edge_y: -1.0,
            drag_handle_visible: false,
            last_drag_handle_y: -1.0,
            drag_scrim_visible: false,
            last_drag_scrim_y: -1.0e9,
            drag_indicator_visible: false,
            last_drag_rect: None,
            empty_visible: false,
            last_empty_text: empty_title,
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

    pub const fn header_row_node(&self) -> NodeId {
        self.header_row
    }

    pub const fn table_slot(&self) -> NodeId {
        self.table_slot
    }

    pub const fn table_chart_node(&self) -> NodeId {
        self.table_chart_canvas
    }

    pub const fn chart_columns_layer_node(&self) -> NodeId {
        self.chart_columns_layer
    }

    pub fn header_col_node(&self, col: TableColumn) -> NodeId {
        self.header_cols[col.index()].root
    }

    pub fn chart_col_node(&self, col: TableColumn) -> NodeId {
        self.live.borrow().chart_col_nodes[col.index()]
    }

    pub fn row_slots(&self) -> &[TableRowSlot] {
        &self.row_slots
    }

    pub const fn drag_indicator_node(&self) -> NodeId {
        self.drag_indicator
    }

    pub const fn hover_drag_handle_node(&self) -> NodeId {
        self.hover_drag_handle
    }

    pub const fn width_tier(&self) -> TableWidthTier {
        self.width_tier
    }

    pub fn mounted_row_slots(&self) -> usize {
        self.row_slots.len()
    }

    pub const fn total_content_height(&self) -> f32 {
        self.total_content_h
    }

    pub fn max_scroll_px(&self) -> f32 {
        (self.total_content_h - self.viewport_size.height.0).max(0.0)
    }

    pub fn is_hover_or_drag_active(&self) -> bool {
        let st = self.shared.borrow();
        st.hovered_topic.is_some() || st.active_drag
    }

    pub fn set_visible(&mut self, window: &mut Window, visible: bool) {
        self.live.borrow_mut().visible = visible;
        if !visible {
            self.live.borrow_mut().last_geom = (0.0, 0.0, 0.0, 0.0);
        }
        if self.visible == visible {
            return;
        }
        self.visible = visible;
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
            self.hide_hover_overlays(window);
            self.cancel_drag(window);
            for slot in &mut self.row_slots {
                slot.last_span_h = -1.0;
            }
        }
    }

    pub fn attach_escape_handler(&self, window: &mut Window, body_root: NodeId) {
        let shared = Rc::clone(&self.shared);
        let actions = Rc::clone(&self.actions);
        let dispatcher = self.dispatcher.clone();
        let table_slot = self.table_slot;
        let drag_scrim = self.drag_source_scrim;
        let drag_ind = self.drag_indicator;
        window.on_event(body_root, EventPhase::Capture, move |ev, win| {
            if let RoutedEvent::KeyDown {
                key: KeyCode::Escape,
                ..
            } = ev.event
                && shared.borrow().dragging_flag.get()
            {
                let mut st = shared.borrow_mut();
                st.pending_click = None;
                st.active_drag = false;
                st.drag_info = None;
                st.dragging_flag.set(false);
                drop(st);
                win.release_pointer(table_slot);
                win.set_motion_scalar(drag_scrim, PropertyKind::Opacity, 0.0);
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
            st.pending_click = None;
            st.active_drag = false;
            st.drag_info = None;
            st.dragging_flag.set(false);
        }
        window.release_pointer(self.table_slot);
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
        let slot_rect = window.node_screen_rect(self.table_slot);
        let st = self.shared.borrow();
        target_vis_pos_in_band(
            &st.item_y_positions,
            engine,
            band_idx,
            scroll_px,
            point,
            slot_rect,
            st.eff_row_h,
        )
    }

    pub fn move_drag_indicator(
        &mut self,
        window: &mut Window,
        engine: &MarketIndicesEngine,
        source_topic: TopicIdx,
        band_idx: usize,
        source_vis_pos: usize,
        current_target_vis_pos: usize,
        scroll_px: f32,
        point: LogicalPoint,
    ) -> usize {
        let slot_rect = window.node_screen_rect(self.table_slot);
        let (eff_row_h, target_vis_pos) = {
            let st = self.shared.borrow();
            let tgt = target_vis_pos_in_band(
                &st.item_y_positions,
                engine,
                band_idx,
                scroll_px,
                point,
                slot_rect,
                st.eff_row_h,
            )
            .unwrap_or(current_target_vis_pos);
            (st.eff_row_h, tgt)
        };
        self.sync_drag_indicator_with_geom(
            window,
            Some(engine),
            Some((
                source_topic,
                band_idx,
                source_vis_pos,
                target_vis_pos,
                scroll_px,
            )),
            Some((slot_rect, eff_row_h)),
        );
        target_vis_pos
    }

    pub fn sync_drag_indicator(
        &mut self,
        window: &mut Window,
        engine: Option<&MarketIndicesEngine>,
        drag: Option<(TopicIdx, usize, usize, usize, f32)>,
    ) {
        self.sync_drag_indicator_with_geom(window, engine, drag, None);
    }

    fn sync_drag_indicator_with_geom(
        &mut self,
        window: &mut Window,
        engine: Option<&MarketIndicesEngine>,
        drag: Option<(TopicIdx, usize, usize, usize, f32)>,
        precomputed_geom: Option<(LogicalRect, f32)>,
    ) {
        let Some((_source_topic, band_idx, source_vis_pos, target_vis_pos, scroll_px)) = drag
        else {
            {
                let mut st = self.shared.borrow_mut();
                st.drag_info = None;
                if st.hovered_row_idx.is_some() {
                    st.hover_dirty = true;
                }
            }
            if self.drag_indicator_visible {
                self.drag_indicator_visible = false;
                self.last_drag_rect = None;
                window.set_motion_rect(self.drag_indicator, [0.0; 4]);
                window.set_motion_scalar(self.drag_indicator, PropertyKind::Opacity, 0.0);
            }
            if self.drag_scrim_visible {
                self.drag_scrim_visible = false;
                self.last_drag_scrim_y = -1.0e9;
                window.set_motion_scalar(self.drag_source_scrim, PropertyKind::Opacity, 0.0);
            }
            return;
        };

        if self.hover_visible {
            self.hover_visible = false;
            window.set_motion_scalar(self.hover_veil, PropertyKind::Opacity, 0.0);
            window.set_motion_scalar(self.hover_edge, PropertyKind::Opacity, 0.0);
        }

        let band_bounds = engine
            .and_then(|eng| eng.projection().bands.get(band_idx))
            .filter(|b| b.start < b.end)
            .map(|b| (b.start, b.end));
        let clamped_target = if let Some((b_start, b_end)) = band_bounds {
            target_vis_pos.clamp(b_start, b_end - 1)
        } else {
            target_vis_pos
        };

        let (source_y_opt, target_y, eff_row_h) = {
            let st = self.shared.borrow();
            let Some(&ty) = st.item_y_positions.get(clamped_target) else {
                return;
            };
            (
                st.item_y_positions.get(source_vis_pos).copied(),
                ty,
                precomputed_geom.map_or(st.eff_row_h, |g| g.1),
            )
        };
        let slot_rect =
            precomputed_geom.map_or_else(|| window.node_screen_rect(self.table_slot), |g| g.0);
        let ind_w = self.viewport_size.width.0.max(1.0);
        if let Some(source_y) = source_y_opt {
            let scrim_y = source_y - scroll_px;
            let visible = scrim_y.is_finite()
                && scrim_y + eff_row_h > 0.5
                && scrim_y < self.viewport_size.height.0 - 0.5;
            if visible {
                if !self.drag_scrim_visible || (self.last_drag_scrim_y - scrim_y).abs() > 0.05 {
                    self.last_drag_scrim_y = scrim_y;
                    window.set_motion_scalar(
                        self.drag_source_scrim,
                        PropertyKind::TranslateY,
                        scrim_y,
                    );
                }
                if !self.drag_scrim_visible {
                    window.set_motion_scalar(self.drag_source_scrim, PropertyKind::Opacity, 1.0);
                    self.drag_scrim_visible = true;
                }
            } else if self.drag_scrim_visible {
                self.drag_scrim_visible = false;
                self.last_drag_scrim_y = -1.0e9;
                window.set_motion_scalar(self.drag_source_scrim, PropertyKind::Opacity, 0.0);
            }
        }
        let insert_after = clamped_target > source_vis_pos;
        let line_y = if insert_after {
            target_y + eff_row_h - scroll_px - DRAG_INDICATOR_H_PX * 0.5
        } else {
            target_y - scroll_px - DRAG_INDICATOR_H_PX * 0.5
        };
        let clamped_y = clamp_f32(
            line_y,
            0.0,
            (self.viewport_size.height.0 - DRAG_INDICATOR_H_PX).max(0.0),
        );
        let next_rect = [
            slot_rect.origin.x.0,
            slot_rect.origin.y.0 + clamped_y,
            ind_w,
            DRAG_INDICATOR_H_PX,
        ];
        if let Some((band_start, band_end)) = band_bounds {
            let mut st = self.shared.borrow_mut();
            st.viewport_w = self.viewport_size.width.0;
            st.viewport_h = self.viewport_size.height.0;
            st.drag_info = Some(ActiveTableDrag {
                source_vis_pos,
                band_start,
                band_end,
                slot_origin_x: slot_rect.origin.x.0,
                slot_origin_y: slot_rect.origin.y.0,
                last_target: clamped_target,
                last_rect: next_rect,
            });
        }
        if !self.drag_indicator_visible || self.last_drag_rect != Some(next_rect) {
            self.last_drag_rect = Some(next_rect);
            window.set_motion_rect(self.drag_indicator, next_rect);
        }
        if !self.drag_indicator_visible {
            window.set_motion_scalar(self.drag_indicator, PropertyKind::Opacity, 1.0);
            self.drag_indicator_visible = true;
        }
    }

    pub fn sync(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        engine: &mut MarketIndicesEngine,
        scene: &mut SparklineCache,
        flash: &mut TickFlashTracker,
        opts: TableSyncOptions,
    ) {
        if !self.visible {
            return;
        }

        let slot_rect = ctx.window.node_screen_rect(self.table_slot);
        let vp_w = if slot_rect.size.width.0.is_finite() && slot_rect.size.width.0 > 1.0 {
            slot_rect.size.width.0
        } else {
            opts.stage_size.width.0.max(320.0)
        };
        let vp_h = if slot_rect.size.height.0.is_finite() && slot_rect.size.height.0 > 1.0 {
            slot_rect.size.height.0
        } else {
            (opts.stage_size.height.0 - HEADER_H_PX - 1.0).max(1.0)
        };
        self.viewport_size = LogicalSize::new(px(vp_w), px(vp_h));

        let prev_tier_before_sync = self.width_tier;
        let next_tier = TableWidthTier::from_width(vp_w);
        let (live_tier, live_tier_applied, live_applied_rows) = {
            let mut live = self.live.borrow_mut();
            let applied = std::mem::replace(&mut live.tier_applied, false);
            (live.width_tier, applied, live.applied_row_count)
        };
        if live_tier_applied && live_tier == next_tier {
            self.width_tier = next_tier;
            let live = self.live.borrow();
            for (idx, slot) in self
                .row_slots
                .iter_mut()
                .take(live_applied_rows)
                .enumerate()
            {
                if live.row_item_visible.get(idx).copied().unwrap_or(true) {
                    slot.last_tier = Some(next_tier);
                }
            }
            drop(live);
            for slot in self.row_slots.iter_mut().skip(live_applied_rows) {
                if slot.last_tier != Some(next_tier) {
                    let prev_slot_tier = slot.last_tier;
                    slot.last_tier = Some(next_tier);
                    for col in TableColumn::ALL {
                        if prev_slot_tier
                            .is_some_and(|p| p.shows_column(col) == next_tier.shows_column(col))
                        {
                            continue;
                        }
                        let _ = ctx.window.set_layout_style(
                            slot.cells[col.index()],
                            row_col_layout(col, next_tier),
                        );
                    }
                }
            }
        } else if self.width_tier != next_tier {
            let prev_tier = self.width_tier;
            self.width_tier = next_tier;
            let mut live = self.live.borrow_mut();
            live.width_tier = next_tier;
            for col in TableColumn::ALL {
                if prev_tier.shows_column(col) == next_tier.shows_column(col) {
                    continue;
                }
                let i = col.index();
                let hcol = &self.header_cols[i];
                let _ = ctx
                    .window
                    .set_layout_style(hcol.root, header_col_layout(col, next_tier));
                ctx.window.set_a11y_hidden(
                    hcol.root,
                    col == TableColumn::Pin || !next_tier.shows_column(col),
                );
                let row_lay = row_col_layout(col, next_tier);
                let _ = ctx
                    .window
                    .set_layout_style(live.chart_col_nodes[i], row_lay.clone());
                for slot in &mut self.row_slots {
                    let _ = ctx.window.set_layout_style(slot.cells[i], row_lay.clone());
                }
            }
            drop(live);
            for slot in &mut self.row_slots {
                slot.last_tier = Some(next_tier);
            }
        }

        let header_changed = self.last_header_sort != engine.config.sort
            || self.last_header_locale != Some(lang.current());
        if header_changed {
            self.last_header_sort = engine.config.sort;
            self.last_header_locale = Some(lang.current());
            self.sync_headers(ctx.window, &ctx.theme, lang, engine.config.sort, false);
        }

        let dpr = current_dpr(ctx.window);
        let dpr_changed = (dpr - self.last_dpr).abs() > 1e-4;
        let eff_row_h = effective_height(ROW_H_PX, dpr);
        let eff_cat_h = effective_height(CAT_HEADER_H_PX, dpr);
        let eff_edge_h = effective_height(1.0, dpr);
        if dpr_changed {
            self.last_dpr = dpr;
            {
                let mut st = self.shared.borrow_mut();
                st.eff_row_h = eff_row_h;
                st.eff_cat_h = eff_cat_h;
                st.hover_dirty = true;
            }
            let _ = ctx
                .window
                .set_layout_style(self.hover_veil, overlay_bar_layout(eff_row_h));
            let _ = ctx
                .window
                .set_layout_style(self.hover_edge, overlay_bar_layout(eff_edge_h));
            let _ = ctx
                .window
                .set_layout_style(self.hover_drag_handle, hover_drag_handle_layout(eff_row_h));
            let _ = ctx
                .window
                .set_layout_style(self.drag_source_scrim, overlay_bar_layout(eff_row_h));
            self.last_chart_sig = 0;
        }

        let proj_ver = engine.projection_version();
        let rebuilt_layout = self.last_proj_ver != proj_ver || proj_ver == 0 || dpr_changed;
        if rebuilt_layout {
            self.last_proj_ver = proj_ver;
            self.rebuild_layout_rows(engine);
        }
        let max_scroll = (self.total_content_h - vp_h).max(0.0);
        let scroll_px = clamp_f32(opts.scroll_px, 0.0, max_scroll);
        let (is_empty, hover_dirty_fast) = {
            let mut st = self.shared.borrow_mut();
            st.viewport_w = vp_w;
            st.viewport_h = vp_h;
            st.scroll_px = scroll_px;
            st.max_scroll_px = max_scroll;
            let h_dirty = st.hover_dirty
                || (st.hovered_row_idx.is_some()
                    && (self.last_hover_scroll_px - scroll_px).abs() > 0.1)
                || (st.hovered_row_idx.is_none()
                    && (self.hover_visible || self.drag_handle_visible));
            (st.layout_rows.is_empty(), h_dirty)
        };

        let scheme = ctx.theme.config.market_scheme;
        let offset_secs = opts.offset.whole_seconds();
        if !rebuilt_layout
            && !dpr_changed
            && !header_changed
            && !is_empty
            && !self.empty_visible
            && self.all_slots_wide_synced
            && self.last_data_ver == engine.data_version()
            && self.last_sync_locale == Some(lang.current())
            && self.last_sync_scheme == Some(scheme)
            && self.last_sync_offset == Some(offset_secs)
            && (self.last_sync_vp_h - vp_h).abs() <= 0.5
            && (self.last_sync_scroll_px - scroll_px).abs() <= 0.01
            && prev_tier_before_sync.shows_column(TableColumn::Sparkline)
                == next_tier.shows_column(TableColumn::Sparkline)
            && !flash.has_active(opts.now_s, opts.reduce_motion)
            && !self.any_row_flash
            && opts.dragging.is_none()
            && !self.drag_indicator_visible
            && !hover_dirty_fast
        {
            return;
        }

        if rebuilt_layout || dpr_changed {
            for slot in &mut self.row_slots {
                slot.last_span_h = -1.0;
            }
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

        let (first_row_idx, last_row_idx, total_rows) = {
            let st = self.shared.borrow();
            let vis_top = scroll_px;
            let vis_bot = scroll_px + vp_h;
            let f = st
                .layout_rows
                .partition_point(|r| table_row_bottom_y(r, st.eff_cat_h, st.eff_row_h) <= vis_top)
                .saturating_sub(ROW_OVERSCAN);
            let l = (st
                .layout_rows
                .partition_point(|r| table_row_top_y(r) <= vis_bot)
                + ROW_OVERSCAN)
                .min(st.layout_rows.len());
            (f, l, st.layout_rows.len())
        };

        let visible_rows = last_row_idx.saturating_sub(first_row_idx);
        let max_viewport_slots = ((vp_h / eff_cat_h).ceil() as usize + ROW_OVERSCAN * 2 + 2)
            .min(total_rows.max(visible_rows));
        let desired_slots = visible_rows.max(max_viewport_slots);

        while self.row_slots.len() < desired_slots {
            let slot_idx = self.row_slots.len();
            let slot = mount_row_slot(
                ctx,
                self.backdrop_layer,
                self.rows_layer,
                slot_idx,
                self.width_tier,
                eff_row_h,
            );
            {
                let mut live = self.live.borrow_mut();
                live.row_cell_nodes.push(slot.cells);
                live.row_item_visible.push(true);
            }
            self.row_slots.push(slot);
        }

        self.prev_topics_scratch.clear();
        for slot in self.row_slots.iter().take(visible_rows) {
            self.prev_topics_scratch
                .push(if slot.slot_kind == SlotKind::Item {
                    slot.bound_topic
                } else {
                    None
                });
        }

        self.rows_snapshot_scratch.clear();
        {
            let st = self.shared.borrow();
            self.rows_snapshot_scratch
                .extend_from_slice(&st.layout_rows[first_row_idx..last_row_idx]);
        }

        self.visible_topics_scratch.clear();
        for &r in &self.rows_snapshot_scratch {
            match r {
                TableLayoutRow::Item { topic, .. } => self.visible_topics_scratch.push(Some(topic)),
                TableLayoutRow::CategoryHeader { .. } => self.visible_topics_scratch.push(None),
            }
        }

        flash.reconcile_slots(
            &self.visible_topics_scratch,
            &self.prev_topics_scratch,
            opts.now_s,
            opts.reduce_motion,
            &mut self.flash_actions_scratch,
        );

        let first_top_y = self
            .rows_snapshot_scratch
            .first()
            .copied()
            .map_or(0.0, |r| table_row_top_y(&r));
        let rows_ty = first_top_y - scroll_px;
        if (self.last_rows_translate_y - rows_ty).abs() > 0.01 {
            self.last_rows_translate_y = rows_ty;
            ctx.window
                .set_motion_scalar(self.rows_layer, PropertyKind::TranslateY, rows_ty);
        }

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
        chart_sig = fnv_mix(chart_sig, color_key_u64(ctx.theme.palette.divider));

        let show_spark = self.width_tier.shows_column(TableColumn::Sparkline);

        let allow_visual_rect = !rebuilt_layout
            && !dpr_changed
            && slot_rect.size.width.0 > 1.0
            && slot_rect.size.height.0 > 1.0;
        let mut all_wide_synced = true;
        let mut any_row_flash = false;
        let snapshot_len = self.rows_snapshot_scratch.len();
        for slot_idx in 0..snapshot_len {
            let r = self.rows_snapshot_scratch[slot_idx];
            let slot = &mut self.row_slots[slot_idx];
            match r {
                TableLayoutRow::CategoryHeader {
                    category,
                    count,
                    collapsed,
                    ..
                } => {
                    sync_cat_slot(
                        ctx.window,
                        &ctx.theme,
                        lang,
                        engine,
                        slot,
                        CatSlotSync {
                            category,
                            count,
                            collapsed,
                            eff_cat_h,
                        },
                    );
                }
                TableLayoutRow::Item { topic, y, .. } => {
                    let local_y = y - scroll_px;
                    let flash_action = self
                        .flash_actions_scratch
                        .get(slot_idx)
                        .copied()
                        .unwrap_or(SlotFlashAction::EnsureOff);
                    let item_span = sync_item_slot(
                        ctx.window,
                        &ctx.theme,
                        lang,
                        engine,
                        slot,
                        ItemSlotSync {
                            topic,
                            local_y,
                            slot_rect,
                            eff_row_h,
                            dpr,
                            allow_visual_rect,
                            tier: self.width_tier,
                            flash_action,
                            offset: opts.offset,
                            is_zh,
                        },
                    );
                    if (slot.quote_synced_cols
                        & (QUOTE_COL_CORE
                            | QUOTE_COL_CHANGE
                            | QUOTE_COL_HL
                            | QUOTE_COL_RANGE
                            | QUOTE_COL_UPDATED))
                        != (QUOTE_COL_CORE
                            | QUOTE_COL_CHANGE
                            | QUOTE_COL_HL
                            | QUOTE_COL_RANGE
                            | QUOTE_COL_UPDATED)
                    {
                        all_wide_synced = false;
                    }
                    any_row_flash |= slot.flash_active;
                    if show_spark && let Some((span_local_y, span_h)) = item_span {
                        let spark_x = (SPARK_COL_W_PX - SPARK_DRAW_W_PX) * 0.5;
                        let spark_w = SPARK_DRAW_W_PX;
                        let spark_y = span_local_y + (span_h - SPARK_DRAW_H_PX) * 0.5;
                        let (qver, iver) = engine.topic(topic).map_or((0, 0), |rec| {
                            (rec.quote.map_or(0, |q| q.version), rec.intraday.version)
                        });
                        chart_sig = fnv_mix(chart_sig, topic.0 as u64);
                        chart_sig = fnv_mix(chart_sig, qver);
                        chart_sig = fnv_mix(chart_sig, iver);
                        chart_sig = fnv_mix(chart_sig, spark_y.to_bits() as u64);
                        chart_sig = fnv_mix(chart_sig, span_h.to_bits() as u64);
                        self.spark_slots_scratch.push(SparklineSlot {
                            topic,
                            chart_origin: LogicalPoint::new(px(spark_x), px(spark_y)),
                            chart_size: LogicalSize::new(px(spark_w), px(SPARK_DRAW_H_PX)),
                        });
                    }
                }
            }
        }

        for slot in &mut self.row_slots[snapshot_len..] {
            hide_row_slot(ctx.window, slot);
        }

        {
            let mut live = self.live.borrow_mut();
            live.row_item_visible.resize(self.row_slots.len(), false);
            for (idx, slot) in self.row_slots.iter().enumerate() {
                live.row_item_visible[idx] = slot.slot_kind == SlotKind::Item;
            }
        }

        if self.spark_slots_scratch.is_empty() {
            if self.chart_has_content {
                ctx.window
                    .set_chart(self.table_chart_canvas, ChartContent::new());
                self.chart_has_content = false;
                self.last_chart_sig = 0;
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
            ctx.window.set_chart(self.table_chart_canvas, content);
            self.chart_has_content = true;
            self.last_chart_sig = chart_sig;
        }

        let hover_needs_sync = {
            let mut st = self.shared.borrow_mut();
            let dirty = st.hover_dirty
                || (st.hovered_row_idx.is_some()
                    && ((self.last_hover_scroll_px - scroll_px).abs() > 0.1
                        || dpr_changed
                        || rebuilt_layout))
                || (st.hovered_row_idx.is_none()
                    && (self.hover_visible || self.drag_handle_visible));
            st.hover_dirty = false;
            dirty
        };
        if hover_needs_sync {
            self.last_hover_scroll_px = scroll_px;
            self.sync_hover_overlays_from_shared(ctx.window, &ctx.theme, allow_visual_rect);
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

        if opts.dragging.is_some() || self.drag_indicator_visible || self.drag_scrim_visible {
            let live_tgt = self.shared.borrow().drag_info.map(|info| info.last_target);
            let drag_tuple = opts.dragging.map(|(topic, band_idx, src_pos, tgt_pos)| {
                (
                    topic,
                    band_idx,
                    src_pos,
                    live_tgt.unwrap_or(tgt_pos),
                    scroll_px,
                )
            });
            self.sync_drag_indicator(ctx.window, Some(engine), drag_tuple);
        }

        self.last_data_ver = engine.data_version();
        self.last_sync_locale = Some(lang.current());
        self.last_sync_scheme = Some(scheme);
        self.last_sync_offset = Some(offset_secs);
        self.last_sync_vp_h = vp_h;
        self.last_sync_scroll_px = scroll_px;
        self.all_slots_wide_synced = all_wide_synced;
        self.any_row_flash = any_row_flash;
    }

    pub fn sync_headers(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        sort: Option<TableSort>,
        force: bool,
    ) {
        for hcol in &mut self.header_cols {
            let Some(key) = hcol.col.header_key() else {
                continue;
            };
            let text = lang.text(key);
            let active_dir = sort
                .filter(|s| hcol.col.sort_column() == Some(s.column))
                .map(|s| s.direction);
            let text_changed = force || hcol.last_text != text;
            let sort_changed = force || hcol.last_sort != active_dir;

            if text_changed || sort_changed {
                hcol.last_text = text.clone();
                hcol.last_sort = active_dir;
                let fg = if active_dir.is_some() {
                    theme.palette.text_primary
                } else {
                    theme.palette.text_muted
                };
                if let Some(lbl) = hcol.label {
                    if text_changed {
                        let align = header_text_align(hcol.col);
                        window.set_text_content(
                            lbl,
                            TextContent::styled(text.clone(), header_label_style(theme, fg, align)),
                        );
                    } else {
                        window.set_text_color(lbl, fg);
                    }
                }
                if text_changed {
                    window.set_a11y(hcol.root, accesskit::Role::ColumnHeader, text, None);
                }
                if sort_changed && let Some(icon_node) = hcol.sort_icon {
                    if let Some(dir) = active_dir {
                        let icon_name = match dir {
                            SortDirection::Asc => IconName::SortAsc,
                            SortDirection::Desc => IconName::SortDesc,
                        };
                        Icon::new(icon_name)
                            .size(px(10.0))
                            .color(theme.palette.accent)
                            .update_node(window, icon_node, theme.palette.accent);
                        let _ = window
                            .set_visual_style(icon_node, VisualStyle::default().with_opacity(1.0));
                    } else {
                        let _ = window
                            .set_visual_style(icon_node, VisualStyle::default().with_opacity(0.0));
                    }
                }
            }
        }
    }

    pub fn on_theme_or_locale(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        engine: &MarketIndicesEngine,
    ) {
        let p = ctx.theme.palette;
        self.scrollbar.sync_theme(ctx.window, &ctx.theme);
        let _ = ctx.window.set_visual_style(
            self.header_divider,
            VisualStyle::default().with_background(p.divider),
        );
        let _ = ctx.window.set_visual_style(
            self.hover_edge,
            VisualStyle::default().with_background(p.accent.with_opacity(HOVER_EDGE_OPACITY)),
        );
        let _ = ctx.window.set_visual_style(
            self.drag_source_scrim,
            VisualStyle::default().with_background(p.scrim),
        );
        let _ = ctx.window.set_visual_style(
            self.drag_indicator,
            VisualStyle::default().with_background(p.accent),
        );
        Icon::new(IconName::DotsSixVertical)
            .icon_size(IconSize::Xs)
            .color(p.text_primary)
            .update_node(ctx.window, self.hover_drag_icon, p.text_primary);

        let hdr_state = header_hover_state_style(&ctx.theme);
        for hcol in &self.header_cols {
            if hcol.col.sort_column().is_some() {
                ctx.window.set_state_style(hcol.root, hdr_state.clone());
            }
        }
        self.sync_headers(ctx.window, &ctx.theme, lang, engine.config.sort, true);

        let empty_msg = lang.text("widget.market_indices.empty_no_matches");
        self.last_empty_text = empty_msg.clone();
        ctx.set_text(self.empty_title_node, empty_msg);

        for slot in &mut self.row_slots {
            let _ = ctx.window.set_visual_style(
                slot.cat_box,
                VisualStyle::default().with_background(p.section_card),
            );
            let _ = ctx.window.set_visual_style(
                slot.range_track,
                VisualStyle::default()
                    .with_background(p.divider)
                    .with_radius(ctx.theme.radius.pill),
            );
            ctx.window.set_text_color(slot.range_na_lbl, p.text_muted);
            slot.last_cat_collapsed = None;
            slot.last_cat_title = SmolStr::new_static("");
            slot.last_cat_count = usize::MAX;
            slot.last_pinned = None;
            slot.last_compare = None;
            slot.last_overflow = None;
            slot.last_name = SmolStr::new_static("");
            slot.last_code = SmolStr::new_static("");
            slot.last_latest = SmolStr::new_static("");
            slot.last_change = SmolStr::new_static("");
            slot.last_pct = SmolStr::new_static("");
            slot.last_high = SmolStr::new_static("");
            slot.last_low = SmolStr::new_static("");
            slot.last_updated = SmolStr::new_static("");
            slot.last_range_na = None;
            slot.last_range_x = None;
            slot.last_range_dot_col = None;
            slot.last_price_color = None;
            slot.last_change_color = None;
            slot.last_pct_color = None;
            slot.last_hl_colors = None;
            slot.last_updated_color = None;
            slot.last_hl_key = None;
            slot.last_ts_key = None;
            slot.last_session = None;
            slot.last_quote_ver = u64::MAX;
            slot.last_scheme = None;
            slot.last_offset_secs = i32::MIN;
            slot.quote_synced_cols = 0;
            slot.last_span_h = -1.0;
        }
        self.last_chart_sig = 0;
        self.last_sb_vp_h = -1.0;
        self.last_sb_content_h = -1.0;
        self.last_sb_scroll_px = -1.0;
        self.last_header_sort = engine.config.sort;
        self.last_header_locale = Some(lang.current());
        self.last_sync_locale = None;
        self.last_sync_scheme = None;
        self.all_slots_wide_synced = false;
        self.shared.borrow_mut().hover_dirty = true;
    }

    fn rebuild_layout_rows(&mut self, engine: &MarketIndicesEngine) {
        let mut st = self.shared.borrow_mut();
        let eff_cat_h = st.eff_cat_h;
        let eff_row_h = st.eff_row_h;
        st.layout_rows.clear();
        st.can_drag_bands.clear();
        st.hover_dirty = true;
        st.item_y_positions.clear();

        let proj = engine.projection();
        st.item_y_positions.resize(proj.visible_items.len(), 0.0);

        let can_reorder_global = engine.config.sort.is_none() && !engine.has_active_filter();
        for band in &proj.bands {
            st.can_drag_bands
                .push(can_reorder_global && band.end.saturating_sub(band.start) >= 2);
        }

        let mut y = 0.0f32;
        for &prow in &proj.rows {
            match prow {
                ProjectedRow::CategoryHeader {
                    category,
                    count,
                    collapsed,
                } => {
                    st.layout_rows.push(TableLayoutRow::CategoryHeader {
                        category,
                        count,
                        collapsed,
                        y,
                    });
                    y += eff_cat_h;
                }
                ProjectedRow::Item {
                    topic,
                    band_idx,
                    visible_pos,
                } => {
                    if let Some(slot) = st.item_y_positions.get_mut(visible_pos) {
                        *slot = y;
                    }
                    st.layout_rows
                        .push(TableLayoutRow::Item { topic, band_idx, y });
                    y += eff_row_h;
                }
            }
        }
        self.total_content_h = y;
    }

    fn sync_hover_overlays_from_shared(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        allow_visual_rect: bool,
    ) {
        let (hovered_row, scroll_px, eff_row_h, active_drag) = {
            let st = self.shared.borrow();
            (
                st.hovered_row_idx,
                st.scroll_px,
                st.eff_row_h,
                st.active_drag,
            )
        };
        if active_drag {
            if self.hover_visible {
                self.hover_visible = false;
                window.set_motion_scalar(self.hover_veil, PropertyKind::Opacity, 0.0);
                window.set_motion_scalar(self.hover_edge, PropertyKind::Opacity, 0.0);
            }
            return;
        }
        let Some(row_idx) = hovered_row else {
            self.hide_hover_overlays(window);
            return;
        };
        let (topic, fallback_local_y, can_drag) = {
            let st = self.shared.borrow();
            let Some(&row) = st.layout_rows.get(row_idx) else {
                drop(st);
                self.hide_hover_overlays(window);
                return;
            };
            match row {
                TableLayoutRow::Item {
                    topic, band_idx, y, ..
                } => {
                    let cd = st.can_drag_bands.get(band_idx).copied().unwrap_or(false);
                    (topic, y - scroll_px, cd)
                }
                TableLayoutRow::CategoryHeader { .. } => {
                    drop(st);
                    self.hide_hover_overlays(window);
                    return;
                }
            }
        };

        let (span_local_y, span_h) = if allow_visual_rect {
            let slot_rect = window.node_screen_rect(self.table_slot);
            let row_node = self
                .row_slots
                .iter()
                .find(|s| s.slot_kind == SlotKind::Item && s.bound_topic == Some(topic))
                .map(|s| s.row_node);
            row_vertical_span(window, row_node, slot_rect, fallback_local_y, eff_row_h)
        } else {
            (fallback_local_y, eff_row_h)
        };
        let eff_edge_h = effective_height(1.0, current_dpr(window));
        let edge_y = span_local_y + span_h - eff_edge_h;
        if !self.hover_visible || (self.last_hover_y - span_local_y).abs() > 0.05 {
            self.last_hover_y = span_local_y;
            window.set_motion_scalar(self.hover_veil, PropertyKind::TranslateY, span_local_y);
        }
        if !self.hover_visible || (self.last_hover_edge_y - edge_y).abs() > 0.05 {
            self.last_hover_edge_y = edge_y;
            window.set_motion_scalar(self.hover_edge, PropertyKind::TranslateY, edge_y);
        }
        if !self.hover_visible {
            self.hover_visible = true;
            window.set_motion_scalar(self.hover_veil, PropertyKind::Opacity, 1.0);
            window.set_motion_scalar(self.hover_edge, PropertyKind::Opacity, 1.0);
        }

        if can_drag {
            if !self.drag_handle_visible || (self.last_drag_handle_y - span_local_y).abs() > 0.05 {
                self.last_drag_handle_y = span_local_y;
                window.set_motion_scalar(
                    self.hover_drag_handle,
                    PropertyKind::TranslateY,
                    span_local_y,
                );
            }
            if !self.drag_handle_visible {
                self.drag_handle_visible = true;
                let _ = window.set_visual_style(
                    self.hover_drag_handle,
                    VisualStyle::default().with_opacity(1.0),
                );
                window.set_pointer_transparent(self.hover_drag_handle, false);
                window.set_a11y_hidden(self.hover_drag_handle, false);
            }
        } else if self.drag_handle_visible {
            self.drag_handle_visible = false;
            let _ = window.set_visual_style(
                self.hover_drag_handle,
                VisualStyle::default().with_opacity(0.0),
            );
            window.set_pointer_transparent(self.hover_drag_handle, true);
            window.set_a11y_hidden(self.hover_drag_handle, true);
        }
        let _ = theme;
    }

    fn hide_hover_overlays(&mut self, window: &mut Window) {
        if self.hover_visible {
            self.hover_visible = false;
            window.set_motion_scalar(self.hover_veil, PropertyKind::Opacity, 0.0);
            window.set_motion_scalar(self.hover_edge, PropertyKind::Opacity, 0.0);
        }
        if self.drag_handle_visible {
            self.drag_handle_visible = false;
            let _ = window.set_visual_style(
                self.hover_drag_handle,
                VisualStyle::default().with_opacity(0.0),
            );
            window.set_pointer_transparent(self.hover_drag_handle, true);
            window.set_a11y_hidden(self.hover_drag_handle, true);
        }
    }
}

fn current_dpr(window: &Window) -> f32 {
    let s = window.scale().value();
    if s.is_finite() { s.max(1.0) } else { 1.0 }
}

fn row_vertical_span(
    window: &Window,
    row_node: Option<NodeId>,
    slot_rect: LogicalRect,
    fallback_local_y: f32,
    eff_row_h: f32,
) -> (f32, f32) {
    if let Some(node) = row_node {
        let r = window.node_visual_rect(node);
        let h = r.size.height.0;
        let cand_local_y = r.origin.y.0 - slot_rect.origin.y.0;
        if h.is_finite()
            && h > 1.0
            && (h - eff_row_h).abs() <= 1.5
            && cand_local_y.is_finite()
            && (cand_local_y - fallback_local_y).abs() <= 2.0
        {
            return (cand_local_y, h);
        }
    }
    (fallback_local_y, eff_row_h)
}

fn table_row_top_y(row: &TableLayoutRow) -> f32 {
    match row {
        TableLayoutRow::CategoryHeader { y, .. } | TableLayoutRow::Item { y, .. } => *y,
    }
}

fn table_row_bottom_y(row: &TableLayoutRow, eff_cat_h: f32, eff_row_h: f32) -> f32 {
    match row {
        TableLayoutRow::CategoryHeader { y, .. } => *y + eff_cat_h,
        TableLayoutRow::Item { y, .. } => *y + eff_row_h,
    }
}

fn resolve_row_at_y(st: &TableSharedInteraction, rel_y: f32) -> Option<usize> {
    if !rel_y.is_finite() || rel_y < 0.0 || st.layout_rows.is_empty() {
        return None;
    }
    let abs_y = rel_y + st.scroll_px;
    let idx = st
        .layout_rows
        .partition_point(|r| table_row_bottom_y(r, st.eff_cat_h, st.eff_row_h) <= abs_y);
    let r = st.layout_rows.get(idx)?;
    if abs_y >= table_row_top_y(r) && abs_y < table_row_bottom_y(r, st.eff_cat_h, st.eff_row_h) {
        Some(idx)
    } else {
        None
    }
}

fn target_vis_pos_in_band(
    item_y_positions: &[f32],
    engine: &MarketIndicesEngine,
    band_idx: usize,
    scroll_px: f32,
    point: LogicalPoint,
    slot_rect: LogicalRect,
    eff_row_h: f32,
) -> Option<usize> {
    let band = engine.projection().bands.get(band_idx)?;
    let end = band.end.min(item_y_positions.len());
    if band.start >= end {
        return None;
    }
    let rel_y = point.y.0 - slot_rect.origin.y.0 + scroll_px;
    let half_row = eff_row_h * 0.5;
    let slice = &item_y_positions[band.start..end];
    let idx = slice.partition_point(|&row_y| row_y + half_row < rel_y);
    let best_local = if idx == 0 {
        0
    } else if idx >= slice.len() {
        slice.len() - 1
    } else {
        let d_prev = (rel_y - (slice[idx - 1] + half_row)).abs();
        let d_curr = (rel_y - (slice[idx] + half_row)).abs();
        if d_prev <= d_curr { idx - 1 } else { idx }
    };
    Some(band.start + best_local)
}

fn wire_table_events(
    ctx: &mut UiContext<'_>,
    table_slot: NodeId,
    hover_drag_handle: NodeId,
    drag_indicator: NodeId,
    shared: Rc<RefCell<TableSharedInteraction>>,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
) {
    let sh_dh = Rc::clone(&shared);
    let a_dh = Rc::clone(actions);
    let d_dh = dispatcher.clone();
    ctx.window
        .on_event(hover_drag_handle, EventPhase::Target, move |ev, win| {
            if let RoutedEvent::PointerDown {
                button: PointerButton::Primary,
                position,
                ..
            } = ev.event
            {
                let mut st = sh_dh.borrow_mut();
                if let Some(row_idx) = st.hovered_row_idx
                    && let Some(&TableLayoutRow::Item {
                        topic, band_idx, ..
                    }) = st.layout_rows.get(row_idx)
                    && st.can_drag_bands.get(band_idx).copied().unwrap_or(false)
                {
                    st.pending_click = None;
                    st.active_drag = true;
                    st.dragging_flag.set(true);
                    drop(st);
                    win.capture_pointer_with_cursor(table_slot, Cursor::Grabbing);
                    push_action(
                        &a_dh,
                        &d_dh,
                        ViewAction::BeginDrag {
                            source: topic,
                            target_kind: DragSurfaceKind::Table,
                            pointer_pos: position,
                        },
                    );
                    return Propagation::Stop;
                }
            }
            Propagation::Continue
        });

    for phase in [EventPhase::Target, EventPhase::Bubble] {
        let sh = Rc::clone(&shared);
        let a = Rc::clone(actions);
        let d = dispatcher.clone();
        ctx.window
            .on_event(table_slot, phase, move |ev, win| match ev.event {
                RoutedEvent::PointerMove { position, .. } => {
                    let mut st = sh.borrow_mut();
                    if st.active_drag {
                        if let Some(mut info) = st.drag_info {
                            let end = info.band_end.min(st.item_y_positions.len());
                            if info.band_start < end {
                                let rel_y = position.y.0 - info.slot_origin_y + st.scroll_px;
                                let half_row = st.eff_row_h * 0.5;
                                let slice = &st.item_y_positions[info.band_start..end];
                                let idx = slice.partition_point(|&row_y| row_y + half_row < rel_y);
                                let best_local = if idx == 0 {
                                    0
                                } else if idx >= slice.len() {
                                    slice.len() - 1
                                } else {
                                    let d_prev = (rel_y - (slice[idx - 1] + half_row)).abs();
                                    let d_curr = (rel_y - (slice[idx] + half_row)).abs();
                                    if d_prev <= d_curr { idx - 1 } else { idx }
                                };
                                let target_vis_pos = info.band_start + best_local;
                                let target_y = st.item_y_positions[target_vis_pos];
                                let insert_after = target_vis_pos > info.source_vis_pos;
                                let line_y = if insert_after {
                                    target_y + st.eff_row_h
                                        - st.scroll_px
                                        - DRAG_INDICATOR_H_PX * 0.5
                                } else {
                                    target_y - st.scroll_px - DRAG_INDICATOR_H_PX * 0.5
                                };
                                let clamped_y = clamp_f32(
                                    line_y,
                                    0.0,
                                    (st.viewport_h - DRAG_INDICATOR_H_PX).max(0.0),
                                );
                                let next_rect = [
                                    info.slot_origin_x,
                                    info.slot_origin_y + clamped_y,
                                    st.viewport_w.max(1.0),
                                    DRAG_INDICATOR_H_PX,
                                ];
                                if info.last_rect != next_rect {
                                    info.last_rect = next_rect;
                                    info.last_target = target_vis_pos;
                                    st.drag_info = Some(info);
                                    drop(st);
                                    win.set_motion_rect(drag_indicator, next_rect);
                                }
                                return Propagation::Stop;
                            }
                        }
                        drop(st);
                        push_action(&a, &d, ViewAction::MoveDrag(position));
                        return Propagation::Stop;
                    }
                    let rect = win.node_screen_rect(table_slot);
                    let rel_y = position.y.0 - rect.origin.y.0;
                    let rel_x = position.x.0 - rect.origin.x.0;
                    let next_row = if rel_x >= 0.0
                        && rel_x < rect.size.width.0
                        && rel_y >= 0.0
                        && rel_y < rect.size.height.0
                    {
                        resolve_row_at_y(&st, rel_y)
                    } else {
                        None
                    };
                    let next_topic = next_row.and_then(|idx| match st.layout_rows.get(idx) {
                        Some(&TableLayoutRow::Item { topic, .. }) => Some(topic),
                        _ => None,
                    });
                    let changed = st.hovered_row_idx != next_row || st.hovered_topic != next_topic;
                    st.hovered_row_idx = next_row;
                    st.hovered_topic = next_topic;
                    if changed {
                        st.hover_dirty = true;
                    }
                    drop(st);
                    if changed || next_topic.is_some() {
                        push_action(
                            &a,
                            &d,
                            ViewAction::HoverTopic {
                                topic: next_topic,
                                anchor: None,
                                point: next_topic.map(|_| position),
                                enable_preview: true,
                            },
                        );
                    }
                    Propagation::Continue
                }
                RoutedEvent::PointerLeave if phase == EventPhase::Target => {
                    let mut st = sh.borrow_mut();
                    st.pending_click = None;
                    let had =
                        st.hovered_row_idx.take().is_some() || st.hovered_topic.take().is_some();
                    if had {
                        st.hover_dirty = true;
                    }
                    drop(st);
                    if had {
                        push_action(
                            &a,
                            &d,
                            ViewAction::HoverTopic {
                                topic: None,
                                anchor: None,
                                point: None,
                                enable_preview: true,
                            },
                        );
                    }
                    Propagation::Continue
                }
                RoutedEvent::PointerDown {
                    position,
                    button: PointerButton::Primary,
                    ..
                } if phase == EventPhase::Target => {
                    let rect = win.node_screen_rect(table_slot);
                    let rel_y = position.y.0 - rect.origin.y.0;
                    let rel_x = position.x.0 - rect.origin.x.0;
                    let mut st = sh.borrow_mut();
                    if let Some(row_idx) = resolve_row_at_y(&st, rel_y) {
                        let in_pin_col = (ROW_PAD_LEFT_PX - 2.0
                            ..=ROW_PAD_LEFT_PX + PIN_COL_W_PX + COL_GAP_PX)
                            .contains(&rel_x);
                        st.pending_click = Some(PendingTableClick {
                            row_idx,
                            in_pin_col,
                        });
                    }
                    Propagation::Stop
                }
                RoutedEvent::PointerUp {
                    position,
                    button: PointerButton::Primary,
                    ..
                } => {
                    let mut st = sh.borrow_mut();
                    if st.active_drag {
                        st.active_drag = false;
                        st.drag_info = None;
                        st.pending_click = None;
                        st.dragging_flag.set(false);
                        drop(st);
                        win.release_pointer(table_slot);
                        push_action(&a, &d, ViewAction::EndDrag(position));
                        return Propagation::Stop;
                    }
                    if phase == EventPhase::Target
                        && let Some(click) = st.pending_click.take()
                    {
                        let rect = win.node_screen_rect(table_slot);
                        let rel_y = position.y.0 - rect.origin.y.0;
                        if resolve_row_at_y(&st, rel_y) == Some(click.row_idx)
                            && let Some(&row) = st.layout_rows.get(click.row_idx)
                        {
                            drop(st);
                            match row {
                                TableLayoutRow::CategoryHeader { category, .. } => {
                                    push_action(
                                        &a,
                                        &d,
                                        ViewAction::ToggleCategoryCollapse(category),
                                    );
                                }
                                TableLayoutRow::Item { topic, .. } => {
                                    if click.in_pin_col {
                                        push_action(&a, &d, ViewAction::TogglePin(topic));
                                    } else {
                                        push_action(&a, &d, ViewAction::InspectTopic(topic));
                                    }
                                }
                            }
                            return Propagation::Stop;
                        }
                    }
                    Propagation::Continue
                }
                RoutedEvent::PointerCancel => {
                    let mut st = sh.borrow_mut();
                    let was_dragging = st.active_drag;
                    st.active_drag = false;
                    st.drag_info = None;
                    st.pending_click = None;
                    st.dragging_flag.set(false);
                    drop(st);
                    if was_dragging {
                        win.release_pointer(table_slot);
                        push_action(&a, &d, ViewAction::CancelDrag);
                        return Propagation::Stop;
                    }
                    Propagation::Continue
                }
                RoutedEvent::PointerDown {
                    position,
                    button: PointerButton::Secondary,
                    ..
                } if phase == EventPhase::Target => {
                    let rect = win.node_screen_rect(table_slot);
                    let rel_y = position.y.0 - rect.origin.y.0;
                    let st = sh.borrow();
                    if let Some(row_idx) = resolve_row_at_y(&st, rel_y)
                        && let Some(&TableLayoutRow::Item { topic, .. }) =
                            st.layout_rows.get(row_idx)
                    {
                        drop(st);
                        push_action(
                            &a,
                            &d,
                            ViewAction::OpenContextMenu {
                                topic,
                                pos: position,
                            },
                        );
                        return Propagation::Stop;
                    }
                    Propagation::Continue
                }
                RoutedEvent::Scroll { delta_y, .. } => {
                    if delta_y.is_finite() && delta_y.abs() > 0.01 {
                        let mut st = sh.borrow_mut();
                        let next = clamp_f32(st.scroll_px + delta_y, 0.0, st.max_scroll_px);
                        st.scroll_px = next;
                        drop(st);
                        push_action(&a, &d, ViewAction::ScrollTablePx(next));
                        return Propagation::Stop;
                    }
                    Propagation::Continue
                }
                _ => Propagation::Continue,
            });
    }
}

fn overlay_bar_layout(height_px: f32) -> LayoutStyle {
    LayoutStyle::default()
        .absolute()
        .inset_xy(px(0.0), px(0.0))
        .width_percent(1.0)
        .height(px(height_px))
}

fn hover_drag_handle_layout(height_px: f32) -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .absolute()
        .inset_xy(px(2.0), px(0.0))
        .size(px(DRAG_HANDLE_W_PX), px(height_px))
        .align_center()
        .justify_center()
        .overflow_hidden()
}

fn mount_overlay_bar(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    height_px: f32,
    visual: VisualStyle,
) -> NodeId {
    let node = ctx.mount_box(parent, overlay_bar_layout(height_px), visual);
    ctx.window.set_pointer_transparent(node, true);
    ctx.set_a11y_hidden(node, true);
    ctx.window
        .set_motion_scalar(node, PropertyKind::Opacity, 0.0);
    ctx.window
        .set_motion_scalar(node, PropertyKind::TranslateY, 0.0);
    node
}

fn mount_header_col(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    col: TableColumn,
    tier: TableWidthTier,
    lang: &LanguageState,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
) -> HeaderColDom {
    let sort_col = col.sort_column();
    let vis = if sort_col.is_some() {
        VisualStyle::default().with_radius(ctx.theme.radius.base)
    } else {
        VisualStyle::default()
    };
    let text = col.header_key().map(|k| lang.text(k)).unwrap_or_default();
    let root = ctx.mount_box(parent, header_col_layout(col, tier), vis);
    ctx.set_a11y(root, accesskit::Role::ColumnHeader, text.clone(), None);
    ctx.set_a11y_hidden(root, col == TableColumn::Pin || !tier.shows_column(col));

    if col == TableColumn::Pin {
        return HeaderColDom {
            col,
            root,
            label: None,
            sort_icon: None,
            last_text: SmolStr::new_static(""),
            last_sort: None,
        };
    }

    if let Some(sc) = sort_col {
        ctx.set_focusable(root, FocusPolicy::TabStop);
        ctx.set_cursor(root, Cursor::Pointer);
        ctx.window
            .set_state_style(root, header_hover_state_style(&ctx.theme));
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
            ) {
                push_action(&a, &d, ViewAction::ClickSort(sc));
                Propagation::Stop
            } else {
                Propagation::Continue
            }
        });
    }

    let align = header_text_align(col);
    let style = header_label_style(&ctx.theme, ctx.theme.palette.text_muted, align);

    let (label, sort_icon) = if sort_col.is_none() {
        let lbl = ctx.mount_text_styled(
            root,
            text.clone(),
            style,
            LayoutStyle::default()
                .min_width(px(0.0))
                .flex_shrink(1.0)
                .overflow_hidden(),
        );
        ctx.window.set_pointer_transparent(lbl, true);
        (Some(lbl), None)
    } else if col.is_right_aligned() {
        let icon = Icon::new(IconName::SortDesc)
            .size(px(10.0))
            .color(ctx.theme.palette.accent)
            .mount(ctx, root);
        ctx.window.set_pointer_transparent(icon, true);
        ctx.set_a11y_hidden(icon, true);
        let _ = ctx
            .window
            .set_visual_style(icon, VisualStyle::default().with_opacity(0.0));
        let lbl = ctx.mount_text_styled(
            root,
            text.clone(),
            style,
            LayoutStyle::default()
                .min_width(px(0.0))
                .flex_shrink(1.0)
                .overflow_hidden(),
        );
        ctx.window.set_pointer_transparent(lbl, true);
        (Some(lbl), Some(icon))
    } else if col == TableColumn::Session {
        let spacer = ctx.mount_box(
            root,
            LayoutStyle::default()
                .size(px(10.0), px(10.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(spacer, true);
        ctx.set_a11y_hidden(spacer, true);
        let lbl = ctx.mount_text_styled(
            root,
            text.clone(),
            style,
            LayoutStyle::default()
                .min_width(px(0.0))
                .flex_shrink(1.0)
                .overflow_hidden(),
        );
        ctx.window.set_pointer_transparent(lbl, true);
        let icon = Icon::new(IconName::SortAsc)
            .size(px(10.0))
            .color(ctx.theme.palette.accent)
            .mount(ctx, root);
        ctx.window.set_pointer_transparent(icon, true);
        ctx.set_a11y_hidden(icon, true);
        let _ = ctx
            .window
            .set_visual_style(icon, VisualStyle::default().with_opacity(0.0));
        (Some(lbl), Some(icon))
    } else {
        let lbl = ctx.mount_text_styled(
            root,
            text.clone(),
            style,
            LayoutStyle::default()
                .min_width(px(0.0))
                .flex_shrink(1.0)
                .overflow_hidden(),
        );
        ctx.window.set_pointer_transparent(lbl, true);
        let icon = Icon::new(IconName::SortAsc)
            .size(px(10.0))
            .color(ctx.theme.palette.accent)
            .mount(ctx, root);
        ctx.window.set_pointer_transparent(icon, true);
        ctx.set_a11y_hidden(icon, true);
        let _ = ctx
            .window
            .set_visual_style(icon, VisualStyle::default().with_opacity(0.0));
        (Some(lbl), Some(icon))
    };

    HeaderColDom {
        col,
        root,
        label,
        sort_icon,
        last_text: text,
        last_sort: None,
    }
}

fn mount_row_slot(
    ctx: &mut UiContext<'_>,
    backdrop_layer: NodeId,
    rows_layer: NodeId,
    slot_idx: usize,
    tier: TableWidthTier,
    eff_row_h: f32,
) -> TableRowSlot {
    let p = ctx.theme.palette;

    let flash_bar = mount_overlay_bar(
        ctx,
        backdrop_layer,
        eff_row_h,
        VisualStyle::default().with_background(Color::TRANSPARENT),
    );

    let row_node = ctx.mount_box(
        rows_layer,
        slot_outer_layout(eff_row_h),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(row_node, true);
    ctx.set_a11y(
        row_node,
        accesskit::Role::Row,
        format_smolstr!("row {slot_idx}"),
        None,
    );

    let cat_box = ctx.mount_box(
        row_node,
        LayoutStyle::default().display_none(),
        VisualStyle::default().with_background(p.section_card),
    );
    ctx.window.set_pointer_transparent(cat_box, true);

    let cat_chevron = Icon::new(IconName::ChevronDown)
        .icon_size(IconSize::Xs)
        .color(p.text_muted)
        .mount(ctx, cat_box);
    ctx.window.set_pointer_transparent(cat_chevron, true);

    let cat_title_lbl = ctx.mount_text_styled(
        cat_box,
        SmolStr::new_static(""),
        cat_title_style(&ctx.theme, p.text_secondary),
        LayoutStyle::default().flex_shrink(1.0).min_width(px(0.0)),
    );
    ctx.window.set_pointer_transparent(cat_title_lbl, true);

    let cat_count_lbl = ctx.mount_text_styled(
        cat_box,
        SmolStr::new_static(""),
        header_label_style(&ctx.theme, p.text_muted, TextAlign::Start),
        LayoutStyle::default().flex_shrink(0.0),
    );
    ctx.window.set_pointer_transparent(cat_count_lbl, true);

    let item_box = ctx.mount_box(row_node, row_bar_layout(eff_row_h), VisualStyle::default());
    ctx.window.set_pointer_transparent(item_box, true);

    let cells = std::array::from_fn(|i| {
        let col = TableColumn::ALL[i];
        let cell = ctx.mount_box(item_box, row_col_layout(col, tier), VisualStyle::default());
        ctx.window.set_pointer_transparent(cell, true);
        cell
    });

    let pin_icon = Icon::new(IconName::Pin)
        .size(px(PIN_ICON_PX))
        .color(p.text_dim)
        .mount(ctx, cells[TableColumn::Pin.index()]);
    ctx.window.set_pointer_transparent(pin_icon, true);
    ctx.set_a11y_hidden(pin_icon, true);
    let _ = ctx
        .window
        .set_visual_style(pin_icon, VisualStyle::default().with_opacity(0.25));

    let name_col = ctx.mount_box(
        cells[TableColumn::Name.index()],
        LayoutStyle::default()
            .column()
            .flex_grow(1.0)
            .flex_basis(px(0.0))
            .min_width(px(0.0))
            .justify_center()
            .overflow_hidden(),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(name_col, true);

    let name_row_top = ctx.mount_box(
        name_col,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .gap(px(4.0), px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(name_row_top, true);

    let name_lbl = ctx.mount_text_styled(
        name_row_top,
        SmolStr::new_static(""),
        row_name_style(&ctx.theme, p.text_primary),
        LayoutStyle::default()
            .flex_grow(1.0)
            .flex_shrink(1.0)
            .min_width(px(0.0)),
    );
    ctx.window.set_pointer_transparent(name_lbl, true);

    let compare_dot = ctx.mount_box(
        name_row_top,
        LayoutStyle::default()
            .size(px(5.0), px(5.0))
            .flex_shrink(0.0),
        VisualStyle::default()
            .with_background(p.accent)
            .with_radius(ctx.theme.radius.pill)
            .with_opacity(0.0),
    );
    ctx.window.set_pointer_transparent(compare_dot, true);
    ctx.set_a11y_hidden(compare_dot, true);

    let overflow_dot = ctx.mount_box(
        name_row_top,
        LayoutStyle::default()
            .size(px(5.0), px(5.0))
            .flex_shrink(0.0),
        VisualStyle::default()
            .with_background(p.warning)
            .with_radius(ctx.theme.radius.pill)
            .with_opacity(0.0),
    );
    ctx.window.set_pointer_transparent(overflow_dot, true);
    ctx.set_a11y_hidden(overflow_dot, true);

    let code_lbl = ctx.mount_text_styled(
        name_col,
        SmolStr::new_static(""),
        row_code_style(&ctx.theme, p.text_muted),
        LayoutStyle::default()
            .width_percent(1.0)
            .min_width(px(0.0))
            .overflow_hidden(),
    );
    ctx.window.set_pointer_transparent(code_lbl, true);

    let latest_lbl = ctx.mount_text_styled(
        cells[TableColumn::Latest.index()],
        SmolStr::new_static(""),
        numeric_cell_style(&ctx.theme, p.text_primary),
        LayoutStyle::default()
            .width_percent(1.0)
            .min_width(px(0.0))
            .overflow_hidden(),
    );
    ctx.window.set_pointer_transparent(latest_lbl, true);

    let change_lbl = ctx.mount_text_styled(
        cells[TableColumn::Change.index()],
        SmolStr::new_static(""),
        numeric_cell_style(&ctx.theme, p.text_secondary),
        LayoutStyle::default()
            .width_percent(1.0)
            .min_width(px(0.0))
            .overflow_hidden(),
    );
    ctx.window.set_pointer_transparent(change_lbl, true);

    let pct_lbl = ctx.mount_text_styled(
        cells[TableColumn::ChangePct.index()],
        SmolStr::new_static(""),
        numeric_cell_style(&ctx.theme, p.text_secondary),
        LayoutStyle::default()
            .width_percent(1.0)
            .min_width(px(0.0))
            .overflow_hidden(),
    );
    ctx.window.set_pointer_transparent(pct_lbl, true);

    let hl_col = ctx.mount_box(
        cells[TableColumn::HighLow.index()],
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .min_width(px(0.0))
            .justify_center()
            .gap(px(0.0), px(1.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(hl_col, true);

    let high_lbl = ctx.mount_text_styled(
        hl_col,
        SmolStr::new_static("--"),
        numeric_compact_style(&ctx.theme, p.text_secondary, TextAlign::End),
        LayoutStyle::default()
            .width_percent(1.0)
            .min_width(px(0.0))
            .overflow_hidden(),
    );
    ctx.window.set_pointer_transparent(high_lbl, true);

    let low_lbl = ctx.mount_text_styled(
        hl_col,
        SmolStr::new_static("--"),
        numeric_compact_style(&ctx.theme, p.text_muted, TextAlign::End),
        LayoutStyle::default()
            .width_percent(1.0)
            .min_width(px(0.0))
            .overflow_hidden(),
    );
    ctx.window.set_pointer_transparent(low_lbl, true);

    let range_na_lbl = ctx.mount_text_styled(
        cells[TableColumn::RangeBar.index()],
        SmolStr::new_static("--"),
        numeric_compact_style(&ctx.theme, p.text_muted, TextAlign::Center),
        LayoutStyle::default().width_percent(1.0).overflow_hidden(),
    );
    ctx.window.set_pointer_transparent(range_na_lbl, true);
    let _ = ctx
        .window
        .set_visual_style(range_na_lbl, VisualStyle::default().with_opacity(1.0));

    let range_overlay_wrap = ctx.mount_box(
        cells[TableColumn::RangeBar.index()],
        LayoutStyle::default()
            .row()
            .absolute()
            .inset_all(px(0.0))
            .align_center()
            .justify_center(),
        VisualStyle::default().with_opacity(0.0),
    );
    ctx.window.set_pointer_transparent(range_overlay_wrap, true);

    let range_track_wrap = ctx.mount_box(
        range_overlay_wrap,
        LayoutStyle::default()
            .relative()
            .size(px(RANGE_DRAW_W_PX), px(RANGE_DRAW_H_PX)),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(range_track_wrap, true);

    let range_track = ctx.mount_box(
        range_track_wrap,
        LayoutStyle::default()
            .absolute()
            .inset_xy(px(0.0), px((RANGE_DRAW_H_PX - RANGE_TRACK_H_PX) * 0.5))
            .size(px(RANGE_DRAW_W_PX), px(RANGE_TRACK_H_PX)),
        VisualStyle::default()
            .with_background(p.divider)
            .with_radius(ctx.theme.radius.pill),
    );
    ctx.window.set_pointer_transparent(range_track, true);
    ctx.set_a11y_hidden(range_track, true);

    let range_dot = ctx.mount_box(
        range_track_wrap,
        LayoutStyle::default()
            .absolute()
            .inset_xy(px(0.0), px((RANGE_DRAW_H_PX - RANGE_DOT_PX) * 0.5))
            .size(px(RANGE_DOT_PX), px(RANGE_DOT_PX)),
        VisualStyle::default()
            .with_background(p.text_muted)
            .with_radius(ctx.theme.radius.pill),
    );
    ctx.window.set_pointer_transparent(range_dot, true);
    ctx.set_a11y_hidden(range_dot, true);

    let session_badge = Badge::new("")
        .tone(BadgeTone::Neutral)
        .tabular(true)
        .mount(ctx, cells[TableColumn::Session.index()]);
    ctx.window
        .set_pointer_transparent(session_badge.root(), true);

    let updated_lbl = ctx.mount_text_styled(
        cells[TableColumn::UpdatedAt.index()],
        SmolStr::new_static(""),
        numeric_compact_style(&ctx.theme, p.text_muted, TextAlign::End),
        LayoutStyle::default()
            .width_percent(1.0)
            .min_width(px(0.0))
            .overflow_hidden(),
    );
    ctx.window.set_pointer_transparent(updated_lbl, true);

    TableRowSlot {
        flash_bar,
        row_node,
        cat_box,
        cat_chevron,
        cat_title_lbl,
        cat_count_lbl,
        item_box,
        cells,
        pin_icon,
        name_lbl,
        code_lbl,
        compare_dot,
        overflow_dot,
        latest_lbl,
        change_lbl,
        pct_lbl,
        high_lbl,
        low_lbl,
        range_na_lbl,
        range_overlay_wrap,
        range_track,
        range_dot,
        session_badge,
        updated_lbl,
        slot_kind: SlotKind::Item,
        bound_topic: None,
        last_tier: Some(tier),
        quote_synced_cols: 0,
        last_cat_collapsed: None,
        last_cat_title: SmolStr::new_static(""),
        last_cat_count: usize::MAX,
        last_pinned: None,
        last_compare: Some(false),
        last_overflow: Some(false),
        last_name: SmolStr::new_static(""),
        last_code: SmolStr::new_static(""),
        last_latest: SmolStr::new_static(""),
        last_change: SmolStr::new_static(""),
        last_pct: SmolStr::new_static(""),
        last_high: SmolStr::new_static(""),
        last_low: SmolStr::new_static(""),
        last_updated: SmolStr::new_static(""),
        last_range_na: None,
        last_range_x: None,
        last_range_dot_col: None,
        last_price_color: None,
        last_change_color: None,
        last_pct_color: None,
        last_hl_colors: None,
        last_updated_color: None,
        last_hl_key: None,
        last_ts_key: None,
        last_session: None,
        last_quote_ver: u64::MAX,
        last_scheme: None,
        last_offset_secs: i32::MIN,
        last_is_zh: false,
        last_eff_h: eff_row_h,
        last_flash_y: -1.0,
        last_span_local_y: 0.0,
        last_span_h: -1.0,
        last_span_input_y: f32::NAN,
        last_span_dpr: 0.0,
        flash_active: false,
    }
}

struct CatSlotSync {
    category: CategoryIdx,
    count: usize,
    collapsed: bool,
    eff_cat_h: f32,
}

struct ItemSlotSync {
    topic: TopicIdx,
    local_y: f32,
    slot_rect: LogicalRect,
    eff_row_h: f32,
    dpr: f32,
    allow_visual_rect: bool,
    tier: TableWidthTier,
    flash_action: SlotFlashAction,
    offset: UtcOffset,
    is_zh: bool,
}

fn sync_cat_slot(
    window: &mut Window,
    theme: &Theme,
    lang: &LanguageState,
    engine: &MarketIndicesEngine,
    slot: &mut TableRowSlot,
    args: CatSlotSync,
) {
    let CatSlotSync {
        category,
        count,
        collapsed,
        eff_cat_h,
    } = args;
    let p = theme.palette;
    slot.bound_topic = None;
    let kind_changed = slot.slot_kind != SlotKind::CategoryHeader;
    let eff_h_changed = (slot.last_eff_h - eff_cat_h).abs() > 1e-4;
    if kind_changed || eff_h_changed {
        slot.slot_kind = SlotKind::CategoryHeader;
        slot.last_eff_h = eff_cat_h;
        slot.last_span_h = -1.0;
        let _ = window.set_layout_style(slot.row_node, slot_outer_layout(eff_cat_h));
        let _ = window.set_layout_style(slot.cat_box, cat_box_layout(eff_cat_h));
        if kind_changed {
            let _ = window.set_layout_style(slot.item_box, LayoutStyle::default().display_none());
            window.set_a11y_hidden(slot.row_node, false);
            if slot.flash_active {
                slot.flash_active = false;
                window.cancel_node_animations(slot.flash_bar);
                window.animate_color(
                    Some(slot.flash_bar),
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

    if slot.last_cat_collapsed != Some(collapsed) {
        slot.last_cat_collapsed = Some(collapsed);
        let icon = if collapsed {
            IconName::ChevronRight
        } else {
            IconName::ChevronDown
        };
        Icon::new(icon)
            .icon_size(IconSize::Xs)
            .color(p.text_muted)
            .update_node(window, slot.cat_chevron, p.text_muted);
    }

    let title = engine.category(category).map_or("", |c| {
        if lang.current() == Locale::ZhCn && !c.name.zh.is_empty() {
            c.name.zh.as_str()
        } else {
            c.name.en.as_str()
        }
    });
    if slot.last_cat_title.as_str() != title || slot.last_cat_count != count {
        let title_smol = SmolStr::new(title);
        slot.last_cat_title = title_smol.clone();
        slot.last_cat_count = count;
        window.set_text_content(
            slot.cat_title_lbl,
            TextContent::styled(title_smol, cat_title_style(theme, p.text_secondary)),
        );
        let cnt_txt = format_smolstr!("({count})");
        window.set_text_content(
            slot.cat_count_lbl,
            TextContent::styled(
                cnt_txt,
                header_label_style(theme, p.text_muted, TextAlign::Start),
            ),
        );
        window.set_a11y_label(slot.row_node, format_smolstr!("{title} ({count})"));
    }
}

fn sync_item_slot(
    window: &mut Window,
    theme: &Theme,
    lang: &LanguageState,
    engine: &MarketIndicesEngine,
    slot: &mut TableRowSlot,
    args: ItemSlotSync,
) -> Option<(f32, f32)> {
    let ItemSlotSync {
        topic,
        local_y,
        slot_rect,
        eff_row_h,
        dpr,
        allow_visual_rect,
        tier,
        flash_action,
        offset,
        is_zh,
    } = args;
    let Some(rec) = engine.topic(topic) else {
        hide_row_slot(window, slot);
        return None;
    };

    let p = theme.palette;
    let rebind = slot.slot_kind != SlotKind::Item || slot.bound_topic != Some(topic);
    slot.bound_topic = Some(topic);

    let kind_changed = slot.slot_kind != SlotKind::Item;
    let eff_h_changed = (slot.last_eff_h - eff_row_h).abs() > 1e-4;
    if kind_changed || eff_h_changed {
        slot.slot_kind = SlotKind::Item;
        slot.last_eff_h = eff_row_h;
        let _ = window.set_layout_style(slot.row_node, slot_outer_layout(eff_row_h));
        let _ = window.set_layout_style(slot.item_box, row_bar_layout(eff_row_h));
        let _ = window.set_layout_style(slot.flash_bar, overlay_bar_layout(eff_row_h));
        if kind_changed {
            let _ = window.set_layout_style(slot.cat_box, LayoutStyle::default().display_none());
            window.set_a11y_hidden(slot.row_node, false);
        }
    }
    if slot.last_tier != Some(tier) {
        let prev_tier = slot.last_tier;
        slot.last_tier = Some(tier);
        for col in TableColumn::ALL {
            if prev_tier.is_some_and(|p| p.shows_column(col) == tier.shows_column(col)) {
                continue;
            }
            let _ = window.set_layout_style(slot.cells[col.index()], row_col_layout(col, tier));
        }
    }
    if rebind {
        slot.last_span_h = -1.0;
    }
    let (flash_local_y, span_h) = if slot.last_span_h.is_finite()
        && slot.last_span_h > 0.0
        && (slot.last_span_input_y - local_y).abs() <= 0.01
        && (slot.last_span_dpr - dpr).abs() <= 1e-4
    {
        (slot.last_span_local_y, slot.last_span_h)
    } else {
        let (sy, sh) = if allow_visual_rect && !kind_changed && !eff_h_changed {
            row_vertical_span(window, Some(slot.row_node), slot_rect, local_y, eff_row_h)
        } else {
            (local_y, eff_row_h)
        };
        slot.last_span_local_y = sy;
        slot.last_span_h = sh;
        slot.last_span_input_y = local_y;
        slot.last_span_dpr = dpr;
        (sy, sh)
    };
    if (slot.last_flash_y - flash_local_y).abs() > 0.05 {
        slot.last_flash_y = flash_local_y;
        window.set_motion_scalar(slot.flash_bar, PropertyKind::TranslateY, flash_local_y);
    }

    if slot.last_pinned != Some(rec.pinned) {
        slot.last_pinned = Some(rec.pinned);
        let pin_icon_name = if rec.pinned {
            IconName::PinFill
        } else {
            IconName::Pin
        };
        let pin_col = if rec.pinned { p.accent } else { p.text_dim };
        Icon::new(pin_icon_name)
            .size(px(PIN_ICON_PX))
            .color(pin_col)
            .update_node(window, slot.pin_icon, pin_col);
        let _ = window.set_visual_style(
            slot.pin_icon,
            VisualStyle::default().with_opacity(if rec.pinned { 1.0 } else { 0.25 }),
        );
    }

    let mut a11y_needs_update = false;
    if rebind || slot.last_is_zh != is_zh {
        slot.last_is_zh = is_zh;
        let name = SmolStr::new(rec.localized_name(is_zh));
        if slot.last_name != name {
            slot.last_name = name.clone();
            window.set_text_content_paint_only(
                slot.name_lbl,
                TextContent::styled(name, row_name_style(theme, p.text_primary)),
            );
            a11y_needs_update = true;
        }
    }

    if slot.last_code != rec.code {
        slot.last_code = rec.code.clone();
        window.set_text_content_paint_only(
            slot.code_lbl,
            TextContent::styled(rec.code.clone(), row_code_style(theme, p.text_muted)),
        );
        a11y_needs_update = true;
    }

    if a11y_needs_update {
        window.set_a11y_label(
            slot.row_node,
            format_smolstr!("{} ({})", slot.last_name, slot.last_code),
        );
    }

    if slot.last_compare != Some(rec.in_compare) {
        slot.last_compare = Some(rec.in_compare);
        let _ = window.set_visual_style(
            slot.compare_dot,
            VisualStyle::default()
                .with_background(p.accent)
                .with_radius(theme.radius.pill)
                .with_opacity(if rec.in_compare { 1.0 } else { 0.0 }),
        );
    }

    let is_overflow = rec.quota == QuotaStatus::Overflow;
    if slot.last_overflow != Some(is_overflow) {
        slot.last_overflow = Some(is_overflow);
        let _ = window.set_visual_style(
            slot.overflow_dot,
            VisualStyle::default()
                .with_background(p.warning)
                .with_radius(theme.radius.pill)
                .with_opacity(if is_overflow { 1.0 } else { 0.0 }),
        );
    }

    let session_key = (rec.session.status, lang.current());
    if slot.last_session != Some(session_key) {
        slot.last_session = Some(session_key);
        slot.session_badge.set_content(
            window,
            format_session_state(lang, rec.session.status),
            session_badge_tone(rec.session.status),
            theme,
        );
    }

    let quote_ver = rec.quote.map_or(0, |q| q.version);
    let scheme = theme.config.market_scheme;
    let offset_secs = offset.whole_seconds();
    if rebind
        || slot.last_quote_ver != quote_ver
        || slot.last_scheme != Some(scheme)
        || slot.last_offset_secs != offset_secs
    {
        slot.last_quote_ver = quote_ver;
        slot.last_scheme = Some(scheme);
        slot.last_offset_secs = offset_secs;
        slot.quote_synced_cols = 0;
    }

    let mut needed_cols = QUOTE_COL_CORE;
    if tier.shows_column(TableColumn::Change) {
        needed_cols |= QUOTE_COL_CHANGE;
    }
    if tier.shows_column(TableColumn::HighLow) {
        needed_cols |= QUOTE_COL_HL;
    }
    if tier.shows_column(TableColumn::RangeBar) {
        needed_cols |= QUOTE_COL_RANGE;
    }
    if tier.shows_column(TableColumn::UpdatedAt) {
        needed_cols |= QUOTE_COL_UPDATED;
    }
    let missing_cols = needed_cols & !slot.quote_synced_cols;
    if missing_cols != 0 {
        slot.quote_synced_cols |= missing_cols;
        let dec = rec.clamped_decimals();
        let (price_col, delta_col) = if let Some(q) = rec.quote {
            let p_col = match q.direction {
                MoveDirection::Up => p.market_up,
                MoveDirection::Down => p.market_down,
                MoveDirection::Flat => p.text_primary,
            };
            let d_col = match q.direction {
                MoveDirection::Up => p.market_up,
                MoveDirection::Down => p.market_down,
                MoveDirection::Flat => p.text_secondary,
            };
            (p_col, d_col)
        } else {
            (p.text_muted, p.text_muted)
        };

        if (missing_cols & QUOTE_COL_CORE) != 0 {
            let (latest_txt, pct_txt) = if let Some(q) = rec.quote {
                (
                    format_price(q.last_price, dec, rec.asset_class),
                    format_change_pct(q.change_pct),
                )
            } else {
                (SmolStr::new_static("--"), SmolStr::new_static("--"))
            };
            if slot.last_price_color != Some(price_col) {
                slot.last_latest = latest_txt.clone();
                slot.last_price_color = Some(price_col);
                window.set_text_content_paint_only(
                    slot.latest_lbl,
                    TextContent::styled(latest_txt, numeric_cell_style(theme, price_col)),
                );
            } else if slot.last_latest != latest_txt {
                slot.last_latest = latest_txt.clone();
                window.set_text_paint_only(slot.latest_lbl, latest_txt);
            }

            if slot.last_pct_color != Some(delta_col) {
                slot.last_pct = pct_txt.clone();
                slot.last_pct_color = Some(delta_col);
                window.set_text_content_paint_only(
                    slot.pct_lbl,
                    TextContent::styled(pct_txt, numeric_cell_style(theme, delta_col)),
                );
            } else if slot.last_pct != pct_txt {
                slot.last_pct = pct_txt.clone();
                window.set_text_paint_only(slot.pct_lbl, pct_txt);
            }
        }

        if (missing_cols & QUOTE_COL_CHANGE) != 0 {
            let change_txt = if let Some(q) = rec.quote {
                format_signed_change(q.delta, dec, rec.asset_class)
            } else {
                SmolStr::new_static("--")
            };
            if slot.last_change_color != Some(delta_col) {
                slot.last_change = change_txt.clone();
                slot.last_change_color = Some(delta_col);
                window.set_text_content_paint_only(
                    slot.change_lbl,
                    TextContent::styled(change_txt, numeric_cell_style(theme, delta_col)),
                );
            } else if slot.last_change != change_txt {
                slot.last_change = change_txt.clone();
                window.set_text_paint_only(slot.change_lbl, change_txt);
            }
        }

        if (missing_cols & QUOTE_COL_HL) != 0 {
            let hl_colors = (p.text_secondary, p.text_muted);
            if let Some(q) = rec.quote {
                let hl_key = (
                    q.high_price.to_bits(),
                    q.low_price.to_bits(),
                    dec,
                    rec.asset_class as u8,
                );
                if slot.last_hl_key != Some(hl_key) || slot.last_hl_colors != Some(hl_colors) {
                    slot.last_hl_key = Some(hl_key);
                    let high_txt = format_price(q.high_price, dec, rec.asset_class);
                    let low_txt = format_price(q.low_price, dec, rec.asset_class);
                    if slot.last_hl_colors != Some(hl_colors) {
                        slot.last_high = high_txt.clone();
                        slot.last_low = low_txt.clone();
                        slot.last_hl_colors = Some(hl_colors);
                        window.set_text_content_paint_only(
                            slot.high_lbl,
                            TextContent::styled(
                                high_txt,
                                numeric_compact_style(theme, hl_colors.0, TextAlign::End),
                            ),
                        );
                        window.set_text_content_paint_only(
                            slot.low_lbl,
                            TextContent::styled(
                                low_txt,
                                numeric_compact_style(theme, hl_colors.1, TextAlign::End),
                            ),
                        );
                    } else {
                        if slot.last_high != high_txt {
                            slot.last_high = high_txt.clone();
                            window.set_text_paint_only(slot.high_lbl, high_txt);
                        }
                        if slot.last_low != low_txt {
                            slot.last_low = low_txt.clone();
                            window.set_text_paint_only(slot.low_lbl, low_txt);
                        }
                    }
                }
            } else {
                slot.last_hl_key = None;
                let na_txt = SmolStr::new_static("--");
                if slot.last_hl_colors != Some(hl_colors) {
                    slot.last_high = na_txt.clone();
                    slot.last_low = na_txt.clone();
                    slot.last_hl_colors = Some(hl_colors);
                    window.set_text_content_paint_only(
                        slot.high_lbl,
                        TextContent::styled(
                            na_txt.clone(),
                            numeric_compact_style(theme, hl_colors.0, TextAlign::End),
                        ),
                    );
                    window.set_text_content_paint_only(
                        slot.low_lbl,
                        TextContent::styled(
                            na_txt,
                            numeric_compact_style(theme, hl_colors.1, TextAlign::End),
                        ),
                    );
                } else {
                    if slot.last_high != na_txt {
                        slot.last_high = na_txt.clone();
                        window.set_text_paint_only(slot.high_lbl, na_txt.clone());
                    }
                    if slot.last_low != na_txt {
                        slot.last_low = na_txt.clone();
                        window.set_text_paint_only(slot.low_lbl, na_txt);
                    }
                }
            }
        }

        if (missing_cols & QUOTE_COL_RANGE) != 0 {
            let range_pos = rec
                .quote
                .and_then(|q| q.range_pos.filter(|v| v.is_finite()));
            if let Some(pos) = range_pos {
                if slot.last_range_na != Some(false) {
                    slot.last_range_na = Some(false);
                    let _ = window.set_visual_style(
                        slot.range_na_lbl,
                        VisualStyle::default().with_opacity(0.0),
                    );
                    let _ = window.set_visual_style(
                        slot.range_overlay_wrap,
                        VisualStyle::default().with_opacity(1.0),
                    );
                }
                let norm = clamp_f32(pos as f32, 0.0, 1.0);
                let dot_x = norm * (RANGE_DRAW_W_PX - RANGE_DOT_PX);
                if slot
                    .last_range_x
                    .is_none_or(|prev| (prev - dot_x).abs() > 0.01)
                {
                    slot.last_range_x = Some(dot_x);
                    window.set_motion_scalar(slot.range_dot, PropertyKind::TranslateX, dot_x);
                }
                let dot_col = rec.quote.map_or(p.text_muted, |q| match q.direction {
                    MoveDirection::Up => p.market_up,
                    MoveDirection::Down => p.market_down,
                    MoveDirection::Flat => p.text_muted,
                });
                if slot.last_range_dot_col != Some(dot_col) {
                    slot.last_range_dot_col = Some(dot_col);
                    let _ = window.set_visual_style(
                        slot.range_dot,
                        VisualStyle::default()
                            .with_background(dot_col)
                            .with_radius(theme.radius.pill),
                    );
                }
            } else if slot.last_range_na != Some(true) {
                slot.last_range_na = Some(true);
                let _ = window
                    .set_visual_style(slot.range_na_lbl, VisualStyle::default().with_opacity(1.0));
                let _ = window.set_visual_style(
                    slot.range_overlay_wrap,
                    VisualStyle::default().with_opacity(0.0),
                );
            }
        }

        if (missing_cols & QUOTE_COL_UPDATED) != 0 {
            if let Some(q) = rec.quote {
                let ts_key = (q.timestamp_ms.div_euclid(1000), offset_secs);
                if slot.last_ts_key != Some(ts_key) || slot.last_updated_color != Some(p.text_muted)
                {
                    slot.last_ts_key = Some(ts_key);
                    let updated_txt = format_hhmmss(q.timestamp_ms, offset);
                    if slot.last_updated_color != Some(p.text_muted) {
                        slot.last_updated = updated_txt.clone();
                        slot.last_updated_color = Some(p.text_muted);
                        window.set_text_content_paint_only(
                            slot.updated_lbl,
                            TextContent::styled(
                                updated_txt,
                                numeric_compact_style(theme, p.text_muted, TextAlign::End),
                            ),
                        );
                    } else if slot.last_updated != updated_txt {
                        slot.last_updated = updated_txt.clone();
                        window.set_text_paint_only(slot.updated_lbl, updated_txt);
                    }
                }
            } else {
                slot.last_ts_key = None;
                let updated_txt = SmolStr::new_static("--:--:--");
                if slot.last_updated_color != Some(p.text_muted) {
                    slot.last_updated = updated_txt.clone();
                    slot.last_updated_color = Some(p.text_muted);
                    window.set_text_content_paint_only(
                        slot.updated_lbl,
                        TextContent::styled(
                            updated_txt,
                            numeric_compact_style(theme, p.text_muted, TextAlign::End),
                        ),
                    );
                } else if slot.last_updated != updated_txt {
                    slot.last_updated = updated_txt.clone();
                    window.set_text_paint_only(slot.updated_lbl, updated_txt);
                }
            }
        }
    }

    apply_row_flash(window, theme, slot, flash_action);
    Some((flash_local_y, span_h))
}

fn hide_row_slot(window: &mut Window, slot: &mut TableRowSlot) {
    slot.bound_topic = None;
    slot.last_span_h = -1.0;
    if slot.slot_kind != SlotKind::Hidden {
        slot.slot_kind = SlotKind::Hidden;
        slot.flash_active = false;
        let _ = window.set_layout_style(slot.row_node, LayoutStyle::default().display_none());
        window.set_a11y_hidden(slot.row_node, true);
        window.cancel_node_animations(slot.flash_bar);
        window.animate_color(
            Some(slot.flash_bar),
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

fn apply_row_flash(
    window: &mut Window,
    theme: &Theme,
    slot: &mut TableRowSlot,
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
            window.cancel_node_animations(slot.flash_bar);
            window.animate_color(
                Some(slot.flash_bar),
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
            window.cancel_node_animations(slot.flash_bar);
            window.animate_color(
                Some(slot.flash_bar),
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
                window.cancel_node_animations(slot.flash_bar);
                window.animate_color(
                    Some(slot.flash_bar),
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

fn slot_outer_layout(height_px: f32) -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .min_width(px(0.0))
        .height(px(height_px))
        .flex_shrink(0.0)
        .overflow_hidden()
}

fn cat_box_layout(height_px: f32) -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .height(px(height_px))
        .padding(LogicalEdges::xy(px(8.0), px(0.0)))
        .align_center()
        .gap(px(6.0), px(0.0))
        .overflow_hidden()
}

fn row_bar_layout(height_px: f32) -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .min_width(px(0.0))
        .height(px(height_px))
        .flex_shrink(0.0)
        .padding(LogicalEdges {
            left: px(ROW_PAD_LEFT_PX),
            right: px(ROW_PAD_RIGHT_PX),
            top: px(0.0),
            bottom: px(0.0),
        })
        .align_center()
        .gap(px(COL_GAP_PX), px(0.0))
        .overflow_hidden()
}

fn col_track_base(col: TableColumn) -> LayoutStyle {
    let base = LayoutStyle::default()
        .row()
        .height_percent(1.0)
        .align_center()
        .overflow_hidden();
    match col {
        TableColumn::Pin => base
            .width(px(PIN_COL_W_PX))
            .flex_shrink(0.0)
            .justify_center(),
        TableColumn::Name => base
            .flex_grow(2.2)
            .flex_basis(px(0.0))
            .min_width(px(84.0))
            .padding(LogicalEdges {
                left: px(CELL_EDGE_INSET_PX),
                right: px(0.0),
                top: px(0.0),
                bottom: px(0.0),
            })
            .gap(px(4.0), px(0.0)),
        TableColumn::Latest => base
            .flex_grow(1.1)
            .flex_basis(px(0.0))
            .min_width(px(48.0))
            .padding(LogicalEdges {
                left: px(0.0),
                right: px(CELL_EDGE_INSET_PX),
                top: px(0.0),
                bottom: px(0.0),
            })
            .justify_end(),
        TableColumn::Change => base
            .flex_grow(1.0)
            .flex_basis(px(0.0))
            .min_width(px(44.0))
            .padding(LogicalEdges {
                left: px(0.0),
                right: px(CELL_EDGE_INSET_PX),
                top: px(0.0),
                bottom: px(0.0),
            })
            .justify_end(),
        TableColumn::ChangePct => base
            .width(px(PCT_COL_W_PX))
            .flex_shrink(0.0)
            .padding(LogicalEdges {
                left: px(0.0),
                right: px(CELL_EDGE_INSET_PX),
                top: px(0.0),
                bottom: px(0.0),
            })
            .justify_end(),
        TableColumn::HighLow => base
            .width(px(HL_COL_W_PX))
            .flex_shrink(0.0)
            .padding(LogicalEdges {
                left: px(0.0),
                right: px(CELL_EDGE_INSET_PX),
                top: px(0.0),
                bottom: px(0.0),
            })
            .justify_end(),
        TableColumn::Sparkline => base
            .width(px(SPARK_COL_W_PX))
            .flex_shrink(0.0)
            .justify_center(),
        TableColumn::RangeBar => base
            .relative()
            .width(px(RANGE_COL_W_PX))
            .flex_shrink(0.0)
            .justify_center(),
        TableColumn::Session => base
            .width(px(SESSION_COL_W_PX))
            .flex_shrink(0.0)
            .justify_center(),
        TableColumn::UpdatedAt => base
            .width(px(UPDATED_COL_W_PX))
            .flex_shrink(0.0)
            .padding(LogicalEdges {
                left: px(0.0),
                right: px(CELL_EDGE_INSET_PX),
                top: px(0.0),
                bottom: px(0.0),
            })
            .justify_end(),
    }
}

fn header_col_layout(col: TableColumn, tier: TableWidthTier) -> LayoutStyle {
    let mut base = col_track_base(col);
    if col.sort_column().is_some() {
        base = base.gap(px(2.0), px(0.0)).height(px(22.0));
    }
    if tier.shows_column(col) {
        base
    } else {
        base.display_none()
    }
}

fn row_col_layout(col: TableColumn, tier: TableWidthTier) -> LayoutStyle {
    let base = col_track_base(col);
    if tier.shows_column(col) {
        base
    } else {
        base.display_none()
    }
}

fn header_text_align(col: TableColumn) -> TextAlign {
    if col.is_right_aligned() {
        TextAlign::End
    } else if matches!(
        col,
        TableColumn::Pin | TableColumn::Sparkline | TableColumn::RangeBar | TableColumn::Session
    ) {
        TextAlign::Center
    } else {
        TextAlign::Start
    }
}

fn header_hover_state_style(theme: &Theme) -> NodeStateStyle {
    let p = theme.palette;
    let m = theme.motion;
    NodeStateStyle::default()
        .with_rest(StateStyleTarget::default().with_fill(Color::TRANSPARENT))
        .with_hover(StateStyleTarget::default().with_fill(p.hover_veil))
        .with_pressed(StateStyleTarget::default().with_fill(p.active_veil))
        .with_focus_ring(theme.focus_ring())
        .with_durations(m.hover_duration_s, m.press_duration_s)
}

fn header_label_style(theme: &Theme, color: Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Meta, color);
    ts.align = align;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

fn cat_title_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::SectionTitle, color);
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

fn row_name_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::ControlLabel, color);
    ts.align = TextAlign::Start;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

fn row_code_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Meta, color).tabular();
    ts.align = TextAlign::Start;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

fn numeric_cell_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Numeric, color);
    ts.align = TextAlign::End;
    ts.tabular_nums = true;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts.max_lines = Some(1);
    ts
}

fn numeric_compact_style(theme: &Theme, color: Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(TextRole::NumericCompact, color);
    ts.align = align;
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

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use i18n::locale::Locale;
use kytrix_model::calendar::MarketSessionKind;
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    animation::PropertyKind,
    app::{LocalLayer, Window},
    color::Color,
    context::UiContext,
    controls::{
        feedback::BadgeTone,
        icon::{Icon, IconName},
        row_flash::{RowFlashHandle, RowFlashSpec},
        sparkline::SparklineData,
        table::{
            action_cells::{
                IconActionCell, IconActionCellHandle, RangeBarCell, RangeBarCellHandle,
                SparklineCell, SparklineCellHandle,
            },
            grid::{Table, TableConfig, TableHandle},
            spec::{
                ColumnAlign, ColumnSpec, SortCycle, SortDirection as TableSortDirection,
                TableSortState, apply_column_layout,
            },
            text_cells::{BadgeCell, BadgeCellHandle, NumericCell, NumericCellHandle},
        },
        text::{RetainedText, RetainedTextHandle, RetainedTextMode},
        virtual_list::{
            HoverOverlay, ListOverlayState, RowBindMeta, RowClickKind, RowSlot, RowSlotHost,
        },
    },
    event::{KeyCode, PointerButton},
    interaction::{EventPhase, Propagation, RoutedEvent},
    math::{
        LogicalEdges, LogicalPoint, LogicalRect, LogicalSize, clamp_f32, px, scale_logical_length,
    },
    runtime::types::Dispatcher,
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextOverflow, TextWrap},
    theme::{IconSize, MarketColorScheme, TerminalPalette, TextRole, Theme},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::{
    clock::format_hhmmss,
    config::{SortColumn, SortDirection, TableSort},
    engine::{MarketIndicesEngine, ProjectedRow},
    flash::{SlotFlashAction, TickFlashDirection, TickFlashTracker},
    format::{format_change_pct, format_price, format_session_state, format_signed_change},
    model::{CategoryIdx, MoveDirection, QuotaStatus, TopicIdx, session_badge_tone},
    scene::resolve_topic_sparkline,
    view::actions::{ActionSink, DragSurfaceKind, ViewAction, push_action},
};

const HEADER_H_PX: f32 = 28.0;
pub const ROW_H_PX: f32 = 36.0;
pub const CAT_HEADER_H_PX: f32 = 26.0;
const ROW_PAD_X_PX: f32 = 16.0;
const COL_GAP_PX: f32 = 6.0;
const PIN_COL_W_PX: f32 = 18.0;
const SPARK_COL_W_PX: f32 = 68.0;
const SPARK_DRAW_W_PX: f32 = 60.0;
const SPARK_DRAW_H_PX: f32 = 22.0;
const RANGE_COL_W_PX: f32 = 60.0;
const RANGE_DRAW_W_PX: f32 = 52.0;
const RANGE_DRAW_H_PX: f32 = 10.0;
const PCT_COL_W_PX: f32 = 72.0;
const HL_COL_W_PX: f32 = 92.0;
const SESSION_COL_W_PX: f32 = 88.0;
const UPDATED_COL_W_PX: f32 = 70.0;
const DRAG_HANDLE_W_PX: f32 = 14.0;
const DRAG_INDICATOR_H_PX: f32 = 2.0;
const ROW_OVERSCAN: usize = 2;

const QUOTE_COL_CORE: u8 = 1 << 0;
const QUOTE_COL_CHANGE: u8 = 1 << 1;
const QUOTE_COL_HL: u8 = 1 << 2;
const QUOTE_COL_RANGE: u8 = 1 << 3;
const QUOTE_COL_UPDATED: u8 = 1 << 4;
const QUOTE_COL_SPARK: u8 = 1 << 5;

const TIER1_BREAKPOINT_PX: f32 = 440.0;
const TIER2_BREAKPOINT_PX: f32 = 620.0;
const TIER3_BREAKPOINT_PX: f32 = 820.0;

const COL_ID_PIN: &str = "pin";
const COL_ID_NAME: &str = "name";
const COL_ID_LATEST: &str = "latest";
const COL_ID_CHANGE: &str = "change";
const COL_ID_CHANGE_PCT: &str = "change_pct";
const COL_ID_HIGH_LOW: &str = "high_low";
const COL_ID_SPARKLINE: &str = "sparkline";
const COL_ID_RANGE_BAR: &str = "range_bar";
const COL_ID_SESSION: &str = "session";
const COL_ID_UPDATED_AT: &str = "updated_at";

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

    fn sort_column_from_id(id: &str) -> Option<SortColumn> {
        match id {
            COL_ID_NAME => Some(SortColumn::Name),
            COL_ID_LATEST => Some(SortColumn::Latest),
            COL_ID_CHANGE => Some(SortColumn::Change),
            COL_ID_CHANGE_PCT => Some(SortColumn::ChangePct),
            COL_ID_SESSION => Some(SortColumn::Status),
            COL_ID_UPDATED_AT => Some(SortColumn::UpdatedAt),
            _ => None,
        }
    }

    const fn id_for_sort_column(col: SortColumn) -> &'static str {
        match col {
            SortColumn::Name => COL_ID_NAME,
            SortColumn::Latest => COL_ID_LATEST,
            SortColumn::Change => COL_ID_CHANGE,
            SortColumn::ChangePct => COL_ID_CHANGE_PCT,
            SortColumn::Status => COL_ID_SESSION,
            SortColumn::UpdatedAt => COL_ID_UPDATED_AT,
        }
    }
}

fn build_table_columns(lang: &LanguageState) -> Vec<ColumnSpec> {
    vec![
        ColumnSpec::fixed(COL_ID_PIN, "", PIN_COL_W_PX).align(ColumnAlign::Center),
        ColumnSpec::flex(COL_ID_NAME, lang.text("widget.market_indices.index"), 2.2)
            .align(ColumnAlign::Start)
            .sortable(true),
        ColumnSpec::flex(
            COL_ID_LATEST,
            lang.text("widget.market_indices.latest"),
            1.1,
        )
        .align(ColumnAlign::End)
        .sortable(true),
        ColumnSpec::flex(
            COL_ID_CHANGE,
            lang.text("widget.market_indices.change"),
            1.0,
        )
        .align(ColumnAlign::End)
        .sortable(true)
        .min_table_width(TIER1_BREAKPOINT_PX),
        ColumnSpec::fixed(
            COL_ID_CHANGE_PCT,
            lang.text("widget.market_indices.change_percent"),
            PCT_COL_W_PX,
        )
        .align(ColumnAlign::End)
        .sortable(true),
        ColumnSpec::fixed(
            COL_ID_HIGH_LOW,
            lang.text("widget.market_indices.high_low"),
            HL_COL_W_PX,
        )
        .align(ColumnAlign::End)
        .min_table_width(TIER2_BREAKPOINT_PX),
        ColumnSpec::fixed(
            COL_ID_SPARKLINE,
            lang.text("widget.market_indices.sparkline"),
            SPARK_COL_W_PX,
        )
        .align(ColumnAlign::Center)
        .min_table_width(TIER2_BREAKPOINT_PX),
        ColumnSpec::fixed(
            COL_ID_RANGE_BAR,
            lang.text("widget.market_indices.range"),
            RANGE_COL_W_PX,
        )
        .align(ColumnAlign::Center)
        .min_table_width(TIER3_BREAKPOINT_PX),
        ColumnSpec::fixed(
            COL_ID_SESSION,
            lang.text("widget.market_indices.sort.status"),
            SESSION_COL_W_PX,
        )
        .align(ColumnAlign::Center)
        .sortable(true)
        .min_table_width(TIER1_BREAKPOINT_PX),
        ColumnSpec::fixed(
            COL_ID_UPDATED_AT,
            lang.text("widget.market_indices.updated_at"),
            UPDATED_COL_W_PX,
        )
        .align(ColumnAlign::End)
        .sortable(true)
        .min_table_width(TIER3_BREAKPOINT_PX),
    ]
}

fn to_table_sort_state(sort: Option<TableSort>) -> Option<TableSortState> {
    let s = sort?;
    let direction = match s.direction {
        SortDirection::Asc => TableSortDirection::Asc,
        SortDirection::Desc => TableSortDirection::Desc,
    };
    Some(TableSortState {
        column_id: TableColumn::id_for_sort_column(s.column),
        direction,
    })
}

fn table_col_spec(col: TableColumn) -> ColumnSpec {
    match col {
        TableColumn::Pin => {
            ColumnSpec::fixed(COL_ID_PIN, "", PIN_COL_W_PX).align(ColumnAlign::Center)
        }
        TableColumn::Name => ColumnSpec::flex(COL_ID_NAME, "", 2.2),
        TableColumn::Latest => ColumnSpec::flex(COL_ID_LATEST, "", 1.1).align(ColumnAlign::End),
        TableColumn::Change => ColumnSpec::flex(COL_ID_CHANGE, "", 1.0).align(ColumnAlign::End),
        TableColumn::ChangePct => {
            ColumnSpec::fixed(COL_ID_CHANGE_PCT, "", PCT_COL_W_PX).align(ColumnAlign::End)
        }
        TableColumn::HighLow => {
            ColumnSpec::fixed(COL_ID_HIGH_LOW, "", HL_COL_W_PX).align(ColumnAlign::End)
        }
        TableColumn::Sparkline => {
            ColumnSpec::fixed(COL_ID_SPARKLINE, "", SPARK_COL_W_PX).align(ColumnAlign::Center)
        }
        TableColumn::RangeBar => {
            ColumnSpec::fixed(COL_ID_RANGE_BAR, "", RANGE_COL_W_PX).align(ColumnAlign::Center)
        }
        TableColumn::Session => {
            ColumnSpec::fixed(COL_ID_SESSION, "", SESSION_COL_W_PX).align(ColumnAlign::Center)
        }
        TableColumn::UpdatedAt => {
            ColumnSpec::fixed(COL_ID_UPDATED_AT, "", UPDATED_COL_W_PX).align(ColumnAlign::End)
        }
    }
}

fn table_cell_layout(col: TableColumn, tier: TableWidthTier) -> LayoutStyle {
    if !tier.shows_column(col) {
        return LayoutStyle::default().display_none();
    }
    let mut base = LayoutStyle::default()
        .row()
        .height_percent(1.0)
        .align_center();
    if col == TableColumn::Name {
        base = base.overflow_hidden();
    } else if col == TableColumn::RangeBar {
        base = base.relative();
    }
    apply_column_layout(&table_col_spec(col), base)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum TableRowKey {
    Category(CategoryIdx),
    Item(TopicIdx),
}

#[derive(Clone, Copy, Debug)]
enum TableLayoutRow {
    CategoryHeader {
        category: CategoryIdx,
        count: usize,
        collapsed: bool,
    },
    Item {
        topic: TopicIdx,
        band_idx: usize,
        y: f32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SlotKind {
    Unbound,
    CategoryHeader,
    Item,
}

struct TableBindCtx<'a> {
    lang: &'a LanguageState,
    is_zh: bool,
    engine: &'a MarketIndicesEngine,
    tier: TableWidthTier,
    offset: UtcOffset,
    palette_hash: u64,
    sparkline_updates: u64,
    all_wide_synced: bool,
    actions: &'a ActionSink,
    dispatcher: &'a Dispatcher,
}

struct MarketRowSlot {
    row_node: NodeId,
    flash: RowFlashHandle,
    cat_box: NodeId,
    cat_chevron: NodeId,
    cat_title_lbl: RetainedTextHandle,
    cat_count_lbl: RetainedTextHandle,
    item_box: NodeId,
    cells: [NodeId; 10],
    pin_action: IconActionCellHandle,
    name_lbl: RetainedTextHandle,
    code_lbl: RetainedTextHandle,
    compare_dot: NodeId,
    overflow_dot: NodeId,
    latest_cell: NumericCellHandle,
    change_cell: NumericCellHandle,
    pct_cell: NumericCellHandle,
    high_lbl: RetainedTextHandle,
    low_lbl: RetainedTextHandle,
    sparkline: SparklineCellHandle,
    range_na_lbl: RetainedTextHandle,
    range_bar_wrap: NodeId,
    range_bar: RangeBarCellHandle,
    session_cell: BadgeCellHandle,
    updated_cell: NumericCellHandle,
    slot_kind: SlotKind,
    bound_topic: Option<TopicIdx>,
    prev_flash_topic: Option<TopicIdx>,
    bound_topic_cell: Rc<Cell<Option<TopicIdx>>>,
    action_ctx: Rc<RefCell<Option<(ActionSink, Dispatcher)>>>,
    last_tier: Option<TableWidthTier>,
    quote_synced_cols: u8,
    last_cat_collapsed: Option<bool>,
    last_cat_title: SmolStr,
    last_cat_count: usize,
    last_pinned: Option<bool>,
    last_compare: Option<bool>,
    last_overflow: Option<bool>,
    last_range_na: Option<bool>,
    last_hl_key: Option<(u64, u64, u8, u8)>,
    last_ts_key: Option<(i64, i32)>,
    last_session: Option<(MarketSessionKind, Locale)>,
    last_quote_ver: u64,
    last_intraday_ver: u64,
    last_spark_key: Option<(TopicIdx, u64, u64, MarketColorScheme, u64)>,
    spark_has_content: bool,
    last_scheme: Option<MarketColorScheme>,
    last_offset_secs: i32,
    last_is_zh: bool,
    last_a11y_topic: Option<(TopicIdx, bool)>,
    flash_active: bool,
}

pub struct TableRowSlot<'a>(&'a MarketRowSlot);

impl<'a> TableRowSlot<'a> {
    pub const fn row_node(&self) -> NodeId {
        self.0.row_node
    }

    pub const fn cells(&self) -> &'a [NodeId; 10] {
        &self.0.cells
    }

    pub const fn pin_action_node(&self) -> NodeId {
        self.0.pin_action.root()
    }

    pub fn pin_icon_node(&self, window: &Window) -> Option<NodeId> {
        window.children(self.0.pin_action.root()).first().copied()
    }

    pub const fn high_lbl(&self) -> NodeId {
        self.0.high_lbl.node()
    }

    pub const fn low_lbl(&self) -> NodeId {
        self.0.low_lbl.node()
    }

    pub const fn range_na_lbl(&self) -> NodeId {
        self.0.range_na_lbl.node()
    }

    pub const fn range_bar_wrap(&self) -> NodeId {
        self.0.range_bar_wrap
    }

    pub const fn range_bar_canvas(&self) -> NodeId {
        self.0.range_bar.canvas_node()
    }

    pub const fn sparkline_canvas(&self) -> NodeId {
        self.0.sparkline.canvas_node()
    }
}

impl MarketRowSlot {
    fn invalidate_cache(&mut self) {
        self.last_cat_collapsed = None;
        self.last_cat_title = SmolStr::new_static("");
        self.last_cat_count = usize::MAX;
        self.last_pinned = None;
        self.last_compare = None;
        self.last_overflow = None;
        self.last_range_na = None;
        self.last_hl_key = None;
        self.last_ts_key = None;
        self.last_session = None;
        self.last_quote_ver = u64::MAX;
        self.last_intraday_ver = u64::MAX;
        self.last_spark_key = None;
        self.last_scheme = None;
        self.last_offset_secs = i32::MIN;
        self.quote_synced_cols = 0;
        self.last_a11y_topic = None;
    }

    fn apply_flash(&mut self, window: &mut Window, theme: &Theme, action: SlotFlashAction) {
        match action {
            SlotFlashAction::TriggerFresh {
                direction,
                peak_opacity,
                duration_s,
            } => {
                let col = theme.market_color(direction == TickFlashDirection::Up);
                self.flash.trigger(
                    window,
                    Some(col),
                    RowFlashSpec {
                        peak_opacity,
                        rest_opacity: 0.0,
                        duration_s,
                    },
                );
                self.flash_active = true;
            }
            SlotFlashAction::KeepRunning => {
                self.flash_active = true;
            }
            SlotFlashAction::TransferRemaining {
                direction,
                from_opacity,
                remaining_s,
            } => {
                let col = theme.market_color(direction == TickFlashDirection::Up);
                self.flash.trigger(
                    window,
                    Some(col),
                    RowFlashSpec {
                        peak_opacity: from_opacity,
                        rest_opacity: 0.0,
                        duration_s: remaining_s,
                    },
                );
                self.flash_active = true;
            }
            SlotFlashAction::EnsureOff => {
                if self.flash_active {
                    self.flash_active = false;
                    self.flash.reset(window, 0.0);
                }
            }
        }
    }
}

impl RowSlot for MarketRowSlot {
    type Item<'a> = TableLayoutRow;
    type Context<'a> = TableBindCtx<'a>;

    fn mount_slot(ctx: &mut UiContext<'_>, host: RowSlotHost) -> Self {
        let p = ctx.theme.palette;
        ctx.set_cursor(host.row_node, Cursor::Pointer);

        let flash =
            RowFlashHandle::mount_overlay(ctx, host.backdrop_slot.flash_host, Color::TRANSPARENT);

        let cat_box = ctx.mount_box(
            host.row_node,
            LayoutStyle::default().display_none(),
            VisualStyle::default().with_background(p.section_card),
        );
        ctx.window.set_pointer_transparent(cat_box, true);

        let cat_chevron = Icon::new(IconName::ChevronDown)
            .icon_size(IconSize::Xs)
            .color(p.text_muted)
            .mount(ctx, cat_box);
        ctx.window.set_pointer_transparent(cat_chevron, true);

        let cat_title_lbl = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::SectionTitle,
            p.text_secondary,
        )
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Ellipsis)
        .max_lines(Some(1))
        .pointer_transparent(true)
        .layout(LayoutStyle::default().flex_shrink(1.0).min_width(px(0.0)))
        .mount(ctx, cat_box, "");

        let cat_count_lbl =
            RetainedText::new(RetainedTextMode::FixedBox, TextRole::Meta, p.text_muted)
                .tabular(true)
                .wrap(TextWrap::NoWrap)
                .overflow(TextOverflow::Clip)
                .max_lines(Some(1))
                .pointer_transparent(true)
                .layout(LayoutStyle::default().flex_shrink(0.0))
                .mount(ctx, cat_box, "");

        let item_box = ctx.mount_box(host.row_node, item_bar_layout(), VisualStyle::default());
        ctx.window.set_pointer_transparent(item_box, true);

        let initial_tier = TableWidthTier::Wide;
        let cells = std::array::from_fn(|i| {
            let col = TableColumn::ALL[i];
            let cell = ctx.mount_box(
                item_box,
                table_cell_layout(col, initial_tier),
                VisualStyle::default(),
            );
            ctx.window.set_pointer_transparent(cell, true);
            cell
        });

        let bound_topic_cell: Rc<Cell<Option<TopicIdx>>> = Rc::new(Cell::new(None));
        let action_ctx: Rc<RefCell<Option<(ActionSink, Dispatcher)>>> = Rc::new(RefCell::new(None));

        let bt_pin = Rc::clone(&bound_topic_cell);
        let act_pin = Rc::clone(&action_ctx);
        let pin_action = IconActionCell::new(IconName::Pin, "Pin")
            .icon_size(IconSize::Xs)
            .size(px(PIN_COL_W_PX))
            .mount_with(ctx, cells[TableColumn::Pin.index()], move || {
                if let Some(topic) = bt_pin.get()
                    && let Some((actions, dispatcher)) = act_pin.borrow().as_ref()
                {
                    push_action(actions, dispatcher, ViewAction::TogglePin(topic));
                }
            });

        let name_col = ctx.mount_box(
            cells[TableColumn::Name.index()],
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .flex_basis(px(0.0))
                .min_width(px(0.0))
                .justify_center(),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(name_col, true);

        let name_row_top = ctx.mount_box(
            name_col,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .gap(px(4.0), px(0.0)),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(name_row_top, true);

        let name_lbl = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::ControlLabel,
            p.text_primary,
        )
        .align(TextAlign::Start)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Ellipsis)
        .max_lines(Some(1))
        .pointer_transparent(true)
        .layout(
            LayoutStyle::default()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_width(px(0.0)),
        )
        .mount(ctx, name_row_top, "");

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

        let code_lbl = RetainedText::new(RetainedTextMode::FixedBox, TextRole::Meta, p.text_muted)
            .tabular(true)
            .align(TextAlign::Start)
            .wrap(TextWrap::NoWrap)
            .overflow(TextOverflow::Ellipsis)
            .max_lines(Some(1))
            .pointer_transparent(true)
            .layout(LayoutStyle::default().width_percent(1.0).min_width(px(0.0)))
            .mount(ctx, name_col, "");

        let latest_cell = NumericCell::new(p.text_primary)
            .role(TextRole::Numeric)
            .align(TextAlign::End)
            .mount(ctx, cells[TableColumn::Latest.index()], "--");

        let change_cell = NumericCell::new(p.text_secondary)
            .role(TextRole::Numeric)
            .align(TextAlign::End)
            .mount(ctx, cells[TableColumn::Change.index()], "--");

        let pct_cell = NumericCell::new(p.text_secondary)
            .role(TextRole::Numeric)
            .align(TextAlign::End)
            .mount(ctx, cells[TableColumn::ChangePct.index()], "--");

        let hl_col = ctx.mount_box(
            cells[TableColumn::HighLow.index()],
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .min_width(px(0.0))
                .justify_center()
                .gap(px(0.0), px(1.0)),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(hl_col, true);

        let high_lbl = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            p.text_secondary,
        )
        .tabular(true)
        .align(TextAlign::End)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Clip)
        .max_lines(Some(1))
        .pointer_transparent(true)
        .layout(LayoutStyle::default().width_percent(1.0).min_width(px(0.0)))
        .mount(ctx, hl_col, "--");

        let low_lbl = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            p.text_muted,
        )
        .tabular(true)
        .align(TextAlign::End)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Clip)
        .max_lines(Some(1))
        .pointer_transparent(true)
        .layout(LayoutStyle::default().width_percent(1.0).min_width(px(0.0)))
        .mount(ctx, hl_col, "--");

        let sparkline = SparklineCell::new(px(SPARK_DRAW_W_PX), px(SPARK_DRAW_H_PX), p.text_muted)
            .layout(
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .height_percent(1.0)
                    .align_center()
                    .justify_center(),
            )
            .mount(
                ctx,
                cells[TableColumn::Sparkline.index()],
                SparklineData::new(&[]),
            );

        let range_na_lbl = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            p.text_muted,
        )
        .tabular(true)
        .align(TextAlign::Center)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Clip)
        .max_lines(Some(1))
        .pointer_transparent(true)
        .layout(LayoutStyle::default().width_percent(1.0))
        .mount(ctx, cells[TableColumn::RangeBar.index()], "--");
        ctx.window
            .set_motion_scalar(range_na_lbl.node(), PropertyKind::Opacity, 1.0);

        let range_bar_wrap = ctx.mount_box(
            cells[TableColumn::RangeBar.index()],
            LayoutStyle::default()
                .row()
                .absolute()
                .inset_all(px(0.0))
                .align_center()
                .justify_center(),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(range_bar_wrap, true);
        ctx.window
            .set_motion_scalar(range_bar_wrap, PropertyKind::Opacity, 0.0);

        let range_bar = RangeBarCell::new(px(RANGE_DRAW_W_PX), px(RANGE_DRAW_H_PX), p.text_muted)
            .marker(true)
            .mount(ctx, range_bar_wrap, 0.5);

        let session_cell = BadgeCell::new(BadgeTone::Neutral)
            .align(TextAlign::Center)
            .tabular(true)
            .layout(LayoutStyle::default().width_percent(1.0).min_width(px(0.0)))
            .mount(ctx, cells[TableColumn::Session.index()], "");

        let updated_cell = NumericCell::new(p.text_muted)
            .role(TextRole::NumericCompact)
            .align(TextAlign::End)
            .mount(ctx, cells[TableColumn::UpdatedAt.index()], "--:--:--");

        Self {
            row_node: host.row_node,
            flash,
            cat_box,
            cat_chevron,
            cat_title_lbl,
            cat_count_lbl,
            item_box,
            cells,
            pin_action,
            name_lbl,
            code_lbl,
            compare_dot,
            overflow_dot,
            latest_cell,
            change_cell,
            pct_cell,
            high_lbl,
            low_lbl,
            sparkline,
            range_na_lbl,
            range_bar_wrap,
            range_bar,
            session_cell,
            updated_cell,
            slot_kind: SlotKind::Item,
            bound_topic: None,
            prev_flash_topic: None,
            bound_topic_cell,
            action_ctx,
            last_tier: Some(initial_tier),
            quote_synced_cols: 0,
            last_cat_collapsed: None,
            last_cat_title: SmolStr::new_static(""),
            last_cat_count: usize::MAX,
            last_pinned: None,
            last_compare: Some(false),
            last_overflow: Some(false),
            last_range_na: None,
            last_hl_key: None,
            last_ts_key: None,
            last_session: None,
            last_quote_ver: u64::MAX,
            last_intraday_ver: u64::MAX,
            last_spark_key: None,
            spark_has_content: false,
            last_scheme: None,
            last_offset_secs: i32::MIN,
            last_is_zh: false,
            last_a11y_topic: None,
            flash_active: false,
        }
    }

    fn bind_slot(
        &mut self,
        ctx: &mut UiContext<'_>,
        _meta: &RowBindMeta,
        item: Self::Item<'_>,
        user: &mut Self::Context<'_>,
    ) {
        if self.action_ctx.borrow().is_none() {
            *self.action_ctx.borrow_mut() =
                Some((Rc::clone(user.actions), user.dispatcher.clone()));
        }
        let p = ctx.theme.palette;

        match item {
            TableLayoutRow::CategoryHeader {
                category,
                count,
                collapsed,
                ..
            } => {
                self.bound_topic = None;
                self.bound_topic_cell.set(None);
                if self.slot_kind != SlotKind::CategoryHeader {
                    self.slot_kind = SlotKind::CategoryHeader;
                    let _ = ctx.window.set_layout_style(self.cat_box, cat_box_layout());
                    let _ = ctx
                        .window
                        .set_layout_style(self.item_box, LayoutStyle::default().display_none());
                    if self.flash_active {
                        self.flash_active = false;
                        self.flash.reset(ctx.window, 0.0);
                    }
                }
                if self.last_cat_collapsed != Some(collapsed) {
                    self.last_cat_collapsed = Some(collapsed);
                    let icon = if collapsed {
                        IconName::ChevronRight
                    } else {
                        IconName::ChevronDown
                    };
                    Icon::new(icon)
                        .icon_size(IconSize::Xs)
                        .color(p.text_muted)
                        .update_node(ctx.window, self.cat_chevron, p.text_muted);
                }
                let title = user.engine.category(category).map_or("", |c| {
                    if user.is_zh && !c.name.zh.is_empty() {
                        c.name.zh.as_str()
                    } else {
                        c.name.en.as_str()
                    }
                });
                if self.last_cat_title.as_str() != title || self.last_cat_count != count {
                    self.last_cat_title = SmolStr::new(title);
                    self.last_cat_count = count;
                    let _ = self.cat_title_lbl.set_text(ctx.window, title);
                    let cnt_txt = format_smolstr!("({count})");
                    let _ = self.cat_count_lbl.set_text(ctx.window, cnt_txt.as_str());
                    ctx.window
                        .set_a11y_label(self.row_node, format_smolstr!("{title} ({count})"));
                }
            }
            TableLayoutRow::Item { topic, .. } => {
                let Some(rec) = user.engine.topic(topic) else {
                    self.bound_topic = None;
                    self.bound_topic_cell.set(None);
                    return;
                };
                let rebind = self.slot_kind != SlotKind::Item || self.bound_topic != Some(topic);
                self.bound_topic = Some(topic);
                self.bound_topic_cell.set(Some(topic));

                if self.slot_kind != SlotKind::Item {
                    self.slot_kind = SlotKind::Item;
                    let _ = ctx
                        .window
                        .set_layout_style(self.cat_box, LayoutStyle::default().display_none());
                    let _ = ctx
                        .window
                        .set_layout_style(self.item_box, item_bar_layout());
                }

                if self.last_tier != Some(user.tier) {
                    let prev_tier = self.last_tier;
                    self.last_tier = Some(user.tier);
                    for col in TableColumn::ALL {
                        if prev_tier
                            .is_some_and(|pt| pt.shows_column(col) == user.tier.shows_column(col))
                        {
                            continue;
                        }
                        let _ = ctx.window.set_layout_style(
                            self.cells[col.index()],
                            table_cell_layout(col, user.tier),
                        );
                    }
                }

                if self.last_pinned != Some(rec.pinned) {
                    self.last_pinned = Some(rec.pinned);
                    let pin_icon_name = if rec.pinned {
                        IconName::PinFill
                    } else {
                        IconName::Pin
                    };
                    self.pin_action
                        .set_icon(ctx.window, pin_icon_name, &ctx.theme);
                    self.pin_action
                        .set_active(ctx.window, rec.pinned, &ctx.theme);
                    let pin_custom = (!rec.pinned).then(|| p.text_dim.with_opacity(0.25));
                    self.pin_action
                        .set_color(ctx.window, pin_custom, &ctx.theme);
                }

                if rebind || self.last_is_zh != user.is_zh {
                    self.last_is_zh = user.is_zh;
                    let name = rec.localized_name(user.is_zh);
                    let _ = self.name_lbl.set_text(ctx.window, name);
                    let _ = self.code_lbl.set_text(ctx.window, rec.code.as_str());
                    if self.last_a11y_topic != Some((topic, user.is_zh)) {
                        self.last_a11y_topic = Some((topic, user.is_zh));
                        ctx.window.set_a11y_label(
                            self.row_node,
                            format_smolstr!("{name} ({})", rec.code),
                        );
                    }
                }

                if self.last_compare != Some(rec.in_compare) {
                    self.last_compare = Some(rec.in_compare);
                    let _ = ctx.window.set_visual_style(
                        self.compare_dot,
                        VisualStyle::default()
                            .with_background(p.accent)
                            .with_radius(ctx.theme.radius.pill)
                            .with_opacity(if rec.in_compare { 1.0 } else { 0.0 }),
                    );
                }

                let is_overflow = rec.quota == QuotaStatus::Overflow;
                if self.last_overflow != Some(is_overflow) {
                    self.last_overflow = Some(is_overflow);
                    let _ = ctx.window.set_visual_style(
                        self.overflow_dot,
                        VisualStyle::default()
                            .with_background(p.warning)
                            .with_radius(ctx.theme.radius.pill)
                            .with_opacity(if is_overflow { 1.0 } else { 0.0 }),
                    );
                }

                if user.tier.shows_column(TableColumn::Session) {
                    let session_key = (rec.session.status, user.lang.current());
                    if self.last_session != Some(session_key) {
                        self.last_session = Some(session_key);
                        let label = format_session_state(user.lang, rec.session.status);
                        self.session_cell.set_content(
                            ctx.window,
                            label.as_str(),
                            session_badge_tone(rec.session.status),
                            &ctx.theme,
                        );
                    }
                }

                let quote_ver = rec.quote.map_or(0, |q| q.version);
                let intraday_ver = rec.intraday.version;
                let scheme = ctx.theme.config.market_scheme;
                let offset_secs = user.offset.whole_seconds();
                if rebind
                    || self.last_quote_ver != quote_ver
                    || self.last_intraday_ver != intraday_ver
                    || self.last_scheme != Some(scheme)
                    || self.last_offset_secs != offset_secs
                {
                    self.last_quote_ver = quote_ver;
                    self.last_intraday_ver = intraday_ver;
                    self.last_scheme = Some(scheme);
                    self.last_offset_secs = offset_secs;
                    self.quote_synced_cols = 0;
                }

                let mut needed_cols = QUOTE_COL_CORE;
                if user.tier.shows_column(TableColumn::Change) {
                    needed_cols |= QUOTE_COL_CHANGE;
                }
                if user.tier.shows_column(TableColumn::HighLow) {
                    needed_cols |= QUOTE_COL_HL;
                }
                if user.tier.shows_column(TableColumn::Sparkline) {
                    needed_cols |= QUOTE_COL_SPARK;
                }
                if user.tier.shows_column(TableColumn::RangeBar) {
                    needed_cols |= QUOTE_COL_RANGE;
                }
                if user.tier.shows_column(TableColumn::UpdatedAt) {
                    needed_cols |= QUOTE_COL_UPDATED;
                }

                let missing_cols = needed_cols & !self.quote_synced_cols;
                if missing_cols != 0 {
                    self.quote_synced_cols |= missing_cols;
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
                        let _ = self.latest_cell.set_text_and_color(
                            ctx.window,
                            latest_txt.as_str(),
                            price_col,
                        );
                        let _ = self.pct_cell.set_text_and_color(
                            ctx.window,
                            pct_txt.as_str(),
                            delta_col,
                        );
                    }

                    if (missing_cols & QUOTE_COL_CHANGE) != 0 {
                        let change_txt = if let Some(q) = rec.quote {
                            format_signed_change(q.delta, dec, rec.asset_class)
                        } else {
                            SmolStr::new_static("--")
                        };
                        let _ = self.change_cell.set_text_and_color(
                            ctx.window,
                            change_txt.as_str(),
                            delta_col,
                        );
                    }

                    if (missing_cols & QUOTE_COL_HL) != 0 {
                        if let Some(q) = rec.quote {
                            let hl_key = (
                                q.high_price.to_bits(),
                                q.low_price.to_bits(),
                                dec,
                                rec.asset_class as u8,
                            );
                            if self.last_hl_key != Some(hl_key) {
                                self.last_hl_key = Some(hl_key);
                                let high_txt = format_price(q.high_price, dec, rec.asset_class);
                                let low_txt = format_price(q.low_price, dec, rec.asset_class);
                                let _ = self.high_lbl.set_text(ctx.window, high_txt.as_str());
                                let _ = self.low_lbl.set_text(ctx.window, low_txt.as_str());
                            }
                        } else if self.last_hl_key.take().is_some()
                            || self.high_lbl.last_text() != "--"
                        {
                            let _ = self.high_lbl.set_text(ctx.window, "--");
                            let _ = self.low_lbl.set_text(ctx.window, "--");
                        }
                    }

                    if (missing_cols & QUOTE_COL_RANGE) != 0 {
                        let range_pos = rec
                            .quote
                            .and_then(|q| q.range_pos.filter(|v| v.is_finite()));
                        if let Some(pos) = range_pos {
                            if self.last_range_na != Some(false) {
                                self.last_range_na = Some(false);
                                ctx.window.set_motion_scalar(
                                    self.range_na_lbl.node(),
                                    PropertyKind::Opacity,
                                    0.0,
                                );
                                ctx.window.set_motion_scalar(
                                    self.range_bar_wrap,
                                    PropertyKind::Opacity,
                                    1.0,
                                );
                            }
                            let norm = clamp_f32(pos as f32, 0.0, 1.0);
                            let dot_col = rec.quote.map_or(p.text_muted, |q| match q.direction {
                                MoveDirection::Up => p.market_up,
                                MoveDirection::Down => p.market_down,
                                MoveDirection::Flat => p.text_muted,
                            });
                            let _ = self.range_bar.set_span(
                                ctx.window,
                                0.0,
                                norm,
                                Some(norm),
                                dot_col.with_opacity(0.45),
                                dot_col,
                            );
                        } else if self.last_range_na != Some(true) {
                            self.last_range_na = Some(true);
                            ctx.window.set_motion_scalar(
                                self.range_na_lbl.node(),
                                PropertyKind::Opacity,
                                1.0,
                            );
                            ctx.window.set_motion_scalar(
                                self.range_bar_wrap,
                                PropertyKind::Opacity,
                                0.0,
                            );
                        }
                    }

                    if (missing_cols & QUOTE_COL_SPARK) != 0 {
                        let spark_quote_sig = if rec.intraday.prices.len() >= 2 {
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
                            quote_ver
                        };
                        let spark_key = (
                            topic,
                            intraday_ver,
                            spark_quote_sig,
                            scheme,
                            user.palette_hash,
                        );
                        if self.last_spark_key != Some(spark_key) {
                            self.last_spark_key = Some(spark_key);
                            let sp = resolve_topic_sparkline(rec, &p);
                            if sp.is_empty() {
                                if self.spark_has_content {
                                    self.sparkline.clear(ctx.window);
                                    self.spark_has_content = false;
                                }
                            } else {
                                self.sparkline.update(ctx.window, sp.data(), sp.style);
                                self.spark_has_content = true;
                            }
                            user.sparkline_updates = user.sparkline_updates.wrapping_add(1);
                        }
                    }

                    if (missing_cols & QUOTE_COL_UPDATED) != 0 {
                        if let Some(q) = rec.quote {
                            let ts_key = (q.timestamp_ms.div_euclid(1000), offset_secs);
                            if self.last_ts_key != Some(ts_key) {
                                self.last_ts_key = Some(ts_key);
                                let updated_txt = format_hhmmss(q.timestamp_ms, user.offset);
                                let _ =
                                    self.updated_cell.set_text(ctx.window, updated_txt.as_str());
                            }
                        } else {
                            self.last_ts_key = None;
                            let _ = self.updated_cell.set_text(ctx.window, "--:--:--");
                        }
                    }
                }

                if (self.quote_synced_cols
                    & (QUOTE_COL_CORE
                        | QUOTE_COL_CHANGE
                        | QUOTE_COL_HL
                        | QUOTE_COL_SPARK
                        | QUOTE_COL_RANGE
                        | QUOTE_COL_UPDATED))
                    != (QUOTE_COL_CORE
                        | QUOTE_COL_CHANGE
                        | QUOTE_COL_HL
                        | QUOTE_COL_SPARK
                        | QUOTE_COL_RANGE
                        | QUOTE_COL_UPDATED)
                {
                    user.all_wide_synced = false;
                }
            }
        }
    }

    fn deactivate_slot(&mut self, window: &mut Window) {
        self.bound_topic = None;
        self.prev_flash_topic = None;
        self.bound_topic_cell.set(None);
        self.slot_kind = SlotKind::Unbound;
        if self.flash_active {
            self.flash_active = false;
            self.flash.reset(window, 0.0);
        }
    }

    fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        let p = theme.palette;
        let _ = window.set_visual_style(
            self.cat_box,
            VisualStyle::default().with_background(p.section_card),
        );
        self.cat_title_lbl
            .sync_theme(window, theme, p.text_secondary);
        self.cat_count_lbl.sync_theme(window, theme, p.text_muted);
        self.pin_action.sync_theme(window, theme);
        self.name_lbl.sync_theme(window, theme, p.text_primary);
        self.code_lbl.sync_theme(window, theme, p.text_muted);
        self.latest_cell.sync_theme(window, theme, p.text_primary);
        self.change_cell.sync_theme(window, theme, p.text_secondary);
        self.pct_cell.sync_theme(window, theme, p.text_secondary);
        self.high_lbl.sync_theme(window, theme, p.text_secondary);
        self.low_lbl.sync_theme(window, theme, p.text_muted);
        self.range_na_lbl.sync_theme(window, theme, p.text_muted);
        self.range_bar.sync_theme(window, theme);
        self.session_cell.sync_theme(window, theme);
        self.updated_cell.sync_theme(window, theme, p.text_muted);
        self.invalidate_cache();
    }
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
    hovered_row_idx: Option<usize>,
    hovered_topic: Option<TopicIdx>,
    hover_dirty: bool,
    active_drag: bool,
    drag_info: Option<ActiveTableDrag>,
    dragging_flag: Rc<Cell<bool>>,
    last_pointer_pos: Option<LogicalPoint>,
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
            hovered_row_idx: None,
            hovered_topic: None,
            hover_dirty: false,
            active_drag: false,
            drag_info: None,
            dragging_flag: Rc::new(Cell::new(false)),
            last_pointer_pos: None,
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
    table: TableHandle<TableRowKey, MarketRowSlot>,
    header_col_nodes: [NodeId; 10],
    drag_source_scrim: NodeId,
    drag_indicator: NodeId,
    hover_drag_handle: NodeId,
    hover_drag_icon: NodeId,
    keys_scratch: Vec<TableRowKey>,
    heights_scratch: Vec<f32>,
    visible_topics_scratch: Vec<Option<TopicIdx>>,
    prev_topics_scratch: Vec<Option<TopicIdx>>,
    flash_actions_scratch: Vec<SlotFlashAction>,
    sparkline_updates_total: u64,
    last_proj_ver: u64,
    last_data_ver: u64,
    last_sync_locale: Option<Locale>,
    last_sync_scheme: Option<MarketColorScheme>,
    last_sync_offset: Option<i32>,
    last_sync_vp_h: f32,
    last_sync_scroll_px: f32,
    all_slots_wide_synced: bool,
    any_row_flash: bool,
    last_header_locale: Option<Locale>,
    last_hover_scroll_px: f32,
    width_tier: TableWidthTier,
    total_content_h: f32,
    viewport_size: LogicalSize,
    last_dpr: f32,
    drag_handle_visible: bool,
    last_drag_handle_y: f32,
    drag_scrim_visible: bool,
    last_drag_scrim_y: f32,
    drag_indicator_visible: bool,
    last_drag_rect: Option<[f32; 4]>,
    shared: Rc<RefCell<TableSharedInteraction>>,
    last_geom: Rc<Cell<(f32, f32, f32, f32)>>,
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
        let eff_row_h = snap_logical_height(ROW_H_PX, dpr);
        let eff_cat_h = snap_logical_height(CAT_HEADER_H_PX, dpr);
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

        let a_sort = Rc::clone(actions);
        let d_sort = dispatcher.clone();
        let a_click = Rc::clone(actions);
        let d_click = dispatcher.clone();
        let a_act = Rc::clone(actions);
        let d_act = dispatcher.clone();
        let a_ctx = Rc::clone(actions);
        let d_ctx = dispatcher.clone();
        let sh_hov = Rc::clone(&shared);
        let a_hov = Rc::clone(actions);
        let d_hov = dispatcher.clone();
        let sh_sc = Rc::clone(&shared);
        let a_sc = Rc::clone(actions);
        let d_sc = dispatcher.clone();

        let table_cfg = TableConfig::<TableRowKey>::new(
            lang.text("widget.market_indices.table"),
            build_table_columns(lang),
        )
        .header_height(HEADER_H_PX)
        .row_height(ROW_H_PX)
        .padding_x(ROW_PAD_X_PX)
        .col_gap(COL_GAP_PX)
        .overscan(ROW_OVERSCAN)
        .sort_cycle(SortCycle::TriStateWithReset)
        .hover_overlay(HoverOverlay::SingleRow)
        .on_sort(move |col_id, _| {
            if let Some(sc) = TableColumn::sort_column_from_id(col_id) {
                push_action(&a_sort, &d_sort, ViewAction::ClickSort(sc));
            }
        })
        .on_click(move |key, _, kind| {
            if matches!(kind, RowClickKind::Primary | RowClickKind::DoubleClick) {
                match *key {
                    TableRowKey::Category(category) => {
                        push_action(
                            &a_click,
                            &d_click,
                            ViewAction::ToggleCategoryCollapse(category),
                        );
                    }
                    TableRowKey::Item(topic) => {
                        push_action(&a_click, &d_click, ViewAction::InspectTopic(topic));
                    }
                }
            }
        })
        .on_activate(move |key, _| match *key {
            TableRowKey::Category(category) => {
                push_action(&a_act, &d_act, ViewAction::ToggleCategoryCollapse(category));
            }
            TableRowKey::Item(topic) => {
                push_action(&a_act, &d_act, ViewAction::InspectTopic(topic));
            }
        })
        .on_context_menu(move |key, _, pos| {
            if let TableRowKey::Item(topic) = *key {
                push_action(&a_ctx, &d_ctx, ViewAction::OpenContextMenu { topic, pos });
            }
        })
        .on_hover(move |hit| {
            let (next_row, next_topic, pt) = {
                let mut st = sh_hov.borrow_mut();
                if st.active_drag {
                    return;
                }
                let next_row = hit.map(|(_, idx, _)| idx);
                let next_topic = hit.and_then(|(k, _, _)| match *k {
                    TableRowKey::Item(topic) => Some(topic),
                    TableRowKey::Category(_) => None,
                });
                let changed = st.hovered_row_idx != next_row || st.hovered_topic != next_topic;
                st.hovered_row_idx = next_row;
                st.hovered_topic = next_topic;
                if changed {
                    st.hover_dirty = true;
                }
                let point = next_topic.and_then(|_| {
                    st.last_pointer_pos.or_else(|| {
                        hit.map(|(_, _, r)| {
                            LogicalPoint::new(
                                px(r.origin.x.0 + r.size.width.0 * 0.5),
                                px(r.origin.y.0 + r.size.height.0 * 0.5),
                            )
                        })
                    })
                });
                (next_row, next_topic, point)
            };
            let _ = next_row;
            push_action(
                &a_hov,
                &d_hov,
                ViewAction::HoverTopic {
                    topic: next_topic,
                    anchor: None,
                    point: pt,
                    enable_preview: true,
                },
            );
        })
        .on_scroll(move |next_px| {
            sh_sc.borrow_mut().scroll_px = next_px;
            push_action(&a_sc, &d_sc, ViewAction::ScrollTablePx(next_px));
        });

        let table = Table::<TableRowKey, MarketRowSlot>::mount(ctx, root, table_cfg);
        let header_root = table.header_node().expect("table header");
        let header_track = ctx.window.children(header_root)[0];
        let hdr_children = ctx.window.children(header_track);
        let header_col_nodes: [NodeId; 10] = std::array::from_fn(|i| hdr_children[i]);

        let list_root = table.list_root();
        let initial_tier = TableWidthTier::from_width(ctx.window.viewport().width.0);

        let drag_source_scrim = ctx.mount_box(
            list_root,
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
            list_root,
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

        let hover_drag_handle = ctx.mount_box(
            list_root,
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

        wire_drag_and_pointer_events(
            ctx,
            list_root,
            hover_drag_handle,
            drag_indicator,
            Rc::clone(&shared),
            actions,
            dispatcher,
        );

        let last_geom = Rc::new(Cell::new((0.0_f32, 0.0_f32, 0.0_f32, 0.0_f32)));
        let lg_cb = Rc::clone(&last_geom);
        let a_sz = Rc::clone(actions);
        let d_sz = dispatcher.clone();
        ctx.window.on_layout_change(list_root, move |geom, _| {
            let w = geom.world_rect.size.width.0;
            let h = geom.world_rect.size.height.0;
            let pw = geom.physical_rect[2];
            let ph = geom.physical_rect[3];
            if !(w.is_finite() && h.is_finite() && w > 1.0 && h > 1.0) {
                return;
            }
            let (lw, lh, lpw, lph) = lg_cb.get();
            if (w - lw).abs() > 0.25
                || (h - lh).abs() > 0.25
                || (pw - lpw).abs() > 0.5
                || (ph - lph).abs() > 0.5
            {
                lg_cb.set((w, h, pw, ph));
                push_action(&a_sz, &d_sz, ViewAction::TableViewportResized);
            }
        });

        Self {
            root,
            table,
            header_col_nodes,
            drag_source_scrim,
            drag_indicator,
            hover_drag_handle,
            hover_drag_icon,
            keys_scratch: Vec::with_capacity(64),
            heights_scratch: Vec::with_capacity(64),
            visible_topics_scratch: Vec::with_capacity(32),
            prev_topics_scratch: Vec::with_capacity(32),
            flash_actions_scratch: Vec::with_capacity(32),
            sparkline_updates_total: 0,
            last_proj_ver: 0,
            last_data_ver: 0,
            last_sync_locale: None,
            last_sync_scheme: None,
            last_sync_offset: None,
            last_sync_vp_h: -1.0,
            last_sync_scroll_px: -1.0,
            all_slots_wide_synced: false,
            any_row_flash: false,
            last_header_locale: Some(lang.current()),
            last_hover_scroll_px: -1.0,
            width_tier: initial_tier,
            total_content_h: 0.0,
            viewport_size: LogicalSize::ZERO,
            last_dpr: dpr,
            drag_handle_visible: false,
            last_drag_handle_y: -1.0,
            drag_scrim_visible: false,
            last_drag_scrim_y: -1.0e9,
            drag_indicator_visible: false,
            last_drag_rect: None,
            shared,
            last_geom,
            actions: Rc::clone(actions),
            dispatcher: dispatcher.clone(),
            visible: true,
        }
    }

    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub fn header_row_node(&self) -> NodeId {
        self.table.header_node().expect("table header")
    }

    pub const fn table_slot(&self) -> NodeId {
        self.table.list_root()
    }

    pub const fn sparkline_updates_total(&self) -> u64 {
        self.sparkline_updates_total
    }

    pub fn header_col_node(&self, col: TableColumn) -> NodeId {
        self.header_col_nodes[col.index()]
    }

    pub fn slot_for_visible(&self, visible_index: usize) -> Option<TableRowSlot<'_>> {
        self.table.slot_for_visible(visible_index).map(TableRowSlot)
    }

    pub fn slot_for_row_node(&self, row_node: NodeId) -> Option<TableRowSlot<'_>> {
        let range = self.table.visible_range();
        let count = range.end.saturating_sub(range.start);
        for vis_idx in 0..count {
            if let Some(slot) = self.table.slot_for_visible(vis_idx)
                && slot.row_node == row_node
            {
                return Some(TableRowSlot(slot));
            }
        }
        None
    }

    pub fn visible_row_slot_count(&self) -> usize {
        let range = self.table.visible_range();
        range.end.saturating_sub(range.start)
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
        self.table.stats().list.slot_mounts as usize
    }

    pub const fn total_content_height(&self) -> f32 {
        self.total_content_h
    }

    pub fn max_scroll_px(&self) -> f32 {
        self.table.max_scroll_y()
    }

    pub fn is_hover_or_drag_active(&self) -> bool {
        let st = self.shared.borrow();
        st.hovered_topic.is_some() || st.active_drag
    }

    pub fn set_visible(&mut self, window: &mut Window, visible: bool) {
        if !visible {
            self.last_geom.set((0.0, 0.0, 0.0, 0.0));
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
            self.last_sync_vp_h = -1.0;
            self.hide_hover_drag_handle(window);
            self.cancel_drag(window);
        }
    }

    pub fn attach_escape_handler(&self, window: &mut Window, body_root: NodeId) {
        let shared = Rc::clone(&self.shared);
        let actions = Rc::clone(&self.actions);
        let dispatcher = self.dispatcher.clone();
        let drag_handle = self.hover_drag_handle;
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
                st.active_drag = false;
                st.drag_info = None;
                st.dragging_flag.set(false);
                drop(st);
                win.release_pointer(drag_handle);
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
            st.active_drag = false;
            st.drag_info = None;
            st.dragging_flag.set(false);
        }
        window.release_pointer(self.hover_drag_handle);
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
        let slot_rect = window.node_screen_rect(self.table.list_root());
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
        let slot_rect = window.node_screen_rect(self.table.list_root());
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
        let slot_rect = precomputed_geom
            .map_or_else(|| window.node_screen_rect(self.table.list_root()), |g| g.0);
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
        flash: &mut TickFlashTracker,
        opts: TableSyncOptions,
    ) {
        if !self.visible {
            return;
        }

        let slot_rect = ctx.window.node_screen_rect(self.table.list_root());
        let measured_vp_h = if slot_rect.size.height.0.is_finite() && slot_rect.size.height.0 > 1.0
        {
            slot_rect.size.height.0
        } else {
            0.0
        };
        let vp_w = if slot_rect.size.width.0.is_finite() && slot_rect.size.width.0 > 1.0 {
            slot_rect.size.width.0
        } else if opts.stage_size.width.0.is_finite() && opts.stage_size.width.0 > 1.0 {
            opts.stage_size.width.0
        } else {
            ctx.window.viewport().width.0.max(320.0)
        };
        let vp_h = if measured_vp_h > 1.0 {
            measured_vp_h
        } else {
            (opts.stage_size.height.0 - HEADER_H_PX - 1.0).max(1.0)
        };
        self.viewport_size = LogicalSize::new(px(vp_w), px(vp_h));

        let next_tier = TableWidthTier::from_width(vp_w);
        let tier_changed = self.width_tier != next_tier;
        if tier_changed {
            self.width_tier = next_tier;
        }

        let locale_changed = self.last_header_locale != Some(lang.current());
        if locale_changed {
            self.last_header_locale = Some(lang.current());
            self.table.set_columns(ctx, build_table_columns(lang), 0);
        }
        let target_sort = to_table_sort_state(engine.config.sort);
        self.table.set_sort(ctx, target_sort);

        let dpr = current_dpr(ctx.window);
        let dpr_changed = (dpr - self.last_dpr).abs() > 1e-4;
        let eff_row_h = snap_logical_height(ROW_H_PX, dpr);
        let eff_cat_h = snap_logical_height(CAT_HEADER_H_PX, dpr);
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
                .set_layout_style(self.hover_drag_handle, hover_drag_handle_layout(eff_row_h));
            let _ = ctx
                .window
                .set_layout_style(self.drag_source_scrim, overlay_bar_layout(eff_row_h));
        }

        let proj_ver = engine.projection_version();
        let rebuilt_layout = self.last_proj_ver != proj_ver || proj_ver == 0 || dpr_changed;
        if rebuilt_layout {
            self.last_proj_ver = proj_ver;
            self.rebuild_layout_rows(engine);
        }

        let (is_empty, hover_dirty_fast) = {
            let mut st = self.shared.borrow_mut();
            st.viewport_w = vp_w;
            st.viewport_h = vp_h;
            let h_dirty = st.hover_dirty
                || (st.hovered_row_idx.is_some()
                    && (self.last_hover_scroll_px - opts.scroll_px).abs() > 0.1)
                || (st.hovered_row_idx.is_none() && self.drag_handle_visible);
            (st.layout_rows.is_empty(), h_dirty)
        };

        let scheme = ctx.theme.config.market_scheme;
        let offset_secs = opts.offset.whole_seconds();
        if !rebuilt_layout
            && !dpr_changed
            && !tier_changed
            && !locale_changed
            && !is_empty
            && self.all_slots_wide_synced
            && self.last_data_ver == engine.data_version()
            && self.last_sync_locale == Some(lang.current())
            && self.last_sync_scheme == Some(scheme)
            && self.last_sync_offset == Some(offset_secs)
            && (self.last_sync_vp_h - measured_vp_h).abs() <= 0.5
            && measured_vp_h > 1.0
            && (self.last_sync_scroll_px - opts.scroll_px).abs() <= 0.01
            && !flash.has_active(opts.now_s, opts.reduce_motion)
            && !self.any_row_flash
            && opts.dragging.is_none()
            && !self.drag_indicator_visible
            && !hover_dirty_fast
        {
            return;
        }

        if is_empty {
            self.table.set_overlay_state(
                ctx.window,
                ListOverlayState::Empty {
                    title: lang.text("widget.market_indices.empty_no_matches"),
                    detail: SmolStr::new_static(""),
                },
            );
        } else {
            self.table
                .set_overlay_state(ctx.window, ListOverlayState::Ready);
        }

        if (self.table.scroll_y() - opts.scroll_px).abs() > 0.01 {
            self.table.set_scroll_y(ctx.window, opts.scroll_px);
        }

        let palette_hash = palette_spark_hash(&ctx.theme.palette, scheme);

        let mut bind_ctx = TableBindCtx {
            lang,
            is_zh: lang.current() == Locale::ZhCn,
            engine,
            tier: self.width_tier,
            offset: opts.offset,
            palette_hash,
            sparkline_updates: 0,
            all_wide_synced: true,
            actions: &self.actions,
            dispatcher: &self.dispatcher,
        };

        let shared_ref = &self.shared;
        self.table.sync_rows_variable(
            ctx,
            &self.keys_scratch,
            &self.heights_scratch,
            |row_idx| shared_ref.borrow().layout_rows[row_idx],
            &mut bind_ctx,
        );
        self.sparkline_updates_total = self
            .sparkline_updates_total
            .wrapping_add(bind_ctx.sparkline_updates);
        let all_wide_synced = bind_ctx.all_wide_synced;

        let actual_scroll_px = self.table.scroll_y();
        self.shared.borrow_mut().scroll_px = actual_scroll_px;

        self.visible_topics_scratch.clear();
        self.prev_topics_scratch.clear();
        let vis_topics = &mut self.visible_topics_scratch;
        let prev_topics = &mut self.prev_topics_scratch;
        self.table.for_each_visible_slot_mut(|_, slot| {
            vis_topics.push(slot.bound_topic);
            prev_topics.push(slot.prev_flash_topic);
        });
        flash.reconcile_slots(
            &self.visible_topics_scratch,
            &self.prev_topics_scratch,
            opts.now_s,
            opts.reduce_motion,
            &mut self.flash_actions_scratch,
        );
        let mut any_row_flash = false;
        let mut action_idx = 0usize;
        let flash_actions = &self.flash_actions_scratch;
        self.table.for_each_visible_slot_mut(|_, slot| {
            let action = flash_actions
                .get(action_idx)
                .copied()
                .unwrap_or(SlotFlashAction::EnsureOff);
            action_idx += 1;
            slot.apply_flash(ctx.window, &ctx.theme, action);
            slot.prev_flash_topic = slot.bound_topic;
            any_row_flash |= slot.flash_active;
        });

        let hover_needs_sync = {
            let mut st = self.shared.borrow_mut();
            let dirty = st.hover_dirty
                || (st.hovered_row_idx.is_some()
                    && ((self.last_hover_scroll_px - actual_scroll_px).abs() > 0.1
                        || dpr_changed
                        || rebuilt_layout))
                || (st.hovered_row_idx.is_none() && self.drag_handle_visible);
            st.hover_dirty = false;
            dirty
        };
        if hover_needs_sync {
            self.last_hover_scroll_px = actual_scroll_px;
            self.sync_hover_drag_handle(ctx.window);
        }

        if opts.dragging.is_some() || self.drag_indicator_visible || self.drag_scrim_visible {
            let live_tgt = self.shared.borrow().drag_info.map(|info| info.last_target);
            let drag_tuple = opts.dragging.map(|(topic, band_idx, src_pos, tgt_pos)| {
                (
                    topic,
                    band_idx,
                    src_pos,
                    live_tgt.unwrap_or(tgt_pos),
                    actual_scroll_px,
                )
            });
            self.sync_drag_indicator(ctx.window, Some(engine), drag_tuple);
        }

        self.last_data_ver = engine.data_version();
        self.last_sync_locale = Some(lang.current());
        self.last_sync_scheme = Some(scheme);
        self.last_sync_offset = Some(offset_secs);
        self.last_sync_vp_h = measured_vp_h;
        self.last_sync_scroll_px = actual_scroll_px;
        self.all_slots_wide_synced = all_wide_synced;
        self.any_row_flash = any_row_flash;
    }

    pub fn on_theme_or_locale(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        engine: &MarketIndicesEngine,
    ) {
        let p = ctx.theme.palette;
        self.table.set_columns(ctx, build_table_columns(lang), 0);
        self.table.sync_theme(ctx.window, &ctx.theme);
        self.table
            .set_sort(ctx, to_table_sort_state(engine.config.sort));
        self.last_header_locale = Some(lang.current());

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

        self.table
            .for_each_slot_mut(MarketRowSlot::invalidate_cache);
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
        self.keys_scratch.clear();
        self.heights_scratch.clear();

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
                    });
                    self.keys_scratch.push(TableRowKey::Category(category));
                    self.heights_scratch.push(CAT_HEADER_H_PX);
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
                    self.keys_scratch.push(TableRowKey::Item(topic));
                    self.heights_scratch.push(ROW_H_PX);
                    y += eff_row_h;
                }
            }
        }
        self.total_content_h = y;
    }

    fn sync_hover_drag_handle(&mut self, window: &mut Window) {
        let (hovered_row, scroll_px, active_drag) = {
            let st = self.shared.borrow();
            (st.hovered_row_idx, st.scroll_px, st.active_drag)
        };
        if active_drag {
            return;
        }
        let Some(row_idx) = hovered_row else {
            self.hide_hover_drag_handle(window);
            return;
        };
        let (local_y, can_drag) = {
            let st = self.shared.borrow();
            let Some(&row) = st.layout_rows.get(row_idx) else {
                drop(st);
                self.hide_hover_drag_handle(window);
                return;
            };
            match row {
                TableLayoutRow::Item { band_idx, y, .. } => {
                    let cd = st.can_drag_bands.get(band_idx).copied().unwrap_or(false);
                    (y - scroll_px, cd)
                }
                TableLayoutRow::CategoryHeader { .. } => {
                    drop(st);
                    self.hide_hover_drag_handle(window);
                    return;
                }
            }
        };

        if can_drag {
            if !self.drag_handle_visible || (self.last_drag_handle_y - local_y).abs() > 0.05 {
                self.last_drag_handle_y = local_y;
                window.set_motion_scalar(self.hover_drag_handle, PropertyKind::TranslateY, local_y);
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
        } else {
            self.hide_hover_drag_handle(window);
        }
    }

    fn hide_hover_drag_handle(&mut self, window: &mut Window) {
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

fn snap_logical_height(logical_h: f32, dpr: f32) -> f32 {
    let scale = if dpr.is_finite() && dpr > 0.0 {
        dpr
    } else {
        1.0
    };
    let h = if logical_h.is_finite() && logical_h > 0.0 {
        logical_h
    } else {
        1.0
    };
    scale_logical_length(h, scale).max(1.0) / scale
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

fn wire_drag_and_pointer_events(
    ctx: &mut UiContext<'_>,
    list_root: NodeId,
    hover_drag_handle: NodeId,
    drag_indicator: NodeId,
    shared: Rc<RefCell<TableSharedInteraction>>,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
) {
    let sh_cap = Rc::clone(&shared);
    let a_cap = Rc::clone(actions);
    let d_cap = dispatcher.clone();
    ctx.window
        .on_event(list_root, EventPhase::Capture, move |ev, _| {
            if let RoutedEvent::PointerMove { position, .. } = ev.event {
                let re_hover = {
                    let mut st = sh_cap.borrow_mut();
                    st.last_pointer_pos = Some(position);
                    if st.active_drag {
                        None
                    } else {
                        st.hovered_topic
                    }
                };
                if let Some(topic) = re_hover {
                    push_action(
                        &a_cap,
                        &d_cap,
                        ViewAction::HoverTopic {
                            topic: Some(topic),
                            anchor: None,
                            point: Some(position),
                            enable_preview: true,
                        },
                    );
                }
            }
            Propagation::Continue
        });

    let sh_dh = Rc::clone(&shared);
    let a_dh = Rc::clone(actions);
    let d_dh = dispatcher.clone();
    ctx.window
        .on_event(hover_drag_handle, EventPhase::Target, move |ev, win| {
            match ev.event {
                RoutedEvent::PointerDown {
                    button: PointerButton::Primary,
                    position,
                    ..
                } => {
                    let mut st = sh_dh.borrow_mut();
                    if let Some(row_idx) = st.hovered_row_idx
                        && let Some(&TableLayoutRow::Item {
                            topic, band_idx, ..
                        }) = st.layout_rows.get(row_idx)
                        && st.can_drag_bands.get(band_idx).copied().unwrap_or(false)
                    {
                        st.active_drag = true;
                        st.dragging_flag.set(true);
                        drop(st);
                        win.capture_pointer_with_cursor(hover_drag_handle, Cursor::Grabbing);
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
                RoutedEvent::PointerMove { position, .. } => {
                    let mut st = sh_dh.borrow_mut();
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
                        push_action(&a_dh, &d_dh, ViewAction::MoveDrag(position));
                        return Propagation::Stop;
                    }
                }
                RoutedEvent::PointerUp {
                    position,
                    button: PointerButton::Primary,
                    ..
                } => {
                    let mut st = sh_dh.borrow_mut();
                    if st.active_drag {
                        st.active_drag = false;
                        st.drag_info = None;
                        st.dragging_flag.set(false);
                        drop(st);
                        win.release_pointer(hover_drag_handle);
                        push_action(&a_dh, &d_dh, ViewAction::EndDrag(position));
                        return Propagation::Stop;
                    }
                }
                RoutedEvent::PointerCancel => {
                    let mut st = sh_dh.borrow_mut();
                    if st.active_drag {
                        st.active_drag = false;
                        st.drag_info = None;
                        st.dragging_flag.set(false);
                        drop(st);
                        win.release_pointer(hover_drag_handle);
                        push_action(&a_dh, &d_dh, ViewAction::CancelDrag);
                        return Propagation::Stop;
                    }
                }
                _ => {}
            }
            Propagation::Continue
        });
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

fn cat_box_layout() -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .fill()
        .padding(LogicalEdges::xy(px(8.0), px(0.0)))
        .align_center()
        .gap(px(6.0), px(0.0))
}

fn item_bar_layout() -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .fill()
        .min_width(px(0.0))
        .padding(LogicalEdges::xy(px(ROW_PAD_X_PX), px(0.0)))
        .align_center()
        .gap(px(COL_GAP_PX), px(0.0))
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

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use i18n::t;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    animation::{PropertyKind, SpringConfig, TransitionCurve},
    app::{LocalLayer, Window},
    color::Color,
    context::UiContext,
    controls::{
        button::{
            Button, ButtonHandle, ButtonTone, SegmentedControl, SegmentedControlHandle,
            SegmentedOption,
        },
        feedback::{AlertBanner, AlertTone},
        icon::{Icon, IconName},
        input::TextInput,
        menu::{ContextMenu, MenuEntry, MenuHandle, MenuItem},
        overlay::{HoverCard, PersistentHoverCardHandle, Popover, PopoverHandle},
        pane::{PaneFooter, PaneToolbar},
        row_flash::{RowFlashHandle, RowFlashSpec},
        sparkline::{SparklineData, SparklineStyle},
        table::{
            action_cells::{RangeBarCell, RangeBarCellHandle, SparklineCell, SparklineCellHandle},
            grid::{Table, TableConfig, TableHandle},
            text_cells::{NumericCell, NumericCellHandle, TextCell, TextCellHandle},
        },
        text::{RetainedText, RetainedTextHandle, RetainedTextMode},
        virtual_list::{HoverOverlay, RowBindMeta, RowClickKind, RowSlot, RowSlotHost},
    },
    event::{KeyCode, PointerButton},
    interaction::{EventPhase, PopupAlign, PopupId, PopupSide, Propagation, RoutedEvent},
    math::{
        CornerRadii, LogicalEdges, LogicalPoint, LogicalRect, clamp_f32, px, scale_logical_length,
        snap_hairline_px,
    },
    style::{Clip, Cursor, LayoutStyle, NodeStateStyle, StateStyleTarget, VisualStyle},
    text::shaper::{TextAlign, TextContent, TextOverflow, TextSpan, TextStyle, TextWrap},
    theme::{ControlSize, IconSize, TextRole, Theme},
    tooltip::TooltipContent,
    tree::{FocusPolicy, NodeId},
};
use widget::services::LanguageState;

use crate::{
    config::{MAX_WATCHLIST_ENTRIES, SortDirection, WatchlistSort, WatchlistSortColumn},
    engine::{
        ActiveMarketWindow, BreadthStats, FilterPolarity, SPARKLINE_CAPACITY, UniverseId,
        WatchlistEngine,
    },
    flash::{FlashCandidate, FlashReconcileFlags, SlotFlashAction, WatchlistFlashTracker},
    format::{
        FORMAT_COL_CHANGE, FORMAT_COL_NOTIONAL, FORMAT_COL_PRICE_PCT, FORMAT_COL_VOLUME,
        PriceDirection,
    },
    stream::StreamHealth,
};

pub const HEADER_HEIGHT_PX: f32 = 24.0;
pub const FOOTER_HEIGHT_PX: f32 = 32.0;
pub const MEDIUM_BREAKPOINT_PX: f32 = 440.0;
pub const WIDE_BREAKPOINT_PX: f32 = 680.0;
pub const ULTRA_WIDE_BREAKPOINT_PX: f32 = 820.0;

pub fn toolbar_height(theme: &Theme) -> f32 {
    theme.chrome.pane_toolbar.value()
}

fn fixed_chrome_px(theme: &Theme) -> f32 {
    toolbar_height(theme) + 1.0 + HEADER_HEIGHT_PX + 1.0 + 1.0 + FOOTER_HEIGHT_PX
}
const ROW_PAD_LEFT_PX: f32 = 16.0;
const ROW_PAD_RIGHT_PX: f32 = 8.0;
const COL_GAP_PX: f32 = 6.0;
const PIN_COL_W_PX: f32 = 14.0;
const PIN_ICON_SIZE_PX: f32 = 9.0;
const INSTRUMENT_COL_GAP_PX: f32 = 4.0;
const CELL_EDGE_INSET_PX: f32 = 2.0;
const HEADER_PILL_HEIGHT_PX: f32 = 20.0;
const SPARKLINE_COL_W_PX: f32 = 60.0;
const SPARKLINE_W_PX: f32 = 56.0;
const SPARKLINE_H_PX: f32 = 18.0;
const PCT_COL_W_PX: f32 = 72.0;
const RANGE_COL_W_PX: f32 = 64.0;
const RANGE_TRACK_W_PX: f32 = 56.0;
const RANGE_BAR_H_PX: f32 = 12.0;
const DRAG_HANDLE_W_PX: f32 = 14.0;
const HOVER_ROW_OPACITY: f32 = 0.045;
const HOVER_EDGE_OPACITY: f32 = 0.42;
const BREADTH_TRACK_W_PX: f32 = 64.0;
const BREADTH_BAR_H_PX: f32 = 5.0;
const BREADTH_SPRING_STIFFNESS: f64 = 300.0;
pub const HOVER_CARD_WIDTH_PX: f32 = 264.0;
pub const RANGE_TRACK_WIDTH_PX: f32 = 136.0;
const HOVER_CARD_KV_ROW_COUNT: usize = 12;
const HOVER_CARD_LABEL_COL_W_PX: f32 = 80.0;
const HOVER_CARD_RANGE_TRACK_H_PX: f32 = 4.0;
const HOVER_CARD_RANGE_DOT_PX: f32 = 6.0;

thread_local! {
    static MOUNT_WIDTH_TIER: Cell<WidthTier> = const { Cell::new(WidthTier::UltraWide) };
}

fn pixel_spring(stiffness: f64) -> TransitionCurve {
    let mut cfg = SpringConfig::critical(stiffness, 1.0);
    cfg.rest_displacement = 0.35;
    cfg.rest_velocity = 4.0;
    TransitionCurve::Spring(cfg)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WidthTier {
    Narrow,
    Medium,
    Wide,
    UltraWide,
}

impl WidthTier {
    pub fn from_width(width: f32) -> Self {
        if width >= ULTRA_WIDE_BREAKPOINT_PX {
            Self::UltraWide
        } else if width >= WIDE_BREAKPOINT_PX {
            Self::Wide
        } else if width >= MEDIUM_BREAKPOINT_PX {
            Self::Medium
        } else {
            Self::Narrow
        }
    }

    pub const fn shows_column(self, col: WatchColumn) -> bool {
        match col {
            WatchColumn::Pin
            | WatchColumn::Instrument
            | WatchColumn::Price
            | WatchColumn::ChangePercent => true,
            WatchColumn::Notional => matches!(self, Self::Medium | Self::Wide | Self::UltraWide),
            WatchColumn::Change | WatchColumn::Volume => {
                matches!(self, Self::Wide | Self::UltraWide)
            }
            WatchColumn::Sparkline | WatchColumn::RangeBar => matches!(self, Self::UltraWide),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum WatchColumn {
    Pin = 0,
    Instrument = 1,
    Sparkline = 2,
    Price = 3,
    Change = 4,
    ChangePercent = 5,
    RangeBar = 6,
    Volume = 7,
    Notional = 8,
}

impl WatchColumn {
    pub const ALL: [Self; 9] = [
        Self::Pin,
        Self::Instrument,
        Self::Sparkline,
        Self::Price,
        Self::Change,
        Self::ChangePercent,
        Self::RangeBar,
        Self::Volume,
        Self::Notional,
    ];

    pub const fn sort_column(self) -> Option<WatchlistSortColumn> {
        match self {
            Self::Instrument => Some(WatchlistSortColumn::Instrument),
            Self::Price => Some(WatchlistSortColumn::Price),
            Self::Change => Some(WatchlistSortColumn::Change),
            Self::ChangePercent => Some(WatchlistSortColumn::ChangePercent),
            Self::Volume => Some(WatchlistSortColumn::Volume),
            Self::Notional => Some(WatchlistSortColumn::Notional),
            Self::Pin | Self::Sparkline | Self::RangeBar => None,
        }
    }

    pub const fn from_sort_column(sc: WatchlistSortColumn) -> Self {
        match sc {
            WatchlistSortColumn::Instrument => Self::Instrument,
            WatchlistSortColumn::Price => Self::Price,
            WatchlistSortColumn::Change => Self::Change,
            WatchlistSortColumn::ChangePercent => Self::ChangePercent,
            WatchlistSortColumn::Volume => Self::Volume,
            WatchlistSortColumn::Notional => Self::Notional,
        }
    }

    pub const fn is_right_aligned(self) -> bool {
        matches!(
            self,
            Self::Price | Self::Change | Self::ChangePercent | Self::Volume | Self::Notional
        )
    }

    pub const fn index(self) -> usize {
        self as usize
    }
}

#[derive(Clone, Debug)]
pub enum ViewAction {
    OpenPicker,
    DismissBanner,
    BeginRenameList(usize),
    CommitRenameList(Option<SmolStr>),
    CancelRenameList,
    DeleteList(usize),
    SetPolarity(FilterPolarity),
    ToggleSort(WatchlistSortColumn),
    HeaderHover(WatchColumn, bool),
    HoverRow(Option<(usize, UniverseId)>),
    ClickRow(usize, UniverseId),
    OpenRowContextMenu(usize, UniverseId, LogicalPoint),
    BeginDrag,
    DragMove(LogicalPoint),
    FinishDrag(LogicalPoint),
    SetScrollPx(f32),
    ContextPin(UniverseId),
    ContextMoveTo(UniverseId, usize),
    ContextCopyTo(UniverseId, usize),
    ContextCopySymbol(UniverseId),
    ContextRetry(UniverseId),
    ContextRemoveActive(UniverseId),
    ContextRemoveAll(UniverseId),
    RetryAllFailed,
    PopupDismissed(PopupId),
}

#[derive(Clone, Copy, Debug)]
pub struct RowSyncOptions {
    pub scroll_y_override: Option<f32>,
    pub allow_flash: bool,
    pub force_styles: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HoverRowTarget {
    pub visible_slot: usize,
    pub projected_index: usize,
    pub id: UniverseId,
}

struct HeaderColDom {
    col: WatchColumn,
    root: NodeId,
    label: Option<NodeId>,
    sort_icon: Option<NodeId>,
    last_text: SmolStr,
    last_sort: Option<SortDirection>,
    hovered: bool,
    last_hovered: bool,
}

struct WatchRowBindCtx<'a> {
    theme: &'a Theme,
    engine: &'a mut WatchlistEngine,
    tier: WidthTier,
    range_start: usize,
    flash_actions: &'a [SlotFlashAction],
    force_styles: bool,
}

struct WatchRowSlot {
    flash: RowFlashHandle,
    row_node: NodeId,
    cells: [NodeId; 9],
    pin_icon: NodeId,
    venue_icon: NodeId,
    symbol: TextCellHandle,
    health_dot: NodeId,
    sparkline: SparklineCellHandle,
    price: NumericCellHandle,
    change: NumericCellHandle,
    pct: NumericCellHandle,
    range_bar: RangeBarCellHandle,
    range_na: RetainedTextHandle,
    volume: NumericCellHandle,
    notional: NumericCellHandle,
    unloaded_notice: RetainedTextHandle,
    bound_id: Option<UniverseId>,
    last_row_index: Option<usize>,
    last_data_version: u64,
    last_tier: WidthTier,
    last_spark_version: u64,
    last_spark_dir: Option<PriceDirection>,
    spark_has_content: bool,
    range_visible: bool,
    numeric_cleared: bool,
    last_pinned: bool,
    last_loaded: bool,
    last_icon: Option<IconName>,
    last_symbol: SmolStr,
    last_health_kind: u8,
    last_price_dir: Option<PriceDirection>,
    last_range_na: bool,
    last_unloaded_text: SmolStr,
    flash_active: bool,
}

impl RowSlot for WatchRowSlot {
    type Item<'a> = UniverseId;
    type Context<'a> = WatchRowBindCtx<'a>;

    fn mount_slot(ctx: &mut UiContext<'_>, host: RowSlotHost) -> Self {
        let theme = ctx.theme.clone();
        let p = theme.palette;
        let init_tier = MOUNT_WIDTH_TIER.with(Cell::get);

        let flash = RowFlashHandle::mount_overlay(ctx, host.backdrop_slot.flash_host, p.market_up);
        ctx.set_a11y(host.row_node, accesskit::Role::Row, "", None);

        let row_content = ctx.mount_box(
            host.row_node,
            row_bar_layout(logical_row_height(&theme))
                .height_percent(1.0)
                .relative(),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(row_content, true);

        let c0 = mount_row_cell(ctx, row_content, WatchColumn::Pin, init_tier);
        let c1 = mount_row_cell(ctx, row_content, WatchColumn::Instrument, init_tier);
        let c2 = mount_row_cell(ctx, row_content, WatchColumn::Sparkline, init_tier);
        let c3 = mount_row_cell(ctx, row_content, WatchColumn::Price, init_tier);
        let c4 = mount_row_cell(ctx, row_content, WatchColumn::Change, init_tier);
        let c5 = mount_row_cell(ctx, row_content, WatchColumn::ChangePercent, init_tier);
        let c6 = ctx.mount_box(
            row_content,
            row_col_layout(WatchColumn::RangeBar, init_tier).relative(),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(c6, true);
        let c7 = mount_row_cell(ctx, row_content, WatchColumn::Volume, init_tier);
        let c8 = mount_row_cell(ctx, row_content, WatchColumn::Notional, init_tier);

        let pin_icon = Icon::new(IconName::PinFill)
            .size(px(PIN_ICON_SIZE_PX))
            .color(p.accent)
            .mount(ctx, c0);
        ctx.window.set_pointer_transparent(pin_icon, true);
        ctx.set_a11y_hidden(pin_icon, true);
        let _ = ctx
            .window
            .set_visual_style(pin_icon, VisualStyle::default().with_opacity(0.0));

        let venue_icon = Icon::new(IconName::BrandBinance)
            .size(px(12.0))
            .color(p.text_secondary)
            .mount(ctx, c1);
        ctx.window.set_pointer_transparent(venue_icon, true);
        ctx.set_a11y_hidden(venue_icon, true);

        let symbol = TextCell::new(TextRole::ControlLabel, p.text_primary)
            .align(TextAlign::Start)
            .layout(
                LayoutStyle::default()
                    .flex_grow(1.0)
                    .flex_basis(px(0.0))
                    .min_width(px(0.0))
                    .overflow_hidden(),
            )
            .mount(ctx, c1, "");

        let health_dot = ctx.mount_box(
            c1,
            LayoutStyle::default()
                .size(px(5.0), px(5.0))
                .flex_shrink(0.0),
            VisualStyle::default()
                .with_background(p.warning)
                .with_radius(theme.radius.pill)
                .with_opacity(0.0),
        );
        ctx.window.set_pointer_transparent(health_dot, true);
        ctx.set_a11y_hidden(health_dot, true);

        let sparkline = SparklineCell::new(px(SPARKLINE_W_PX), px(SPARKLINE_H_PX), p.text_muted)
            .layout(
                LayoutStyle::default()
                    .row()
                    .align_center()
                    .justify_center()
                    .flex_shrink(0.0),
            )
            .mount(ctx, c2, SparklineData::new(&[]));

        let num_cell_lay = LayoutStyle::default().width_percent(1.0).min_width(px(0.0));

        let price = NumericCell::new(p.text_primary)
            .role(TextRole::Numeric)
            .align(TextAlign::End)
            .layout(num_cell_lay.clone())
            .mount(ctx, c3, "");

        let change = NumericCell::new(p.text_secondary)
            .role(TextRole::Numeric)
            .align(TextAlign::End)
            .layout(num_cell_lay.clone())
            .mount(ctx, c4, "");

        let pct = NumericCell::new(p.text_secondary)
            .role(TextRole::Numeric)
            .align(TextAlign::End)
            .layout(num_cell_lay.clone())
            .mount(ctx, c5, "");

        let range_bar =
            RangeBarCell::new(px(RANGE_TRACK_W_PX), px(RANGE_BAR_H_PX), p.text_secondary)
                .marker(true)
                .layout(
                    LayoutStyle::default()
                        .row()
                        .align_center()
                        .justify_center()
                        .flex_shrink(0.0),
                )
                .mount(ctx, c6, 0.0);
        ctx.window
            .set_motion_scalar(range_bar.canvas_node(), PropertyKind::Opacity, 0.0);

        let range_na_wrap = ctx.mount_box(
            c6,
            LayoutStyle::default()
                .absolute()
                .inset_all(px(0.0))
                .row()
                .align_center()
                .justify_center(),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(range_na_wrap, true);
        ctx.set_a11y_hidden(range_na_wrap, true);

        let range_na = RetainedText::new(RetainedTextMode::FixedBox, TextRole::Meta, p.text_muted)
            .align(TextAlign::Center)
            .wrap(TextWrap::NoWrap)
            .overflow(TextOverflow::Ellipsis)
            .max_lines(Some(1))
            .pointer_transparent(true)
            .a11y_hidden(true)
            .layout(LayoutStyle::default().width_percent(1.0).overflow_hidden())
            .mount(ctx, range_na_wrap, "");

        let volume = NumericCell::new(p.text_primary)
            .role(TextRole::Numeric)
            .align(TextAlign::End)
            .layout(num_cell_lay.clone())
            .mount(ctx, c7, "");

        let notional = NumericCell::new(p.text_primary)
            .role(TextRole::Numeric)
            .align(TextAlign::End)
            .layout(num_cell_lay)
            .mount(ctx, c8, "");

        let unloaded_notice =
            RetainedText::new(RetainedTextMode::FixedBox, TextRole::Meta, p.text_muted)
                .align(TextAlign::End)
                .wrap(TextWrap::NoWrap)
                .overflow(TextOverflow::Ellipsis)
                .max_lines(Some(1))
                .pointer_transparent(true)
                .a11y_hidden(true)
                .layout(
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(0.0), px(0.0))
                        .width_percent(1.0)
                        .height_percent(1.0)
                        .padding(LogicalEdges {
                            left: px(160.0),
                            right: px(ROW_PAD_RIGHT_PX + CELL_EDGE_INSET_PX),
                            top: px(6.0),
                            bottom: px(0.0),
                        })
                        .overflow_hidden(),
                )
                .mount(ctx, row_content, "");

        Self {
            flash,
            row_node: host.row_node,
            cells: [c0, c1, c2, c3, c4, c5, c6, c7, c8],
            pin_icon,
            venue_icon,
            symbol,
            health_dot,
            sparkline,
            price,
            change,
            pct,
            range_bar,
            range_na,
            volume,
            notional,
            unloaded_notice,
            bound_id: None,
            last_row_index: None,
            last_data_version: 0,
            last_tier: init_tier,
            last_spark_version: 0,
            last_spark_dir: None,
            spark_has_content: false,
            range_visible: false,
            numeric_cleared: true,
            last_pinned: false,
            last_loaded: true,
            last_icon: None,
            last_symbol: SmolStr::new_static(""),
            last_health_kind: u8::MAX,
            last_price_dir: None,
            last_range_na: false,
            last_unloaded_text: SmolStr::new_static(""),
            flash_active: false,
        }
    }

    fn bind_slot(
        &mut self,
        ctx: &mut UiContext<'_>,
        meta: &RowBindMeta,
        id: Self::Item<'_>,
        user: &mut Self::Context<'_>,
    ) {
        let theme = user.theme;
        let p = theme.palette;
        let tier = user.tier;
        let force = user.force_styles;

        if self.last_tier != tier {
            self.last_tier = tier;
            for col in WatchColumn::ALL {
                let mut lay = row_col_layout(col, tier);
                if col == WatchColumn::RangeBar {
                    lay = lay.relative();
                }
                let _ = ctx.window.set_layout_style(self.cells[col.index()], lay);
            }
        }

        let is_pinned = user.engine.is_pinned_in_active(id);
        let Some(entry) = user.engine.entry_mut(id) else {
            return;
        };

        let rebind = !meta.slot_reused || self.bound_id != Some(entry.id);
        self.bound_id = Some(entry.id);

        if rebind || force || self.last_pinned != is_pinned {
            self.last_pinned = is_pinned;
            let _ = ctx.window.set_visual_style(
                self.pin_icon,
                VisualStyle::default().with_opacity(if is_pinned { 1.0 } else { 0.0 }),
            );
        }

        if rebind || force || self.last_icon != Some(entry.venue_icon) {
            self.last_icon = Some(entry.venue_icon);
            Icon::new(entry.venue_icon)
                .size(px(12.0))
                .color(p.text_secondary)
                .update_node(ctx.window, self.venue_icon, p.text_secondary);
        }

        let sym_changed = rebind
            || force
            || self.last_symbol != entry.instrument_label
            || self.last_loaded != entry.route_loaded;
        if sym_changed {
            self.last_symbol = entry.instrument_label.clone();
            let sym_color = if entry.route_loaded {
                p.text_primary
            } else {
                p.text_muted
            };
            let _ = self.symbol.set_color(ctx.window, sym_color);
            let _ = self
                .symbol
                .set_text(ctx.window, entry.instrument_label.as_str());
        }
        if sym_changed || self.last_row_index != Some(meta.row_index) {
            ctx.window.set_a11y(
                self.row_node,
                accesskit::Role::Row,
                format_smolstr!("row {} {}", meta.row_index, entry.instrument_label),
                None,
            );
        }
        self.last_row_index = Some(meta.row_index);

        let health_kind = match entry.health {
            StreamHealth::Live => 0,
            StreamHealth::Loading | StreamHealth::Reconnecting(_) | StreamHealth::Resyncing => 1,
            StreamHealth::Failed(_) => 2,
            StreamHealth::Unloaded => 3,
        };
        if rebind || force || self.last_health_kind != health_kind {
            self.last_health_kind = health_kind;
            match health_kind {
                0 => {
                    let _ = ctx.window.set_visual_style(
                        self.health_dot,
                        VisualStyle::default().with_opacity(0.0),
                    );
                }
                1 => {
                    let _ = ctx.window.set_visual_style(
                        self.health_dot,
                        VisualStyle::default()
                            .with_background(p.warning)
                            .with_radius(theme.radius.pill)
                            .with_opacity(1.0),
                    );
                }
                2 => {
                    let _ = ctx.window.set_visual_style(
                        self.health_dot,
                        VisualStyle::default()
                            .with_background(p.danger)
                            .with_radius(theme.radius.pill)
                            .with_opacity(1.0),
                    );
                }
                _ => {
                    let _ = ctx.window.set_visual_style(
                        self.health_dot,
                        VisualStyle::default()
                            .with_background(p.text_muted)
                            .with_radius(theme.radius.pill)
                            .with_opacity(0.8),
                    );
                }
            }
        }

        let was_loaded = self.last_loaded;
        self.last_loaded = entry.route_loaded;

        let flash_idx = meta.row_index.saturating_sub(user.range_start);
        let flash_action = user
            .flash_actions
            .get(flash_idx)
            .copied()
            .unwrap_or(SlotFlashAction::EnsureOff);

        if !entry.route_loaded {
            if rebind || force || self.last_unloaded_text != entry.unloaded_notice {
                self.last_unloaded_text = entry.unloaded_notice.clone();
                let _ = self.unloaded_notice.set_color(ctx.window, p.text_muted);
                let _ = self
                    .unloaded_notice
                    .set_text(ctx.window, entry.unloaded_notice.as_str());
                ctx.window
                    .set_a11y_hidden(self.unloaded_notice.node(), false);
            }
            if rebind || was_loaded || force || !self.numeric_cleared {
                self.clear_numeric_cells(ctx.window);
            }
            self.apply_flash(ctx.window, theme, SlotFlashAction::EnsureOff);
            return;
        }

        if !self.last_unloaded_text.is_empty() {
            self.last_unloaded_text = SmolStr::new_static("");
            let _ = self.unloaded_notice.set_text(ctx.window, "");
            ctx.window
                .set_a11y_hidden(self.unloaded_notice.node(), true);
        }

        let need_data_sync =
            rebind || force || !was_loaded || self.last_data_version != entry.data_version;
        if !need_data_sync {
            if tier == WidthTier::UltraWide {
                self.sync_sparkline_cell(ctx.window, theme, entry, false);
            }
            self.apply_flash(ctx.window, theme, flash_action);
            return;
        }
        self.last_data_version = entry.data_version;
        self.numeric_cleared = false;

        let Some(metrics) = entry.metrics else {
            self.sync_placeholder_cells(ctx.window, theme, tier, force);
            self.sync_sparkline_cell(ctx.window, theme, entry, force || rebind);
            self.apply_flash(ctx.window, theme, flash_action);
            return;
        };
        let dir = metrics.direction;
        let range_ratio = metrics.range_ratio;

        let Some(cached) = entry.ensure_formatted(width_tier_format_mask(tier)) else {
            self.sync_placeholder_cells(ctx.window, theme, tier, force);
            self.sync_sparkline_cell(ctx.window, theme, entry, force || rebind);
            self.apply_flash(ctx.window, theme, flash_action);
            return;
        };

        let price_color = match dir {
            PriceDirection::Up => p.market_up,
            PriceDirection::Down => p.market_down,
            PriceDirection::Flat => p.text_primary,
        };
        let delta_color = match dir {
            PriceDirection::Up => p.market_up,
            PriceDirection::Down => p.market_down,
            PriceDirection::Flat => p.text_secondary,
        };
        self.last_price_dir = Some(dir);

        let _ = self.price.set_dimmed_decimal(
            ctx.window,
            cached.price.text.as_str(),
            price_color,
            p.text_dim,
        );

        if tier.shows_column(WatchColumn::Change) {
            let _ = self.change.set_dimmed_decimal(
                ctx.window,
                cached.change.text.as_str(),
                delta_color,
                p.text_dim,
            );
        }

        let _ = self.pct.set_color(ctx.window, delta_color);
        let _ = self.pct.set_text(ctx.window, cached.pct.as_str());

        if tier.shows_column(WatchColumn::Volume) {
            let col = if cached.volume == "--" {
                p.text_muted
            } else {
                p.text_primary
            };
            let _ = self.volume.set_color(ctx.window, col);
            let _ = self.volume.set_text(ctx.window, cached.volume.as_str());
        }

        if tier.shows_column(WatchColumn::Notional) {
            let col = if cached.notional == "--" {
                p.text_muted
            } else {
                p.text_primary
            };
            let _ = self.notional.set_color(ctx.window, col);
            let _ = self.notional.set_text(ctx.window, cached.notional.as_str());
        }

        if tier.shows_column(WatchColumn::RangeBar) {
            if let Some(ratio) = range_ratio {
                let _ = self
                    .range_bar
                    .set_value(ctx.window, ratio, delta_color, p.text_primary);
                if !self.range_visible || force {
                    ctx.window.set_motion_scalar(
                        self.range_bar.canvas_node(),
                        PropertyKind::Opacity,
                        1.0,
                    );
                    self.range_visible = true;
                }
                if rebind || force || self.last_range_na {
                    self.last_range_na = false;
                    let _ = self.range_na.set_text(ctx.window, "");
                }
            } else {
                if self.range_visible || force {
                    ctx.window.set_motion_scalar(
                        self.range_bar.canvas_node(),
                        PropertyKind::Opacity,
                        0.0,
                    );
                    self.range_visible = false;
                }
                if rebind || force || !self.last_range_na {
                    self.last_range_na = true;
                    let _ = self.range_na.set_color(ctx.window, p.text_muted);
                    let _ = self.range_na.set_text(ctx.window, "--");
                }
            }
        } else if self.range_visible {
            ctx.window
                .set_motion_scalar(self.range_bar.canvas_node(), PropertyKind::Opacity, 0.0);
            self.range_visible = false;
        }

        if tier.shows_column(WatchColumn::Sparkline) {
            self.sync_sparkline_cell(ctx.window, theme, entry, force || rebind);
        } else if self.spark_has_content {
            self.sparkline.clear(ctx.window);
            self.spark_has_content = false;
            self.last_spark_version = 0;
            self.last_spark_dir = None;
        }

        self.apply_flash(ctx.window, theme, flash_action);
    }

    fn deactivate_slot(&mut self, window: &mut Window) {
        self.bound_id = None;
        self.last_row_index = None;
        self.last_pinned = false;
        self.last_symbol = SmolStr::new_static("");
        self.last_unloaded_text = SmolStr::new_static("");
        if self.flash_active {
            self.flash.reset(window, 0.0);
            self.flash_active = false;
        }
        let _ = self.symbol.set_text(window, "");
        let _ = self.unloaded_notice.set_text(window, "");
        window.set_a11y_hidden(self.unloaded_notice.node(), true);
        let _ = window.set_visual_style(self.pin_icon, VisualStyle::default().with_opacity(0.0));
        let _ = window.set_visual_style(self.health_dot, VisualStyle::default().with_opacity(0.0));
        self.clear_numeric_cells(window);
    }

    fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        let p = theme.palette;
        Icon::new(IconName::PinFill)
            .size(px(PIN_ICON_SIZE_PX))
            .color(p.accent)
            .update_node(window, self.pin_icon, p.accent);
        self.symbol.sync_theme(window, theme, p.text_primary);
        self.price.sync_theme(window, theme, p.text_primary);
        self.change.sync_theme(window, theme, p.text_secondary);
        self.pct.sync_theme(window, theme, p.text_secondary);
        self.volume.sync_theme(window, theme, p.text_primary);
        self.notional.sync_theme(window, theme, p.text_primary);
        self.range_na.sync_theme(window, theme, p.text_muted);
        self.unloaded_notice.sync_theme(window, theme, p.text_muted);
        self.range_bar.sync_theme(window, theme);
        self.last_price_dir = None;
        self.last_health_kind = u8::MAX;
        self.last_spark_dir = None;
    }
}

impl WatchRowSlot {
    fn sync_sparkline_cell(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        entry: &crate::engine::UniverseEntry,
        force: bool,
    ) {
        let len = entry.sparkline.len();
        if !entry.route_loaded || len < 2 {
            if self.spark_has_content {
                self.sparkline.clear(window);
                self.spark_has_content = false;
                self.last_spark_version = 0;
                self.last_spark_dir = None;
            }
            return;
        }
        let dir = entry
            .metrics
            .as_ref()
            .map_or(PriceDirection::Flat, |m| m.direction);
        let spark_ver = entry.sparkline.version();
        if !force
            && self.spark_has_content
            && self.last_spark_version == spark_ver
            && self.last_spark_dir == Some(dir)
        {
            return;
        }
        let p = theme.palette;
        let spark_color = match dir {
            PriceDirection::Up => p.market_up,
            PriceDirection::Down => p.market_down,
            PriceDirection::Flat => p.text_muted,
        };
        let mut buf = [0.0_f64; SPARKLINE_CAPACITY];
        let count = len.min(SPARKLINE_CAPACITY);
        for (i, slot) in buf.iter_mut().enumerate().take(count) {
            *slot = entry.sparkline.get(i) as f64;
        }
        let mut style = SparklineStyle::line(spark_color);
        style.stroke_width = 1.25;
        style.area_top_alpha = 0.22;
        self.sparkline
            .update(window, SparklineData::new(&buf[..count]), style);
        self.spark_has_content = true;
        self.last_spark_version = spark_ver;
        self.last_spark_dir = Some(dir);
    }

    fn sync_placeholder_cells(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        tier: WidthTier,
        force: bool,
    ) {
        let muted = theme.palette.text_muted;
        self.last_price_dir = Some(PriceDirection::Flat);
        let _ = self.price.set_color(window, muted);
        let _ = self.price.set_text(window, "--");
        let _ = self.change.set_color(window, muted);
        let _ = self.change.set_text(window, "--");
        let _ = self.pct.set_color(window, muted);
        let _ = self.pct.set_text(window, "--");
        let _ = self.volume.set_color(window, muted);
        let _ = self.volume.set_text(window, "--");
        let _ = self.notional.set_color(window, muted);
        let _ = self.notional.set_text(window, "--");
        if self.range_visible {
            window.set_motion_scalar(self.range_bar.canvas_node(), PropertyKind::Opacity, 0.0);
            self.range_visible = false;
        }
        if tier.shows_column(WatchColumn::RangeBar) && (force || !self.last_range_na) {
            self.last_range_na = true;
            let _ = self.range_na.set_color(window, muted);
            let _ = self.range_na.set_text(window, "--");
        }
    }

    fn clear_numeric_cells(&mut self, window: &mut Window) {
        self.numeric_cleared = true;
        self.last_data_version = 0;
        self.last_range_na = false;
        let _ = self.price.set_text(window, "");
        let _ = self.change.set_text(window, "");
        let _ = self.pct.set_text(window, "");
        let _ = self.volume.set_text(window, "");
        let _ = self.notional.set_text(window, "");
        let _ = self.range_na.set_text(window, "");
        if self.range_visible {
            window.set_motion_scalar(self.range_bar.canvas_node(), PropertyKind::Opacity, 0.0);
            self.range_visible = false;
        }
        if self.spark_has_content {
            self.sparkline.clear(window);
            self.spark_has_content = false;
            self.last_spark_version = 0;
            self.last_spark_dir = None;
        }
    }

    fn apply_flash(&mut self, window: &mut Window, theme: &Theme, action: SlotFlashAction) {
        match action {
            SlotFlashAction::TriggerFresh {
                is_up,
                peak_opacity,
                duration_s,
            } => {
                let col = theme.market_color(is_up);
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
                is_up,
                from_opacity,
                remaining_s,
            } => {
                if from_opacity > 0.004 && remaining_s > 0.01 {
                    let col = theme.market_color(is_up);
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
                } else if self.flash_active {
                    self.flash.reset(window, 0.0);
                    self.flash_active = false;
                }
            }
            SlotFlashAction::EnsureOff => {
                if self.flash_active {
                    self.flash.reset(window, 0.0);
                    self.flash_active = false;
                }
            }
        }
    }
}

struct HoverDragDom {
    handle: NodeId,
    icon: NodeId,
    visible: bool,
    last_y: f32,
}

enum ActivePopupDom {
    Menu {
        handle: MenuHandle,
        anchor: NodeId,
    },
    Rename {
        handle: PopoverHandle,
        anchor: NodeId,
    },
}

impl ActivePopupDom {
    const fn root(&self) -> NodeId {
        match self {
            Self::Menu { handle, .. } => handle.panel(),
            Self::Rename { handle, .. } => handle.panel(),
        }
    }
}

pub struct WatchlistView {
    body_root: NodeId,
    banner_slot: NodeId,
    banner_shown: bool,
    last_banner_text: Option<SmolStr>,
    rename_text_node: Option<NodeId>,
    rename_confirm_btn: Option<NodeId>,
    rename_cancel_btn: Option<NodeId>,
    rename_active: bool,
    toolbar: NodeId,
    polarity_seg: SegmentedControlHandle,
    add_btn: ButtonHandle,
    last_polarity: FilterPolarity,
    header_cols: Vec<HeaderColDom>,
    last_header_window: Option<ActiveMarketWindow>,
    last_header_sort: Option<Option<WatchlistSort>>,
    header_divider: NodeId,
    table: TableHandle<UniverseId, WatchRowSlot>,
    backdrop_layer: NodeId,
    hover_veil: NodeId,
    hover_edge: NodeId,
    hover_visible: bool,
    last_hover_local_y: f32,
    last_hover_edge_y: f32,
    drag_indicator: NodeId,
    drag_indicator_visible: bool,
    empty_notice: RetainedTextHandle,
    empty_notice_shown: bool,
    hover_drag: HoverDragDom,
    footer_bar: NodeId,
    breadth_up_label: RetainedTextHandle,
    breadth_down_label: RetainedTextHandle,
    breadth_track: NodeId,
    breadth_up_bar: NodeId,
    breadth_down_bar: NodeId,
    breadth_initialized: bool,
    breadth_up_w: f32,
    breadth_down_x: f32,
    breadth_down_w: f32,
    retry_all_wrap: NodeId,
    retry_all_btn: ButtonHandle,
    retry_all_visible: bool,
    last_retry_all_text: SmolStr,
    capacity_label: RetainedTextHandle,
    last_footer_stats: Option<BreadthStats>,
    last_footer_track_rect: LogicalRect,
    last_footer_reduce_motion: bool,
    width_tier: WidthTier,
    visible_count: usize,
    last_slot_rect: LogicalRect,
    last_eff_row_h: f32,
    last_logical_row_h: f32,
    last_overlay_row_h: f32,
    last_overlay_hairline: f32,
    active_popup: Option<ActivePopupDom>,
    actions: Rc<RefCell<Vec<ViewAction>>>,
    dragging_active: Rc<Cell<bool>>,
    last_pointer_pos: Rc<Cell<Option<LogicalPoint>>>,
    projected_keys_scratch: Vec<UniverseId>,
    prev_keys_scratch: Vec<Option<u16>>,
    visible_keys_scratch: Vec<u16>,
    flash_actions_scratch: Vec<SlotFlashAction>,
}

impl WatchlistView {
    pub fn mount(body_slot: NodeId, ui: &mut UiContext<'_>, lang: &LanguageState) -> Self {
        let theme = ui.theme.clone();
        let p = theme.palette;
        let actions = Rc::new(RefCell::new(Vec::with_capacity(24)));
        let dragging_active = Rc::new(Cell::new(false));

        let body_root = ui.mount_box(
            body_slot,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ui.set_a11y(
            body_root,
            accesskit::Role::Grid,
            lang.text("widget.watchlist.table"),
            None,
        );

        let banner_slot =
            ui.mount_box(body_root, banner_slot_layout(false), VisualStyle::default());

        let (_, toolbar) = PaneToolbar::new()
            .justify_between(true)
            .mount(ui, body_root);
        ui.set_a11y(
            toolbar,
            accesskit::Role::Toolbar,
            lang.text("widget.watchlist.toolbar"),
            None,
        );
        let polarity_seg =
            mount_polarity_segmented(ui, toolbar, lang, FilterPolarity::All, Rc::clone(&actions));
        let q_add = Rc::clone(&actions);
        let add_btn = make_add_instrument_button(lang).mount_with(ui, toolbar, move || {
            q_add.borrow_mut().push(ViewAction::OpenPicker);
        });

        let initial_tier = WidthTier::from_width(ui.window.viewport().width.value());
        let header_row = ui.mount_box(
            body_root,
            row_bar_layout(HEADER_HEIGHT_PX),
            VisualStyle::default(),
        );
        ui.set_a11y(header_row, accesskit::Role::Row, "header", None);
        let mut header_cols = Vec::with_capacity(WatchColumn::ALL.len());
        for col in WatchColumn::ALL {
            header_cols.push(mount_header_col(
                ui,
                header_row,
                col,
                initial_tier,
                Rc::clone(&actions),
            ));
        }

        let header_divider = mount_divider(ui, body_root, p.divider);

        let last_pointer_pos = Rc::new(Cell::new(None));
        let act_scroll = Rc::clone(&actions);
        let act_hover = Rc::clone(&actions);
        let act_click = Rc::clone(&actions);
        let act_ctx = Rc::clone(&actions);
        let drag_click_guard = Rc::clone(&dragging_active);
        let drag_hover_guard = Rc::clone(&dragging_active);
        let table = Table::<UniverseId, WatchRowSlot>::mount(
            ui,
            body_root,
            TableConfig::<UniverseId>::new(lang.text("widget.watchlist.table"), Vec::new())
                .show_header(false)
                .row_height(logical_row_height(&theme))
                .overscan(0)
                .hover_overlay(HoverOverlay::None)
                .on_scroll(move |next_px| {
                    act_scroll
                        .borrow_mut()
                        .push(ViewAction::SetScrollPx(next_px));
                })
                .on_hover(move |hovered| {
                    if drag_hover_guard.get() {
                        return;
                    }
                    let target = hovered.map(|(&id, idx, _rect)| (idx, id));
                    act_hover.borrow_mut().push(ViewAction::HoverRow(target));
                })
                .on_click(move |&id, idx, kind| {
                    if !drag_click_guard.get()
                        && matches!(kind, RowClickKind::Primary | RowClickKind::DoubleClick)
                    {
                        act_click.borrow_mut().push(ViewAction::ClickRow(idx, id));
                    }
                })
                .on_context_menu(move |&id, idx, pos| {
                    act_ctx
                        .borrow_mut()
                        .push(ViewAction::OpenRowContextMenu(idx, id, pos));
                }),
        );
        let table_slot = table.list_root();
        ui.set_focusable(table_slot, FocusPolicy::None);

        wire_table_drag_and_pointer(
            ui,
            table_slot,
            Rc::clone(&actions),
            Rc::clone(&dragging_active),
            Rc::clone(&last_pointer_pos),
        );

        let backdrop_layer = ui.mount_box(
            table_slot,
            LayoutStyle::default().absolute().inset_all(px(0.0)),
            VisualStyle::default(),
        );
        let _ = ui.window.reorder_child(table_slot, backdrop_layer, 0);
        ui.window.set_pointer_transparent(backdrop_layer, true);
        ui.set_a11y_hidden(backdrop_layer, true);

        let eff_row_h = effective_row_height(ui.window, &theme);
        let hairline = snap_hairline_px(1.0, ui.window.scale().value().max(1.0));

        let hover_veil = mount_row_overlay_node(
            ui,
            backdrop_layer,
            None,
            eff_row_h,
            VisualStyle::default().with_background(Color::WHITE.with_opacity(HOVER_ROW_OPACITY)),
        );
        let hover_edge = mount_row_overlay_node(
            ui,
            backdrop_layer,
            None,
            hairline,
            VisualStyle::default().with_background(p.accent.with_opacity(HOVER_EDGE_OPACITY)),
        );
        let drag_indicator = mount_row_overlay_node(
            ui,
            backdrop_layer,
            None,
            2.0,
            VisualStyle::default().with_background(p.accent),
        );
        ui.set_local_layer(drag_indicator, LocalLayer::Hud);

        let empty_notice =
            RetainedText::new(RetainedTextMode::FixedBox, TextRole::Meta, p.text_muted)
                .align(TextAlign::Center)
                .wrap(TextWrap::NoWrap)
                .overflow(TextOverflow::Ellipsis)
                .max_lines(Some(1))
                .pointer_transparent(true)
                .a11y_hidden(true)
                .layout(
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(0.0), px(24.0))
                        .width_percent(1.0)
                        .padding(LogicalEdges::xy(px(12.0), px(0.0))),
                )
                .mount(ui, table_slot, "");

        let hover_drag = mount_hover_drag_handle(
            ui,
            table_slot,
            eff_row_h,
            lang,
            Rc::clone(&actions),
            Rc::clone(&dragging_active),
        );

        let (footer_bar, footer_left, footer_right) = PaneFooter::new().mount(ui, body_root);
        ui.set_a11y(
            footer_bar,
            accesskit::Role::Meter,
            lang.text("widget.watchlist.breadth_summary"),
            None,
        );

        let breadth_up_label = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            p.market_up,
        )
        .align(TextAlign::Start)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Clip)
        .max_lines(Some(1))
        .layout(LayoutStyle::default().width(px(24.0)).flex_shrink(0.0))
        .mount(ui, footer_left, "0");

        let breadth_track = ui.mount_box(
            footer_left,
            LayoutStyle::default()
                .width(px(BREADTH_TRACK_W_PX))
                .height(px(BREADTH_BAR_H_PX))
                .flex_shrink(0.0)
                .relative()
                .overflow_hidden(),
            VisualStyle::default()
                .with_background(p.divider)
                .with_radius(theme.radius.pill),
        );
        let breadth_up_bar = mount_motion_rect_node(
            ui,
            breadth_track,
            VisualStyle::default()
                .with_background(p.market_up)
                .with_radius(theme.radius.pill),
        );
        let breadth_down_bar = mount_motion_rect_node(
            ui,
            breadth_track,
            VisualStyle::default()
                .with_background(p.market_down)
                .with_radius(theme.radius.pill),
        );
        let breadth_down_label = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            p.market_down,
        )
        .align(TextAlign::End)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Clip)
        .max_lines(Some(1))
        .layout(LayoutStyle::default().width(px(24.0)).flex_shrink(0.0))
        .mount(ui, footer_left, "0");

        let retry_all_wrap = ui.mount_box(
            footer_right,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        ui.set_a11y_hidden(retry_all_wrap, true);
        let q_retry_all = Rc::clone(&actions);
        let retry_all_btn = Button::new("")
            .tone(ButtonTone::Danger)
            .size(ControlSize::Xs)
            .mount_with(ui, retry_all_wrap, move || {
                q_retry_all.borrow_mut().push(ViewAction::RetryAllFailed);
            });

        let capacity_label = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            p.text_muted,
        )
        .align(TextAlign::End)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Clip)
        .max_lines(Some(1))
        .layout(LayoutStyle::default().width(px(68.0)).flex_shrink(0.0))
        .mount(ui, footer_right, "0 · 0/100");

        Self {
            body_root,
            banner_slot,
            banner_shown: false,
            last_banner_text: None,
            rename_text_node: None,
            rename_confirm_btn: None,
            rename_cancel_btn: None,
            rename_active: false,
            toolbar,
            polarity_seg,
            add_btn,
            last_polarity: FilterPolarity::All,
            header_cols,
            last_header_window: None,
            last_header_sort: None,
            header_divider,
            table,
            backdrop_layer,
            hover_veil,
            hover_edge,
            hover_visible: false,
            last_hover_local_y: -1.0,
            last_hover_edge_y: -1.0,
            drag_indicator,
            drag_indicator_visible: false,
            empty_notice,
            empty_notice_shown: false,
            hover_drag,
            footer_bar,
            breadth_up_label,
            breadth_down_label,
            breadth_track,
            breadth_up_bar,
            breadth_down_bar,
            breadth_initialized: false,
            breadth_up_w: 0.0,
            breadth_down_x: 0.0,
            breadth_down_w: 0.0,
            retry_all_wrap,
            retry_all_btn,
            retry_all_visible: false,
            last_retry_all_text: SmolStr::new_static(""),
            capacity_label,
            last_footer_stats: None,
            last_footer_track_rect: LogicalRect::ZERO,
            last_footer_reduce_motion: false,
            width_tier: initial_tier,
            visible_count: 0,
            last_slot_rect: LogicalRect::ZERO,
            last_eff_row_h: eff_row_h,
            last_logical_row_h: logical_row_height(&theme),
            last_overlay_row_h: eff_row_h,
            last_overlay_hairline: hairline,
            active_popup: None,
            actions,
            dragging_active,
            last_pointer_pos,
            projected_keys_scratch: Vec::with_capacity(MAX_WATCHLIST_ENTRIES),
            prev_keys_scratch: Vec::with_capacity(32),
            visible_keys_scratch: Vec::with_capacity(32),
            flash_actions_scratch: Vec::with_capacity(32),
        }
    }

    pub fn drain_actions(&self, out: &mut Vec<ViewAction>) {
        out.clear();
        let mut guard = self.actions.borrow_mut();
        out.append(&mut *guard);
    }

    pub const fn body_root(&self) -> NodeId {
        self.body_root
    }

    pub const fn table_slot(&self) -> NodeId {
        self.table.list_root()
    }

    pub fn is_scrollbar_visible(&self) -> bool {
        self.table.is_vertical_scrollbar_visible()
    }

    pub fn scroll_y(&self) -> f32 {
        self.table.scroll_y()
    }

    pub fn visible_range(&self) -> std::ops::Range<usize> {
        self.table.visible_range()
    }

    pub fn last_pointer_pos(&self) -> Option<LogicalPoint> {
        self.last_pointer_pos.get()
    }

    pub const fn is_renaming(&self) -> bool {
        self.rename_active
    }

    pub const fn rename_text_node(&self) -> Option<NodeId> {
        self.rename_text_node
    }

    pub const fn rename_confirm_btn(&self) -> Option<NodeId> {
        self.rename_confirm_btn
    }

    pub const fn rename_cancel_btn(&self) -> Option<NodeId> {
        self.rename_cancel_btn
    }

    pub const fn backdrop_layer(&self) -> NodeId {
        self.backdrop_layer
    }

    pub const fn toolbar_node(&self) -> NodeId {
        self.toolbar
    }

    pub const fn polarity_control_node(&self) -> NodeId {
        self.polarity_seg.root()
    }

    pub const fn add_instrument_btn(&self) -> NodeId {
        self.add_btn.root()
    }

    pub const fn retry_all_btn(&self) -> NodeId {
        self.retry_all_btn.root()
    }

    pub const fn hover_drag_handle(&self) -> NodeId {
        self.hover_drag.handle
    }

    pub const fn hover_drag_icon(&self) -> NodeId {
        self.hover_drag.icon
    }

    pub fn header_col_node(&self, col: WatchColumn) -> NodeId {
        self.header_cols[col.index()].root
    }

    pub fn header_label_node(&self, col: WatchColumn) -> Option<NodeId> {
        self.header_cols[col.index()].label
    }

    pub fn header_sort_icon_node(&self, col: WatchColumn) -> Option<NodeId> {
        self.header_cols[col.index()].sort_icon
    }

    pub fn polarity_btn_node(&self, polarity: FilterPolarity) -> NodeId {
        self.polarity_seg.buttons()[polarity_index(polarity)]
    }

    pub fn row_node(&self, slot: usize) -> Option<NodeId> {
        self.table.row_node_for_visible(slot)
    }

    pub fn row_node_for_key(&self, id: UniverseId) -> Option<NodeId> {
        self.table.row_node_for_key(&id)
    }

    pub fn row_cell_node(&self, slot: usize, col: WatchColumn) -> Option<NodeId> {
        self.table
            .slot_for_visible(slot)
            .map(|r| r.cells[col.index()])
    }

    pub fn row_pin_icon_node(&self, slot: usize) -> Option<NodeId> {
        self.table.slot_for_visible(slot).map(|r| r.pin_icon)
    }

    pub fn row_venue_icon_node(&self, slot: usize) -> Option<NodeId> {
        self.table.slot_for_visible(slot).map(|r| r.venue_icon)
    }

    pub fn row_price_node(&self, slot: usize) -> Option<NodeId> {
        self.table.slot_for_visible(slot).map(|r| r.price.node())
    }

    pub fn row_change_node(&self, slot: usize) -> Option<NodeId> {
        self.table.slot_for_visible(slot).map(|r| r.change.node())
    }

    pub fn row_pct_node(&self, slot: usize) -> Option<NodeId> {
        self.table.slot_for_visible(slot).map(|r| r.pct.node())
    }

    pub fn row_volume_node(&self, slot: usize) -> Option<NodeId> {
        self.table.slot_for_visible(slot).map(|r| r.volume.node())
    }

    pub fn row_notional_node(&self, slot: usize) -> Option<NodeId> {
        self.table.slot_for_visible(slot).map(|r| r.notional.node())
    }

    pub const fn hover_veil_node(&self) -> NodeId {
        self.hover_veil
    }

    pub const fn hover_edge_node(&self) -> NodeId {
        self.hover_edge
    }

    pub fn row_flash_node(&self, slot: usize) -> Option<NodeId> {
        self.table.slot_for_visible(slot).map(|r| r.flash.node())
    }

    pub fn active_popup_root(&self) -> Option<NodeId> {
        self.active_popup.as_ref().map(ActivePopupDom::root)
    }

    pub fn sync_popup_dismissed(&mut self, window: &Window) -> bool {
        if let Some(ActivePopupDom::Menu { .. }) = self.active_popup
            && !window.has_open_popups()
        {
            self.active_popup = None;
            return true;
        }
        false
    }

    pub const fn width_tier(&self) -> WidthTier {
        self.width_tier
    }

    pub const fn visible_count(&self) -> usize {
        self.visible_count
    }

    pub fn set_dragging_flag(&self, dragging: bool) {
        self.dragging_active.set(dragging);
    }

    pub fn sync_banner(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        banner: Option<&SmolStr>,
    ) {
        let same = self.last_banner_text.as_ref() == banner;
        if same && self.banner_shown == banner.is_some() {
            return;
        }
        self.last_banner_text = banner.cloned();
        ui.clear_children(self.banner_slot);
        match banner {
            Some(msg) => {
                self.banner_shown = true;
                let _ = ui
                    .window
                    .set_layout_style(self.banner_slot, banner_slot_layout(true));
                let banner_root = AlertBanner::new(msg.clone(), AlertTone::Warning)
                    .mount(ui, self.banner_slot)
                    .root();
                let q = Rc::clone(&self.actions);
                Button::icon(IconName::Close, lang.text("common.close"))
                    .tone(ButtonTone::Ghost)
                    .size(ControlSize::Xs)
                    .mount_with(ui, banner_root, move || {
                        q.borrow_mut().push(ViewAction::DismissBanner);
                    });
            }
            None => {
                self.banner_shown = false;
                let _ = ui
                    .window
                    .set_layout_style(self.banner_slot, banner_slot_layout(false));
            }
        }
    }

    pub fn switch_context_menu_to_rename(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        current_name: &str,
        fallback_anchor: NodeId,
    ) {
        let anchor = match self.active_popup.take() {
            Some(ActivePopupDom::Menu { handle, anchor }) => {
                let _ = handle.close(ui.window);
                anchor
            }
            Some(ActivePopupDom::Rename { handle, anchor }) => {
                let _ = handle.dismiss(ui.window);
                anchor
            }
            None => fallback_anchor,
        };
        let anchor = if ui.window.is_alive(anchor) {
            anchor
        } else {
            self.body_root
        };

        let actions = Rc::clone(&self.actions);
        let q_submit = Rc::clone(&self.actions);
        let q_cancel = Rc::clone(&self.actions);
        let q_confirm = Rc::clone(&self.actions);
        let q_dismiss = Rc::clone(&self.actions);
        let title_label = lang.text("widget.watchlist.rename_list");
        let placeholder = lang.text("widget.watchlist.list_name_placeholder");
        let cancel_label = lang.text("common.cancel");
        let confirm_label = lang.text("common.confirm");

        let mut text_node_out = None;
        let mut cancel_btn_out = None;
        let mut confirm_btn_out = None;
        let sp = ui.theme.spacing;

        let handle = Popover::new()
            .side(PopupSide::Bottom)
            .align(PopupAlign::Start)
            .offset(4.0)
            .margin(6.0)
            .width(px(220.0))
            .padding(LogicalEdges::all(sp.sm))
            .a11y_label(title_label.clone())
            .open_anchored(
                ui,
                anchor,
                |c, root| {
                    let ti = TextInput::new(current_name)
                        .placeholder(placeholder)
                        .size(ControlSize::Xs)
                        .a11y_label(title_label)
                        .mount_with(
                            c,
                            root,
                            |_| {},
                            move |val| {
                                q_submit
                                    .borrow_mut()
                                    .push(ViewAction::CommitRenameList(Some(val)));
                            },
                        );
                    let actions_row = c.mount_box(
                        root,
                        LayoutStyle::default()
                            .row()
                            .width_percent(1.0)
                            .justify_end()
                            .align_center()
                            .gap(sp.xs, px(0.0)),
                        VisualStyle::default(),
                    );
                    let cancel_btn = Button::new(cancel_label)
                        .tone(ButtonTone::Ghost)
                        .size(ControlSize::Xs)
                        .mount_with(c, actions_row, move || {
                            q_cancel.borrow_mut().push(ViewAction::CancelRenameList);
                        });
                    let confirm_btn = Button::new(confirm_label)
                        .tone(ButtonTone::Primary)
                        .size(ControlSize::Xs)
                        .mount_with(c, actions_row, move || {
                            q_confirm
                                .borrow_mut()
                                .push(ViewAction::CommitRenameList(None));
                        });
                    text_node_out = Some(ti.text_node());
                    cancel_btn_out = Some(cancel_btn.root());
                    confirm_btn_out = Some(confirm_btn.root());
                    let _ = ti.focus(c.window);
                },
                Some(Box::new(move |id, _win| {
                    q_dismiss.borrow_mut().push(ViewAction::PopupDismissed(id));
                })),
            );
        let _ = actions;
        self.active_popup = Some(ActivePopupDom::Rename { handle, anchor });
        self.rename_active = true;
        self.rename_text_node = text_node_out;
        self.rename_confirm_btn = confirm_btn_out;
        self.rename_cancel_btn = cancel_btn_out;
    }

    pub fn sync_toolbar(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        polarity: FilterPolarity,
        force: bool,
    ) {
        if force || self.last_polarity != polarity {
            self.last_polarity = polarity;
            let _ = self
                .polarity_seg
                .set_selected(window, polarity_index(polarity), theme);
        }
    }

    pub fn sync_responsive_width(&mut self, window: &mut Window) -> bool {
        let w = window.node_screen_rect(self.body_root).size.width.value();
        let effective_w = if w.is_finite() && w > 1.0 {
            w
        } else {
            window.viewport().width.value()
        };
        let next = WidthTier::from_width(effective_w);
        if next == self.width_tier {
            return false;
        }
        self.width_tier = next;
        for hcol in &self.header_cols {
            let _ = window.set_layout_style(hcol.root, header_col_layout(hcol.col, next));
            window.set_a11y_hidden(
                hcol.root,
                hcol.col == WatchColumn::Pin || !next.shows_column(hcol.col),
            );
        }
        self.table.for_each_slot_mut(|slot| {
            slot.last_tier = next;
            for col in WatchColumn::ALL {
                let mut lay = row_col_layout(col, next);
                if col == WatchColumn::RangeBar {
                    lay = lay.relative();
                }
                let _ = window.set_layout_style(slot.cells[col.index()], lay);
            }
        });
        true
    }

    pub fn sync_headers(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        active_window: ActiveMarketWindow,
        sort: Option<WatchlistSort>,
        force: bool,
    ) {
        let tooltips_dirty = force
            || self.last_header_window != Some(active_window)
            || self.last_header_sort != Some(sort);
        self.last_header_window = Some(active_window);
        self.last_header_sort = Some(sort);

        for hcol in &mut self.header_cols {
            let Some(label_key) = header_display_key(hcol.col, active_window) else {
                continue;
            };
            let text = lang.text(label_key);
            let active_dir = sort
                .filter(|s| hcol.col.sort_column() == Some(s.column))
                .map(|s| s.direction);
            let hovered = hcol.col.sort_column().is_some() && hcol.hovered;
            let text_changed = force || hcol.last_text != text;
            let sort_changed = force || hcol.last_sort != active_dir;
            let hover_changed = force || hcol.last_hovered != hovered;
            if text_changed || sort_changed || hover_changed {
                hcol.last_text = text.clone();
                hcol.last_sort = active_dir;
                hcol.last_hovered = hovered;
                let col_fg = if active_dir.is_some() || hovered {
                    theme.palette.text_primary
                } else {
                    theme.palette.text_muted
                };
                let align = header_text_align(hcol.col);
                if let Some(label_node) = hcol.label {
                    window.set_text_content_paint_only(
                        label_node,
                        TextContent::styled(text.clone(), micro_text_style(theme, col_fg, align)),
                    );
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
            if tooltips_dirty {
                let tip = build_header_tooltip(hcol.col, active_window, sort, theme, lang);
                window.set_tooltip_content(hcol.root, tip);
            }
        }
    }

    pub fn set_header_hovered(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        col: WatchColumn,
        hovered: bool,
        sort: Option<WatchlistSort>,
    ) {
        if col.sort_column().is_none() {
            return;
        }
        let hcol = &mut self.header_cols[col.index()];
        hcol.hovered = hovered;
        if hcol.last_hovered == hovered {
            return;
        }
        hcol.last_hovered = hovered;
        let Some(label_node) = hcol.label else {
            return;
        };
        let is_active = sort.is_some_and(|s| col.sort_column() == Some(s.column));
        let col_fg = if is_active || hovered {
            theme.palette.text_primary
        } else {
            theme.palette.text_muted
        };
        let align = header_text_align(col);
        window.set_text_content_paint_only(
            label_node,
            TextContent::styled(
                hcol.last_text.clone(),
                micro_text_style(theme, col_fg, align),
            ),
        );
    }

    pub fn compute_row_capacity(&self, window: &Window, theme: &Theme) -> usize {
        let logical_h = logical_row_height(theme);
        let dpr = window.scale().value().max(1.0);
        let row_phys_h = scale_logical_length(logical_h, dpr).max(1.0);
        let eff_row_h = row_phys_h / dpr;
        let slot_h = self.table.viewport_rect(window).size.height.value();
        if slot_h.is_finite() && slot_h > 1.0 {
            let phys_h = (slot_h * dpr).round();
            return ((phys_h / row_phys_h).floor() as usize).max(1);
        }
        let vp_h = window.viewport().height.value();
        let pane_header = theme.chrome.pane_header.value() + 1.0;
        let est = (vp_h - pane_header - fixed_chrome_px(theme)).max(eff_row_h);
        ((est / eff_row_h).floor() as usize).max(1)
    }

    pub fn geometry_changed(&self, window: &Window, theme: &Theme) -> bool {
        let rect = self.table.viewport_rect(window);
        let eff_row_h = effective_row_height(window, theme);
        let logical_h = logical_row_height(theme);
        !rects_close(rect, self.last_slot_rect)
            || (eff_row_h - self.last_eff_row_h).abs() > 0.01
            || (logical_h - self.last_logical_row_h).abs() > 0.01
    }

    pub fn projected_index_from_point(
        &self,
        window: &Window,
        theme: &Theme,
        pt: LogicalPoint,
        total_rows: usize,
    ) -> Option<usize> {
        if total_rows == 0 || self.visible_count == 0 {
            return None;
        }
        let rect = self.table.viewport_rect(window);
        if !(rect.size.width.value().is_finite()
            && rect.size.width.value() > 1.0
            && rect.size.height.value().is_finite()
            && rect.size.height.value() > 1.0)
        {
            return None;
        }
        let rel_x = pt.x.value() - rect.origin.x.value();
        let rel_y = pt.y.value() - rect.origin.y.value();
        if rel_x < 0.0
            || rel_x >= rect.size.width.value()
            || rel_y < 0.0
            || rel_y >= rect.size.height.value()
        {
            return None;
        }
        let eff_h = effective_row_height(window, theme).max(1.0);
        let proj = ((rel_y + self.table.scroll_y()) / eff_h).floor();
        if !(proj.is_finite() && proj >= 0.0) {
            return None;
        }
        let idx = proj as usize;
        (idx < total_rows).then_some(idx)
    }

    pub fn row_screen_rect(
        &self,
        window: &Window,
        theme: &Theme,
        projected_index: usize,
    ) -> Option<LogicalRect> {
        let slot_rect = self.table.viewport_rect(window);
        if !(slot_rect.size.width.value().is_finite()
            && slot_rect.size.width.value() > 1.0
            && slot_rect.size.height.value().is_finite()
            && slot_rect.size.height.value() > 1.0)
        {
            return None;
        }
        let eff_h = effective_row_height(window, theme);
        let local_y = (projected_index as f32) * eff_h - self.table.scroll_y();
        Some(LogicalRect::new(
            slot_rect.origin.x,
            px(slot_rect.origin.y.value() + local_y),
            slot_rect.size.width,
            px(eff_h),
        ))
    }

    pub fn sync_rows(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        engine: &mut WatchlistEngine,
        flash: &mut WatchlistFlashTracker,
        candidates: &[FlashCandidate],
        opts: RowSyncOptions,
    ) {
        let RowSyncOptions {
            scroll_y_override,
            allow_flash,
            force_styles,
        } = opts;
        let theme = Arc::clone(&ui.theme);
        let logical_h = logical_row_height(&theme);
        let eff_row_h = effective_row_height(ui.window, &theme);
        let hairline = snap_hairline_px(1.0, ui.window.scale().value().max(1.0));
        self.sync_overlay_heights(ui.window, eff_row_h, hairline);

        if let Some(target_y) = scroll_y_override {
            let _ = self.table.set_scroll_y(ui.window, target_y);
        }

        let vp_rect = self.table.viewport_rect(ui.window);
        let measured_h = vp_rect.size.height.value();
        let vp_h = if measured_h.is_finite() && measured_h > 0.5 {
            measured_h
        } else {
            let fallback = ui.window.viewport().height.value();
            if fallback.is_finite() && fallback > 0.5 {
                fallback
            } else {
                0.0
            }
        };

        self.projected_keys_scratch.clear();
        self.projected_keys_scratch
            .extend_from_slice(engine.projected());
        let projected_len = self.projected_keys_scratch.len();

        let empty_text = if projected_len == 0 {
            if engine.has_active_filter() && !engine.active_list().entries.is_empty() {
                Some(lang.text("widget.watchlist.no_matches"))
            } else {
                Some(lang.text("common.no_data"))
            }
        } else {
            None
        };
        match empty_text {
            Some(msg) => {
                if !self.empty_notice_shown || force_styles {
                    self.empty_notice_shown = true;
                    ui.window.set_a11y_hidden(self.empty_notice.node(), false);
                }
                let _ = self
                    .empty_notice
                    .set_color(ui.window, theme.palette.text_muted);
                let _ = self.empty_notice.set_text(ui.window, msg.as_str());
            }
            None => {
                if self.empty_notice_shown {
                    self.empty_notice_shown = false;
                    let _ = self.empty_notice.set_text(ui.window, "");
                    ui.window.set_a11y_hidden(self.empty_notice.node(), true);
                }
            }
        }

        let total_h = (projected_len as f32 * eff_row_h).max(0.0);
        let max_scroll = (total_h - vp_h).max(0.0);
        let effective_scroll_y = clamp_f32(
            scroll_y_override.unwrap_or_else(|| self.table.scroll_y()),
            0.0,
            max_scroll,
        );
        let (range_start, range_end) = if projected_len == 0 || !(vp_h.is_finite() && vp_h > 0.0) {
            (0, 0)
        } else {
            let h = eff_row_h.max(1.0);
            let first = (effective_scroll_y / h).floor().max(0.0) as usize;
            let last = ((effective_scroll_y + vp_h) / h).ceil().max(0.0) as usize;
            (first.min(projected_len), last.min(projected_len))
        };

        self.visible_keys_scratch.clear();
        self.prev_keys_scratch.clear();
        for idx in range_start..range_end {
            let id = self.projected_keys_scratch[idx];
            self.visible_keys_scratch.push(id.0);
            let reused = self.table.slot_for_key(&id).is_some();
            self.prev_keys_scratch
                .push(if reused { Some(id.0) } else { None });
        }

        let reduce_motion = theme.config.reduce_motion || ui.window.reduce_motion();
        let now_s = ui.window.clock_s();
        flash.reconcile(
            &self.visible_keys_scratch,
            &self.prev_keys_scratch,
            candidates,
            FlashReconcileFlags {
                now_s,
                allow_trigger: allow_flash,
                reduce_motion,
            },
            &mut self.flash_actions_scratch,
        );

        MOUNT_WIDTH_TIER.with(|c| c.set(self.width_tier));
        let keys_slice = &self.projected_keys_scratch;
        let mut bind_ctx = WatchRowBindCtx {
            theme: &theme,
            engine,
            tier: self.width_tier,
            range_start,
            flash_actions: &self.flash_actions_scratch,
            force_styles,
        };
        self.table
            .sync_rows(ui, keys_slice, |idx| keys_slice[idx], &mut bind_ctx);

        if let Some(target_y) = scroll_y_override
            && (self.table.scroll_y() - target_y).abs() > 0.5
            && self.table.set_scroll_y(ui.window, target_y)
        {
            let final_start = self.table.visible_range().start;
            let mut resync_ctx = WatchRowBindCtx {
                theme: &theme,
                engine: bind_ctx.engine,
                tier: self.width_tier,
                range_start: final_start,
                flash_actions: &[],
                force_styles,
            };
            self.table
                .sync_rows(ui, keys_slice, |idx| keys_slice[idx], &mut resync_ctx);
        }

        let vis_range = self.table.visible_range();
        self.visible_count = vis_range.len();
        self.last_slot_rect = self.table.viewport_rect(ui.window);
        self.last_eff_row_h = eff_row_h;
        self.last_logical_row_h = logical_h;
    }

    fn sync_overlay_heights(&mut self, window: &mut Window, eff_row_h: f32, hairline: f32) {
        let row_h_changed = (self.last_overlay_row_h - eff_row_h).abs() > 0.01;
        let hairline_changed = (self.last_overlay_hairline - hairline).abs() > 0.01;
        if !row_h_changed && !hairline_changed {
            return;
        }
        if row_h_changed {
            self.last_overlay_row_h = eff_row_h;
            let _ = window.set_layout_style(self.hover_veil, row_overlay_layout(None, eff_row_h));
            let _ = window
                .set_layout_style(self.hover_drag.handle, hover_drag_handle_layout(eff_row_h));
        }
        if hairline_changed {
            self.last_overlay_hairline = hairline;
            let _ = window.set_layout_style(self.hover_edge, row_overlay_layout(None, hairline));
        }
    }

    pub fn sync_hover_overlays(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        engine: &WatchlistEngine,
        target: Option<HoverRowTarget>,
        show_drag_handle: bool,
    ) {
        let Some(t) = target.filter(|t| t.visible_slot < self.visible_count) else {
            self.hide_hover_overlays(window);
            return;
        };
        if engine.entry(t.id).is_none() {
            self.hide_hover_overlays(window);
            return;
        }
        let slot_rect = self.table.viewport_rect(window);
        if !(slot_rect.size.width.value().is_finite()
            && slot_rect.size.width.value() > 1.0
            && slot_rect.size.height.value().is_finite()
            && slot_rect.size.height.value() > 1.0)
        {
            self.hide_hover_overlays(window);
            return;
        }
        let eff_h = effective_row_height(window, theme);
        let hairline = snap_hairline_px(1.0, window.scale().value().max(1.0));
        self.sync_overlay_heights(window, eff_h, hairline);
        let local_y = (t.projected_index as f32) * eff_h - self.table.scroll_y();
        let edge_y = local_y + eff_h - hairline;

        if !self.hover_visible || (self.last_hover_local_y - local_y).abs() > 0.25 {
            self.last_hover_local_y = local_y;
            window.set_motion_scalar(self.hover_veil, PropertyKind::TranslateY, local_y);
        }
        if !self.hover_visible || (self.last_hover_edge_y - edge_y).abs() > 0.25 {
            self.last_hover_edge_y = edge_y;
            window.set_motion_scalar(self.hover_edge, PropertyKind::TranslateY, edge_y);
        }
        if !self.hover_visible {
            window.set_motion_scalar(self.hover_veil, PropertyKind::Opacity, 1.0);
            window.set_motion_scalar(self.hover_edge, PropertyKind::Opacity, 1.0);
            self.hover_visible = true;
        }

        let show_drag = show_drag_handle && engine.can_drag_reorder();
        if show_drag {
            if !self.hover_drag.visible || (self.hover_drag.last_y - local_y).abs() > 0.25 {
                self.hover_drag.last_y = local_y;
                window.set_motion_scalar(self.hover_drag.handle, PropertyKind::TranslateY, local_y);
            }
            if !self.hover_drag.visible {
                self.hover_drag.visible = true;
                let _ = window.set_visual_style(
                    self.hover_drag.handle,
                    VisualStyle::default().with_opacity(1.0),
                );
                window.set_pointer_transparent(self.hover_drag.handle, false);
                window.set_a11y_hidden(self.hover_drag.handle, false);
            }
        } else if self.hover_drag.visible {
            self.hover_drag.visible = false;
            let _ = window.set_visual_style(
                self.hover_drag.handle,
                VisualStyle::default().with_opacity(0.0),
            );
            window.set_pointer_transparent(self.hover_drag.handle, true);
            window.set_a11y_hidden(self.hover_drag.handle, true);
        }
    }

    pub fn hide_hover_overlays(&mut self, window: &mut Window) {
        if self.hover_visible {
            self.hover_visible = false;
            window.set_motion_scalar(self.hover_veil, PropertyKind::Opacity, 0.0);
            window.set_motion_scalar(self.hover_edge, PropertyKind::Opacity, 0.0);
        }
        if self.hover_drag.visible {
            self.hover_drag.visible = false;
            let _ = window.set_visual_style(
                self.hover_drag.handle,
                VisualStyle::default().with_opacity(0.0),
            );
            window.set_pointer_transparent(self.hover_drag.handle, true);
            window.set_a11y_hidden(self.hover_drag.handle, true);
        }
    }

    pub fn sync_drag_indicator(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        target_projected: Option<usize>,
    ) {
        let Some(proj_idx) = target_projected else {
            if self.drag_indicator_visible {
                self.drag_indicator_visible = false;
                window.set_motion_scalar(self.drag_indicator, PropertyKind::Opacity, 0.0);
            }
            return;
        };
        let slot_rect = self.table.viewport_rect(window);
        if !(slot_rect.size.width.value().is_finite() && slot_rect.size.width.value() > 1.0) {
            return;
        }
        let eff_h = effective_row_height(window, theme);
        let local_y = (proj_idx as f32) * eff_h - self.table.scroll_y();
        window.set_motion_scalar(self.drag_indicator, PropertyKind::TranslateY, local_y);
        window.set_motion_scalar(self.drag_indicator, PropertyKind::Opacity, 1.0);
        self.drag_indicator_visible = true;
    }

    pub fn sync_footer(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        stats: BreadthStats,
        snap: bool,
        force: bool,
    ) {
        let track_rect = window.node_screen_rect(self.breadth_track);
        let reduce_motion = theme.config.reduce_motion || window.reduce_motion();
        let rect_same = (track_rect.origin.x.value()
            - self.last_footer_track_rect.origin.x.value())
        .abs()
            <= 0.25
            && (track_rect.origin.y.value() - self.last_footer_track_rect.origin.y.value()).abs()
                <= 0.25
            && (track_rect.size.width.value() - self.last_footer_track_rect.size.width.value())
                .abs()
                <= 0.25
            && (track_rect.size.height.value() - self.last_footer_track_rect.size.height.value())
                .abs()
                <= 0.25;
        if !force
            && !snap
            && self.breadth_initialized
            && self.last_footer_stats == Some(stats)
            && rect_same
            && self.last_footer_reduce_motion == reduce_motion
        {
            return;
        }
        let prev_stats = self.last_footer_stats;
        self.last_footer_stats = Some(stats);
        self.last_footer_track_rect = track_rect;
        self.last_footer_reduce_motion = reduce_motion;

        if force {
            self.breadth_up_label
                .sync_theme(window, theme, theme.palette.market_up);
            self.breadth_down_label
                .sync_theme(window, theme, theme.palette.market_down);
            self.capacity_label
                .sync_theme(window, theme, theme.palette.text_muted);
        }

        if force || prev_stats.is_none_or(|p| p.up != stats.up) {
            let up_text = format_smolstr!("↑{}", stats.up);
            let _ = self.breadth_up_label.set_text(window, up_text.as_str());
        }
        if force || prev_stats.is_none_or(|p| p.down != stats.down) {
            let down_text = format_smolstr!("↓{}", stats.down);
            let _ = self.breadth_down_label.set_text(window, down_text.as_str());
        }
        if force
            || prev_stats.is_none_or(|p| {
                p.active_count != stats.active_count || p.unique_count != stats.unique_count
            })
        {
            let cap_text = format_smolstr!(
                "{} · {}/{}",
                stats.active_count,
                stats.unique_count,
                MAX_WATCHLIST_ENTRIES
            );
            let _ = self.capacity_label.set_text(window, cap_text.as_str());
        }

        let show_retry_all = stats.failed > 0;
        if show_retry_all {
            if force
                || !self.retry_all_visible
                || prev_stats.is_none_or(|p| p.failed != stats.failed)
            {
                let txt = t!(
                    lang.translate(),
                    "widget.watchlist.retry_all_failed",
                    count = stats.failed
                );
                if !self.retry_all_visible {
                    self.retry_all_visible = true;
                    let _ = window.set_layout_style(
                        self.retry_all_wrap,
                        LayoutStyle::default().row().align_center().flex_shrink(0.0),
                    );
                    window.set_a11y_hidden(self.retry_all_wrap, false);
                }
                if force || self.last_retry_all_text != txt {
                    self.last_retry_all_text = txt.clone();
                    let _ = self.retry_all_btn.set_label(window, txt);
                }
            }
        } else if self.retry_all_visible {
            self.retry_all_visible = false;
            self.last_retry_all_text = SmolStr::new_static("");
            let _ =
                window.set_layout_style(self.retry_all_wrap, LayoutStyle::default().display_none());
            window.set_a11y_hidden(self.retry_all_wrap, true);
        }

        let tw = track_rect.size.width.value();
        let th = track_rect.size.height.value();
        if !tw.is_finite() || tw <= 1.0 || !th.is_finite() || th <= 1.0 {
            window.set_motion_scalar(self.breadth_up_bar, PropertyKind::Opacity, 0.0);
            window.set_motion_scalar(self.breadth_down_bar, PropertyKind::Opacity, 0.0);
            self.breadth_initialized = false;
            return;
        }
        let (up_r, _flat_r, down_r) = stats.ratios();
        let up_w = clamp_f32(tw * up_r, 0.0, tw);
        let down_w = clamp_f32(tw * down_r, 0.0, tw);
        let down_x = track_rect.origin.x.value() + (tw - down_w);
        let y = track_rect.origin.y.value();

        window.set_motion_scalar(
            self.breadth_up_bar,
            PropertyKind::RectX,
            track_rect.origin.x.value(),
        );
        window.set_motion_scalar(self.breadth_up_bar, PropertyKind::RectY, y);
        window.set_motion_scalar(self.breadth_up_bar, PropertyKind::RectH, th);
        window.set_motion_scalar(
            self.breadth_up_bar,
            PropertyKind::Opacity,
            if up_w > 0.25 { 1.0 } else { 0.0 },
        );

        window.set_motion_scalar(self.breadth_down_bar, PropertyKind::RectY, y);
        window.set_motion_scalar(self.breadth_down_bar, PropertyKind::RectH, th);
        window.set_motion_scalar(
            self.breadth_down_bar,
            PropertyKind::Opacity,
            if down_w > 0.25 { 1.0 } else { 0.0 },
        );

        if snap || reduce_motion || !self.breadth_initialized {
            window.clear_motion_property(self.breadth_up_bar, PropertyKind::RectW);
            window.clear_motion_property(self.breadth_down_bar, PropertyKind::RectX);
            window.clear_motion_property(self.breadth_down_bar, PropertyKind::RectW);
            window.set_motion_scalar(self.breadth_up_bar, PropertyKind::RectW, up_w);
            window.set_motion_scalar(self.breadth_down_bar, PropertyKind::RectX, down_x);
            window.set_motion_scalar(self.breadth_down_bar, PropertyKind::RectW, down_w);
            self.breadth_initialized = true;
            self.breadth_up_w = up_w;
            self.breadth_down_x = down_x;
            self.breadth_down_w = down_w;
            return;
        }

        let curve = pixel_spring(BREADTH_SPRING_STIFFNESS);
        if (up_w - self.breadth_up_w).abs() > 0.25 {
            window.animate_scalar(
                Some(self.breadth_up_bar),
                PropertyKind::RectW,
                self.breadth_up_w,
                up_w,
                curve,
                0.0,
            );
            self.breadth_up_w = up_w;
        }
        if (down_x - self.breadth_down_x).abs() > 0.25 {
            window.animate_scalar(
                Some(self.breadth_down_bar),
                PropertyKind::RectX,
                self.breadth_down_x,
                down_x,
                curve,
                0.0,
            );
            self.breadth_down_x = down_x;
        }
        if (down_w - self.breadth_down_w).abs() > 0.25 {
            window.animate_scalar(
                Some(self.breadth_down_bar),
                PropertyKind::RectW,
                self.breadth_down_w,
                down_w,
                curve,
                0.0,
            );
            self.breadth_down_w = down_w;
        }
    }

    pub fn open_row_context_menu(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        engine: &WatchlistEngine,
        id: UniverseId,
        pos: LogicalPoint,
    ) {
        self.close_popup(ui.window);
        let Some(entry) = engine.entry(id) else {
            return;
        };
        let is_pinned = engine.is_pinned_in_active(id);
        let active_idx = engine.active_list_index();
        let lists = engine.lists();

        let mut items: Vec<(IconName, SmolStr, bool, ViewAction)> = Vec::new();
        items.push((
            if is_pinned {
                IconName::PinFill
            } else {
                IconName::Pin
            },
            lang.text(if is_pinned {
                "widget.watchlist.unpin"
            } else {
                "widget.watchlist.pin"
            }),
            false,
            ViewAction::ContextPin(id),
        ));
        items.push((
            IconName::Copy,
            lang.text("widget.watchlist.copy_symbol"),
            false,
            ViewAction::ContextCopySymbol(id),
        ));
        if entry.route_loaded && entry.health.is_failed() {
            items.push((
                IconName::Refresh,
                lang.text("common.retry"),
                false,
                ViewAction::ContextRetry(id),
            ));
        }
        for (idx, list) in lists.iter().enumerate() {
            if idx == active_idx {
                continue;
            }
            let target_name = list.display_name(lang);
            items.push((
                IconName::CaretLineRight,
                format_smolstr!("{} · {target_name}", lang.text("widget.watchlist.move_to")),
                false,
                ViewAction::ContextMoveTo(id, idx),
            ));
            if !list.entries.contains(&id) {
                items.push((
                    IconName::Plus,
                    format_smolstr!("{} · {target_name}", lang.text("widget.watchlist.copy_to")),
                    false,
                    ViewAction::ContextCopyTo(id, idx),
                ));
            }
        }
        items.push((
            IconName::Close,
            lang.text("widget.watchlist.remove_from_list"),
            true,
            ViewAction::ContextRemoveActive(id),
        ));
        if lists.len() > 1 {
            items.push((
                IconName::Trash,
                lang.text("widget.watchlist.remove_from_all"),
                true,
                ViewAction::ContextRemoveAll(id),
            ));
        }

        self.mount_menu_popup(ui, pos, self.body_root, items);
    }

    pub fn open_tab_context_menu(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        list_idx: usize,
        anchor: NodeId,
        can_delete: bool,
        pos: LogicalPoint,
    ) {
        self.close_popup(ui.window);
        let mut items = vec![(
            IconName::PencilSimpleLine,
            lang.text("widget.watchlist.rename_list"),
            false,
            ViewAction::BeginRenameList(list_idx),
        )];
        if can_delete {
            items.push((
                IconName::Trash,
                lang.text("widget.watchlist.delete_list"),
                true,
                ViewAction::DeleteList(list_idx),
            ));
        }
        self.mount_menu_popup(ui, pos, anchor, items);
    }

    fn mount_menu_popup(
        &mut self,
        ui: &mut UiContext<'_>,
        anchor_pos: LogicalPoint,
        anchor: NodeId,
        items: Vec<(IconName, SmolStr, bool, ViewAction)>,
    ) {
        let mut entries = Vec::with_capacity(items.len());
        let mut mapped_actions = Vec::with_capacity(items.len());
        for (idx, (icon, label, danger, action)) in items.into_iter().enumerate() {
            entries.push(MenuEntry::Item(
                MenuItem::new(format_smolstr!("{idx}"), label)
                    .icon(icon)
                    .danger(danger),
            ));
            mapped_actions.push(action);
        }
        let q = Rc::clone(&self.actions);
        let handle =
            ContextMenu::new(entries)
                .min_width(px(188.0))
                .open_at(ui, anchor_pos, move |id| {
                    if let Ok(idx) = id.as_str().parse::<usize>()
                        && let Some(action) = mapped_actions.get(idx)
                    {
                        q.borrow_mut().push(action.clone());
                    }
                });
        self.active_popup = Some(ActivePopupDom::Menu { handle, anchor });
    }

    pub fn close_popup(&mut self, window: &mut Window) {
        self.rename_active = false;
        self.rename_text_node = None;
        self.rename_confirm_btn = None;
        self.rename_cancel_btn = None;
        if let Some(pop) = self.active_popup.take() {
            match pop {
                ActivePopupDom::Menu { handle, .. } => {
                    let _ = handle.close(window);
                }
                ActivePopupDom::Rename { handle, .. } => {
                    let _ = handle.dismiss(window);
                }
            }
        }
    }

    pub fn handle_popup_dismissed(&mut self, id: PopupId) -> bool {
        let matches_active = match &self.active_popup {
            Some(ActivePopupDom::Rename { handle, .. }) => handle.id() == id,
            _ => true,
        };
        if !matches_active {
            return false;
        }
        self.rename_active = false;
        self.rename_text_node = None;
        self.rename_confirm_btn = None;
        self.rename_cancel_btn = None;
        self.active_popup = None;
        true
    }

    pub fn apply_theme_and_locale(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        engine: &WatchlistEngine,
    ) {
        let theme = ui.theme.clone();
        let p = theme.palette;
        ui.set_a11y(
            self.body_root,
            accesskit::Role::Grid,
            lang.text("widget.watchlist.table"),
            None,
        );
        if self.rename_active {
            let cur_text = self
                .rename_text_node
                .and_then(|n| ui.window.editor_text(n))
                .unwrap_or_default();
            self.switch_context_menu_to_rename(ui, lang, &cur_text, self.body_root);
        }
        ui.set_a11y(
            self.toolbar,
            accesskit::Role::Toolbar,
            lang.text("widget.watchlist.toolbar"),
            None,
        );
        ui.window.remove_node(self.polarity_seg.root());
        self.polarity_seg = mount_polarity_segmented(
            ui,
            self.toolbar,
            lang,
            engine.polarity(),
            Rc::clone(&self.actions),
        );
        let _ = ui
            .window
            .reorder_child(self.toolbar, self.polarity_seg.root(), 0);
        ui.window.remove_node(self.add_btn.root());
        let q_add = Rc::clone(&self.actions);
        self.add_btn = make_add_instrument_button(lang).mount_with(ui, self.toolbar, move || {
            q_add.borrow_mut().push(ViewAction::OpenPicker);
        });
        self.last_polarity = engine.polarity();
        ui.set_visual_style(
            self.header_divider,
            VisualStyle::default().with_background(p.divider),
        );
        ui.set_visual_style(
            self.hover_edge,
            VisualStyle::default().with_background(p.accent.with_opacity(HOVER_EDGE_OPACITY)),
        );
        ui.set_visual_style(
            self.drag_indicator,
            VisualStyle::default().with_background(p.accent),
        );
        ui.set_visual_style(
            self.breadth_track,
            VisualStyle::default()
                .with_background(p.divider)
                .with_radius(theme.radius.pill),
        );
        ui.set_visual_style(
            self.breadth_up_bar,
            VisualStyle::default()
                .with_background(p.market_up)
                .with_radius(theme.radius.pill),
        );
        ui.set_visual_style(
            self.breadth_down_bar,
            VisualStyle::default()
                .with_background(p.market_down)
                .with_radius(theme.radius.pill),
        );
        ui.set_a11y(
            self.footer_bar,
            accesskit::Role::Meter,
            lang.text("widget.watchlist.breadth_summary"),
            None,
        );
        Icon::new(IconName::DotsSixVertical)
            .size(IconSize::Xs.px())
            .color(p.text_primary)
            .update_node(ui.window, self.hover_drag.icon, p.text_primary);

        let hdr_state = header_hover_state_style(&theme);
        for hcol in &self.header_cols {
            if hcol.col.sort_column().is_some() {
                ui.window.set_state_style(hcol.root, hdr_state.clone());
            }
        }

        let eff_row_h = effective_row_height(ui.window, &theme);
        let hairline = snap_hairline_px(1.0, ui.window.scale().value().max(1.0));
        self.sync_overlay_heights(ui.window, eff_row_h, hairline);
        self.table.sync_theme(ui.window, &theme);
        self.empty_notice
            .sync_theme(ui.window, &theme, p.text_muted);
        self.retry_all_btn.sync_theme(ui.window, &theme);
        self.last_footer_stats = None;
        self.sync_headers(
            ui.window,
            &theme,
            lang,
            engine.active_window(),
            engine.active_list().sort,
            true,
        );
        self.sync_footer(ui.window, &theme, lang, engine.breadth(), true, true);
    }

    pub fn unmount(&mut self, window: &mut Window) {
        self.close_popup(window);
    }
}

fn make_add_instrument_button(lang: &LanguageState) -> Button {
    let label = lang.text("widget.watchlist.add");
    Button::icon(IconName::Plus, label.clone())
        .tone(ButtonTone::Default)
        .size(ControlSize::Xs)
        .tooltip(label)
}

fn mount_divider(ui: &mut UiContext<'_>, parent: NodeId, color: Color) -> NodeId {
    let div = ui.mount_box(
        parent,
        LayoutStyle::default()
            .width_percent(1.0)
            .height(px(1.0))
            .flex_shrink(0.0),
        VisualStyle::default().with_background(color),
    );
    ui.window.set_pointer_transparent(div, true);
    ui.set_a11y_hidden(div, true);
    div
}

fn row_overlay_layout(width_px: Option<f32>, height_px: f32) -> LayoutStyle {
    let base = LayoutStyle::default()
        .absolute()
        .inset_xy(px(0.0), px(0.0))
        .height(px(height_px));
    match width_px {
        Some(w) => base.width(px(w)),
        None => base.width_percent(1.0),
    }
}

fn mount_row_overlay_node(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    width_px: Option<f32>,
    height_px: f32,
    visual: VisualStyle,
) -> NodeId {
    let node = ui.mount_box(parent, row_overlay_layout(width_px, height_px), visual);
    ui.window.set_pointer_transparent(node, true);
    ui.set_a11y_hidden(node, true);
    ui.window
        .set_motion_scalar(node, PropertyKind::Opacity, 0.0);
    ui.window
        .set_motion_scalar(node, PropertyKind::TranslateY, 0.0);
    node
}

fn mount_motion_rect_node(ui: &mut UiContext<'_>, parent: NodeId, visual: VisualStyle) -> NodeId {
    let node = ui.mount_box(
        parent,
        LayoutStyle::default()
            .absolute()
            .inset_xy(px(0.0), px(0.0))
            .size(px(1.0), px(1.0)),
        visual,
    );
    ui.window.set_pointer_transparent(node, true);
    ui.set_a11y_hidden(node, true);
    ui.window
        .set_motion_scalar(node, PropertyKind::Opacity, 0.0);
    ui.window.set_motion_scalar(node, PropertyKind::RectW, 0.0);
    node
}

fn banner_slot_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .column()
        .width_percent(1.0)
        .flex_shrink(0.0)
        .padding(LogicalEdges::xy(px(6.0), px(4.0)));
    if shown { base } else { base.display_none() }
}

const fn polarity_index(pol: FilterPolarity) -> usize {
    match pol {
        FilterPolarity::All => 0,
        FilterPolarity::UpOnly => 1,
        FilterPolarity::DownOnly => 2,
    }
}

const fn polarity_from_index(idx: usize) -> FilterPolarity {
    match idx {
        1 => FilterPolarity::UpOnly,
        2 => FilterPolarity::DownOnly,
        _ => FilterPolarity::All,
    }
}

fn mount_polarity_segmented(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    lang: &LanguageState,
    selected: FilterPolarity,
    actions: Rc<RefCell<Vec<ViewAction>>>,
) -> SegmentedControlHandle {
    let options = vec![
        SegmentedOption::new("all", lang.text("widget.watchlist.filter_all")),
        SegmentedOption::new("up", lang.text("widget.watchlist.filter_up")),
        SegmentedOption::new("down", lang.text("widget.watchlist.filter_down")),
    ];
    SegmentedControl::new(options, polarity_index(selected))
        .size(ControlSize::Xs)
        .mount_with(ui, parent, move |idx| {
            actions
                .borrow_mut()
                .push(ViewAction::SetPolarity(polarity_from_index(idx)));
        })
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

fn col_track_base(col: WatchColumn) -> LayoutStyle {
    let mut base = LayoutStyle::default()
        .row()
        .height_percent(1.0)
        .align_center();
    if col == WatchColumn::Instrument {
        base = base.overflow_hidden();
    }
    let left_inset = LogicalEdges {
        left: px(CELL_EDGE_INSET_PX),
        right: px(0.0),
        top: px(0.0),
        bottom: px(0.0),
    };
    let right_inset = LogicalEdges {
        left: px(0.0),
        right: px(CELL_EDGE_INSET_PX),
        top: px(0.0),
        bottom: px(0.0),
    };
    match col {
        WatchColumn::Pin => base
            .width(px(PIN_COL_W_PX))
            .flex_shrink(0.0)
            .justify_center(),
        WatchColumn::Instrument => base
            .flex_grow(2.5)
            .flex_basis(px(0.0))
            .min_width(px(0.0))
            .padding(left_inset)
            .gap(px(INSTRUMENT_COL_GAP_PX), px(0.0)),
        WatchColumn::Sparkline => base
            .width(px(SPARKLINE_COL_W_PX))
            .flex_shrink(0.0)
            .justify_center(),
        WatchColumn::Price => base
            .flex_grow(1.15)
            .flex_basis(px(0.0))
            .min_width(px(0.0))
            .padding(right_inset)
            .justify_end(),
        WatchColumn::Change => base
            .flex_grow(1.0)
            .flex_basis(px(0.0))
            .min_width(px(0.0))
            .padding(right_inset)
            .justify_end(),
        WatchColumn::ChangePercent => base
            .width(px(PCT_COL_W_PX))
            .flex_shrink(0.0)
            .padding(right_inset)
            .justify_end(),
        WatchColumn::RangeBar => base
            .width(px(RANGE_COL_W_PX))
            .flex_shrink(0.0)
            .justify_center(),
        WatchColumn::Volume => base
            .flex_grow(1.15)
            .flex_basis(px(0.0))
            .min_width(px(0.0))
            .padding(right_inset)
            .justify_end(),
        WatchColumn::Notional => base
            .flex_grow(1.2)
            .flex_basis(px(0.0))
            .min_width(px(0.0))
            .padding(right_inset)
            .justify_end(),
    }
}

fn header_display_key(col: WatchColumn, window: ActiveMarketWindow) -> Option<&'static str> {
    match col {
        WatchColumn::Pin => None,
        WatchColumn::Instrument => Some("common.instrument"),
        WatchColumn::Sparkline => Some("widget.watchlist.sparkline"),
        WatchColumn::Price => Some("common.price"),
        WatchColumn::Change => Some(match window {
            ActiveMarketWindow::AllContinuous => "widget.watchlist.col.change_24h",
            ActiveMarketWindow::AllUsSession => "widget.watchlist.col.us_change",
            ActiveMarketWindow::Mixed => "widget.watchlist.col.change",
        }),
        WatchColumn::ChangePercent => Some(match window {
            ActiveMarketWindow::AllContinuous => "widget.watchlist.col.change_percent_24h",
            ActiveMarketWindow::AllUsSession => "widget.watchlist.col.us_change_percent",
            ActiveMarketWindow::Mixed => "widget.watchlist.col.change_percent",
        }),
        WatchColumn::RangeBar => Some("widget.watchlist.range"),
        WatchColumn::Volume => Some(match window {
            ActiveMarketWindow::AllContinuous => "widget.watchlist.col.traded_quantity_24h",
            ActiveMarketWindow::AllUsSession => "widget.watchlist.col.us_traded_quantity",
            ActiveMarketWindow::Mixed => "widget.watchlist.col.traded_quantity",
        }),
        WatchColumn::Notional => Some(match window {
            ActiveMarketWindow::AllContinuous => "widget.watchlist.col.traded_notional_24h",
            ActiveMarketWindow::AllUsSession => "widget.watchlist.col.us_traded_notional",
            ActiveMarketWindow::Mixed => "widget.watchlist.col.traded_notional",
        }),
    }
}

fn header_full_key(col: WatchColumn, window: ActiveMarketWindow) -> Option<&'static str> {
    match col {
        WatchColumn::Pin => None,
        WatchColumn::Instrument => Some("common.instrument"),
        WatchColumn::Sparkline => Some("widget.watchlist.sparkline"),
        WatchColumn::Price => Some("common.price"),
        WatchColumn::Change => Some(match window {
            ActiveMarketWindow::AllContinuous => "widget.watchlist.change_24h",
            ActiveMarketWindow::AllUsSession => "widget.watchlist.us.change",
            ActiveMarketWindow::Mixed => "widget.watchlist.change",
        }),
        WatchColumn::ChangePercent => Some(match window {
            ActiveMarketWindow::AllContinuous => "widget.watchlist.change_percent_24h",
            ActiveMarketWindow::AllUsSession => "widget.watchlist.us.change_percent",
            ActiveMarketWindow::Mixed => "widget.watchlist.change_percent",
        }),
        WatchColumn::RangeBar => Some("widget.watchlist.range"),
        WatchColumn::Volume => Some(match window {
            ActiveMarketWindow::AllContinuous => "widget.watchlist.traded_quantity_24h",
            ActiveMarketWindow::AllUsSession => "widget.watchlist.us.traded_quantity",
            ActiveMarketWindow::Mixed => "widget.watchlist.traded_quantity",
        }),
        WatchColumn::Notional => Some(match window {
            ActiveMarketWindow::AllContinuous => "widget.watchlist.traded_notional_24h",
            ActiveMarketWindow::AllUsSession => "widget.watchlist.us.traded_notional",
            ActiveMarketWindow::Mixed => "widget.watchlist.traded_notional",
        }),
    }
}

fn sort_direction_label(dir: SortDirection, lang: &LanguageState) -> SmolStr {
    match dir {
        SortDirection::Asc => lang.text("widget.watchlist.sort.asc"),
        SortDirection::Desc => lang.text("widget.watchlist.sort.desc"),
    }
}

fn build_header_tooltip(
    col: WatchColumn,
    window: ActiveMarketWindow,
    sort: Option<WatchlistSort>,
    theme: &Theme,
    lang: &LanguageState,
) -> Option<TooltipContent> {
    let full_key = header_full_key(col, window)?;
    let title = lang.text(full_key);
    if col.sort_column().is_none() {
        return Some(TooltipContent::plain(title));
    }
    let click_hint = lang.text("widget.watchlist.sort.click_to_sort");
    let cur_prefix = lang.text("widget.watchlist.sort.current_prefix");
    let (sort_desc, is_active_sort) = match sort {
        None => (lang.text("widget.watchlist.sort.default"), false),
        Some(active) if col.sort_column() == Some(active.column) => {
            (sort_direction_label(active.direction, lang), true)
        }
        Some(active) => {
            let active_col = WatchColumn::from_sort_column(active.column);
            let active_title = header_full_key(active_col, window)
                .map(|k| lang.text(k))
                .unwrap_or_default();
            let dir_lbl = sort_direction_label(active.direction, lang);
            (format_smolstr!("{active_title} {dir_lbl}"), true)
        }
    };
    let text = format_smolstr!("{title}\n{click_hint} · {cur_prefix}{sort_desc}");
    let title_end = title.len();
    let line2_start = title_end + 1;
    let desc_start = text.len() - sort_desc.len();
    let p = theme.palette;
    let spans = vec![
        TextSpan {
            start: 0,
            end: title_end,
            color: Some(p.text_primary),
            font_weight: Some(600),
            font_slant: None,
            underline: None,
        },
        TextSpan {
            start: line2_start,
            end: desc_start,
            color: Some(p.text_muted),
            font_weight: Some(400),
            font_slant: None,
            underline: None,
        },
        TextSpan {
            start: desc_start,
            end: text.len(),
            color: Some(if is_active_sort {
                p.accent
            } else {
                p.text_secondary
            }),
            font_weight: Some(if is_active_sort { 600 } else { 400 }),
            font_slant: None,
            underline: None,
        },
    ];
    Some(TooltipContent::rich(text, spans))
}

fn header_text_align(col: WatchColumn) -> TextAlign {
    if col.is_right_aligned() {
        TextAlign::End
    } else if matches!(
        col,
        WatchColumn::Pin | WatchColumn::Sparkline | WatchColumn::RangeBar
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

fn header_col_layout(col: WatchColumn, tier: WidthTier) -> LayoutStyle {
    let mut base = col_track_base(col);
    if col.sort_column().is_some() {
        base = base.gap(px(2.0), px(0.0)).height(px(HEADER_PILL_HEIGHT_PX));
    }
    if tier.shows_column(col) {
        base
    } else {
        base.display_none()
    }
}

fn row_col_layout(col: WatchColumn, tier: WidthTier) -> LayoutStyle {
    let base = col_track_base(col);
    if tier.shows_column(col) {
        base
    } else {
        base.display_none()
    }
}

fn mount_header_col(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    col: WatchColumn,
    tier: WidthTier,
    actions: Rc<RefCell<Vec<ViewAction>>>,
) -> HeaderColDom {
    let theme = ui.theme.clone();
    let sort_col = col.sort_column();
    let root_visual = if sort_col.is_some() {
        VisualStyle::default().with_radius(theme.radius.base)
    } else {
        VisualStyle::default()
    };
    let root = ui.mount_box(parent, header_col_layout(col, tier), root_visual);
    ui.set_a11y(root, accesskit::Role::ColumnHeader, "", None);
    ui.set_a11y_hidden(root, col == WatchColumn::Pin || !tier.shows_column(col));

    if col == WatchColumn::Pin {
        return HeaderColDom {
            col,
            root,
            label: None,
            sort_icon: None,
            last_text: SmolStr::new_static(""),
            last_sort: None,
            hovered: false,
            last_hovered: false,
        };
    }

    if let Some(sc) = sort_col {
        ui.set_focusable(root, FocusPolicy::TabStop);
        ui.set_cursor(root, Cursor::Pointer);
        ui.window
            .set_state_style(root, header_hover_state_style(&theme));
        let q = actions;
        ui.window
            .on_event(root, EventPhase::Target, move |ev, _| match ev.event {
                RoutedEvent::PointerEnter { .. } => {
                    q.borrow_mut().push(ViewAction::HeaderHover(col, true));
                    Propagation::Continue
                }
                RoutedEvent::PointerLeave => {
                    q.borrow_mut().push(ViewAction::HeaderHover(col, false));
                    Propagation::Continue
                }
                RoutedEvent::Click {
                    button: PointerButton::Primary,
                    ..
                }
                | RoutedEvent::KeyDown {
                    key: KeyCode::Enter | KeyCode::Space,
                    ..
                } => {
                    q.borrow_mut().push(ViewAction::ToggleSort(sc));
                    Propagation::Stop
                }
                _ => Propagation::Continue,
            });
    }

    let align = header_text_align(col);

    let (label, sort_icon) = if sort_col.is_none() {
        let lbl = ui.mount_text_styled(
            root,
            SmolStr::new_static(""),
            micro_text_style(&theme, theme.palette.text_muted, align),
            LayoutStyle::default()
                .min_width(px(0.0))
                .flex_shrink(1.0)
                .overflow_hidden(),
        );
        ui.window.set_pointer_transparent(lbl, true);
        (Some(lbl), None)
    } else if col.is_right_aligned() {
        let icon = Icon::new(IconName::SortDesc)
            .size(px(10.0))
            .color(theme.palette.accent)
            .mount(ui, root);
        ui.window.set_pointer_transparent(icon, true);
        ui.set_a11y_hidden(icon, true);
        let _ = ui
            .window
            .set_visual_style(icon, VisualStyle::default().with_opacity(0.0));

        let lbl = ui.mount_text_styled(
            root,
            SmolStr::new_static(""),
            micro_text_style(&theme, theme.palette.text_muted, align),
            LayoutStyle::default()
                .min_width(px(0.0))
                .flex_shrink(1.0)
                .overflow_hidden(),
        );
        ui.window.set_pointer_transparent(lbl, true);
        (Some(lbl), Some(icon))
    } else {
        let lbl = ui.mount_text_styled(
            root,
            SmolStr::new_static(""),
            micro_text_style(&theme, theme.palette.text_muted, align),
            LayoutStyle::default()
                .min_width(px(0.0))
                .flex_shrink(1.0)
                .overflow_hidden(),
        );
        ui.window.set_pointer_transparent(lbl, true);

        let icon = Icon::new(IconName::SortAsc)
            .size(px(10.0))
            .color(theme.palette.accent)
            .mount(ui, root);
        ui.window.set_pointer_transparent(icon, true);
        ui.set_a11y_hidden(icon, true);
        let _ = ui
            .window
            .set_visual_style(icon, VisualStyle::default().with_opacity(0.0));
        (Some(lbl), Some(icon))
    };

    HeaderColDom {
        col,
        root,
        label,
        sort_icon,
        last_text: SmolStr::new_static(""),
        last_sort: None,
        hovered: false,
        last_hovered: false,
    }
}

fn wire_table_drag_and_pointer(
    ui: &mut UiContext<'_>,
    table_slot: NodeId,
    actions: Rc<RefCell<Vec<ViewAction>>>,
    dragging_active: Rc<Cell<bool>>,
    last_pointer_pos: Rc<Cell<Option<LogicalPoint>>>,
) {
    for phase in [EventPhase::Target, EventPhase::Bubble] {
        let q = Rc::clone(&actions);
        let dragging = Rc::clone(&dragging_active);
        let ptr_pos = Rc::clone(&last_pointer_pos);
        ui.window
            .on_event(table_slot, phase, move |ev, win| match ev.event {
                RoutedEvent::PointerMove { position, .. } => {
                    ptr_pos.set(Some(position));
                    if dragging.get() {
                        q.borrow_mut().push(ViewAction::DragMove(position));
                    }
                    Propagation::Continue
                }
                RoutedEvent::PointerLeave if phase == EventPhase::Target => {
                    ptr_pos.set(None);
                    Propagation::Continue
                }
                RoutedEvent::PointerDown {
                    button: PointerButton::Primary | PointerButton::Secondary,
                    ..
                } => {
                    if win.focused_node().is_some() {
                        let _ = win.blur_focus();
                    }
                    Propagation::Continue
                }
                RoutedEvent::PointerUp {
                    position,
                    button: PointerButton::Primary,
                    ..
                } if dragging.get() => {
                    win.release_pointer(table_slot);
                    dragging.set(false);
                    q.borrow_mut().push(ViewAction::FinishDrag(position));
                    Propagation::Stop
                }
                _ => Propagation::Continue,
            });
    }
}

fn hover_drag_handle_layout(row_h: f32) -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .absolute()
        .inset_xy(px(2.0), px(0.0))
        .size(px(DRAG_HANDLE_W_PX), px(row_h))
        .align_center()
        .justify_center()
        .overflow_hidden()
}

fn mount_hover_drag_handle(
    ui: &mut UiContext<'_>,
    table_slot: NodeId,
    row_h: f32,
    lang: &LanguageState,
    actions: Rc<RefCell<Vec<ViewAction>>>,
    dragging_active: Rc<Cell<bool>>,
) -> HoverDragDom {
    let handle = ui.mount_box(
        table_slot,
        hover_drag_handle_layout(row_h),
        VisualStyle::default().with_opacity(0.0),
    );
    ui.set_local_layer(handle, LocalLayer::Overlay);
    ui.set_cursor(handle, Cursor::Grab);
    ui.set_a11y(
        handle,
        accesskit::Role::Button,
        lang.text("widget.watchlist.drag_reorder"),
        None,
    );
    ui.window.set_pointer_transparent(handle, true);
    ui.set_a11y_hidden(handle, true);

    let icon = Icon::new(IconName::DotsSixVertical)
        .size(IconSize::Xs.px())
        .color(ui.theme.palette.text_primary)
        .mount(ui, handle);
    ui.window.set_pointer_transparent(icon, true);

    ui.window
        .on_event(handle, EventPhase::Target, move |ev, win| match ev.event {
            RoutedEvent::PointerDown {
                button: PointerButton::Primary,
                ..
            } => {
                dragging_active.set(true);
                win.capture_pointer_with_cursor(table_slot, Cursor::Grabbing);
                actions.borrow_mut().push(ViewAction::BeginDrag);
                Propagation::Stop
            }
            RoutedEvent::Click {
                button: PointerButton::Primary,
                ..
            } => Propagation::Stop,
            _ => Propagation::Continue,
        });

    HoverDragDom {
        handle,
        icon,
        visible: false,
        last_y: -1.0,
    }
}

const fn width_tier_format_mask(tier: WidthTier) -> u8 {
    let mut mask = FORMAT_COL_PRICE_PCT;
    if tier.shows_column(WatchColumn::Change) {
        mask |= FORMAT_COL_CHANGE;
    }
    if tier.shows_column(WatchColumn::Volume) {
        mask |= FORMAT_COL_VOLUME;
    }
    if tier.shows_column(WatchColumn::Notional) {
        mask |= FORMAT_COL_NOTIONAL;
    }
    mask
}

fn mount_row_cell(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    col: WatchColumn,
    tier: WidthTier,
) -> NodeId {
    let cell = ui.mount_box(parent, row_col_layout(col, tier), VisualStyle::default());
    ui.window.set_pointer_transparent(cell, true);
    cell
}

pub fn logical_row_height(theme: &Theme) -> f32 {
    theme.chrome.row_height.value().max(26.0)
}

pub fn effective_row_height(window: &Window, theme: &Theme) -> f32 {
    let dpr = window.scale().value().max(1.0);
    scale_logical_length(logical_row_height(theme), dpr).max(1.0) / dpr
}

fn rects_close(a: LogicalRect, b: LogicalRect) -> bool {
    (a.origin.x.value() - b.origin.x.value()).abs() <= 0.25
        && (a.origin.y.value() - b.origin.y.value()).abs() <= 0.25
        && (a.size.width.value() - b.size.width.value()).abs() <= 0.25
        && (a.size.height.value() - b.size.height.value()).abs() <= 0.25
}

fn micro_text_style(theme: &Theme, color: Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Meta, color);
    ts.align = align;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

#[derive(Clone, Debug)]
pub struct HoverCardLabels {
    pub price: SmolStr,
    pub open: SmolStr,
    pub high: SmolStr,
    pub low: SmolStr,
    pub amplitude: SmolStr,
    pub range: SmolStr,
    pub volume: SmolStr,
    pub notional: SmolStr,
    pub mark_price: SmolStr,
    pub index_price: SmolStr,
    pub updated: SmolStr,
    pub status: SmolStr,
}

#[derive(Clone, Debug)]
pub struct HoverCardPayload {
    pub venue_icon: IconName,
    pub symbol: SmolStr,
    pub route_window: SmolStr,
    pub direction: PriceDirection,
    pub price_and_pct: SmolStr,
    pub open: SmolStr,
    pub high: SmolStr,
    pub low: SmolStr,
    pub amplitude: SmolStr,
    pub range_ratio: Option<f32>,
    pub volume: SmolStr,
    pub notional: SmolStr,
    pub mark_price: SmolStr,
    pub index_price: SmolStr,
    pub updated: SmolStr,
    pub status_text: SmolStr,
    pub status_is_error: bool,
    pub status_is_warn: bool,
}

fn hc_title_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::ControlLabel, color);
    ts.align = TextAlign::Start;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

fn hc_meta_style(theme: &Theme, color: Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Meta, color);
    ts.align = align;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

fn hc_value_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::NumericCompact, color);
    ts.align = TextAlign::End;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

fn hc_direction_color(theme: &Theme, dir: PriceDirection) -> Color {
    match dir {
        PriceDirection::Up => theme.palette.market_up,
        PriceDirection::Down => theme.palette.market_down,
        PriceDirection::Flat => theme.palette.text_primary,
    }
}

fn mount_hc_kv_row(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    label_text: SmolStr,
    value_text: SmolStr,
    lbl_ts: &TextStyle,
    val_ts: &TextStyle,
) -> (NodeId, NodeId) {
    let row = ui.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .height(px(16.0))
            .flex_shrink(0.0)
            .align_center()
            .justify_between()
            .gap(ui.theme.spacing.xs, px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );
    ui.window.set_pointer_transparent(row, true);
    ui.set_a11y_hidden(row, true);

    let label = ui.mount_text_styled(
        row,
        label_text,
        lbl_ts.clone(),
        LayoutStyle::default()
            .width(px(HOVER_CARD_LABEL_COL_W_PX))
            .flex_shrink(0.0)
            .overflow_hidden(),
    );
    ui.window.set_pointer_transparent(label, true);
    ui.set_a11y_hidden(label, true);

    let value = ui.mount_text_styled(
        row,
        value_text,
        val_ts.clone(),
        LayoutStyle::default()
            .flex_grow(1.0)
            .flex_basis(px(0.0))
            .min_width(px(0.0))
            .overflow_hidden(),
    );
    ui.window.set_pointer_transparent(value, true);
    ui.set_a11y_hidden(value, true);

    (label, value)
}

pub struct WatchlistHoverCard {
    handle: PersistentHoverCardHandle,
    venue_icon_node: NodeId,
    symbol_node: NodeId,
    route_node: NodeId,
    divider_node: NodeId,
    label_nodes: [NodeId; HOVER_CARD_KV_ROW_COUNT],
    value_nodes: [NodeId; 11],
    range_track: NodeId,
    range_fill_clip: NodeId,
    range_fill: NodeId,
    range_dot: NodeId,
    range_na: NodeId,
    last_icon: Option<IconName>,
    last_symbol: SmolStr,
    last_route: SmolStr,
    last_dir: Option<PriceDirection>,
    last_status_tone: u8,
    last_range: Option<f32>,
    last_labels: [SmolStr; HOVER_CARD_KV_ROW_COUNT],
    applied_labels: [SmolStr; HOVER_CARD_KV_ROW_COUNT],
    last_values: [SmolStr; 11],
}

impl WatchlistHoverCard {
    pub fn mount(ui: &mut UiContext<'_>) -> Self {
        let theme = ui.theme.clone();
        let sp = theme.spacing;
        let last_labels: [SmolStr; HOVER_CARD_KV_ROW_COUNT] =
            std::array::from_fn(|_| SmolStr::new_static(""));
        let lbl_ts = hc_meta_style(&theme, theme.palette.text_muted, TextAlign::Start);
        let prim_ts = hc_value_style(&theme, theme.palette.text_primary);
        let sec_ts = hc_value_style(&theme, theme.palette.text_secondary);
        let dir_col = hc_direction_color(&theme, PriceDirection::Flat);

        let mut venue_icon_out = None;
        let mut symbol_out = None;
        let mut route_out = None;
        let mut divider_out = None;
        let mut labels_out = None;
        let mut values_out = None;
        let mut range_track_out = None;
        let mut range_fill_clip_out = None;
        let mut range_fill_out = None;
        let mut range_dot_out = None;
        let mut range_na_out = None;

        let handle = HoverCard::new()
            .side(PopupSide::Left)
            .align(PopupAlign::Center)
            .offset(8.0)
            .margin(6.0)
            .width(px(HOVER_CARD_WIDTH_PX))
            .padding(LogicalEdges::xy(sp.sm, sp.sm))
            .mount_persistent(ui, |c, root| {
                let head = c.mount_box(
                    root,
                    LayoutStyle::default()
                        .row()
                        .width_percent(1.0)
                        .height(px(18.0))
                        .flex_shrink(0.0)
                        .align_center()
                        .gap(sp.xs, px(0.0))
                        .overflow_hidden(),
                    VisualStyle::default(),
                );
                c.window.set_pointer_transparent(head, true);
                c.set_a11y_hidden(head, true);

                let v_icon = Icon::new(IconName::BrandBinance)
                    .size(IconSize::Xs.px())
                    .color(theme.palette.text_secondary)
                    .mount(c, head);
                c.window.set_pointer_transparent(v_icon, true);
                c.set_a11y_hidden(v_icon, true);

                let sym = c.mount_text_styled(
                    head,
                    SmolStr::new_static(""),
                    hc_title_style(&theme, theme.palette.text_primary),
                    LayoutStyle::default()
                        .flex_grow(1.0)
                        .flex_basis(px(0.0))
                        .min_width(px(0.0))
                        .overflow_hidden(),
                );
                c.window.set_pointer_transparent(sym, true);
                c.set_a11y_hidden(sym, true);

                let route = c.mount_text_styled(
                    root,
                    SmolStr::new_static(""),
                    hc_meta_style(&theme, theme.palette.text_muted, TextAlign::Start),
                    LayoutStyle::default()
                        .width_percent(1.0)
                        .height(px(14.0))
                        .flex_shrink(0.0)
                        .overflow_hidden(),
                );
                c.window.set_pointer_transparent(route, true);
                c.set_a11y_hidden(route, true);

                let divider = c.mount_box(
                    root,
                    LayoutStyle::default()
                        .width_percent(1.0)
                        .height(px(1.0))
                        .flex_shrink(0.0),
                    VisualStyle::default().with_background(theme.palette.divider),
                );
                c.window.set_pointer_transparent(divider, true);
                c.set_a11y_hidden(divider, true);

                let empty = SmolStr::new_static("");
                let (l0, v0) =
                    mount_hc_kv_row(c, root, empty.clone(), empty.clone(), &lbl_ts, &prim_ts);
                let (l1, v1) =
                    mount_hc_kv_row(c, root, empty.clone(), empty.clone(), &lbl_ts, &sec_ts);
                let (l2, v2) =
                    mount_hc_kv_row(c, root, empty.clone(), empty.clone(), &lbl_ts, &sec_ts);
                let (l3, v3) =
                    mount_hc_kv_row(c, root, empty.clone(), empty.clone(), &lbl_ts, &sec_ts);
                let (l4, v4) =
                    mount_hc_kv_row(c, root, empty.clone(), empty.clone(), &lbl_ts, &sec_ts);

                let range_row = c.mount_box(
                    root,
                    LayoutStyle::default()
                        .row()
                        .width_percent(1.0)
                        .height(px(16.0))
                        .flex_shrink(0.0)
                        .align_center()
                        .justify_between()
                        .gap(sp.xs, px(0.0))
                        .overflow_hidden(),
                    VisualStyle::default(),
                );
                c.window.set_pointer_transparent(range_row, true);
                c.set_a11y_hidden(range_row, true);

                let l5 = c.mount_text_styled(
                    range_row,
                    empty.clone(),
                    lbl_ts.clone(),
                    LayoutStyle::default()
                        .width(px(HOVER_CARD_LABEL_COL_W_PX))
                        .flex_shrink(0.0)
                        .overflow_hidden(),
                );
                c.window.set_pointer_transparent(l5, true);
                c.set_a11y_hidden(l5, true);

                let range_box = c.mount_box(
                    range_row,
                    LayoutStyle::default()
                        .row()
                        .width(px(RANGE_TRACK_WIDTH_PX))
                        .height(px(12.0))
                        .flex_shrink(0.0)
                        .relative()
                        .align_center()
                        .justify_end()
                        .overflow_hidden(),
                    VisualStyle::default(),
                );
                c.window.set_pointer_transparent(range_box, true);
                c.set_a11y_hidden(range_box, true);

                let track_top = (12.0 - HOVER_CARD_RANGE_TRACK_H_PX) * 0.5;
                let range_track = c.mount_box(
                    range_box,
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(0.0), px(track_top))
                        .width(px(RANGE_TRACK_WIDTH_PX))
                        .height(px(HOVER_CARD_RANGE_TRACK_H_PX)),
                    VisualStyle::default()
                        .with_background(theme.palette.divider)
                        .with_radius(theme.radius.pill),
                );
                c.window.set_pointer_transparent(range_track, true);
                c.set_a11y_hidden(range_track, true);

                let range_fill_clip = c.mount_box(
                    range_box,
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(0.0), px(track_top))
                        .width(px(RANGE_TRACK_WIDTH_PX))
                        .height(px(HOVER_CARD_RANGE_TRACK_H_PX))
                        .clip(Clip::Rounded(CornerRadii::all(theme.radius.pill))),
                    VisualStyle::default(),
                );
                c.window.set_pointer_transparent(range_fill_clip, true);
                c.set_a11y_hidden(range_fill_clip, true);

                let range_fill = c.mount_box(
                    range_fill_clip,
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(0.0), px(0.0))
                        .width(px(RANGE_TRACK_WIDTH_PX))
                        .height(px(HOVER_CARD_RANGE_TRACK_H_PX)),
                    VisualStyle::default().with_background(dir_col),
                );
                c.window.set_pointer_transparent(range_fill, true);
                c.set_a11y_hidden(range_fill, true);

                let range_dot = c.mount_box(
                    range_box,
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(0.0), px((12.0 - HOVER_CARD_RANGE_DOT_PX) * 0.5))
                        .size(px(HOVER_CARD_RANGE_DOT_PX), px(HOVER_CARD_RANGE_DOT_PX)),
                    VisualStyle::default()
                        .with_background(theme.palette.text_primary)
                        .with_radius(theme.radius.pill),
                );
                c.window.set_pointer_transparent(range_dot, true);
                c.set_a11y_hidden(range_dot, true);

                let range_na = c.mount_text_styled(
                    range_box,
                    empty.clone(),
                    hc_value_style(&theme, theme.palette.text_muted),
                    LayoutStyle::default()
                        .width_percent(1.0)
                        .min_width(px(0.0))
                        .overflow_hidden(),
                );
                c.window.set_pointer_transparent(range_na, true);
                c.set_a11y_hidden(range_na, true);

                let (l6, v5) =
                    mount_hc_kv_row(c, root, empty.clone(), empty.clone(), &lbl_ts, &prim_ts);
                let (l7, v6) =
                    mount_hc_kv_row(c, root, empty.clone(), empty.clone(), &lbl_ts, &prim_ts);
                let (l8, v7) =
                    mount_hc_kv_row(c, root, empty.clone(), empty.clone(), &lbl_ts, &sec_ts);
                let (l9, v8) =
                    mount_hc_kv_row(c, root, empty.clone(), empty.clone(), &lbl_ts, &sec_ts);
                let (l10, v9) =
                    mount_hc_kv_row(c, root, empty.clone(), empty.clone(), &lbl_ts, &sec_ts);
                let (l11, v10) = mount_hc_kv_row(c, root, empty.clone(), empty, &lbl_ts, &sec_ts);

                venue_icon_out = Some(v_icon);
                symbol_out = Some(sym);
                route_out = Some(route);
                divider_out = Some(divider);
                labels_out = Some([l0, l1, l2, l3, l4, l5, l6, l7, l8, l9, l10, l11]);
                values_out = Some([v0, v1, v2, v3, v4, v5, v6, v7, v8, v9, v10]);
                range_track_out = Some(range_track);
                range_fill_clip_out = Some(range_fill_clip);
                range_fill_out = Some(range_fill);
                range_dot_out = Some(range_dot);
                range_na_out = Some(range_na);
            });

        Self {
            handle,
            venue_icon_node: venue_icon_out.expect("venue icon"),
            symbol_node: symbol_out.expect("symbol"),
            route_node: route_out.expect("route"),
            divider_node: divider_out.expect("divider"),
            label_nodes: labels_out.expect("labels"),
            value_nodes: values_out.expect("values"),
            range_track: range_track_out.expect("range track"),
            range_fill_clip: range_fill_clip_out.expect("range fill clip"),
            range_fill: range_fill_out.expect("range fill"),
            range_dot: range_dot_out.expect("range dot"),
            range_na: range_na_out.expect("range na"),
            last_icon: None,
            last_symbol: SmolStr::new_static(""),
            last_route: SmolStr::new_static(""),
            last_dir: None,
            last_status_tone: 0,
            last_range: None,
            last_labels: last_labels.clone(),
            applied_labels: last_labels,
            last_values: std::array::from_fn(|_| SmolStr::new_static("")),
        }
    }

    pub const fn root(&self) -> Option<NodeId> {
        if self.handle.is_visible() {
            Some(self.handle.root())
        } else {
            None
        }
    }

    pub const fn is_visible(&self) -> bool {
        self.handle.is_visible()
    }

    pub const fn label_nodes(&self) -> Option<&[NodeId; HOVER_CARD_KV_ROW_COUNT]> {
        if self.handle.is_visible() {
            Some(&self.label_nodes)
        } else {
            None
        }
    }

    pub const fn value_nodes(&self) -> Option<&[NodeId; 11]> {
        if self.handle.is_visible() {
            Some(&self.value_nodes)
        } else {
            None
        }
    }

    pub const fn range_track_node(&self) -> Option<NodeId> {
        if self.handle.is_visible() {
            Some(self.range_track)
        } else {
            None
        }
    }

    pub const fn range_fill_clip_node(&self) -> Option<NodeId> {
        if self.handle.is_visible() {
            Some(self.range_fill_clip)
        } else {
            None
        }
    }

    pub const fn range_fill_node(&self) -> Option<NodeId> {
        if self.handle.is_visible() {
            Some(self.range_fill)
        } else {
            None
        }
    }

    pub const fn range_dot_node(&self) -> Option<NodeId> {
        if self.handle.is_visible() {
            Some(self.range_dot)
        } else {
            None
        }
    }

    pub fn update_labels(&mut self, window: &mut Window, theme: &Theme, labels: HoverCardLabels) {
        let next = [
            labels.price,
            labels.open,
            labels.high,
            labels.low,
            labels.amplitude,
            labels.range,
            labels.volume,
            labels.notional,
            labels.mark_price,
            labels.index_price,
            labels.updated,
            labels.status,
        ];
        let lbl_ts = hc_meta_style(theme, theme.palette.text_muted, TextAlign::Start);
        let visible = self.handle.is_visible() && window.is_alive(self.handle.root());
        for (idx, text) in next.into_iter().enumerate() {
            if self.last_labels[idx] != text {
                self.last_labels[idx] = text.clone();
            }
            if visible && self.applied_labels[idx] != text {
                self.applied_labels[idx] = text.clone();
                window.set_text_content_paint_only(
                    self.label_nodes[idx],
                    TextContent::styled(text, lbl_ts.clone()),
                );
            }
        }
    }

    pub fn apply_theme(&mut self, window: &mut Window, theme: &Theme) {
        if !window.is_alive(self.handle.root()) {
            return;
        }
        self.handle.apply_theme(window, theme);
        let _ = window.set_visual_style(
            self.divider_node,
            VisualStyle::default().with_background(theme.palette.divider),
        );
        let _ = window.set_visual_style(
            self.range_track,
            VisualStyle::default()
                .with_background(theme.palette.divider)
                .with_radius(theme.radius.pill),
        );
        let _ = window.set_visual_style(
            self.range_dot,
            VisualStyle::default()
                .with_background(theme.palette.text_primary)
                .with_radius(theme.radius.pill),
        );
        if let Some(icon) = self.last_icon {
            Icon::new(icon)
                .size(IconSize::Xs.px())
                .color(theme.palette.text_secondary)
                .update_node(window, self.venue_icon_node, theme.palette.text_secondary);
        }
        window.set_text_content_paint_only(
            self.symbol_node,
            TextContent::styled(
                self.last_symbol.clone(),
                hc_title_style(theme, theme.palette.text_primary),
            ),
        );
        window.set_text_content_paint_only(
            self.route_node,
            TextContent::styled(
                self.last_route.clone(),
                hc_meta_style(theme, theme.palette.text_muted, TextAlign::Start),
            ),
        );
        let lbl_ts = hc_meta_style(theme, theme.palette.text_muted, TextAlign::Start);
        for (idx, node) in self.label_nodes.into_iter().enumerate() {
            if self.handle.is_visible() {
                self.applied_labels[idx] = self.last_labels[idx].clone();
                window.set_text_content_paint_only(
                    node,
                    TextContent::styled(self.last_labels[idx].clone(), lbl_ts.clone()),
                );
            } else {
                self.applied_labels[idx] = SmolStr::new_static("");
                window.set_text_paint_only(node, "");
            }
        }
        self.last_dir = None;
        self.last_status_tone = u8::MAX;
        self.last_range = None;
        for v in &mut self.last_values {
            *v = SmolStr::new_static("");
        }
    }

    pub fn show(&mut self, ui: &mut UiContext<'_>, anchor: NodeId, payload: HoverCardPayload) {
        let theme = ui.theme.clone();
        let lbl_ts = hc_meta_style(&theme, theme.palette.text_muted, TextAlign::Start);
        for (idx, node) in self.label_nodes.into_iter().enumerate() {
            if self.applied_labels[idx] != self.last_labels[idx] {
                self.applied_labels[idx] = self.last_labels[idx].clone();
                ui.window.set_text_content_paint_only(
                    node,
                    TextContent::styled(self.last_labels[idx].clone(), lbl_ts.clone()),
                );
            }
        }
        let dir_col = hc_direction_color(&theme, payload.direction);
        let status_tone = if payload.status_is_error {
            2
        } else if payload.status_is_warn {
            1
        } else {
            0
        };
        let status_col = match status_tone {
            2 => theme.palette.danger,
            1 => theme.palette.warning,
            _ => theme.palette.success,
        };

        if self.last_icon != Some(payload.venue_icon) {
            self.last_icon = Some(payload.venue_icon);
            Icon::new(payload.venue_icon)
                .size(IconSize::Xs.px())
                .color(theme.palette.text_secondary)
                .update_node(
                    ui.window,
                    self.venue_icon_node,
                    theme.palette.text_secondary,
                );
        }
        if self.last_symbol != payload.symbol {
            self.last_symbol = payload.symbol.clone();
            ui.window.set_text_content_paint_only(
                self.symbol_node,
                TextContent::styled(
                    payload.symbol,
                    hc_title_style(&theme, theme.palette.text_primary),
                ),
            );
        }
        if self.last_route != payload.route_window {
            self.last_route = payload.route_window.clone();
            ui.window.set_text_content_paint_only(
                self.route_node,
                TextContent::styled(
                    payload.route_window,
                    hc_meta_style(&theme, theme.palette.text_muted, TextAlign::Start),
                ),
            );
        }
        let dir_changed = self.last_dir != Some(payload.direction);
        if dir_changed {
            self.last_dir = Some(payload.direction);
            let _ = ui.window.set_visual_style(
                self.range_fill,
                VisualStyle::default().with_background(dir_col),
            );
        }
        if dir_changed || self.last_values[0] != payload.price_and_pct {
            self.last_values[0] = payload.price_and_pct.clone();
            ui.window.set_text_content_paint_only(
                self.value_nodes[0],
                TextContent::styled(payload.price_and_pct, hc_value_style(&theme, dir_col)),
            );
        }
        let prim_ts = hc_value_style(&theme, theme.palette.text_primary);
        let sec_ts = hc_value_style(&theme, theme.palette.text_secondary);
        let middle = [
            (1, payload.open, &sec_ts),
            (2, payload.high, &sec_ts),
            (3, payload.low, &sec_ts),
            (4, payload.amplitude, &sec_ts),
            (5, payload.volume, &prim_ts),
            (6, payload.notional, &prim_ts),
            (7, payload.mark_price, &sec_ts),
            (8, payload.index_price, &sec_ts),
            (9, payload.updated, &sec_ts),
        ];
        for (idx, text, ts) in middle {
            if self.last_values[idx] != text {
                self.last_values[idx] = text.clone();
                ui.window.set_text_content_paint_only(
                    self.value_nodes[idx],
                    TextContent::styled(text, ts.clone()),
                );
            }
        }
        if self.last_status_tone != status_tone || self.last_values[10] != payload.status_text {
            self.last_status_tone = status_tone;
            self.last_values[10] = payload.status_text.clone();
            ui.window.set_text_content_paint_only(
                self.value_nodes[10],
                TextContent::styled(payload.status_text, hc_value_style(&theme, status_col)),
            );
        }
        let range_changed = match (self.last_range, payload.range_ratio) {
            (Some(a), Some(b)) => (a - b).abs() > 0.002,
            (None, None) => false,
            _ => true,
        };
        if range_changed || dir_changed {
            self.last_range = payload.range_ratio;
            self.apply_range_visuals(ui.window, &theme, payload.range_ratio);
        }

        self.handle.show_anchored(ui.window, anchor, &theme);
    }

    fn apply_range_visuals(&self, window: &mut Window, theme: &Theme, range_ratio: Option<f32>) {
        if let Some(ratio) = range_ratio {
            let r = clamp_f32(ratio, 0.0, 1.0);
            let fill_w = clamp_f32(RANGE_TRACK_WIDTH_PX * r, 2.0, RANGE_TRACK_WIDTH_PX);
            let fill_tx = fill_w - RANGE_TRACK_WIDTH_PX;
            let dot_x = clamp_f32(
                (RANGE_TRACK_WIDTH_PX - HOVER_CARD_RANGE_DOT_PX) * r,
                0.0,
                RANGE_TRACK_WIDTH_PX - HOVER_CARD_RANGE_DOT_PX,
            );
            window.set_motion_scalar(self.range_track, PropertyKind::Opacity, 1.0);
            window.set_motion_scalar(self.range_fill, PropertyKind::Opacity, 1.0);
            window.set_motion_scalar(self.range_fill, PropertyKind::TranslateX, fill_tx);
            window.set_motion_scalar(self.range_dot, PropertyKind::TranslateX, dot_x);
            window.set_motion_scalar(self.range_dot, PropertyKind::Opacity, 1.0);
            window.set_text_paint_only(self.range_na, "");
        } else {
            window.set_motion_scalar(self.range_track, PropertyKind::Opacity, 0.0);
            window.set_motion_scalar(self.range_fill, PropertyKind::Opacity, 0.0);
            window.set_motion_scalar(self.range_dot, PropertyKind::Opacity, 0.0);
            window.set_text_content_paint_only(
                self.range_na,
                TextContent::styled(
                    SmolStr::new_static("--"),
                    hc_value_style(theme, theme.palette.text_muted),
                ),
            );
        }
    }

    pub fn hide(&mut self, window: &mut Window, theme: &Theme) {
        self.handle.hide(window, theme);
    }

    pub fn unmount(&mut self, window: &mut Window) {
        self.handle.unmount(window);
    }
}

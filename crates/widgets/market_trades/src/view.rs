use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::Rc,
    sync::Arc,
};

use data_core::{decimal::Decimal, time::UnixMillis};
use i18n::t;
use market_model::market::TradeSide;
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    animation::{PropertyKind, SpringConfig, TransitionCurve},
    app::Window,
    color::Color,
    context::UiContext,
    controls::{
        button::{
            Button, ButtonHandle, ButtonTone, SegmentedControl, SegmentedControlHandle,
            SegmentedOption,
        },
        floating_notice::{FloatingNotice, FloatingNoticeAnchor, FloatingNoticeHandle},
        icon::IconName,
        overlay::{HoverCard, PersistentHoverCardHandle},
        pane::{PaneFooter, PaneToolbar},
        row_fill::{RowFill, RowFillAnchor, RowFillHandle},
        row_flash::{RowFlashHandle, RowFlashSpec},
        select::{Select, SelectOption},
        text::{RetainedText, RetainedTextHandle, RetainedTextMode},
        virtual_list::{
            HoverOverlay, RowBindMeta, RowExtent, RowSlot, RowSlotHost, StackDirection,
            VirtualList, VirtualListConfig, VirtualListHandle,
        },
    },
    interaction::{PopupAlign, PopupSide},
    math::{
        LogicalEdges, LogicalPoint, LogicalRect, clamp_f32, px, scale_logical_length,
        snap_hairline_px,
    },
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextContent, TextOverflow, TextStyle, TextWrap},
    theme::{ControlSize, TextRole, Theme},
    tree::{FocusPolicy, NodeId},
};
use widget::{
    market_glyph::{MarketModeGlyph, MarketModeGlyphHandle, MarketModeGlyphKind},
    services::LanguageState,
};

use crate::{
    config::{MarketTradesDisplayMode, MarketTradesTabConfig, MinNotionalFilter},
    engine::{
        DisplayRow, ListingDisplayMeta, ListingPrecision, QuantityUnitLabel, ScaleMetrics,
        StreamLane, format_ratio_percent, format_trade_amount, format_trade_price,
        format_trade_time_ms, format_trade_time_sec,
    },
    flash::{FlashCandidate, FlashReconcileFlags, SlotFlashAction, TradeFlashTracker},
};

pub const TOP_TOOLBAR_HEIGHT_PX: f32 = 32.0;
pub const HEADER_HEIGHT_PX: f32 = 24.0;
pub const PRESSURE_BAR_HEIGHT_PX: f32 = 32.0;
pub const SPLIT_TIME_BREAKPOINT_PX: f32 = 420.0;

thread_local! {
    static SPLIT_MOUNT_SHOW_TIME: Cell<bool> = const { Cell::new(false) };
}
const FIXED_BODY_CHROME_PX: f32 =
    TOP_TOOLBAR_HEIGHT_PX + 1.0 + HEADER_HEIGHT_PX + 1.0 + 1.0 + PRESSURE_BAR_HEIGHT_PX;
const BANNER_ALLOWANCE_PX: f32 = 44.0;
const WHALE_ACCENT_WIDTH_PX: f32 = 2.0;
const NORMAL_VOL_OPACITY_SCALE: f32 = 0.57;
const HOVER_CARD_WIDTH_PX: f32 = 236.0;
const PRESSURE_BAR_HEIGHT_INNER_PX: f32 = 6.0;
const PRESSURE_GAP_PX: f32 = 1.5;
const PRESSURE_LABEL_WIDTH_PX: f32 = 44.0;
const PRESSURE_SPRING_STIFFNESS: f64 = 300.0;

fn pixel_spring(stiffness: f64) -> TransitionCurve {
    let mut cfg = SpringConfig::critical(stiffness, 1.0);
    cfg.rest_displacement = 0.35;
    cfg.rest_velocity = 4.0;
    TransitionCurve::Spring(cfg)
}

#[derive(Clone, Copy, Debug)]
pub struct SyncLaneParams {
    pub lane: StreamLane,
    pub scroll_offset: usize,
    pub scroll_y_override: Option<f32>,
    pub missed_live_count: usize,
    pub precision: Option<ListingPrecision>,
    pub tz_offset: UtcOffset,
    pub scale: ScaleMetrics,
    pub allow_flash: bool,
    pub force_styles: bool,
}

#[derive(Clone, Copy, Debug)]
pub enum ViewAction {
    SelectDisplayMode(MarketTradesDisplayMode),
    ToggleAggregate,
    SelectMinNotional(usize),
    SetScrollPx(StreamLane, f32),
    JumpToLatest(StreamLane),
    HoverRow(StreamLane, Option<(usize, u64, LogicalPoint)>),
    HoverMove(StreamLane, LogicalPoint),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HoverTarget {
    pub lane: StreamLane,
    pub index: usize,
    pub visible_slot: usize,
    pub row_key: u64,
}

struct TradeRowContext<'a> {
    theme: &'a Theme,
    precision: Option<ListingPrecision>,
    tz_offset: UtcOffset,
    scale: ScaleMetrics,
    show_time: bool,
    force_styles: bool,
    bar_inset: f32,
    range_start: usize,
    flash_actions: &'a [SlotFlashAction],
}

struct TradeRowSlot<const SPLIT: bool> {
    volume_fill: RowFillHandle,
    whale_accent: RowFillHandle,
    flash: RowFlashHandle,
    row_node: NodeId,
    price: RetainedTextHandle,
    amount: RetainedTextHandle,
    time: RetainedTextHandle,
    last_price: Option<Decimal>,
    last_qty: Option<Decimal>,
    last_side: Option<TradeSide>,
    last_ts: Option<UnixMillis>,
    last_price_places: Option<u32>,
    last_qty_places: Option<u32>,
    last_tz_secs: i32,
    last_bar_side: Option<TradeSide>,
    last_bar_whale: bool,
    whale_visible: bool,
    flash_active: bool,
    last_a11y_index: Option<usize>,
    time_shown: bool,
}

impl<const SPLIT: bool> RowSlot for TradeRowSlot<SPLIT> {
    type Item<'a> = DisplayRow;
    type Context<'a> = TradeRowContext<'a>;

    fn mount_slot(ctx: &mut UiContext<'_>, host: RowSlotHost) -> Self {
        let side_col = ctx.theme.market_color(true);
        let bar_inset = row_inset_logical(ctx.window);

        let volume_fill = RowFill::new(side_col.with_opacity(NORMAL_VOL_OPACITY_SCALE))
            .anchor(RowFillAnchor::Trailing)
            .inset_y(px(bar_inset))
            .min_width(2.0)
            .gradient(true)
            .gradient_opacities(Some((0.07, 0.28)))
            .mount(ctx, host.backdrop_slot.fill_host);

        let whale_accent = RowFill::new(side_col)
            .anchor(RowFillAnchor::Leading)
            .inset_y(px(bar_inset))
            .min_width(WHALE_ACCENT_WIDTH_PX)
            .mount(ctx, host.backdrop_slot.fill_host);
        ctx.window
            .set_motion_scalar(whale_accent.node(), PropertyKind::Opacity, 0.0);

        let flash = RowFlashHandle::mount_overlay(ctx, host.backdrop_slot.flash_host, side_col);

        ctx.set_a11y(
            host.row_node,
            accesskit::Role::Row,
            SmolStr::new_static(""),
            None,
        );

        let pad_x = if SPLIT { 6.0 } else { 8.0 };
        let content_box = ctx.mount_box(
            host.row_node,
            LayoutStyle::default()
                .row()
                .fill()
                .padding(LogicalEdges::xy(px(pad_x), px(0.0)))
                .align_center()
                .gap(px(4.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(content_box, true);
        ctx.set_a11y_hidden(content_box, true);

        let initial_show_time = if SPLIT {
            SPLIT_MOUNT_SHOW_TIME.with(Cell::get)
        } else {
            true
        };

        let (price_lay, amount_lay, time_lay) = if SPLIT {
            (
                split_price_col_layout(),
                split_amount_col_layout(),
                split_time_col_layout(initial_show_time),
            )
        } else {
            (
                single_price_col_layout(),
                single_amount_col_layout(),
                single_time_col_layout(),
            )
        };

        let price = RetainedText::new(RetainedTextMode::FixedBox, TextRole::Numeric, side_col)
            .align(TextAlign::Start)
            .tabular(true)
            .wrap(TextWrap::NoWrap)
            .overflow(TextOverflow::Clip)
            .pointer_transparent(true)
            .a11y_hidden(true)
            .layout(price_lay)
            .mount(ctx, content_box, " ");

        let amount = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::Numeric,
            ctx.theme.palette.text_primary,
        )
        .align(TextAlign::End)
        .tabular(true)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Clip)
        .pointer_transparent(true)
        .a11y_hidden(true)
        .layout(amount_lay)
        .mount(ctx, content_box, " ");

        let time = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::Numeric,
            ctx.theme.palette.text_secondary,
        )
        .align(TextAlign::End)
        .tabular(true)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Clip)
        .pointer_transparent(true)
        .a11y_hidden(true)
        .layout(time_lay)
        .mount(ctx, content_box, " ");

        Self {
            volume_fill,
            whale_accent,
            flash,
            row_node: host.row_node,
            price,
            amount,
            time,
            last_price: None,
            last_qty: None,
            last_side: None,
            last_ts: None,
            last_price_places: None,
            last_qty_places: None,
            last_tz_secs: i32::MIN,
            last_bar_side: None,
            last_bar_whale: false,
            whale_visible: false,
            flash_active: false,
            last_a11y_index: None,
            time_shown: initial_show_time,
        }
    }

    fn bind_slot(
        &mut self,
        ctx: &mut UiContext<'_>,
        meta: &RowBindMeta,
        row: Self::Item<'_>,
        user: &mut Self::Context<'_>,
    ) {
        if SPLIT && self.time_shown != user.show_time {
            let _ = ctx
                .window
                .set_layout_style(self.time.node(), split_time_col_layout(user.show_time));
            self.time_shown = user.show_time;
            self.last_ts = None;
        }

        let is_buy = row.side == TradeSide::Buy;
        let side_col = user.theme.market_color(is_buy);
        let is_whale = user.scale.is_whale(row.qty_f64);
        let volume_ratio = user.scale.volume_ratio(row.qty_f64);
        let price_places = user.precision.map(|p| p.price_decimals);
        let qty_places = user.precision.map(|p| p.qty_decimals);
        let tz_secs = user.tz_offset.whole_seconds();
        let show_time = !SPLIT || self.time_shown;

        let side_dirty = user.force_styles || self.last_side != Some(row.side);
        let price_dirty = user.force_styles
            || self.last_price != Some(row.price)
            || self.last_price_places != price_places;
        let amount_dirty = user.force_styles
            || self.last_qty != Some(row.quantity)
            || self.last_qty_places != qty_places;
        let time_dirty = show_time
            && (user.force_styles
                || self.last_ts != Some(row.timestamp)
                || self.last_tz_secs != tz_secs);

        if side_dirty {
            let _ = self.price.set_color(ctx.window, side_col);
        }
        if price_dirty {
            let text = format_trade_price(row.price, user.precision);
            let _ = self.price.set_text(ctx.window, text.as_str());
            self.last_price = Some(row.price);
            self.last_price_places = price_places;
        }
        if amount_dirty {
            let text = format_trade_amount(row.quantity, user.precision);
            let _ = self.amount.set_dimmed_decimal(
                ctx.window,
                text.as_str(),
                user.theme.palette.text_primary,
                user.theme.palette.text_dim,
            );
            self.last_qty = Some(row.quantity);
            self.last_qty_places = qty_places;
        }
        if time_dirty {
            let text = if SPLIT {
                format_trade_time_sec(row.timestamp, user.tz_offset)
            } else {
                format_trade_time_ms(row.timestamp, user.tz_offset)
            };
            let _ = self.time.set_text(ctx.window, text.as_str());
            self.last_ts = Some(row.timestamp);
            self.last_tz_secs = tz_secs;
        }

        if !meta.slot_reused || self.last_a11y_index != Some(meta.row_index) {
            ctx.window
                .set_a11y_label(self.row_node, format_smolstr!("row {}", meta.row_index));
            self.last_a11y_index = Some(meta.row_index);
        }

        self.last_side = Some(row.side);

        let rw = meta.row_rect[2];
        let rh = meta.row_rect[3];
        if rw.is_finite() && rw > 1.0 && rh.is_finite() && rh > 1.0 {
            if user.force_styles
                || self.last_bar_side != Some(row.side)
                || self.last_bar_whale != is_whale
            {
                let vol_col = if is_whale {
                    side_col
                } else {
                    side_col.with_opacity(NORMAL_VOL_OPACITY_SCALE)
                };
                self.volume_fill.set_color(ctx.window, vol_col);
                self.last_bar_side = Some(row.side);
                self.last_bar_whale = is_whale;
            }

            self.volume_fill.set_inset_y(user.bar_inset);
            let clamped_ratio = if volume_ratio.is_finite() && volume_ratio > 0.002 {
                clamp_f32(volume_ratio, 0.0, 1.0)
            } else {
                0.0
            };
            if clamped_ratio > 0.002 {
                self.volume_fill
                    .sync_geometry(ctx.window, meta.row_rect, clamped_ratio, false);
            } else {
                self.volume_fill.hide(ctx.window);
            }

            if is_whale {
                self.whale_accent.set_color(ctx.window, side_col);
                self.whale_accent.set_inset_y(user.bar_inset);
                let accent_ratio = clamp_f32(WHALE_ACCENT_WIDTH_PX / rw, 0.0011, 1.0);
                self.whale_accent
                    .sync_geometry(ctx.window, meta.row_rect, accent_ratio, false);
                if !self.whale_visible {
                    ctx.window.set_motion_scalar(
                        self.whale_accent.node(),
                        PropertyKind::Opacity,
                        1.0,
                    );
                    self.whale_visible = true;
                }
            } else {
                self.whale_accent.hide(ctx.window);
                if self.whale_visible {
                    ctx.window.set_motion_scalar(
                        self.whale_accent.node(),
                        PropertyKind::Opacity,
                        0.0,
                    );
                    self.whale_visible = false;
                }
            }

            let flash_idx = meta.row_index.saturating_sub(user.range_start);
            let action = user
                .flash_actions
                .get(flash_idx)
                .copied()
                .unwrap_or(SlotFlashAction::EnsureOff);
            match action {
                SlotFlashAction::TriggerFresh {
                    is_buy: flash_buy,
                    peak_opacity,
                    duration_s,
                } => {
                    let col = user.theme.market_color(flash_buy);
                    self.flash.trigger(
                        ctx.window,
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
                    is_buy: flash_buy,
                    from_opacity,
                    remaining_s,
                } => {
                    if from_opacity > 0.004 && remaining_s > 0.01 {
                        let col = user.theme.market_color(flash_buy);
                        self.flash.trigger(
                            ctx.window,
                            Some(col),
                            RowFlashSpec {
                                peak_opacity: from_opacity,
                                rest_opacity: 0.0,
                                duration_s: remaining_s,
                            },
                        );
                        self.flash_active = true;
                    } else if self.flash_active {
                        self.flash.reset(ctx.window, 0.0);
                        self.flash_active = false;
                    }
                }
                SlotFlashAction::EnsureOff => {
                    if self.flash_active {
                        self.flash.reset(ctx.window, 0.0);
                        self.flash_active = false;
                    }
                }
            }
        } else {
            self.volume_fill.hide(ctx.window);
            self.whale_accent.hide(ctx.window);
            if self.whale_visible {
                ctx.window
                    .set_motion_scalar(self.whale_accent.node(), PropertyKind::Opacity, 0.0);
                self.whale_visible = false;
            }
            if self.flash_active {
                self.flash.reset(ctx.window, 0.0);
                self.flash_active = false;
            }
        }
    }

    fn deactivate_slot(&mut self, window: &mut Window) {
        self.volume_fill.hide(window);
        self.whale_accent.hide(window);
        if self.whale_visible {
            window.set_motion_scalar(self.whale_accent.node(), PropertyKind::Opacity, 0.0);
            self.whale_visible = false;
        }
        if self.flash_active {
            self.flash.reset(window, 0.0);
            self.flash_active = false;
        }
        self.last_price = None;
        self.last_qty = None;
        self.last_side = None;
        self.last_ts = None;
        self.last_bar_side = None;
        self.last_a11y_index = None;
    }

    fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        let is_buy = self.last_side != Some(TradeSide::Sell);
        let side_col = theme.market_color(is_buy);
        self.price.sync_theme(window, theme, side_col);
        self.amount
            .sync_theme(window, theme, theme.palette.text_primary);
        if !SPLIT || self.time_shown {
            self.time
                .sync_theme(window, theme, theme.palette.text_secondary);
        }
        self.last_bar_side = None;
        self.last_side = None;
    }
}

struct TradeLane<const SPLIT: bool> {
    lane: StreamLane,
    slot: NodeId,
    list: VirtualListHandle<u64, TradeRowSlot<SPLIT>>,
    jump_pill: FloatingNoticeHandle,
    last_rect: LogicalRect,
    last_logical_row_h: f32,
    last_eff_row_h: f32,
    shown: bool,
    keys_scratch: Vec<u64>,
    prev_keys_scratch: Vec<Option<u64>>,
    visible_scratch: Vec<DisplayRow>,
    flash_scratch: Vec<SlotFlashAction>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ToolbarSignature {
    disabled: bool,
    min_notional: MinNotionalFilter,
    locale: i18n::locale::Locale,
}

pub struct MarketTradesView {
    body_root: NodeId,
    top_toolbar: NodeId,
    agg_button: ButtonHandle,
    filter_slot: NodeId,
    single_header_row: NodeId,
    single_header_price: NodeId,
    single_header_amount: NodeId,
    single_header_time: NodeId,
    split_header_row: NodeId,
    split_header_divider: NodeId,
    split_buy_header_price: NodeId,
    split_buy_header_amount: NodeId,
    split_buy_header_time: NodeId,
    split_sell_header_price: NodeId,
    split_sell_header_amount: NodeId,
    split_sell_header_time: NodeId,
    header_divider: NodeId,
    primary: TradeLane<false>,
    split_container: NodeId,
    split_buy: TradeLane<true>,
    split_divider: NodeId,
    split_sell: TradeLane<true>,
    pressure_bar: NodeId,
    buy_pct_node: NodeId,
    pressure_track: NodeId,
    pressure_buy_bar: NodeId,
    pressure_sell_bar: NodeId,
    sell_pct_node: NodeId,
    mode_seg_slot: NodeId,
    mode_seg: SegmentedControlHandle,
    mode_glyphs: [MarketModeGlyphHandle; 4],
    active_mode: MarketTradesDisplayMode,
    aggregate_active: bool,
    split_show_time: bool,
    last_single_headers: (SmolStr, SmolStr, SmolStr),
    last_split_headers: (SmolStr, SmolStr, SmolStr, SmolStr, SmolStr, SmolStr),
    last_agg_text: SmolStr,
    last_buy_pct_text: SmolStr,
    last_sell_pct_text: SmolStr,
    last_ratio_tenths: Option<(i32, i32)>,
    last_pressure_rect: LogicalRect,
    pressure_initialized: bool,
    pressure_buy_w: f32,
    pressure_sell_x: f32,
    pressure_sell_w: f32,
    last_toolbar_sig: Option<ToolbarSignature>,
    actions: Rc<RefCell<Vec<ViewAction>>>,
}

impl MarketTradesView {
    pub fn mount(body_slot: NodeId, ui: &mut UiContext<'_>, lang: &LanguageState) -> Self {
        let divider_color = ui.theme.palette.divider;
        let sp = ui.theme.spacing;
        let actions = Rc::new(RefCell::new(Vec::with_capacity(16)));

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
            lang.text("widget.market_trades.table"),
            None,
        );

        let (_, top_toolbar) = PaneToolbar::new()
            .justify_between(true)
            .mount(ui, body_root);

        let mode_seg_slot = ui.mount_box(
            top_toolbar,
            LayoutStyle::default().row().align_center().flex_shrink(0.0),
            VisualStyle::default(),
        );
        let (mode_seg, mode_glyphs) = mount_mode_segmented(
            ui,
            mode_seg_slot,
            lang,
            MarketTradesDisplayMode::Unified,
            Rc::clone(&actions),
        );

        let top_right = ui.mount_box(
            top_toolbar,
            LayoutStyle::default()
                .row()
                .align_center()
                .flex_shrink(0.0)
                .gap(sp.xs, px(0.0)),
            VisualStyle::default(),
        );

        let agg_text = lang.text("widget.market_trades.aggregate_short");
        let agg_tip = lang.text("widget.market_trades.aggregate_tooltip");
        let act_agg = Rc::clone(&actions);
        let agg_button = Button::new(agg_text.clone())
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .padding_x_px(6.0)
            .active(false)
            .tooltip(agg_tip.clone())
            .mount_with(ui, top_right, move || {
                act_agg.borrow_mut().push(ViewAction::ToggleAggregate);
            });
        ui.set_a11y(
            agg_button.root(),
            accesskit::Role::Switch,
            agg_tip,
            Some(agg_text.clone()),
        );
        ui.set_a11y_toggled(agg_button.root(), Some(accesskit::Toggled::False));

        let filter_slot = ui.mount_box(
            top_right,
            LayoutStyle::default().row().align_center().flex_shrink(0.0),
            VisualStyle::default(),
        );

        let muted = ui.theme.palette.text_muted;
        let single_header_row = ui.mount_box(
            body_root,
            single_header_row_layout(true),
            VisualStyle::default(),
        );
        let single_header_price = ui.mount_text_styled(
            single_header_row,
            lang.text("common.price"),
            header_text_style(&ui.theme, muted, TextAlign::Start),
            single_price_col_layout(),
        );
        ui.set_a11y(
            single_header_price,
            accesskit::Role::ColumnHeader,
            lang.text("common.price"),
            None,
        );
        let single_header_amount = ui.mount_text_styled(
            single_header_row,
            lang.text("common.amount"),
            header_text_style(&ui.theme, muted, TextAlign::End),
            single_amount_col_layout(),
        );
        ui.set_a11y(
            single_header_amount,
            accesskit::Role::ColumnHeader,
            lang.text("common.amount"),
            None,
        );
        let single_header_time = ui.mount_text_styled(
            single_header_row,
            lang.text("common.time"),
            header_text_style(&ui.theme, muted, TextAlign::End),
            single_time_col_layout(),
        );
        ui.set_a11y(
            single_header_time,
            accesskit::Role::ColumnHeader,
            lang.text("common.time"),
            None,
        );

        let split_header_row = ui.mount_box(
            body_root,
            split_header_row_layout(false),
            VisualStyle::default(),
        );
        let split_buy_hdr = ui.mount_box(
            split_header_row,
            split_side_header_layout(),
            VisualStyle::default(),
        );
        let split_buy_header_price = ui.mount_text_styled(
            split_buy_hdr,
            lang.text("common.price"),
            header_text_style(&ui.theme, ui.theme.market_color(true), TextAlign::Start),
            split_price_col_layout(),
        );
        ui.set_a11y(
            split_buy_header_price,
            accesskit::Role::ColumnHeader,
            lang.text("widget.market_trades.buys_stream"),
            None,
        );
        let split_buy_header_amount = ui.mount_text_styled(
            split_buy_hdr,
            lang.text("common.amount"),
            header_text_style(&ui.theme, muted, TextAlign::End),
            split_amount_col_layout(),
        );
        ui.set_a11y(
            split_buy_header_amount,
            accesskit::Role::ColumnHeader,
            lang.text("common.amount"),
            None,
        );
        let split_buy_header_time = ui.mount_text_styled(
            split_buy_hdr,
            lang.text("common.time"),
            header_text_style(&ui.theme, muted, TextAlign::End),
            split_time_col_layout(false),
        );
        ui.set_a11y(
            split_buy_header_time,
            accesskit::Role::ColumnHeader,
            lang.text("common.time"),
            None,
        );

        let split_header_divider = ui.mount_box(
            split_header_row,
            LayoutStyle::default()
                .width(px(1.0))
                .height_percent(1.0)
                .flex_shrink(0.0),
            VisualStyle::default().with_background(divider_color),
        );

        let split_sell_hdr = ui.mount_box(
            split_header_row,
            split_side_header_layout(),
            VisualStyle::default(),
        );
        let split_sell_header_price = ui.mount_text_styled(
            split_sell_hdr,
            lang.text("common.price"),
            header_text_style(&ui.theme, ui.theme.market_color(false), TextAlign::Start),
            split_price_col_layout(),
        );
        ui.set_a11y(
            split_sell_header_price,
            accesskit::Role::ColumnHeader,
            lang.text("widget.market_trades.sells_stream"),
            None,
        );
        let split_sell_header_amount = ui.mount_text_styled(
            split_sell_hdr,
            lang.text("common.amount"),
            header_text_style(&ui.theme, muted, TextAlign::End),
            split_amount_col_layout(),
        );
        ui.set_a11y(
            split_sell_header_amount,
            accesskit::Role::ColumnHeader,
            lang.text("common.amount"),
            None,
        );
        let split_sell_header_time = ui.mount_text_styled(
            split_sell_hdr,
            lang.text("common.time"),
            header_text_style(&ui.theme, muted, TextAlign::End),
            split_time_col_layout(false),
        );
        ui.set_a11y(
            split_sell_header_time,
            accesskit::Role::ColumnHeader,
            lang.text("common.time"),
            None,
        );

        let header_divider = ui.mount_box(
            body_root,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(divider_color),
        );

        let body_stage = ui.mount_box(
            body_root,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_grow(1.0)
                .flex_basis(px(0.0))
                .min_height(px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let primary = mount_trade_lane::<false>(
            ui,
            body_stage,
            StreamLane::Primary,
            true,
            lang,
            Rc::clone(&actions),
        );

        let split_container = ui.mount_box(
            body_stage,
            split_container_layout(false),
            VisualStyle::default(),
        );
        let split_buy = mount_trade_lane::<true>(
            ui,
            split_container,
            StreamLane::SplitBuy,
            false,
            lang,
            Rc::clone(&actions),
        );
        let split_divider = ui.mount_box(
            split_container,
            LayoutStyle::default()
                .width(px(1.0))
                .height_percent(1.0)
                .flex_shrink(0.0),
            VisualStyle::default().with_background(divider_color),
        );
        let split_sell = mount_trade_lane::<true>(
            ui,
            split_container,
            StreamLane::SplitSell,
            false,
            lang,
            Rc::clone(&actions),
        );

        let (pressure_bar, pressure_left, pressure_right) = PaneFooter::new().mount(ui, body_root);
        ui.set_a11y(
            pressure_bar,
            accesskit::Role::Meter,
            lang.text("widget.market_trades.taker_pressure"),
            Some(SmolStr::new_static("50.0% / 50.0%")),
        );

        let buy_pct_node = ui.mount_text_styled(
            pressure_left,
            SmolStr::new_static("50.0%"),
            pressure_text_style(&ui.theme, ui.theme.market_color(true), TextAlign::Start),
            LayoutStyle::default()
                .width(px(PRESSURE_LABEL_WIDTH_PX))
                .flex_shrink(0.0)
                .overflow_hidden(),
        );

        let pressure_track = ui.mount_box(
            pressure_left,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .flex_basis(px(0.0))
                .min_width(px(24.0))
                .height(px(PRESSURE_BAR_HEIGHT_INNER_PX))
                .relative()
                .overflow_hidden(),
            VisualStyle::default()
                .with_background(ui.theme.palette.divider)
                .with_radius(ui.theme.radius.base),
        );
        ui.window.set_pointer_transparent(pressure_track, true);
        let pressure_buy_bar =
            mount_pressure_segment(ui, pressure_track, ui.theme.market_color(true));
        let pressure_sell_bar =
            mount_pressure_segment(ui, pressure_track, ui.theme.market_color(false));

        let sell_pct_node = ui.mount_text_styled(
            pressure_right,
            SmolStr::new_static("50.0%"),
            pressure_text_style(&ui.theme, ui.theme.market_color(false), TextAlign::End),
            LayoutStyle::default()
                .width(px(PRESSURE_LABEL_WIDTH_PX))
                .flex_shrink(0.0)
                .overflow_hidden(),
        );

        let p_lbl = lang.text("common.price");
        let a_lbl = lang.text("common.amount");
        let t_lbl = lang.text("common.time");

        Self {
            body_root,
            top_toolbar,
            agg_button,
            filter_slot,
            single_header_row,
            single_header_price,
            single_header_amount,
            single_header_time,
            split_header_row,
            split_header_divider,
            split_buy_header_price,
            split_buy_header_amount,
            split_buy_header_time,
            split_sell_header_price,
            split_sell_header_amount,
            split_sell_header_time,
            header_divider,
            primary,
            split_container,
            split_buy,
            split_divider,
            split_sell,
            pressure_bar,
            buy_pct_node,
            pressure_track,
            pressure_buy_bar,
            pressure_sell_bar,
            sell_pct_node,
            mode_seg_slot,
            mode_seg,
            mode_glyphs,
            active_mode: MarketTradesDisplayMode::Unified,
            aggregate_active: false,
            split_show_time: false,
            last_single_headers: (p_lbl.clone(), a_lbl.clone(), t_lbl.clone()),
            last_split_headers: (
                p_lbl.clone(),
                a_lbl.clone(),
                t_lbl.clone(),
                p_lbl,
                a_lbl,
                t_lbl,
            ),
            last_agg_text: agg_text,
            last_buy_pct_text: SmolStr::new_static("50.0%"),
            last_sell_pct_text: SmolStr::new_static("50.0%"),
            last_ratio_tenths: None,
            last_pressure_rect: LogicalRect::ZERO,
            pressure_initialized: false,
            pressure_buy_w: 0.0,
            pressure_sell_x: 0.0,
            pressure_sell_w: 0.0,
            last_toolbar_sig: None,
            actions,
        }
    }

    pub fn drain_actions(&self, out: &mut Vec<ViewAction>) {
        out.extend(self.actions.borrow_mut().drain(..));
    }

    pub fn clear_actions(&self) {
        self.actions.borrow_mut().clear();
    }

    pub const fn body_root(&self) -> NodeId {
        self.body_root
    }

    pub const fn top_toolbar(&self) -> NodeId {
        self.top_toolbar
    }

    pub const fn agg_button(&self) -> NodeId {
        self.agg_button.root()
    }

    pub const fn pressure_bars(&self) -> (NodeId, NodeId) {
        (self.pressure_buy_bar, self.pressure_sell_bar)
    }

    pub const fn single_header_nodes(&self) -> (NodeId, NodeId, NodeId) {
        (
            self.single_header_price,
            self.single_header_amount,
            self.single_header_time,
        )
    }

    pub const fn split_header_nodes(&self, is_buy: bool) -> (NodeId, NodeId, NodeId) {
        if is_buy {
            (
                self.split_buy_header_price,
                self.split_buy_header_amount,
                self.split_buy_header_time,
            )
        } else {
            (
                self.split_sell_header_price,
                self.split_sell_header_amount,
                self.split_sell_header_time,
            )
        }
    }

    pub const fn split_show_time(&self) -> bool {
        self.split_show_time
    }

    pub fn lane_slot(&self, lane: StreamLane) -> NodeId {
        match lane {
            StreamLane::Primary => self.primary.slot,
            StreamLane::SplitBuy => self.split_buy.slot,
            StreamLane::SplitSell => self.split_sell.slot,
        }
    }

    pub fn lane_viewport_node(&self, lane: StreamLane) -> NodeId {
        match lane {
            StreamLane::Primary => self.primary.list.root(),
            StreamLane::SplitBuy => self.split_buy.list.root(),
            StreamLane::SplitSell => self.split_sell.list.root(),
        }
    }

    pub fn is_lane_scrollbar_visible(&self, lane: StreamLane) -> bool {
        match lane {
            StreamLane::Primary => self.primary.list.is_scrollbar_visible(),
            StreamLane::SplitBuy => self.split_buy.list.is_scrollbar_visible(),
            StreamLane::SplitSell => self.split_sell.list.is_scrollbar_visible(),
        }
    }

    pub fn lane_jump_pill(&self, lane: StreamLane) -> NodeId {
        match lane {
            StreamLane::Primary => self.primary.jump_pill.root(),
            StreamLane::SplitBuy => self.split_buy.jump_pill.root(),
            StreamLane::SplitSell => self.split_sell.jump_pill.root(),
        }
    }

    pub fn lane_scroll_y(&self, lane: StreamLane) -> f32 {
        match lane {
            StreamLane::Primary => self.primary.list.scroll_y(),
            StreamLane::SplitBuy => self.split_buy.list.scroll_y(),
            StreamLane::SplitSell => self.split_sell.list.scroll_y(),
        }
    }

    pub fn lane_eff_row_height(&self, lane: StreamLane) -> f32 {
        match lane {
            StreamLane::Primary => self.primary.list.effective_row_height(),
            StreamLane::SplitBuy => self.split_buy.list.effective_row_height(),
            StreamLane::SplitSell => self.split_sell.list.effective_row_height(),
        }
    }

    pub fn lane_visible_range(&self, lane: StreamLane) -> std::ops::Range<usize> {
        match lane {
            StreamLane::Primary => self.primary.list.visible_range(),
            StreamLane::SplitBuy => self.split_buy.list.visible_range(),
            StreamLane::SplitSell => self.split_sell.list.visible_range(),
        }
    }

    pub fn lane_row_cells(
        &self,
        lane: StreamLane,
        slot: usize,
    ) -> Option<(NodeId, NodeId, NodeId)> {
        match lane {
            StreamLane::Primary => self
                .primary
                .list
                .slot_for_visible(slot)
                .map(|r| (r.price.node(), r.amount.node(), r.time.node())),
            StreamLane::SplitBuy => self
                .split_buy
                .list
                .slot_for_visible(slot)
                .map(|r| (r.price.node(), r.amount.node(), r.time.node())),
            StreamLane::SplitSell => self
                .split_sell
                .list
                .slot_for_visible(slot)
                .map(|r| (r.price.node(), r.amount.node(), r.time.node())),
        }
    }

    pub fn lane_row_node(&self, lane: StreamLane, slot: usize) -> Option<NodeId> {
        match lane {
            StreamLane::Primary => self.primary.list.row_node_for_visible(slot),
            StreamLane::SplitBuy => self.split_buy.list.row_node_for_visible(slot),
            StreamLane::SplitSell => self.split_sell.list.row_node_for_visible(slot),
        }
    }

    pub fn lane_flash_node(&self, lane: StreamLane, slot: usize) -> Option<NodeId> {
        match lane {
            StreamLane::Primary => self
                .primary
                .list
                .slot_for_visible(slot)
                .map(|r| r.flash.node()),
            StreamLane::SplitBuy => self
                .split_buy
                .list
                .slot_for_visible(slot)
                .map(|r| r.flash.node()),
            StreamLane::SplitSell => self
                .split_sell
                .list
                .slot_for_visible(slot)
                .map(|r| r.flash.node()),
        }
    }

    pub fn lane_volume_bar_node(&self, lane: StreamLane, slot: usize) -> Option<NodeId> {
        match lane {
            StreamLane::Primary => self
                .primary
                .list
                .slot_for_visible(slot)
                .map(|r| r.volume_fill.node()),
            StreamLane::SplitBuy => self
                .split_buy
                .list
                .slot_for_visible(slot)
                .map(|r| r.volume_fill.node()),
            StreamLane::SplitSell => self
                .split_sell
                .list
                .slot_for_visible(slot)
                .map(|r| r.volume_fill.node()),
        }
    }

    pub fn lane_whale_accent_node(&self, lane: StreamLane, slot: usize) -> Option<NodeId> {
        match lane {
            StreamLane::Primary => self
                .primary
                .list
                .slot_for_visible(slot)
                .map(|r| r.whale_accent.node()),
            StreamLane::SplitBuy => self
                .split_buy
                .list
                .slot_for_visible(slot)
                .map(|r| r.whale_accent.node()),
            StreamLane::SplitSell => self
                .split_sell
                .list
                .slot_for_visible(slot)
                .map(|r| r.whale_accent.node()),
        }
    }

    pub const fn mode_segmented_node(&self) -> NodeId {
        self.mode_seg.root()
    }

    pub fn mode_button_node(&self, mode: MarketTradesDisplayMode) -> NodeId {
        let buttons = self.mode_seg.buttons();
        buttons[mode_index(mode).min(buttons.len().saturating_sub(1))]
    }

    pub fn mode_glyph_node(&self, mode: MarketTradesDisplayMode) -> NodeId {
        self.mode_glyphs[mode_index(mode)].node()
    }

    pub fn clear_hover(&mut self, window: &mut Window) {
        self.primary.list.set_hover_index(window, None, 0.0);
        self.split_buy.list.set_hover_index(window, None, 0.0);
        self.split_sell.list.set_hover_index(window, None, 0.0);
    }

    pub fn set_display_mode(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        mode: MarketTradesDisplayMode,
    ) {
        let prev_idx = mode_index(self.active_mode);
        let next_idx = mode_index(mode);
        let changed = self.active_mode != mode;
        self.active_mode = mode;
        if self.mode_seg.set_selected(window, next_idx, theme) {
            self.mode_glyphs[prev_idx].sync(window, theme, false);
            self.mode_glyphs[next_idx].sync(window, theme, true);
        }
        if !changed {
            return;
        }
        let is_split = mode.is_split();
        let _ =
            window.set_layout_style(self.single_header_row, single_header_row_layout(!is_split));
        let _ = window.set_layout_style(self.split_header_row, split_header_row_layout(is_split));
        let _ = window.set_layout_style(self.primary.slot, stream_slot_layout(!is_split));
        let _ = window.set_layout_style(self.split_container, split_container_layout(is_split));
        self.primary.shown = !is_split;
        self.split_buy.shown = is_split;
        self.split_sell.shown = is_split;
        if is_split {
            self.primary.jump_pill.hide(window);
            self.primary.list.clear_content(window);
        } else {
            self.split_buy.jump_pill.hide(window);
            self.split_sell.jump_pill.hide(window);
            self.split_buy.list.clear_content(window);
            self.split_sell.list.clear_content(window);
        }
    }

    pub fn sync_split_time_visibility(&mut self, window: &mut Window) -> bool {
        let measured_w = window.node_screen_rect(self.body_root).size.width.value();
        let effective_w = if measured_w.is_finite() && measured_w > 1.0 {
            measured_w
        } else {
            window.viewport().width.value()
        };
        let next = effective_w >= SPLIT_TIME_BREAKPOINT_PX;
        if next == self.split_show_time {
            return false;
        }
        self.split_show_time = next;
        let col_lay = split_time_col_layout(next);
        let _ = window.set_layout_style(self.split_buy_header_time, col_lay.clone());
        let _ = window.set_layout_style(self.split_sell_header_time, col_lay.clone());
        self.split_buy.list.for_each_slot_mut(|slot| {
            if slot.time_shown != next {
                let _ = window.set_layout_style(slot.time.node(), col_lay.clone());
                slot.time_shown = next;
                slot.last_ts = None;
            }
        });
        self.split_sell.list.for_each_slot_mut(|slot| {
            if slot.time_shown != next {
                let _ = window.set_layout_style(slot.time.node(), col_lay.clone());
                slot.time_shown = next;
                slot.last_ts = None;
            }
        });
        true
    }

    pub fn sync_toolbar(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        config: &MarketTradesTabConfig,
        disabled: bool,
        force: bool,
    ) {
        self.set_display_mode(ui.window, &ui.theme, config.display_mode);

        let agg_text = lang.text("widget.market_trades.aggregate_short");
        let agg_tip = lang.text("widget.market_trades.aggregate_tooltip");
        if force
            || self.aggregate_active != config.aggregate_trades
            || self.last_agg_text != agg_text
        {
            self.aggregate_active = config.aggregate_trades;
            if self.last_agg_text != agg_text {
                self.last_agg_text = agg_text.clone();
                let _ = self.agg_button.set_label(ui.window, agg_text.clone());
            }
            let _ = self
                .agg_button
                .set_active(ui.window, config.aggregate_trades, &ui.theme);
            ui.set_a11y(
                self.agg_button.root(),
                accesskit::Role::Switch,
                agg_tip.clone(),
                Some(agg_text),
            );
            ui.set_a11y_toggled(
                self.agg_button.root(),
                Some(if config.aggregate_trades {
                    accesskit::Toggled::True
                } else {
                    accesskit::Toggled::False
                }),
            );
            ui.window.set_tooltip(self.agg_button.root(), Some(agg_tip));
        }

        let sig = ToolbarSignature {
            disabled,
            min_notional: config.min_notional,
            locale: lang.current(),
        };
        if !force && self.last_toolbar_sig == Some(sig) {
            return;
        }
        self.last_toolbar_sig = Some(sig);
        ui.clear_children(self.filter_slot);

        let all_label = lang.text("widget.market_trades.filter_all");
        let options: Vec<SelectOption> = MinNotionalFilter::ALL
            .iter()
            .map(|&f| {
                let label = match f.compact_threshold_label() {
                    Some(lbl) => SmolStr::new_static(lbl),
                    None => all_label.clone(),
                };
                SelectOption::new(SmolStr::new_static(f.key_str()), label)
            })
            .collect();
        let selected = MinNotionalFilter::ALL
            .iter()
            .position(|&f| f == config.min_notional)
            .or(Some(0));
        let cur_label = selected
            .and_then(|idx| options.get(idx))
            .map(|o| o.label.clone())
            .unwrap_or_else(|| all_label.clone());

        let q_filter = Rc::clone(&self.actions);
        let trigger = Select::new(options, selected)
            .size(ControlSize::Xs)
            .fit_content(true)
            .popup_min_width(px(88.0))
            .popup_side(PopupSide::Bottom)
            .popup_align(PopupAlign::End)
            .disabled(disabled)
            .mount_with(ui, self.filter_slot, move |idx| {
                q_filter
                    .borrow_mut()
                    .push(ViewAction::SelectMinNotional(idx));
            });
        ui.set_a11y(
            trigger.root(),
            accesskit::Role::ComboBox,
            format_smolstr!(
                "{}: {cur_label}",
                lang.text("widget.market_trades.filter_notional")
            ),
            Some(cur_label),
        );
    }

    pub fn sync_header(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        meta: Option<&ListingDisplayMeta>,
        force: bool,
    ) {
        let price_label = price_column_label(meta, lang);
        let amount_label = amount_column_label(meta, lang);
        let time_label = lang.text("common.time");
        let muted = theme.palette.text_muted;

        if force || self.last_single_headers.0 != price_label {
            self.last_single_headers.0 = price_label.clone();
            window.set_text_content_paint_only(
                self.single_header_price,
                TextContent::styled(
                    price_label.clone(),
                    header_text_style(theme, muted, TextAlign::Start),
                ),
            );
            window.set_a11y(
                self.single_header_price,
                accesskit::Role::ColumnHeader,
                price_label,
                None,
            );
        }
        if force || self.last_single_headers.1 != amount_label {
            self.last_single_headers.1 = amount_label.clone();
            window.set_text_content_paint_only(
                self.single_header_amount,
                TextContent::styled(
                    amount_label.clone(),
                    header_text_style(theme, muted, TextAlign::End),
                ),
            );
            window.set_a11y(
                self.single_header_amount,
                accesskit::Role::ColumnHeader,
                amount_label,
                None,
            );
        }
        if force || self.last_single_headers.2 != time_label {
            self.last_single_headers.2 = time_label.clone();
            window.set_text_content_paint_only(
                self.single_header_time,
                TextContent::styled(
                    time_label.clone(),
                    header_text_style(theme, muted, TextAlign::End),
                ),
            );
            window.set_a11y(
                self.single_header_time,
                accesskit::Role::ColumnHeader,
                time_label.clone(),
                None,
            );
        }

        let buy_price = format_smolstr!(
            "{} · {}",
            lang.text("widget.market_trades.buy_short"),
            lang.text("common.price")
        );
        let sell_price = format_smolstr!(
            "{} · {}",
            lang.text("widget.market_trades.sell_short"),
            lang.text("common.price")
        );
        let split_amount = lang.text("common.amount");
        let up = theme.market_color(true);
        let down = theme.market_color(false);

        if force || self.last_split_headers.0 != buy_price {
            self.last_split_headers.0 = buy_price.clone();
            window.set_text_content_paint_only(
                self.split_buy_header_price,
                TextContent::styled(buy_price, header_text_style(theme, up, TextAlign::Start)),
            );
        }
        if force || self.last_split_headers.1 != split_amount {
            self.last_split_headers.1 = split_amount.clone();
            window.set_text_content_paint_only(
                self.split_buy_header_amount,
                TextContent::styled(
                    split_amount.clone(),
                    header_text_style(theme, muted, TextAlign::End),
                ),
            );
        }
        if force || self.last_split_headers.2 != time_label {
            self.last_split_headers.2 = time_label.clone();
            window.set_text_content_paint_only(
                self.split_buy_header_time,
                TextContent::styled(
                    time_label.clone(),
                    header_text_style(theme, muted, TextAlign::End),
                ),
            );
        }
        if force || self.last_split_headers.3 != sell_price {
            self.last_split_headers.3 = sell_price.clone();
            window.set_text_content_paint_only(
                self.split_sell_header_price,
                TextContent::styled(sell_price, header_text_style(theme, down, TextAlign::Start)),
            );
        }
        if force || self.last_split_headers.4 != split_amount {
            self.last_split_headers.4 = split_amount.clone();
            window.set_text_content_paint_only(
                self.split_sell_header_amount,
                TextContent::styled(
                    split_amount,
                    header_text_style(theme, muted, TextAlign::End),
                ),
            );
        }
        if force || self.last_split_headers.5 != time_label {
            self.last_split_headers.5 = time_label.clone();
            window.set_text_content_paint_only(
                self.split_sell_header_time,
                TextContent::styled(time_label, header_text_style(theme, muted, TextAlign::End)),
            );
        }
    }

    pub fn apply_theme_and_locale(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        meta: Option<&ListingDisplayMeta>,
    ) {
        let theme = Arc::clone(&ui.theme);
        let divider_color = theme.palette.divider;
        ui.set_a11y(
            self.body_root,
            accesskit::Role::Grid,
            lang.text("widget.market_trades.table"),
            None,
        );
        for div in [
            self.split_header_divider,
            self.header_divider,
            self.split_divider,
        ] {
            ui.set_visual_style(div, VisualStyle::default().with_background(divider_color));
        }
        ui.set_visual_style(
            self.pressure_track,
            VisualStyle::default()
                .with_background(divider_color)
                .with_radius(theme.radius.base),
        );
        ui.set_visual_style(
            self.pressure_buy_bar,
            VisualStyle::default()
                .with_background(theme.market_color(true))
                .with_radius(theme.radius.base),
        );
        ui.set_visual_style(
            self.pressure_sell_bar,
            VisualStyle::default()
                .with_background(theme.market_color(false))
                .with_radius(theme.radius.base),
        );
        ui.clear_children(self.mode_seg_slot);
        let (mode_seg, mode_glyphs) = mount_mode_segmented(
            ui,
            self.mode_seg_slot,
            lang,
            self.active_mode,
            Rc::clone(&self.actions),
        );
        self.mode_seg = mode_seg;
        self.mode_glyphs = mode_glyphs;

        let agg_text = lang.text("widget.market_trades.aggregate_short");
        let agg_tip = lang.text("widget.market_trades.aggregate_tooltip");
        self.last_agg_text = agg_text.clone();
        let _ = self.agg_button.set_label(ui.window, agg_text.clone());
        self.agg_button.sync_theme(ui.window, &theme);
        ui.set_a11y(
            self.agg_button.root(),
            accesskit::Role::Switch,
            agg_tip.clone(),
            Some(agg_text),
        );
        ui.set_a11y_toggled(
            self.agg_button.root(),
            Some(if self.aggregate_active {
                accesskit::Toggled::True
            } else {
                accesskit::Toggled::False
            }),
        );
        ui.window.set_tooltip(self.agg_button.root(), Some(agg_tip));

        let jump_default = lang.text("widget.market_trades.jump_latest");
        restyle_trade_lane(ui.window, &theme, &mut self.primary, jump_default.as_str());
        restyle_trade_lane(
            ui.window,
            &theme,
            &mut self.split_buy,
            jump_default.as_str(),
        );
        restyle_trade_lane(
            ui.window,
            &theme,
            &mut self.split_sell,
            jump_default.as_str(),
        );

        self.last_ratio_tenths = None;
        self.sync_header(ui.window, &theme, lang, meta, true);
        ui.window.set_text_content_paint_only(
            self.buy_pct_node,
            TextContent::styled(
                self.last_buy_pct_text.clone(),
                pressure_text_style(&theme, theme.market_color(true), TextAlign::Start),
            ),
        );
        ui.window.set_text_content_paint_only(
            self.sell_pct_node,
            TextContent::styled(
                self.last_sell_pct_text.clone(),
                pressure_text_style(&theme, theme.market_color(false), TextAlign::End),
            ),
        );
        ui.set_a11y(
            self.pressure_bar,
            accesskit::Role::Meter,
            lang.text("widget.market_trades.taker_pressure"),
            Some(format_smolstr!(
                "{} / {}",
                self.last_buy_pct_text,
                self.last_sell_pct_text
            )),
        );
    }

    pub fn compute_lane_capacity(
        &self,
        window: &Window,
        theme: &Theme,
        lane: StreamLane,
        has_banner: bool,
    ) -> usize {
        let logical_h = logical_row_height(theme);
        let dpr = window.scale().value().max(1.0);
        let row_phys_h = scale_logical_length(logical_h, dpr).max(1.0);
        let eff_row_h = row_phys_h / dpr;
        let slot_h = window
            .node_screen_rect(self.lane_viewport_node(lane))
            .size
            .height
            .value();
        if slot_h.is_finite() && slot_h > 1.0 {
            let phys_h = (slot_h * dpr).round();
            return ((phys_h / row_phys_h).floor() as usize).max(1);
        }
        let viewport = window.viewport();
        let banner_pad = if has_banner { BANNER_ALLOWANCE_PX } else { 0.0 };
        let pane_header = theme.chrome.pane_header.value() + 1.0;
        let est_body = (viewport.height.value() - pane_header - FIXED_BODY_CHROME_PX - banner_pad)
            .max(eff_row_h);
        ((est_body / eff_row_h).floor() as usize).max(1)
    }

    pub fn geometry_changed(&self, window: &Window, theme: &Theme) -> bool {
        let logical_h = logical_row_height(theme);
        let eff_row_h = effective_row_height(window, theme);
        let pressure_rect = window.node_screen_rect(self.pressure_track);
        let active_changed = if self.active_mode.is_split() {
            lane_geometry_changed(window, &self.split_buy, logical_h, eff_row_h)
                || lane_geometry_changed(window, &self.split_sell, logical_h, eff_row_h)
        } else {
            lane_geometry_changed(window, &self.primary, logical_h, eff_row_h)
        };
        active_changed || !rects_close(pressure_rect, self.last_pressure_rect)
    }

    pub fn sync_lane(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        rows: &VecDeque<DisplayRow>,
        params: SyncLaneParams,
        flash: &mut TradeFlashTracker,
        candidates: &[FlashCandidate],
    ) {
        let theme = Arc::clone(&ui.theme);
        let now_s = ui.window.clock_s();
        let reduce_motion = theme.config.reduce_motion || ui.window.reduce_motion();
        let side_filter = match params.lane {
            StreamLane::Primary => self.active_mode.side_filter().map(|s| s == TradeSide::Buy),
            StreamLane::SplitBuy => Some(true),
            StreamLane::SplitSell => Some(false),
        };
        let flash_flags = FlashReconcileFlags {
            now_s,
            allow_trigger: params.allow_flash && params.scroll_offset == 0,
            reduce_motion,
            side_filter,
        };
        let split_show_time = self.split_show_time;
        match params.lane {
            StreamLane::Primary => sync_trade_lane(
                ui,
                &mut self.primary,
                rows,
                flash,
                LaneSyncArgs {
                    theme: &theme,
                    lang,
                    params,
                    flash_flags,
                    candidates,
                    show_time: true,
                },
            ),
            StreamLane::SplitBuy => sync_trade_lane(
                ui,
                &mut self.split_buy,
                rows,
                flash,
                LaneSyncArgs {
                    theme: &theme,
                    lang,
                    params,
                    flash_flags,
                    candidates,
                    show_time: split_show_time,
                },
            ),
            StreamLane::SplitSell => sync_trade_lane(
                ui,
                &mut self.split_sell,
                rows,
                flash,
                LaneSyncArgs {
                    theme: &theme,
                    lang,
                    params,
                    flash_flags,
                    candidates,
                    show_time: split_show_time,
                },
            ),
        }
    }

    pub fn sync_pressure_bar(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        buy_ratio: f32,
        sell_ratio: f32,
        snap: bool,
    ) {
        let buy_tenths = if buy_ratio.is_finite() {
            (clamp_f32(buy_ratio, 0.0, 1.0) * 1000.0).round() as i32
        } else {
            500
        };
        let sell_tenths = if sell_ratio.is_finite() {
            (clamp_f32(sell_ratio, 0.0, 1.0) * 1000.0).round() as i32
        } else {
            500
        };
        if self.last_ratio_tenths != Some((buy_tenths, sell_tenths)) {
            self.last_ratio_tenths = Some((buy_tenths, sell_tenths));
            let buy_text = format_ratio_percent(buy_ratio);
            let sell_text = format_ratio_percent(sell_ratio);
            let text_changed =
                self.last_buy_pct_text != buy_text || self.last_sell_pct_text != sell_text;
            if self.last_buy_pct_text != buy_text {
                self.last_buy_pct_text = buy_text.clone();
                window.set_text_content_paint_only(
                    self.buy_pct_node,
                    TextContent::styled(
                        buy_text.clone(),
                        pressure_text_style(theme, theme.market_color(true), TextAlign::Start),
                    ),
                );
            }
            if self.last_sell_pct_text != sell_text {
                self.last_sell_pct_text = sell_text.clone();
                window.set_text_content_paint_only(
                    self.sell_pct_node,
                    TextContent::styled(
                        sell_text.clone(),
                        pressure_text_style(theme, theme.market_color(false), TextAlign::End),
                    ),
                );
            }
            if text_changed && window.is_a11y_active() {
                window.set_a11y(
                    self.pressure_bar,
                    accesskit::Role::Meter,
                    lang.text("widget.market_trades.taker_pressure"),
                    Some(format_smolstr!("{buy_text} / {sell_text}")),
                );
            }
        }

        let track_rect = window.node_screen_rect(self.pressure_track);
        let rect_changed = !rects_close(track_rect, self.last_pressure_rect);
        self.last_pressure_rect = track_rect;
        let tw = track_rect.size.width.value();
        let th = track_rect.size.height.value();
        if !(tw.is_finite() && tw > 1.0 && th.is_finite() && th > 1.0) {
            window.set_motion_scalar(self.pressure_buy_bar, PropertyKind::Opacity, 0.0);
            window.set_motion_scalar(self.pressure_sell_bar, PropertyKind::Opacity, 0.0);
            self.pressure_initialized = false;
            return;
        }

        let r = clamp_f32(buy_ratio, 0.0, 1.0);
        let gap = if r > 0.002 && r < 0.998 && tw > 4.0 {
            PRESSURE_GAP_PX
        } else {
            0.0
        };
        let avail = (tw - gap).max(0.0);
        let buy_w = avail * r;
        let sell_w = (avail - buy_w).max(0.0);
        let tx = track_rect.origin.x.value();
        let ty = track_rect.origin.y.value();
        let sell_x = tx + buy_w + gap;

        window.set_motion_scalar(self.pressure_buy_bar, PropertyKind::RectY, ty);
        window.set_motion_scalar(self.pressure_buy_bar, PropertyKind::RectH, th);
        window.set_motion_scalar(self.pressure_sell_bar, PropertyKind::RectY, ty);
        window.set_motion_scalar(self.pressure_sell_bar, PropertyKind::RectH, th);
        window.set_motion_scalar(self.pressure_buy_bar, PropertyKind::Opacity, 1.0);
        window.set_motion_scalar(self.pressure_sell_bar, PropertyKind::Opacity, 1.0);

        if snap || rect_changed || !self.pressure_initialized {
            window.set_motion_scalar(self.pressure_buy_bar, PropertyKind::RectX, tx);
            window.set_motion_scalar(self.pressure_buy_bar, PropertyKind::RectW, buy_w);
            window.set_motion_scalar(self.pressure_sell_bar, PropertyKind::RectX, sell_x);
            window.set_motion_scalar(self.pressure_sell_bar, PropertyKind::RectW, sell_w);
            self.pressure_initialized = true;
            self.pressure_buy_w = buy_w;
            self.pressure_sell_x = sell_x;
            self.pressure_sell_w = sell_w;
        } else if (self.pressure_buy_w - buy_w).abs() > 0.2
            || (self.pressure_sell_x - sell_x).abs() > 0.2
            || (self.pressure_sell_w - sell_w).abs() > 0.2
        {
            let curve = pixel_spring(PRESSURE_SPRING_STIFFNESS);
            window.set_motion_scalar(self.pressure_buy_bar, PropertyKind::RectX, tx);
            window.animate_scalar(
                Some(self.pressure_buy_bar),
                PropertyKind::RectW,
                self.pressure_buy_w,
                buy_w,
                curve,
                0.0,
            );
            window.animate_scalar(
                Some(self.pressure_sell_bar),
                PropertyKind::RectX,
                self.pressure_sell_x,
                sell_x,
                curve,
                0.0,
            );
            window.animate_scalar(
                Some(self.pressure_sell_bar),
                PropertyKind::RectW,
                self.pressure_sell_w,
                sell_w,
                curve,
                0.0,
            );
            self.pressure_buy_w = buy_w;
            self.pressure_sell_x = sell_x;
            self.pressure_sell_w = sell_w;
        }
    }

    pub fn clear_content(&mut self, window: &mut Window, theme: &Theme, lang: &LanguageState) {
        self.primary.jump_pill.hide(window);
        self.primary.list.clear_content(window);
        self.split_buy.jump_pill.hide(window);
        self.split_buy.list.clear_content(window);
        self.split_sell.jump_pill.hide(window);
        self.split_sell.list.clear_content(window);
        self.sync_pressure_bar(window, theme, lang, 0.5, 0.5, true);
    }
}

struct LaneSyncArgs<'a> {
    theme: &'a Theme,
    lang: &'a LanguageState,
    params: SyncLaneParams,
    flash_flags: FlashReconcileFlags,
    candidates: &'a [FlashCandidate],
    show_time: bool,
}

fn mount_trade_lane<const SPLIT: bool>(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    lane: StreamLane,
    shown: bool,
    lang: &LanguageState,
    actions: Rc<RefCell<Vec<ViewAction>>>,
) -> TradeLane<SPLIT> {
    let slot = ui.mount_box(
        parent,
        if SPLIT {
            split_lane_slot_layout()
        } else {
            stream_slot_layout(shown)
        },
        VisualStyle::default(),
    );

    let a11y_label = match lane {
        StreamLane::Primary => lang.text("widget.market_trades.table"),
        StreamLane::SplitBuy => lang.text("widget.market_trades.buys_stream"),
        StreamLane::SplitSell => lang.text("widget.market_trades.sells_stream"),
    };
    let logical_h = logical_row_height(&ui.theme);
    let eff_row_h = effective_row_height(ui.window, &ui.theme);

    let act_scroll = Rc::clone(&actions);
    let act_hover = Rc::clone(&actions);
    let act_hover_move = Rc::clone(&actions);
    let list = VirtualList::<u64, TradeRowSlot<SPLIT>>::mount(
        ui,
        slot,
        VirtualListConfig::new(a11y_label)
            .direction(StackDirection::TopDown)
            .extent(RowExtent::Uniform(logical_h))
            .overscan(0)
            .hover_overlay(HoverOverlay::SingleRow)
            .on_scroll(move |scroll_y| {
                act_scroll
                    .borrow_mut()
                    .push(ViewAction::SetScrollPx(lane, scroll_y));
            })
            .on_hover(move |ev| {
                let target = ev.map(|e| (e.row_index, *e.key, e.cursor));
                act_hover
                    .borrow_mut()
                    .push(ViewAction::HoverRow(lane, target));
            })
            .on_hover_move(move |ev| {
                act_hover_move
                    .borrow_mut()
                    .push(ViewAction::HoverMove(lane, ev.cursor));
            }),
    );
    ui.set_focusable(list.root(), FocusPolicy::None);

    let act_jump = actions;
    let jump_pill = FloatingNotice::new(lang.text("widget.market_trades.jump_latest"))
        .anchor(FloatingNoticeAnchor::TopCenter)
        .margin(px(6.0))
        .leading_icon(IconName::ArrowLineUp)
        .visible(false)
        .mount_with(ui, slot, move || {
            act_jump.borrow_mut().push(ViewAction::JumpToLatest(lane));
        });

    TradeLane {
        lane,
        slot,
        list,
        jump_pill,
        last_rect: LogicalRect::ZERO,
        last_logical_row_h: logical_h,
        last_eff_row_h: eff_row_h,
        shown,
        keys_scratch: Vec::with_capacity(256),
        prev_keys_scratch: Vec::with_capacity(64),
        visible_scratch: Vec::with_capacity(64),
        flash_scratch: Vec::with_capacity(64),
    }
}

fn sync_trade_lane<const SPLIT: bool>(
    ui: &mut UiContext<'_>,
    lane: &mut TradeLane<SPLIT>,
    rows: &VecDeque<DisplayRow>,
    flash: &mut TradeFlashTracker,
    args: LaneSyncArgs<'_>,
) {
    let LaneSyncArgs {
        theme,
        lang,
        params,
        flash_flags,
        candidates,
        show_time,
    } = args;

    let logical_h = logical_row_height(theme);
    let eff_row_h = effective_row_height(ui.window, theme);
    let bar_inset = row_inset_logical(ui.window);
    lane.list
        .set_row_extent(RowExtent::Uniform(logical_h), ui.window.scale().value());
    if let Some(target_y) = params.scroll_y_override {
        let _ = lane.list.set_scroll_y(ui.window, target_y);
    }

    let vp_rect = lane.list.viewport_rect(ui.window);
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
    let total_h = (rows.len() as f32 * eff_row_h).max(0.0);
    let max_scroll = (total_h - vp_h).max(0.0);
    let effective_scroll_y = clamp_f32(
        params
            .scroll_y_override
            .unwrap_or_else(|| lane.list.scroll_y()),
        0.0,
        max_scroll,
    );
    let (range_start, range_end) = if rows.is_empty() || !(vp_h.is_finite() && vp_h > 0.0) {
        (0, 0)
    } else {
        let h = eff_row_h.max(1.0);
        let first = (effective_scroll_y / h).floor().max(0.0) as usize;
        let last = ((effective_scroll_y + vp_h) / h).ceil().max(0.0) as usize;
        (first.min(rows.len()), last.min(rows.len()))
    };

    lane.keys_scratch.clear();
    lane.keys_scratch.extend(rows.iter().map(|r| r.key));

    lane.visible_scratch.clear();
    lane.prev_keys_scratch.clear();
    for idx in range_start..range_end {
        if let Some(&row) = rows.get(idx) {
            lane.visible_scratch.push(row);
            let reused = lane.list.slot_for_key(&row.key).is_some();
            lane.prev_keys_scratch
                .push(if reused { Some(row.key) } else { None });
        }
    }

    flash.reconcile_lane(
        lane.lane,
        &lane.visible_scratch,
        &lane.prev_keys_scratch,
        candidates,
        flash_flags,
        &mut lane.flash_scratch,
    );

    let mut row_ctx = TradeRowContext {
        theme,
        precision: params.precision,
        tz_offset: params.tz_offset,
        scale: params.scale,
        show_time,
        force_styles: params.force_styles,
        bar_inset,
        range_start,
        flash_actions: &lane.flash_scratch,
    };
    if SPLIT {
        SPLIT_MOUNT_SHOW_TIME.with(|c| c.set(show_time));
    }
    lane.list
        .sync_uniform(ui, &lane.keys_scratch, |idx| rows[idx], &mut row_ctx);

    if let Some(target_y) = params.scroll_y_override
        && (lane.list.scroll_y() - target_y).abs() > 0.5
        && lane.list.set_scroll_y(ui.window, target_y)
    {
        let final_start = lane.list.visible_range().start;
        let mut resync_ctx = TradeRowContext {
            theme,
            precision: params.precision,
            tz_offset: params.tz_offset,
            scale: params.scale,
            show_time,
            force_styles: params.force_styles,
            bar_inset,
            range_start: final_start,
            flash_actions: &[],
        };
        lane.list
            .sync_uniform(ui, &lane.keys_scratch, |idx| rows[idx], &mut resync_ctx);
    }

    let should_show_jump = params.scroll_offset > 0 && !rows.is_empty();
    if should_show_jump {
        let text = if params.missed_live_count > 0 {
            let display_count = params.missed_live_count.min(999);
            t!(
                lang.translate(),
                "widget.market_trades.jump_latest_count",
                count = display_count
            )
        } else {
            lang.text("widget.market_trades.jump_latest")
        };
        lane.jump_pill.show(ui.window, text.as_str());
    } else {
        lane.jump_pill.hide(ui.window);
    }

    lane.last_rect = lane.list.viewport_rect(ui.window);
    lane.last_logical_row_h = logical_h;
    lane.last_eff_row_h = eff_row_h;
}

fn restyle_trade_lane<const SPLIT: bool>(
    window: &mut Window,
    theme: &Arc<Theme>,
    lane: &mut TradeLane<SPLIT>,
    jump_default_text: &str,
) {
    lane.list.sync_theme(window, theme);
    lane.jump_pill.sync_theme(window, theme);
    if !lane.jump_pill.is_visible() {
        lane.jump_pill.set_text(window, jump_default_text);
    }
}

fn lane_geometry_changed<const SPLIT: bool>(
    window: &Window,
    lane: &TradeLane<SPLIT>,
    logical_h: f32,
    eff_row_h: f32,
) -> bool {
    let rect = lane.list.viewport_rect(window);
    !rects_close(rect, lane.last_rect)
        || (logical_h - lane.last_logical_row_h).abs() > 0.05
        || (eff_row_h - lane.last_eff_row_h).abs() > 0.01
}

fn mount_motion_quad(ui: &mut UiContext<'_>, parent: NodeId, vis: VisualStyle) -> NodeId {
    let node = ui.mount_box(
        parent,
        LayoutStyle::default()
            .absolute()
            .inset_xy(px(0.0), px(0.0))
            .size(px(1.0), px(1.0)),
        vis,
    );
    ui.window.set_pointer_transparent(node, true);
    ui.set_a11y_hidden(node, true);
    ui.window.set_motion_scalar(node, PropertyKind::RectX, 0.0);
    ui.window.set_motion_scalar(node, PropertyKind::RectY, 0.0);
    ui.window.set_motion_scalar(node, PropertyKind::RectW, 0.0);
    ui.window.set_motion_scalar(node, PropertyKind::RectH, 0.0);
    ui.window
        .set_motion_scalar(node, PropertyKind::Opacity, 0.0);
    node
}

fn mount_pressure_segment(ui: &mut UiContext<'_>, parent: NodeId, color: Color) -> NodeId {
    mount_motion_quad(
        ui,
        parent,
        VisualStyle::default()
            .with_background(color)
            .with_radius(ui.theme.radius.base),
    )
}

const fn mode_index(mode: MarketTradesDisplayMode) -> usize {
    match mode {
        MarketTradesDisplayMode::Unified => 0,
        MarketTradesDisplayMode::Split => 1,
        MarketTradesDisplayMode::BuysOnly => 2,
        MarketTradesDisplayMode::SellsOnly => 3,
    }
}

const fn mode_from_index(idx: usize) -> MarketTradesDisplayMode {
    match idx {
        1 => MarketTradesDisplayMode::Split,
        2 => MarketTradesDisplayMode::BuysOnly,
        3 => MarketTradesDisplayMode::SellsOnly,
        _ => MarketTradesDisplayMode::Unified,
    }
}

const fn mode_glyph_kind(mode: MarketTradesDisplayMode) -> MarketModeGlyphKind {
    match mode {
        MarketTradesDisplayMode::Unified => MarketModeGlyphKind::StreamUnified,
        MarketTradesDisplayMode::Split => MarketModeGlyphKind::StreamSplit,
        MarketTradesDisplayMode::BuysOnly => MarketModeGlyphKind::UpOnly,
        MarketTradesDisplayMode::SellsOnly => MarketModeGlyphKind::DownOnly,
    }
}

fn mount_mode_segmented(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    lang: &LanguageState,
    active_mode: MarketTradesDisplayMode,
    actions: Rc<RefCell<Vec<ViewAction>>>,
) -> (SegmentedControlHandle, [MarketModeGlyphHandle; 4]) {
    let options: Vec<SegmentedOption> = MarketTradesDisplayMode::ALL
        .iter()
        .map(|&mode| {
            let label = lang.text(mode.label_key());
            SegmentedOption::new(mode.label_key(), label.clone()).tooltip(label)
        })
        .collect();
    let (handle, glyphs_vec) = SegmentedControl::new(options, mode_index(active_mode))
        .size(ControlSize::Xs)
        .a11y_label(lang.text("widget.market_trades.mode_unified"))
        .mount_custom_with(
            ui,
            parent,
            |ui, btn, idx, active| {
                MarketModeGlyph::new(mode_glyph_kind(mode_from_index(idx)))
                    .active(active)
                    .mount(ui, btn)
            },
            move |idx| {
                actions
                    .borrow_mut()
                    .push(ViewAction::SelectDisplayMode(mode_from_index(idx)));
            },
        );
    let glyphs = [glyphs_vec[0], glyphs_vec[1], glyphs_vec[2], glyphs_vec[3]];
    (handle, glyphs)
}

pub fn effective_row_height(window: &Window, theme: &Theme) -> f32 {
    let logical_h = logical_row_height(theme);
    let dpr = window.scale().value().max(1.0);
    scale_logical_length(logical_h, dpr) / dpr
}

fn logical_row_height(theme: &Theme) -> f32 {
    theme.chrome.compact_row_height.value().max(16.0)
}

fn row_inset_logical(window: &Window) -> f32 {
    let dpr = window.scale().value().max(1.0);
    snap_hairline_px(1.0, dpr) / dpr
}

fn single_header_row_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .height(px(HEADER_HEIGHT_PX))
        .flex_shrink(0.0)
        .padding(LogicalEdges::xy(px(8.0), px(0.0)))
        .align_center()
        .gap(px(4.0), px(0.0))
        .overflow_hidden();
    if shown { base } else { base.display_none() }
}

fn split_header_row_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .height(px(HEADER_HEIGHT_PX))
        .flex_shrink(0.0)
        .overflow_hidden();
    if shown { base } else { base.display_none() }
}

fn split_side_header_layout() -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .flex_grow(1.0)
        .flex_basis(px(0.0))
        .min_width(px(0.0))
        .height_percent(1.0)
        .padding(LogicalEdges::xy(px(6.0), px(0.0)))
        .align_center()
        .gap(px(4.0), px(0.0))
        .overflow_hidden()
}

fn stream_slot_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .column()
        .width_percent(1.0)
        .flex_grow(1.0)
        .flex_basis(px(0.0))
        .min_height(px(0.0))
        .relative()
        .overflow_hidden();
    if shown { base } else { base.display_none() }
}

fn split_container_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .flex_grow(1.0)
        .flex_basis(px(0.0))
        .min_height(px(0.0))
        .overflow_hidden();
    if shown { base } else { base.display_none() }
}

fn split_lane_slot_layout() -> LayoutStyle {
    LayoutStyle::default()
        .column()
        .flex_grow(1.0)
        .flex_basis(px(0.0))
        .min_width(px(0.0))
        .height_percent(1.0)
        .min_height(px(0.0))
        .relative()
        .overflow_hidden()
}

fn single_price_col_layout() -> LayoutStyle {
    LayoutStyle::default()
        .flex_grow(1.1)
        .flex_basis(px(0.0))
        .min_width(px(0.0))
        .overflow_hidden()
}

fn single_amount_col_layout() -> LayoutStyle {
    LayoutStyle::default()
        .flex_grow(1.0)
        .flex_basis(px(0.0))
        .min_width(px(0.0))
        .overflow_hidden()
}

fn single_time_col_layout() -> LayoutStyle {
    LayoutStyle::default()
        .flex_grow(0.95)
        .flex_basis(px(0.0))
        .min_width(px(0.0))
        .overflow_hidden()
}

fn split_price_col_layout() -> LayoutStyle {
    LayoutStyle::default()
        .flex_grow(1.1)
        .flex_basis(px(0.0))
        .min_width(px(0.0))
        .overflow_hidden()
}

fn split_amount_col_layout() -> LayoutStyle {
    LayoutStyle::default()
        .flex_grow(1.0)
        .flex_basis(px(0.0))
        .min_width(px(0.0))
        .overflow_hidden()
}

fn split_time_col_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .flex_grow(0.85)
        .flex_basis(px(0.0))
        .min_width(px(0.0))
        .overflow_hidden();
    if shown { base } else { base.display_none() }
}

fn header_text_style(theme: &Theme, color: Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Meta, color);
    ts.align = align;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

fn pressure_text_style(theme: &Theme, color: Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(TextRole::NumericCompact, color);
    ts.align = align;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

pub fn price_column_label(meta: Option<&ListingDisplayMeta>, lang: &LanguageState) -> SmolStr {
    match meta.and_then(|m| m.quote_label.as_ref()) {
        Some(unit) => lang
            .translate()
            .format("widget.market_trades.price_with_unit", &[("unit", unit)]),
        None => lang.text("common.price"),
    }
}

pub fn amount_column_label(meta: Option<&ListingDisplayMeta>, lang: &LanguageState) -> SmolStr {
    let unit = meta.and_then(|m| match &m.quantity_unit {
        QuantityUnitLabel::Asset(code) => Some(code.clone()),
        QuantityUnitLabel::Contracts => Some(lang.text("widget.market_trades.contracts")),
        QuantityUnitLabel::OutcomeTokens => Some(lang.text("widget.market_trades.outcome_tokens")),
        QuantityUnitLabel::Unknown => None,
    });
    match unit {
        Some(unit) => lang
            .translate()
            .format("widget.market_trades.amount_with_unit", &[("unit", &unit)]),
        None => lang.text("common.amount"),
    }
}

pub fn notional_column_label(meta: Option<&ListingDisplayMeta>, lang: &LanguageState) -> SmolStr {
    match meta.and_then(|m| m.quote_label.as_ref()) {
        Some(unit) => lang
            .translate()
            .format("widget.market_trades.notional_with_unit", &[("unit", unit)]),
        None => lang.text("widget.market_trades.notional"),
    }
}

fn rects_close(a: LogicalRect, b: LogicalRect) -> bool {
    (a.origin.x.value() - b.origin.x.value()).abs() <= 0.25
        && (a.origin.y.value() - b.origin.y.value()).abs() <= 0.25
        && (a.size.width.value() - b.size.width.value()).abs() <= 0.25
        && (a.size.height.value() - b.size.height.value()).abs() <= 0.25
}

#[derive(Clone, Debug)]
pub struct HoverCardLabels {
    pub price: SmolStr,
    pub amount: SmolStr,
    pub notional: SmolStr,
    pub time: SmolStr,
    pub fills: SmolStr,
}

#[derive(Clone, Debug)]
pub struct HoverCardPayload {
    pub side: TradeSide,
    pub side_text: SmolStr,
    pub is_whale: bool,
    pub whale_badge_text: SmolStr,
    pub price: SmolStr,
    pub amount: SmolStr,
    pub notional: SmolStr,
    pub time: SmolStr,
    pub fills: SmolStr,
}

fn hover_badge_visual(theme: &Theme, side: TradeSide, shown: bool) -> VisualStyle {
    let col = theme.market_color(side == TradeSide::Buy);
    VisualStyle::default()
        .with_background(col.with_opacity(0.18))
        .with_radius(theme.radius.base)
        .with_opacity(if shown { 1.0 } else { 0.0 })
}

fn hover_header_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::CompactLabel, color);
    ts.align = TextAlign::Start;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

fn hover_badge_text_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::CompactLabel, color);
    ts.align = TextAlign::Center;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

fn hover_label_style(theme: &Theme) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Meta, theme.palette.text_muted);
    ts.align = TextAlign::Start;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

fn hover_value_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::NumericCompact, color);
    ts.align = TextAlign::End;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

fn mount_hover_metric_row(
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
            .height(px(18.0))
            .flex_shrink(0.0)
            .align_center()
            .justify_between()
            .gap(ui.theme.spacing.sm, px(0.0))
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
            .width(px(88.0))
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

pub struct MarketTradesHoverCard {
    handle: PersistentHoverCardHandle,
    side_node: NodeId,
    whale_badge_box: NodeId,
    whale_badge_text: NodeId,
    label_nodes: [NodeId; 5],
    value_nodes: [NodeId; 5],
    last_side: Option<TradeSide>,
    last_side_text: SmolStr,
    last_whale: bool,
    last_whale_text: SmolStr,
    last_labels: [SmolStr; 5],
    applied_labels: [SmolStr; 5],
    last_values: [SmolStr; 5],
}

impl MarketTradesHoverCard {
    pub fn mount(ui: &mut UiContext<'_>) -> Self {
        let theme = ui.theme.clone();
        let sp = theme.spacing;
        let side_col = theme.market_color(true);
        let lbl_ts = hover_label_style(&theme);
        let prim_ts = hover_value_style(&theme, theme.palette.text_primary);
        let sec_ts = hover_value_style(&theme, theme.palette.text_secondary);
        let price_ts = hover_value_style(&theme, side_col);

        let mut side_node_out = None;
        let mut badge_box_out = None;
        let mut badge_txt_out = None;
        let mut label_nodes_out = None;
        let mut value_nodes_out = None;

        let handle = HoverCard::cursor_follow()
            .width(px(HOVER_CARD_WIDTH_PX))
            .padding(LogicalEdges::xy(sp.md, sp.xs))
            .mount_persistent(ui, |c, root| {
                let head = c.mount_box(
                    root,
                    LayoutStyle::default()
                        .row()
                        .width_percent(1.0)
                        .height(px(20.0))
                        .flex_shrink(0.0)
                        .align_center()
                        .justify_between()
                        .gap(sp.xs, px(0.0))
                        .overflow_hidden(),
                    VisualStyle::default(),
                );
                c.window.set_pointer_transparent(head, true);
                c.set_a11y_hidden(head, true);

                let side_node = c.mount_text_styled(
                    head,
                    SmolStr::new_static(""),
                    hover_header_style(&theme, side_col),
                    LayoutStyle::default()
                        .flex_grow(1.0)
                        .flex_basis(px(0.0))
                        .min_width(px(0.0))
                        .overflow_hidden(),
                );
                c.window.set_pointer_transparent(side_node, true);
                c.set_a11y_hidden(side_node, true);

                let whale_badge_box = c.mount_box(
                    head,
                    LayoutStyle::default()
                        .row()
                        .width(px(48.0))
                        .height(px(16.0))
                        .flex_shrink(0.0)
                        .align_center()
                        .justify_center()
                        .overflow_hidden(),
                    hover_badge_visual(&theme, TradeSide::Buy, false),
                );
                c.window.set_pointer_transparent(whale_badge_box, true);
                c.set_a11y_hidden(whale_badge_box, true);

                let whale_badge_text = c.mount_text_styled(
                    whale_badge_box,
                    SmolStr::new_static(""),
                    hover_badge_text_style(&theme, side_col),
                    LayoutStyle::default()
                        .width_percent(1.0)
                        .min_width(px(0.0))
                        .overflow_hidden(),
                );
                c.window.set_pointer_transparent(whale_badge_text, true);
                c.set_a11y_hidden(whale_badge_text, true);

                let empty = SmolStr::new_static("");
                let (l0, v0) = mount_hover_metric_row(
                    c,
                    root,
                    empty.clone(),
                    empty.clone(),
                    &lbl_ts,
                    &price_ts,
                );
                let (l1, v1) = mount_hover_metric_row(
                    c,
                    root,
                    empty.clone(),
                    empty.clone(),
                    &lbl_ts,
                    &prim_ts,
                );
                let (l2, v2) = mount_hover_metric_row(
                    c,
                    root,
                    empty.clone(),
                    empty.clone(),
                    &lbl_ts,
                    &prim_ts,
                );
                let (l3, v3) =
                    mount_hover_metric_row(c, root, empty.clone(), empty.clone(), &lbl_ts, &sec_ts);
                let (l4, v4) =
                    mount_hover_metric_row(c, root, empty.clone(), empty, &lbl_ts, &sec_ts);

                side_node_out = Some(side_node);
                badge_box_out = Some(whale_badge_box);
                badge_txt_out = Some(whale_badge_text);
                label_nodes_out = Some([l0, l1, l2, l3, l4]);
                value_nodes_out = Some([v0, v1, v2, v3, v4]);
            });

        Self {
            handle,
            side_node: side_node_out.expect("side node"),
            whale_badge_box: badge_box_out.expect("whale badge box"),
            whale_badge_text: badge_txt_out.expect("whale badge text"),
            label_nodes: label_nodes_out.expect("label nodes"),
            value_nodes: value_nodes_out.expect("value nodes"),
            last_side: None,
            last_side_text: SmolStr::new_static(""),
            last_whale: false,
            last_whale_text: SmolStr::new_static(""),
            last_labels: std::array::from_fn(|_| SmolStr::new_static("")),
            applied_labels: std::array::from_fn(|_| SmolStr::new_static("")),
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

    pub fn update_labels(&mut self, window: &mut Window, theme: &Theme, labels: HoverCardLabels) {
        let next = [
            labels.price,
            labels.amount,
            labels.notional,
            labels.time,
            labels.fills,
        ];
        let lbl_ts = hover_label_style(theme);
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
        let side = self.last_side.unwrap_or(TradeSide::Buy);
        let side_col = theme.market_color(side == TradeSide::Buy);
        let _ = window.set_visual_style(
            self.whale_badge_box,
            hover_badge_visual(theme, side, self.last_whale),
        );
        window.set_text_content_paint_only(
            self.side_node,
            TextContent::styled(
                self.last_side_text.clone(),
                hover_header_style(theme, side_col),
            ),
        );
        window.set_text_content_paint_only(
            self.whale_badge_text,
            TextContent::styled(
                self.last_whale_text.clone(),
                hover_badge_text_style(theme, side_col),
            ),
        );
        let lbl_ts = hover_label_style(theme);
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
        let prim_ts = hover_value_style(theme, theme.palette.text_primary);
        let sec_ts = hover_value_style(theme, theme.palette.text_secondary);
        let price_ts = hover_value_style(theme, side_col);
        window.set_text_content_paint_only(
            self.value_nodes[0],
            TextContent::styled(self.last_values[0].clone(), price_ts),
        );
        window.set_text_content_paint_only(
            self.value_nodes[1],
            TextContent::styled(self.last_values[1].clone(), prim_ts.clone()),
        );
        window.set_text_content_paint_only(
            self.value_nodes[2],
            TextContent::styled(self.last_values[2].clone(), prim_ts),
        );
        window.set_text_content_paint_only(
            self.value_nodes[3],
            TextContent::styled(self.last_values[3].clone(), sec_ts.clone()),
        );
        window.set_text_content_paint_only(
            self.value_nodes[4],
            TextContent::styled(self.last_values[4].clone(), sec_ts),
        );
    }

    pub fn show(
        &mut self,
        ui: &mut UiContext<'_>,
        cursor: LogicalPoint,
        payload: HoverCardPayload,
    ) {
        let theme = ui.theme.clone();
        let lbl_ts = hover_label_style(&theme);
        for (idx, node) in self.label_nodes.into_iter().enumerate() {
            if self.applied_labels[idx] != self.last_labels[idx] {
                self.applied_labels[idx] = self.last_labels[idx].clone();
                ui.window.set_text_content_paint_only(
                    node,
                    TextContent::styled(self.last_labels[idx].clone(), lbl_ts.clone()),
                );
            }
        }
        let badge_text = if payload.is_whale {
            payload.whale_badge_text
        } else {
            SmolStr::new_static("")
        };

        let side_changed = self.last_side != Some(payload.side);
        let side_col = theme.market_color(payload.side == TradeSide::Buy);
        if side_changed || self.last_side_text != payload.side_text {
            self.last_side = Some(payload.side);
            self.last_side_text = payload.side_text.clone();
            ui.window.set_text_content_paint_only(
                self.side_node,
                TextContent::styled(payload.side_text, hover_header_style(&theme, side_col)),
            );
        }
        if side_changed || self.last_whale != payload.is_whale {
            self.last_whale = payload.is_whale;
            let _ = ui.window.set_visual_style(
                self.whale_badge_box,
                hover_badge_visual(&theme, payload.side, payload.is_whale),
            );
        }
        if side_changed || self.last_whale_text != badge_text {
            self.last_whale_text = badge_text.clone();
            ui.window.set_text_content_paint_only(
                self.whale_badge_text,
                TextContent::styled(badge_text, hover_badge_text_style(&theme, side_col)),
            );
        }
        let vals = [
            (payload.price, side_col),
            (payload.amount, theme.palette.text_primary),
            (payload.notional, theme.palette.text_primary),
            (payload.time, theme.palette.text_secondary),
            (payload.fills, theme.palette.text_secondary),
        ];
        for (idx, (text, col)) in vals.into_iter().enumerate() {
            if (idx == 0 && side_changed) || self.last_values[idx] != text {
                self.last_values[idx] = text.clone();
                ui.window.set_text_content_paint_only(
                    self.value_nodes[idx],
                    TextContent::styled(text, hover_value_style(&theme, col)),
                );
            }
        }

        self.handle.show_at_point(ui.window, cursor, None, &theme);
    }

    pub fn move_to(&mut self, window: &mut Window, cursor: LogicalPoint, theme: &Theme) {
        self.handle.move_to(window, cursor, theme);
    }

    pub fn hide(&mut self, window: &mut Window, theme: &Theme) {
        self.handle.hide(window, theme);
    }

    pub fn unmount(&mut self, window: &mut Window) {
        self.handle.unmount(window);
    }
}

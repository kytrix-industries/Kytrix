use std::{cell::RefCell, rc::Rc};

use data_core::decimal::{Decimal, format_decimal_places};
use i18n::t;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    animation::{PropertyKind, SpringConfig, TransitionCurve},
    app::Window,
    color::Color,
    context::UiContext,
    controls::{
        button::{SegmentedControl, SegmentedControlHandle, SegmentedOption},
        icon::{Icon, IconName},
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
    theme::{ControlSize, IconSize, TextRole, Theme},
    tree::NodeId,
};
use widget::{
    market_glyph::{MarketModeGlyph, MarketModeGlyphHandle, MarketModeGlyphKind},
    services::LanguageState,
};

use crate::{
    book::{
        BookSide, GroupedBookSnapshot, GroupedLevel, ListingDisplayMeta, QuantityUnitLabel,
        TickDirection, format_ratio_percent,
    },
    config::{OrderBookDisplayMode, OrderBookTabConfig},
    depth::DepthLadder,
    flash::{
        DEPTH_BAR_FLASH_PEAK_OPACITY, DEPTH_BAR_REST_OPACITY, DEPTH_FLASH_DURATION_S,
        DepthFlashTracker, SlotFlashAction,
    },
    grouping::{StepLadder, format_step_text},
};

pub const TOP_TOOLBAR_HEIGHT_PX: f32 = 32.0;
pub const HEADER_HEIGHT_PX: f32 = 24.0;
pub const MID_BAR_HEIGHT_PX: f32 = 32.0;
pub const IMBALANCE_BAR_HEIGHT_PX: f32 = 32.0;
const FIXED_BODY_CHROME_PX: f32 = TOP_TOOLBAR_HEIGHT_PX
    + 1.0
    + HEADER_HEIGHT_PX
    + 1.0
    + 1.0
    + MID_BAR_HEIGHT_PX
    + 1.0
    + 1.0
    + IMBALANCE_BAR_HEIGHT_PX;
const BANNER_ALLOWANCE_PX: f32 = 44.0;
const IMBALANCE_BAR_HEIGHT_INNER_PX: f32 = 6.0;
const IMBALANCE_GAP_PX: f32 = 1.5;
const IMBALANCE_LABEL_WIDTH_PX: f32 = 44.0;
const HOVER_CARD_WIDTH_PX: f32 = 224.0;
const DEPTH_SPRING_MIN_DELTA_PX: f32 = 4.0;
const IMBALANCE_SPRING_STIFFNESS: f64 = 300.0;

fn pixel_spring(stiffness: f64) -> TransitionCurve {
    let mut cfg = SpringConfig::critical(stiffness, 1.0);
    cfg.rest_displacement = 0.35;
    cfg.rest_velocity = 4.0;
    TransitionCurve::Spring(cfg)
}

#[derive(Clone, Copy, Debug)]
pub enum ViewAction {
    SelectDisplayMode(OrderBookDisplayMode),
    SelectPriceStep(Decimal),
    SelectWindowSize(usize),
    Scrolled(BookSide, f32),
    HoverRow(BookSide, Option<(usize, LogicalPoint)>),
    HoverMove(BookSide, LogicalPoint),
}

#[derive(Clone, Copy)]
pub struct ToolbarSyncParams<'a> {
    pub config: &'a OrderBookTabConfig,
    pub ladder: StepLadder,
    pub active_step: Option<Decimal>,
    pub depth_ladder: DepthLadder,
    pub active_window: usize,
    pub disabled: bool,
    pub force: bool,
}

#[derive(Clone, Copy)]
struct SideSyncFlags {
    step_places: u32,
    qty_places: u32,
    now_s: f64,
    allow_flash: bool,
    snap_widths: bool,
    reduce_motion: bool,
    force_styles: bool,
}

#[derive(Clone, Copy)]
pub struct SyncBookParams {
    pub allow_flash: bool,
    pub snap_widths: bool,
    pub force_styles: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HoverTarget {
    pub side: BookSide,
    pub rank: usize,
    pub visible_slot: usize,
}

struct OrderBookRowCtx<'a> {
    vp_rect: LogicalRect,
    hide_partial_edges: bool,
    step_places: u32,
    qty_places: u32,
    bar_inset: f32,
    snap_widths: bool,
    reduce_motion: bool,
    force_styles: bool,
    flash_start: usize,
    flash_actions: &'a [SlotFlashAction],
}

struct OrderBookRowSlot<const IS_BID: bool> {
    row_node: NodeId,
    content_row: NodeId,
    fill: RowFillHandle,
    flash: RowFlashHandle,
    price: RetainedTextHandle,
    amount: RetainedTextHandle,
    total: RetainedTextHandle,
    bound_price: Option<Decimal>,
    last_amount: Option<Decimal>,
    last_total: Option<Decimal>,
    last_price_text: SmolStr,
    last_amount_text: SmolStr,
    last_step_places: u32,
    last_qty_places: u32,
    a11y_dirty: bool,
    content_visible: bool,
    flash_at_rest: bool,
    bar_initialized: bool,
}

impl<const IS_BID: bool> OrderBookRowSlot<IS_BID> {
    const fn bar_node(&self) -> NodeId {
        self.fill.node()
    }

    const fn is_content_visible(&self) -> bool {
        self.content_visible
    }
}

impl<const IS_BID: bool> RowSlot for OrderBookRowSlot<IS_BID> {
    type Item<'a> = &'a GroupedLevel;
    type Context<'a> = OrderBookRowCtx<'a>;

    fn mount_slot(ctx: &mut UiContext<'_>, host: RowSlotHost) -> Self {
        let side_col = ctx.theme.market_color(IS_BID);
        let fill = RowFill::new(side_col)
            .anchor(RowFillAnchor::Trailing)
            .inset_y(px(row_inset_logical(ctx.window)))
            .min_width(2.0)
            .spring_min_delta(DEPTH_SPRING_MIN_DELTA_PX)
            .gradient(true)
            .gradient_opacities(Some((0.06, 0.34)))
            .mount(ctx, host.backdrop_slot.fill_host);
        let flash = RowFlashHandle::bind_existing(fill.node());
        ctx.window
            .set_motion_scalar(fill.node(), PropertyKind::Opacity, 0.0);

        let content_row = ctx.mount_box(
            host.row_node,
            data_row_content_layout(),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(content_row, true);
        ctx.set_a11y_hidden(content_row, true);

        let price = RetainedText::new(RetainedTextMode::FixedBox, TextRole::Numeric, side_col)
            .align(TextAlign::Start)
            .tabular(true)
            .wrap(TextWrap::NoWrap)
            .overflow(TextOverflow::Clip)
            .layout(price_col_layout())
            .pointer_transparent(true)
            .a11y_hidden(true)
            .mount(ctx, content_row, "");

        let amount = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::Numeric,
            ctx.theme.palette.text_primary,
        )
        .align(TextAlign::End)
        .tabular(true)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Clip)
        .layout(amount_col_layout())
        .pointer_transparent(true)
        .a11y_hidden(true)
        .mount(ctx, content_row, "");

        let total = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::Numeric,
            ctx.theme.palette.text_muted,
        )
        .align(TextAlign::End)
        .tabular(true)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Clip)
        .layout(total_col_layout())
        .pointer_transparent(true)
        .a11y_hidden(true)
        .mount(ctx, content_row, "");

        Self {
            row_node: host.row_node,
            content_row,
            fill,
            flash,
            price,
            amount,
            total,
            bound_price: None,
            last_amount: None,
            last_total: None,
            last_price_text: SmolStr::new_static(""),
            last_amount_text: SmolStr::new_static(""),
            last_step_places: u32::MAX,
            last_qty_places: u32::MAX,
            a11y_dirty: false,
            content_visible: true,
            flash_at_rest: false,
            bar_initialized: false,
        }
    }

    fn bind_slot(
        &mut self,
        ctx: &mut UiContext<'_>,
        meta: &RowBindMeta,
        level: Self::Item<'_>,
        user: &mut Self::Context<'_>,
    ) {
        let vp_top = user.vp_rect.origin.y.0;
        let vp_bot = vp_top + user.vp_rect.size.height.0;
        let has_rect = user.vp_rect.size.width.0 > 1.0 && user.vp_rect.size.height.0 > 1.0;
        let clipped = user.hide_partial_edges
            && has_rect
            && (meta.row_rect[1] < vp_top - 0.5
                || meta.row_rect[1] + meta.row_rect[3] > vp_bot + 0.5);

        if clipped {
            if self.content_visible {
                ctx.window
                    .set_motion_scalar(self.content_row, PropertyKind::Opacity, 0.0);
                self.content_visible = false;
            }
            self.fill.hide(ctx.window);
            if self.flash_at_rest || self.bar_initialized {
                self.flash.reset(ctx.window, 0.0);
                self.flash_at_rest = false;
                self.bar_initialized = false;
            }
            return;
        }

        if !self.content_visible {
            ctx.window
                .set_motion_scalar(self.content_row, PropertyKind::Opacity, 1.0);
            self.content_visible = true;
        }

        let price_dirty = user.force_styles
            || self.bound_price != Some(level.price)
            || self.last_step_places != user.step_places;
        let amount_dirty = user.force_styles
            || self.last_amount != Some(level.amount)
            || self.last_qty_places != user.qty_places;
        let total_dirty = user.force_styles
            || self.last_total != Some(level.total)
            || self.last_qty_places != user.qty_places;

        if price_dirty {
            let text = format_decimal_places(level.price, user.step_places);
            self.last_price_text = text.clone();
            let _ = self.price.set_text(ctx.window, text.as_str());
            self.bound_price = Some(level.price);
            self.last_step_places = user.step_places;
            self.a11y_dirty = true;
        }
        if amount_dirty {
            let text = format_decimal_places(level.amount, user.qty_places);
            self.last_amount_text = text.clone();
            let _ = self.amount.set_dimmed_decimal(
                ctx.window,
                text.as_str(),
                ctx.theme.palette.text_primary,
                ctx.theme.palette.text_dim,
            );
            self.last_amount = Some(level.amount);
            self.a11y_dirty = true;
        }
        if total_dirty {
            let text = format_decimal_places(level.total, user.qty_places);
            let _ = self.total.set_text(ctx.window, text.as_str());
            self.last_total = Some(level.total);
        }
        self.last_qty_places = user.qty_places;

        if ctx.window.is_a11y_active() && self.a11y_dirty {
            let side_prefix = if IS_BID { "Bid" } else { "Ask" };
            ctx.window.set_a11y(
                self.row_node,
                accesskit::Role::ListItem,
                format_smolstr!(
                    "{side_prefix} {} {}",
                    self.last_price_text,
                    self.last_amount_text
                ),
                None,
            );
            self.a11y_dirty = false;
        }

        if has_rect {
            self.fill.set_inset_y(user.bar_inset);
            let ratio = if level.depth_ratio.is_finite() && level.depth_ratio > 0.0 {
                clamp_f32(level.depth_ratio, 0.002, 1.0)
            } else {
                0.0
            };
            let animate = !user.snap_widths
                && !user.reduce_motion
                && meta.slot_reused
                && self.bar_initialized;
            self.fill
                .sync_geometry(ctx.window, meta.row_rect, ratio, animate);
            self.bar_initialized = true;

            let action = if meta.row_index >= user.flash_start {
                user.flash_actions
                    .get(meta.row_index - user.flash_start)
                    .copied()
                    .unwrap_or(SlotFlashAction::EnsureRest)
            } else {
                SlotFlashAction::EnsureRest
            };
            match action {
                SlotFlashAction::TriggerFresh => {
                    self.flash.trigger(
                        ctx.window,
                        None,
                        RowFlashSpec {
                            peak_opacity: DEPTH_BAR_FLASH_PEAK_OPACITY,
                            rest_opacity: DEPTH_BAR_REST_OPACITY,
                            duration_s: DEPTH_FLASH_DURATION_S,
                        },
                    );
                    self.flash_at_rest = false;
                }
                SlotFlashAction::KeepRunning => {
                    self.flash_at_rest = false;
                }
                SlotFlashAction::TransferRemaining {
                    from_opacity,
                    remaining_s,
                } => {
                    self.flash.trigger(
                        ctx.window,
                        None,
                        RowFlashSpec {
                            peak_opacity: from_opacity,
                            rest_opacity: DEPTH_BAR_REST_OPACITY,
                            duration_s: remaining_s,
                        },
                    );
                    self.flash_at_rest = false;
                }
                SlotFlashAction::EnsureRest => {
                    if !self.flash_at_rest {
                        self.flash.reset(ctx.window, DEPTH_BAR_REST_OPACITY);
                        self.flash_at_rest = true;
                    }
                }
            }
        } else {
            self.fill.hide(ctx.window);
            if self.flash_at_rest || self.bar_initialized {
                self.flash.reset(ctx.window, 0.0);
                self.flash_at_rest = false;
                self.bar_initialized = false;
            }
        }
    }

    fn deactivate_slot(&mut self, window: &mut Window) {
        self.bound_price = None;
        self.last_amount = None;
        self.last_total = None;
        self.last_price_text = SmolStr::new_static("");
        self.last_amount_text = SmolStr::new_static("");
        self.a11y_dirty = false;
        self.bar_initialized = false;
        self.flash_at_rest = false;
        self.fill.hide(window);
        self.flash.reset(window, 0.0);
        let _ = self.price.set_text(window, "");
        let _ = self.amount.set_text(window, "");
        let _ = self.total.set_text(window, "");
    }

    fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        let side_col = theme.market_color(IS_BID);
        self.fill.set_color(window, side_col);
        self.price.sync_theme(window, theme, side_col);
        self.amount
            .sync_theme(window, theme, theme.palette.text_primary);
        self.total
            .sync_theme(window, theme, theme.palette.text_muted);
        self.amount.invalidate_style();
        self.last_amount = None;
    }
}

struct SideList<const IS_BID: bool> {
    slot: NodeId,
    list: VirtualListHandle<Decimal, OrderBookRowSlot<IS_BID>>,
    shown: bool,
    last_rect: LogicalRect,
    last_logical_row_h: f32,
    last_eff_row_h: f32,
    keys_scratch: Vec<Decimal>,
    prev_prices_scratch: Vec<Option<Decimal>>,
    flash_scratch: Vec<SlotFlashAction>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ToolbarSignature {
    disabled: bool,
    ladder: StepLadder,
    active_step: Option<Decimal>,
    depth_ladder: DepthLadder,
    active_window: usize,
    locale: i18n::locale::Locale,
}

pub struct OrderBookView {
    body_root: NodeId,
    top_toolbar: NodeId,
    top_right: NodeId,
    header_price: NodeId,
    header_amount: NodeId,
    header_total: NodeId,
    divider_top: NodeId,
    asks: SideList<false>,
    mid_divider_top: NodeId,
    mid_bar: NodeId,
    mid_divider_bottom: NodeId,
    mid_price_node: NodeId,
    mid_arrow_node: NodeId,
    spread_node: NodeId,
    bids: SideList<true>,
    imbalance_bar: NodeId,
    bid_pct_node: NodeId,
    imbalance_track: NodeId,
    imbalance_bid_bar: NodeId,
    imbalance_ask_bar: NodeId,
    ask_pct_node: NodeId,
    mode_seg_slot: NodeId,
    mode_seg: SegmentedControlHandle,
    mode_glyphs: [MarketModeGlyphHandle; 3],
    active_mode: OrderBookDisplayMode,
    last_mid_text: SmolStr,
    last_mid_dir: TickDirection,
    last_mid_raw: Option<(
        Option<Decimal>,
        Option<Decimal>,
        u32,
        TickDirection,
        i18n::locale::Locale,
    )>,
    last_spread_text: SmolStr,
    last_bid_pct_text: SmolStr,
    last_ask_pct_text: SmolStr,
    last_ratio_tenths: Option<(i32, i32)>,
    last_header_texts: (SmolStr, SmolStr, SmolStr),
    last_imbalance_rect: LogicalRect,
    imbalance_initialized: bool,
    imbalance_bid_w: f32,
    imbalance_ask_x: f32,
    imbalance_ask_w: f32,
    last_toolbar_sig: Option<ToolbarSignature>,
    toolbar_rebuilds: u64,
    actions: Rc<RefCell<Vec<ViewAction>>>,
}

impl OrderBookView {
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
            accesskit::Role::Table,
            lang.text("widget.order_book.book"),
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
            OrderBookDisplayMode::Both,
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

        let header_row = ui.mount_box(body_root, header_row_layout(), VisualStyle::default());
        let muted = ui.theme.palette.text_muted;
        let header_price = ui.mount_text_styled(
            header_row,
            lang.text("common.price"),
            header_text_style(&ui.theme, muted, TextAlign::Start),
            price_col_layout(),
        );
        ui.set_a11y(
            header_price,
            accesskit::Role::ColumnHeader,
            lang.text("common.price"),
            None,
        );
        let header_amount = ui.mount_text_styled(
            header_row,
            lang.text("common.amount"),
            header_text_style(&ui.theme, muted, TextAlign::End),
            amount_col_layout(),
        );
        ui.set_a11y(
            header_amount,
            accesskit::Role::ColumnHeader,
            lang.text("common.amount"),
            None,
        );
        let header_total = ui.mount_text_styled(
            header_row,
            SmolStr::new_static("Total"),
            header_text_style(&ui.theme, muted, TextAlign::End),
            total_col_layout(),
        );
        ui.set_a11y(
            header_total,
            accesskit::Role::ColumnHeader,
            SmolStr::new_static("Total"),
            None,
        );

        let divider_top = ui.mount_box(
            body_root,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(divider_color),
        );

        let asks = mount_side_list::<false>(ui, body_root, Rc::clone(&actions));

        let mid_divider_top = ui.mount_box(
            body_root,
            divider_layout(true),
            VisualStyle::default().with_background(divider_color),
        );

        let mid_bar = ui.mount_box(
            body_root,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(MID_BAR_HEIGHT_PX))
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(px(10.0), px(0.0)))
                .align_center()
                .justify_between()
                .gap(px(8.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ui.set_a11y(
            mid_bar,
            accesskit::Role::Status,
            SmolStr::new_static("Mid price"),
            Some(SmolStr::new_static("--")),
        );

        let mid_left = ui.mount_box(
            mid_bar,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(6.0), px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let mid_price_node = ui.mount_text_styled(
            mid_left,
            SmolStr::new_static("--"),
            mid_price_style(&ui.theme, ui.theme.palette.text_primary),
            LayoutStyle::default().flex_shrink(0.0),
        );
        let mid_arrow_node = Icon::new(IconName::Minus)
            .size(IconSize::Xs.px())
            .color(ui.theme.palette.text_muted)
            .mount(ui, mid_left);
        let spread_node = ui.mount_text_styled(
            mid_bar,
            SmolStr::new_static(""),
            spread_style(&ui.theme),
            LayoutStyle::default().flex_shrink(0.0),
        );

        let mid_divider_bottom = ui.mount_box(
            body_root,
            divider_layout(true),
            VisualStyle::default().with_background(divider_color),
        );

        let bids = mount_side_list::<true>(ui, body_root, Rc::clone(&actions));

        let (imbalance_bar, imbalance_left, imbalance_right) =
            PaneFooter::new().mount(ui, body_root);
        ui.set_a11y(
            imbalance_bar,
            accesskit::Role::Meter,
            SmolStr::new_static("Order book imbalance"),
            Some(SmolStr::new_static("50.0% / 50.0%")),
        );

        let bid_pct_node = ui.mount_text_styled(
            imbalance_left,
            SmolStr::new_static("50.0%"),
            imbalance_text_style(&ui.theme, ui.theme.market_color(true), TextAlign::Start),
            LayoutStyle::default()
                .width(px(IMBALANCE_LABEL_WIDTH_PX))
                .flex_shrink(0.0)
                .overflow_hidden(),
        );

        let imbalance_track = ui.mount_box(
            imbalance_left,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .flex_basis(px(0.0))
                .min_width(px(24.0))
                .height(px(IMBALANCE_BAR_HEIGHT_INNER_PX))
                .relative()
                .overflow_hidden(),
            VisualStyle::default()
                .with_background(ui.theme.palette.divider)
                .with_radius(ui.theme.radius.base),
        );
        ui.window.set_pointer_transparent(imbalance_track, true);
        let imbalance_bid_bar =
            mount_imbalance_segment(ui, imbalance_track, ui.theme.market_color(true));
        let imbalance_ask_bar =
            mount_imbalance_segment(ui, imbalance_track, ui.theme.market_color(false));

        let ask_pct_node = ui.mount_text_styled(
            imbalance_right,
            SmolStr::new_static("50.0%"),
            imbalance_text_style(&ui.theme, ui.theme.market_color(false), TextAlign::End),
            LayoutStyle::default()
                .width(px(IMBALANCE_LABEL_WIDTH_PX))
                .flex_shrink(0.0)
                .overflow_hidden(),
        );

        Self {
            body_root,
            top_toolbar,
            top_right,
            header_price,
            header_amount,
            header_total,
            divider_top,
            asks,
            mid_divider_top,
            mid_bar,
            mid_divider_bottom,
            mid_price_node,
            mid_arrow_node,
            spread_node,
            bids,
            imbalance_bar,
            bid_pct_node,
            imbalance_track,
            imbalance_bid_bar,
            imbalance_ask_bar,
            ask_pct_node,
            mode_seg_slot,
            mode_seg,
            mode_glyphs,
            active_mode: OrderBookDisplayMode::Both,
            last_mid_text: SmolStr::new_static("--"),
            last_mid_dir: TickDirection::Flat,
            last_mid_raw: None,
            last_spread_text: SmolStr::new_static(""),
            last_bid_pct_text: SmolStr::new_static("50.0%"),
            last_ask_pct_text: SmolStr::new_static("50.0%"),
            last_ratio_tenths: None,
            last_header_texts: (
                lang.text("common.price"),
                lang.text("common.amount"),
                SmolStr::new_static("Total"),
            ),
            last_imbalance_rect: LogicalRect::ZERO,
            imbalance_initialized: false,
            imbalance_bid_w: 0.0,
            imbalance_ask_x: 0.0,
            imbalance_ask_w: 0.0,
            last_toolbar_sig: None,
            toolbar_rebuilds: 0,
            actions,
        }
    }

    pub const fn toolbar_rebuilds(&self) -> u64 {
        self.toolbar_rebuilds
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

    pub const fn mode_segmented_node(&self) -> NodeId {
        self.mode_seg.root()
    }

    pub fn mode_button_node(&self, mode: OrderBookDisplayMode) -> NodeId {
        let buttons = self.mode_seg.buttons();
        buttons[mode_index(mode).min(buttons.len().saturating_sub(1))]
    }

    pub fn mode_glyph_node(&self, mode: OrderBookDisplayMode) -> NodeId {
        self.mode_glyphs[mode_index(mode)].node()
    }

    pub const fn mid_bar(&self) -> NodeId {
        self.mid_bar
    }

    pub const fn imbalance_bid_bar(&self) -> NodeId {
        self.imbalance_bid_bar
    }

    pub const fn imbalance_ask_bar(&self) -> NodeId {
        self.imbalance_ask_bar
    }

    pub fn side_viewport_node(&self, side: BookSide) -> NodeId {
        match side {
            BookSide::Ask => self.asks.list.root(),
            BookSide::Bid => self.bids.list.root(),
        }
    }

    pub fn is_side_scrollbar_visible(&self, side: BookSide) -> bool {
        match side {
            BookSide::Ask => self.asks.shown && self.asks.list.is_scrollbar_visible(),
            BookSide::Bid => self.bids.shown && self.bids.list.is_scrollbar_visible(),
        }
    }

    pub fn side_scroll_y(&self, side: BookSide) -> f32 {
        match side {
            BookSide::Ask => self.asks.list.scroll_y(),
            BookSide::Bid => self.bids.list.scroll_y(),
        }
    }

    pub fn reset_scroll(&mut self, window: &mut Window) {
        self.asks.list.set_scroll_y(window, 0.0);
        self.bids.list.set_scroll_y(window, 0.0);
    }

    pub fn side_bar_node(&self, side: BookSide, slot: usize) -> Option<NodeId> {
        match side {
            BookSide::Ask => self
                .asks
                .list
                .slot_for_visible(slot)
                .filter(|s| s.is_content_visible())
                .map(OrderBookRowSlot::bar_node),
            BookSide::Bid => self
                .bids
                .list
                .slot_for_visible(slot)
                .filter(|s| s.is_content_visible())
                .map(OrderBookRowSlot::bar_node),
        }
    }

    pub fn side_row_node(&self, side: BookSide, slot: usize) -> Option<NodeId> {
        match side {
            BookSide::Ask => self
                .asks
                .list
                .slot_for_visible(slot)
                .filter(|s| s.is_content_visible())
                .map(|s| s.row_node),
            BookSide::Bid => self
                .bids
                .list
                .slot_for_visible(slot)
                .filter(|s| s.is_content_visible())
                .map(|s| s.row_node),
        }
    }

    pub fn hover_nodes(&self, side: BookSide) -> (NodeId, NodeId, NodeId) {
        match side {
            BookSide::Ask => self.asks.list.hover_overlay_nodes(),
            BookSide::Bid => self.bids.list.hover_overlay_nodes(),
        }
    }

    pub fn set_display_mode(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        mode: OrderBookDisplayMode,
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
        let show_asks = mode.shows_asks();
        let show_bids = mode.shows_bids();
        if self.asks.shown != show_asks {
            self.asks.shown = show_asks;
            let _ = window.set_layout_style(self.asks.slot, side_slot_layout(show_asks));
            let _ = window.set_layout_style(self.mid_divider_top, divider_layout(show_asks));
            if !show_asks {
                self.asks.list.clear_content(window);
            }
        }
        if self.bids.shown != show_bids {
            self.bids.shown = show_bids;
            let _ = window.set_layout_style(self.bids.slot, side_slot_layout(show_bids));
            let _ = window.set_layout_style(self.mid_divider_bottom, divider_layout(show_bids));
            if !show_bids {
                self.bids.list.clear_content(window);
            }
        }
    }

    pub fn sync_toolbar(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        params: ToolbarSyncParams<'_>,
    ) {
        self.set_display_mode(ui.window, &ui.theme, params.config.display_mode);
        let active_step = params.active_step.map(|s| s.normalize());
        let sig = ToolbarSignature {
            disabled: params.disabled,
            ladder: params.ladder,
            active_step,
            depth_ladder: params.depth_ladder,
            active_window: params.active_window,
            locale: lang.current(),
        };
        if !params.force && self.last_toolbar_sig == Some(sig) {
            return;
        }
        self.last_toolbar_sig = Some(sig);
        self.toolbar_rebuilds = self.toolbar_rebuilds.wrapping_add(1);
        ui.clear_children(self.top_right);

        let ladder = params.ladder;
        let price_options: Vec<SelectOption> = if ladder.is_empty() {
            vec![SelectOption::new("--", "--")]
        } else {
            ladder
                .as_slice()
                .iter()
                .map(|&step| {
                    let label = format_step_text(step);
                    SelectOption::new(label.clone(), label)
                })
                .collect()
        };
        let price_selected = if ladder.is_empty() {
            Some(0)
        } else {
            active_step
                .and_then(|step| ladder.position(step))
                .or(Some(0))
        };
        let price_current_label = price_selected
            .and_then(|idx| price_options.get(idx))
            .map(|o| o.label.clone())
            .unwrap_or_else(|| SmolStr::new_static("--"));

        let q_price = Rc::clone(&self.actions);
        let price_trigger = Select::new(price_options, price_selected)
            .size(ControlSize::Xs)
            .fit_content(true)
            .popup_min_width(px(84.0))
            .popup_side(PopupSide::Bottom)
            .popup_align(PopupAlign::End)
            .disabled(params.disabled || ladder.is_empty())
            .mount_with(ui, self.top_right, move |idx| {
                if let Some(step) = ladder.get(idx) {
                    q_price.borrow_mut().push(ViewAction::SelectPriceStep(step));
                }
            });
        ui.set_a11y(
            price_trigger.root(),
            accesskit::Role::ComboBox,
            format_smolstr!(
                "{}: {price_current_label}",
                lang.text("widget.order_book.price_grouping")
            ),
            Some(price_current_label),
        );

        let depth_ladder = params.depth_ladder;
        let window_options: Vec<SelectOption> = if depth_ladder.is_empty() {
            vec![SelectOption::new("--", "--")]
        } else {
            depth_ladder
                .iter()
                .map(|count| {
                    let label = t!(lang.translate(), "widget.order_book.rows", count = count);
                    SelectOption::new(format_smolstr!("{count}"), label)
                })
                .collect()
        };
        let window_selected = if depth_ladder.is_empty() {
            Some(0)
        } else {
            depth_ladder.position(params.active_window).or(Some(0))
        };
        let window_current_label = window_selected
            .and_then(|idx| window_options.get(idx))
            .map(|o| o.label.clone())
            .unwrap_or_else(|| SmolStr::new_static("--"));

        let q_window = Rc::clone(&self.actions);
        let window_trigger = Select::new(window_options, window_selected)
            .size(ControlSize::Xs)
            .fit_content(true)
            .popup_min_width(px(88.0))
            .popup_side(PopupSide::Bottom)
            .popup_align(PopupAlign::End)
            .disabled(params.disabled || depth_ladder.is_empty())
            .mount_with(ui, self.top_right, move |idx| {
                if let Some(count) = depth_ladder.get(idx) {
                    q_window
                        .borrow_mut()
                        .push(ViewAction::SelectWindowSize(count));
                }
            });
        ui.set_a11y(
            window_trigger.root(),
            accesskit::Role::ComboBox,
            format_smolstr!(
                "{}: {window_current_label}",
                lang.text("widget.order_book.visible_rows")
            ),
            Some(window_current_label),
        );
    }

    pub fn sync_header(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        meta: Option<&ListingDisplayMeta>,
        force_style: bool,
    ) {
        let tr = lang.translate();
        let (price_label, amount_label, total_label) = match meta {
            Some(m) => {
                let unit_text = match &m.amount_unit {
                    QuantityUnitLabel::Asset(code) => code.clone(),
                    QuantityUnitLabel::Contracts => lang.text("widget.order_book.contracts_unit"),
                    QuantityUnitLabel::OutcomeTokens => {
                        lang.text("widget.order_book.outcome_tokens_unit")
                    }
                };
                (
                    t!(
                        tr,
                        "widget.order_book.price_with_unit",
                        unit = m.quote_label
                    ),
                    t!(tr, "widget.order_book.amount_with_unit", unit = unit_text),
                    t!(tr, "widget.order_book.total_with_unit", unit = unit_text),
                )
            }
            None => (
                lang.text("common.price"),
                lang.text("common.amount"),
                SmolStr::new_static("Total"),
            ),
        };
        let muted = theme.palette.text_muted;
        if force_style || self.last_header_texts.0 != price_label {
            self.last_header_texts.0 = price_label.clone();
            window.set_text_content_paint_only(
                self.header_price,
                TextContent::styled(
                    price_label.clone(),
                    header_text_style(theme, muted, TextAlign::Start),
                ),
            );
            window.set_a11y(
                self.header_price,
                accesskit::Role::ColumnHeader,
                price_label,
                None,
            );
        }
        if force_style || self.last_header_texts.1 != amount_label {
            self.last_header_texts.1 = amount_label.clone();
            window.set_text_content_paint_only(
                self.header_amount,
                TextContent::styled(
                    amount_label.clone(),
                    header_text_style(theme, muted, TextAlign::End),
                ),
            );
            window.set_a11y(
                self.header_amount,
                accesskit::Role::ColumnHeader,
                amount_label,
                None,
            );
        }
        if force_style || self.last_header_texts.2 != total_label {
            self.last_header_texts.2 = total_label.clone();
            window.set_text_content_paint_only(
                self.header_total,
                TextContent::styled(
                    total_label.clone(),
                    header_text_style(theme, muted, TextAlign::End),
                ),
            );
            window.set_a11y(
                self.header_total,
                accesskit::Role::ColumnHeader,
                total_label,
                None,
            );
        }
    }

    pub fn apply_theme_and_locale(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        meta: Option<&ListingDisplayMeta>,
    ) {
        let theme = ui.theme.clone();
        let divider_color = theme.palette.divider;
        ui.set_a11y(
            self.body_root,
            accesskit::Role::Table,
            lang.text("widget.order_book.book"),
            None,
        );
        ui.set_visual_style(
            self.divider_top,
            VisualStyle::default().with_background(divider_color),
        );
        ui.set_visual_style(
            self.mid_divider_top,
            VisualStyle::default().with_background(divider_color),
        );
        ui.set_visual_style(
            self.mid_divider_bottom,
            VisualStyle::default().with_background(divider_color),
        );
        ui.set_visual_style(self.mid_bar, VisualStyle::default());
        ui.set_visual_style(
            self.imbalance_track,
            VisualStyle::default()
                .with_background(divider_color)
                .with_radius(theme.radius.base),
        );
        ui.set_visual_style(
            self.imbalance_bid_bar,
            VisualStyle::default()
                .with_background(theme.market_color(true))
                .with_radius(theme.radius.base),
        );
        ui.set_visual_style(
            self.imbalance_ask_bar,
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

        let row_h = logical_row_height(&theme);
        let scale = ui.window.scale().value();
        self.asks
            .list
            .set_row_extent(RowExtent::Uniform(row_h), scale);
        self.asks.list.sync_theme(ui.window, &theme);
        self.asks
            .list
            .set_hover_color(ui.window, theme.market_color(false));
        self.bids
            .list
            .set_row_extent(RowExtent::Uniform(row_h), scale);
        self.bids.list.sync_theme(ui.window, &theme);
        self.bids
            .list
            .set_hover_color(ui.window, theme.market_color(true));

        self.last_mid_raw = None;
        self.last_ratio_tenths = None;
        self.sync_header(ui.window, &theme, lang, meta, true);
        ui.window.set_text_content_paint_only(
            self.bid_pct_node,
            TextContent::styled(
                self.last_bid_pct_text.clone(),
                imbalance_text_style(&theme, theme.market_color(true), TextAlign::Start),
            ),
        );
        ui.window.set_text_content_paint_only(
            self.ask_pct_node,
            TextContent::styled(
                self.last_ask_pct_text.clone(),
                imbalance_text_style(&theme, theme.market_color(false), TextAlign::End),
            ),
        );
    }

    pub fn compute_side_capacities(
        &self,
        window: &Window,
        theme: &Theme,
        window_size: usize,
        has_banner: bool,
    ) -> (usize, usize) {
        let logical_h = logical_row_height(theme);
        let dpr = window.scale().value().max(1.0);
        let row_phys_h = scale_logical_length(logical_h, dpr).max(1.0);
        let eff_row_h = row_phys_h / dpr;
        let asks_h = if self.active_mode.shows_asks() {
            window.node_screen_rect(self.asks.slot).size.height.value()
        } else {
            0.0
        };
        let bids_h = if self.active_mode.shows_bids() {
            window.node_screen_rect(self.bids.slot).size.height.value()
        } else {
            0.0
        };
        let has_measured = (self.active_mode.shows_asks() && asks_h > 1.0)
            || (self.active_mode.shows_bids() && bids_h > 1.0);
        if has_measured {
            let ac = if self.active_mode.shows_asks() {
                let asks_phys_h = (asks_h * dpr).round();
                ((asks_phys_h / row_phys_h).floor() as usize).min(window_size)
            } else {
                0
            };
            let bc = if self.active_mode.shows_bids() {
                let bids_phys_h = (bids_h * dpr).round();
                ((bids_phys_h / row_phys_h).floor() as usize).min(window_size)
            } else {
                0
            };
            return (ac, bc);
        }

        let viewport = window.viewport();
        let banner_pad = if has_banner { BANNER_ALLOWANCE_PX } else { 0.0 };
        let pane_header = theme.chrome.pane_header.value() + 1.0;
        let est_body =
            (viewport.height.value() - pane_header - FIXED_BODY_CHROME_PX - banner_pad).max(0.0);
        match self.active_mode {
            OrderBookDisplayMode::Both => {
                let side_h = (est_body * 0.5).floor();
                let cap = ((side_h / eff_row_h).floor() as usize).min(window_size);
                (cap, cap)
            }
            OrderBookDisplayMode::AsksOnly => {
                let cap = ((est_body / eff_row_h).floor() as usize).min(window_size);
                (cap, 0)
            }
            OrderBookDisplayMode::BidsOnly => {
                let cap = ((est_body / eff_row_h).floor() as usize).min(window_size);
                (0, cap)
            }
        }
    }

    pub fn geometry_changed(&self, window: &Window, theme: &Theme) -> bool {
        let logical_h = logical_row_height(theme);
        let eff_row_h = effective_row_height(window, theme);
        let asks_rect = window.node_screen_rect(self.asks.slot);
        let bids_rect = window.node_screen_rect(self.bids.slot);
        let imb_rect = window.node_screen_rect(self.imbalance_track);
        (self.active_mode.shows_asks() && !rects_close(asks_rect, self.asks.last_rect))
            || (self.active_mode.shows_bids() && !rects_close(bids_rect, self.bids.last_rect))
            || !rects_close(imb_rect, self.last_imbalance_rect)
            || (logical_h - self.asks.last_logical_row_h).abs() > 0.05
            || (logical_h - self.bids.last_logical_row_h).abs() > 0.05
            || (eff_row_h - self.asks.last_eff_row_h).abs() > 0.01
            || (eff_row_h - self.bids.last_eff_row_h).abs() > 0.01
    }

    pub fn sync_book(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        snapshot: &GroupedBookSnapshot,
        flash: &mut DepthFlashTracker,
        params: SyncBookParams,
    ) {
        let theme = ui.theme.clone();
        let now_s = ui.window.clock_s();
        let reduce_motion = theme.config.reduce_motion || ui.window.reduce_motion();

        let flags = SideSyncFlags {
            step_places: snapshot.step_places,
            qty_places: snapshot.qty_places,
            now_s,
            allow_flash: params.allow_flash,
            snap_widths: params.snap_widths,
            reduce_motion,
            force_styles: params.force_styles,
        };
        sync_side_list(
            ui,
            &theme,
            &mut self.asks,
            if self.active_mode.shows_asks() {
                &snapshot.asks
            } else {
                &[]
            },
            flags,
            flash,
        );

        self.sync_mid_bar(ui.window, &theme, lang, snapshot, params.force_styles);

        sync_side_list(
            ui,
            &theme,
            &mut self.bids,
            if self.active_mode.shows_bids() {
                &snapshot.bids
            } else {
                &[]
            },
            flags,
            flash,
        );

        self.sync_imbalance_bar(
            ui.window,
            &theme,
            snapshot.bid_ratio,
            snapshot.ask_ratio,
            params.snap_widths || reduce_motion,
        );
    }

    pub fn clear_content(&mut self, window: &mut Window, theme: &Theme, lang: &LanguageState) {
        self.asks.list.clear_content(window);
        self.bids.list.clear_content(window);
        let empty = GroupedBookSnapshot::default();
        self.sync_mid_bar(window, theme, lang, &empty, false);
        self.sync_imbalance_bar(window, theme, 0.5, 0.5, true);
    }

    pub fn sync_hover_overlays(
        &mut self,
        window: &mut Window,
        target: Option<HoverTarget>,
        snapshot: &GroupedBookSnapshot,
    ) {
        let Some(target) = target else {
            self.asks.list.set_hover_index(window, None, 0.0);
            self.bids.list.set_hover_index(window, None, 0.0);
            return;
        };
        if self.asks.shown && !snapshot.asks.is_empty() {
            let ask_rank = target.rank.min(snapshot.asks.len() - 1);
            let emphasis = if target.side == BookSide::Ask {
                1.0
            } else {
                0.72
            };
            self.asks
                .list
                .set_hover_index(window, Some(ask_rank), emphasis);
        } else {
            self.asks.list.set_hover_index(window, None, 0.0);
        }
        if self.bids.shown && !snapshot.bids.is_empty() {
            let bid_rank = target.rank.min(snapshot.bids.len() - 1);
            let emphasis = if target.side == BookSide::Bid {
                1.0
            } else {
                0.72
            };
            self.bids
                .list
                .set_hover_index(window, Some(bid_rank), emphasis);
        } else {
            self.bids.list.set_hover_index(window, None, 0.0);
        }
    }

    fn sync_mid_bar(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        snapshot: &GroupedBookSnapshot,
        force: bool,
    ) {
        let raw_key = (
            snapshot.mid_price,
            snapshot.spread,
            snapshot.tick_places,
            snapshot.tick_direction,
            lang.current(),
        );
        if !force && self.last_mid_raw == Some(raw_key) {
            return;
        }
        self.last_mid_raw = Some(raw_key);

        let mid_text = snapshot.format_mid_price_text();
        let dir = snapshot.tick_direction;
        let (mid_color, icon_name) = match dir {
            TickDirection::Up => (theme.market_color(true), IconName::ArrowUp),
            TickDirection::Down => (theme.market_color(false), IconName::ArrowDown),
            TickDirection::Flat => (theme.palette.text_primary, IconName::Minus),
        };
        if force || self.last_mid_text != mid_text || self.last_mid_dir != dir {
            let len_changed = self.last_mid_text.len() != mid_text.len();
            self.last_mid_text = mid_text.clone();
            let content = TextContent::styled(mid_text.clone(), mid_price_style(theme, mid_color));
            if len_changed {
                window.set_text_content(self.mid_price_node, content);
            } else {
                window.set_text_content_paint_only(self.mid_price_node, content);
            }
            if window.is_a11y_active() {
                window.set_a11y(
                    self.mid_bar,
                    accesskit::Role::Status,
                    SmolStr::new_static("Mid price"),
                    Some(mid_text),
                );
            }
        }
        if force || self.last_mid_dir != dir {
            self.last_mid_dir = dir;
            let icon_color = match dir {
                TickDirection::Flat => theme.palette.text_muted,
                _ => mid_color,
            };
            Icon::new(icon_name)
                .size(IconSize::Xs.px())
                .color(icon_color)
                .update_node(window, self.mid_arrow_node, icon_color);
        }

        let spread_val = snapshot.format_spread_text();
        let spread_label = t!(
            lang.translate(),
            "widget.order_book.spread",
            value = spread_val
        );
        if force || self.last_spread_text != spread_label {
            let len_changed = self.last_spread_text.len() != spread_label.len();
            self.last_spread_text = spread_label.clone();
            let content = TextContent::styled(spread_label, spread_style(theme));
            if len_changed {
                window.set_text_content(self.spread_node, content);
            } else {
                window.set_text_content_paint_only(self.spread_node, content);
            }
        }
    }

    fn sync_imbalance_bar(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        bid_ratio: f32,
        ask_ratio: f32,
        snap: bool,
    ) {
        let bid_tenths = if bid_ratio.is_finite() {
            (bid_ratio.clamp(0.0, 1.0) * 1000.0).round() as i32
        } else {
            500
        };
        let ask_tenths = if ask_ratio.is_finite() {
            (ask_ratio.clamp(0.0, 1.0) * 1000.0).round() as i32
        } else {
            500
        };
        if self.last_ratio_tenths != Some((bid_tenths, ask_tenths)) {
            self.last_ratio_tenths = Some((bid_tenths, ask_tenths));
            let bid_text = format_ratio_percent(bid_ratio);
            let ask_text = format_ratio_percent(ask_ratio);
            let text_changed =
                self.last_bid_pct_text != bid_text || self.last_ask_pct_text != ask_text;
            if self.last_bid_pct_text != bid_text {
                self.last_bid_pct_text = bid_text.clone();
                window.set_text_content_paint_only(
                    self.bid_pct_node,
                    TextContent::styled(
                        bid_text.clone(),
                        imbalance_text_style(theme, theme.market_color(true), TextAlign::Start),
                    ),
                );
            }
            if self.last_ask_pct_text != ask_text {
                self.last_ask_pct_text = ask_text.clone();
                window.set_text_content_paint_only(
                    self.ask_pct_node,
                    TextContent::styled(
                        ask_text.clone(),
                        imbalance_text_style(theme, theme.market_color(false), TextAlign::End),
                    ),
                );
            }
            if text_changed && window.is_a11y_active() {
                window.set_a11y(
                    self.imbalance_bar,
                    accesskit::Role::Meter,
                    SmolStr::new_static("Order book imbalance"),
                    Some(format_smolstr!("{bid_text} / {ask_text}")),
                );
            }
        }

        let track_rect = window.node_screen_rect(self.imbalance_track);
        let rect_changed = !rects_close(track_rect, self.last_imbalance_rect);
        self.last_imbalance_rect = track_rect;
        let tw = track_rect.size.width.value();
        let th = track_rect.size.height.value();
        if tw <= 1.0 || th <= 1.0 {
            window.set_motion_scalar(self.imbalance_bid_bar, PropertyKind::Opacity, 0.0);
            window.set_motion_scalar(self.imbalance_ask_bar, PropertyKind::Opacity, 0.0);
            self.imbalance_initialized = false;
            return;
        }

        let r = bid_ratio.clamp(0.0, 1.0);
        let gap = if r > 0.002 && r < 0.998 && tw > 4.0 {
            IMBALANCE_GAP_PX
        } else {
            0.0
        };
        let avail = (tw - gap).max(0.0);
        let bid_w = avail * r;
        let ask_w = (avail - bid_w).max(0.0);
        let tx = track_rect.origin.x.value();
        let ty = track_rect.origin.y.value();
        let ask_x = tx + bid_w + gap;

        window.set_motion_scalar(self.imbalance_bid_bar, PropertyKind::RectY, ty);
        window.set_motion_scalar(self.imbalance_bid_bar, PropertyKind::RectH, th);
        window.set_motion_scalar(self.imbalance_ask_bar, PropertyKind::RectY, ty);
        window.set_motion_scalar(self.imbalance_ask_bar, PropertyKind::RectH, th);
        window.set_motion_scalar(self.imbalance_bid_bar, PropertyKind::Opacity, 1.0);
        window.set_motion_scalar(self.imbalance_ask_bar, PropertyKind::Opacity, 1.0);

        if snap || rect_changed || !self.imbalance_initialized {
            window.set_motion_scalar(self.imbalance_bid_bar, PropertyKind::RectX, tx);
            window.set_motion_scalar(self.imbalance_bid_bar, PropertyKind::RectW, bid_w);
            window.set_motion_scalar(self.imbalance_ask_bar, PropertyKind::RectX, ask_x);
            window.set_motion_scalar(self.imbalance_ask_bar, PropertyKind::RectW, ask_w);
            self.imbalance_initialized = true;
            self.imbalance_bid_w = bid_w;
            self.imbalance_ask_x = ask_x;
            self.imbalance_ask_w = ask_w;
        } else if (self.imbalance_bid_w - bid_w).abs() > 0.2
            || (self.imbalance_ask_x - ask_x).abs() > 0.2
            || (self.imbalance_ask_w - ask_w).abs() > 0.2
        {
            let curve = pixel_spring(IMBALANCE_SPRING_STIFFNESS);
            window.set_motion_scalar(self.imbalance_bid_bar, PropertyKind::RectX, tx);
            window.animate_scalar(
                Some(self.imbalance_bid_bar),
                PropertyKind::RectW,
                self.imbalance_bid_w,
                bid_w,
                curve,
                0.0,
            );
            window.animate_scalar(
                Some(self.imbalance_ask_bar),
                PropertyKind::RectX,
                self.imbalance_ask_x,
                ask_x,
                curve,
                0.0,
            );
            window.animate_scalar(
                Some(self.imbalance_ask_bar),
                PropertyKind::RectW,
                self.imbalance_ask_w,
                ask_w,
                curve,
                0.0,
            );
            self.imbalance_bid_w = bid_w;
            self.imbalance_ask_x = ask_x;
            self.imbalance_ask_w = ask_w;
        }
    }
}

fn mount_side_list<const IS_BID: bool>(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    actions: Rc<RefCell<Vec<ViewAction>>>,
) -> SideList<IS_BID> {
    let side = if IS_BID { BookSide::Bid } else { BookSide::Ask };
    let slot = ui.mount_box(parent, side_slot_layout(true), VisualStyle::default());
    let row_h = logical_row_height(&ui.theme);
    let act_scroll = Rc::clone(&actions);
    let act_hover = Rc::clone(&actions);
    let act_hover_move = actions;
    let config = VirtualListConfig::<Decimal>::new(if IS_BID { "Bids" } else { "Asks" })
        .direction(if IS_BID {
            StackDirection::TopDown
        } else {
            StackDirection::BottomUp
        })
        .extent(RowExtent::Uniform(row_h))
        .overscan(0)
        .hover_overlay(HoverOverlay::CumulativeFromEdge)
        .on_scroll(move |y| {
            act_scroll.borrow_mut().push(ViewAction::Scrolled(side, y));
        })
        .on_hover(move |ev| {
            let target = ev.map(|e| (e.row_index, e.cursor));
            act_hover
                .borrow_mut()
                .push(ViewAction::HoverRow(side, target));
        })
        .on_hover_move(move |ev| {
            act_hover_move
                .borrow_mut()
                .push(ViewAction::HoverMove(side, ev.cursor));
        });
    let mut list = VirtualList::<Decimal, OrderBookRowSlot<IS_BID>>::mount(ui, slot, config);
    list.set_hover_color(ui.window, ui.theme.market_color(IS_BID));

    SideList {
        slot,
        list,
        shown: true,
        last_rect: LogicalRect::ZERO,
        last_logical_row_h: row_h,
        last_eff_row_h: effective_row_height(ui.window, &ui.theme),
        keys_scratch: Vec::with_capacity(64),
        prev_prices_scratch: Vec::with_capacity(32),
        flash_scratch: Vec::with_capacity(32),
    }
}

fn sync_side_list<const IS_BID: bool>(
    ui: &mut UiContext<'_>,
    theme: &Theme,
    side_list: &mut SideList<IS_BID>,
    all_levels: &[GroupedLevel],
    flags: SideSyncFlags,
    flash: &mut DepthFlashTracker,
) {
    let side = if IS_BID { BookSide::Bid } else { BookSide::Ask };
    let logical_h = logical_row_height(theme);
    let eff_row_h = effective_row_height(ui.window, theme);
    let bar_inset = row_inset_logical(ui.window);
    let slot_rect = ui.window.node_screen_rect(side_list.slot);
    let rect_changed = !rects_close(slot_rect, side_list.last_rect);
    let logical_h_changed = (logical_h - side_list.last_logical_row_h).abs() > 0.05;
    let eff_h_changed = (eff_row_h - side_list.last_eff_row_h).abs() > 0.01;
    side_list.last_rect = slot_rect;
    side_list.last_logical_row_h = logical_h;
    side_list.last_eff_row_h = eff_row_h;

    if logical_h_changed {
        side_list
            .list
            .set_row_extent(RowExtent::Uniform(logical_h), ui.window.scale().value());
    }

    side_list.keys_scratch.clear();
    side_list
        .keys_scratch
        .extend(all_levels.iter().map(|l| l.price));

    let vp_h = slot_rect.size.height.0.max(0.0);
    let max_scroll = (all_levels.len() as f32 * eff_row_h - vp_h).max(0.0);
    let scroll_y = clamp_f32(side_list.list.scroll_y(), 0.0, max_scroll);
    let hide_partial_edges = !(scroll_y.is_finite() && scroll_y > 0.5);
    let vis_start = if eff_row_h > 0.5 && vp_h > 0.5 {
        ((scroll_y / eff_row_h).floor().max(0.0) as usize).min(all_levels.len())
    } else {
        0
    };
    let vis_end = if eff_row_h > 0.5 && vp_h > 0.5 {
        (((scroll_y + vp_h) / eff_row_h).ceil().max(0.0) as usize).min(all_levels.len())
    } else {
        0
    };
    let visible_slice = if vis_start < vis_end {
        &all_levels[vis_start..vis_end]
    } else {
        &[]
    };
    let tracked_end = vis_end.saturating_add(4).min(all_levels.len());
    let tracked_slice = if vis_start < tracked_end {
        &all_levels[vis_start..tracked_end]
    } else {
        visible_slice
    };

    side_list.prev_prices_scratch.clear();
    for level in visible_slice {
        side_list.prev_prices_scratch.push(
            side_list
                .list
                .slot_for_key(&level.price)
                .map(|_| level.price),
        );
    }
    flash.reconcile_side(
        side,
        tracked_slice,
        visible_slice,
        &side_list.prev_prices_scratch,
        flags.now_s,
        flags.allow_flash,
        flags.reduce_motion,
        &mut side_list.flash_scratch,
    );

    let snap = flags.snap_widths
        || rect_changed
        || logical_h_changed
        || eff_h_changed
        || flags.reduce_motion;
    let mut row_ctx = OrderBookRowCtx {
        vp_rect: slot_rect,
        hide_partial_edges,
        step_places: flags.step_places,
        qty_places: flags.qty_places,
        bar_inset,
        snap_widths: snap,
        reduce_motion: flags.reduce_motion,
        force_styles: flags.force_styles,
        flash_start: vis_start,
        flash_actions: &side_list.flash_scratch,
    };
    side_list.list.sync_uniform(
        ui,
        &side_list.keys_scratch,
        |idx| &all_levels[idx],
        &mut row_ctx,
    );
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

fn mount_imbalance_segment(ui: &mut UiContext<'_>, parent: NodeId, color: Color) -> NodeId {
    mount_motion_quad(
        ui,
        parent,
        VisualStyle::default()
            .with_background(color)
            .with_radius(ui.theme.radius.base),
    )
}

const fn mode_index(mode: OrderBookDisplayMode) -> usize {
    match mode {
        OrderBookDisplayMode::Both => 0,
        OrderBookDisplayMode::BidsOnly => 1,
        OrderBookDisplayMode::AsksOnly => 2,
    }
}

const fn mode_from_index(idx: usize) -> OrderBookDisplayMode {
    match idx {
        1 => OrderBookDisplayMode::BidsOnly,
        2 => OrderBookDisplayMode::AsksOnly,
        _ => OrderBookDisplayMode::Both,
    }
}

const fn mode_glyph_kind(mode: OrderBookDisplayMode) -> MarketModeGlyphKind {
    match mode {
        OrderBookDisplayMode::Both => MarketModeGlyphKind::OrderBookBoth,
        OrderBookDisplayMode::BidsOnly => MarketModeGlyphKind::UpOnly,
        OrderBookDisplayMode::AsksOnly => MarketModeGlyphKind::DownOnly,
    }
}

fn mount_mode_segmented(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    lang: &LanguageState,
    active_mode: OrderBookDisplayMode,
    actions: Rc<RefCell<Vec<ViewAction>>>,
) -> (SegmentedControlHandle, [MarketModeGlyphHandle; 3]) {
    let options: Vec<SegmentedOption> = OrderBookDisplayMode::ALL
        .iter()
        .map(|&mode| {
            let label = lang.text(mode.label_key());
            SegmentedOption::new(mode.label_key(), label.clone()).tooltip(label)
        })
        .collect();
    let (handle, glyphs_vec) = SegmentedControl::new(options, mode_index(active_mode))
        .size(ControlSize::Xs)
        .a11y_label(lang.text("widget.order_book.mode_both"))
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
    let glyphs = [glyphs_vec[0], glyphs_vec[1], glyphs_vec[2]];
    (handle, glyphs)
}

fn logical_row_height(theme: &Theme) -> f32 {
    theme.chrome.compact_row_height.value().max(16.0)
}

pub fn effective_row_height(window: &Window, theme: &Theme) -> f32 {
    let logical_h = logical_row_height(theme);
    let dpr = window.scale().value().max(1.0);
    scale_logical_length(logical_h, dpr) / dpr
}

fn row_inset_logical(window: &Window) -> f32 {
    let dpr = window.scale().value().max(1.0);
    snap_hairline_px(1.0, dpr) / dpr
}

fn divider_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .width_percent(1.0)
        .height(px(1.0))
        .flex_shrink(0.0);
    if shown { base } else { base.display_none() }
}

fn side_slot_layout(shown: bool) -> LayoutStyle {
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

fn header_row_layout() -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .height(px(HEADER_HEIGHT_PX))
        .flex_shrink(0.0)
        .padding(LogicalEdges::xy(px(8.0), px(0.0)))
        .align_center()
        .gap(px(4.0), px(0.0))
        .overflow_hidden()
}

fn data_row_content_layout() -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .fill()
        .padding(LogicalEdges::xy(px(8.0), px(0.0)))
        .align_center()
        .gap(px(4.0), px(0.0))
        .overflow_hidden()
}

fn price_col_layout() -> LayoutStyle {
    LayoutStyle::default()
        .flex_grow(1.1)
        .flex_basis(px(0.0))
        .min_width(px(0.0))
        .overflow_hidden()
}

fn amount_col_layout() -> LayoutStyle {
    LayoutStyle::default()
        .flex_grow(1.0)
        .flex_basis(px(0.0))
        .min_width(px(0.0))
        .overflow_hidden()
}

fn total_col_layout() -> LayoutStyle {
    LayoutStyle::default()
        .flex_grow(1.0)
        .flex_basis(px(0.0))
        .min_width(px(0.0))
        .overflow_hidden()
}

fn header_text_style(theme: &Theme, color: Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Meta, color);
    ts.align = align;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

fn mid_price_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Numeric, color).with_weight(600);
    ts.align = TextAlign::Start;
    ts.tabular_nums = true;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

fn spread_style(theme: &Theme) -> TextStyle {
    let mut ts = theme
        .text_style(TextRole::Meta, theme.palette.text_muted)
        .tabular();
    ts.align = TextAlign::End;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

fn imbalance_text_style(theme: &Theme, color: Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(TextRole::NumericCompact, color);
    ts.align = align;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

fn rects_close(a: LogicalRect, b: LogicalRect) -> bool {
    (a.origin.x.value() - b.origin.x.value()).abs() <= 0.25
        && (a.origin.y.value() - b.origin.y.value()).abs() <= 0.25
        && (a.size.width.value() - b.size.width.value()).abs() <= 0.25
        && (a.size.height.value() - b.size.height.value()).abs() <= 0.25
}

fn hover_card_label_style(theme: &Theme) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Meta, theme.palette.text_muted);
    ts.align = TextAlign::Start;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

fn hover_card_value_style(theme: &Theme, color: Color) -> TextStyle {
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
            .height(px(20.0))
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
            .width(px(86.0))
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

pub struct OrderBookHoverCard {
    handle: PersistentHoverCardHandle,
    nodes: [NodeId; 6],
    last_avg_side: Option<BookSide>,
    last_labels: (SmolStr, SmolStr, SmolStr),
    applied_labels: (SmolStr, SmolStr, SmolStr),
    last_values: (SmolStr, SmolStr, SmolStr),
}

impl OrderBookHoverCard {
    pub fn mount(ui: &mut UiContext<'_>) -> Self {
        let theme = ui.theme.clone();
        let sp = theme.spacing;
        let lbl_ts = hover_card_label_style(&theme);
        let prim_ts = hover_card_value_style(&theme, theme.palette.text_primary);
        let mut built_nodes = None;
        let empty = SmolStr::new_static("");

        let handle = HoverCard::cursor_follow()
            .width(px(HOVER_CARD_WIDTH_PX))
            .padding(LogicalEdges::xy(sp.md, sp.xs))
            .mount_persistent(ui, |c, root| {
                let (l0, v0) = mount_hover_metric_row(
                    c,
                    root,
                    empty.clone(),
                    empty.clone(),
                    &lbl_ts,
                    &prim_ts,
                );
                let (l1, v1) = mount_hover_metric_row(
                    c,
                    root,
                    empty.clone(),
                    empty.clone(),
                    &lbl_ts,
                    &prim_ts,
                );
                let (l2, v2) =
                    mount_hover_metric_row(c, root, empty.clone(), empty, &lbl_ts, &prim_ts);
                built_nodes = Some([l0, v0, l1, v1, l2, v2]);
            });

        Self {
            handle,
            nodes: built_nodes.expect("order book hover card nodes"),
            last_avg_side: None,
            last_labels: (
                SmolStr::new_static(""),
                SmolStr::new_static(""),
                SmolStr::new_static(""),
            ),
            applied_labels: (
                SmolStr::new_static(""),
                SmolStr::new_static(""),
                SmolStr::new_static(""),
            ),
            last_values: (
                SmolStr::new_static(""),
                SmolStr::new_static(""),
                SmolStr::new_static(""),
            ),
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

    pub fn update_labels(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        avg: SmolStr,
        sum: SmolStr,
        total: SmolStr,
    ) {
        self.last_labels = (avg, sum, total);
        if !self.handle.is_visible() || !window.is_alive(self.handle.root()) {
            return;
        }
        self.sync_label_nodes(window, theme);
    }

    fn sync_label_nodes(&mut self, window: &mut Window, theme: &Theme) {
        let lbl_ts = hover_card_label_style(theme);
        if self.applied_labels.0 != self.last_labels.0 {
            self.applied_labels.0 = self.last_labels.0.clone();
            window.set_text_content_paint_only(
                self.nodes[0],
                TextContent::styled(self.last_labels.0.clone(), lbl_ts.clone()),
            );
        }
        if self.applied_labels.1 != self.last_labels.1 {
            self.applied_labels.1 = self.last_labels.1.clone();
            window.set_text_content_paint_only(
                self.nodes[2],
                TextContent::styled(self.last_labels.1.clone(), lbl_ts.clone()),
            );
        }
        if self.applied_labels.2 != self.last_labels.2 {
            self.applied_labels.2 = self.last_labels.2.clone();
            window.set_text_content_paint_only(
                self.nodes[4],
                TextContent::styled(self.last_labels.2.clone(), lbl_ts),
            );
        }
    }

    pub fn apply_theme(&mut self, window: &mut Window, theme: &Theme) {
        if !window.is_alive(self.handle.root()) {
            return;
        }
        self.handle.apply_theme(window, theme);
        let lbl_ts = hover_card_label_style(theme);
        let prim_ts = hover_card_value_style(theme, theme.palette.text_primary);
        let avg_col = match self.last_avg_side {
            Some(side) => theme.market_color(matches!(side, BookSide::Bid)),
            None => theme.palette.text_primary,
        };
        let avg_ts = hover_card_value_style(theme, avg_col);
        if self.handle.is_visible() {
            self.applied_labels = self.last_labels.clone();
            window.set_text_content_paint_only(
                self.nodes[0],
                TextContent::styled(self.last_labels.0.clone(), lbl_ts.clone()),
            );
            window.set_text_content_paint_only(
                self.nodes[2],
                TextContent::styled(self.last_labels.1.clone(), lbl_ts.clone()),
            );
            window.set_text_content_paint_only(
                self.nodes[4],
                TextContent::styled(self.last_labels.2.clone(), lbl_ts),
            );
        } else {
            self.applied_labels = (
                SmolStr::new_static(""),
                SmolStr::new_static(""),
                SmolStr::new_static(""),
            );
            window.set_text_paint_only(self.nodes[0], "");
            window.set_text_paint_only(self.nodes[2], "");
            window.set_text_paint_only(self.nodes[4], "");
        }
        window.set_text_content_paint_only(
            self.nodes[1],
            TextContent::styled(self.last_values.0.clone(), avg_ts),
        );
        window.set_text_content_paint_only(
            self.nodes[3],
            TextContent::styled(self.last_values.1.clone(), prim_ts.clone()),
        );
        window.set_text_content_paint_only(
            self.nodes[5],
            TextContent::styled(self.last_values.2.clone(), prim_ts),
        );
    }

    pub fn show(
        &mut self,
        ui: &mut UiContext<'_>,
        cursor: LogicalPoint,
        side: BookSide,
        avg: SmolStr,
        sum: SmolStr,
        total: SmolStr,
    ) {
        let theme = ui.theme.clone();
        self.sync_label_nodes(ui.window, &theme);

        let side_changed = self.last_avg_side != Some(side);
        if self.last_values.0 != avg || side_changed {
            self.last_values.0 = avg.clone();
            self.last_avg_side = Some(side);
            let avg_col = theme.market_color(matches!(side, BookSide::Bid));
            ui.window.set_text_content_paint_only(
                self.nodes[1],
                TextContent::styled(avg, hover_card_value_style(&theme, avg_col)),
            );
        }
        if self.last_values.1 != sum {
            self.last_values.1 = sum.clone();
            ui.window.set_text_content_paint_only(
                self.nodes[3],
                TextContent::styled(
                    sum,
                    hover_card_value_style(&theme, theme.palette.text_primary),
                ),
            );
        }
        if self.last_values.2 != total {
            self.last_values.2 = total.clone();
            ui.window.set_text_content_paint_only(
                self.nodes[5],
                TextContent::styled(
                    total,
                    hover_card_value_style(&theme, theme.palette.text_primary),
                ),
            );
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

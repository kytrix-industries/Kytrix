use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::Rc,
    sync::Arc,
};

use data_core::{decimal::Decimal, time::UnixMillis};
use i18n::t;
use market_model::{market::PositionSide, venue::VenueId};
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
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
        chip::{Chip, ChipHandle},
        feedback::BadgeTone,
        floating_notice::{FloatingNotice, FloatingNoticeAnchor, FloatingNoticeHandle},
        icon::{Icon, IconName},
        menu::{ContextMenu, MenuEntry, MenuHandle, MenuItem},
        overlay::{HoverCard, PersistentHoverCardHandle, Popover, PopoverHandle},
        pane::{PaneFooter, PaneToolbar},
        row_fill::{RowFill, RowFillAnchor, RowFillHandle},
        row_flash::{RowFlashHandle, RowFlashSpec},
        select::{MultiSelect, MultiSelectHandle, Select, SelectHandle, SelectOption},
        surface::Separator,
        text::{RetainedText, RetainedTextHandle, RetainedTextMode},
        toggle::{Switch, SwitchHandle},
        virtual_list::{
            HoverOverlay, RowBindMeta, RowExtent, RowSlot, RowSlotHost, StackDirection,
            VirtualList, VirtualListConfig, VirtualListHandle,
        },
    },
    event::KeyCode,
    interaction::{EventPhase, PopupAlign, PopupId, PopupSide, Propagation, RoutedEvent},
    math::{
        LogicalEdges, LogicalPoint, LogicalRect, clamp_f32, px, scale_logical_length,
        snap_hairline_px,
    },
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextContent, TextOverflow, TextStyle, TextWrap},
    theme::{ControlSize, IconSize, TextRole, Theme},
    tree::{FocusPolicy, NodeId},
};
use widget::{
    market_glyph::{MarketModeGlyph, MarketModeGlyphHandle, MarketModeGlyphKind},
    services::LanguageState,
};

use crate::{
    config::{
        AudioMinNotional, LiquidationsConfig, LiquidationsDisplayMode, MinNotionalFilter,
        StatsTimeWindow,
    },
    engine::{
        LiquidationTier, LiquidationsEngine, ListingId, RawOrder, ScaleMetrics, StreamLane,
        WindowSummary,
    },
    flash::{FlashCandidate, FlashReconcileFlags, LiquidationsFlashTracker, SlotFlashAction},
    format::{
        format_order_base_qty, format_order_price, format_ratio_percent, format_time_ms,
        format_time_sec, format_usd_notional_compact, grid_a11y_label, venue_brand_icon,
        venue_display_name,
    },
};

pub const HEADER_HEIGHT_PX: f32 = 24.0;
pub const SUMMARY_BAR_HEIGHT_PX: f32 = 32.0;
pub const MEDIUM_BREAKPOINT_PX: f32 = 440.0;
pub const WIDE_BREAKPOINT_PX: f32 = 600.0;
pub const SPLIT_TIME_BREAKPOINT_PX: f32 = 580.0;
pub const SUMMARY_USD_BREAKPOINT_PX: f32 = 460.0;

const FILTER_BAR_GAP_PX: f32 = 4.0;
const BANNER_ALLOWANCE_PX: f32 = 44.0;
const LARGE_ACCENT_WIDTH_PX: f32 = 2.0;
const WHALE_ACCENT_WIDTH_PX: f32 = 3.0;
const NORMAL_VOL_OPACITY_SCALE: f32 = 0.47;
const LARGE_VOL_OPACITY_SCALE: f32 = 0.73;
const DOMINANCE_BAR_HEIGHT_INNER_PX: f32 = 6.0;
const DOMINANCE_GAP_PX: f32 = 1.5;
const DOMINANCE_SPRING_STIFFNESS: f64 = 300.0;
const FILTER_POPOVER_WIDTH_PX: f32 = 320.0;
const FILTER_LABEL_WIDTH_PX: f32 = 68.0;
const FILTER_CONTROL_WIDTH_PX: f32 = 228.0;
const ALERT_POPOVER_WIDTH_PX: f32 = 240.0;
const ALERT_CONTROL_WIDTH_PX: f32 = 120.0;
const CHIP_MAX_WIDTH_PX: f32 = 126.0;

pub fn filter_control_height(theme: &Theme) -> f32 {
    theme.chrome.control_xs.value()
}

pub fn filter_bar_height(theme: &Theme) -> f32 {
    theme.chrome.pane_toolbar.value()
}

fn fixed_body_chrome_px(theme: &Theme) -> f32 {
    filter_bar_height(theme) + 1.0 + HEADER_HEIGHT_PX + 1.0 + 1.0 + SUMMARY_BAR_HEIGHT_PX
}

pub const fn split_time_breakpoint_px() -> f32 {
    SPLIT_TIME_BREAKPOINT_PX
}

fn pixel_spring(stiffness: f64) -> TransitionCurve {
    let mut cfg = SpringConfig::critical(stiffness, 1.0);
    cfg.rest_displacement = 0.35;
    cfg.rest_velocity = 4.0;
    TransitionCurve::Spring(cfg)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UnifiedWidthTier {
    Narrow,
    Medium,
    Wide,
}

impl UnifiedWidthTier {
    pub fn from_width(width: f32) -> Self {
        if width >= WIDE_BREAKPOINT_PX {
            Self::Wide
        } else if width >= MEDIUM_BREAKPOINT_PX {
            Self::Medium
        } else {
            Self::Narrow
        }
    }

    pub const fn shows_qty(self) -> bool {
        matches!(self, Self::Wide)
    }

    pub const fn uses_ms_time(self) -> bool {
        matches!(self, Self::Wide)
    }
}

#[derive(Clone, Debug)]
pub struct RowContextMenuParams {
    pub position: LogicalPoint,
    pub venue: VenueId,
    pub unified_symbol: SmolStr,
    pub has_active_filters: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct SyncLaneParams {
    pub lane: StreamLane,
    pub scroll_offset: usize,
    pub scroll_y_override: Option<f32>,
    pub missed_live_count: usize,
    pub tz_offset: UtcOffset,
    pub scale: ScaleMetrics,
    pub allow_flash: bool,
    pub force_styles: bool,
}

#[derive(Clone, Debug)]
pub enum ViewAction {
    SelectDisplayMode(LiquidationsDisplayMode),
    ToggleAudioMenu,
    ToggleAudioEnabled,
    SelectAudioThreshold(AudioMinNotional),
    ToggleFilterPopover,
    SetSelectedVenues(Vec<VenueId>),
    SelectMinNotional(MinNotionalFilter),
    RemoveSelectedSymbol(SmolStr),
    ResetAllFilters,
    OpenSymbolPicker,
    SelectStatsWindow(StatsTimeWindow),
    SetScrollPx(StreamLane, f32),
    JumpToLatest(StreamLane),
    HoverRow(StreamLane, Option<(usize, u64, LogicalPoint)>),
    HoverMove(StreamLane, LogicalPoint),
    OpenRowContextMenu(StreamLane, usize, u64, LogicalPoint),
    ContextFilterSymbol(SmolStr),
    ContextFilterVenue(VenueId),
    ContextCopySymbol(SmolStr),
    ContextClearFilters,
    EscapePressed,
    PopupDismissed(PopupId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HoverTarget {
    pub lane: StreamLane,
    pub index: usize,
    pub visible_slot: usize,
    pub order_id: u64,
}

struct LiquidationRowContext<'a> {
    theme: &'a Theme,
    engine: &'a LiquidationsEngine,
    tz_offset: UtcOffset,
    scale: ScaleMetrics,
    width_tier: UnifiedWidthTier,
    split_show_time: bool,
    badge_short: SmolStr,
    badge_long: SmolStr,
    force_styles: bool,
    bar_inset: f32,
    range_start: usize,
    flash_actions: &'a [SlotFlashAction],
}

fn slot_body_width<const SPLIT: bool>(window: &Window, row_node: NodeId) -> f32 {
    let lane_w = window
        .parent(row_node)
        .and_then(|rows_layer| window.parent(rows_layer))
        .map_or(0.0, |list_root| {
            window.node_screen_rect(list_root).size.width.value()
        });
    if lane_w.is_finite() && lane_w > 1.0 {
        if SPLIT { lane_w * 2.0 + 1.0 } else { lane_w }
    } else {
        window.viewport().width.value()
    }
}

struct LiquidationRowSlot<const SPLIT: bool> {
    volume_fill: RowFillHandle,
    tier_accent: RowFillHandle,
    flash: RowFlashHandle,
    row_node: NodeId,
    venue_icon: NodeId,
    symbol: RetainedTextHandle,
    side_badge_box: NodeId,
    side_badge_text: RetainedTextHandle,
    price: RetainedTextHandle,
    qty: RetainedTextHandle,
    notional: RetainedTextHandle,
    time: RetainedTextHandle,
    width_tier: UnifiedWidthTier,
    split_show_time: bool,
    last_listing_id: Option<ListingId>,
    last_venue_icon: Option<IconName>,
    last_symbol_text: SmolStr,
    last_side: Option<PositionSide>,
    last_tier: LiquidationTier,
    last_notional_color: Option<Color>,
    last_price: Option<Decimal>,
    last_qty: Option<Decimal>,
    last_notional: Option<Decimal>,
    last_ts: Option<UnixMillis>,
    last_tz_secs: i32,
    last_ms_time: bool,
    last_bar_positive: Option<bool>,
    last_bar_tier: LiquidationTier,
    accent_visible: bool,
    flash_active: bool,
    last_a11y_index: Option<usize>,
}

impl<const SPLIT: bool> RowSlot for LiquidationRowSlot<SPLIT> {
    type Item<'a> = RawOrder;
    type Context<'a> = LiquidationRowContext<'a>;

    fn mount_slot(ctx: &mut UiContext<'_>, host: RowSlotHost) -> Self {
        let theme = Arc::clone(&ctx.theme);
        let side_col = theme.market_color(true);
        let bar_inset = row_inset_logical(ctx.window);

        let volume_fill = RowFill::new(side_col.with_opacity(NORMAL_VOL_OPACITY_SCALE))
            .anchor(RowFillAnchor::Trailing)
            .inset_y(px(bar_inset))
            .min_width(2.0)
            .gradient(true)
            .gradient_opacities(Some((0.14, 0.30)))
            .mount(ctx, host.backdrop_slot.fill_host);

        let tier_accent = RowFill::new(side_col)
            .anchor(RowFillAnchor::Leading)
            .inset_y(px(bar_inset))
            .min_width(0.0)
            .mount(ctx, host.backdrop_slot.fill_host);
        ctx.window
            .set_motion_scalar(tier_accent.node(), PropertyKind::Opacity, 0.0);

        let flash = RowFlashHandle::mount_overlay(ctx, host.backdrop_slot.flash_host, side_col);

        ctx.set_a11y(
            host.row_node,
            accesskit::Role::Row,
            SmolStr::new_static(""),
            None,
        );

        let (pad_x, gap_x) = if SPLIT { (4.0, 4.0) } else { (8.0, 6.0) };
        let content_box = ctx.mount_box(
            host.row_node,
            LayoutStyle::default()
                .row()
                .fill()
                .padding(LogicalEdges::xy(px(pad_x), px(0.0)))
                .align_center()
                .gap(px(gap_x), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(content_box, true);
        ctx.set_a11y_hidden(content_box, true);

        let body_w = slot_body_width::<SPLIT>(ctx.window, host.row_node);
        let width_tier = UnifiedWidthTier::from_width(body_w);
        let split_show_time = body_w >= SPLIT_TIME_BREAKPOINT_PX;

        let (inst_lay, price_lay, qty_lay, notional_lay, time_lay) = if SPLIT {
            (
                split_instrument_col_layout(),
                split_price_col_layout(),
                LayoutStyle::default().display_none(),
                split_notional_col_layout(),
                split_time_col_layout(split_show_time),
            )
        } else {
            (
                unified_instrument_col_layout(),
                unified_price_col_layout(width_tier),
                unified_qty_col_layout(width_tier),
                unified_notional_col_layout(width_tier),
                unified_time_col_layout(width_tier),
            )
        };

        let icon_px = if SPLIT { 11.0 } else { 12.0 };
        let badge_lay = if SPLIT {
            LayoutStyle::default().display_none()
        } else {
            side_badge_box_layout()
        };

        let instrument_cell = ctx.mount_box(
            content_box,
            inst_lay
                .row()
                .align_center()
                .gap(px(if SPLIT { 3.0 } else { 4.0 }), px(0.0)),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(instrument_cell, true);
        ctx.set_a11y_hidden(instrument_cell, true);

        let venue_icon = Icon::new(IconName::BrandBinance)
            .size(px(icon_px))
            .color(theme.palette.text_secondary)
            .mount(ctx, instrument_cell);
        ctx.window.set_pointer_transparent(venue_icon, true);
        ctx.set_a11y_hidden(venue_icon, true);

        let symbol = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::CompactLabel,
            theme.palette.text_primary,
        )
        .align(TextAlign::Start)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Ellipsis)
        .max_lines(Some(1))
        .pointer_transparent(true)
        .a11y_hidden(true)
        .layout(
            LayoutStyle::default()
                .flex_grow(1.0)
                .flex_basis(px(0.0))
                .min_width(px(0.0))
                .overflow_hidden(),
        )
        .mount(ctx, instrument_cell, " ");

        let side_badge_box =
            ctx.mount_box(instrument_cell, badge_lay, side_badge_visual(&theme, true));
        ctx.window.set_pointer_transparent(side_badge_box, true);
        ctx.set_a11y_hidden(side_badge_box, true);

        let side_badge_text =
            RetainedText::new(RetainedTextMode::FixedBox, TextRole::Meta, side_col)
                .align(TextAlign::Center)
                .wrap(TextWrap::NoWrap)
                .overflow(TextOverflow::Clip)
                .pointer_transparent(true)
                .a11y_hidden(true)
                .layout(
                    LayoutStyle::default()
                        .width_percent(1.0)
                        .min_width(px(0.0))
                        .overflow_hidden(),
                )
                .mount(ctx, side_badge_box, " ");

        let price = RetainedText::new(RetainedTextMode::FixedBox, TextRole::Numeric, side_col)
            .align(TextAlign::End)
            .tabular(true)
            .wrap(TextWrap::NoWrap)
            .overflow(TextOverflow::Clip)
            .pointer_transparent(true)
            .a11y_hidden(true)
            .layout(price_lay)
            .mount(ctx, content_box, " ");

        let qty = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::Numeric,
            theme.palette.text_secondary,
        )
        .align(TextAlign::End)
        .tabular(true)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Clip)
        .pointer_transparent(true)
        .a11y_hidden(true)
        .layout(qty_lay)
        .mount(ctx, content_box, " ");

        let notional = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::Numeric,
            theme.palette.text_primary,
        )
        .align(TextAlign::End)
        .tabular(true)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Clip)
        .pointer_transparent(true)
        .a11y_hidden(true)
        .layout(notional_lay)
        .mount(ctx, content_box, " ");

        let time = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::Numeric,
            theme.palette.text_muted,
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
            tier_accent,
            flash,
            row_node: host.row_node,
            venue_icon,
            symbol,
            side_badge_box,
            side_badge_text,
            price,
            qty,
            notional,
            time,
            width_tier,
            split_show_time,
            last_listing_id: None,
            last_venue_icon: None,
            last_symbol_text: SmolStr::new_static(""),
            last_side: None,
            last_tier: LiquidationTier::Normal,
            last_notional_color: None,
            last_price: None,
            last_qty: None,
            last_notional: None,
            last_ts: None,
            last_tz_secs: i32::MIN,
            last_ms_time: false,
            last_bar_positive: None,
            last_bar_tier: LiquidationTier::Normal,
            accent_visible: false,
            flash_active: false,
            last_a11y_index: None,
        }
    }

    fn bind_slot(
        &mut self,
        ctx: &mut UiContext<'_>,
        meta: &RowBindMeta,
        row: Self::Item<'_>,
        user: &mut Self::Context<'_>,
    ) {
        if SPLIT {
            if self.split_show_time != user.split_show_time {
                let _ = ctx.window.set_layout_style(
                    self.time.node(),
                    split_time_col_layout(user.split_show_time),
                );
                self.split_show_time = user.split_show_time;
                self.last_ts = None;
            }
        } else if self.width_tier != user.width_tier {
            let t = user.width_tier;
            let _ = ctx
                .window
                .set_layout_style(self.price.node(), unified_price_col_layout(t));
            let _ = ctx
                .window
                .set_layout_style(self.qty.node(), unified_qty_col_layout(t));
            let _ = ctx
                .window
                .set_layout_style(self.notional.node(), unified_notional_col_layout(t));
            let _ = ctx
                .window
                .set_layout_style(self.time.node(), unified_time_col_layout(t));
            self.width_tier = t;
            self.last_qty = None;
            self.last_ts = None;
        }

        let is_pos = row.is_positive_impact();
        let side_col = user.theme.market_color(is_pos);
        let tier = user.scale.tier_for(row.notional_f64);
        let volume_ratio = user.scale.volume_ratio(row.notional_f64);
        let listing = user.engine.listing(row.listing_id);
        let icon_px = if SPLIT { 11.0 } else { 12.0 };
        let show_qty = !SPLIT && self.width_tier.shows_qty();
        let show_time = !SPLIT || self.split_show_time;
        let ms_time = !SPLIT && self.width_tier.uses_ms_time();
        let tz_secs = user.tz_offset.whole_seconds();

        let venue_icon = listing
            .map(|l| l.venue_icon)
            .unwrap_or_else(|| venue_brand_icon(row.venue));
        if user.force_styles || self.last_venue_icon != Some(venue_icon) {
            self.last_venue_icon = Some(venue_icon);
            Icon::new(venue_icon)
                .size(px(icon_px))
                .color(user.theme.palette.text_secondary)
                .update_node(
                    ctx.window,
                    self.venue_icon,
                    user.theme.palette.text_secondary,
                );
        }

        let sym_str = match listing {
            Some(l) => l.unified_symbol.as_str(),
            None => "--",
        };
        if user.force_styles || self.last_symbol_text.as_str() != sym_str {
            self.last_symbol_text = SmolStr::new(sym_str);
            let _ = self.symbol.set_text(ctx.window, sym_str);
        }

        let side_dirty = user.force_styles || self.last_side != Some(row.position_side);
        if !SPLIT && side_dirty {
            let _ = ctx
                .window
                .set_visual_style(self.side_badge_box, side_badge_visual(user.theme, is_pos));
            let badge_txt = if is_pos {
                user.badge_short.as_str()
            } else {
                user.badge_long.as_str()
            };
            let _ = self.side_badge_text.set_color(ctx.window, side_col);
            let _ = self.side_badge_text.set_text(ctx.window, badge_txt);
        }

        let price_decimals = listing.map(|l| l.price_decimals);
        let qty_decimals = listing.map(|l| l.qty_decimals);
        let price_dirty = user.force_styles
            || self.last_price != Some(row.price)
            || self.last_listing_id != Some(row.listing_id);
        let qty_dirty = show_qty
            && (user.force_styles
                || self.last_qty != Some(row.base_quantity)
                || self.last_listing_id != Some(row.listing_id));
        let notional_col = match tier {
            LiquidationTier::Normal => user.theme.palette.text_primary,
            LiquidationTier::Large | LiquidationTier::Whale => side_col,
        };
        let notional_col_dirty =
            user.force_styles || self.last_notional_color != Some(notional_col);
        let notional_dirty = user.force_styles || self.last_notional != Some(row.notional);
        let time_dirty = show_time
            && (user.force_styles
                || self.last_ts != Some(row.timestamp)
                || self.last_tz_secs != tz_secs
                || self.last_ms_time != ms_time);

        if side_dirty {
            let _ = self.price.set_color(ctx.window, side_col);
        }
        if price_dirty {
            let text = format_order_price(row.price, price_decimals);
            let _ = self.price.set_text(ctx.window, text.as_str());
            self.last_price = Some(row.price);
        }

        if qty_dirty {
            let text = format_order_base_qty(row.base_quantity, qty_decimals);
            let _ = self.qty.set_dimmed_decimal(
                ctx.window,
                text.as_str(),
                user.theme.palette.text_secondary,
                user.theme.palette.text_dim,
            );
            self.last_qty = Some(row.base_quantity);
        }

        if notional_col_dirty {
            let _ = self.notional.set_color(ctx.window, notional_col);
            self.last_notional_color = Some(notional_col);
        }
        if notional_dirty {
            let text = format_usd_notional_compact(row.notional_f64);
            let _ = self.notional.set_text(ctx.window, text.as_str());
            self.last_notional = Some(row.notional);
        }

        if time_dirty {
            let text = if ms_time {
                format_time_ms(row.timestamp, user.tz_offset)
            } else {
                format_time_sec(row.timestamp, user.tz_offset)
            };
            let _ = self.time.set_text(ctx.window, text.as_str());
            self.last_ts = Some(row.timestamp);
            self.last_tz_secs = tz_secs;
            self.last_ms_time = ms_time;
        }

        if !meta.slot_reused || self.last_a11y_index != Some(meta.row_index) {
            ctx.window
                .set_a11y_label(self.row_node, format_smolstr!("row {}", meta.row_index));
            self.last_a11y_index = Some(meta.row_index);
        }

        self.last_listing_id = Some(row.listing_id);
        self.last_side = Some(row.position_side);
        self.last_tier = tier;

        let rw = meta.row_rect[2];
        let rh = meta.row_rect[3];
        if rw.is_finite() && rw > 1.0 && rh.is_finite() && rh > 1.0 {
            if user.force_styles
                || self.last_bar_positive != Some(is_pos)
                || self.last_bar_tier != tier
            {
                let vol_scale = match tier {
                    LiquidationTier::Normal => NORMAL_VOL_OPACITY_SCALE,
                    LiquidationTier::Large => LARGE_VOL_OPACITY_SCALE,
                    LiquidationTier::Whale => 1.0,
                };
                self.volume_fill
                    .set_color(ctx.window, side_col.with_opacity(vol_scale));
                self.last_bar_positive = Some(is_pos);
                self.last_bar_tier = tier;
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

            let want_accent_w = match tier {
                LiquidationTier::Normal => 0.0,
                LiquidationTier::Large => LARGE_ACCENT_WIDTH_PX,
                LiquidationTier::Whale => WHALE_ACCENT_WIDTH_PX,
            };
            if want_accent_w > 0.0 {
                self.tier_accent.set_color(ctx.window, side_col);
                self.tier_accent.set_inset_y(user.bar_inset);
                let accent_ratio = clamp_f32(want_accent_w / rw, 0.0011, 1.0);
                self.tier_accent
                    .sync_geometry(ctx.window, meta.row_rect, accent_ratio, false);
                if !self.accent_visible {
                    ctx.window.set_motion_scalar(
                        self.tier_accent.node(),
                        PropertyKind::Opacity,
                        1.0,
                    );
                    self.accent_visible = true;
                }
            } else {
                self.tier_accent.hide(ctx.window);
                if self.accent_visible {
                    ctx.window.set_motion_scalar(
                        self.tier_accent.node(),
                        PropertyKind::Opacity,
                        0.0,
                    );
                    self.accent_visible = false;
                }
            }

            let flash_idx = meta.row_index.saturating_sub(user.range_start);
            let flash_action = user
                .flash_actions
                .get(flash_idx)
                .copied()
                .unwrap_or(SlotFlashAction::EnsureOff);
            match flash_action {
                SlotFlashAction::TriggerFresh {
                    is_positive_impact,
                    peak_opacity,
                    duration_s,
                } => {
                    let col = user.theme.market_color(is_positive_impact);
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
                    is_positive_impact,
                    from_opacity,
                    remaining_s,
                } => {
                    if from_opacity > 0.004 && remaining_s > 0.01 {
                        let col = user.theme.market_color(is_positive_impact);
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
            self.tier_accent.hide(ctx.window);
            if self.accent_visible {
                ctx.window
                    .set_motion_scalar(self.tier_accent.node(), PropertyKind::Opacity, 0.0);
                self.accent_visible = false;
            }
            if self.flash_active {
                self.flash.reset(ctx.window, 0.0);
                self.flash_active = false;
            }
        }
    }

    fn deactivate_slot(&mut self, window: &mut Window) {
        self.volume_fill.hide(window);
        self.tier_accent.hide(window);
        if self.accent_visible {
            window.set_motion_scalar(self.tier_accent.node(), PropertyKind::Opacity, 0.0);
            self.accent_visible = false;
        }
        if self.flash_active {
            self.flash.reset(window, 0.0);
            self.flash_active = false;
        }
        self.last_listing_id = None;
        self.last_side = None;
        self.last_price = None;
        self.last_qty = None;
        self.last_notional = None;
        self.last_ts = None;
        self.last_bar_positive = None;
        self.last_notional_color = None;
        self.last_a11y_index = None;
    }

    fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        let body_w = slot_body_width::<SPLIT>(window, self.row_node);
        if SPLIT {
            let next_show = body_w >= SPLIT_TIME_BREAKPOINT_PX;
            if self.split_show_time != next_show {
                let _ = window.set_layout_style(self.time.node(), split_time_col_layout(next_show));
                self.split_show_time = next_show;
                self.last_ts = None;
            }
        } else {
            let next_tier = UnifiedWidthTier::from_width(body_w);
            if self.width_tier != next_tier {
                let _ =
                    window.set_layout_style(self.price.node(), unified_price_col_layout(next_tier));
                let _ = window.set_layout_style(self.qty.node(), unified_qty_col_layout(next_tier));
                let _ = window
                    .set_layout_style(self.notional.node(), unified_notional_col_layout(next_tier));
                let _ =
                    window.set_layout_style(self.time.node(), unified_time_col_layout(next_tier));
                self.width_tier = next_tier;
                self.last_qty = None;
                self.last_ts = None;
            }
        }

        let is_pos = !matches!(self.last_side, Some(PositionSide::Long));
        let side_col = theme.market_color(is_pos);
        self.symbol
            .sync_theme(window, theme, theme.palette.text_primary);
        if !SPLIT {
            self.side_badge_text.sync_theme(window, theme, side_col);
        }
        self.price.sync_theme(window, theme, side_col);
        if !SPLIT && self.width_tier.shows_qty() {
            self.qty
                .sync_theme(window, theme, theme.palette.text_secondary);
        }
        self.notional
            .sync_theme(window, theme, theme.palette.text_primary);
        if !SPLIT || self.split_show_time {
            self.time
                .sync_theme(window, theme, theme.palette.text_muted);
        }
        self.last_bar_positive = None;
        self.last_notional_color = None;
        self.last_side = None;
        self.last_venue_icon = None;
    }
}

struct LiquidationLane<const SPLIT: bool> {
    lane: StreamLane,
    slot: NodeId,
    list: VirtualListHandle<u64, LiquidationRowSlot<SPLIT>>,
    jump_pill: FloatingNoticeHandle,
    last_rect: LogicalRect,
    last_logical_row_h: f32,
    last_eff_row_h: f32,
    shown: bool,
    keys_scratch: Vec<u64>,
    prev_ids_scratch: Vec<Option<u64>>,
    visible_scratch: Vec<RawOrder>,
    flash_scratch: Vec<SlotFlashAction>,
}

struct SymbolChipSlot {
    chip: ChipHandle,
    symbol: Rc<RefCell<Option<SmolStr>>>,
    last_sym: SmolStr,
    last_offline: bool,
}

struct SymbolOverflowBadge {
    chip: ChipHandle,
    last_count: usize,
}

struct FilterPanelDom {
    popover_venues: Vec<VenueId>,
    venues_shared: Rc<RefCell<Vec<VenueId>>>,
    reset_btn: ButtonHandle,
    venue_select: MultiSelectHandle,
    notional_select: SelectHandle,
    symbol_section_label: NodeId,
    select_symbols_btn: ButtonHandle,
    symbol_empty_label: NodeId,
    chip_slots: [SymbolChipSlot; 2],
    overflow_badge: SymbolOverflowBadge,
    last_symbol_count: usize,
    last_empty_visible: bool,
}

struct AudioPanelDom {
    sound_switch: SwitchHandle,
    threshold_select: SelectHandle,
}

enum ActivePopoverKind {
    FilterPanel(Box<FilterPanelDom>),
    AudioPanel(Box<AudioPanelDom>),
}

enum ActivePopupDom {
    Popover {
        handle: PopoverHandle,
        kind: Box<ActivePopoverKind>,
    },
    Menu {
        handle: MenuHandle,
    },
}

pub struct LiquidationsView {
    header_slot: NodeId,
    body_root: NodeId,
    audio_btn: ButtonHandle,
    filter_bar: NodeId,
    mode_seg_slot: NodeId,
    mode_seg: SegmentedControlHandle,
    mode_glyphs: [MarketModeGlyphHandle; 4],
    filter_btn: ButtonHandle,
    single_header_row: NodeId,
    single_header_instrument: NodeId,
    single_header_price: NodeId,
    single_header_qty: NodeId,
    single_header_notional: NodeId,
    single_header_time: NodeId,
    split_header_row: NodeId,
    split_header_divider: NodeId,
    split_short_header_instrument: NodeId,
    split_short_header_price: NodeId,
    split_short_header_notional: NodeId,
    split_short_header_time: NodeId,
    split_long_header_instrument: NodeId,
    split_long_header_price: NodeId,
    split_long_header_notional: NodeId,
    split_long_header_time: NodeId,
    header_divider: NodeId,
    primary: LiquidationLane<false>,
    split_container: NodeId,
    split_short: LiquidationLane<true>,
    split_divider: NodeId,
    split_long: LiquidationLane<true>,
    empty_notice_wrap: NodeId,
    empty_notice_text: NodeId,
    empty_notice_visible: bool,
    last_empty_notice: SmolStr,
    summary_bar: NodeId,
    window_select_slot: NodeId,
    window_btn: NodeId,
    short_metric_node: NodeId,
    dominance_track: NodeId,
    dominance_short_bar: NodeId,
    dominance_long_bar: NodeId,
    long_metric_node: NodeId,
    active_mode: LiquidationsDisplayMode,
    audio_enabled: bool,
    width_tier: UnifiedWidthTier,
    split_show_time: bool,
    summary_show_usd: bool,
    last_filter_count: usize,
    last_short_metric_text: SmolStr,
    last_long_metric_text: SmolStr,
    last_dominance_rect: LogicalRect,
    dominance_initialized: bool,
    dominance_short_w: f32,
    dominance_long_x: f32,
    dominance_long_w: f32,
    active_popup: Option<ActivePopupDom>,
    actions: Rc<RefCell<Vec<ViewAction>>>,
}

impl LiquidationsView {
    pub fn mount(
        body_slot: NodeId,
        header_slot: NodeId,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        config: &LiquidationsConfig,
    ) -> Self {
        let theme = ui.theme.clone();
        let p = theme.palette;
        let divider_color = p.divider;
        let actions = Rc::new(RefCell::new(Vec::with_capacity(24)));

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
            grid_a11y_label(lang),
            None,
        );

        let (_, filter_bar) = PaneToolbar::new()
            .justify_between(true)
            .mount(ui, body_root);

        let mode_seg_slot = ui.mount_box(
            filter_bar,
            LayoutStyle::default().row().align_center().flex_shrink(0.0),
            VisualStyle::default(),
        );
        let (mode_seg, mode_glyphs) = mount_mode_segmented(
            ui,
            mode_seg_slot,
            lang,
            config.display_mode,
            Rc::clone(&actions),
        );

        let init_width = ui.window.viewport().width.value();

        let filter_right = ui.mount_box(
            filter_bar,
            LayoutStyle::default()
                .row()
                .align_center()
                .flex_shrink(0.0)
                .gap(px(FILTER_BAR_GAP_PX), px(0.0)),
            VisualStyle::default(),
        );

        let init_filter_count = config.active_filter_count();
        let count_label = (init_filter_count > 0).then(|| format_smolstr!("{init_filter_count}"));
        let filter_tip = filter_button_a11y_text(lang, init_filter_count);
        let q_filter = Rc::clone(&actions);
        let filter_btn = Button::icon(IconName::Filter, filter_tip.clone())
            .inline_label(count_label)
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .tabular(true)
            .active(init_filter_count > 0)
            .tooltip(filter_tip)
            .mount_with(ui, filter_right, move || {
                q_filter.borrow_mut().push(ViewAction::ToggleFilterPopover);
            });
        ui.set_a11y_expanded(filter_btn.root(), Some(false));

        let audio_btn = mount_audio_button(
            ui,
            filter_right,
            lang,
            config.audio_enabled,
            Rc::clone(&actions),
        );

        let width_tier = UnifiedWidthTier::from_width(init_width);
        let split_show_time = init_width >= SPLIT_TIME_BREAKPOINT_PX;
        let summary_show_usd = init_width >= SUMMARY_USD_BREAKPOINT_PX;

        let muted = p.text_muted;
        let single_header_row = ui.mount_box(
            body_root,
            single_header_row_layout(!config.display_mode.is_split()),
            VisualStyle::default(),
        );
        let single_header_instrument = ui.mount_text_styled(
            single_header_row,
            lang.text("common.instrument"),
            header_text_style(&ui.theme, muted, TextAlign::Start),
            unified_instrument_col_layout(),
        );
        ui.set_a11y(
            single_header_instrument,
            accesskit::Role::ColumnHeader,
            lang.text("common.instrument"),
            None,
        );
        let single_header_price = ui.mount_text_styled(
            single_header_row,
            lang.text("common.price"),
            header_text_style(&ui.theme, muted, TextAlign::End),
            unified_price_col_layout(width_tier),
        );
        ui.set_a11y(
            single_header_price,
            accesskit::Role::ColumnHeader,
            lang.text("common.price"),
            None,
        );
        let single_header_qty = ui.mount_text_styled(
            single_header_row,
            lang.text("widget.liquidations.quantity"),
            header_text_style(&ui.theme, muted, TextAlign::End),
            unified_qty_col_layout(width_tier),
        );
        ui.set_a11y(
            single_header_qty,
            accesskit::Role::ColumnHeader,
            lang.text("widget.liquidations.quantity"),
            None,
        );
        ui.set_a11y_hidden(single_header_qty, !width_tier.shows_qty());
        let single_header_notional = ui.mount_text_styled(
            single_header_row,
            lang.text("widget.liquidations.notional"),
            header_text_style(&ui.theme, muted, TextAlign::End),
            unified_notional_col_layout(width_tier),
        );
        ui.set_a11y(
            single_header_notional,
            accesskit::Role::ColumnHeader,
            lang.text("widget.liquidations.notional"),
            None,
        );
        let single_header_time = ui.mount_text_styled(
            single_header_row,
            lang.text("common.time"),
            header_text_style(&ui.theme, muted, TextAlign::End),
            unified_time_col_layout(width_tier),
        );
        ui.set_a11y(
            single_header_time,
            accesskit::Role::ColumnHeader,
            lang.text("common.time"),
            None,
        );

        let split_header_row = ui.mount_box(
            body_root,
            split_header_row_layout(config.display_mode.is_split()),
            VisualStyle::default(),
        );
        let split_short_hdr = ui.mount_box(
            split_header_row,
            split_side_header_layout(),
            VisualStyle::default(),
        );
        let split_short_header_instrument = ui.mount_text_styled(
            split_short_hdr,
            lang.text("widget.liquidations.shorts_stream"),
            header_text_style(&ui.theme, ui.theme.market_color(true), TextAlign::Start),
            split_instrument_col_layout(),
        );
        ui.set_a11y(
            split_short_header_instrument,
            accesskit::Role::ColumnHeader,
            lang.text("widget.liquidations.shorts_stream"),
            None,
        );
        let split_short_header_price = ui.mount_text_styled(
            split_short_hdr,
            lang.text("common.price"),
            header_text_style(&ui.theme, muted, TextAlign::End),
            split_price_col_layout(),
        );
        let split_short_header_notional = ui.mount_text_styled(
            split_short_hdr,
            lang.text("widget.liquidations.notional"),
            header_text_style(&ui.theme, muted, TextAlign::End),
            split_notional_col_layout(),
        );
        let split_short_header_time = ui.mount_text_styled(
            split_short_hdr,
            lang.text("common.time"),
            header_text_style(&ui.theme, muted, TextAlign::End),
            split_time_col_layout(split_show_time),
        );

        let split_header_divider = ui.mount_box(
            split_header_row,
            LayoutStyle::default()
                .width(px(1.0))
                .height_percent(1.0)
                .flex_shrink(0.0),
            VisualStyle::default().with_background(divider_color),
        );

        let split_long_hdr = ui.mount_box(
            split_header_row,
            split_side_header_layout(),
            VisualStyle::default(),
        );
        let split_long_header_instrument = ui.mount_text_styled(
            split_long_hdr,
            lang.text("widget.liquidations.longs_stream"),
            header_text_style(&ui.theme, ui.theme.market_color(false), TextAlign::Start),
            split_instrument_col_layout(),
        );
        ui.set_a11y(
            split_long_header_instrument,
            accesskit::Role::ColumnHeader,
            lang.text("widget.liquidations.longs_stream"),
            None,
        );
        let split_long_header_price = ui.mount_text_styled(
            split_long_hdr,
            lang.text("common.price"),
            header_text_style(&ui.theme, muted, TextAlign::End),
            split_price_col_layout(),
        );
        let split_long_header_notional = ui.mount_text_styled(
            split_long_hdr,
            lang.text("widget.liquidations.notional"),
            header_text_style(&ui.theme, muted, TextAlign::End),
            split_notional_col_layout(),
        );
        let split_long_header_time = ui.mount_text_styled(
            split_long_hdr,
            lang.text("common.time"),
            header_text_style(&ui.theme, muted, TextAlign::End),
            split_time_col_layout(split_show_time),
        );

        let header_divider = mount_divider(ui, body_root, divider_color);

        let body_stage = ui.mount_box(
            body_root,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_grow(1.0)
                .flex_basis(px(0.0))
                .min_height(px(0.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let primary = mount_liquidation_lane::<false>(
            ui,
            body_stage,
            StreamLane::Primary,
            !config.display_mode.is_split(),
            lang,
            Rc::clone(&actions),
        );

        let split_container = ui.mount_box(
            body_stage,
            split_container_layout(config.display_mode.is_split()),
            VisualStyle::default(),
        );
        let split_short = mount_liquidation_lane::<true>(
            ui,
            split_container,
            StreamLane::SplitShort,
            config.display_mode.is_split(),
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
        let split_long = mount_liquidation_lane::<true>(
            ui,
            split_container,
            StreamLane::SplitLong,
            config.display_mode.is_split(),
            lang,
            Rc::clone(&actions),
        );

        let empty_notice_wrap = ui.mount_box(
            body_stage,
            LayoutStyle::default()
                .absolute()
                .inset_all(px(0.0))
                .column()
                .align_center()
                .justify_center()
                .padding(LogicalEdges::xy(px(16.0), px(8.0)))
                .overflow_hidden(),
            VisualStyle::default().with_opacity(0.0),
        );
        ui.set_local_layer(empty_notice_wrap, LocalLayer::Overlay);
        ui.window.set_pointer_transparent(empty_notice_wrap, true);
        ui.set_a11y_hidden(empty_notice_wrap, true);

        let empty_notice_text = ui.mount_text_styled(
            empty_notice_wrap,
            SmolStr::new_static(""),
            micro_text_style(&ui.theme, p.text_muted, TextAlign::Center),
            LayoutStyle::default().width_percent(1.0).min_width(px(0.0)),
        );
        ui.window.set_pointer_transparent(empty_notice_text, true);
        ui.set_a11y_hidden(empty_notice_text, true);

        let (summary_bar, summary_left, summary_right) = PaneFooter::new().mount(ui, body_root);
        ui.set_a11y(
            summary_bar,
            accesskit::Role::Meter,
            lang.text("widget.liquidations.dominance_meter"),
            Some(SmolStr::new_static("50.0% / 50.0%")),
        );

        let window_select_slot = ui.mount_box(
            summary_left,
            LayoutStyle::default().row().align_center().flex_shrink(0.0),
            VisualStyle::default(),
        );
        let window_btn = mount_window_select(
            ui,
            window_select_slot,
            lang,
            config.stats_window,
            Rc::clone(&actions),
        );

        let short_metric_node = ui.mount_text_styled(
            summary_left,
            SmolStr::new_static("50.0%"),
            summary_text_style(&ui.theme, ui.theme.market_color(true), TextAlign::Start),
            summary_metric_layout(summary_show_usd),
        );

        let dominance_track = ui.mount_box(
            summary_left,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .flex_basis(px(0.0))
                .min_width(px(24.0))
                .height(px(DOMINANCE_BAR_HEIGHT_INNER_PX))
                .relative()
                .overflow_hidden(),
            VisualStyle::default()
                .with_background(divider_color)
                .with_radius(ui.theme.radius.base),
        );
        ui.window.set_pointer_transparent(dominance_track, true);
        let dominance_short_bar =
            mount_dominance_segment(ui, dominance_track, ui.theme.market_color(true));
        let dominance_long_bar =
            mount_dominance_segment(ui, dominance_track, ui.theme.market_color(false));

        let long_metric_node = ui.mount_text_styled(
            summary_right,
            SmolStr::new_static("50.0%"),
            summary_text_style(&ui.theme, ui.theme.market_color(false), TextAlign::End),
            summary_metric_layout(summary_show_usd),
        );

        let q_root_key = Rc::clone(&actions);
        ui.window
            .on_event(body_root, EventPhase::Bubble, move |ev, _| {
                if let RoutedEvent::KeyDown {
                    key: KeyCode::Escape,
                    ..
                } = ev.event
                {
                    q_root_key.borrow_mut().push(ViewAction::EscapePressed);
                    return Propagation::Stop;
                }
                Propagation::Continue
            });

        Self {
            header_slot,
            body_root,
            audio_btn,
            filter_bar,
            mode_seg_slot,
            mode_seg,
            mode_glyphs,
            filter_btn,
            single_header_row,
            single_header_instrument,
            single_header_price,
            single_header_qty,
            single_header_notional,
            single_header_time,
            split_header_row,
            split_header_divider,
            split_short_header_instrument,
            split_short_header_price,
            split_short_header_notional,
            split_short_header_time,
            split_long_header_instrument,
            split_long_header_price,
            split_long_header_notional,
            split_long_header_time,
            header_divider,
            primary,
            split_container,
            split_short,
            split_divider,
            split_long,
            empty_notice_wrap,
            empty_notice_text,
            empty_notice_visible: false,
            last_empty_notice: SmolStr::new_static(""),
            summary_bar,
            window_select_slot,
            window_btn,
            short_metric_node,
            dominance_track,
            dominance_short_bar,
            dominance_long_bar,
            long_metric_node,
            active_mode: config.display_mode,
            audio_enabled: config.audio_enabled,
            width_tier,
            split_show_time,
            summary_show_usd,
            last_filter_count: init_filter_count,
            last_short_metric_text: SmolStr::new_static("50.0%"),
            last_long_metric_text: SmolStr::new_static("50.0%"),
            last_dominance_rect: LogicalRect::ZERO,
            dominance_initialized: false,
            dominance_short_w: 0.0,
            dominance_long_x: 0.0,
            dominance_long_w: 0.0,
            active_popup: None,
            actions,
        }
    }

    pub fn drain_actions(&self, out: &mut Vec<ViewAction>) {
        out.extend(self.actions.borrow_mut().drain(..));
    }

    pub fn clear_actions(&self) {
        self.actions.borrow_mut().clear();
    }

    pub const fn header_slot_node(&self) -> NodeId {
        self.header_slot
    }

    pub const fn body_root(&self) -> NodeId {
        self.body_root
    }

    pub const fn filter_bar_node(&self) -> NodeId {
        self.filter_bar
    }

    pub const fn mode_segmented_node(&self) -> NodeId {
        self.mode_seg.root()
    }

    pub const fn filter_btn_node(&self) -> NodeId {
        self.filter_btn.root()
    }

    pub fn filter_count_node(&self) -> NodeId {
        self.filter_btn.label_node().expect("filter count label")
    }

    pub fn filter_popover_root_node(&self) -> Option<NodeId> {
        match &self.active_popup {
            Some(ActivePopupDom::Popover { handle, kind })
                if matches!(kind.as_ref(), ActivePopoverKind::FilterPanel(_)) =>
            {
                Some(handle.panel())
            }
            _ => None,
        }
    }

    pub fn filter_popover_venue_select(&self) -> Option<MultiSelectHandle> {
        match &self.active_popup {
            Some(ActivePopupDom::Popover { kind, .. }) => match kind.as_ref() {
                ActivePopoverKind::FilterPanel(panel) => Some(panel.venue_select.clone()),
                ActivePopoverKind::AudioPanel(_) => None,
            },
            _ => None,
        }
    }

    pub fn filter_popover_notional_select(&self) -> Option<SelectHandle> {
        match &self.active_popup {
            Some(ActivePopupDom::Popover { kind, .. }) => match kind.as_ref() {
                ActivePopoverKind::FilterPanel(panel) => Some(panel.notional_select.clone()),
                ActivePopoverKind::AudioPanel(_) => None,
            },
            _ => None,
        }
    }

    pub fn filter_popover_reset_btn(&self) -> Option<NodeId> {
        match &self.active_popup {
            Some(ActivePopupDom::Popover { kind, .. }) => match kind.as_ref() {
                ActivePopoverKind::FilterPanel(panel) => Some(panel.reset_btn.root()),
                ActivePopoverKind::AudioPanel(_) => None,
            },
            _ => None,
        }
    }

    pub fn filter_popover_select_symbols_btn(&self) -> Option<NodeId> {
        match &self.active_popup {
            Some(ActivePopupDom::Popover { kind, .. }) => match kind.as_ref() {
                ActivePopoverKind::FilterPanel(panel) => Some(panel.select_symbols_btn.root()),
                ActivePopoverKind::AudioPanel(_) => None,
            },
            _ => None,
        }
    }

    pub fn filter_popover_symbol_empty_node(&self) -> Option<NodeId> {
        match &self.active_popup {
            Some(ActivePopupDom::Popover { kind, .. }) => match kind.as_ref() {
                ActivePopoverKind::FilterPanel(panel) => Some(panel.symbol_empty_label),
                ActivePopoverKind::AudioPanel(_) => None,
            },
            _ => None,
        }
    }

    pub fn filter_popover_chip_nodes(&self) -> Option<[NodeId; 2]> {
        match &self.active_popup {
            Some(ActivePopupDom::Popover { kind, .. }) => match kind.as_ref() {
                ActivePopoverKind::FilterPanel(panel) => Some([
                    panel.chip_slots[0].chip.root(),
                    panel.chip_slots[1].chip.root(),
                ]),
                ActivePopoverKind::AudioPanel(_) => None,
            },
            _ => None,
        }
    }

    pub fn filter_popover_chip_remove_nodes(&self) -> Option<[NodeId; 2]> {
        match &self.active_popup {
            Some(ActivePopupDom::Popover { kind, .. }) => match kind.as_ref() {
                ActivePopoverKind::FilterPanel(panel) => Some([
                    panel.chip_slots[0]
                        .chip
                        .remove_button()
                        .expect("removable chip"),
                    panel.chip_slots[1]
                        .chip
                        .remove_button()
                        .expect("removable chip"),
                ]),
                ActivePopoverKind::AudioPanel(_) => None,
            },
            _ => None,
        }
    }

    pub fn filter_popover_overflow_node(&self) -> Option<NodeId> {
        match &self.active_popup {
            Some(ActivePopupDom::Popover { kind, .. }) => match kind.as_ref() {
                ActivePopoverKind::FilterPanel(panel) => Some(panel.overflow_badge.chip.root()),
                ActivePopoverKind::AudioPanel(_) => None,
            },
            _ => None,
        }
    }

    pub fn audio_popover_root_node(&self) -> Option<NodeId> {
        match &self.active_popup {
            Some(ActivePopupDom::Popover { handle, kind })
                if matches!(kind.as_ref(), ActivePopoverKind::AudioPanel(_)) =>
            {
                Some(handle.panel())
            }
            _ => None,
        }
    }

    pub fn audio_popover_sound_switch(&self) -> Option<NodeId> {
        match &self.active_popup {
            Some(ActivePopupDom::Popover { kind, .. }) => match kind.as_ref() {
                ActivePopoverKind::AudioPanel(panel) => Some(panel.sound_switch.root()),
                ActivePopoverKind::FilterPanel(_) => None,
            },
            _ => None,
        }
    }

    pub fn audio_popover_threshold_select(&self) -> Option<SelectHandle> {
        match &self.active_popup {
            Some(ActivePopupDom::Popover { kind, .. }) => match kind.as_ref() {
                ActivePopoverKind::AudioPanel(panel) => Some(panel.threshold_select.clone()),
                ActivePopoverKind::FilterPanel(_) => None,
            },
            _ => None,
        }
    }

    pub const fn summary_bar_node(&self) -> NodeId {
        self.summary_bar
    }

    pub const fn window_btn_node(&self) -> NodeId {
        self.window_btn
    }

    pub fn audio_btn_node(&self) -> NodeId {
        self.audio_btn.root()
    }

    pub fn audio_icon_node(&self) -> NodeId {
        self.audio_btn.icon_node().expect("audio icon")
    }

    pub const fn dominance_bars(&self) -> (NodeId, NodeId) {
        (self.dominance_short_bar, self.dominance_long_bar)
    }

    pub const fn summary_metric_nodes(&self) -> (NodeId, NodeId) {
        (self.short_metric_node, self.long_metric_node)
    }

    pub const fn single_header_nodes(&self) -> (NodeId, NodeId, NodeId, NodeId, NodeId) {
        (
            self.single_header_instrument,
            self.single_header_price,
            self.single_header_qty,
            self.single_header_notional,
            self.single_header_time,
        )
    }

    pub const fn split_header_nodes(&self, is_short: bool) -> (NodeId, NodeId, NodeId, NodeId) {
        if is_short {
            (
                self.split_short_header_instrument,
                self.split_short_header_price,
                self.split_short_header_notional,
                self.split_short_header_time,
            )
        } else {
            (
                self.split_long_header_instrument,
                self.split_long_header_price,
                self.split_long_header_notional,
                self.split_long_header_time,
            )
        }
    }

    pub const fn width_tier(&self) -> UnifiedWidthTier {
        self.width_tier
    }

    pub const fn split_show_time(&self) -> bool {
        self.split_show_time
    }

    pub fn mode_button_node(&self, mode: LiquidationsDisplayMode) -> NodeId {
        let buttons = self.mode_seg.buttons();
        buttons[mode_index(mode).min(buttons.len().saturating_sub(1))]
    }

    pub fn mode_glyph_node(&self, mode: LiquidationsDisplayMode) -> NodeId {
        self.mode_glyphs[mode_index(mode)].node()
    }

    pub fn lane_hover_overlay_nodes(&self, lane: StreamLane) -> (NodeId, NodeId) {
        let (_, row_veil, edge_line) = match lane {
            StreamLane::Primary => self.primary.list.hover_overlay_nodes(),
            StreamLane::SplitShort => self.split_short.list.hover_overlay_nodes(),
            StreamLane::SplitLong => self.split_long.list.hover_overlay_nodes(),
        };
        (row_veil, edge_line)
    }

    pub fn lane_hover_slot(&self, lane: StreamLane) -> Option<usize> {
        let (hovered, range) = match lane {
            StreamLane::Primary => (
                self.primary.list.hovered_index(),
                self.primary.list.visible_range(),
            ),
            StreamLane::SplitShort => (
                self.split_short.list.hovered_index(),
                self.split_short.list.visible_range(),
            ),
            StreamLane::SplitLong => (
                self.split_long.list.hovered_index(),
                self.split_long.list.visible_range(),
            ),
        };
        let idx = hovered?;
        range.contains(&idx).then(|| idx - range.start)
    }

    pub fn lane_slot(&self, lane: StreamLane) -> NodeId {
        match lane {
            StreamLane::Primary => self.primary.slot,
            StreamLane::SplitShort => self.split_short.slot,
            StreamLane::SplitLong => self.split_long.slot,
        }
    }

    pub fn lane_viewport_node(&self, lane: StreamLane) -> NodeId {
        match lane {
            StreamLane::Primary => self.primary.list.root(),
            StreamLane::SplitShort => self.split_short.list.root(),
            StreamLane::SplitLong => self.split_long.list.root(),
        }
    }

    pub fn is_lane_scrollbar_visible(&self, lane: StreamLane) -> bool {
        match lane {
            StreamLane::Primary => self.primary.list.is_scrollbar_visible(),
            StreamLane::SplitShort => self.split_short.list.is_scrollbar_visible(),
            StreamLane::SplitLong => self.split_long.list.is_scrollbar_visible(),
        }
    }

    pub fn lane_jump_pill(&self, lane: StreamLane) -> NodeId {
        match lane {
            StreamLane::Primary => self.primary.jump_pill.root(),
            StreamLane::SplitShort => self.split_short.jump_pill.root(),
            StreamLane::SplitLong => self.split_long.jump_pill.root(),
        }
    }

    pub fn lane_scroll_y(&self, lane: StreamLane) -> f32 {
        match lane {
            StreamLane::Primary => self.primary.list.scroll_y(),
            StreamLane::SplitShort => self.split_short.list.scroll_y(),
            StreamLane::SplitLong => self.split_long.list.scroll_y(),
        }
    }

    pub fn lane_eff_row_height(&self, lane: StreamLane) -> f32 {
        match lane {
            StreamLane::Primary => self.primary.list.effective_row_height(),
            StreamLane::SplitShort => self.split_short.list.effective_row_height(),
            StreamLane::SplitLong => self.split_long.list.effective_row_height(),
        }
    }

    pub fn lane_visible_range(&self, lane: StreamLane) -> std::ops::Range<usize> {
        match lane {
            StreamLane::Primary => self.primary.list.visible_range(),
            StreamLane::SplitShort => self.split_short.list.visible_range(),
            StreamLane::SplitLong => self.split_long.list.visible_range(),
        }
    }

    pub fn lane_row_node(&self, lane: StreamLane, slot: usize) -> Option<NodeId> {
        match lane {
            StreamLane::Primary => self.primary.list.row_node_for_visible(slot),
            StreamLane::SplitShort => self.split_short.list.row_node_for_visible(slot),
            StreamLane::SplitLong => self.split_long.list.row_node_for_visible(slot),
        }
    }

    pub fn lane_row_venue_icon(&self, lane: StreamLane, slot: usize) -> Option<NodeId> {
        match lane {
            StreamLane::Primary => self
                .primary
                .list
                .slot_for_visible(slot)
                .map(|r| r.venue_icon),
            StreamLane::SplitShort => self
                .split_short
                .list
                .slot_for_visible(slot)
                .map(|r| r.venue_icon),
            StreamLane::SplitLong => self
                .split_long
                .list
                .slot_for_visible(slot)
                .map(|r| r.venue_icon),
        }
    }

    pub fn lane_row_cells(
        &self,
        lane: StreamLane,
        slot: usize,
    ) -> Option<(NodeId, NodeId, NodeId, NodeId, NodeId)> {
        match lane {
            StreamLane::Primary => self.primary.list.slot_for_visible(slot).map(|r| {
                (
                    r.symbol.node(),
                    r.price.node(),
                    r.qty.node(),
                    r.notional.node(),
                    r.time.node(),
                )
            }),
            StreamLane::SplitShort => self.split_short.list.slot_for_visible(slot).map(|r| {
                (
                    r.symbol.node(),
                    r.price.node(),
                    r.qty.node(),
                    r.notional.node(),
                    r.time.node(),
                )
            }),
            StreamLane::SplitLong => self.split_long.list.slot_for_visible(slot).map(|r| {
                (
                    r.symbol.node(),
                    r.price.node(),
                    r.qty.node(),
                    r.notional.node(),
                    r.time.node(),
                )
            }),
        }
    }

    pub fn lane_flash_node(&self, lane: StreamLane, slot: usize) -> Option<NodeId> {
        match lane {
            StreamLane::Primary => self
                .primary
                .list
                .slot_for_visible(slot)
                .map(|r| r.flash.node()),
            StreamLane::SplitShort => self
                .split_short
                .list
                .slot_for_visible(slot)
                .map(|r| r.flash.node()),
            StreamLane::SplitLong => self
                .split_long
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
            StreamLane::SplitShort => self
                .split_short
                .list
                .slot_for_visible(slot)
                .map(|r| r.volume_fill.node()),
            StreamLane::SplitLong => self
                .split_long
                .list
                .slot_for_visible(slot)
                .map(|r| r.volume_fill.node()),
        }
    }

    pub fn lane_tier_accent_node(&self, lane: StreamLane, slot: usize) -> Option<NodeId> {
        match lane {
            StreamLane::Primary => self
                .primary
                .list
                .slot_for_visible(slot)
                .map(|r| r.tier_accent.node()),
            StreamLane::SplitShort => self
                .split_short
                .list
                .slot_for_visible(slot)
                .map(|r| r.tier_accent.node()),
            StreamLane::SplitLong => self
                .split_long
                .list
                .slot_for_visible(slot)
                .map(|r| r.tier_accent.node()),
        }
    }

    pub fn clear_hover(&mut self, window: &mut Window) {
        self.primary.list.set_hover_index(window, None, 0.0);
        self.split_short.list.set_hover_index(window, None, 0.0);
        self.split_long.list.set_hover_index(window, None, 0.0);
    }

    pub fn active_popup_root(&self) -> Option<NodeId> {
        self.active_popup.as_ref().map(|p| match p {
            ActivePopupDom::Popover { handle, .. } => handle.panel(),
            ActivePopupDom::Menu { handle } => handle.panel(),
        })
    }

    pub fn set_display_mode(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        mode: LiquidationsDisplayMode,
    ) {
        if self.active_mode == mode {
            return;
        }
        let prev_idx = mode_index(self.active_mode);
        let next_idx = mode_index(mode);
        let was_split = self.active_mode.is_split();
        let now_split = mode.is_split();
        self.active_mode = mode;
        if was_split != now_split {
            let _ = window
                .set_layout_style(self.single_header_row, single_header_row_layout(!now_split));
            let _ =
                window.set_layout_style(self.split_header_row, split_header_row_layout(now_split));
            let _ = window.set_layout_style(self.primary.slot, stream_slot_layout(!now_split));
            let _ =
                window.set_layout_style(self.split_container, split_container_layout(now_split));
            self.primary.shown = !now_split;
            self.split_short.shown = now_split;
            self.split_long.shown = now_split;
            if now_split {
                self.primary.jump_pill.hide(window);
                self.primary.list.clear_content(window);
            } else {
                self.split_short.jump_pill.hide(window);
                self.split_long.jump_pill.hide(window);
                self.split_short.list.clear_content(window);
                self.split_long.list.clear_content(window);
            }
        }
        if self.mode_seg.set_selected(window, next_idx, theme) {
            self.mode_glyphs[prev_idx].sync(window, theme, false);
            self.mode_glyphs[next_idx].sync(window, theme, true);
        }
    }

    pub fn sync_audio_button(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        _lang: &LanguageState,
        enabled: bool,
    ) {
        if self.audio_enabled == enabled {
            return;
        }
        self.audio_enabled = enabled;
        self.audio_btn.set_icon(
            window,
            if enabled {
                IconName::Bell
            } else {
                IconName::BellSlash
            },
            theme,
        );
        window.set_a11y_toggled(
            self.audio_btn.root(),
            Some(if enabled {
                accesskit::Toggled::True
            } else {
                accesskit::Toggled::False
            }),
        );
    }

    pub fn sync_responsive_layout(&mut self, window: &mut Window, theme: &Arc<Theme>) -> bool {
        let w = window.node_screen_rect(self.body_root).size.width.value();
        let eff_w = if w.is_finite() && w > 1.0 {
            w
        } else {
            window.viewport().width.value()
        };
        let next_tier = UnifiedWidthTier::from_width(eff_w);
        let next_split_time = eff_w >= SPLIT_TIME_BREAKPOINT_PX;
        let next_summary_usd = eff_w >= SUMMARY_USD_BREAKPOINT_PX;

        let mut changed = false;
        if next_tier != self.width_tier {
            self.width_tier = next_tier;
            let _ = window.set_layout_style(
                self.single_header_price,
                unified_price_col_layout(next_tier),
            );
            let _ =
                window.set_layout_style(self.single_header_qty, unified_qty_col_layout(next_tier));
            window.set_a11y_hidden(self.single_header_qty, !next_tier.shows_qty());
            let _ = window.set_layout_style(
                self.single_header_notional,
                unified_notional_col_layout(next_tier),
            );
            let _ = window
                .set_layout_style(self.single_header_time, unified_time_col_layout(next_tier));
            self.primary.list.sync_theme(window, theme);
            changed = true;
        }

        if next_split_time != self.split_show_time {
            self.split_show_time = next_split_time;
            let lay = split_time_col_layout(next_split_time);
            let _ = window.set_layout_style(self.split_short_header_time, lay.clone());
            let _ = window.set_layout_style(self.split_long_header_time, lay);
            self.split_short.list.sync_theme(window, theme);
            self.split_long.list.sync_theme(window, theme);
            changed = true;
        }

        if next_summary_usd != self.summary_show_usd {
            self.summary_show_usd = next_summary_usd;
            let lay = summary_metric_layout(next_summary_usd);
            let _ = window.set_layout_style(self.short_metric_node, lay.clone());
            let _ = window.set_layout_style(self.long_metric_node, lay);
            changed = true;
        }

        changed
    }

    pub fn sync_filter_bar(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        config: &LiquidationsConfig,
        force: bool,
    ) {
        let count = config.active_filter_count();
        if !force && self.last_filter_count == count {
            return;
        }
        self.last_filter_count = count;
        let count_label = (count > 0).then(|| format_smolstr!("{count}"));
        let _ = self.filter_btn.set_inline_label(window, count_label, theme);
        let _ = self.filter_btn.set_active(window, count > 0, theme);
        if force {
            self.filter_btn.sync_theme(window, theme);
        }
        let tip = filter_button_a11y_text(lang, count);
        window.set_a11y_label(self.filter_btn.root(), tip.clone());
        window.set_tooltip(self.filter_btn.root(), Some(tip));
    }

    pub fn sync_empty_notice(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        message: Option<SmolStr>,
        force: bool,
    ) {
        let visible = message.is_some();
        let next_text = message.unwrap_or_else(|| SmolStr::new_static(""));
        if force || self.empty_notice_visible != visible {
            self.empty_notice_visible = visible;
            let _ = window.set_visual_style(
                self.empty_notice_wrap,
                VisualStyle::default().with_opacity(if visible { 1.0 } else { 0.0 }),
            );
            window.set_a11y_hidden(self.empty_notice_wrap, !visible);
        }
        if force || self.last_empty_notice != next_text {
            self.last_empty_notice = next_text.clone();
            window.set_text_content_paint_only(
                self.empty_notice_text,
                TextContent::styled(
                    next_text,
                    micro_text_style(theme, theme.palette.text_muted, TextAlign::Center),
                ),
            );
        }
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
        let est_body =
            (viewport.height.value() - pane_header - fixed_body_chrome_px(theme) - banner_pad)
                .max(eff_row_h);
        ((est_body / eff_row_h).floor() as usize).max(1)
    }

    pub fn geometry_changed(&self, window: &Window, theme: &Theme) -> bool {
        let logical_h = logical_row_height(theme);
        let eff_row_h = effective_row_height(window, theme);
        let dom_rect = window.node_screen_rect(self.dominance_track);
        let active_changed = if self.active_mode.is_split() {
            lane_geometry_changed(window, &self.split_short, logical_h, eff_row_h)
                || lane_geometry_changed(window, &self.split_long, logical_h, eff_row_h)
        } else {
            lane_geometry_changed(window, &self.primary, logical_h, eff_row_h)
        };
        active_changed || !rects_close(dom_rect, self.last_dominance_rect)
    }

    pub fn sync_lane(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        engine: &LiquidationsEngine,
        params: SyncLaneParams,
        flash: &mut LiquidationsFlashTracker,
        candidates: &[FlashCandidate],
    ) {
        let rows = match params.lane {
            StreamLane::Primary => engine.rows_for_filter(self.active_mode.side_filter()),
            StreamLane::SplitShort => engine.short_rows(),
            StreamLane::SplitLong => engine.long_rows(),
        };
        let theme = Arc::clone(&ui.theme);
        let now_s = ui.window.clock_s();
        let reduce_motion = theme.config.reduce_motion || ui.window.reduce_motion();
        let impact_filter = match params.lane {
            StreamLane::Primary => self
                .active_mode
                .side_filter()
                .map(|s| matches!(s, PositionSide::Short)),
            StreamLane::SplitShort => Some(true),
            StreamLane::SplitLong => Some(false),
        };
        let flash_flags = FlashReconcileFlags {
            now_s,
            allow_trigger: params.allow_flash && params.scroll_offset == 0,
            reduce_motion,
            impact_filter,
        };
        let args = LaneSyncArgs {
            theme: &theme,
            lang,
            engine,
            params,
            flash_flags,
            candidates,
            width_tier: self.width_tier,
            split_show_time: self.split_show_time,
        };
        match params.lane {
            StreamLane::Primary => {
                sync_liquidation_lane(ui, &mut self.primary, rows, flash, args);
            }
            StreamLane::SplitShort => {
                sync_liquidation_lane(ui, &mut self.split_short, rows, flash, args);
            }
            StreamLane::SplitLong => {
                sync_liquidation_lane(ui, &mut self.split_long, rows, flash, args);
            }
        }
    }

    pub fn sync_summary_bar(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        summary: WindowSummary,
        snap: bool,
        force: bool,
    ) {
        let short_pct = format_ratio_percent(summary.short_ratio);
        let long_pct = format_ratio_percent(summary.long_ratio);
        let (short_text, long_text) = if self.summary_show_usd {
            let s_usd = format_usd_notional_compact(summary.short_usd);
            let l_usd = format_usd_notional_compact(summary.long_usd);
            (
                format_smolstr!("{s_usd} {short_pct}"),
                format_smolstr!("{long_pct} {l_usd}"),
            )
        } else {
            (short_pct.clone(), long_pct.clone())
        };

        let text_changed = force
            || self.last_short_metric_text != short_text
            || self.last_long_metric_text != long_text;
        if force || self.last_short_metric_text != short_text {
            self.last_short_metric_text = short_text.clone();
            window.set_text_content_paint_only(
                self.short_metric_node,
                TextContent::styled(
                    short_text,
                    summary_text_style(theme, theme.market_color(true), TextAlign::Start),
                ),
            );
        }
        if force || self.last_long_metric_text != long_text {
            self.last_long_metric_text = long_text.clone();
            window.set_text_content_paint_only(
                self.long_metric_node,
                TextContent::styled(
                    long_text,
                    summary_text_style(theme, theme.market_color(false), TextAlign::End),
                ),
            );
        }
        if text_changed && window.is_a11y_active() {
            window.set_a11y(
                self.summary_bar,
                accesskit::Role::Meter,
                lang.text("widget.liquidations.dominance_meter"),
                Some(format_smolstr!("{short_pct} / {long_pct}")),
            );
        }

        let track_rect = window.node_screen_rect(self.dominance_track);
        let rect_changed = !rects_close(track_rect, self.last_dominance_rect);
        self.last_dominance_rect = track_rect;
        let tw = track_rect.size.width.value();
        let th = track_rect.size.height.value();
        if !(tw.is_finite() && tw > 1.0 && th.is_finite() && th > 1.0) {
            window.set_motion_scalar(self.dominance_short_bar, PropertyKind::Opacity, 0.0);
            window.set_motion_scalar(self.dominance_long_bar, PropertyKind::Opacity, 0.0);
            self.dominance_initialized = false;
            return;
        }

        let r = clamp_f32(summary.short_ratio, 0.0, 1.0);
        let gap = if r > 0.002 && r < 0.998 && tw > 4.0 {
            DOMINANCE_GAP_PX
        } else {
            0.0
        };
        let avail = (tw - gap).max(0.0);
        let short_w = avail * r;
        let long_w = (avail - short_w).max(0.0);
        let tx = track_rect.origin.x.value();
        let ty = track_rect.origin.y.value();
        let long_x = tx + short_w + gap;

        window.set_motion_scalar(self.dominance_short_bar, PropertyKind::RectY, ty);
        window.set_motion_scalar(self.dominance_short_bar, PropertyKind::RectH, th);
        window.set_motion_scalar(self.dominance_long_bar, PropertyKind::RectY, ty);
        window.set_motion_scalar(self.dominance_long_bar, PropertyKind::RectH, th);
        window.set_motion_scalar(self.dominance_short_bar, PropertyKind::Opacity, 1.0);
        window.set_motion_scalar(self.dominance_long_bar, PropertyKind::Opacity, 1.0);

        if snap || rect_changed || !self.dominance_initialized {
            window.set_motion_scalar(self.dominance_short_bar, PropertyKind::RectX, tx);
            window.set_motion_scalar(self.dominance_short_bar, PropertyKind::RectW, short_w);
            window.set_motion_scalar(self.dominance_long_bar, PropertyKind::RectX, long_x);
            window.set_motion_scalar(self.dominance_long_bar, PropertyKind::RectW, long_w);
            self.dominance_initialized = true;
            self.dominance_short_w = short_w;
            self.dominance_long_x = long_x;
            self.dominance_long_w = long_w;
        } else if (self.dominance_short_w - short_w).abs() > 0.2
            || (self.dominance_long_x - long_x).abs() > 0.2
            || (self.dominance_long_w - long_w).abs() > 0.2
        {
            let curve = pixel_spring(DOMINANCE_SPRING_STIFFNESS);
            window.set_motion_scalar(self.dominance_short_bar, PropertyKind::RectX, tx);
            window.animate_scalar(
                Some(self.dominance_short_bar),
                PropertyKind::RectW,
                self.dominance_short_w,
                short_w,
                curve,
                0.0,
            );
            window.animate_scalar(
                Some(self.dominance_long_bar),
                PropertyKind::RectX,
                self.dominance_long_x,
                long_x,
                curve,
                0.0,
            );
            window.animate_scalar(
                Some(self.dominance_long_bar),
                PropertyKind::RectW,
                self.dominance_long_w,
                long_w,
                curve,
                0.0,
            );
            self.dominance_short_w = short_w;
            self.dominance_long_x = long_x;
            self.dominance_long_w = long_w;
        }
    }

    pub fn clear_content(&mut self, window: &mut Window, theme: &Theme, lang: &LanguageState) {
        self.primary.jump_pill.hide(window);
        self.primary.list.clear_content(window);
        self.split_short.jump_pill.hide(window);
        self.split_short.list.clear_content(window);
        self.split_long.jump_pill.hide(window);
        self.split_long.list.clear_content(window);
        self.sync_summary_bar(
            window,
            theme,
            lang,
            WindowSummary::from_totals(0.0, 0.0),
            true,
            true,
        );
    }

    pub fn sync_context_menu_highlight(
        &mut self,
        window: &mut Window,
        target: Option<(StreamLane, u64)>,
        engine: &LiquidationsEngine,
    ) {
        let primary_idx =
            target
                .filter(|(l, _)| *l == StreamLane::Primary)
                .and_then(|(_, order_id)| {
                    let rows = engine.rows_for_filter(self.active_mode.side_filter());
                    let idx = rows.iter().position(|r| r.id == order_id)?;
                    self.primary
                        .list
                        .visible_range()
                        .contains(&idx)
                        .then_some(idx)
                });
        let short_idx = target
            .filter(|(l, _)| *l == StreamLane::SplitShort)
            .and_then(|(_, order_id)| {
                let idx = engine.short_rows().iter().position(|r| r.id == order_id)?;
                self.split_short
                    .list
                    .visible_range()
                    .contains(&idx)
                    .then_some(idx)
            });
        let long_idx = target
            .filter(|(l, _)| *l == StreamLane::SplitLong)
            .and_then(|(_, order_id)| {
                let idx = engine.long_rows().iter().position(|r| r.id == order_id)?;
                self.split_long
                    .list
                    .visible_range()
                    .contains(&idx)
                    .then_some(idx)
            });
        self.primary.list.set_hover_index(window, primary_idx, 1.0);
        self.split_short
            .list
            .set_hover_index(window, short_idx, 1.0);
        self.split_long.list.set_hover_index(window, long_idx, 1.0);
    }

    pub fn is_filter_popup_open(&self) -> bool {
        matches!(
            &self.active_popup,
            Some(ActivePopupDom::Popover { kind, .. })
                if matches!(kind.as_ref(), ActivePopoverKind::FilterPanel(_))
        )
    }

    pub fn is_audio_popup_open(&self) -> bool {
        matches!(
            &self.active_popup,
            Some(ActivePopupDom::Popover { kind, .. })
                if matches!(kind.as_ref(), ActivePopoverKind::AudioPanel(_))
        )
    }

    pub fn is_context_menu_popup_open(&self) -> bool {
        matches!(self.active_popup, Some(ActivePopupDom::Menu { .. }))
    }

    pub fn open_filter_popover(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        config: &LiquidationsConfig,
        available_venues: &[VenueId],
        is_symbol_offline: impl Fn(&str) -> bool,
    ) {
        self.close_popup(ui.window);
        let popover_venues = compute_popover_venues(available_venues, &config.selected_venues);
        let venues_shared = Rc::new(RefCell::new(popover_venues.clone()));
        let venues_for_cb = Rc::clone(&venues_shared);
        let venue_options: Vec<SelectOption> = popover_venues
            .iter()
            .map(|&v| {
                SelectOption::new(v.as_str(), venue_display_name(v, lang)).icon(venue_brand_icon(v))
            })
            .collect();
        let selected_venue_idx = selected_venue_indices(&popover_venues, &config.selected_venues);

        let notional_all = lang.text("widget.liquidations.filter_all");
        let notional_options: Vec<SelectOption> = MinNotionalFilter::ALL
            .iter()
            .map(|&opt| {
                let label = opt
                    .compact_threshold_label()
                    .map(SmolStr::new_static)
                    .unwrap_or_else(|| notional_all.clone());
                SelectOption::new(label.clone(), label)
            })
            .collect();
        let notional_selected = MinNotionalFilter::ALL
            .iter()
            .position(|&opt| opt == config.min_notional);

        let actions = Rc::clone(&self.actions);
        let q_dismiss = Rc::clone(&self.actions);
        let children_for_dismiss: Rc<RefCell<Option<(MultiSelectHandle, SelectHandle)>>> =
            Rc::new(RefCell::new(None));
        let children_for_build = Rc::clone(&children_for_dismiss);
        let captured = Rc::new(RefCell::new(None));
        let captured_out = Rc::clone(&captured);

        let title_text = lang.text("widget.liquidations.filter_button");
        let reset_text = lang.text("widget.liquidations.filter_reset_all");
        let venue_row_label = lang.text("widget.liquidations.filter_venue_label");
        let venue_all_text = lang.text("widget.liquidations.filter_venue_all");
        let notional_row_label = lang.text("widget.liquidations.filter_notional_label");
        let sym_count = config.selected_symbols.len();
        let sym_hdr_text = symbol_section_title(lang, sym_count);
        let sym_select_text = lang.text("widget.liquidations.filter_symbol_select");
        let sym_empty_text = lang.text("widget.liquidations.filter_symbol_all");
        let remove_a11y = lang.text("widget.liquidations.symbol_picker_clear");
        let a11y_label = title_text.clone();
        let active_count = config.active_filter_count();

        let chip_init: [(Option<SmolStr>, bool); 2] = [
            config
                .selected_symbols
                .first()
                .map(|s| (Some(s.clone()), is_symbol_offline(s.as_str())))
                .unwrap_or((None, false)),
            config
                .selected_symbols
                .get(1)
                .map(|s| (Some(s.clone()), is_symbol_offline(s.as_str())))
                .unwrap_or((None, false)),
        ];
        let extra_count = sym_count.saturating_sub(2);
        let empty_visible = sym_count == 0;
        let sm_gap = ui.theme.spacing.sm;
        let xs_gap = ui.theme.spacing.xs;

        let handle = Popover::new()
            .side(PopupSide::Bottom)
            .align(PopupAlign::End)
            .offset(4.0)
            .margin(6.0)
            .width(px(FILTER_POPOVER_WIDTH_PX))
            .padding(LogicalEdges::all(sm_gap))
            .a11y_label(a11y_label)
            .open_anchored(
                ui,
                self.filter_btn.root(),
                move |c, root| {
                    let theme = c.theme.clone();
                    let p = theme.palette;
                    let sp = theme.spacing;

                    let header_row = c.mount_box(
                        root,
                        LayoutStyle::default()
                            .row()
                            .width_percent(1.0)
                            .align_center()
                            .justify_between()
                            .gap(sp.xs, px(0.0)),
                        VisualStyle::default(),
                    );
                    let mut hdr_ts = theme.text_style(TextRole::SectionTitle, p.text_primary);
                    (hdr_ts.wrap, hdr_ts.overflow, hdr_ts.max_lines) =
                        (TextWrap::NoWrap, TextOverflow::Ellipsis, Some(1));
                    let _ = c.mount_text_styled(
                        header_row,
                        title_text,
                        hdr_ts,
                        LayoutStyle::default()
                            .flex_grow(1.0)
                            .flex_shrink(1.0)
                            .min_width(px(0.0))
                            .overflow_hidden(),
                    );
                    let q_reset = Rc::clone(&actions);
                    let reset_btn = Button::new(reset_text)
                        .tone(ButtonTone::Ghost)
                        .size(ControlSize::Xs)
                        .disabled(active_count == 0)
                        .mount_with(c, header_row, move || {
                            q_reset.borrow_mut().push(ViewAction::ResetAllFilters);
                        });

                    let venue_row = c.mount_box(
                        root,
                        LayoutStyle::default()
                            .row()
                            .width_percent(1.0)
                            .align_center()
                            .justify_between()
                            .gap(sp.sm, px(0.0)),
                        VisualStyle::default(),
                    );
                    let mut lbl_ts = theme.text_style(TextRole::ControlLabel, p.text_secondary);
                    (lbl_ts.wrap, lbl_ts.overflow, lbl_ts.max_lines) =
                        (TextWrap::NoWrap, TextOverflow::Ellipsis, Some(1));
                    let _ = c.mount_text_styled(
                        venue_row,
                        venue_row_label,
                        lbl_ts.clone(),
                        LayoutStyle::default()
                            .width(px(FILTER_LABEL_WIDTH_PX))
                            .flex_shrink(0.0)
                            .overflow_hidden(),
                    );
                    let q_venues = Rc::clone(&actions);
                    let venue_select = MultiSelect::new(venue_options, selected_venue_idx)
                        .size(ControlSize::Sm)
                        .width(px(FILTER_CONTROL_WIDTH_PX))
                        .clearable(true)
                        .placeholder(venue_all_text)
                        .mount_with(c, venue_row, move |indices| {
                            let guard = venues_for_cb.borrow();
                            let next: Vec<VenueId> = indices
                                .iter()
                                .filter_map(|&i| guard.get(i).copied())
                                .collect();
                            q_venues
                                .borrow_mut()
                                .push(ViewAction::SetSelectedVenues(next));
                        });

                    let notional_row = c.mount_box(
                        root,
                        LayoutStyle::default()
                            .row()
                            .width_percent(1.0)
                            .align_center()
                            .justify_between()
                            .gap(sp.sm, px(0.0)),
                        VisualStyle::default(),
                    );
                    let _ = c.mount_text_styled(
                        notional_row,
                        notional_row_label,
                        lbl_ts.clone(),
                        LayoutStyle::default()
                            .width(px(FILTER_LABEL_WIDTH_PX))
                            .flex_shrink(0.0)
                            .overflow_hidden(),
                    );
                    let q_notional = Rc::clone(&actions);
                    let notional_select = Select::new(notional_options, notional_selected)
                        .size(ControlSize::Sm)
                        .width(px(FILTER_CONTROL_WIDTH_PX))
                        .mount_with(c, notional_row, move |idx| {
                            if let Some(&opt) = MinNotionalFilter::ALL.get(idx) {
                                q_notional
                                    .borrow_mut()
                                    .push(ViewAction::SelectMinNotional(opt));
                            }
                        });

                    let _ = Separator::horizontal().mount(c, root);

                    let sym_section = c.mount_box(
                        root,
                        LayoutStyle::default()
                            .column()
                            .width_percent(1.0)
                            .gap(px(0.0), xs_gap),
                        VisualStyle::default(),
                    );
                    let sym_hdr_row = c.mount_box(
                        sym_section,
                        LayoutStyle::default()
                            .row()
                            .width_percent(1.0)
                            .align_center()
                            .justify_between()
                            .gap(sp.xs, px(0.0)),
                        VisualStyle::default(),
                    );
                    let mut sym_hdr_ts = lbl_ts.tabular();
                    (sym_hdr_ts.wrap, sym_hdr_ts.overflow, sym_hdr_ts.max_lines) =
                        (TextWrap::NoWrap, TextOverflow::Ellipsis, Some(1));
                    let symbol_section_label = c.mount_text_styled(
                        sym_hdr_row,
                        sym_hdr_text,
                        sym_hdr_ts,
                        LayoutStyle::default()
                            .flex_grow(1.0)
                            .flex_shrink(1.0)
                            .min_width(px(0.0))
                            .overflow_hidden(),
                    );
                    let q_picker = Rc::clone(&actions);
                    let select_symbols_btn = Button::new(sym_select_text)
                        .tone(ButtonTone::Ghost)
                        .size(ControlSize::Xs)
                        .trailing_icon(IconName::ChevronRight)
                        .mount_with(c, sym_hdr_row, move || {
                            q_picker.borrow_mut().push(ViewAction::OpenSymbolPicker);
                        });

                    let sym_body_row = c.mount_box(
                        sym_section,
                        LayoutStyle::default()
                            .row()
                            .width_percent(1.0)
                            .min_height(px(22.0))
                            .align_center()
                            .gap(sp.xs, px(0.0))
                            .overflow_hidden(),
                        VisualStyle::default(),
                    );
                    let mut empty_ts = theme.text_style(TextRole::Meta, p.text_muted);
                    (empty_ts.wrap, empty_ts.overflow, empty_ts.max_lines) =
                        (TextWrap::NoWrap, TextOverflow::Ellipsis, Some(1));
                    let symbol_empty_label = c.mount_text_styled(
                        sym_body_row,
                        sym_empty_text,
                        empty_ts,
                        symbol_empty_layout(empty_visible),
                    );

                    let slot0 = mount_symbol_chip_slot(
                        c,
                        sym_body_row,
                        chip_init[0].0.as_ref(),
                        chip_init[0].1,
                        remove_a11y.clone(),
                        Rc::clone(&actions),
                    );
                    let slot1 = mount_symbol_chip_slot(
                        c,
                        sym_body_row,
                        chip_init[1].0.as_ref(),
                        chip_init[1].1,
                        remove_a11y,
                        Rc::clone(&actions),
                    );
                    let overflow_badge =
                        mount_symbol_overflow_badge(c, sym_body_row, extra_count, actions);

                    *children_for_build.borrow_mut() =
                        Some((venue_select.clone(), notional_select.clone()));
                    *captured_out.borrow_mut() = Some((
                        reset_btn,
                        venue_select,
                        notional_select,
                        symbol_section_label,
                        select_symbols_btn,
                        symbol_empty_label,
                        [slot0, slot1],
                        overflow_badge,
                    ));
                },
                Some(Box::new(move |pid, win| {
                    if let Some((mut venue_sel, mut notional_sel)) =
                        children_for_dismiss.borrow_mut().take()
                    {
                        let _ = venue_sel.close(win);
                        let _ = notional_sel.close(win);
                    }
                    q_dismiss.borrow_mut().push(ViewAction::PopupDismissed(pid));
                })),
            );

        if let Some((
            reset_btn,
            venue_select,
            notional_select,
            symbol_section_label,
            select_symbols_btn,
            symbol_empty_label,
            chip_slots,
            overflow_badge,
        )) = captured.borrow_mut().take()
        {
            ui.window
                .set_a11y_expanded(self.filter_btn.root(), Some(true));
            self.active_popup = Some(ActivePopupDom::Popover {
                handle,
                kind: Box::new(ActivePopoverKind::FilterPanel(Box::new(FilterPanelDom {
                    popover_venues,
                    venues_shared,
                    reset_btn,
                    venue_select,
                    notional_select,
                    symbol_section_label,
                    select_symbols_btn,
                    symbol_empty_label,
                    chip_slots,
                    overflow_badge,
                    last_symbol_count: sym_count,
                    last_empty_visible: empty_visible,
                }))),
            });
        }
    }

    pub fn sync_open_filter_popover(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        config: &LiquidationsConfig,
        available_venues: &[VenueId],
        is_symbol_offline: impl Fn(&str) -> bool,
    ) {
        let Some(ActivePopupDom::Popover { kind, .. }) = &mut self.active_popup else {
            return;
        };
        let ActivePopoverKind::FilterPanel(panel) = kind.as_mut() else {
            return;
        };
        let FilterPanelDom {
            popover_venues,
            venues_shared,
            reset_btn,
            venue_select,
            notional_select,
            symbol_section_label,
            symbol_empty_label,
            chip_slots,
            overflow_badge,
            last_symbol_count,
            last_empty_visible,
            ..
        } = panel.as_mut();

        let _ = reset_btn.set_disabled(window, config.active_filter_count() == 0, theme);

        let next_popover_venues = compute_popover_venues(available_venues, &config.selected_venues);
        let next_indices = selected_venue_indices(&next_popover_venues, &config.selected_venues);
        if *popover_venues != next_popover_venues {
            *popover_venues = next_popover_venues.clone();
            *venues_shared.borrow_mut() = next_popover_venues;
            let venue_options: Vec<SelectOption> = popover_venues
                .iter()
                .map(|&v| {
                    SelectOption::new(v.as_str(), venue_display_name(v, lang))
                        .icon(venue_brand_icon(v))
                })
                .collect();
            venue_select.set_options(window, venue_options, next_indices, theme);
        } else {
            let _ = venue_select.set_selected(window, next_indices, theme);
        }

        let notional_idx = MinNotionalFilter::ALL
            .iter()
            .position(|&opt| opt == config.min_notional);
        let _ = notional_select.set_selected(window, notional_idx, theme);

        let sym_count = config.selected_symbols.len();
        if *last_symbol_count != sym_count {
            *last_symbol_count = sym_count;
            let _ = window.set_text(*symbol_section_label, symbol_section_title(lang, sym_count));
        }

        let empty_visible = sym_count == 0;
        if *last_empty_visible != empty_visible {
            *last_empty_visible = empty_visible;
            let _ =
                window.set_layout_style(*symbol_empty_label, symbol_empty_layout(empty_visible));
        }

        for (idx, slot) in chip_slots.iter_mut().enumerate() {
            let sym = config.selected_symbols.get(idx);
            let offline = sym.is_some_and(|s| is_symbol_offline(s.as_str()));
            sync_symbol_chip_slot(window, theme, slot, sym, offline);
        }

        let extra_count = sym_count.saturating_sub(2);
        sync_symbol_overflow_badge(window, theme, overflow_badge, extra_count);
    }

    pub fn open_audio_popup(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        enabled: bool,
        threshold: AudioMinNotional,
    ) {
        self.close_popup(ui.window);
        let actions = Rc::clone(&self.actions);
        let q_dismiss = Rc::clone(&self.actions);
        let child_select_for_dismiss: Rc<RefCell<Option<SelectHandle>>> =
            Rc::new(RefCell::new(None));
        let child_select_for_build = Rc::clone(&child_select_for_dismiss);
        let captured = Rc::new(RefCell::new(None));
        let captured_out = Rc::clone(&captured);

        let title_text = lang.text("widget.liquidations.audio_title");
        let sound_label = lang.text("widget.liquidations.audio_sound_label");
        let threshold_label = lang.text("widget.liquidations.audio_threshold");
        let threshold_options: Vec<SelectOption> = AudioMinNotional::ALL
            .iter()
            .map(|&opt| {
                let lbl = SmolStr::new_static(opt.compact_label());
                SelectOption::new(lbl.clone(), lbl)
            })
            .collect();
        let selected_idx = AudioMinNotional::ALL
            .iter()
            .position(|&opt| opt == threshold);
        let sp_sm = ui.theme.spacing.sm;

        let handle = Popover::new()
            .side(PopupSide::Bottom)
            .align(PopupAlign::End)
            .offset(4.0)
            .margin(6.0)
            .width(px(ALERT_POPOVER_WIDTH_PX))
            .padding(LogicalEdges::all(sp_sm))
            .a11y_label(title_text.clone())
            .open_anchored(
                ui,
                self.audio_btn.root(),
                move |c, root| {
                    let theme = c.theme.clone();
                    let p = theme.palette;
                    let sp = theme.spacing;

                    let mut hdr_ts = theme.text_style(TextRole::SectionTitle, p.text_primary);
                    (hdr_ts.wrap, hdr_ts.overflow, hdr_ts.max_lines) =
                        (TextWrap::NoWrap, TextOverflow::Ellipsis, Some(1));
                    let _ = c.mount_text_styled(
                        root,
                        title_text,
                        hdr_ts,
                        LayoutStyle::default()
                            .width_percent(1.0)
                            .min_width(px(0.0))
                            .overflow_hidden(),
                    );

                    let sound_row = c.mount_box(
                        root,
                        LayoutStyle::default()
                            .row()
                            .width_percent(1.0)
                            .align_center()
                            .justify_between()
                            .gap(sp.sm, px(0.0)),
                        VisualStyle::default(),
                    );
                    let mut lbl_ts = theme.text_style(TextRole::ControlLabel, p.text_secondary);
                    (lbl_ts.wrap, lbl_ts.overflow, lbl_ts.max_lines) =
                        (TextWrap::NoWrap, TextOverflow::Ellipsis, Some(1));
                    let _ = c.mount_text_styled(
                        sound_row,
                        sound_label.clone(),
                        lbl_ts.clone(),
                        LayoutStyle::default()
                            .flex_grow(1.0)
                            .flex_shrink(1.0)
                            .min_width(px(0.0))
                            .overflow_hidden(),
                    );
                    let q_toggle = Rc::clone(&actions);
                    let sound_switch = Switch::new(enabled).size(ControlSize::Sm).mount_with(
                        c,
                        sound_row,
                        move || {
                            q_toggle.borrow_mut().push(ViewAction::ToggleAudioEnabled);
                        },
                    );
                    c.window.set_a11y_label(sound_switch.root(), sound_label);

                    let threshold_row = c.mount_box(
                        root,
                        LayoutStyle::default()
                            .row()
                            .width_percent(1.0)
                            .align_center()
                            .justify_between()
                            .gap(sp.sm, px(0.0)),
                        VisualStyle::default(),
                    );
                    let _ = c.mount_text_styled(
                        threshold_row,
                        threshold_label,
                        lbl_ts,
                        LayoutStyle::default()
                            .flex_grow(1.0)
                            .flex_shrink(1.0)
                            .min_width(px(0.0))
                            .overflow_hidden(),
                    );
                    let q_thresh = Rc::clone(&actions);
                    let threshold_select = Select::new(threshold_options, selected_idx)
                        .size(ControlSize::Sm)
                        .width(px(ALERT_CONTROL_WIDTH_PX))
                        .disabled(!enabled)
                        .mount_with(c, threshold_row, move |idx| {
                            if let Some(&opt) = AudioMinNotional::ALL.get(idx) {
                                q_thresh
                                    .borrow_mut()
                                    .push(ViewAction::SelectAudioThreshold(opt));
                            }
                        });

                    *child_select_for_build.borrow_mut() = Some(threshold_select.clone());
                    *captured_out.borrow_mut() = Some((sound_switch, threshold_select));
                },
                Some(Box::new(move |pid, win| {
                    if let Some(mut sel) = child_select_for_dismiss.borrow_mut().take() {
                        let _ = sel.close(win);
                    }
                    q_dismiss.borrow_mut().push(ViewAction::PopupDismissed(pid));
                })),
            );
        if let Some((sound_switch, threshold_select)) = captured.borrow_mut().take() {
            ui.window
                .set_a11y_expanded(self.audio_btn.root(), Some(true));
            self.active_popup = Some(ActivePopupDom::Popover {
                handle,
                kind: Box::new(ActivePopoverKind::AudioPanel(Box::new(AudioPanelDom {
                    sound_switch,
                    threshold_select,
                }))),
            });
        }
    }

    pub fn sync_open_audio_popup(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        enabled: bool,
        threshold: AudioMinNotional,
    ) {
        let Some(ActivePopupDom::Popover { kind, .. }) = &mut self.active_popup else {
            return;
        };
        let ActivePopoverKind::AudioPanel(panel) = kind.as_mut() else {
            return;
        };
        let _ = panel.sound_switch.set_checked(window, enabled, theme);
        let _ = panel.threshold_select.set_disabled(window, !enabled, theme);
        let selected_idx = AudioMinNotional::ALL
            .iter()
            .position(|&opt| opt == threshold);
        let _ = panel
            .threshold_select
            .set_selected(window, selected_idx, theme);
    }

    pub fn open_row_context_menu(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        params: RowContextMenuParams,
    ) {
        let RowContextMenuParams {
            position: pos,
            venue,
            unified_symbol,
            has_active_filters,
        } = params;
        self.close_popup(ui.window);
        let venue_name = venue_display_name(venue, lang);
        let mut entries = Vec::with_capacity(if has_active_filters { 5 } else { 3 });
        entries.push(MenuEntry::Item(
            MenuItem::new(
                "filter_symbol",
                t!(
                    lang.translate(),
                    "widget.liquidations.context_filter_symbol",
                    symbol = unified_symbol
                ),
            )
            .icon(IconName::Filter),
        ));
        entries.push(MenuEntry::Item(
            MenuItem::new(
                "filter_venue",
                t!(
                    lang.translate(),
                    "widget.liquidations.context_filter_venue",
                    venue = venue_name
                ),
            )
            .icon(venue_brand_icon(venue)),
        ));
        entries.push(MenuEntry::Item(
            MenuItem::new(
                "copy_symbol",
                lang.text("widget.liquidations.context_copy_symbol"),
            )
            .icon(IconName::Copy),
        ));
        if has_active_filters {
            entries.push(MenuEntry::Divider);
            entries.push(MenuEntry::Item(
                MenuItem::new(
                    "clear_filters",
                    lang.text("widget.liquidations.context_clear_filters"),
                )
                .icon(IconName::FilterOff),
            ));
        }

        let q = Rc::clone(&self.actions);
        let handle = ContextMenu::new(entries)
            .min_width(px(196.0))
            .open_at(ui, pos, move |id| {
                let action = match id.as_str() {
                    "filter_symbol" => ViewAction::ContextFilterSymbol(unified_symbol.clone()),
                    "filter_venue" => ViewAction::ContextFilterVenue(venue),
                    "copy_symbol" => ViewAction::ContextCopySymbol(unified_symbol.clone()),
                    "clear_filters" => ViewAction::ContextClearFilters,
                    _ => return,
                };
                q.borrow_mut().push(action);
            });
        self.active_popup = Some(ActivePopupDom::Menu { handle });
    }

    pub fn close_popup(&mut self, window: &mut Window) {
        if let Some(pop) = self.active_popup.take() {
            match pop {
                ActivePopupDom::Popover { handle, kind } => {
                    match *kind {
                        ActivePopoverKind::FilterPanel(mut panel) => {
                            window.set_a11y_expanded(self.filter_btn.root(), Some(false));
                            let _ = panel.venue_select.close(window);
                            let _ = panel.notional_select.close(window);
                        }
                        ActivePopoverKind::AudioPanel(mut panel) => {
                            window.set_a11y_expanded(self.audio_btn.root(), Some(false));
                            let _ = panel.threshold_select.close(window);
                        }
                    }
                    let _ = handle.dismiss(window);
                }
                ActivePopupDom::Menu { handle } => {
                    let _ = handle.close(window);
                }
            }
        }
    }

    pub fn close_popup_immediately(&mut self, window: &mut Window) {
        if let Some(pop) = self.active_popup.take() {
            match pop {
                ActivePopupDom::Popover { handle, kind } => {
                    match kind.as_ref() {
                        ActivePopoverKind::FilterPanel(_) => {
                            window.set_a11y_expanded(self.filter_btn.root(), Some(false));
                        }
                        ActivePopoverKind::AudioPanel(_) => {
                            window.set_a11y_expanded(self.audio_btn.root(), Some(false));
                        }
                    }
                    let _ = window.close_overlay_immediately(handle.id());
                }
                ActivePopupDom::Menu { handle } => {
                    let _ = window.close_overlay_immediately(handle.id());
                }
            }
        }
    }

    pub fn handle_popup_dismissed(&mut self, window: &mut Window, pid: PopupId) {
        let matches_active = matches!(
            &self.active_popup,
            Some(ActivePopupDom::Popover { handle, .. }) if handle.id() == pid
        );
        if matches_active {
            if let Some(ActivePopupDom::Popover { kind, .. }) = &self.active_popup {
                match kind.as_ref() {
                    ActivePopoverKind::FilterPanel(_) => {
                        window.set_a11y_expanded(self.filter_btn.root(), Some(false));
                    }
                    ActivePopoverKind::AudioPanel(_) => {
                        window.set_a11y_expanded(self.audio_btn.root(), Some(false));
                    }
                }
            }
            self.active_popup = None;
        }
    }

    pub fn sync_popup_dismissed(&mut self, window: &Window) -> bool {
        if matches!(self.active_popup, Some(ActivePopupDom::Menu { .. }))
            && !window.has_open_popups()
        {
            self.active_popup = None;
            return true;
        }
        false
    }

    pub fn apply_theme_and_locale(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        config: &LiquidationsConfig,
    ) {
        self.close_popup_immediately(ui.window);
        let theme = ui.theme.clone();
        let div = theme.palette.divider;
        let muted = theme.palette.text_muted;

        ui.clear_children(self.header_slot);
        self.active_mode = config.display_mode;
        self.audio_enabled = config.audio_enabled;
        let _ = self.audio_btn.set_icon(
            ui.window,
            if config.audio_enabled {
                IconName::Bell
            } else {
                IconName::BellSlash
            },
            &theme,
        );
        self.audio_btn.sync_theme(ui.window, &theme);
        let audio_tip = lang.text("widget.liquidations.audio_tooltip");
        ui.window
            .set_a11y_label(self.audio_btn.root(), audio_tip.clone());
        ui.window
            .set_tooltip(self.audio_btn.root(), Some(audio_tip));
        ui.set_a11y_toggled(
            self.audio_btn.root(),
            Some(if config.audio_enabled {
                accesskit::Toggled::True
            } else {
                accesskit::Toggled::False
            }),
        );
        ui.set_a11y_expanded(self.audio_btn.root(), Some(false));

        ui.set_a11y(
            self.body_root,
            accesskit::Role::Grid,
            grid_a11y_label(lang),
            None,
        );

        ui.clear_children(self.mode_seg_slot);
        let (mode_seg, mode_glyphs) = mount_mode_segmented(
            ui,
            self.mode_seg_slot,
            lang,
            config.display_mode,
            Rc::clone(&self.actions),
        );
        self.mode_seg = mode_seg;
        self.mode_glyphs = mode_glyphs;

        ui.clear_children(self.window_select_slot);
        self.window_btn = mount_window_select(
            ui,
            self.window_select_slot,
            lang,
            config.stats_window,
            Rc::clone(&self.actions),
        );
        for d in [
            self.header_divider,
            self.split_header_divider,
            self.split_divider,
        ] {
            ui.set_visual_style(d, VisualStyle::default().with_background(div));
        }

        ui.window.set_text_content_paint_only(
            self.single_header_instrument,
            TextContent::styled(
                lang.text("common.instrument"),
                header_text_style(&theme, muted, TextAlign::Start),
            ),
        );
        ui.window.set_text_content_paint_only(
            self.single_header_price,
            TextContent::styled(
                lang.text("common.price"),
                header_text_style(&theme, muted, TextAlign::End),
            ),
        );
        ui.window.set_text_content_paint_only(
            self.single_header_qty,
            TextContent::styled(
                lang.text("widget.liquidations.quantity"),
                header_text_style(&theme, muted, TextAlign::End),
            ),
        );
        ui.window.set_text_content_paint_only(
            self.single_header_notional,
            TextContent::styled(
                lang.text("widget.liquidations.notional"),
                header_text_style(&theme, muted, TextAlign::End),
            ),
        );
        ui.window.set_text_content_paint_only(
            self.single_header_time,
            TextContent::styled(
                lang.text("common.time"),
                header_text_style(&theme, muted, TextAlign::End),
            ),
        );

        ui.window.set_text_content_paint_only(
            self.split_short_header_instrument,
            TextContent::styled(
                lang.text("widget.liquidations.shorts_stream"),
                header_text_style(&theme, theme.market_color(true), TextAlign::Start),
            ),
        );
        ui.window.set_text_content_paint_only(
            self.split_short_header_price,
            TextContent::styled(
                lang.text("common.price"),
                header_text_style(&theme, muted, TextAlign::End),
            ),
        );
        ui.window.set_text_content_paint_only(
            self.split_short_header_notional,
            TextContent::styled(
                lang.text("widget.liquidations.notional"),
                header_text_style(&theme, muted, TextAlign::End),
            ),
        );
        ui.window.set_text_content_paint_only(
            self.split_short_header_time,
            TextContent::styled(
                lang.text("common.time"),
                header_text_style(&theme, muted, TextAlign::End),
            ),
        );

        ui.window.set_text_content_paint_only(
            self.split_long_header_instrument,
            TextContent::styled(
                lang.text("widget.liquidations.longs_stream"),
                header_text_style(&theme, theme.market_color(false), TextAlign::Start),
            ),
        );
        ui.window.set_text_content_paint_only(
            self.split_long_header_price,
            TextContent::styled(
                lang.text("common.price"),
                header_text_style(&theme, muted, TextAlign::End),
            ),
        );
        ui.window.set_text_content_paint_only(
            self.split_long_header_notional,
            TextContent::styled(
                lang.text("widget.liquidations.notional"),
                header_text_style(&theme, muted, TextAlign::End),
            ),
        );
        ui.window.set_text_content_paint_only(
            self.split_long_header_time,
            TextContent::styled(
                lang.text("common.time"),
                header_text_style(&theme, muted, TextAlign::End),
            ),
        );

        ui.set_visual_style(
            self.dominance_track,
            VisualStyle::default()
                .with_background(div)
                .with_radius(theme.radius.base),
        );
        ui.set_visual_style(
            self.dominance_short_bar,
            VisualStyle::default()
                .with_background(theme.market_color(true))
                .with_radius(theme.radius.base),
        );
        ui.set_visual_style(
            self.dominance_long_bar,
            VisualStyle::default()
                .with_background(theme.market_color(false))
                .with_radius(theme.radius.base),
        );

        self.sync_filter_bar(ui.window, &theme, lang, config, true);

        let jump_default = lang.text("widget.liquidations.jump_latest");
        let theme_arc = Arc::clone(&ui.theme);
        restyle_liquidation_lane(
            ui.window,
            &theme_arc,
            &mut self.primary,
            jump_default.as_str(),
        );
        restyle_liquidation_lane(
            ui.window,
            &theme_arc,
            &mut self.split_short,
            jump_default.as_str(),
        );
        restyle_liquidation_lane(
            ui.window,
            &theme_arc,
            &mut self.split_long,
            jump_default.as_str(),
        );
    }

    pub fn unmount(&mut self, window: &mut Window) {
        self.close_popup_immediately(window);
    }
}

const fn mode_index(mode: LiquidationsDisplayMode) -> usize {
    match mode {
        LiquidationsDisplayMode::Unified => 0,
        LiquidationsDisplayMode::Split => 1,
        LiquidationsDisplayMode::ShortsOnly => 2,
        LiquidationsDisplayMode::LongsOnly => 3,
    }
}

const fn mode_glyph_kind(mode: LiquidationsDisplayMode) -> MarketModeGlyphKind {
    match mode {
        LiquidationsDisplayMode::Unified => MarketModeGlyphKind::StreamUnified,
        LiquidationsDisplayMode::Split => MarketModeGlyphKind::StreamSplit,
        LiquidationsDisplayMode::ShortsOnly => MarketModeGlyphKind::UpOnly,
        LiquidationsDisplayMode::LongsOnly => MarketModeGlyphKind::DownOnly,
    }
}

fn make_audio_button_spec(lang: &LanguageState, enabled: bool) -> Button {
    let icon = if enabled {
        IconName::Bell
    } else {
        IconName::BellSlash
    };
    let tip = lang.text("widget.liquidations.audio_tooltip");
    Button::icon(icon, tip.clone())
        .tone(ButtonTone::Default)
        .size(ControlSize::Xs)
        .active(false)
        .tooltip(tip)
}

fn mount_audio_button(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    lang: &LanguageState,
    audio_enabled: bool,
    actions: Rc<RefCell<Vec<ViewAction>>>,
) -> ButtonHandle {
    let handle = make_audio_button_spec(lang, audio_enabled).mount_with(ui, parent, move || {
        actions.borrow_mut().push(ViewAction::ToggleAudioMenu);
    });
    ui.set_a11y_toggled(
        handle.root(),
        Some(if audio_enabled {
            accesskit::Toggled::True
        } else {
            accesskit::Toggled::False
        }),
    );
    ui.set_a11y_expanded(handle.root(), Some(false));
    handle
}

const fn mode_from_index(idx: usize) -> LiquidationsDisplayMode {
    match idx {
        1 => LiquidationsDisplayMode::Split,
        2 => LiquidationsDisplayMode::ShortsOnly,
        3 => LiquidationsDisplayMode::LongsOnly,
        _ => LiquidationsDisplayMode::Unified,
    }
}

fn mount_mode_segmented(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    lang: &LanguageState,
    active_mode: LiquidationsDisplayMode,
    actions: Rc<RefCell<Vec<ViewAction>>>,
) -> (SegmentedControlHandle, [MarketModeGlyphHandle; 4]) {
    let options: Vec<SegmentedOption> = LiquidationsDisplayMode::ALL
        .iter()
        .map(|&mode| {
            let label = lang.text(mode.label_key());
            SegmentedOption::new(mode.label_key(), label.clone()).tooltip(label)
        })
        .collect();
    let (handle, glyphs_vec) = SegmentedControl::new(options, mode_index(active_mode))
        .size(ControlSize::Xs)
        .a11y_label(lang.text("widget.liquidations.mode_unified"))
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

fn compute_popover_venues(available: &[VenueId], selected: &[VenueId]) -> Vec<VenueId> {
    let mut out = Vec::with_capacity(available.len() + selected.len());
    out.extend_from_slice(available);
    out.extend_from_slice(selected);
    out.sort_unstable();
    out.dedup();
    out
}

fn selected_venue_indices(popover_venues: &[VenueId], selected_venues: &[VenueId]) -> Vec<usize> {
    selected_venues
        .iter()
        .filter_map(|v| popover_venues.binary_search(v).ok())
        .collect()
}

fn filter_button_a11y_text(lang: &LanguageState, count: usize) -> SmolStr {
    if count > 0 {
        t!(
            lang.translate(),
            "widget.liquidations.filter_button_count",
            count = count
        )
    } else {
        lang.text("widget.liquidations.filter_button")
    }
}

fn symbol_section_title(lang: &LanguageState, count: usize) -> SmolStr {
    if count == 0 {
        lang.text("widget.liquidations.filter_symbol_label")
    } else {
        t!(
            lang.translate(),
            "widget.liquidations.filter_symbol_label_count",
            count = count
        )
    }
}

fn symbol_empty_layout(visible: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .flex_grow(1.0)
        .min_width(px(0.0))
        .overflow_hidden();
    if visible { base } else { base.display_none() }
}

fn mount_symbol_chip_slot(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    initial_sym: Option<&SmolStr>,
    offline: bool,
    remove_a11y: SmolStr,
    actions: Rc<RefCell<Vec<ViewAction>>>,
) -> SymbolChipSlot {
    let visible = initial_sym.is_some();
    let text = initial_sym
        .cloned()
        .unwrap_or_else(|| SmolStr::new_static(""));
    let tone = if offline {
        BadgeTone::Warning
    } else {
        BadgeTone::Neutral
    };
    let symbol_cell = Rc::new(RefCell::new(initial_sym.cloned()));
    let sym_cb = Rc::clone(&symbol_cell);
    let chip = Chip::new(text.clone())
        .tone(tone)
        .visible(visible)
        .max_width(CHIP_MAX_WIDTH_PX)
        .removable(true)
        .remove_label(remove_a11y)
        .mount_removable(ui, parent, None, move || {
            if let Some(sym) = sym_cb.borrow().as_ref().cloned() {
                actions
                    .borrow_mut()
                    .push(ViewAction::RemoveSelectedSymbol(sym));
            }
        });

    SymbolChipSlot {
        chip,
        symbol: symbol_cell,
        last_sym: text,
        last_offline: offline,
    }
}

fn sync_symbol_chip_slot(
    window: &mut Window,
    theme: &Theme,
    slot: &mut SymbolChipSlot,
    sym: Option<&SmolStr>,
    offline: bool,
) {
    let next_visible = sym.is_some();
    slot.chip.set_visible(window, next_visible, theme);
    let Some(sym) = sym else {
        *slot.symbol.borrow_mut() = None;
        slot.last_sym = SmolStr::new_static("");
        return;
    };

    if slot.last_sym != *sym || slot.last_offline != offline {
        *slot.symbol.borrow_mut() = Some(sym.clone());
        slot.last_sym = sym.clone();
        slot.last_offline = offline;
        let tone = if offline {
            BadgeTone::Warning
        } else {
            BadgeTone::Neutral
        };
        slot.chip.set_tone(window, tone, theme);
        slot.chip.set_label(window, sym.clone());
    }
}

fn mount_symbol_overflow_badge(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    extra_count: usize,
    actions: Rc<RefCell<Vec<ViewAction>>>,
) -> SymbolOverflowBadge {
    let visible = extra_count > 0;
    let text = if visible {
        format_smolstr!("+{extra_count}")
    } else {
        SmolStr::new_static("")
    };
    let chip = Chip::new(text)
        .tone(BadgeTone::Neutral)
        .tabular(true)
        .visible(visible)
        .mount_with(ui, parent, move || {
            actions.borrow_mut().push(ViewAction::OpenSymbolPicker);
        });

    SymbolOverflowBadge {
        chip,
        last_count: extra_count,
    }
}

fn sync_symbol_overflow_badge(
    window: &mut Window,
    theme: &Theme,
    badge: &mut SymbolOverflowBadge,
    extra_count: usize,
) {
    let next_visible = extra_count > 0;
    badge.chip.set_visible(window, next_visible, theme);
    if next_visible && badge.last_count != extra_count {
        badge.last_count = extra_count;
        badge
            .chip
            .set_label(window, format_smolstr!("+{extra_count}"));
    } else if !next_visible {
        badge.last_count = 0;
    }
}

fn mount_window_select(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    lang: &LanguageState,
    active: StatsTimeWindow,
    actions: Rc<RefCell<Vec<ViewAction>>>,
) -> NodeId {
    let options: Vec<SelectOption> = StatsTimeWindow::ALL
        .iter()
        .map(|&w| {
            let lbl = lang.text(w.label_key());
            SelectOption::new(lbl.clone(), lbl)
        })
        .collect();
    let selected = StatsTimeWindow::ALL
        .iter()
        .position(|&w| w == active)
        .or(Some(0));
    let cur_label = lang.text(active.label_key());
    let trigger = Select::new(options, selected)
        .size(ControlSize::Xs)
        .fit_content(true)
        .popup_min_width(px(96.0))
        .popup_side(PopupSide::Top)
        .popup_align(PopupAlign::Start)
        .mount_with(ui, parent, move |idx| {
            if let Some(&w) = StatsTimeWindow::ALL.get(idx) {
                actions.borrow_mut().push(ViewAction::SelectStatsWindow(w));
            }
        });
    let trigger_node = trigger.root();
    ui.set_a11y(
        trigger_node,
        accesskit::Role::ComboBox,
        lang.text("widget.liquidations.window_label"),
        Some(cur_label),
    );
    trigger_node
}

fn mount_divider(ui: &mut UiContext<'_>, parent: NodeId, color: Color) -> NodeId {
    let node = ui.mount_box(
        parent,
        LayoutStyle::default()
            .width_percent(1.0)
            .height(px(1.0))
            .flex_shrink(0.0),
        VisualStyle::default().with_background(color),
    );
    ui.window.set_pointer_transparent(node, true);
    ui.set_a11y_hidden(node, true);
    node
}

struct LaneSyncArgs<'a> {
    theme: &'a Theme,
    lang: &'a LanguageState,
    engine: &'a LiquidationsEngine,
    params: SyncLaneParams,
    flash_flags: FlashReconcileFlags,
    candidates: &'a [FlashCandidate],
    width_tier: UnifiedWidthTier,
    split_show_time: bool,
}

fn mount_liquidation_lane<const SPLIT: bool>(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    lane: StreamLane,
    shown: bool,
    lang: &LanguageState,
    actions: Rc<RefCell<Vec<ViewAction>>>,
) -> LiquidationLane<SPLIT> {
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
        StreamLane::Primary => grid_a11y_label(lang),
        StreamLane::SplitShort => lang.text("widget.liquidations.shorts_stream"),
        StreamLane::SplitLong => lang.text("widget.liquidations.longs_stream"),
    };
    let logical_h = logical_row_height(&ui.theme);
    let eff_row_h = effective_row_height(ui.window, &ui.theme);

    let act_scroll = Rc::clone(&actions);
    let act_hover = Rc::clone(&actions);
    let act_hover_move = Rc::clone(&actions);
    let act_ctx = Rc::clone(&actions);
    let list = VirtualList::<u64, LiquidationRowSlot<SPLIT>>::mount(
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
            })
            .on_context_menu(move |&order_id, idx, pos| {
                act_ctx
                    .borrow_mut()
                    .push(ViewAction::OpenRowContextMenu(lane, idx, order_id, pos));
            }),
    );
    ui.set_focusable(list.root(), FocusPolicy::None);

    let act_jump = actions;
    let jump_pill = FloatingNotice::new(lang.text("widget.liquidations.jump_latest"))
        .anchor(FloatingNoticeAnchor::TopCenter)
        .margin(px(6.0))
        .leading_icon(IconName::ArrowLineUp)
        .visible(false)
        .mount_with(ui, slot, move || {
            act_jump.borrow_mut().push(ViewAction::JumpToLatest(lane));
        });

    LiquidationLane {
        lane,
        slot,
        list,
        jump_pill,
        last_rect: LogicalRect::ZERO,
        last_logical_row_h: logical_h,
        last_eff_row_h: eff_row_h,
        shown,
        keys_scratch: Vec::with_capacity(256),
        prev_ids_scratch: Vec::with_capacity(64),
        visible_scratch: Vec::with_capacity(64),
        flash_scratch: Vec::with_capacity(64),
    }
}

fn sync_liquidation_lane<const SPLIT: bool>(
    ui: &mut UiContext<'_>,
    lane: &mut LiquidationLane<SPLIT>,
    rows: &VecDeque<RawOrder>,
    flash: &mut LiquidationsFlashTracker,
    args: LaneSyncArgs<'_>,
) {
    let LaneSyncArgs {
        theme,
        lang,
        engine,
        params,
        flash_flags,
        candidates,
        width_tier,
        split_show_time,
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
    lane.keys_scratch.extend(rows.iter().map(|r| r.id));

    lane.visible_scratch.clear();
    lane.prev_ids_scratch.clear();
    for idx in range_start..range_end {
        if let Some(&row) = rows.get(idx) {
            lane.visible_scratch.push(row);
            let reused = lane.list.slot_for_key(&row.id).is_some();
            lane.prev_ids_scratch
                .push(if reused { Some(row.id) } else { None });
        }
    }

    flash.reconcile_lane(
        lane.lane,
        &lane.visible_scratch,
        &lane.prev_ids_scratch,
        candidates,
        flash_flags,
        &mut lane.flash_scratch,
    );

    let badge_short = lang.text("widget.liquidations.badge_short");
    let badge_long = lang.text("widget.liquidations.badge_long");

    let mut row_ctx = LiquidationRowContext {
        theme,
        engine,
        tz_offset: params.tz_offset,
        scale: params.scale,
        width_tier,
        split_show_time,
        badge_short: badge_short.clone(),
        badge_long: badge_long.clone(),
        force_styles: params.force_styles,
        bar_inset,
        range_start,
        flash_actions: &lane.flash_scratch,
    };
    lane.list
        .sync_uniform(ui, &lane.keys_scratch, |idx| rows[idx], &mut row_ctx);

    if let Some(target_y) = params.scroll_y_override
        && (lane.list.scroll_y() - target_y).abs() > 0.5
        && lane.list.set_scroll_y(ui.window, target_y)
    {
        let final_start = lane.list.visible_range().start;
        let mut resync_ctx = LiquidationRowContext {
            theme,
            engine,
            tz_offset: params.tz_offset,
            scale: params.scale,
            width_tier,
            split_show_time,
            badge_short,
            badge_long,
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
            t!(
                lang.translate(),
                "widget.liquidations.jump_latest_count",
                count = params.missed_live_count
            )
        } else {
            lang.text("widget.liquidations.jump_latest")
        };
        lane.jump_pill.show(ui.window, text.as_str());
    } else {
        lane.jump_pill.hide(ui.window);
    }

    lane.last_rect = lane.list.viewport_rect(ui.window);
    lane.last_logical_row_h = logical_h;
    lane.last_eff_row_h = eff_row_h;
}

fn restyle_liquidation_lane<const SPLIT: bool>(
    window: &mut Window,
    theme: &Arc<Theme>,
    lane: &mut LiquidationLane<SPLIT>,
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
    lane: &LiquidationLane<SPLIT>,
    logical_h: f32,
    eff_row_h: f32,
) -> bool {
    if !lane.shown {
        return false;
    }
    let rect = lane.list.viewport_rect(window);
    !rects_close(rect, lane.last_rect)
        || (logical_h - lane.last_logical_row_h).abs() > 0.05
        || (eff_row_h - lane.last_eff_row_h).abs() > 0.05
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

fn mount_dominance_segment(ui: &mut UiContext<'_>, parent: NodeId, color: Color) -> NodeId {
    mount_motion_quad(
        ui,
        parent,
        VisualStyle::default()
            .with_background(color)
            .with_radius(ui.theme.radius.base),
    )
}

fn side_badge_visual(theme: &Theme, is_positive_impact: bool) -> VisualStyle {
    let col = theme.market_color(is_positive_impact);
    VisualStyle::default()
        .with_background(col.with_opacity(0.14))
        .with_radius(theme.radius.base)
}

fn single_header_row_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .height(px(HEADER_HEIGHT_PX))
        .flex_shrink(0.0)
        .padding(LogicalEdges::xy(px(8.0), px(0.0)))
        .align_center()
        .gap(px(6.0), px(0.0))
        .overflow_hidden();
    if shown { base } else { base.display_none() }
}

fn split_header_row_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .height(px(HEADER_HEIGHT_PX))
        .flex_shrink(0.0)
        .align_center()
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
        .padding(LogicalEdges::xy(px(4.0), px(0.0)))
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
        .relative()
        .overflow_hidden()
}

fn unified_instrument_col_layout() -> LayoutStyle {
    LayoutStyle::default()
        .flex_grow(1.0)
        .flex_basis(px(0.0))
        .min_width(px(0.0))
        .overflow_hidden()
}

fn unified_price_col_layout(tier: UnifiedWidthTier) -> LayoutStyle {
    let w = match tier {
        UnifiedWidthTier::Narrow => 74.0,
        UnifiedWidthTier::Medium => 88.0,
        UnifiedWidthTier::Wide => 92.0,
    };
    LayoutStyle::default().width(px(w)).flex_shrink(0.0)
}

fn unified_qty_col_layout(tier: UnifiedWidthTier) -> LayoutStyle {
    let base = LayoutStyle::default().width(px(82.0)).flex_shrink(0.0);
    if tier.shows_qty() {
        base
    } else {
        base.display_none()
    }
}

fn unified_notional_col_layout(tier: UnifiedWidthTier) -> LayoutStyle {
    let w = match tier {
        UnifiedWidthTier::Narrow => 64.0,
        UnifiedWidthTier::Medium => 76.0,
        UnifiedWidthTier::Wide => 82.0,
    };
    LayoutStyle::default().width(px(w)).flex_shrink(0.0)
}

fn unified_time_col_layout(tier: UnifiedWidthTier) -> LayoutStyle {
    let w = match tier {
        UnifiedWidthTier::Narrow => 54.0,
        UnifiedWidthTier::Medium => 60.0,
        UnifiedWidthTier::Wide => 84.0,
    };
    LayoutStyle::default().width(px(w)).flex_shrink(0.0)
}

fn split_instrument_col_layout() -> LayoutStyle {
    LayoutStyle::default()
        .flex_grow(1.25)
        .flex_basis(px(0.0))
        .min_width(px(0.0))
        .overflow_hidden()
}

fn split_price_col_layout() -> LayoutStyle {
    LayoutStyle::default()
        .flex_grow(1.0)
        .flex_basis(px(0.0))
        .min_width(px(0.0))
}

fn split_notional_col_layout() -> LayoutStyle {
    LayoutStyle::default()
        .flex_grow(0.95)
        .flex_basis(px(0.0))
        .min_width(px(0.0))
}

fn split_time_col_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default().width(px(54.0)).flex_shrink(0.0);
    if shown { base } else { base.display_none() }
}

fn side_badge_box_layout() -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .width(px(18.0))
        .height(px(15.0))
        .flex_shrink(0.0)
        .align_center()
        .justify_center()
}

fn summary_metric_layout(show_usd: bool) -> LayoutStyle {
    let w = if show_usd { 104.0 } else { 42.0 };
    LayoutStyle::default().width(px(w)).flex_shrink(0.0)
}

fn header_text_style(theme: &Theme, color: Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Meta, color);
    ts.align = align;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

fn micro_text_style(theme: &Theme, color: Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Meta, color);
    ts.align = align;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

fn summary_text_style(theme: &Theme, color: Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(TextRole::NumericCompact, color);
    ts.align = align;
    ts.tabular_nums = true;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

pub fn logical_row_height(theme: &Theme) -> f32 {
    theme.chrome.compact_row_height.value().max(18.0)
}

pub fn effective_row_height(window: &Window, theme: &Theme) -> f32 {
    let dpr = window.scale().value().max(1.0);
    let phys = scale_logical_length(logical_row_height(theme), dpr).max(1.0);
    phys / dpr
}

fn row_inset_logical(window: &Window) -> f32 {
    let dpr = window.scale().value().max(1.0);
    snap_hairline_px(1.0, dpr) / dpr
}

fn rects_close(a: LogicalRect, b: LogicalRect) -> bool {
    (a.origin.x.value() - b.origin.x.value()).abs() <= 0.25
        && (a.origin.y.value() - b.origin.y.value()).abs() <= 0.25
        && (a.size.width.value() - b.size.width.value()).abs() <= 0.25
        && (a.size.height.value() - b.size.height.value()).abs() <= 0.25
}

pub const HOVER_CARD_WIDTH_PX: f32 = 264.0;
const HOVER_CARD_ROW_HEIGHT_PX: f32 = 18.0;
const HOVER_CARD_LABEL_COUNT: usize = 6;
const HOVER_CARD_VALUE_COUNT: usize = 5;

const fn hover_card_tier_index(tier: LiquidationTier) -> usize {
    match tier {
        LiquidationTier::Normal => 0,
        LiquidationTier::Large => 1,
        LiquidationTier::Whale => 2,
    }
}

const fn hover_card_venue_index(venue: VenueId) -> usize {
    match venue {
        VenueId::Binance => 0,
        VenueId::Okx => 1,
        VenueId::Hyperliquid => 2,
        VenueId::Longbridge => 3,
        VenueId::Polymarket => 4,
        VenueId::Kalshi => 5,
    }
}

fn hover_card_symbol_style(theme: &Theme) -> TextStyle {
    let mut ts = theme
        .text_style(TextRole::ControlLabel, theme.palette.text_primary)
        .with_weight(600);
    ts.align = TextAlign::Start;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

fn hover_card_badge_text_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::CompactLabel, color);
    ts.align = TextAlign::Center;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

fn hover_card_label_style(theme: &Theme) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Meta, theme.palette.text_muted);
    ts.align = TextAlign::Start;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

fn hover_card_venue_name_style(theme: &Theme) -> TextStyle {
    let mut ts = theme.text_style(TextRole::CompactLabel, theme.palette.text_primary);
    ts.align = TextAlign::End;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

fn hover_card_value_style(theme: &Theme, color: Color, text: &str) -> TextStyle {
    let mut ts = theme.text_style(TextRole::NumericCompact, color);
    ts.align = TextAlign::End;
    ts.tabular_nums = true;
    ts.wrap = TextWrap::NoWrap;
    if text.len() > 16 || !text.is_ascii() {
        ts.overflow = TextOverflow::Ellipsis;
        ts.max_lines = Some(1);
    } else {
        ts.overflow = TextOverflow::Clip;
    }
    ts
}

fn hover_card_tier_badge_visual(theme: &Theme, tier: LiquidationTier) -> VisualStyle {
    let col = match tier {
        LiquidationTier::Whale => theme.palette.danger,
        LiquidationTier::Large | LiquidationTier::Normal => theme.palette.warning,
    };
    VisualStyle::default()
        .with_background(col.with_opacity(0.14))
        .with_radius(theme.radius.base)
}

fn hover_card_tier_color(theme: &Theme, tier: LiquidationTier) -> Color {
    match tier {
        LiquidationTier::Whale => theme.palette.danger,
        LiquidationTier::Large | LiquidationTier::Normal => theme.palette.warning,
    }
}

fn hover_card_kv_row_layout(theme: &Theme) -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .height(px(HOVER_CARD_ROW_HEIGHT_PX))
        .flex_shrink(0.0)
        .align_center()
        .justify_between()
        .gap(theme.spacing.sm, px(0.0))
        .overflow_hidden()
}

#[derive(Clone, PartialEq, Eq)]
pub struct HoverCardLabels {
    pub venue: SmolStr,
    pub price: SmolStr,
    pub notional: SmolStr,
    pub quantity: SmolStr,
    pub contracts: SmolStr,
    pub time: SmolStr,
    pub side_short: SmolStr,
    pub side_long: SmolStr,
    pub badge_large: SmolStr,
    pub badge_whale: SmolStr,
    pub venue_names: [SmolStr; VenueId::ALL.len()],
}

impl HoverCardLabels {
    pub fn from_language(lang: &LanguageState) -> Self {
        Self {
            venue: lang.text("widget.liquidations.venue"),
            price: lang.text("common.price"),
            notional: lang.text("widget.liquidations.notional_usd"),
            quantity: lang.text("widget.liquidations.quantity"),
            contracts: lang.text("widget.liquidations.contracts_label"),
            time: lang.text("common.time"),
            side_short: lang.text("widget.liquidations.side_short_liq"),
            side_long: lang.text("widget.liquidations.side_long_liq"),
            badge_large: lang.text("widget.liquidations.badge_large"),
            badge_whale: lang.text("widget.liquidations.badge_whale"),
            venue_names: VenueId::ALL.map(|venue| venue_display_name(venue, lang)),
        }
    }

    fn kv_label_texts(&self) -> [&SmolStr; HOVER_CARD_LABEL_COUNT] {
        [
            &self.venue,
            &self.price,
            &self.notional,
            &self.quantity,
            &self.contracts,
            &self.time,
        ]
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct HoverCardPayload {
    pub venue: VenueId,
    pub symbol: SmolStr,
    pub position_side: PositionSide,
    pub tier: LiquidationTier,
    pub price: SmolStr,
    pub notional: SmolStr,
    pub quantity: SmolStr,
    pub contracts: SmolStr,
    pub time: SmolStr,
}

#[derive(Clone, Copy)]
struct HoverCardBadgeRowNodes {
    row: NodeId,
    tier_badge: Option<(NodeId, NodeId)>,
    short_badge: NodeId,
    short_text: NodeId,
    long_badge: NodeId,
    long_text: NodeId,
}

#[derive(Clone, Copy)]
struct HoverCardVenueChipNodes {
    chip: NodeId,
    icon: NodeId,
    name: NodeId,
}

#[derive(Clone, Copy)]
struct HoverCardNodes {
    symbol_node: NodeId,
    badge_row: NodeId,
    tier_rows: [HoverCardBadgeRowNodes; 3],
    divider: NodeId,
    venue_chips: [HoverCardVenueChipNodes; VenueId::ALL.len()],
    label_nodes: [NodeId; HOVER_CARD_LABEL_COUNT],
    value_nodes: [NodeId; HOVER_CARD_VALUE_COUNT],
}

fn mount_hover_card_badge_pill(
    c: &mut UiContext<'_>,
    parent: NodeId,
    layout: LayoutStyle,
    visual: VisualStyle,
    text: SmolStr,
    text_color: Color,
) -> (NodeId, NodeId) {
    let box_node = c.mount_box(parent, layout, visual);
    c.window.set_pointer_transparent(box_node, true);
    c.set_a11y_hidden(box_node, true);
    let text_node = c.mount_text_styled(
        box_node,
        text,
        hover_card_badge_text_style(&c.theme, text_color),
        LayoutStyle::default().flex_shrink(0.0),
    );
    c.window.set_pointer_transparent(text_node, true);
    c.set_a11y_hidden(text_node, true);
    (box_node, text_node)
}

fn mount_hover_card_tier_row(
    c: &mut UiContext<'_>,
    parent: NodeId,
    tier: LiquidationTier,
    labels: &HoverCardLabels,
) -> HoverCardBadgeRowNodes {
    let theme = c.theme.clone();
    let sp = theme.spacing;
    let row = c.mount_box(
        parent,
        LayoutStyle::default()
            .absolute()
            .inset_xy(px(0.0), px(0.0))
            .row()
            .width_percent(1.0)
            .height_percent(1.0)
            .align_center()
            .gap(sp.xs, px(0.0))
            .overflow_hidden(),
        VisualStyle::default().with_opacity(0.0),
    );
    c.window.set_pointer_transparent(row, true);
    c.set_a11y_hidden(row, true);

    let tier_badge = match tier {
        LiquidationTier::Normal => None,
        LiquidationTier::Large | LiquidationTier::Whale => {
            let text = match tier {
                LiquidationTier::Large => labels.badge_large.clone(),
                LiquidationTier::Whale => labels.badge_whale.clone(),
                LiquidationTier::Normal => SmolStr::new_static(""),
            };
            Some(mount_hover_card_badge_pill(
                c,
                row,
                LayoutStyle::default()
                    .row()
                    .height_percent(1.0)
                    .align_center()
                    .padding(LogicalEdges::xy(px(6.0), px(0.0)))
                    .flex_shrink(0.0),
                hover_card_tier_badge_visual(&theme, tier),
                text,
                hover_card_tier_color(&theme, tier),
            ))
        }
    };

    let side_slot = c.mount_box(
        row,
        LayoutStyle::default()
            .row()
            .flex_grow(1.0)
            .flex_basis(px(0.0))
            .min_width(px(0.0))
            .height_percent(1.0)
            .relative()
            .align_center()
            .overflow_hidden(),
        VisualStyle::default(),
    );
    c.window.set_pointer_transparent(side_slot, true);
    c.set_a11y_hidden(side_slot, true);

    let side_pill_layout = LayoutStyle::default()
        .absolute()
        .inset_xy(px(0.0), px(0.0))
        .row()
        .height_percent(1.0)
        .align_center()
        .padding(LogicalEdges::xy(px(6.0), px(0.0)));
    let (short_badge, short_text) = mount_hover_card_badge_pill(
        c,
        side_slot,
        side_pill_layout.clone(),
        VisualStyle::default().with_opacity(0.0),
        labels.side_short.clone(),
        theme.market_color(true),
    );
    let (long_badge, long_text) = mount_hover_card_badge_pill(
        c,
        side_slot,
        side_pill_layout,
        VisualStyle::default().with_opacity(0.0),
        labels.side_long.clone(),
        theme.market_color(false),
    );

    HoverCardBadgeRowNodes {
        row,
        tier_badge,
        short_badge,
        short_text,
        long_badge,
        long_text,
    }
}

pub struct LiquidationsHoverCard {
    handle: PersistentHoverCardHandle,
    nodes: HoverCardNodes,
    labels: HoverCardLabels,
    last_payload: Option<HoverCardPayload>,
    surface_painted: bool,
}

impl LiquidationsHoverCard {
    pub fn mount(ui: &mut UiContext<'_>, lang: &LanguageState) -> Self {
        let labels = HoverCardLabels::from_language(lang);
        let captured = Rc::new(Cell::new(None));
        let captured_out = Rc::clone(&captured);
        let labels_init = labels.clone();
        let sp = ui.theme.spacing;

        let handle = HoverCard::cursor_follow()
            .width(px(HOVER_CARD_WIDTH_PX))
            .padding(LogicalEdges::all(sp.sm))
            .mount_persistent(ui, move |c, root| {
                let theme = c.theme.clone();
                let p = theme.palette;
                let sp = theme.spacing;

                let symbol_row = c.mount_box(
                    root,
                    LayoutStyle::default()
                        .row()
                        .width_percent(1.0)
                        .height(px(HOVER_CARD_ROW_HEIGHT_PX))
                        .flex_shrink(0.0)
                        .align_center()
                        .overflow_hidden(),
                    VisualStyle::default(),
                );
                c.window.set_pointer_transparent(symbol_row, true);
                c.set_a11y_hidden(symbol_row, true);

                let symbol_node = c.mount_text_styled(
                    symbol_row,
                    SmolStr::new_static(""),
                    hover_card_symbol_style(&theme),
                    LayoutStyle::default()
                        .flex_grow(1.0)
                        .flex_basis(px(0.0))
                        .min_width(px(0.0))
                        .overflow_hidden(),
                );
                c.window.set_pointer_transparent(symbol_node, true);
                c.set_a11y_hidden(symbol_node, true);

                let badge_row = c.mount_box(
                    root,
                    LayoutStyle::default()
                        .row()
                        .width_percent(1.0)
                        .height(px(HOVER_CARD_ROW_HEIGHT_PX))
                        .flex_shrink(0.0)
                        .relative()
                        .align_center()
                        .overflow_hidden(),
                    VisualStyle::default(),
                );
                c.window.set_pointer_transparent(badge_row, true);
                c.set_a11y_hidden(badge_row, true);

                let tier_rows = [
                    mount_hover_card_tier_row(c, badge_row, LiquidationTier::Normal, &labels_init),
                    mount_hover_card_tier_row(c, badge_row, LiquidationTier::Large, &labels_init),
                    mount_hover_card_tier_row(c, badge_row, LiquidationTier::Whale, &labels_init),
                ];

                let divider = mount_divider(c, root, p.divider);
                c.set_a11y_hidden(divider, true);

                let label_style = hover_card_label_style(&theme);
                let venue_row = c.mount_box(
                    root,
                    hover_card_kv_row_layout(&theme),
                    VisualStyle::default(),
                );
                c.window.set_pointer_transparent(venue_row, true);
                c.set_a11y_hidden(venue_row, true);

                let venue_label = c.mount_text_styled(
                    venue_row,
                    labels_init.venue.clone(),
                    label_style.clone(),
                    LayoutStyle::default().flex_shrink(0.0),
                );
                c.window.set_pointer_transparent(venue_label, true);
                c.set_a11y_hidden(venue_label, true);

                let venue_slot = c.mount_box(
                    venue_row,
                    LayoutStyle::default()
                        .row()
                        .flex_grow(1.0)
                        .flex_basis(px(0.0))
                        .min_width(px(0.0))
                        .height_percent(1.0)
                        .relative()
                        .align_center()
                        .overflow_hidden(),
                    VisualStyle::default(),
                );
                c.window.set_pointer_transparent(venue_slot, true);
                c.set_a11y_hidden(venue_slot, true);

                let venue_name_style = hover_card_venue_name_style(&theme);
                let venue_chips = std::array::from_fn(|idx| {
                    let venue = VenueId::ALL[idx];
                    let chip = c.mount_box(
                        venue_slot,
                        LayoutStyle::default()
                            .absolute()
                            .inset_right_top(px(0.0), px(0.0))
                            .row()
                            .height_percent(1.0)
                            .align_center()
                            .gap(sp.xs, px(0.0)),
                        VisualStyle::default().with_opacity(0.0),
                    );
                    c.window.set_pointer_transparent(chip, true);
                    c.set_a11y_hidden(chip, true);

                    let icon = Icon::new(venue_brand_icon(venue))
                        .size(IconSize::Xs.px())
                        .color(p.text_secondary)
                        .mount(c, chip);
                    c.window.set_pointer_transparent(icon, true);
                    c.set_a11y_hidden(icon, true);

                    let name = c.mount_text_styled(
                        chip,
                        labels_init.venue_names[idx].clone(),
                        venue_name_style.clone(),
                        LayoutStyle::default().flex_shrink(0.0),
                    );
                    c.window.set_pointer_transparent(name, true);
                    c.set_a11y_hidden(name, true);

                    HoverCardVenueChipNodes { chip, icon, name }
                });

                let kv_texts = [
                    labels_init.price,
                    labels_init.notional,
                    labels_init.quantity,
                    labels_init.contracts,
                    labels_init.time,
                ];
                let mut label_vec = Vec::with_capacity(HOVER_CARD_LABEL_COUNT);
                label_vec.push(venue_label);
                let mut value_vec = Vec::with_capacity(HOVER_CARD_VALUE_COUNT);
                for text in kv_texts {
                    let row = c.mount_box(
                        root,
                        hover_card_kv_row_layout(&theme),
                        VisualStyle::default(),
                    );
                    c.window.set_pointer_transparent(row, true);
                    c.set_a11y_hidden(row, true);
                    let lbl = c.mount_text_styled(
                        row,
                        text,
                        label_style.clone(),
                        LayoutStyle::default().flex_shrink(0.0),
                    );
                    c.window.set_pointer_transparent(lbl, true);
                    c.set_a11y_hidden(lbl, true);
                    let val = c.mount_text_styled(
                        row,
                        SmolStr::new_static(""),
                        hover_card_value_style(&theme, p.text_primary, ""),
                        LayoutStyle::default()
                            .flex_grow(1.0)
                            .flex_basis(px(0.0))
                            .min_width(px(0.0))
                            .overflow_hidden(),
                    );
                    c.window.set_pointer_transparent(val, true);
                    c.set_a11y_hidden(val, true);
                    label_vec.push(lbl);
                    value_vec.push(val);
                }

                captured_out.set(Some(HoverCardNodes {
                    symbol_node,
                    badge_row,
                    tier_rows,
                    divider,
                    venue_chips,
                    label_nodes: [
                        label_vec[0],
                        label_vec[1],
                        label_vec[2],
                        label_vec[3],
                        label_vec[4],
                        label_vec[5],
                    ],
                    value_nodes: [
                        value_vec[0],
                        value_vec[1],
                        value_vec[2],
                        value_vec[3],
                        value_vec[4],
                    ],
                }));
            });

        let _ = ui
            .window
            .set_visual_style(handle.root(), VisualStyle::default().with_opacity(0.0));

        Self {
            handle,
            nodes: captured.get().expect("liquidations hover card nodes"),
            labels,
            last_payload: None,
            surface_painted: false,
        }
    }

    pub fn root(&self) -> Option<NodeId> {
        self.is_visible().then_some(self.handle.root())
    }

    pub const fn is_visible(&self) -> bool {
        self.handle.is_visible()
    }

    pub const fn symbol_node(&self) -> Option<NodeId> {
        if self.handle.is_visible() {
            Some(self.nodes.symbol_node)
        } else {
            None
        }
    }

    pub const fn badge_row_node(&self) -> Option<NodeId> {
        if self.handle.is_visible() {
            Some(self.nodes.badge_row)
        } else {
            None
        }
    }

    pub fn active_badges(&self) -> Option<(Option<NodeId>, NodeId)> {
        if !self.handle.is_visible() {
            return None;
        }
        let payload = self.last_payload.as_ref()?;
        let row = self.nodes.tier_rows[hover_card_tier_index(payload.tier)];
        let side_node = match payload.position_side {
            PositionSide::Short => row.short_badge,
            PositionSide::Long => row.long_badge,
        };
        Some((row.tier_badge.map(|(box_node, _)| box_node), side_node))
    }

    pub const fn divider_node(&self) -> Option<NodeId> {
        if self.handle.is_visible() {
            Some(self.nodes.divider)
        } else {
            None
        }
    }

    pub const fn label_nodes(&self) -> Option<&[NodeId; HOVER_CARD_LABEL_COUNT]> {
        if self.handle.is_visible() {
            Some(&self.nodes.label_nodes)
        } else {
            None
        }
    }

    pub fn active_venue_chip(&self) -> Option<(NodeId, NodeId, NodeId)> {
        if !self.handle.is_visible() {
            return None;
        }
        let venue = self.last_payload.as_ref()?.venue;
        let chip = self.nodes.venue_chips[hover_card_venue_index(venue)];
        Some((chip.chip, chip.icon, chip.name))
    }

    pub const fn value_nodes(&self) -> Option<&[NodeId; HOVER_CARD_VALUE_COUNT]> {
        if self.handle.is_visible() {
            Some(&self.nodes.value_nodes)
        } else {
            None
        }
    }

    pub fn show(
        &mut self,
        ui: &mut UiContext<'_>,
        cursor: LogicalPoint,
        payload: HoverCardPayload,
    ) {
        let theme = ui.theme.clone();
        if !self.surface_painted && ui.window.is_alive(self.handle.root()) {
            self.surface_painted = true;
            self.handle.apply_theme(ui.window, &theme);
        }
        self.apply_payload(ui.window, &theme, payload);
        self.handle.show_at_point(ui.window, cursor, None, &theme);
    }

    pub fn move_to(&mut self, window: &mut Window, cursor: LogicalPoint, theme: &Theme) {
        self.handle.move_to(window, cursor, theme);
    }

    pub fn hide(&mut self, window: &mut Window, theme: &Theme) {
        self.handle.hide(window, theme);
        self.sync_hidden_cull(window);
    }

    pub fn sync_hidden_cull(&mut self, window: &mut Window) {
        if !self.surface_painted || self.handle.is_visible() {
            return;
        }
        let root = self.handle.root();
        if !window.is_alive(root) {
            self.surface_painted = false;
            return;
        }
        if window.node_motion(root).opacity.unwrap_or(0.0) <= 0.001 {
            self.surface_painted = false;
            let _ = window.set_visual_style(root, VisualStyle::default().with_opacity(0.0));
        }
    }

    pub fn apply_theme_and_locale(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
    ) {
        if !window.is_alive(self.handle.root()) {
            return;
        }
        let next_labels = HoverCardLabels::from_language(lang);
        let locale_changed = self.labels != next_labels;
        self.labels = next_labels;

        if self.surface_painted {
            self.handle.apply_theme(window, theme);
        }
        let p = theme.palette;
        let _ = window.set_visual_style(
            self.nodes.divider,
            VisualStyle::default().with_background(p.divider),
        );

        let label_style = hover_card_label_style(theme);
        for (idx, text) in self.labels.kv_label_texts().into_iter().enumerate() {
            let content = TextContent::styled(text.clone(), label_style.clone());
            if locale_changed {
                window.set_text_content(self.nodes.label_nodes[idx], content);
            } else {
                window.set_text_content_paint_only(self.nodes.label_nodes[idx], content);
            }
        }

        let venue_name_style = hover_card_venue_name_style(theme);
        for (idx, chip) in self.nodes.venue_chips.into_iter().enumerate() {
            let venue = VenueId::ALL[idx];
            Icon::new(venue_brand_icon(venue))
                .size(IconSize::Xs.px())
                .color(p.text_secondary)
                .update_node(window, chip.icon, p.text_secondary);
            let content = TextContent::styled(
                self.labels.venue_names[idx].clone(),
                venue_name_style.clone(),
            );
            if locale_changed {
                window.set_text_content(chip.name, content);
            } else {
                window.set_text_content_paint_only(chip.name, content);
            }
        }

        let short_style = hover_card_badge_text_style(theme, theme.market_color(true));
        let long_style = hover_card_badge_text_style(theme, theme.market_color(false));
        let tiers = [
            LiquidationTier::Normal,
            LiquidationTier::Large,
            LiquidationTier::Whale,
        ];
        for (idx, row) in self.nodes.tier_rows.into_iter().enumerate() {
            let tier = tiers[idx];
            if let Some((tier_box, tier_text)) = row.tier_badge {
                let _ =
                    window.set_visual_style(tier_box, hover_card_tier_badge_visual(theme, tier));
                let text = match tier {
                    LiquidationTier::Large => self.labels.badge_large.clone(),
                    LiquidationTier::Whale => self.labels.badge_whale.clone(),
                    LiquidationTier::Normal => SmolStr::new_static(""),
                };
                let content = TextContent::styled(
                    text,
                    hover_card_badge_text_style(theme, hover_card_tier_color(theme, tier)),
                );
                if locale_changed {
                    window.set_text_content(tier_text, content);
                } else {
                    window.set_text_content_paint_only(tier_text, content);
                }
            }
            let short_content =
                TextContent::styled(self.labels.side_short.clone(), short_style.clone());
            let long_content =
                TextContent::styled(self.labels.side_long.clone(), long_style.clone());
            if locale_changed {
                window.set_text_content(row.short_text, short_content);
                window.set_text_content(row.long_text, long_content);
            } else {
                window.set_text_content_paint_only(row.short_text, short_content);
                window.set_text_content_paint_only(row.long_text, long_content);
            }
        }

        if let Some(payload) = self.last_payload.take() {
            let active_tier_idx = hover_card_tier_index(payload.tier);
            let _ = window.set_visual_style(
                self.nodes.tier_rows[active_tier_idx].row,
                VisualStyle::default().with_opacity(0.0),
            );
            let _ = window.set_visual_style(
                self.nodes.venue_chips[hover_card_venue_index(payload.venue)].chip,
                VisualStyle::default().with_opacity(0.0),
            );
            self.apply_payload(window, theme, payload);
        }
    }

    pub fn unmount(&mut self, window: &mut Window) {
        self.handle.unmount(window);
        self.last_payload = None;
        self.surface_painted = false;
    }

    fn apply_payload(&mut self, window: &mut Window, theme: &Theme, payload: HoverCardPayload) {
        let nodes = self.nodes;
        let p = theme.palette;
        let prev = self.last_payload.as_ref();

        if prev.is_none_or(|old| old.symbol != payload.symbol) {
            window.set_text_content_paint_only(
                nodes.symbol_node,
                TextContent::styled(payload.symbol.clone(), hover_card_symbol_style(theme)),
            );
        }

        let tier_changed = prev.is_none_or(|old| old.tier != payload.tier);
        let side_changed = prev.is_none_or(|old| old.position_side != payload.position_side);
        if tier_changed || side_changed {
            let next_tier_idx = hover_card_tier_index(payload.tier);
            let prev_tier_idx = prev.map(|old| hover_card_tier_index(old.tier));
            if prev_tier_idx != Some(next_tier_idx) {
                if let Some(old_idx) = prev_tier_idx {
                    let _ = window.set_visual_style(
                        nodes.tier_rows[old_idx].row,
                        VisualStyle::default().with_opacity(0.0),
                    );
                }
                let _ = window
                    .set_visual_style(nodes.tier_rows[next_tier_idx].row, VisualStyle::default());
            }
            let row = nodes.tier_rows[next_tier_idx];
            let is_short = matches!(payload.position_side, PositionSide::Short);
            let _ = window.set_visual_style(
                row.short_badge,
                if is_short {
                    side_badge_visual(theme, true)
                } else {
                    VisualStyle::default().with_opacity(0.0)
                },
            );
            let _ = window.set_visual_style(
                row.long_badge,
                if is_short {
                    VisualStyle::default().with_opacity(0.0)
                } else {
                    side_badge_visual(theme, false)
                },
            );
        }

        if prev.is_none_or(|old| old.venue != payload.venue) {
            if let Some(old_venue) = prev.map(|old| old.venue) {
                let _ = window.set_visual_style(
                    nodes.venue_chips[hover_card_venue_index(old_venue)].chip,
                    VisualStyle::default().with_opacity(0.0),
                );
            }
            let _ = window.set_visual_style(
                nodes.venue_chips[hover_card_venue_index(payload.venue)].chip,
                VisualStyle::default(),
            );
        }

        let is_positive = matches!(payload.position_side, PositionSide::Short);
        let side_col = theme.market_color(is_positive);

        if prev.is_none_or(|old| old.price != payload.price) {
            window.set_text_content_paint_only(
                nodes.value_nodes[0],
                TextContent::styled(
                    payload.price.clone(),
                    hover_card_value_style(theme, p.text_primary, payload.price.as_str()),
                ),
            );
        }
        if side_changed || prev.is_none_or(|old| old.notional != payload.notional) {
            window.set_text_content_paint_only(
                nodes.value_nodes[1],
                TextContent::styled(
                    payload.notional.clone(),
                    hover_card_value_style(theme, side_col, payload.notional.as_str()),
                ),
            );
        }
        if prev.is_none_or(|old| old.quantity != payload.quantity) {
            window.set_text_content_paint_only(
                nodes.value_nodes[2],
                TextContent::styled(
                    payload.quantity.clone(),
                    hover_card_value_style(theme, p.text_primary, payload.quantity.as_str()),
                ),
            );
        }
        if prev.is_none_or(|old| old.contracts != payload.contracts) {
            window.set_text_content_paint_only(
                nodes.value_nodes[3],
                TextContent::styled(
                    payload.contracts.clone(),
                    hover_card_value_style(theme, p.text_secondary, payload.contracts.as_str()),
                ),
            );
        }
        if prev.is_none_or(|old| old.time != payload.time) {
            window.set_text_content_paint_only(
                nodes.value_nodes[4],
                TextContent::styled(
                    payload.time.clone(),
                    hover_card_value_style(theme, p.text_muted, payload.time.as_str()),
                ),
            );
        }

        self.last_payload = Some(payload);
    }
}

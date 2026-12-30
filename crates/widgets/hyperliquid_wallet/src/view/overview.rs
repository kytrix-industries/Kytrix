use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use data_core::address::EvmAddress;
use market_model::{instrument::ListingKey, market::PositionSide};
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    animation::PropertyKind,
    app::Window,
    color::Color,
    context::UiContext,
    controls::{
        feedback::{Badge, BadgeHandle, BadgeTone},
        icon::{Icon, IconName},
        overlay::{HoverCard, PersistentHoverCardHandle},
        plot::{
            frame::{PlotFrame, PlotFrameConfig, PlotFrameHandle},
            scale::PlotRect,
        },
        row_flash::{RowFlashHandle, RowFlashSpec},
        scroll_area::{ScrollArea, ScrollAreaHandle},
        table::{
            grid::{Table, TableConfig, TableHandle},
            spec::{
                ColumnAlign, ColumnSpec, SortDirection as TableSortDirection, TableBreakpoints,
                TableSortState,
            },
        },
        text::{RetainedTextHandle, RetainedTextMode},
        virtual_list::{
            HoverOverlay, RowBindMeta, RowClickKind, RowExtent, RowSlot, RowSlotHost, VirtualList,
            VirtualListConfig, VirtualListHandle,
        },
    },
    event::{KeyCode, PointerButton},
    interaction::{EventPhase, PopupAlign, PopupSide, Propagation, RoutedEvent},
    math::{LogicalEdges, LogicalPoint, clamp_f32, px},
    runtime::types::Dispatcher,
    style::{Cursor, LayoutStyle, NodeStateStyle, StateStyleTarget, VisualStyle},
    text::shaper::{TextAlign, TextContent},
    theme::{SurfaceRole, TextRole, Theme},
    tree::{FocusPolicy, NodeId},
};
use widget::services::LanguageState;

use crate::{
    config::{OverviewViewMode, SortDirection},
    engine::{OverviewWalletRow, PerpPositionRow},
    flash::{SlotFlashAction, TickFlashTracker},
    format::{
        PRIVACY_MASK, PrivacyMask, format_date_short, format_leverage, format_pct,
        format_short_address, format_signed_pct,
    },
    model::{RowKey, WalletStreamStatus},
    scene::{
        ChartBuildOutput, SceneScratch, build_compact_overview_curve, build_hover_overlay,
        snap_hover_timestamp,
    },
    view::{
        actions::{ActionSink, ViewAction, push_action},
        badge_sync::StreamBadge,
        shell::single_line_ts,
    },
    viewport::{
        NARROW_BREAKPOINT_PX, OVERVIEW_CARD_GAP_PX, WIDE_BREAKPOINT_PX, WidthTier,
        solve_grid_columns,
    },
};

const TABLE_HEADER_H_PX: f32 = 28.0;
const TABLE_ROW_H_PX: f32 = 36.0;
const TABLE_NARROW_ROW_H_PX: f32 = 48.0;
const CARD_HEIGHT_PX: f32 = 112.0;
const CARD_PAD_PX: f32 = 8.0;
const CURVE_HEIGHT_PX: f32 = 164.0;
const TOP_POS_POOL: usize = 8;
const MAX_OVERVIEW_Y_TICKS: usize = 6;
const MAX_OVERVIEW_X_TICKS: usize = 6;

struct OverviewTableBindCtx<'a> {
    width_tier: WidthTier,
    mask: PrivacyMask,
    stream_lookup: &'a dyn Fn(EvmAddress) -> WalletStreamStatus,
    now_ms: i64,
    lang: &'a LanguageState,
}

struct OverviewTableRowSlot {
    flash: RowFlashHandle,
    color_dot: NodeId,
    pin_icon: NodeId,
    name: RetainedTextHandle,
    sub_meta: RetainedTextHandle,
    stream_badge: StreamBadge,
    equity: RetainedTextHandle,
    upnl: RetainedTextHandle,
    margin_wrap: NodeId,
    margin_risk: RetainedTextHandle,
    pos_wrap: NodeId,
    positions: RetainedTextHandle,
    carry_wrap: NodeId,
    carry: RetainedTextHandle,
    last_tier: Option<WidthTier>,
    last_pinned: bool,
    last_color: Option<Color>,
    last_key: Option<RowKey>,
}

impl OverviewTableRowSlot {
    fn apply_tier(&mut self, window: &mut Window, tier: WidthTier) {
        if self.last_tier == Some(tier) {
            return;
        }
        self.last_tier = Some(tier);
        let is_narrow = tier == WidthTier::Narrow;
        let is_wide = tier == WidthTier::Wide;
        let _ = window.set_layout_style(
            self.margin_wrap,
            if is_narrow {
                LayoutStyle::default().display_none()
            } else {
                LayoutStyle::default().width(px(88.0)).flex_shrink(0.0)
            },
        );
        let _ = window.set_layout_style(
            self.pos_wrap,
            if is_narrow {
                LayoutStyle::default().display_none()
            } else {
                LayoutStyle::default().width(px(64.0)).flex_shrink(0.0)
            },
        );
        let _ = window.set_layout_style(
            self.carry_wrap,
            if is_wide {
                LayoutStyle::default().width(px(82.0)).flex_shrink(0.0)
            } else {
                LayoutStyle::default().display_none()
            },
        );
    }
}

impl RowSlot for OverviewTableRowSlot {
    type Item<'a> = &'a OverviewWalletRow;
    type Context<'a> = OverviewTableBindCtx<'a>;

    fn mount_slot(ctx: &mut UiContext<'_>, host: RowSlotHost) -> Self {
        let theme_arc = Arc::clone(&ctx.theme);
        let theme: &Theme = &theme_arc;
        let (p, sp) = (theme.palette, theme.spacing);

        ctx.set_a11y(host.row_node, accesskit::Role::Row, "", None);
        ctx.set_cursor(host.row_node, Cursor::Pointer);

        let flash = RowFlashHandle::mount_overlay(ctx, host.backdrop_slot.flash_host, p.market_up);

        let inner = ctx.mount_box(
            host.row_node,
            LayoutStyle::default()
                .row()
                .fill()
                .align_center()
                .padding(LogicalEdges::xy(sp.sm, px(0.0)))
                .gap(sp.sm, px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(inner, true);

        let wallet_col = ctx.mount_box(
            inner,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .flex_basis(px(0.0))
                .flex_shrink(1.0)
                .min_width(px(110.0))
                .align_center()
                .gap(sp.xs, px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(wallet_col, true);

        let color_dot = ctx.mount_box(
            wallet_col,
            LayoutStyle::default()
                .size(px(6.0), px(6.0))
                .flex_shrink(0.0),
            VisualStyle::default()
                .with_background(p.follow_groups[0].dot)
                .with_radius(theme.radius.pill),
        );
        ctx.window.set_pointer_transparent(color_dot, true);

        let pin_icon = Icon::new(IconName::PinFill)
            .size(px(10.0))
            .color(p.accent)
            .mount(ctx, wallet_col);
        ctx.window.set_pointer_transparent(pin_icon, true);
        ctx.window
            .set_motion_scalar(pin_icon, PropertyKind::Opacity, 0.0);

        let name_col = ctx.mount_box(
            wallet_col,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_width(px(0.0)),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(name_col, true);

        let name_ts = single_line_ts(
            theme,
            TextRole::ControlLabel,
            p.text_primary,
            TextAlign::Start,
        );
        let name_n = ctx.mount_text_styled(
            name_col,
            SmolStr::new_static(" "),
            name_ts.clone(),
            LayoutStyle::default().width_percent(1.0),
        );
        ctx.window.set_pointer_transparent(name_n, true);

        let sub_ts = single_line_ts(theme, TextRole::Meta, p.text_dim, TextAlign::Start);
        let sub_n = ctx.mount_text_styled(
            name_col,
            SmolStr::new_static(" "),
            sub_ts.clone(),
            LayoutStyle::default().width_percent(1.0),
        );
        ctx.window.set_pointer_transparent(sub_n, true);

        let badge_cell = ctx.mount_box(
            inner,
            LayoutStyle::default()
                .row()
                .width(px(64.0))
                .align_center()
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let stream_badge = StreamBadge::mount(ctx, badge_cell);

        let num_ts = single_line_ts(
            theme,
            TextRole::NumericCompact,
            p.text_primary,
            TextAlign::End,
        );
        let eq_n = ctx.mount_text_styled(
            inner,
            SmolStr::new_static(" "),
            num_ts.clone(),
            LayoutStyle::default().width(px(96.0)).flex_shrink(0.0),
        );
        ctx.window.set_pointer_transparent(eq_n, true);

        let up_n = ctx.mount_text_styled(
            inner,
            SmolStr::new_static(" "),
            num_ts.clone(),
            LayoutStyle::default().width(px(96.0)).flex_shrink(0.0),
        );
        ctx.window.set_pointer_transparent(up_n, true);

        let margin_wrap = ctx.mount_box(
            inner,
            LayoutStyle::default().width(px(88.0)).flex_shrink(0.0),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(margin_wrap, true);
        let m_n = ctx.mount_text_styled(
            margin_wrap,
            SmolStr::new_static(" "),
            num_ts.clone(),
            LayoutStyle::default().width_percent(1.0),
        );
        ctx.window.set_pointer_transparent(m_n, true);

        let pos_wrap = ctx.mount_box(
            inner,
            LayoutStyle::default().width(px(64.0)).flex_shrink(0.0),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(pos_wrap, true);
        let pos_n = ctx.mount_text_styled(
            pos_wrap,
            SmolStr::new_static(" "),
            num_ts.clone(),
            LayoutStyle::default().width_percent(1.0),
        );
        ctx.window.set_pointer_transparent(pos_n, true);

        let carry_wrap = ctx.mount_box(
            inner,
            LayoutStyle::default().width(px(82.0)).flex_shrink(0.0),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(carry_wrap, true);
        let car_n = ctx.mount_text_styled(
            carry_wrap,
            SmolStr::new_static(" "),
            num_ts.clone(),
            LayoutStyle::default().width_percent(1.0),
        );
        ctx.window.set_pointer_transparent(car_n, true);

        Self {
            flash,
            color_dot,
            pin_icon,
            name: RetainedTextHandle::adopt(
                name_n,
                RetainedTextMode::FixedBox,
                TextRole::ControlLabel,
                SmolStr::new_static(" "),
                name_ts,
            ),
            sub_meta: RetainedTextHandle::adopt(
                sub_n,
                RetainedTextMode::FixedBox,
                TextRole::Meta,
                SmolStr::new_static(" "),
                sub_ts,
            ),
            stream_badge,
            equity: RetainedTextHandle::adopt(
                eq_n,
                RetainedTextMode::FixedBox,
                TextRole::NumericCompact,
                SmolStr::new_static(" "),
                num_ts.clone(),
            ),
            upnl: RetainedTextHandle::adopt(
                up_n,
                RetainedTextMode::FixedBox,
                TextRole::NumericCompact,
                SmolStr::new_static(" "),
                num_ts.clone(),
            ),
            margin_wrap,
            margin_risk: RetainedTextHandle::adopt(
                m_n,
                RetainedTextMode::FixedBox,
                TextRole::NumericCompact,
                SmolStr::new_static(" "),
                num_ts.clone(),
            ),
            pos_wrap,
            positions: RetainedTextHandle::adopt(
                pos_n,
                RetainedTextMode::FixedBox,
                TextRole::NumericCompact,
                SmolStr::new_static(" "),
                num_ts.clone(),
            ),
            carry_wrap,
            carry: RetainedTextHandle::adopt(
                car_n,
                RetainedTextMode::FixedBox,
                TextRole::NumericCompact,
                SmolStr::new_static(" "),
                num_ts,
            ),
            last_tier: Some(WidthTier::Wide),
            last_pinned: false,
            last_color: None,
            last_key: None,
        }
    }

    fn bind_slot(
        &mut self,
        ctx: &mut UiContext<'_>,
        _meta: &RowBindMeta,
        row: Self::Item<'_>,
        user: &mut Self::Context<'_>,
    ) {
        let theme_arc = Arc::clone(&ctx.theme);
        let theme: &Theme = &theme_arc;
        let p = theme.palette;
        let tr = user.lang.translate();

        self.apply_tier(ctx.window, user.width_tier);
        self.last_key = Some(row.key);

        let dot_col = p.follow_groups[(row.color_slot as usize) % p.follow_groups.len()].dot;
        if self.last_color != Some(dot_col) {
            self.last_color = Some(dot_col);
            let _ = ctx.window.set_visual_style(
                self.color_dot,
                VisualStyle::default()
                    .with_background(dot_col)
                    .with_radius(theme.radius.pill),
            );
        }
        if self.last_pinned != row.pinned {
            self.last_pinned = row.pinned;
            ctx.window.set_motion_scalar(
                self.pin_icon,
                PropertyKind::Opacity,
                if row.pinned { 1.0 } else { 0.0 },
            );
        }

        let name_ts = single_line_ts(
            theme,
            TextRole::ControlLabel,
            p.text_primary,
            TextAlign::Start,
        );
        self.name.set_text_content(
            ctx.window,
            TextContent::styled(row.display_name.clone(), name_ts),
        );
        let sub_ts = single_line_ts(theme, TextRole::Meta, p.text_dim, TextAlign::Start);
        self.sub_meta.set_text_content(
            ctx.window,
            TextContent::styled(format_short_address(row.address), sub_ts),
        );

        let stream = (user.stream_lookup)(row.address);
        self.stream_badge
            .sync(ctx.window, theme, &stream, user.now_ms, tr);

        let num_ts =
            |col: Color| single_line_ts(theme, TextRole::NumericCompact, col, TextAlign::End);
        self.equity.set_text_content(
            ctx.window,
            TextContent::styled(
                user.mask.compact_usd(row.metrics.total_equity),
                num_ts(p.text_primary),
            ),
        );
        let upnl_col = if row.metrics.total_upnl > 0.0 {
            p.market_up
        } else if row.metrics.total_upnl < 0.0 {
            p.market_down
        } else {
            p.text_secondary
        };
        self.upnl.set_text_content(
            ctx.window,
            TextContent::styled(
                user.mask.signed_compact_usd(row.metrics.total_upnl),
                num_ts(upnl_col),
            ),
        );
        let risk_col = if row.metrics.margin_usage_pct >= 80.0 {
            p.danger
        } else if row.metrics.margin_usage_pct >= 60.0 {
            p.warning
        } else {
            p.text_secondary
        };
        self.margin_risk.set_text_content(
            ctx.window,
            TextContent::styled(format_pct(row.metrics.margin_usage_pct), num_ts(risk_col)),
        );
        self.positions.set_text_content(
            ctx.window,
            TextContent::styled(
                format_smolstr!("{}", row.metrics.position_count),
                num_ts(p.text_secondary),
            ),
        );
        let carry_col = if row.metrics.carry_24h_usd > 0.0 {
            p.market_up
        } else if row.metrics.carry_24h_usd < 0.0 {
            p.market_down
        } else {
            p.text_muted
        };
        self.carry.set_text_content(
            ctx.window,
            TextContent::styled(
                user.mask.signed_compact_usd(row.metrics.carry_24h_usd),
                num_ts(carry_col),
            ),
        );
    }

    fn deactivate_slot(&mut self, window: &mut Window) {
        self.last_key = None;
        self.flash.reset(window, 0.0);
    }

    fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        let p = theme.palette;
        self.stream_badge.sync_theme(window, theme);
        Icon::new(IconName::PinFill)
            .size(px(10.0))
            .color(p.accent)
            .update_node(window, self.pin_icon, p.accent);
        self.name.invalidate_style();
        self.sub_meta.invalidate_style();
        self.equity.invalidate_style();
        self.upnl.invalidate_style();
        self.margin_risk.invalidate_style();
        self.positions.invalidate_style();
        self.carry.invalidate_style();
        self.last_color = None;
    }
}

struct OverviewCardItem {
    root: NodeId,
    color_dot: NodeId,
    pin_icon: NodeId,
    name: RetainedTextHandle,
    addr: RetainedTextHandle,
    stream_badge: StreamBadge,
    equity_lbl: RetainedTextHandle,
    equity_val: RetainedTextHandle,
    upnl_lbl: RetainedTextHandle,
    upnl_val: RetainedTextHandle,
    meta_line: RetainedTextHandle,
    bound_addr: Rc<Cell<Option<EvmAddress>>>,
    visible: bool,
    last_pinned: bool,
    last_color: Option<Color>,
    last_item_idx: Option<usize>,
}

struct OverviewCardBandBindCtx<'a> {
    rows: &'a [OverviewWalletRow],
    cols: usize,
    card_w: f32,
    mask: PrivacyMask,
    stream_lookup: &'a dyn Fn(EvmAddress) -> WalletStreamStatus,
    now_ms: i64,
    lang: &'a LanguageState,
    actions: &'a ActionSink,
    dispatcher: &'a Dispatcher,
}

struct OverviewCardBandSlot {
    band_row: NodeId,
    cards: Vec<OverviewCardItem>,
    last_cols: usize,
    last_card_w: f32,
}

impl OverviewCardBandSlot {
    fn ensure_layout(
        &mut self,
        ctx: &mut UiContext<'_>,
        cols: usize,
        card_w: f32,
        actions: &ActionSink,
        dispatcher: &Dispatcher,
        lang: &LanguageState,
    ) {
        let sp = ctx.theme.spacing;
        while self.cards.len() < cols {
            self.cards.push(mount_overview_card_item(
                ctx,
                self.band_row,
                card_w,
                actions,
                dispatcher,
                lang,
            ));
        }
        if self.last_cols != cols || (self.last_card_w - card_w).abs() > 0.5 {
            self.last_cols = cols;
            self.last_card_w = card_w;
            for (idx, card) in self.cards.iter_mut().enumerate() {
                if idx < cols {
                    let _ = ctx.window.set_layout_style(
                        card.root,
                        LayoutStyle::default()
                            .column()
                            .width(px(card_w))
                            .height(px(CARD_HEIGHT_PX))
                            .padding(LogicalEdges::all(sp.sm))
                            .gap(px(0.0), sp.xs)
                            .flex_shrink(0.0)
                            .overflow_hidden(),
                    );
                } else {
                    hide_overview_card_item(ctx.window, card);
                    let _ = ctx
                        .window
                        .set_layout_style(card.root, LayoutStyle::default().display_none());
                }
            }
        }
    }
}

impl RowSlot for OverviewCardBandSlot {
    type Item<'a> = usize;
    type Context<'a> = OverviewCardBandBindCtx<'a>;

    fn mount_slot(ctx: &mut UiContext<'_>, host: RowSlotHost) -> Self {
        let band_row = ctx.mount_box(
            host.row_node,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(CARD_HEIGHT_PX + OVERVIEW_CARD_GAP_PX))
                .padding(LogicalEdges::new(
                    px(CARD_PAD_PX),
                    px(CARD_PAD_PX),
                    px(CARD_PAD_PX),
                    px(0.0),
                ))
                .gap(px(OVERVIEW_CARD_GAP_PX), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(band_row, true);
        Self {
            band_row,
            cards: Vec::with_capacity(4),
            last_cols: 0,
            last_card_w: 0.0,
        }
    }

    fn bind_slot(
        &mut self,
        ctx: &mut UiContext<'_>,
        _meta: &RowBindMeta,
        band_idx: Self::Item<'_>,
        user: &mut Self::Context<'_>,
    ) {
        self.ensure_layout(
            ctx,
            user.cols,
            user.card_w,
            user.actions,
            user.dispatcher,
            user.lang,
        );
        let theme_arc = Arc::clone(&ctx.theme);
        let theme: &Theme = &theme_arc;
        let p = theme.palette;
        let tr = user.lang.translate();

        for (c, card) in self.cards.iter_mut().enumerate().take(user.cols) {
            let item_idx = band_idx.saturating_mul(user.cols).saturating_add(c);
            if let Some(row) = user.rows.get(item_idx) {
                if !card.visible {
                    card.visible = true;
                    ctx.window
                        .set_motion_scalar(card.root, PropertyKind::Opacity, 1.0);
                    ctx.window.set_pointer_transparent(card.root, false);
                    ctx.window.set_a11y_hidden(card.root, false);
                    ctx.window.set_focus_policy(card.root, FocusPolicy::TabStop);
                }
                card.bound_addr.set(Some(row.address));
                card.last_item_idx = Some(item_idx);
                let dot_col =
                    p.follow_groups[(row.color_slot as usize) % p.follow_groups.len()].dot;
                if card.last_color != Some(dot_col) {
                    card.last_color = Some(dot_col);
                    let _ = ctx.window.set_visual_style(
                        card.color_dot,
                        VisualStyle::default()
                            .with_background(dot_col)
                            .with_radius(theme.radius.pill),
                    );
                }
                if card.last_pinned != row.pinned {
                    card.last_pinned = row.pinned;
                    ctx.window.set_motion_scalar(
                        card.pin_icon,
                        PropertyKind::Opacity,
                        if row.pinned { 1.0 } else { 0.0 },
                    );
                }

                card.name.set_text_content(
                    ctx.window,
                    TextContent::styled(
                        row.display_name.clone(),
                        single_line_ts(
                            theme,
                            TextRole::ControlLabel,
                            p.text_primary,
                            TextAlign::Start,
                        ),
                    ),
                );
                card.addr.set_text_content(
                    ctx.window,
                    TextContent::styled(
                        format_short_address(row.address),
                        single_line_ts(theme, TextRole::Meta, p.text_dim, TextAlign::Start),
                    ),
                );

                let stream = (user.stream_lookup)(row.address);
                card.stream_badge
                    .sync(ctx.window, theme, &stream, user.now_ms, tr);

                card.equity_val.set_text_content(
                    ctx.window,
                    TextContent::styled(
                        user.mask.compact_usd(row.metrics.total_equity),
                        single_line_ts(theme, TextRole::Numeric, p.text_primary, TextAlign::Start),
                    ),
                );
                let upnl_col = if row.metrics.total_upnl > 0.0 {
                    p.market_up
                } else if row.metrics.total_upnl < 0.0 {
                    p.market_down
                } else {
                    p.text_secondary
                };
                card.upnl_val.set_text_content(
                    ctx.window,
                    TextContent::styled(
                        user.mask.signed_compact_usd(row.metrics.total_upnl),
                        single_line_ts(theme, TextRole::Numeric, upnl_col, TextAlign::End),
                    ),
                );

                let meta_txt = format_smolstr!(
                    "{}: {} · {} · {} pos",
                    tr.text("widget.hyperliquid_wallet.kpi.margin_usage"),
                    format_pct(row.metrics.margin_usage_pct),
                    format_leverage(row.metrics.eff_leverage),
                    row.metrics.position_count,
                );
                card.meta_line.set_text_content(
                    ctx.window,
                    TextContent::styled(
                        meta_txt,
                        single_line_ts(theme, TextRole::Meta, p.text_muted, TextAlign::Start),
                    ),
                );
            } else {
                hide_overview_card_item(ctx.window, card);
            }
        }
    }

    fn deactivate_slot(&mut self, window: &mut Window) {
        for card in &mut self.cards {
            hide_overview_card_item(window, card);
        }
    }

    fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        let p = theme.palette;
        for card in &mut self.cards {
            let _ =
                window.set_visual_style(card.root, theme.surface_visual(SurfaceRole::SectionCard));
            window.set_state_style(
                card.root,
                NodeStateStyle::default()
                    .with_rest(StateStyleTarget::default().with_fill(p.section_card))
                    .with_hover(StateStyleTarget::default().with_fill(p.control))
                    .with_pressed(StateStyleTarget::default().with_fill(p.control_press)),
            );
            Icon::new(IconName::PinFill)
                .size(px(10.0))
                .color(p.accent)
                .update_node(window, card.pin_icon, p.accent);
            card.stream_badge.sync_theme(window, theme);
            card.name.invalidate_style();
            card.addr.invalidate_style();
            card.equity_val.invalidate_style();
            card.upnl_val.invalidate_style();
            card.meta_line.invalidate_style();
            card.last_color = None;
        }
    }
}

struct TopPositionSlot {
    root: NodeId,
    side_badge: BadgeHandle,
    coin: RetainedTextHandle,
    notional: RetainedTextHandle,
    upnl: RetainedTextHandle,
    liq_dist: RetainedTextHandle,
    bound_listing: Rc<RefCell<Option<ListingKey>>>,
    visible: bool,
}

pub struct OverviewSyncInput<'a> {
    pub is_single_wallet: bool,
    pub view_mode: OverviewViewMode,
    pub width_tier: WidthTier,
    pub privacy: bool,
    pub rows: &'a [OverviewWalletRow],
    pub stream_lookup: &'a dyn Fn(EvmAddress) -> WalletStreamStatus,
    pub single_equity_series: &'a [(i64, f64)],
    pub single_top_positions: &'a [PerpPositionRow],
    pub sort_col: u8,
    pub sort_dir: SortDirection,
    pub now_ms: i64,
    pub now_s: f64,
    pub tz: UtcOffset,
    pub lang: &'a LanguageState,
}

pub struct OverviewView {
    multi_root: NodeId,
    table_panel: NodeId,
    table: TableHandle<RowKey, OverviewTableRowSlot>,
    table_header_sep: Option<NodeId>,
    table_keys: Vec<RowKey>,
    table_row_addrs: Rc<RefCell<Vec<EvmAddress>>>,
    last_table_sort: Option<TableSortState>,
    table_slots_synced_tier: Option<WidthTier>,
    card_panel: NodeId,
    card_list: VirtualListHandle<usize, OverviewCardBandSlot>,
    card_band_keys: Vec<usize>,
    single_root: NodeId,
    single_scroll: ScrollAreaHandle,
    curve_title: RetainedTextHandle,
    curve_frame: PlotFrameHandle,
    curve_empty: NodeId,
    curve_empty_shown: Option<bool>,
    curve_y_ticks: [RetainedTextHandle; MAX_OVERVIEW_Y_TICKS],
    curve_x_ticks: [RetainedTextHandle; MAX_OVERVIEW_X_TICKS],
    curve_y_shown: [bool; MAX_OVERVIEW_Y_TICKS],
    curve_x_shown: [bool; MAX_OVERVIEW_X_TICKS],
    curve_hover_card: PersistentHoverCardHandle,
    curve_hc_date: RetainedTextHandle,
    curve_hc_val: RetainedTextHandle,
    curve_build: ChartBuildOutput,
    curve_points: Vec<(i64, f64)>,
    curve_last_hover_idx: Option<usize>,
    curve_hover_active: bool,
    top_pos_title: RetainedTextHandle,
    top_pos_empty: NodeId,
    top_pos_empty_shown: Option<bool>,
    top_pos_slots: Vec<TopPositionSlot>,
    viewport_w: f32,
    viewport_h: f32,
    grid_cols: usize,
    last_is_single: Option<bool>,
    last_view_mode: Option<OverviewViewMode>,
    last_width_tier: Option<WidthTier>,
    last_curve_sig: u64,
    last_curve_privacy: Option<bool>,
    last_curve_cw: f32,
    prev_flash_keys: Vec<Option<RowKey>>,
    vis_flash_keys: Vec<Option<RowKey>>,
    flash_actions: Vec<SlotFlashAction>,
    scratch: SceneScratch,
    actions: ActionSink,
    dispatcher: Dispatcher,
}

impl OverviewView {
    pub fn mount(
        parent: NodeId,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        actions: ActionSink,
        dispatcher: Dispatcher,
    ) -> Self {
        let theme = ctx.theme.clone();
        let (p, sp) = (theme.palette, theme.spacing);

        let multi_root = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let a_mr = Rc::clone(&actions);
        let d_mr = dispatcher.clone();
        ctx.window.on_layout_change(multi_root, move |geom, _| {
            let w = geom.world_rect.size.width.0;
            let h = geom.world_rect.size.height.0;
            if w.is_finite() && h.is_finite() && w > 1.0 && h > 1.0 {
                push_action(
                    &a_mr,
                    &d_mr,
                    ViewAction::OverviewViewportResized {
                        width: w,
                        height: h,
                    },
                );
            }
        });

        let table_panel = ctx.mount_box(
            multi_root,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let last_tp = Rc::new(Cell::new((0.0f32, 0.0f32)));
        let a_tpr = Rc::clone(&actions);
        let d_tpr = dispatcher.clone();
        ctx.window.on_layout_change(table_panel, move |geom, _| {
            let w = geom.world_rect.size.width.0;
            let h = geom.world_rect.size.height.0;
            let (pw, ph) = last_tp.get();
            if w.is_finite()
                && h.is_finite()
                && w > 1.0
                && h > 1.0
                && ((w - pw).abs() > 0.5 || (h - ph).abs() > 0.5)
            {
                last_tp.set((w, h));
                push_action(
                    &a_tpr,
                    &d_tpr,
                    ViewAction::OverviewViewportResized {
                        width: w,
                        height: h,
                    },
                );
            }
        });

        let table_row_addrs: Rc<RefCell<Vec<EvmAddress>>> = Rc::new(RefCell::new(Vec::new()));
        let a_sort = Rc::clone(&actions);
        let d_sort = dispatcher.clone();
        let addrs_click = Rc::clone(&table_row_addrs);
        let a_click = Rc::clone(&actions);
        let d_click = dispatcher.clone();
        let addrs_act = Rc::clone(&table_row_addrs);
        let a_act = Rc::clone(&actions);
        let d_act = dispatcher.clone();
        let addrs_ctx = Rc::clone(&table_row_addrs);
        let a_ctx = Rc::clone(&actions);
        let d_ctx = dispatcher.clone();
        let a_tsb = Rc::clone(&actions);
        let d_tsb = dispatcher.clone();

        let table_cfg = TableConfig::<RowKey>::new(
            lang.text("widget.hyperliquid_wallet.toolbar.view_table"),
            overview_columns(lang),
        )
        .row_height(TABLE_ROW_H_PX)
        .header_height(TABLE_HEADER_H_PX)
        .breakpoints(TableBreakpoints {
            compact_below: Some(NARROW_BREAKPOINT_PX),
            compact_row_height: Some(TABLE_NARROW_ROW_H_PX),
        })
        .overscan(2)
        .hover_overlay(HoverOverlay::SingleRow)
        .padding_x(sp.sm.0)
        .col_gap(sp.sm.0)
        .on_sort(move |col_id, _dir| {
            let col_idx = match col_id {
                "equity" => 1,
                "upnl" => 2,
                "margin_risk" => 3,
                _ => 0,
            };
            push_action(&a_sort, &d_sort, ViewAction::SetOverviewSort(col_idx));
        })
        .on_click(move |_key, row_idx, kind| {
            if matches!(kind, RowClickKind::Primary | RowClickKind::DoubleClick)
                && let Some(addr) = addrs_click.borrow().get(row_idx).copied()
            {
                push_action(&a_click, &d_click, ViewAction::InspectWallet(addr));
            }
        })
        .on_activate(move |_key, row_idx| {
            if let Some(addr) = addrs_act.borrow().get(row_idx).copied() {
                push_action(&a_act, &d_act, ViewAction::InspectWallet(addr));
            }
        })
        .on_context_menu(move |_key, row_idx, pos| {
            if let Some(address) = addrs_ctx.borrow().get(row_idx).copied() {
                push_action(
                    &a_ctx,
                    &d_ctx,
                    ViewAction::OpenSidebarWalletMenu { address, pos },
                );
            }
        })
        .on_scroll(move |off| {
            push_action(&a_tsb, &d_tsb, ViewAction::OverviewScrollTo(off));
        });

        let table = Table::<RowKey, OverviewTableRowSlot>::mount(ctx, table_panel, table_cfg);
        if let Some(hdr) = table.header_node() {
            ctx.window.set_a11y(
                hdr,
                accesskit::Role::GenericContainer,
                SmolStr::new_static("Header"),
                None,
            );
        }
        let table_header_sep = ctx.window.children(table.root()).get(1).copied();

        let card_panel = ctx.mount_box(
            multi_root,
            LayoutStyle::default()
                .display_none()
                .relative()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let last_cp = Rc::new(Cell::new((0.0f32, 0.0f32)));
        let a_cpr = Rc::clone(&actions);
        let d_cpr = dispatcher.clone();
        ctx.window.on_layout_change(card_panel, move |geom, _| {
            let w = geom.world_rect.size.width.0;
            let h = geom.world_rect.size.height.0;
            let (pw, ph) = last_cp.get();
            if w.is_finite()
                && h.is_finite()
                && w > 1.0
                && h > 1.0
                && ((w - pw).abs() > 0.5 || (h - ph).abs() > 0.5)
            {
                last_cp.set((w, h));
                push_action(
                    &a_cpr,
                    &d_cpr,
                    ViewAction::OverviewViewportResized {
                        width: w,
                        height: h,
                    },
                );
            }
        });
        let a_csb = Rc::clone(&actions);
        let d_csb = dispatcher.clone();
        let card_list_cfg = VirtualListConfig::<usize>::new(
            lang.text("widget.hyperliquid_wallet.toolbar.view_cards"),
        )
        .extent(RowExtent::Uniform(CARD_HEIGHT_PX + OVERVIEW_CARD_GAP_PX))
        .overscan(2)
        .hover_overlay(HoverOverlay::None)
        .on_scroll(move |off| {
            push_action(&a_csb, &d_csb, ViewAction::OverviewScrollTo(off));
        });
        let card_list =
            VirtualList::<usize, OverviewCardBandSlot>::mount(ctx, card_panel, card_list_cfg);

        let single_root = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .display_none()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let single_scroll = ScrollArea::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .fill()
                    .padding(LogicalEdges::all(sp.sm)),
            )
            .mount(ctx, single_root);
        let single_col = ctx.mount_box(
            single_scroll.viewport(),
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .gap(px(0.0), sp.sm),
            VisualStyle::default(),
        );

        let curve_card = ctx.mount_surface(
            single_col,
            SurfaceRole::SectionCard,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .padding(LogicalEdges::all(sp.sm))
                .gap(px(0.0), sp.xs),
        );
        let ct_ts = single_line_ts(
            &theme,
            TextRole::SectionTitle,
            p.text_primary,
            TextAlign::Start,
        );
        let ct_txt = lang.text("widget.hyperliquid_wallet.overview.compact_equity_curve");
        let ct_node = ctx.mount_text_styled(
            curve_card,
            ct_txt.clone(),
            ct_ts.clone(),
            LayoutStyle::default().width_percent(1.0),
        );
        let curve_title = RetainedTextHandle::adopt(
            ct_node,
            RetainedTextMode::FixedBox,
            TextRole::SectionTitle,
            ct_txt.clone(),
            ct_ts.clone(),
        );

        let curve_frame = PlotFrame::mount(
            ctx,
            curve_card,
            PlotFrameConfig::new(ct_txt)
                .left_axis_width(None)
                .right_axis_width(None)
                .x_axis_height(0.0)
                .enable_zoom_pan(false)
                .show_back_to_latest(false),
        );
        ctx.set_layout_style(
            curve_frame.root(),
            LayoutStyle::default()
                .column()
                .relative()
                .width_percent(1.0)
                .height(px(CURVE_HEIGHT_PX))
                .flex_shrink(0.0)
                .overflow_hidden(),
        );
        let curve_host = curve_frame.plot_host();
        let a_cr = Rc::clone(&actions);
        let d_cr = dispatcher.clone();
        let last_cw = Rc::new(Cell::new(0.0f32));
        ctx.window.on_layout_change(curve_host, move |geom, _| {
            let w = geom.world_rect.size.width.0;
            let h = geom.world_rect.size.height.0;
            if w.is_finite() && h.is_finite() && w > 1.0 && (w - last_cw.get()).abs() > 0.5 {
                last_cw.set(w);
                push_action(
                    &a_cr,
                    &d_cr,
                    ViewAction::OverviewViewportResized {
                        width: w,
                        height: h,
                    },
                );
            }
        });

        let tick_ts_y =
            single_line_ts(&theme, TextRole::NumericCompact, p.text_dim, TextAlign::End);
        let tick_ts_x = single_line_ts(
            &theme,
            TextRole::NumericCompact,
            p.text_dim,
            TextAlign::Center,
        );
        let curve_y_ticks: [RetainedTextHandle; MAX_OVERVIEW_Y_TICKS] = std::array::from_fn(|_| {
            let n = ctx.mount_text_styled(
                curve_host,
                SmolStr::new_static(""),
                tick_ts_y.clone(),
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(2.0), px(0.0))
                    .width(px(52.0)),
            );
            ctx.window.set_pointer_transparent(n, true);
            ctx.window.set_motion_scalar(n, PropertyKind::Opacity, 0.0);
            RetainedTextHandle::adopt(
                n,
                RetainedTextMode::FixedBox,
                TextRole::NumericCompact,
                SmolStr::new_static(""),
                tick_ts_y.clone(),
            )
        });
        let curve_x_ticks: [RetainedTextHandle; MAX_OVERVIEW_X_TICKS] = std::array::from_fn(|_| {
            let n = ctx.mount_text_styled(
                curve_host,
                SmolStr::new_static(""),
                tick_ts_x.clone(),
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(0.0), px(0.0))
                    .width(px(56.0)),
            );
            ctx.window.set_pointer_transparent(n, true);
            ctx.window.set_motion_scalar(n, PropertyKind::Opacity, 0.0);
            RetainedTextHandle::adopt(
                n,
                RetainedTextMode::FixedBox,
                TextRole::NumericCompact,
                SmolStr::new_static(""),
                tick_ts_x.clone(),
            )
        });

        let curve_empty = ctx.mount_text(
            curve_host,
            lang.text("widget.hyperliquid_wallet.analytics.no_data"),
            TextRole::Meta,
            p.text_muted,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(12.0), px(70.0)),
        );
        ctx.window.set_pointer_transparent(curve_empty, true);

        let a_ch = Rc::clone(&actions);
        let d_ch = dispatcher.clone();
        ctx.window
            .on_event(curve_host, EventPhase::Target, move |ev, _| {
                match ev.event {
                    RoutedEvent::PointerMove { position, .. } => {
                        let local_x = position.x.0 - ev.current_rect.origin.x.0;
                        let local_y = position.y.0 - ev.current_rect.origin.y.0;
                        push_action(
                            &a_ch,
                            &d_ch,
                            ViewAction::OverviewCurveHover {
                                local_x,
                                local_y,
                                screen_pos: position,
                            },
                        );
                    }
                    RoutedEvent::PointerLeave => {
                        push_action(&a_ch, &d_ch, ViewAction::OverviewCurveLeave);
                    }
                    _ => {}
                }
                Propagation::Continue
            });

        let hc_date_slot: Rc<RefCell<Option<RetainedTextHandle>>> = Rc::new(RefCell::new(None));
        let hc_val_slot: Rc<RefCell<Option<RetainedTextHandle>>> = Rc::new(RefCell::new(None));
        let hd_ref = Rc::clone(&hc_date_slot);
        let hv_ref = Rc::clone(&hc_val_slot);
        let curve_hover_card = HoverCard::new()
            .side(PopupSide::Top)
            .align(PopupAlign::Center)
            .width(px(164.0))
            .animate_enter(false)
            .mount_persistent(ctx, move |c, root| {
                let d_ts = single_line_ts(
                    &c.theme,
                    TextRole::Meta,
                    c.theme.palette.text_muted,
                    TextAlign::Start,
                );
                let dn = c.mount_text_styled(
                    root,
                    SmolStr::new_static(" "),
                    d_ts.clone(),
                    LayoutStyle::default().width_percent(1.0),
                );
                c.window.set_pointer_transparent(dn, true);
                let v_ts = single_line_ts(
                    &c.theme,
                    TextRole::Numeric,
                    c.theme.palette.text_primary,
                    TextAlign::Start,
                );
                let vn = c.mount_text_styled(
                    root,
                    SmolStr::new_static(" "),
                    v_ts.clone(),
                    LayoutStyle::default().width_percent(1.0),
                );
                c.window.set_pointer_transparent(vn, true);
                *hd_ref.borrow_mut() = Some(RetainedTextHandle::adopt(
                    dn,
                    RetainedTextMode::FixedBox,
                    TextRole::Meta,
                    SmolStr::new_static(" "),
                    d_ts,
                ));
                *hv_ref.borrow_mut() = Some(RetainedTextHandle::adopt(
                    vn,
                    RetainedTextMode::FixedBox,
                    TextRole::Numeric,
                    SmolStr::new_static(" "),
                    v_ts,
                ));
            });
        let curve_hc_date = hc_date_slot.borrow_mut().take().expect("curve hover date");
        let curve_hc_val = hc_val_slot.borrow_mut().take().expect("curve hover val");

        let top_pos_card = ctx.mount_surface(
            single_col,
            SurfaceRole::SectionCard,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .padding(LogicalEdges::all(sp.sm))
                .gap(px(0.0), sp.xs),
        );
        let tp_txt = lang.text("widget.hyperliquid_wallet.overview.top_positions");
        let tp_node = ctx.mount_text_styled(
            top_pos_card,
            tp_txt.clone(),
            ct_ts.clone(),
            LayoutStyle::default().width_percent(1.0),
        );
        let top_pos_title = RetainedTextHandle::adopt(
            tp_node,
            RetainedTextMode::FixedBox,
            TextRole::SectionTitle,
            tp_txt,
            ct_ts,
        );
        let top_pos_empty = ctx.mount_text(
            top_pos_card,
            lang.text("widget.hyperliquid_wallet.empty.no_positions"),
            TextRole::Meta,
            p.text_muted,
            LayoutStyle::default().padding(LogicalEdges::xy(px(0.0), sp.xs)),
        );
        let mut top_pos_slots = Vec::with_capacity(TOP_POS_POOL);
        for _ in 0..TOP_POS_POOL {
            top_pos_slots.push(mount_top_pos_slot(ctx, top_pos_card, &actions, &dispatcher));
        }

        Self {
            multi_root,
            table_panel,
            table,
            table_header_sep,
            table_keys: Vec::with_capacity(64),
            table_row_addrs,
            last_table_sort: None,
            table_slots_synced_tier: None,
            card_panel,
            card_list,
            card_band_keys: Vec::with_capacity(32),
            single_root,
            single_scroll,
            curve_title,
            curve_frame,
            curve_empty,
            curve_empty_shown: None,
            curve_y_ticks,
            curve_x_ticks,
            curve_y_shown: [false; MAX_OVERVIEW_Y_TICKS],
            curve_x_shown: [false; MAX_OVERVIEW_X_TICKS],
            curve_hover_card,
            curve_hc_date,
            curve_hc_val,
            curve_build: ChartBuildOutput::default(),
            curve_points: Vec::new(),
            curve_last_hover_idx: None,
            curve_hover_active: false,
            top_pos_title,
            top_pos_empty,
            top_pos_empty_shown: None,
            top_pos_slots,
            viewport_w: 640.0,
            viewport_h: 360.0,
            grid_cols: 2,
            last_is_single: None,
            last_view_mode: None,
            last_width_tier: None,
            last_curve_sig: 0,
            last_curve_privacy: None,
            last_curve_cw: 200.0,
            prev_flash_keys: Vec::with_capacity(32),
            vis_flash_keys: Vec::with_capacity(32),
            flash_actions: Vec::with_capacity(32),
            scratch: SceneScratch::default(),
            actions,
            dispatcher,
        }
    }

    pub fn scroll_y(&self) -> f32 {
        match self.last_view_mode {
            Some(OverviewViewMode::Cards) => self.card_list.scroll_y(),
            _ => self.table.scroll_y(),
        }
    }

    pub fn set_scroll_y(&mut self, window: &mut Window, y: f32) {
        match self.last_view_mode {
            Some(OverviewViewMode::Cards) => {
                self.card_list.set_scroll_y(window, y);
            }
            Some(OverviewViewMode::Table) => {
                self.table.set_scroll_y(window, y);
            }
            None => {
                self.table.set_scroll_y(window, y);
                self.card_list.set_scroll_y(window, y);
            }
        }
    }

    pub fn set_viewport(&mut self, width: f32, height: f32) {
        if width.is_finite() && width > 1.0 {
            self.viewport_w = width;
        }
        if height.is_finite() && height > 1.0 {
            self.viewport_h = height;
        }
    }

    pub fn first_row_stream_badge_node(&self) -> Option<NodeId> {
        if self.last_view_mode == Some(OverviewViewMode::Cards) {
            self.card_list
                .slot_for_visible(0)
                .and_then(|band| band.cards.iter().find(|c| c.visible))
                .map(|c| c.stream_badge.root())
        } else {
            self.table
                .slot_for_visible(0)
                .map(|s| s.stream_badge.root())
        }
    }

    pub fn sync(
        &mut self,
        ctx: &mut UiContext<'_>,
        flash: &mut TickFlashTracker,
        input: &OverviewSyncInput<'_>,
    ) {
        if self.last_is_single != Some(input.is_single_wallet) {
            self.last_is_single = Some(input.is_single_wallet);
            let _ = ctx.window.set_layout_style(
                self.multi_root,
                if input.is_single_wallet {
                    LayoutStyle::default().display_none()
                } else {
                    LayoutStyle::default()
                        .column()
                        .fill()
                        .min_size(px(0.0), px(0.0))
                        .overflow_hidden()
                },
            );
            let _ = ctx.window.set_layout_style(
                self.single_root,
                if input.is_single_wallet {
                    LayoutStyle::default()
                        .column()
                        .fill()
                        .min_size(px(0.0), px(0.0))
                        .overflow_hidden()
                } else {
                    LayoutStyle::default().display_none()
                },
            );
        }

        if input.is_single_wallet {
            self.sync_single_wallet(ctx, input);
            return;
        }

        if self.last_view_mode != Some(input.view_mode) {
            self.last_view_mode = Some(input.view_mode);
            let show_table = input.view_mode == OverviewViewMode::Table;
            if show_table {
                self.table.set_scroll_y(ctx.window, 0.0);
            } else {
                self.card_list.set_scroll_y(ctx.window, 0.0);
            }
            let _ = ctx.window.set_layout_style(
                self.table_panel,
                if show_table {
                    LayoutStyle::default()
                        .column()
                        .fill()
                        .min_size(px(0.0), px(0.0))
                        .overflow_hidden()
                } else {
                    LayoutStyle::default().display_none()
                },
            );
            let _ = ctx.window.set_layout_style(
                self.card_panel,
                if show_table {
                    LayoutStyle::default().display_none()
                } else {
                    LayoutStyle::default()
                        .relative()
                        .column()
                        .fill()
                        .min_size(px(0.0), px(0.0))
                        .overflow_hidden()
                },
            );
        }

        match input.view_mode {
            OverviewViewMode::Table => self.sync_comparison_table(ctx, flash, input),
            OverviewViewMode::Cards => self.sync_card_grid(ctx, input),
        }
    }

    fn sync_comparison_table(
        &mut self,
        ctx: &mut UiContext<'_>,
        flash: &mut TickFlashTracker,
        input: &OverviewSyncInput<'_>,
    ) {
        let is_narrow = input.width_tier == WidthTier::Narrow;
        if self.last_width_tier != Some(input.width_tier) {
            self.last_width_tier = Some(input.width_tier);
            if let Some(hdr) = self.table.header_node() {
                let _ = ctx.window.set_layout_style(
                    hdr,
                    if is_narrow {
                        LayoutStyle::default().display_none()
                    } else {
                        LayoutStyle::default()
                            .row()
                            .width_percent(1.0)
                            .height(px(TABLE_HEADER_H_PX))
                            .flex_shrink(0.0)
                            .overflow_hidden()
                    },
                );
            }
            if let Some(sep) = self.table_header_sep {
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

        let sort_state = overview_sort_state(input.sort_col, input.sort_dir);
        if self.last_table_sort != sort_state {
            self.last_table_sort = sort_state;
            self.table.set_sort(ctx, sort_state);
        }

        self.table_keys.clear();
        self.table_keys.extend(input.rows.iter().map(|r| r.key));
        {
            let mut addrs = self.table_row_addrs.borrow_mut();
            addrs.clear();
            addrs.extend(input.rows.iter().map(|r| r.address));
        }

        self.prev_flash_keys.clear();
        self.table.for_each_slot_mut(|slot| {
            self.prev_flash_keys.push(slot.last_key);
        });
        let prev_slot_count = self.prev_flash_keys.len();

        let mut bind_ctx = OverviewTableBindCtx {
            width_tier: input.width_tier,
            mask: PrivacyMask::new(input.privacy),
            stream_lookup: input.stream_lookup,
            now_ms: input.now_ms,
            lang: input.lang,
        };
        self.table
            .sync_rows(ctx, &self.table_keys, |idx| &input.rows[idx], &mut bind_ctx);

        self.vis_flash_keys.clear();
        self.table.for_each_slot_mut(|slot| {
            self.vis_flash_keys.push(slot.last_key);
        });
        let cur_slot_count = self.vis_flash_keys.len();
        if self.table_slots_synced_tier != Some(input.width_tier)
            || cur_slot_count != prev_slot_count
        {
            self.table_slots_synced_tier = Some(input.width_tier);
            let tier = input.width_tier;
            self.table
                .for_each_slot_mut(|slot| slot.apply_tier(ctx.window, tier));
        }
        if self.prev_flash_keys.len() < cur_slot_count {
            self.prev_flash_keys.resize(cur_slot_count, None);
        }

        let theme_arc = Arc::clone(&ctx.theme);
        let theme: &Theme = &theme_arc;
        let reduce_motion = ctx.window.reduce_motion() || theme.config.reduce_motion;
        flash.reconcile_slots(
            &self.vis_flash_keys,
            &self.prev_flash_keys,
            input.now_s,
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

    fn sync_card_grid(&mut self, ctx: &mut UiContext<'_>, input: &OverviewSyncInput<'_>) {
        let vp_rect = ctx.window.node_screen_rect(self.card_panel);
        let vp_w = if vp_rect.size.width.0 > 1.0 {
            vp_rect.size.width.0
        } else {
            self.viewport_w.max(240.0)
        };
        let inner_w = (vp_w - CARD_PAD_PX * 2.0).max(120.0);
        let (cols, card_w) = solve_grid_columns(inner_w, self.grid_cols);
        self.grid_cols = cols;

        let total_bands = input.rows.len().div_ceil(cols);
        self.card_band_keys.clear();
        self.card_band_keys.extend(0..total_bands);

        let mut bind_ctx = OverviewCardBandBindCtx {
            rows: input.rows,
            cols,
            card_w,
            mask: PrivacyMask::new(input.privacy),
            stream_lookup: input.stream_lookup,
            now_ms: input.now_ms,
            lang: input.lang,
            actions: &self.actions,
            dispatcher: &self.dispatcher,
        };
        self.card_list
            .sync_uniform(ctx, &self.card_band_keys, |idx| idx, &mut bind_ctx);

        let actions = &self.actions;
        let dispatcher = &self.dispatcher;
        let lang = input.lang;
        self.card_list.for_each_slot_mut(|band| {
            band.ensure_layout(ctx, cols, card_w, actions, dispatcher, lang);
        });
    }

    fn sync_single_wallet(&mut self, ctx: &mut UiContext<'_>, input: &OverviewSyncInput<'_>) {
        let theme_arc = Arc::clone(&ctx.theme);
        let theme: &Theme = &theme_arc;
        let p = theme.palette;
        let tr = input.lang.translate();
        let mask = PrivacyMask::new(input.privacy);

        let rect = ctx.window.node_screen_rect(self.curve_frame.plot_host());
        let cw = if rect.size.width.0 > 1.0 {
            rect.size.width.0
        } else {
            (self.viewport_w - 32.0).max(200.0)
        };
        let ch = CURVE_HEIGHT_PX;

        let mut sig = (cw.round() as u64) ^ ((input.single_equity_series.len() as u64) << 16);
        if let Some(&(ts, v)) = input.single_equity_series.last() {
            sig ^= (ts as u64).wrapping_mul(31) ^ v.to_bits();
        }
        if self.last_curve_sig != sig {
            self.last_curve_sig = sig;
            self.last_curve_privacy = Some(input.privacy);
            self.last_curve_cw = cw;
            self.curve_points.clear();
            self.curve_points
                .extend_from_slice(input.single_equity_series);
            self.curve_build = build_compact_overview_curve(
                &self.curve_points,
                cw,
                ch,
                &theme.palette,
                false,
                input.tz,
                &mut self.scratch,
            );
            self.curve_frame
                .set_base_canvas(ctx.window, self.curve_build.content.clone());
            let show_curve_empty = self.curve_points.is_empty();
            if self.curve_empty_shown != Some(show_curve_empty) {
                self.curve_empty_shown = Some(show_curve_empty);
                let _ = ctx.window.set_layout_style(
                    self.curve_empty,
                    if show_curve_empty {
                        LayoutStyle::default()
                            .absolute()
                            .inset_xy(px(12.0), px(70.0))
                    } else {
                        LayoutStyle::default().display_none()
                    },
                );
            }
            sync_axis_ticks(
                ctx.window,
                &mut self.curve_y_ticks,
                &mut self.curve_y_shown,
                &self.curve_build.axes.y_ticks,
                true,
                input.privacy,
                self.curve_build.plot,
                cw,
                ch,
            );
            sync_axis_ticks(
                ctx.window,
                &mut self.curve_x_ticks,
                &mut self.curve_x_shown,
                &self.curve_build.axes.x_ticks,
                false,
                false,
                self.curve_build.plot,
                cw,
                ch,
            );
        } else if self.last_curve_privacy != Some(input.privacy) {
            self.last_curve_privacy = Some(input.privacy);
            sync_axis_ticks(
                ctx.window,
                &mut self.curve_y_ticks,
                &mut self.curve_y_shown,
                &self.curve_build.axes.y_ticks,
                true,
                input.privacy,
                self.curve_build.plot,
                self.last_curve_cw,
                ch,
            );
        }

        let pos_count = input.single_top_positions.len().min(TOP_POS_POOL);
        let show_top_empty = pos_count == 0;
        if self.top_pos_empty_shown != Some(show_top_empty) {
            self.top_pos_empty_shown = Some(show_top_empty);
            let _ = ctx.window.set_layout_style(
                self.top_pos_empty,
                if show_top_empty {
                    LayoutStyle::default().padding(LogicalEdges::xy(px(0.0), theme.spacing.xs))
                } else {
                    LayoutStyle::default().display_none()
                },
            );
        }
        for (idx, slot) in self.top_pos_slots.iter_mut().enumerate() {
            if let Some(pos) = input.single_top_positions.get(idx) {
                if !slot.visible {
                    slot.visible = true;
                    let _ = ctx.window.set_layout_style(
                        slot.root,
                        LayoutStyle::default()
                            .row()
                            .width_percent(1.0)
                            .height(px(30.0))
                            .align_center()
                            .padding(LogicalEdges::xy(theme.spacing.xs, px(0.0)))
                            .gap(theme.spacing.sm, px(0.0)),
                    );
                }
                *slot.bound_listing.borrow_mut() = Some(pos.listing.clone());
                let (side_txt, side_tone) = match pos.side {
                    PositionSide::Long => (
                        tr.text("widget.hyperliquid_wallet.positions.long"),
                        BadgeTone::Up,
                    ),
                    PositionSide::Short => (
                        tr.text("widget.hyperliquid_wallet.positions.short"),
                        BadgeTone::Down,
                    ),
                };
                slot.side_badge
                    .set_content(ctx.window, side_txt, side_tone, theme);
                slot.coin.set_text_content(
                    ctx.window,
                    TextContent::styled(
                        pos.coin.clone(),
                        single_line_ts(
                            theme,
                            TextRole::ControlLabel,
                            p.text_primary,
                            TextAlign::Start,
                        ),
                    ),
                );
                slot.notional.set_text_content(
                    ctx.window,
                    TextContent::styled(
                        mask.compact_usd(pos.notional_usd),
                        single_line_ts(
                            theme,
                            TextRole::NumericCompact,
                            p.text_secondary,
                            TextAlign::End,
                        ),
                    ),
                );
                let up_col = if pos.upnl_usd >= 0.0 {
                    p.market_up
                } else {
                    p.market_down
                };
                slot.upnl.set_text_content(
                    ctx.window,
                    TextContent::styled(
                        format_smolstr!(
                            "{} ({})",
                            mask.signed_compact_usd(pos.upnl_usd),
                            format_signed_pct(pos.roe_pct)
                        ),
                        single_line_ts(theme, TextRole::NumericCompact, up_col, TextAlign::End),
                    ),
                );
                let liq_txt = pos
                    .liq_distance_pct
                    .map(format_pct)
                    .unwrap_or_else(|| SmolStr::new_static("—"));
                slot.liq_dist.set_text_content(
                    ctx.window,
                    TextContent::styled(
                        liq_txt,
                        single_line_ts(
                            theme,
                            TextRole::NumericCompact,
                            p.text_muted,
                            TextAlign::End,
                        ),
                    ),
                );
            } else if slot.visible {
                slot.visible = false;
                *slot.bound_listing.borrow_mut() = None;
                let _ = ctx
                    .window
                    .set_layout_style(slot.root, LayoutStyle::default().display_none());
            }
        }
    }

    pub fn sync_privacy(
        &mut self,
        window: &mut Window,
        is_single_wallet: bool,
        view_mode: OverviewViewMode,
        privacy: bool,
        rows: &[OverviewWalletRow],
        single_top_positions: &[PerpPositionRow],
    ) {
        let mask = PrivacyMask::new(privacy);
        if is_single_wallet {
            if self.last_curve_privacy != Some(privacy) {
                self.last_curve_privacy = Some(privacy);
                sync_axis_ticks(
                    window,
                    &mut self.curve_y_ticks,
                    &mut self.curve_y_shown,
                    &self.curve_build.axes.y_ticks,
                    true,
                    privacy,
                    self.curve_build.plot,
                    self.last_curve_cw,
                    CURVE_HEIGHT_PX,
                );
            }
            for (idx, slot) in self.top_pos_slots.iter_mut().enumerate() {
                if !slot.visible {
                    continue;
                }
                if let Some(pos) = single_top_positions.get(idx) {
                    let ntl = mask.compact_usd(pos.notional_usd);
                    slot.notional.set_text(window, ntl.as_str());
                    let upnl_s = format_smolstr!(
                        "{} ({})",
                        mask.signed_compact_usd(pos.upnl_usd),
                        format_signed_pct(pos.roe_pct)
                    );
                    slot.upnl.set_text(window, upnl_s.as_str());
                }
            }
        } else if view_mode == OverviewViewMode::Table {
            self.table.for_each_visible_slot_mut(|row_idx, slot| {
                if let Some(row) = rows.get(row_idx) {
                    let eq = mask.compact_usd(row.metrics.total_equity);
                    let upnl = mask.signed_compact_usd(row.metrics.total_upnl);
                    let carry = mask.signed_compact_usd(row.metrics.carry_24h_usd);
                    slot.equity.set_text(window, eq.as_str());
                    slot.upnl.set_text(window, upnl.as_str());
                    slot.carry.set_text(window, carry.as_str());
                }
            });
        } else {
            self.card_list.for_each_visible_slot_mut(|_band_idx, band| {
                for card in &mut band.cards {
                    if !card.visible {
                        continue;
                    }
                    if let Some(row) = card.last_item_idx.and_then(|i| rows.get(i)) {
                        let eq = mask.compact_usd(row.metrics.total_equity);
                        let upnl = mask.signed_compact_usd(row.metrics.total_upnl);
                        card.equity_val.set_text(window, eq.as_str());
                        card.upnl_val.set_text(window, upnl.as_str());
                    }
                }
            });
        }
    }

    pub fn handle_curve_hover(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        local_x: f32,
        screen_pos: LogicalPoint,
        privacy: bool,
        tz: UtcOffset,
    ) {
        let Some((idx, sx, sy)) = snap_hover_timestamp(
            &self.curve_points,
            self.curve_build.plot,
            self.curve_build.y_min,
            self.curve_build.y_max,
            local_x,
        ) else {
            self.handle_curve_leave(window, theme);
            return;
        };
        if self.curve_last_hover_idx != Some(idx) {
            self.curve_last_hover_idx = Some(idx);
            self.curve_hover_active = true;
            let overlay = build_hover_overlay(
                self.curve_build.plot,
                sx,
                sy,
                theme.palette.accent,
                theme.palette.text_muted.with_opacity(0.45),
            );
            self.curve_frame.set_hover_canvas(window, overlay);
            let (ts, val) = self.curve_points[idx];
            let mask = PrivacyMask::new(privacy);
            let date_s = format_date_short(ts, tz);
            let val_s = mask.compact_usd(val);
            self.curve_hc_date.set_text(window, date_s.as_str());
            self.curve_hc_val.set_text(window, val_s.as_str());
        }
        self.curve_hover_card
            .show_at_point(window, screen_pos, None, theme);
    }

    pub fn handle_curve_leave(&mut self, window: &mut Window, theme: &Theme) {
        if self.curve_hover_active {
            self.curve_hover_active = false;
            self.curve_last_hover_idx = None;
            self.curve_frame.clear_hover_canvas(window);
        }
        self.curve_hover_card.hide(window, theme);
    }

    pub fn on_theme_or_locale(&mut self, ctx: &mut UiContext<'_>, lang: &LanguageState) {
        let theme = Arc::clone(&ctx.theme);
        let p = theme.palette;
        let tr = lang.translate();

        self.table.set_columns(ctx, overview_columns(lang), 0);
        self.table.sync_theme(ctx.window, &theme);
        self.card_list.sync_theme(ctx.window, &theme);
        let eq_lbl = tr.text("widget.hyperliquid_wallet.kpi.total_equity");
        let upnl_lbl = tr.text("widget.hyperliquid_wallet.kpi.total_upnl");
        let meta_l = single_line_ts(&theme, TextRole::Meta, p.text_muted, TextAlign::Start);
        let meta_r = single_line_ts(&theme, TextRole::Meta, p.text_muted, TextAlign::End);
        self.card_list.for_each_slot_mut(|band| {
            for card in &mut band.cards {
                card.equity_lbl.set_text_content(
                    ctx.window,
                    TextContent::styled(eq_lbl.clone(), meta_l.clone()),
                );
                card.upnl_lbl.set_text_content(
                    ctx.window,
                    TextContent::styled(upnl_lbl.clone(), meta_r.clone()),
                );
            }
        });
        self.single_scroll.sync_theme(ctx.window, &theme);
        self.curve_frame.sync_theme(ctx.window, &theme);
        self.curve_hover_card.apply_theme(ctx.window, &theme);
        self.curve_title.set_text_content(
            ctx.window,
            TextContent::styled(
                tr.text("widget.hyperliquid_wallet.overview.compact_equity_curve"),
                single_line_ts(
                    &theme,
                    TextRole::SectionTitle,
                    p.text_primary,
                    TextAlign::Start,
                ),
            ),
        );
        self.top_pos_title.set_text_content(
            ctx.window,
            TextContent::styled(
                tr.text("widget.hyperliquid_wallet.overview.top_positions"),
                single_line_ts(
                    &theme,
                    TextRole::SectionTitle,
                    p.text_primary,
                    TextAlign::Start,
                ),
            ),
        );
        let _ = ctx.window.set_text(
            self.curve_empty,
            tr.text("widget.hyperliquid_wallet.analytics.no_data"),
        );
        let _ = ctx.window.set_text(
            self.top_pos_empty,
            tr.text("widget.hyperliquid_wallet.empty.no_positions"),
        );
        self.last_curve_sig = 0;
    }

    pub fn unmount(&mut self, window: &mut Window) {
        self.curve_hover_card.unmount(window);
    }
}

fn overview_columns(lang: &LanguageState) -> Vec<ColumnSpec> {
    let tr = lang.translate();
    vec![
        ColumnSpec::flex(
            "wallet",
            tr.text("widget.hyperliquid_wallet.overview.col_wallet"),
            1.0,
        )
        .sortable(true),
        ColumnSpec::fixed(
            "stream",
            tr.text("widget.hyperliquid_wallet.overview.col_stream"),
            64.0,
        ),
        ColumnSpec::fixed(
            "equity",
            tr.text("widget.hyperliquid_wallet.overview.col_equity"),
            96.0,
        )
        .align(ColumnAlign::End)
        .sortable(true),
        ColumnSpec::fixed(
            "upnl",
            tr.text("widget.hyperliquid_wallet.overview.col_upnl"),
            96.0,
        )
        .align(ColumnAlign::End)
        .sortable(true),
        ColumnSpec::fixed(
            "margin_risk",
            tr.text("widget.hyperliquid_wallet.overview.col_margin_risk"),
            88.0,
        )
        .align(ColumnAlign::End)
        .sortable(true)
        .min_table_width(NARROW_BREAKPOINT_PX),
        ColumnSpec::fixed(
            "positions",
            tr.text("widget.hyperliquid_wallet.overview.col_positions"),
            64.0,
        )
        .align(ColumnAlign::End)
        .min_table_width(NARROW_BREAKPOINT_PX),
        ColumnSpec::fixed(
            "carry",
            tr.text("widget.hyperliquid_wallet.positions.funding_carry"),
            82.0,
        )
        .align(ColumnAlign::End)
        .min_table_width(WIDE_BREAKPOINT_PX),
    ]
}

fn overview_sort_state(sort_col: u8, sort_dir: SortDirection) -> Option<TableSortState> {
    let column_id = match sort_col {
        1 => "equity",
        2 => "upnl",
        3 => "margin_risk",
        _ => return None,
    };
    let direction = match sort_dir {
        SortDirection::Asc => TableSortDirection::Asc,
        SortDirection::Desc => TableSortDirection::Desc,
    };
    Some(TableSortState {
        column_id,
        direction,
    })
}

fn mount_overview_card_item(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    card_w: f32,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
    lang: &LanguageState,
) -> OverviewCardItem {
    let theme_arc = Arc::clone(&ctx.theme);
    let theme: &Theme = &theme_arc;
    let (p, sp) = (theme.palette, theme.spacing);
    let tr = lang.translate();

    let root = ctx.mount_surface(
        parent,
        SurfaceRole::SectionCard,
        LayoutStyle::default()
            .column()
            .width(px(card_w))
            .height(px(CARD_HEIGHT_PX))
            .padding(LogicalEdges::all(sp.sm))
            .gap(px(0.0), sp.xs)
            .flex_shrink(0.0)
            .overflow_hidden(),
    );
    ctx.set_a11y(root, accesskit::Role::Button, "", None);
    ctx.set_focusable(root, FocusPolicy::None);
    ctx.set_cursor(root, Cursor::Pointer);
    ctx.set_enabled(root, true);
    ctx.window.set_state_style(
        root,
        NodeStateStyle::default()
            .with_rest(StateStyleTarget::default().with_fill(p.section_card))
            .with_hover(StateStyleTarget::default().with_fill(p.control))
            .with_pressed(StateStyleTarget::default().with_fill(p.control_press)),
    );
    ctx.window.set_pointer_transparent(root, true);
    ctx.set_a11y_hidden(root, true);
    ctx.window
        .set_motion_scalar(root, PropertyKind::Opacity, 0.0);

    let top_row = ctx.mount_box(
        root,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .justify_between()
            .gap(sp.xs, px(0.0)),
        VisualStyle::default(),
    );
    let left_id = ctx.mount_box(
        top_row,
        LayoutStyle::default()
            .row()
            .flex_grow(1.0)
            .min_width(px(0.0))
            .align_center()
            .gap(sp.xs, px(0.0)),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(left_id, true);

    let color_dot = ctx.mount_box(
        left_id,
        LayoutStyle::default()
            .size(px(6.0), px(6.0))
            .flex_shrink(0.0),
        VisualStyle::default()
            .with_background(p.follow_groups[0].dot)
            .with_radius(theme.radius.pill),
    );
    ctx.window.set_pointer_transparent(color_dot, true);

    let pin_icon = Icon::new(IconName::PinFill)
        .size(px(10.0))
        .color(p.accent)
        .mount(ctx, left_id);
    ctx.window.set_pointer_transparent(pin_icon, true);
    ctx.window
        .set_motion_scalar(pin_icon, PropertyKind::Opacity, 0.0);

    let name_ts = single_line_ts(
        theme,
        TextRole::ControlLabel,
        p.text_primary,
        TextAlign::Start,
    );
    let name_n = ctx.mount_text_styled(
        left_id,
        SmolStr::new_static(" "),
        name_ts.clone(),
        LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
    );
    ctx.window.set_pointer_transparent(name_n, true);

    let stream_badge = StreamBadge::mount(ctx, top_row);

    let addr_ts = single_line_ts(theme, TextRole::Meta, p.text_dim, TextAlign::Start);
    let addr_n = ctx.mount_text_styled(
        root,
        SmolStr::new_static(" "),
        addr_ts.clone(),
        LayoutStyle::default().width_percent(1.0),
    );
    ctx.window.set_pointer_transparent(addr_n, true);

    let kpi_row = ctx.mount_box(
        root,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .justify_between()
            .align_center()
            .gap(sp.sm, px(0.0)),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(kpi_row, true);

    let eq_col = ctx.mount_box(
        kpi_row,
        LayoutStyle::default()
            .column()
            .flex_grow(1.0)
            .min_width(px(0.0)),
        VisualStyle::default(),
    );
    let eq_lbl_txt = tr.text("widget.hyperliquid_wallet.kpi.total_equity");
    let meta_l = single_line_ts(theme, TextRole::Meta, p.text_muted, TextAlign::Start);
    let eq_lbl_n = ctx.mount_text_styled(
        eq_col,
        eq_lbl_txt.clone(),
        meta_l.clone(),
        LayoutStyle::default().width_percent(1.0),
    );
    let num_l = single_line_ts(theme, TextRole::Numeric, p.text_primary, TextAlign::Start);
    let eq_val_n = ctx.mount_text_styled(
        eq_col,
        SmolStr::new_static("$0.00"),
        num_l.clone(),
        LayoutStyle::default().width_percent(1.0),
    );

    let up_col = ctx.mount_box(
        kpi_row,
        LayoutStyle::default()
            .column()
            .flex_grow(1.0)
            .min_width(px(0.0)),
        VisualStyle::default(),
    );
    let up_lbl_txt = tr.text("widget.hyperliquid_wallet.kpi.total_upnl");
    let meta_r = single_line_ts(theme, TextRole::Meta, p.text_muted, TextAlign::End);
    let up_lbl_n = ctx.mount_text_styled(
        up_col,
        up_lbl_txt.clone(),
        meta_r.clone(),
        LayoutStyle::default().width_percent(1.0),
    );
    let num_r = single_line_ts(theme, TextRole::Numeric, p.text_secondary, TextAlign::End);
    let up_val_n = ctx.mount_text_styled(
        up_col,
        SmolStr::new_static("$0.00"),
        num_r.clone(),
        LayoutStyle::default().width_percent(1.0),
    );

    let meta_line_n = ctx.mount_text_styled(
        root,
        SmolStr::new_static(" "),
        meta_l.clone(),
        LayoutStyle::default().width_percent(1.0),
    );
    ctx.window.set_pointer_transparent(meta_line_n, true);

    let bound_addr: Rc<Cell<Option<EvmAddress>>> = Rc::new(Cell::new(None));
    let ba_ev = Rc::clone(&bound_addr);
    let a_ev = Rc::clone(actions);
    let d_ev = dispatcher.clone();
    ctx.window.on_event(root, EventPhase::Target, move |ev, _| {
        match ev.event {
            RoutedEvent::PointerDown {
                button: PointerButton::Secondary,
                position,
                ..
            } => {
                if let Some(address) = ba_ev.get() {
                    push_action(
                        &a_ev,
                        &d_ev,
                        ViewAction::OpenSidebarWalletMenu {
                            address,
                            pos: position,
                        },
                    );
                    return Propagation::Stop;
                }
            }
            RoutedEvent::Click {
                button: PointerButton::Primary,
                ..
            }
            | RoutedEvent::KeyDown {
                key: KeyCode::Enter | KeyCode::Space,
                repeat: false,
                ..
            } => {
                if let Some(addr) = ba_ev.get() {
                    push_action(&a_ev, &d_ev, ViewAction::InspectWallet(addr));
                    return Propagation::Stop;
                }
            }
            _ => {}
        }
        Propagation::Continue
    });

    OverviewCardItem {
        root,
        color_dot,
        pin_icon,
        name: RetainedTextHandle::adopt(
            name_n,
            RetainedTextMode::FixedBox,
            TextRole::ControlLabel,
            SmolStr::new_static(" "),
            name_ts,
        ),
        addr: RetainedTextHandle::adopt(
            addr_n,
            RetainedTextMode::FixedBox,
            TextRole::Meta,
            SmolStr::new_static(" "),
            addr_ts,
        ),
        stream_badge,
        equity_lbl: RetainedTextHandle::adopt(
            eq_lbl_n,
            RetainedTextMode::FixedBox,
            TextRole::Meta,
            eq_lbl_txt,
            meta_l.clone(),
        ),
        equity_val: RetainedTextHandle::adopt(
            eq_val_n,
            RetainedTextMode::FixedBox,
            TextRole::Numeric,
            SmolStr::new_static("$0.00"),
            num_l,
        ),
        upnl_lbl: RetainedTextHandle::adopt(
            up_lbl_n,
            RetainedTextMode::FixedBox,
            TextRole::Meta,
            up_lbl_txt,
            meta_r,
        ),
        upnl_val: RetainedTextHandle::adopt(
            up_val_n,
            RetainedTextMode::FixedBox,
            TextRole::Numeric,
            SmolStr::new_static("$0.00"),
            num_r,
        ),
        meta_line: RetainedTextHandle::adopt(
            meta_line_n,
            RetainedTextMode::FixedBox,
            TextRole::Meta,
            SmolStr::new_static(" "),
            meta_l,
        ),
        bound_addr,
        visible: false,
        last_pinned: false,
        last_color: None,
        last_item_idx: None,
    }
}

fn hide_overview_card_item(window: &mut Window, card: &mut OverviewCardItem) {
    if !card.visible {
        return;
    }
    card.visible = false;
    card.last_item_idx = None;
    card.bound_addr.set(None);
    window.set_motion_scalar(card.root, PropertyKind::Opacity, 0.0);
    window.set_pointer_transparent(card.root, true);
    window.set_a11y_hidden(card.root, true);
    window.set_focus_policy(card.root, FocusPolicy::None);
}

fn mount_top_pos_slot(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
) -> TopPositionSlot {
    let theme_arc = Arc::clone(&ctx.theme);
    let theme: &Theme = &theme_arc;
    let p = theme.palette;
    let root = ctx.mount_box(
        parent,
        LayoutStyle::default().display_none(),
        VisualStyle::default().with_radius(theme.radius.base),
    );
    ctx.set_a11y(root, accesskit::Role::Button, "", None);
    ctx.set_focusable(root, FocusPolicy::TabStop);
    ctx.set_cursor(root, Cursor::Pointer);
    ctx.set_enabled(root, true);
    ctx.window.set_state_style(
        root,
        NodeStateStyle::default()
            .with_rest(StateStyleTarget::default().with_fill(Color::TRANSPARENT))
            .with_hover(StateStyleTarget::default().with_fill(p.hover_veil))
            .with_pressed(StateStyleTarget::default().with_fill(p.active_veil)),
    );

    let side_badge = Badge::new("Long").tone(BadgeTone::Up).mount(ctx, root);
    let coin_ts = single_line_ts(
        theme,
        TextRole::ControlLabel,
        p.text_primary,
        TextAlign::Start,
    );
    let coin_n = ctx.mount_text_styled(
        root,
        SmolStr::new_static(" "),
        coin_ts.clone(),
        LayoutStyle::default().flex_grow(1.0).min_width(px(64.0)),
    );
    ctx.window.set_pointer_transparent(coin_n, true);
    let num_ts = single_line_ts(
        theme,
        TextRole::NumericCompact,
        p.text_secondary,
        TextAlign::End,
    );
    let ntl_n = ctx.mount_text_styled(
        root,
        SmolStr::new_static(" "),
        num_ts.clone(),
        LayoutStyle::default().width(px(80.0)).flex_shrink(0.0),
    );
    ctx.window.set_pointer_transparent(ntl_n, true);
    let up_n = ctx.mount_text_styled(
        root,
        SmolStr::new_static(" "),
        num_ts.clone(),
        LayoutStyle::default().width(px(124.0)).flex_shrink(0.0),
    );
    ctx.window.set_pointer_transparent(up_n, true);
    let liq_n = ctx.mount_text_styled(
        root,
        SmolStr::new_static(" "),
        num_ts.clone(),
        LayoutStyle::default().width(px(60.0)).flex_shrink(0.0),
    );
    ctx.window.set_pointer_transparent(liq_n, true);

    let bound_listing: Rc<RefCell<Option<ListingKey>>> = Rc::new(RefCell::new(None));
    let bl_ev = Rc::clone(&bound_listing);
    let a_ev = Rc::clone(actions);
    let d_ev = dispatcher.clone();
    ctx.window.on_event(root, EventPhase::Target, move |ev, _| {
        if matches!(
            ev.event,
            RoutedEvent::Click {
                button: PointerButton::Primary,
                ..
            } | RoutedEvent::KeyDown {
                key: KeyCode::Enter | KeyCode::Space,
                repeat: false,
                ..
            }
        ) {
            if let Some(lk) = bl_ev.borrow().clone() {
                push_action(&a_ev, &d_ev, ViewAction::OverviewTopPosClick(lk));
            }
            return Propagation::Stop;
        }
        Propagation::Continue
    });

    TopPositionSlot {
        root,
        side_badge,
        coin: RetainedTextHandle::adopt(
            coin_n,
            RetainedTextMode::FixedBox,
            TextRole::ControlLabel,
            SmolStr::new_static(" "),
            coin_ts,
        ),
        notional: RetainedTextHandle::adopt(
            ntl_n,
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            SmolStr::new_static(" "),
            num_ts.clone(),
        ),
        upnl: RetainedTextHandle::adopt(
            up_n,
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            SmolStr::new_static(" "),
            num_ts.clone(),
        ),
        liq_dist: RetainedTextHandle::adopt(
            liq_n,
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            SmolStr::new_static(" "),
            num_ts,
        ),
        bound_listing,
        visible: false,
    }
}

pub(crate) fn apply_row_flash_action(
    window: &mut Window,
    flash: &mut RowFlashHandle,
    theme: &Theme,
    action: SlotFlashAction,
) {
    match action {
        SlotFlashAction::TriggerFresh {
            direction,
            peak_opacity,
            duration_s,
        } => {
            let color = direction.color(&theme.palette);
            flash.trigger(
                window,
                Some(color),
                RowFlashSpec {
                    peak_opacity,
                    rest_opacity: 0.0,
                    duration_s,
                },
            );
        }
        SlotFlashAction::TransferRemaining {
            direction,
            from_opacity,
            remaining_s,
        } => {
            let color = direction.color(&theme.palette);
            flash.trigger(
                window,
                Some(color),
                RowFlashSpec {
                    peak_opacity: from_opacity,
                    rest_opacity: 0.0,
                    duration_s: remaining_s.max(0.01),
                },
            );
        }
        SlotFlashAction::KeepRunning => {}
        SlotFlashAction::EnsureOff => {
            if window.node_motion(flash.node()).opacity.unwrap_or(0.0) > 0.001 {
                flash.reset(window, 0.0);
            }
        }
    }
}

pub(crate) fn sync_axis_ticks<const N: usize>(
    window: &mut Window,
    slots: &mut [RetainedTextHandle; N],
    shown: &mut [bool; N],
    ticks: &[crate::scene::AxisTick],
    is_y: bool,
    mask_labels: bool,
    plot: PlotRect,
    canvas_w: f32,
    canvas_h: f32,
) {
    let x_y = (canvas_h - 14.5).max(0.0);
    let max_y_top = (x_y - 16.5).max(0.0);
    let min_x = (plot.x + 2.0).max(0.0);
    let max_x = (canvas_w - 56.0).max(min_x);

    let mut chosen_idx: [usize; N] = [usize::MAX; N];
    let mut chosen_pos: [f32; N] = [0.0; N];
    let mut chosen_n = 0usize;

    let min_sep = if is_y { 15.5 } else { 58.0 };
    let compute_pos = |coord: f32| -> f32 {
        if is_y {
            clamp_f32(coord - 6.5, 0.0, max_y_top)
        } else {
            clamp_f32(coord - 28.0, min_x, max_x)
        }
    };

    if !ticks.is_empty() && N > 0 {
        let mut try_add = |tick_i: usize| {
            if chosen_n >= N {
                return;
            }
            let pos = compute_pos(ticks[tick_i].coord);
            for prev in &chosen_pos[..chosen_n] {
                if (pos - *prev).abs() < min_sep {
                    return;
                }
            }
            chosen_idx[chosen_n] = tick_i;
            chosen_pos[chosen_n] = pos;
            chosen_n += 1;
        };

        try_add(0);
        if ticks.len() > 1 {
            try_add(ticks.len() - 1);
        }
        for tick_i in 1..ticks.len().saturating_sub(1) {
            try_add(tick_i);
        }
    }

    for slot_i in 0..N {
        if slot_i < chosen_n {
            let tick = &ticks[chosen_idx[slot_i]];
            let pos = chosen_pos[slot_i];
            let lbl = if mask_labels {
                PRIVACY_MASK
            } else {
                tick.label.as_str()
            };
            slots[slot_i].set_text(window, lbl);
            if is_y {
                window.set_motion_scalar(slots[slot_i].node(), PropertyKind::TranslateY, pos);
            } else {
                window.set_motion_scalar(slots[slot_i].node(), PropertyKind::TranslateX, pos);
                window.set_motion_scalar(slots[slot_i].node(), PropertyKind::TranslateY, x_y);
            }
            if !shown[slot_i] {
                shown[slot_i] = true;
                window.set_motion_scalar(slots[slot_i].node(), PropertyKind::Opacity, 1.0);
            }
        } else if shown[slot_i] {
            shown[slot_i] = false;
            window.set_motion_scalar(slots[slot_i].node(), PropertyKind::Opacity, 0.0);
        }
    }
}

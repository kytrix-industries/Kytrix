use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use data_core::address::EvmAddress;
use market_model::{instrument::ListingKey, market::PositionSide};
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    animation::{Easing, PropertyKind, RepeatMode, TransitionCurve},
    app::{LocalLayer, Window},
    chart::ChartContent,
    color::Color,
    controls::{
        feedback::{Badge, BadgeHandle, BadgeTone},
        navigation::{ScrollArea, ScrollAreaHandle},
        overlay::{HoverCard, PersistentHoverCardHandle},
        scrollbar::{OverlayScrollbar, OverlayScrollbarHandle},
        virtual_list::KeyedSlotPool,
    },
    event::PointerButton,
    interaction::{EventPhase, PopupAlign, PopupSide, Propagation, RoutedEvent},
    kit::{context::UiContext, icon::IconName, surface::Separator},
    math::{LogicalEdges, LogicalPoint, clamp_f32, px},
    runtime::types::Dispatcher,
    style::{Cursor, LayoutStyle, NodeStateStyle, StateStyleTarget, VisualStyle},
    text::shaper::TextAlign,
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
        actions::{ActionSink, ViewAction, bump_counter, push_action},
        badge_sync::StreamBadgeSlot,
        shell::single_line_ts,
        text_sync::{
            FixedBoxText, compute_visible_pool_count, configure_interactive, effective_row_height,
            is_activate, mount_box_plain, mount_icon_px, set_pointer_transparent,
        },
    },
    viewport::{OVERVIEW_CARD_GAP_PX, WidthTier, solve_grid_columns},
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

struct OverviewTableRowSlot {
    root: NodeId,
    flash_bar: NodeId,
    color_dot: NodeId,
    pin_icon: NodeId,
    name: FixedBoxText,
    sub_meta: FixedBoxText,
    stream_badge: StreamBadgeSlot,
    equity: FixedBoxText,
    upnl: FixedBoxText,
    margin_wrap: NodeId,
    margin_risk: FixedBoxText,
    pos_wrap: NodeId,
    positions: FixedBoxText,
    carry_wrap: NodeId,
    carry: FixedBoxText,
    bound_addr: Rc<Cell<Option<EvmAddress>>>,
    visible: bool,
    last_y: f32,
    last_tier: Option<WidthTier>,
    last_pinned: bool,
    last_color: Option<Color>,
    last_key: Option<RowKey>,
    last_row_idx: Option<usize>,
}

struct OverviewCardSlot {
    root: NodeId,
    color_dot: NodeId,
    pin_icon: NodeId,
    name: FixedBoxText,
    addr: FixedBoxText,
    stream_badge: StreamBadgeSlot,
    equity_lbl: FixedBoxText,
    equity_val: FixedBoxText,
    upnl_lbl: FixedBoxText,
    upnl_val: FixedBoxText,
    meta_line: FixedBoxText,
    bound_addr: Rc<Cell<Option<EvmAddress>>>,
    visible: bool,
    last_x: f32,
    last_y: f32,
    last_w: f32,
    last_pinned: bool,
    last_color: Option<Color>,
    last_row_idx: Option<usize>,
}

struct TopPositionSlot {
    root: NodeId,
    side_badge: BadgeHandle,
    coin: FixedBoxText,
    notional: FixedBoxText,
    upnl: FixedBoxText,
    liq_dist: FixedBoxText,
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
    table_header: NodeId,
    hdr_labels: [FixedBoxText; 7],
    table_viewport: NodeId,
    table_slots: Vec<OverviewTableRowSlot>,
    table_pool: KeyedSlotPool<RowKey>,
    table_scrollbar: OverlayScrollbarHandle,
    card_panel: NodeId,
    card_slots: Vec<OverviewCardSlot>,
    card_pool: KeyedSlotPool<RowKey>,
    card_scrollbar: OverlayScrollbarHandle,
    single_root: NodeId,
    single_scroll: ScrollAreaHandle,
    curve_title: FixedBoxText,
    curve_host: NodeId,
    curve_base: NodeId,
    curve_hover: NodeId,
    curve_empty: NodeId,
    curve_empty_shown: Option<bool>,
    curve_y_ticks: [FixedBoxText; MAX_OVERVIEW_Y_TICKS],
    curve_x_ticks: [FixedBoxText; MAX_OVERVIEW_X_TICKS],
    curve_y_shown: [bool; MAX_OVERVIEW_Y_TICKS],
    curve_x_shown: [bool; MAX_OVERVIEW_X_TICKS],
    curve_hover_card: PersistentHoverCardHandle,
    curve_hc_date: FixedBoxText,
    curve_hc_val: FixedBoxText,
    curve_build: ChartBuildOutput,
    curve_points: Vec<(i64, f64)>,
    curve_last_hover_idx: Option<usize>,
    curve_hover_active: bool,
    top_pos_title: FixedBoxText,
    top_pos_empty: NodeId,
    top_pos_empty_shown: Option<bool>,
    top_pos_slots: Vec<TopPositionSlot>,
    scroll_y: f32,
    viewport_w: f32,
    viewport_h: f32,
    content_h: f32,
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

        let multi_root = mount_box_plain(
            ctx,
            parent,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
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

        let table_panel = mount_box_plain(
            ctx,
            multi_root,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
        );
        let table_header = mount_box_plain(
            ctx,
            table_panel,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(TABLE_HEADER_H_PX))
                .align_center()
                .padding(LogicalEdges::xy(sp.sm, px(0.0)))
                .gap(sp.sm, px(0.0))
                .flex_shrink(0.0)
                .overflow_hidden(),
        );
        let hdr_ts_l = single_line_ts(&theme, TextRole::Meta, p.text_muted, TextAlign::Start);
        let hdr_ts_r = single_line_ts(&theme, TextRole::Meta, p.text_muted, TextAlign::End);
        let hdr_defs = [
            (
                "widget.hyperliquid_wallet.overview.col_wallet",
                LayoutStyle::default().flex_grow(1.0).min_width(px(120.0)),
                &hdr_ts_l,
                Some(0u8),
            ),
            (
                "widget.hyperliquid_wallet.overview.col_stream",
                LayoutStyle::default().width(px(64.0)).flex_shrink(0.0),
                &hdr_ts_l,
                None,
            ),
            (
                "widget.hyperliquid_wallet.overview.col_equity",
                LayoutStyle::default().width(px(96.0)).flex_shrink(0.0),
                &hdr_ts_r,
                Some(1u8),
            ),
            (
                "widget.hyperliquid_wallet.overview.col_upnl",
                LayoutStyle::default().width(px(96.0)).flex_shrink(0.0),
                &hdr_ts_r,
                Some(2u8),
            ),
            (
                "widget.hyperliquid_wallet.overview.col_margin_risk",
                LayoutStyle::default().width(px(88.0)).flex_shrink(0.0),
                &hdr_ts_r,
                Some(3u8),
            ),
            (
                "widget.hyperliquid_wallet.overview.col_positions",
                LayoutStyle::default().width(px(64.0)).flex_shrink(0.0),
                &hdr_ts_r,
                None,
            ),
            (
                "widget.hyperliquid_wallet.positions.funding_carry",
                LayoutStyle::default().width(px(82.0)).flex_shrink(0.0),
                &hdr_ts_r,
                None,
            ),
        ];
        let hdr_labels: [FixedBoxText; 7] = std::array::from_fn(|idx| {
            let (key, lay, ts, sort_opt) = &hdr_defs[idx];
            let txt = lang.text(key);
            let cell = mount_box_plain(ctx, table_header, lay.clone().row().align_center());
            if let Some(col_idx) = *sort_opt {
                ctx.set_cursor(cell, Cursor::Pointer);
                let a = Rc::clone(&actions);
                let d = dispatcher.clone();
                ctx.window.on_event(cell, EventPhase::Target, move |ev, _| {
                    if is_activate(&ev.event) {
                        push_action(&a, &d, ViewAction::SetOverviewSort(col_idx));
                        return Propagation::Stop;
                    }
                    Propagation::Continue
                });
            }
            let tn = ctx.mount_text_styled(
                cell,
                txt.clone(),
                (*ts).clone(),
                LayoutStyle::default().width_percent(1.0),
            );
            set_pointer_transparent(ctx, tn);
            FixedBoxText::new(tn, txt, ts)
        });
        Separator::horizontal().mount(ctx, table_panel);

        let table_viewport = mount_box_plain(
            ctx,
            table_panel,
            LayoutStyle::default()
                .relative()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
        );
        for phase in [EventPhase::Target, EventPhase::Bubble] {
            let a_tw = Rc::clone(&actions);
            let d_tw = dispatcher.clone();
            ctx.window.on_event(table_viewport, phase, move |ev, _| {
                if let RoutedEvent::Scroll { delta_y, .. } = ev.event
                    && delta_y.is_finite()
                    && delta_y != 0.0
                {
                    push_action(&a_tw, &d_tw, ViewAction::OverviewScrollDelta(delta_y));
                    return Propagation::Stop;
                }
                Propagation::Continue
            });
        }
        let a_tsb = Rc::clone(&actions);
        let d_tsb = dispatcher.clone();
        let table_scrollbar = OverlayScrollbar::vertical().mount(ctx, table_viewport, move |off| {
            push_action(&a_tsb, &d_tsb, ViewAction::OverviewScrollTo(off));
        });

        let mut table_slots = Vec::with_capacity(18);
        for _ in 0..18 {
            table_slots.push(mount_overview_table_row(
                ctx,
                table_viewport,
                &actions,
                &dispatcher,
            ));
        }

        let card_panel = mount_box_plain(
            ctx,
            multi_root,
            LayoutStyle::default()
                .display_none()
                .relative()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
        );
        for phase in [EventPhase::Target, EventPhase::Bubble] {
            let a_cw = Rc::clone(&actions);
            let d_cw = dispatcher.clone();
            ctx.window.on_event(card_panel, phase, move |ev, _| {
                if let RoutedEvent::Scroll { delta_y, .. } = ev.event
                    && delta_y.is_finite()
                    && delta_y != 0.0
                {
                    push_action(&a_cw, &d_cw, ViewAction::OverviewScrollDelta(delta_y));
                    return Propagation::Stop;
                }
                Propagation::Continue
            });
        }
        let a_csb = Rc::clone(&actions);
        let d_csb = dispatcher.clone();
        let card_scrollbar = OverlayScrollbar::vertical().mount(ctx, card_panel, move |off| {
            push_action(&a_csb, &d_csb, ViewAction::OverviewScrollTo(off));
        });

        let mut card_slots = Vec::with_capacity(18);
        for _ in 0..18 {
            card_slots.push(mount_overview_card(ctx, card_panel, &actions, &dispatcher));
        }

        let single_root = mount_box_plain(
            ctx,
            parent,
            LayoutStyle::default()
                .display_none()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
        );
        let single_scroll = ScrollArea::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .fill()
                    .padding(LogicalEdges::all(sp.sm)),
            )
            .mount(ctx, single_root);
        let single_col = mount_box_plain(
            ctx,
            single_scroll.viewport(),
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .gap(px(0.0), sp.sm),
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
        let curve_title = FixedBoxText::new(ct_node, ct_txt, &ct_ts);

        let curve_host = mount_box_plain(
            ctx,
            curve_card,
            LayoutStyle::default()
                .relative()
                .width_percent(1.0)
                .height(px(CURVE_HEIGHT_PX))
                .overflow_hidden(),
        );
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
        let curve_base = ctx.mount_chart(
            curve_host,
            ChartContent::new(),
            LayoutStyle::default().absolute().inset_all(px(0.0)).fill(),
        );
        ctx.set_local_layer(curve_base, LocalLayer::Base);
        set_pointer_transparent(ctx, curve_base);

        let curve_hover = ctx.mount_chart(
            curve_host,
            ChartContent::new(),
            LayoutStyle::default().absolute().inset_all(px(0.0)).fill(),
        );
        ctx.set_local_layer(curve_hover, LocalLayer::Overlay);
        set_pointer_transparent(ctx, curve_hover);

        let tick_ts_y =
            single_line_ts(&theme, TextRole::NumericCompact, p.text_dim, TextAlign::End);
        let tick_ts_x = single_line_ts(
            &theme,
            TextRole::NumericCompact,
            p.text_dim,
            TextAlign::Center,
        );
        let curve_y_ticks: [FixedBoxText; MAX_OVERVIEW_Y_TICKS] = std::array::from_fn(|_| {
            let n = ctx.mount_text_styled(
                curve_host,
                SmolStr::new_static(""),
                tick_ts_y.clone(),
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(2.0), px(0.0))
                    .width(px(52.0)),
            );
            set_pointer_transparent(ctx, n);
            ctx.window.set_motion_scalar(n, PropertyKind::Opacity, 0.0);
            FixedBoxText::new(n, SmolStr::new_static(""), &tick_ts_y)
        });
        let curve_x_ticks: [FixedBoxText; MAX_OVERVIEW_X_TICKS] = std::array::from_fn(|_| {
            let n = ctx.mount_text_styled(
                curve_host,
                SmolStr::new_static(""),
                tick_ts_x.clone(),
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(0.0), px(0.0))
                    .width(px(56.0)),
            );
            set_pointer_transparent(ctx, n);
            ctx.window.set_motion_scalar(n, PropertyKind::Opacity, 0.0);
            FixedBoxText::new(n, SmolStr::new_static(""), &tick_ts_x)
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
        set_pointer_transparent(ctx, curve_empty);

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

        let hc_date_slot: Rc<RefCell<Option<FixedBoxText>>> = Rc::new(RefCell::new(None));
        let hc_val_slot: Rc<RefCell<Option<FixedBoxText>>> = Rc::new(RefCell::new(None));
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
                    SmolStr::new_static(""),
                    d_ts.clone(),
                    LayoutStyle::default().width_percent(1.0),
                );
                set_pointer_transparent(c, dn);
                let v_ts = single_line_ts(
                    &c.theme,
                    TextRole::Numeric,
                    c.theme.palette.text_primary,
                    TextAlign::Start,
                );
                let vn = c.mount_text_styled(
                    root,
                    SmolStr::new_static(""),
                    v_ts.clone(),
                    LayoutStyle::default().width_percent(1.0),
                );
                set_pointer_transparent(c, vn);
                *hd_ref.borrow_mut() = Some(FixedBoxText::new(dn, SmolStr::new_static(""), &d_ts));
                *hv_ref.borrow_mut() = Some(FixedBoxText::new(vn, SmolStr::new_static(""), &v_ts));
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
        let top_pos_title = FixedBoxText::new(tp_node, tp_txt, &ct_ts);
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
            table_header,
            hdr_labels,
            table_viewport,
            table_slots,
            table_pool: KeyedSlotPool::with_capacity(18),
            table_scrollbar,
            card_panel,
            card_slots,
            card_pool: KeyedSlotPool::with_capacity(18),
            card_scrollbar,
            single_root,
            single_scroll,
            curve_title,
            curve_host,
            curve_base,
            curve_hover,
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
            scroll_y: 0.0,
            viewport_w: 640.0,
            viewport_h: 360.0,
            content_h: 0.0,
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

    pub const fn scroll_y(&self) -> f32 {
        self.scroll_y
    }

    pub fn set_scroll_y(&mut self, y: f32) {
        let max_scroll = (self.content_h - self.viewport_h).max(0.0);
        self.scroll_y = clamp_f32(y, 0.0, max_scroll);
    }

    pub fn scroll_by(&mut self, delta: f32) {
        if delta.is_finite() {
            self.set_scroll_y(self.scroll_y + delta);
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
        self.table_slots
            .iter()
            .find(|s| s.visible)
            .map(|s| s.stream_badge.root())
            .or_else(|| {
                self.card_slots
                    .iter()
                    .find(|s| s.visible)
                    .map(|s| s.stream_badge.root())
            })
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
            self.scroll_y = 0.0;
            let show_table = input.view_mode == OverviewViewMode::Table;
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
        let is_wide = input.width_tier == WidthTier::Wide;
        if self.last_width_tier != Some(input.width_tier) {
            self.last_width_tier = Some(input.width_tier);
            let sp = ctx.theme.spacing;
            let _ = ctx.window.set_layout_style(
                self.table_header,
                if is_narrow {
                    LayoutStyle::default().display_none()
                } else {
                    LayoutStyle::default()
                        .row()
                        .width_percent(1.0)
                        .height(px(TABLE_HEADER_H_PX))
                        .align_center()
                        .padding(LogicalEdges::xy(sp.sm, px(0.0)))
                        .gap(sp.sm, px(0.0))
                        .flex_shrink(0.0)
                        .overflow_hidden()
                },
            );
        }

        let dpr = ctx.window.scale().value();
        let raw_row_h = if is_narrow {
            TABLE_NARROW_ROW_H_PX
        } else {
            TABLE_ROW_H_PX
        };
        let row_h = effective_row_height(raw_row_h, dpr);
        let vp_rect = ctx.window.node_screen_rect(self.table_viewport);
        let vp_h = if vp_rect.size.height.0 > 1.0 {
            vp_rect.size.height.0
        } else {
            (self.viewport_h - TABLE_HEADER_H_PX - 1.0).max(120.0)
        };
        self.content_h = (input.rows.len() as f32) * row_h;
        let max_scroll = (self.content_h - vp_h).max(0.0);
        self.scroll_y = clamp_f32(self.scroll_y, 0.0, max_scroll);
        self.table_scrollbar
            .sync(ctx.window, vp_h, self.content_h, self.scroll_y);

        let needed = compute_visible_pool_count(vp_h, row_h, 2, 18);
        if self.table_slots.len() < needed {
            bump_counter(|c| c.overview_table_rebuilds += 1);
            while self.table_slots.len() < needed {
                self.table_slots.push(mount_overview_table_row(
                    ctx,
                    self.table_viewport,
                    &self.actions,
                    &self.dispatcher,
                ));
            }
            self.table_pool.ensure_capacity(self.table_slots.len());
        }

        let first = ((self.scroll_y / row_h).floor().max(0.0) as usize)
            .min(input.rows.len().saturating_sub(1));
        let vis_count = ((vp_h / row_h).ceil() as usize + 2).min(self.table_slots.len());
        let end = (first + vis_count).min(input.rows.len());

        self.prev_flash_keys.clear();
        for slot in &self.table_slots {
            self.prev_flash_keys.push(slot.last_key);
        }

        if input.rows.is_empty() {
            self.table_pool.clear();
        } else {
            self.table_pool
                .reconcile(input.rows[first..end].iter().map(|r| r.key));
        }

        for &vac in self.table_pool.vacated() {
            hide_overview_table_slot(ctx.window, &mut self.table_slots[vac]);
        }

        let theme_arc = std::sync::Arc::clone(&ctx.theme);
        let theme: &Theme = &theme_arc;
        let p = theme.palette;
        let mask = PrivacyMask::new(input.privacy);
        let tr = input.lang.translate();

        for binding in self.table_pool.bindings() {
            let row = &input.rows[first + binding.visible_index];
            let slot = &mut self.table_slots[binding.slot];
            let y = ((first + binding.visible_index) as f32) * row_h - self.scroll_y;
            if !slot.visible || (slot.last_y - y).abs() > 0.05 {
                ctx.window
                    .set_motion_scalar(slot.root, PropertyKind::TranslateY, y);
                slot.last_y = y;
            }
            if !slot.visible {
                ctx.window
                    .set_motion_scalar(slot.root, PropertyKind::Opacity, 1.0);
                ctx.window.set_pointer_transparent(slot.root, false);
                ctx.window.set_a11y_hidden(slot.root, false);
                ctx.window.set_focus_policy(slot.root, FocusPolicy::TabStop);
                slot.visible = true;
            }
            if slot.last_tier != Some(input.width_tier) {
                slot.last_tier = Some(input.width_tier);
                let _ = ctx.window.set_layout_style(
                    slot.margin_wrap,
                    if is_narrow {
                        LayoutStyle::default().display_none()
                    } else {
                        LayoutStyle::default().width(px(88.0)).flex_shrink(0.0)
                    },
                );
                let _ = ctx.window.set_layout_style(
                    slot.pos_wrap,
                    if is_narrow {
                        LayoutStyle::default().display_none()
                    } else {
                        LayoutStyle::default().width(px(64.0)).flex_shrink(0.0)
                    },
                );
                let _ = ctx.window.set_layout_style(
                    slot.carry_wrap,
                    if is_wide {
                        LayoutStyle::default().width(px(82.0)).flex_shrink(0.0)
                    } else {
                        LayoutStyle::default().display_none()
                    },
                );
            }

            slot.bound_addr.set(Some(row.address));
            slot.last_key = Some(row.key);
            slot.last_row_idx = Some(first + binding.visible_index);

            let dot_col = p.follow_groups[(row.color_slot as usize) % p.follow_groups.len()].dot;
            if slot.last_color != Some(dot_col) {
                slot.last_color = Some(dot_col);
                let _ = ctx.window.set_visual_style(
                    slot.color_dot,
                    VisualStyle::default()
                        .with_background(dot_col)
                        .with_radius(theme.radius.pill),
                );
            }
            if slot.last_pinned != row.pinned {
                slot.last_pinned = row.pinned;
                ctx.window.set_motion_scalar(
                    slot.pin_icon,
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
            slot.name
                .sync_styled(ctx.window, row.display_name.clone(), name_ts);
            let sub_txt = format_short_address(row.address);
            let sub_ts = single_line_ts(theme, TextRole::Meta, p.text_dim, TextAlign::Start);
            slot.sub_meta.sync_styled(ctx.window, sub_txt, sub_ts);

            let stream = (input.stream_lookup)(row.address);
            slot.stream_badge
                .sync(ctx.window, theme, &stream, input.now_ms, tr);

            let num_ts =
                |col: Color| single_line_ts(theme, TextRole::NumericCompact, col, TextAlign::End);
            slot.equity.sync_styled(
                ctx.window,
                mask.compact_usd(row.metrics.total_equity),
                num_ts(p.text_primary),
            );
            let upnl_col = if row.metrics.total_upnl > 0.0 {
                p.market_up
            } else if row.metrics.total_upnl < 0.0 {
                p.market_down
            } else {
                p.text_secondary
            };
            slot.upnl.sync_styled(
                ctx.window,
                mask.signed_compact_usd(row.metrics.total_upnl),
                num_ts(upnl_col),
            );
            let risk_col = if row.metrics.margin_usage_pct >= 80.0 {
                p.danger
            } else if row.metrics.margin_usage_pct >= 60.0 {
                p.warning
            } else {
                p.text_secondary
            };
            slot.margin_risk.sync_styled(
                ctx.window,
                format_pct(row.metrics.margin_usage_pct),
                num_ts(risk_col),
            );
            slot.positions.sync_styled(
                ctx.window,
                format_smolstr!("{}", row.metrics.position_count),
                num_ts(p.text_secondary),
            );
            let carry_col = if row.metrics.carry_24h_usd > 0.0 {
                p.market_up
            } else if row.metrics.carry_24h_usd < 0.0 {
                p.market_down
            } else {
                p.text_muted
            };
            slot.carry.sync_styled(
                ctx.window,
                mask.signed_compact_usd(row.metrics.carry_24h_usd),
                num_ts(carry_col),
            );
        }

        self.vis_flash_keys.clear();
        for slot in &self.table_slots {
            self.vis_flash_keys.push(slot.last_key);
        }
        let reduce_motion = ctx.window.reduce_motion() || theme.config.reduce_motion;
        flash.reconcile_slots(
            &self.vis_flash_keys,
            &self.prev_flash_keys,
            input.now_s,
            reduce_motion,
            &mut self.flash_actions,
        );
        for (slot, &action) in self.table_slots.iter().zip(self.flash_actions.iter()) {
            apply_flash_action(ctx.window, slot.flash_bar, theme, action);
        }
    }

    fn sync_card_grid(&mut self, ctx: &mut UiContext<'_>, input: &OverviewSyncInput<'_>) {
        let vp_rect = ctx.window.node_screen_rect(self.card_panel);
        let vp_w = if vp_rect.size.width.0 > 1.0 {
            vp_rect.size.width.0
        } else {
            self.viewport_w.max(240.0)
        };
        let vp_h = if vp_rect.size.height.0 > 1.0 {
            vp_rect.size.height.0
        } else {
            self.viewport_h.max(160.0)
        };
        let inner_w = (vp_w - CARD_PAD_PX * 2.0).max(120.0);
        let (cols, card_w) = solve_grid_columns(inner_w, self.grid_cols);
        self.grid_cols = cols;

        let stride_y = CARD_HEIGHT_PX + OVERVIEW_CARD_GAP_PX;
        let total_rows = input.rows.len().div_ceil(cols);
        self.content_h = if total_rows == 0 {
            0.0
        } else {
            CARD_PAD_PX * 2.0 + (total_rows as f32) * stride_y - OVERVIEW_CARD_GAP_PX
        };
        let max_scroll = (self.content_h - vp_h).max(0.0);
        self.scroll_y = clamp_f32(self.scroll_y, 0.0, max_scroll);
        self.card_scrollbar
            .sync(ctx.window, vp_h, self.content_h, self.scroll_y);

        let vis_rows = ((vp_h / stride_y).ceil() as usize + 2).max(2);
        let needed = (vis_rows * cols).clamp(6, 48);
        if self.card_slots.len() < needed {
            bump_counter(|c| c.overview_card_rebuilds += 1);
            while self.card_slots.len() < needed {
                self.card_slots.push(mount_overview_card(
                    ctx,
                    self.card_panel,
                    &self.actions,
                    &self.dispatcher,
                ));
            }
            self.card_pool.ensure_capacity(self.card_slots.len());
        }

        let first_row = ((self.scroll_y / stride_y).floor().max(0.0) as usize)
            .min(total_rows.saturating_sub(1));
        let first_idx = (first_row * cols).min(input.rows.len());
        let end_idx = (first_idx + self.card_slots.len()).min(input.rows.len());

        if input.rows.is_empty() {
            self.card_pool.clear();
        } else {
            self.card_pool
                .reconcile(input.rows[first_idx..end_idx].iter().map(|r| r.key));
        }

        for &vac in self.card_pool.vacated() {
            hide_overview_card_slot(ctx.window, &mut self.card_slots[vac]);
        }

        let theme_arc = std::sync::Arc::clone(&ctx.theme);
        let theme: &Theme = &theme_arc;
        let p = theme.palette;
        let sp = theme.spacing;
        let mask = PrivacyMask::new(input.privacy);
        let tr = input.lang.translate();

        for binding in self.card_pool.bindings() {
            let item_idx = first_idx + binding.visible_index;
            let row = &input.rows[item_idx];
            let slot = &mut self.card_slots[binding.slot];
            let grid_r = item_idx / cols;
            let grid_c = item_idx % cols;
            let x = CARD_PAD_PX + (grid_c as f32) * (card_w + OVERVIEW_CARD_GAP_PX);
            let y = CARD_PAD_PX + (grid_r as f32) * stride_y - self.scroll_y;

            if (slot.last_w - card_w).abs() > 0.5 {
                slot.last_w = card_w;
                let _ = ctx.window.set_layout_style(
                    slot.root,
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(0.0), px(0.0))
                        .column()
                        .width(px(card_w))
                        .height(px(CARD_HEIGHT_PX))
                        .padding(LogicalEdges::all(sp.sm))
                        .gap(px(0.0), sp.xs)
                        .overflow_hidden(),
                );
            }
            if !slot.visible || (slot.last_x - x).abs() > 0.05 {
                ctx.window
                    .set_motion_scalar(slot.root, PropertyKind::TranslateX, x);
                slot.last_x = x;
            }
            if !slot.visible || (slot.last_y - y).abs() > 0.05 {
                ctx.window
                    .set_motion_scalar(slot.root, PropertyKind::TranslateY, y);
                slot.last_y = y;
            }
            if !slot.visible {
                ctx.window
                    .set_motion_scalar(slot.root, PropertyKind::Opacity, 1.0);
                ctx.window.set_pointer_transparent(slot.root, false);
                ctx.window.set_a11y_hidden(slot.root, false);
                ctx.window.set_focus_policy(slot.root, FocusPolicy::TabStop);
                slot.visible = true;
            }

            slot.bound_addr.set(Some(row.address));
            slot.last_row_idx = Some(item_idx);
            let dot_col = p.follow_groups[(row.color_slot as usize) % p.follow_groups.len()].dot;
            if slot.last_color != Some(dot_col) {
                slot.last_color = Some(dot_col);
                let _ = ctx.window.set_visual_style(
                    slot.color_dot,
                    VisualStyle::default()
                        .with_background(dot_col)
                        .with_radius(theme.radius.pill),
                );
            }
            if slot.last_pinned != row.pinned {
                slot.last_pinned = row.pinned;
                ctx.window.set_motion_scalar(
                    slot.pin_icon,
                    PropertyKind::Opacity,
                    if row.pinned { 1.0 } else { 0.0 },
                );
            }

            slot.name.sync_styled(
                ctx.window,
                row.display_name.clone(),
                single_line_ts(
                    theme,
                    TextRole::ControlLabel,
                    p.text_primary,
                    TextAlign::Start,
                ),
            );
            slot.addr.sync_styled(
                ctx.window,
                format_short_address(row.address),
                single_line_ts(theme, TextRole::Meta, p.text_dim, TextAlign::Start),
            );

            let stream = (input.stream_lookup)(row.address);
            slot.stream_badge
                .sync(ctx.window, theme, &stream, input.now_ms, tr);

            slot.equity_val.sync_styled(
                ctx.window,
                mask.compact_usd(row.metrics.total_equity),
                single_line_ts(theme, TextRole::Numeric, p.text_primary, TextAlign::Start),
            );
            let upnl_col = if row.metrics.total_upnl > 0.0 {
                p.market_up
            } else if row.metrics.total_upnl < 0.0 {
                p.market_down
            } else {
                p.text_secondary
            };
            slot.upnl_val.sync_styled(
                ctx.window,
                mask.signed_compact_usd(row.metrics.total_upnl),
                single_line_ts(theme, TextRole::Numeric, upnl_col, TextAlign::End),
            );

            let meta_txt = format_smolstr!(
                "{}: {} · {} · {} pos",
                tr.text("widget.hyperliquid_wallet.kpi.margin_usage"),
                format_pct(row.metrics.margin_usage_pct),
                format_leverage(row.metrics.eff_leverage),
                row.metrics.position_count,
            );
            slot.meta_line.sync_styled(
                ctx.window,
                meta_txt,
                single_line_ts(theme, TextRole::Meta, p.text_muted, TextAlign::Start),
            );
        }
    }

    fn sync_single_wallet(&mut self, ctx: &mut UiContext<'_>, input: &OverviewSyncInput<'_>) {
        let theme_arc = std::sync::Arc::clone(&ctx.theme);
        let theme: &Theme = &theme_arc;
        let p = theme.palette;
        let tr = input.lang.translate();
        let mask = PrivacyMask::new(input.privacy);

        let rect = ctx.window.node_screen_rect(self.curve_host);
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
            ctx.window
                .set_chart(self.curve_base, self.curve_build.content.clone());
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
                slot.coin.sync_styled(
                    ctx.window,
                    pos.coin.clone(),
                    single_line_ts(
                        theme,
                        TextRole::ControlLabel,
                        p.text_primary,
                        TextAlign::Start,
                    ),
                );
                slot.notional.sync_styled(
                    ctx.window,
                    mask.compact_usd(pos.notional_usd),
                    single_line_ts(
                        theme,
                        TextRole::NumericCompact,
                        p.text_secondary,
                        TextAlign::End,
                    ),
                );
                let up_col = if pos.upnl_usd >= 0.0 {
                    p.market_up
                } else {
                    p.market_down
                };
                slot.upnl.sync_styled(
                    ctx.window,
                    format_smolstr!(
                        "{} ({})",
                        mask.signed_compact_usd(pos.upnl_usd),
                        format_signed_pct(pos.roe_pct)
                    ),
                    single_line_ts(theme, TextRole::NumericCompact, up_col, TextAlign::End),
                );
                let liq_txt = pos
                    .liq_distance_pct
                    .map(format_pct)
                    .unwrap_or_else(|| SmolStr::new_static("—"));
                slot.liq_dist.sync_styled(
                    ctx.window,
                    liq_txt,
                    single_line_ts(
                        theme,
                        TextRole::NumericCompact,
                        p.text_muted,
                        TextAlign::End,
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
                    slot.notional
                        .sync_text(window, mask.compact_usd(pos.notional_usd));
                    slot.upnl.sync_text(
                        window,
                        format_smolstr!(
                            "{} ({})",
                            mask.signed_compact_usd(pos.upnl_usd),
                            format_signed_pct(pos.roe_pct)
                        ),
                    );
                }
            }
        } else if view_mode == OverviewViewMode::Table {
            for slot in &mut self.table_slots {
                if !slot.visible {
                    continue;
                }
                if let Some(row) = slot.last_row_idx.and_then(|i| rows.get(i)) {
                    slot.equity
                        .sync_text(window, mask.compact_usd(row.metrics.total_equity));
                    slot.upnl
                        .sync_text(window, mask.signed_compact_usd(row.metrics.total_upnl));
                    slot.carry
                        .sync_text(window, mask.signed_compact_usd(row.metrics.carry_24h_usd));
                }
            }
        } else {
            for slot in &mut self.card_slots {
                if !slot.visible {
                    continue;
                }
                if let Some(row) = slot.last_row_idx.and_then(|i| rows.get(i)) {
                    slot.equity_val
                        .sync_text(window, mask.compact_usd(row.metrics.total_equity));
                    slot.upnl_val
                        .sync_text(window, mask.signed_compact_usd(row.metrics.total_upnl));
                }
            }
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
            window.set_chart(self.curve_hover, overlay);
            let (ts, val) = self.curve_points[idx];
            let mask = PrivacyMask::new(privacy);
            self.curve_hc_date
                .sync_text(window, format_date_short(ts, tz));
            self.curve_hc_val.sync_text(window, mask.compact_usd(val));
        }
        self.curve_hover_card
            .show_at_point(window, screen_pos, None, theme);
    }

    pub fn handle_curve_leave(&mut self, window: &mut Window, theme: &Theme) {
        if self.curve_hover_active {
            self.curve_hover_active = false;
            self.curve_last_hover_idx = None;
            window.set_chart(self.curve_hover, ChartContent::new());
        }
        self.curve_hover_card.hide(window, theme);
    }

    pub fn on_theme_or_locale(&mut self, window: &mut Window, theme: &Theme, lang: &LanguageState) {
        let p = theme.palette;
        let tr = lang.translate();
        let hdr_keys = [
            "widget.hyperliquid_wallet.overview.col_wallet",
            "widget.hyperliquid_wallet.overview.col_stream",
            "widget.hyperliquid_wallet.overview.col_equity",
            "widget.hyperliquid_wallet.overview.col_upnl",
            "widget.hyperliquid_wallet.overview.col_margin_risk",
            "widget.hyperliquid_wallet.overview.col_positions",
            "widget.hyperliquid_wallet.positions.funding_carry",
        ];
        for (idx, lbl) in self.hdr_labels.iter_mut().enumerate() {
            let align = if idx <= 1 {
                TextAlign::Start
            } else {
                TextAlign::End
            };
            lbl.sync_styled(
                window,
                tr.text(hdr_keys[idx]),
                single_line_ts(theme, TextRole::Meta, p.text_muted, align),
            );
        }
        for slot in &mut self.table_slots {
            slot.stream_badge.sync_theme(window, theme);
            slot.name.invalidate_style();
            slot.sub_meta.invalidate_style();
            slot.equity.invalidate_style();
            slot.upnl.invalidate_style();
            slot.margin_risk.invalidate_style();
            slot.positions.invalidate_style();
            slot.carry.invalidate_style();
        }
        for slot in &mut self.card_slots {
            let _ =
                window.set_visual_style(slot.root, theme.surface_visual(SurfaceRole::SectionCard));
            slot.stream_badge.sync_theme(window, theme);
            slot.equity_lbl.sync_styled(
                window,
                tr.text("widget.hyperliquid_wallet.kpi.total_equity"),
                single_line_ts(theme, TextRole::Meta, p.text_muted, TextAlign::Start),
            );
            slot.upnl_lbl.sync_styled(
                window,
                tr.text("widget.hyperliquid_wallet.kpi.total_upnl"),
                single_line_ts(theme, TextRole::Meta, p.text_muted, TextAlign::End),
            );
            slot.name.invalidate_style();
            slot.addr.invalidate_style();
            slot.equity_val.invalidate_style();
            slot.upnl_val.invalidate_style();
            slot.meta_line.invalidate_style();
        }
        self.table_scrollbar.sync_theme(window, theme);
        self.card_scrollbar.sync_theme(window, theme);
        self.single_scroll.sync_theme(window, theme);
        self.curve_hover_card.apply_theme(window, theme);
        self.curve_title.sync_styled(
            window,
            tr.text("widget.hyperliquid_wallet.overview.compact_equity_curve"),
            single_line_ts(
                theme,
                TextRole::SectionTitle,
                p.text_primary,
                TextAlign::Start,
            ),
        );
        self.top_pos_title.sync_styled(
            window,
            tr.text("widget.hyperliquid_wallet.overview.top_positions"),
            single_line_ts(
                theme,
                TextRole::SectionTitle,
                p.text_primary,
                TextAlign::Start,
            ),
        );
        let _ = window.set_text(
            self.curve_empty,
            tr.text("widget.hyperliquid_wallet.analytics.no_data"),
        );
        let _ = window.set_text(
            self.top_pos_empty,
            tr.text("widget.hyperliquid_wallet.empty.no_positions"),
        );
        self.last_curve_sig = 0;
    }

    pub fn unmount(&mut self, window: &mut Window) {
        self.curve_hover_card.unmount(window);
    }
}

fn mount_overview_table_row(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
) -> OverviewTableRowSlot {
    let theme_arc = std::sync::Arc::clone(&ctx.theme);
    let theme: &Theme = &theme_arc;
    let (p, sp) = (theme.palette, theme.spacing);

    let root = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .absolute()
            .inset_xy(px(0.0), px(0.0))
            .row()
            .width_percent(1.0)
            .height(px(TABLE_ROW_H_PX))
            .align_center()
            .padding(LogicalEdges::xy(sp.sm, px(0.0)))
            .gap(sp.sm, px(0.0))
            .overflow_hidden(),
        VisualStyle::default().with_radius(theme.radius.base),
    );
    configure_interactive(
        ctx,
        root,
        accesskit::Role::Row,
        SmolStr::new_static(""),
        None,
        false,
        Cursor::Pointer,
    );
    ctx.window.set_state_style(
        root,
        NodeStateStyle::default()
            .with_rest(StateStyleTarget::default().with_fill(Color::TRANSPARENT))
            .with_hover(StateStyleTarget::default().with_fill(p.hover_veil))
            .with_pressed(StateStyleTarget::default().with_fill(p.active_veil)),
    );
    set_pointer_transparent(ctx, root);
    ctx.set_a11y_hidden(root, true);
    ctx.window
        .set_motion_scalar(root, PropertyKind::TranslateY, -10_000.0);
    ctx.window
        .set_motion_scalar(root, PropertyKind::Opacity, 0.0);

    let flash_bar = ctx.mount_box(
        root,
        LayoutStyle::default().absolute().inset_all(px(0.0)).fill(),
        VisualStyle::default()
            .with_background(p.market_up)
            .with_radius(theme.radius.base),
    );
    ctx.set_local_layer(flash_bar, LocalLayer::Base);
    set_pointer_transparent(ctx, flash_bar);
    ctx.set_a11y_hidden(flash_bar, true);
    ctx.window
        .set_motion_scalar(flash_bar, PropertyKind::Opacity, 0.0);

    let wallet_col = mount_box_plain(
        ctx,
        root,
        LayoutStyle::default()
            .row()
            .flex_grow(1.0)
            .flex_shrink(1.0)
            .min_width(px(110.0))
            .align_center()
            .gap(sp.xs, px(0.0))
            .overflow_hidden(),
    );
    set_pointer_transparent(ctx, wallet_col);

    let color_dot = ctx.mount_box(
        wallet_col,
        LayoutStyle::default()
            .size(px(6.0), px(6.0))
            .flex_shrink(0.0),
        VisualStyle::default()
            .with_background(p.follow_groups[0].dot)
            .with_radius(theme.radius.pill),
    );
    set_pointer_transparent(ctx, color_dot);

    let pin_icon = mount_icon_px(ctx, wallet_col, IconName::PinFill, px(10.0).0, p.accent);
    set_pointer_transparent(ctx, pin_icon);
    ctx.window
        .set_motion_scalar(pin_icon, PropertyKind::Opacity, 0.0);

    let name_col = mount_box_plain(
        ctx,
        wallet_col,
        LayoutStyle::default()
            .column()
            .flex_grow(1.0)
            .flex_shrink(1.0)
            .min_width(px(0.0)),
    );
    set_pointer_transparent(ctx, name_col);
    let name_ts = single_line_ts(
        theme,
        TextRole::ControlLabel,
        p.text_primary,
        TextAlign::Start,
    );
    let name_n = ctx.mount_text_styled(
        name_col,
        SmolStr::new_static(""),
        name_ts.clone(),
        LayoutStyle::default().width_percent(1.0),
    );
    set_pointer_transparent(ctx, name_n);
    let sub_ts = single_line_ts(theme, TextRole::Meta, p.text_dim, TextAlign::Start);
    let sub_n = ctx.mount_text_styled(
        name_col,
        SmolStr::new_static(""),
        sub_ts.clone(),
        LayoutStyle::default().width_percent(1.0),
    );
    set_pointer_transparent(ctx, sub_n);

    let badge_cell = mount_box_plain(
        ctx,
        root,
        LayoutStyle::default()
            .row()
            .width(px(64.0))
            .align_center()
            .flex_shrink(0.0),
    );
    let stream_badge = StreamBadgeSlot::mount(ctx, badge_cell);

    let num_ts = single_line_ts(
        theme,
        TextRole::NumericCompact,
        p.text_primary,
        TextAlign::End,
    );
    let eq_n = ctx.mount_text_styled(
        root,
        SmolStr::new_static(""),
        num_ts.clone(),
        LayoutStyle::default().width(px(96.0)).flex_shrink(0.0),
    );
    set_pointer_transparent(ctx, eq_n);

    let up_n = ctx.mount_text_styled(
        root,
        SmolStr::new_static(""),
        num_ts.clone(),
        LayoutStyle::default().width(px(96.0)).flex_shrink(0.0),
    );
    set_pointer_transparent(ctx, up_n);

    let margin_wrap = mount_box_plain(
        ctx,
        root,
        LayoutStyle::default().width(px(88.0)).flex_shrink(0.0),
    );
    set_pointer_transparent(ctx, margin_wrap);
    let m_n = ctx.mount_text_styled(
        margin_wrap,
        SmolStr::new_static(""),
        num_ts.clone(),
        LayoutStyle::default().width_percent(1.0),
    );
    set_pointer_transparent(ctx, m_n);

    let pos_wrap = mount_box_plain(
        ctx,
        root,
        LayoutStyle::default().width(px(64.0)).flex_shrink(0.0),
    );
    set_pointer_transparent(ctx, pos_wrap);
    let pos_n = ctx.mount_text_styled(
        pos_wrap,
        SmolStr::new_static(""),
        num_ts.clone(),
        LayoutStyle::default().width_percent(1.0),
    );
    set_pointer_transparent(ctx, pos_n);

    let carry_wrap = mount_box_plain(
        ctx,
        root,
        LayoutStyle::default().width(px(82.0)).flex_shrink(0.0),
    );
    set_pointer_transparent(ctx, carry_wrap);
    let car_n = ctx.mount_text_styled(
        carry_wrap,
        SmolStr::new_static(""),
        num_ts.clone(),
        LayoutStyle::default().width_percent(1.0),
    );
    set_pointer_transparent(ctx, car_n);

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
            _ if is_activate(&ev.event) => {
                if let Some(addr) = ba_ev.get() {
                    push_action(&a_ev, &d_ev, ViewAction::InspectWallet(addr));
                    return Propagation::Stop;
                }
            }
            _ => {}
        }
        Propagation::Continue
    });

    OverviewTableRowSlot {
        root,
        flash_bar,
        color_dot,
        pin_icon,
        name: FixedBoxText::new(name_n, SmolStr::new_static(""), &name_ts),
        sub_meta: FixedBoxText::new(sub_n, SmolStr::new_static(""), &sub_ts),
        stream_badge,
        equity: FixedBoxText::new(eq_n, SmolStr::new_static(""), &num_ts),
        upnl: FixedBoxText::new(up_n, SmolStr::new_static(""), &num_ts),
        margin_wrap,
        margin_risk: FixedBoxText::new(m_n, SmolStr::new_static(""), &num_ts),
        pos_wrap,
        positions: FixedBoxText::new(pos_n, SmolStr::new_static(""), &num_ts),
        carry_wrap,
        carry: FixedBoxText::new(car_n, SmolStr::new_static(""), &num_ts),
        bound_addr,
        visible: false,
        last_y: -10_000.0,
        last_tier: None,
        last_pinned: false,
        last_color: None,
        last_key: None,
        last_row_idx: None,
    }
}

fn hide_overview_table_slot(window: &mut Window, slot: &mut OverviewTableRowSlot) {
    if !slot.visible {
        return;
    }
    slot.visible = false;
    slot.last_y = -10_000.0;
    slot.last_key = None;
    slot.last_row_idx = None;
    slot.bound_addr.set(None);
    window.set_motion_scalar(slot.root, PropertyKind::TranslateY, -10_000.0);
    window.set_motion_scalar(slot.root, PropertyKind::Opacity, 0.0);
    window.set_pointer_transparent(slot.root, true);
    window.set_a11y_hidden(slot.root, true);
    window.set_focus_policy(slot.root, FocusPolicy::None);
}

fn mount_overview_card(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
) -> OverviewCardSlot {
    let theme_arc = std::sync::Arc::clone(&ctx.theme);
    let theme: &Theme = &theme_arc;
    let (p, sp) = (theme.palette, theme.spacing);

    let root = ctx.mount_surface(
        parent,
        SurfaceRole::SectionCard,
        LayoutStyle::default()
            .absolute()
            .inset_xy(px(0.0), px(0.0))
            .column()
            .width(px(260.0))
            .height(px(CARD_HEIGHT_PX))
            .padding(LogicalEdges::all(sp.sm))
            .gap(px(0.0), sp.xs)
            .overflow_hidden(),
    );
    configure_interactive(
        ctx,
        root,
        accesskit::Role::Button,
        SmolStr::new_static(""),
        None,
        false,
        Cursor::Pointer,
    );
    ctx.window.set_state_style(
        root,
        NodeStateStyle::default()
            .with_rest(StateStyleTarget::default().with_fill(p.section_card))
            .with_hover(StateStyleTarget::default().with_fill(p.control))
            .with_pressed(StateStyleTarget::default().with_fill(p.control_press)),
    );
    set_pointer_transparent(ctx, root);
    ctx.set_a11y_hidden(root, true);
    ctx.window
        .set_motion_scalar(root, PropertyKind::TranslateY, -10_000.0);
    ctx.window
        .set_motion_scalar(root, PropertyKind::Opacity, 0.0);

    let top_row = mount_box_plain(
        ctx,
        root,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .justify_between()
            .gap(sp.xs, px(0.0)),
    );
    let left_id = mount_box_plain(
        ctx,
        top_row,
        LayoutStyle::default()
            .row()
            .flex_grow(1.0)
            .min_width(px(0.0))
            .align_center()
            .gap(sp.xs, px(0.0)),
    );
    set_pointer_transparent(ctx, left_id);

    let color_dot = ctx.mount_box(
        left_id,
        LayoutStyle::default()
            .size(px(6.0), px(6.0))
            .flex_shrink(0.0),
        VisualStyle::default()
            .with_background(p.follow_groups[0].dot)
            .with_radius(theme.radius.pill),
    );
    set_pointer_transparent(ctx, color_dot);

    let pin_icon = mount_icon_px(ctx, left_id, IconName::PinFill, px(10.0).0, p.accent);
    set_pointer_transparent(ctx, pin_icon);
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
        SmolStr::new_static(""),
        name_ts.clone(),
        LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
    );
    set_pointer_transparent(ctx, name_n);

    let stream_badge = StreamBadgeSlot::mount(ctx, top_row);

    let addr_ts = single_line_ts(theme, TextRole::Meta, p.text_dim, TextAlign::Start);
    let addr_n = ctx.mount_text_styled(
        root,
        SmolStr::new_static(""),
        addr_ts.clone(),
        LayoutStyle::default().width_percent(1.0),
    );
    set_pointer_transparent(ctx, addr_n);

    let kpi_row = mount_box_plain(
        ctx,
        root,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .justify_between()
            .align_center()
            .gap(sp.sm, px(0.0)),
    );
    set_pointer_transparent(ctx, kpi_row);

    let eq_col = mount_box_plain(
        ctx,
        kpi_row,
        LayoutStyle::default()
            .column()
            .flex_grow(1.0)
            .min_width(px(0.0)),
    );
    let meta_l = single_line_ts(theme, TextRole::Meta, p.text_muted, TextAlign::Start);
    let eq_lbl_n = ctx.mount_text_styled(
        eq_col,
        SmolStr::new_static("Equity"),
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

    let up_col = mount_box_plain(
        ctx,
        kpi_row,
        LayoutStyle::default()
            .column()
            .flex_grow(1.0)
            .min_width(px(0.0)),
    );
    let meta_r = single_line_ts(theme, TextRole::Meta, p.text_muted, TextAlign::End);
    let up_lbl_n = ctx.mount_text_styled(
        up_col,
        SmolStr::new_static("uPnL"),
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
        SmolStr::new_static(""),
        meta_l.clone(),
        LayoutStyle::default().width_percent(1.0),
    );
    set_pointer_transparent(ctx, meta_line_n);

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
            _ if is_activate(&ev.event) => {
                if let Some(addr) = ba_ev.get() {
                    push_action(&a_ev, &d_ev, ViewAction::InspectWallet(addr));
                    return Propagation::Stop;
                }
            }
            _ => {}
        }
        Propagation::Continue
    });

    OverviewCardSlot {
        root,
        color_dot,
        pin_icon,
        name: FixedBoxText::new(name_n, SmolStr::new_static(""), &name_ts),
        addr: FixedBoxText::new(addr_n, SmolStr::new_static(""), &addr_ts),
        stream_badge,
        equity_lbl: FixedBoxText::new(eq_lbl_n, SmolStr::new_static("Equity"), &meta_l),
        equity_val: FixedBoxText::new(eq_val_n, SmolStr::new_static("$0.00"), &num_l),
        upnl_lbl: FixedBoxText::new(up_lbl_n, SmolStr::new_static("uPnL"), &meta_r),
        upnl_val: FixedBoxText::new(up_val_n, SmolStr::new_static("$0.00"), &num_r),
        meta_line: FixedBoxText::new(meta_line_n, SmolStr::new_static(""), &meta_l),
        bound_addr,
        visible: false,
        last_x: 0.0,
        last_y: -10_000.0,
        last_w: 260.0,
        last_pinned: false,
        last_color: None,
        last_row_idx: None,
    }
}

fn hide_overview_card_slot(window: &mut Window, slot: &mut OverviewCardSlot) {
    if !slot.visible {
        return;
    }
    slot.visible = false;
    slot.last_y = -10_000.0;
    slot.last_row_idx = None;
    slot.bound_addr.set(None);
    window.set_motion_scalar(slot.root, PropertyKind::TranslateY, -10_000.0);
    window.set_motion_scalar(slot.root, PropertyKind::Opacity, 0.0);
    window.set_pointer_transparent(slot.root, true);
    window.set_a11y_hidden(slot.root, true);
    window.set_focus_policy(slot.root, FocusPolicy::None);
}

fn mount_top_pos_slot(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
) -> TopPositionSlot {
    let theme_arc = std::sync::Arc::clone(&ctx.theme);
    let theme: &Theme = &theme_arc;
    let p = theme.palette;
    let root = ctx.mount_box(
        parent,
        LayoutStyle::default().display_none(),
        VisualStyle::default().with_radius(theme.radius.base),
    );
    configure_interactive(
        ctx,
        root,
        accesskit::Role::Button,
        SmolStr::new_static(""),
        None,
        false,
        Cursor::Pointer,
    );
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
        SmolStr::new_static(""),
        coin_ts.clone(),
        LayoutStyle::default().flex_grow(1.0).min_width(px(64.0)),
    );
    set_pointer_transparent(ctx, coin_n);
    let num_ts = single_line_ts(
        theme,
        TextRole::NumericCompact,
        p.text_secondary,
        TextAlign::End,
    );
    let ntl_n = ctx.mount_text_styled(
        root,
        SmolStr::new_static(""),
        num_ts.clone(),
        LayoutStyle::default().width(px(80.0)).flex_shrink(0.0),
    );
    set_pointer_transparent(ctx, ntl_n);
    let up_n = ctx.mount_text_styled(
        root,
        SmolStr::new_static(""),
        num_ts.clone(),
        LayoutStyle::default().width(px(124.0)).flex_shrink(0.0),
    );
    set_pointer_transparent(ctx, up_n);
    let liq_n = ctx.mount_text_styled(
        root,
        SmolStr::new_static(""),
        num_ts.clone(),
        LayoutStyle::default().width(px(60.0)).flex_shrink(0.0),
    );
    set_pointer_transparent(ctx, liq_n);

    let bound_listing: Rc<RefCell<Option<ListingKey>>> = Rc::new(RefCell::new(None));
    let bl_ev = Rc::clone(&bound_listing);
    let a_ev = Rc::clone(actions);
    let d_ev = dispatcher.clone();
    ctx.window.on_event(root, EventPhase::Target, move |ev, _| {
        if is_activate(&ev.event) {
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
        coin: FixedBoxText::new(coin_n, SmolStr::new_static(""), &coin_ts),
        notional: FixedBoxText::new(ntl_n, SmolStr::new_static(""), &num_ts),
        upnl: FixedBoxText::new(up_n, SmolStr::new_static(""), &num_ts),
        liq_dist: FixedBoxText::new(liq_n, SmolStr::new_static(""), &num_ts),
        bound_listing,
        visible: false,
    }
}

pub(crate) fn apply_flash_action(
    window: &mut Window,
    flash_bar: NodeId,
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
            let _ = window.set_visual_style(
                flash_bar,
                VisualStyle::default()
                    .with_background(color)
                    .with_radius(theme.radius.base),
            );
            window.animate_scalar(
                Some(flash_bar),
                PropertyKind::Opacity,
                peak_opacity,
                0.0,
                TransitionCurve::Timed {
                    duration_s,
                    easing: Easing::EaseOut,
                    repeat: RepeatMode::Once,
                },
                0.0,
            );
        }
        SlotFlashAction::TransferRemaining {
            direction,
            from_opacity,
            remaining_s,
        } => {
            let color = direction.color(&theme.palette);
            let _ = window.set_visual_style(
                flash_bar,
                VisualStyle::default()
                    .with_background(color)
                    .with_radius(theme.radius.base),
            );
            window.animate_scalar(
                Some(flash_bar),
                PropertyKind::Opacity,
                from_opacity,
                0.0,
                TransitionCurve::Timed {
                    duration_s: remaining_s.max(0.01),
                    easing: Easing::EaseOut,
                    repeat: RepeatMode::Once,
                },
                0.0,
            );
        }
        SlotFlashAction::KeepRunning => {}
        SlotFlashAction::EnsureOff => {
            if window.node_motion(flash_bar).opacity.unwrap_or(0.0) > 0.001 {
                window.cancel_node_animations(flash_bar);
                window.set_motion_scalar(flash_bar, PropertyKind::Opacity, 0.0);
            }
        }
    }
}

pub(crate) fn sync_axis_ticks<const N: usize>(
    window: &mut Window,
    slots: &mut [FixedBoxText; N],
    shown: &mut [bool; N],
    ticks: &[crate::scene::AxisTick],
    is_y: bool,
    mask_labels: bool,
    plot: ui::finance::plot_frame::PlotRect,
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
                SmolStr::new_static(PRIVACY_MASK)
            } else {
                tick.label.clone()
            };
            slots[slot_i].sync_text(window, lbl);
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

use std::{cell::Cell, rc::Rc};

use data_core::decimal::Decimal;
use rust_decimal::prelude::ToPrimitive as _;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    app::Window,
    context::UiContext,
    controls::{
        button::{Button, ButtonTone, SegmentedControl, SegmentedControlHandle, SegmentedOption},
        feedback::{Badge, BadgeHandle, BadgeTone, BrandLoader},
        icon::IconName,
        overlay::{HoverCard, PersistentHoverCardHandle},
        pane::PaneToolbar,
        row_fill::{RowFill, RowFillAnchor, RowFillHandle},
        select::{Select, SelectHandle, SelectOption},
        surface::{EmptyState, Separator},
        text::{RetainedText, RetainedTextHandle, RetainedTextMode},
        virtual_list::{
            HoverOverlay, RowBindMeta, RowExtent, RowSlot, RowSlotHost, StackDirection,
            VirtualList, VirtualListConfig, VirtualListHandle,
        },
    },
    interaction::{PopupAlign, PopupSide},
    math::{LogicalEdges, LogicalPoint, LogicalRect, px, snap_hairline_px},
    runtime::types::Dispatcher,
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextOverflow, TextWrap},
    theme::{ControlSize, TextRole, Theme},
    tree::NodeId,
};
use widget::{
    market_glyph::{MarketModeGlyph, MarketModeGlyphHandle, MarketModeGlyphKind},
    services::LanguageState,
};

use crate::{
    config::{BOOK_GROUPING_MULTIPLIERS, BookMode, OddsUnit, PredictionMarketTabConfig},
    math::{format_compact_qty, format_compact_usd, format_odds},
    store::{GroupedBookLevel, GroupedBookSnapshot, MAX_BOOK_WINDOW_ROWS},
    view::actions::{ActionSink, ViewAction, push_action},
};

const BOOK_HEADER_H_PX: f32 = 24.0;
const BOOK_ROW_H_PX: f32 = 22.0;
const BOOK_MID_H_PX: f32 = 26.0;
const BOOK_SLIPPAGE_H_PX: f32 = 24.0;
const BOOK_HOVER_CARD_W_PX: f32 = 216.0;
const DEPTH_SPRING_MIN_DELTA_PX: f32 = 4.0;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum BookOverlayState {
    #[default]
    Loading,
    Ready,
    Empty,
    NoOrderBook,
    Error(SmolStr),
}

struct BookBindCtx {
    unit: OddsUnit,
    inset: f32,
    rect_changed: bool,
    reduce_motion: bool,
}

struct BookRowSlot<const IS_ASK: bool> {
    fill: RowFillHandle,
    price_text: RetainedTextHandle,
    size_text: RetainedTextHandle,
    total_text: RetainedTextHandle,
    last_price_bits: u64,
    last_qty_bits: u64,
    last_cum_bits: u64,
    last_unit: Option<OddsUnit>,
    last_fill_ratio_bits: u32,
    last_fill_rect: [f32; 4],
    last_fill_inset_bits: u32,
}

impl<const IS_ASK: bool> RowSlot for BookRowSlot<IS_ASK> {
    type Item<'a> = &'a GroupedBookLevel;
    type Context<'a> = BookBindCtx;

    fn mount_slot(ctx: &mut UiContext<'_>, host: RowSlotHost) -> Self {
        let side_col = ctx.theme.market_color(!IS_ASK);
        let dpr = ctx.window.scale().value().max(1.0);
        let inset = snap_hairline_px(1.0, dpr) / dpr;

        let fill = RowFill::new(side_col)
            .anchor(RowFillAnchor::Trailing)
            .inset_y(px(inset))
            .min_width(2.0)
            .spring_min_delta(DEPTH_SPRING_MIN_DELTA_PX)
            .gradient(true)
            .gradient_opacities(Some((0.06, 0.34)))
            .mount(ctx, host.backdrop_slot.fill_host);

        let inner = ctx.mount_box(
            host.row_node,
            book_row_inner_layout(),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(inner, true);

        let price_text = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            side_col,
        )
        .align(TextAlign::Start)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Clip)
        .pointer_transparent(true)
        .layout(price_col_layout())
        .mount(ctx, inner, "");

        let size_text = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            ctx.theme.palette.text_primary,
        )
        .align(TextAlign::End)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Clip)
        .pointer_transparent(true)
        .layout(size_col_layout())
        .mount(ctx, inner, "");

        let total_text = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            ctx.theme.palette.text_muted,
        )
        .align(TextAlign::End)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Clip)
        .pointer_transparent(true)
        .layout(total_col_layout())
        .mount(ctx, inner, "");

        Self {
            fill,
            price_text,
            size_text,
            total_text,
            last_price_bits: u64::MAX,
            last_qty_bits: u64::MAX,
            last_cum_bits: u64::MAX,
            last_unit: None,
            last_fill_ratio_bits: u32::MAX,
            last_fill_rect: [f32::NAN; 4],
            last_fill_inset_bits: u32::MAX,
        }
    }

    fn bind_slot(
        &mut self,
        ctx: &mut UiContext<'_>,
        meta: &RowBindMeta,
        level: Self::Item<'_>,
        user: &mut Self::Context<'_>,
    ) {
        let p_bits = level.price_f64.to_bits();
        let q_bits = level.qty_f64.to_bits();
        let c_bits = level.cum_notional_f64.to_bits();
        let unit_changed = self.last_unit != Some(user.unit);
        if unit_changed || self.last_price_bits != p_bits {
            self.last_price_bits = p_bits;
            let txt = format_odds(level.price_f64, user.unit);
            self.price_text.set_text(ctx.window, txt.as_str());
        }
        if unit_changed || self.last_qty_bits != q_bits {
            self.last_qty_bits = q_bits;
            let txt = format_compact_qty(level.qty_f64);
            self.size_text.set_text(ctx.window, txt.as_str());
        }
        if unit_changed || self.last_cum_bits != c_bits {
            self.last_cum_bits = c_bits;
            let txt = format_compact_usd(level.cum_notional_f64);
            self.total_text.set_text(ctx.window, txt.as_str());
        }
        self.last_unit = Some(user.unit);

        let ratio = if level.depth_ratio.is_finite() && level.depth_ratio > 0.002 {
            level.depth_ratio
        } else {
            0.0
        };
        let ratio_bits = ratio.to_bits();
        let inset_bits = user.inset.to_bits();
        let rect_same = (self.last_fill_rect[0] - meta.row_rect[0]).abs() <= 0.01
            && (self.last_fill_rect[1] - meta.row_rect[1]).abs() <= 0.01
            && (self.last_fill_rect[2] - meta.row_rect[2]).abs() <= 0.01
            && (self.last_fill_rect[3] - meta.row_rect[3]).abs() <= 0.01;
        if !meta.slot_reused
            || self.last_fill_ratio_bits != ratio_bits
            || self.last_fill_inset_bits != inset_bits
            || !rect_same
        {
            self.last_fill_ratio_bits = ratio_bits;
            self.last_fill_inset_bits = inset_bits;
            self.last_fill_rect = meta.row_rect;
            let animate = meta.slot_reused && !user.rect_changed && !user.reduce_motion;
            if !animate && ctx.window.has_active_animations_for(self.fill.node()) {
                ctx.window.cancel_node_animations(self.fill.node());
                self.fill.hide(ctx.window);
            }
            self.fill.set_inset_y(user.inset);
            self.fill
                .sync_geometry(ctx.window, meta.row_rect, ratio, animate);
        }
    }

    fn deactivate_slot(&mut self, window: &mut Window) {
        window.cancel_node_animations(self.fill.node());
        self.fill.hide(window);
        self.last_fill_ratio_bits = u32::MAX;
        self.last_fill_rect = [f32::NAN; 4];
    }

    fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        let side_col = theme.market_color(!IS_ASK);
        self.fill.set_color(window, side_col);
        self.price_text.sync_theme(window, theme, side_col);
        self.size_text
            .sync_theme(window, theme, theme.palette.text_primary);
        self.total_text
            .sync_theme(window, theme, theme.palette.text_muted);
        self.last_unit = None;
    }
}

struct BookSideList<const IS_ASK: bool> {
    slot: NodeId,
    list: VirtualListHandle<u64, BookRowSlot<IS_ASK>>,
    keys_scratch: Vec<u64>,
    scroll_dirty: Rc<Cell<bool>>,
    shown: bool,
    last_rect: LogicalRect,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BookHoverInput {
    pub is_ask: bool,
    pub row_index: usize,
    pub price_bits: u64,
    pub cursor: LogicalPoint,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ActiveBookHover {
    is_ask: bool,
    rank: usize,
    price_bits: u64,
}

struct BookHoverCardState {
    handle: PersistentHoverCardHandle,
    labels: [RetainedTextHandle; 4],
    values: [RetainedTextHandle; 4],
    active: Option<ActiveBookHover>,
    last_snapshot_version: u64,
    last_unit: Option<OddsUnit>,
}

pub struct BookView {
    root: NodeId,
    content_host: NodeId,
    ctrl_bar_root: NodeId,
    slip_bar_root: NodeId,
    hdr_row: NodeId,
    mid_bar: NodeId,
    mode_seg: SegmentedControlHandle,
    mode_glyphs: [MarketModeGlyphHandle; 3],
    grouping_select: SelectHandle,
    active_mode: BookMode,
    slippage_chips: [RetainedTextHandle; 3],
    wide_spread_badge: BadgeHandle,
    wide_spread_shown: bool,
    header_price: RetainedTextHandle,
    header_size: RetainedTextHandle,
    header_total: RetainedTextHandle,
    asks: BookSideList<true>,
    mid_divider_top: NodeId,
    mid_price_text: RetainedTextHandle,
    last_price_text: RetainedTextHandle,
    spread_text: RetainedTextHandle,
    mid_divider_bottom: NodeId,
    bids: BookSideList<false>,
    overlay_slot: NodeId,
    rendered_overlay: Option<BookOverlayState>,
    hover_card: BookHoverCardState,
    actions: ActionSink,
    dispatcher: Dispatcher,
    last_version: u64,
    last_unit: OddsUnit,
    last_tick_size: Decimal,
    last_grp_sel: usize,
    last_mid_bits: u64,
    last_last_bits: u64,
    last_spread_bits: u64,
    last_chip_sig: [(bool, bool, i32); 3],
}

impl BookView {
    pub(crate) fn mount(
        parent: NodeId,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        config: &PredictionMarketTabConfig,
        actions: ActionSink,
        dispatcher: Dispatcher,
    ) -> Self {
        let theme = ui.theme.clone();
        let p = theme.palette;
        let sp = theme.spacing;

        let root = ui.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let content_host = ui.mount_box(
            root,
            book_content_host_layout(false),
            VisualStyle::default(),
        );

        let (ctrl_bar_root, ctrl_row) = PaneToolbar::new()
            .justify_between(true)
            .mount(ui, content_host);

        let (mode_seg, mode_glyphs) =
            mount_mode_segmented(ui, ctrl_row, lang, config.book_mode, &actions, &dispatcher);

        let default_tick = Decimal::new(1, 2);
        let grp_opts = build_grouping_options(default_tick, config.odds_unit);
        let grp_sel = BOOK_GROUPING_MULTIPLIERS
            .iter()
            .position(|&m| m == config.book_grouping_mult)
            .unwrap_or(0);
        let a_grp = Rc::clone(&actions);
        let d_grp = dispatcher.clone();
        let grouping_select = Select::new(grp_opts, Some(grp_sel))
            .size(ControlSize::Xs)
            .fit_content(true)
            .popup_min_width(px(88.0))
            .popup_side(PopupSide::Bottom)
            .popup_align(PopupAlign::End)
            .tooltip(lang.text("widget.prediction_market.book.grouping_tooltip"))
            .mount_with(ui, ctrl_row, move |idx| {
                if let Some(&mult) = BOOK_GROUPING_MULTIPLIERS.get(idx) {
                    push_action(&a_grp, &d_grp, ViewAction::SelectBookGrouping(mult));
                }
            });

        let slip_bar_root = ui.mount_box(
            content_host,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .height(px(BOOK_SLIPPAGE_H_PX + 1.0))
                .flex_shrink(0.0)
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let slip_row = ui.mount_box(
            slip_bar_root,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(BOOK_SLIPPAGE_H_PX))
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(sp.xs, px(0.0)))
                .align_center()
                .justify_between()
                .gap(sp.xs, px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let chips_group = ui.mount_box(
            slip_row,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(sp.xs, px(0.0))
                .flex_grow(1.0)
                .min_width(px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let slippage_chips = std::array::from_fn(|_| {
            let chip_box = ui.mount_box(
                chips_group,
                LayoutStyle::default()
                    .row()
                    .align_center()
                    .height(px(18.0))
                    .flex_grow(1.0)
                    .flex_basis(px(0.0))
                    .min_width(px(0.0))
                    .padding(LogicalEdges::xy(px(4.0), px(0.0)))
                    .overflow_hidden(),
                VisualStyle::default()
                    .with_background(p.input_well)
                    .with_radius(theme.radius.base),
            );
            RetainedText::new(
                RetainedTextMode::FixedBox,
                TextRole::NumericCompact,
                p.text_secondary,
            )
            .align(TextAlign::Center)
            .wrap(TextWrap::NoWrap)
            .overflow(TextOverflow::Clip)
            .layout(LayoutStyle::default().width_percent(1.0))
            .mount(ui, chip_box, "--")
        });

        let wide_spread_badge = Badge::new("")
            .tone(BadgeTone::Warning)
            .truncate(true)
            .mount(ui, slip_row);
        let _ = ui.window.set_layout_style(
            wide_spread_badge.root(),
            LayoutStyle::default().display_none(),
        );
        Separator::horizontal().mount(ui, slip_bar_root);

        let hdr_row = ui.mount_box(content_host, book_header_layout(), VisualStyle::default());
        let p_lbl = lang.text("widget.prediction_market.book_price");
        let s_lbl = lang.text("widget.prediction_market.book_size");
        let t_lbl = lang.text("widget.prediction_market.book_total");
        let header_price =
            RetainedText::new(RetainedTextMode::FixedBox, TextRole::Meta, p.text_muted)
                .align(TextAlign::Start)
                .wrap(TextWrap::NoWrap)
                .overflow(TextOverflow::Clip)
                .layout(price_col_layout())
                .mount(ui, hdr_row, p_lbl.as_str());
        let header_size =
            RetainedText::new(RetainedTextMode::FixedBox, TextRole::Meta, p.text_muted)
                .align(TextAlign::End)
                .wrap(TextWrap::NoWrap)
                .overflow(TextOverflow::Clip)
                .layout(size_col_layout())
                .mount(ui, hdr_row, s_lbl.as_str());
        let header_total =
            RetainedText::new(RetainedTextMode::FixedBox, TextRole::Meta, p.text_muted)
                .align(TextAlign::End)
                .wrap(TextWrap::NoWrap)
                .overflow(TextOverflow::Clip)
                .layout(total_col_layout())
                .mount(ui, hdr_row, t_lbl.as_str());

        Separator::horizontal().mount(ui, content_host);

        let body_stack = ui.mount_box(
            content_host,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let asks = mount_side_list::<true>(
            ui,
            body_stack,
            lang.text("widget.prediction_market.book_asks"),
            &actions,
            &dispatcher,
        );
        let mid_divider_top = ui.mount_box(
            body_stack,
            divider_layout(true),
            VisualStyle::default().with_background(p.divider),
        );

        let mid_bar = ui.mount_box(
            body_stack,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(BOOK_MID_H_PX))
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(sp.sm, px(0.0)))
                .align_center()
                .justify_between()
                .gap(sp.xs, px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let mid_price_text = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::Numeric,
            p.text_primary,
        )
        .font_weight(600)
        .align(TextAlign::Start)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Clip)
        .layout(LayoutStyle::default().width(px(62.0)).flex_shrink(0.0))
        .mount(ui, mid_bar, "--");
        let last_price_text =
            RetainedText::new(RetainedTextMode::FixedBox, TextRole::Meta, p.text_muted)
                .tabular(true)
                .align(TextAlign::Center)
                .wrap(TextWrap::NoWrap)
                .overflow(TextOverflow::Clip)
                .layout(
                    LayoutStyle::default()
                        .flex_grow(1.0)
                        .flex_basis(px(0.0))
                        .min_width(px(0.0))
                        .overflow_hidden(),
                )
                .mount(ui, mid_bar, "");
        let spread_text =
            RetainedText::new(RetainedTextMode::FixedBox, TextRole::Meta, p.text_muted)
                .tabular(true)
                .align(TextAlign::End)
                .wrap(TextWrap::NoWrap)
                .overflow(TextOverflow::Clip)
                .layout(LayoutStyle::default().width(px(88.0)).flex_shrink(0.0))
                .mount(ui, mid_bar, "");

        let mid_divider_bottom = ui.mount_box(
            body_stack,
            divider_layout(true),
            VisualStyle::default().with_background(p.divider),
        );

        let bids = mount_side_list::<false>(
            ui,
            body_stack,
            lang.text("widget.prediction_market.book_bids"),
            &actions,
            &dispatcher,
        );

        let overlay_slot = ui.mount_box(
            root,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );

        let hover_card = mount_book_hover_card(ui, lang);

        let mut this = Self {
            root,
            content_host,
            ctrl_bar_root,
            slip_bar_root,
            hdr_row,
            mid_bar,
            mode_seg,
            mode_glyphs,
            grouping_select,
            active_mode: BookMode::Both,
            slippage_chips,
            wide_spread_badge,
            wide_spread_shown: false,
            header_price,
            header_size,
            header_total,
            asks,
            mid_divider_top,
            mid_price_text,
            last_price_text,
            spread_text,
            mid_divider_bottom,
            bids,
            overlay_slot,
            rendered_overlay: None,
            hover_card,
            actions,
            dispatcher,
            last_version: u64::MAX,
            last_unit: OddsUnit::Percent,
            last_tick_size: default_tick,
            last_grp_sel: usize::MAX,
            last_mid_bits: u64::MAX,
            last_last_bits: u64::MAX,
            last_spread_bits: u64::MAX,
            last_chip_sig: [(false, false, i32::MIN); 3],
        };
        this.set_mode(ui.window, &theme, config.book_mode);
        this
    }

    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn ctrl_bar_root(&self) -> NodeId {
        self.ctrl_bar_root
    }

    pub const fn slip_bar_root(&self) -> NodeId {
        self.slip_bar_root
    }

    pub const fn hdr_row(&self) -> NodeId {
        self.hdr_row
    }

    pub const fn mid_bar(&self) -> NodeId {
        self.mid_bar
    }

    pub const fn asks_slot(&self) -> NodeId {
        self.asks.slot
    }

    pub const fn bids_slot(&self) -> NodeId {
        self.bids.slot
    }

    pub fn rect_changed(&self, window: &Window) -> bool {
        if self.rendered_overlay != Some(BookOverlayState::Ready) {
            return false;
        }
        let asks_rect = window.node_screen_rect(self.asks.slot);
        let bids_rect = window.node_screen_rect(self.bids.slot);
        !rects_close(asks_rect, self.asks.last_rect) || !rects_close(bids_rect, self.bids.last_rect)
    }

    pub const fn header_nodes(&self) -> [NodeId; 3] {
        [
            self.header_price.node(),
            self.header_size.node(),
            self.header_total.node(),
        ]
    }

    pub fn visible_side_rows(&self, is_ask: bool) -> Vec<[NodeId; 3]> {
        if is_ask {
            visible_rows_for_side(&self.asks)
        } else {
            visible_rows_for_side(&self.bids)
        }
    }

    pub fn side_bar_and_row(&self, is_ask: bool, vis_idx: usize) -> Option<(NodeId, NodeId)> {
        if is_ask {
            let slot = self.asks.list.slot_for_visible(vis_idx)?;
            let row = self.asks.list.row_node_for_visible(vis_idx)?;
            Some((slot.fill.node(), row))
        } else {
            let slot = self.bids.list.slot_for_visible(vis_idx)?;
            let row = self.bids.list.row_node_for_visible(vis_idx)?;
            Some((slot.fill.node(), row))
        }
    }

    pub fn is_side_scrollbar_visible(&self, is_ask: bool) -> bool {
        if is_ask {
            self.asks.list.is_scrollbar_visible()
        } else {
            self.bids.list.is_scrollbar_visible()
        }
    }

    pub const fn hover_card_node(&self) -> Option<NodeId> {
        if self.hover_card.handle.is_visible() {
            Some(self.hover_card.handle.root())
        } else {
            None
        }
    }

    pub fn window_rows_for_side(&self, is_ask: bool, window: &Window) -> usize {
        let (shown, slot, eff_h) = if is_ask {
            (
                self.asks.shown,
                self.asks.slot,
                self.asks.list.effective_row_height().max(1.0),
            )
        } else {
            (
                self.bids.shown,
                self.bids.slot,
                self.bids.list.effective_row_height().max(1.0),
            )
        };
        if !shown {
            return 0;
        }
        let h = window.node_screen_rect(slot).size.height.0;
        if h.is_finite() && h > 1.0 {
            ((h / eff_h).ceil() as usize + 1).clamp(1, MAX_BOOK_WINDOW_ROWS)
        } else {
            12
        }
    }

    pub fn required_window_rows(&self, window: &Window) -> usize {
        self.window_rows_for_side(true, window)
            .max(self.window_rows_for_side(false, window))
    }

    pub fn set_mode(&mut self, window: &mut Window, theme: &Theme, mode: BookMode) {
        let prev_idx = mode_index(self.active_mode);
        let next_idx = mode_index(mode);
        if self.mode_seg.set_selected(window, next_idx, theme) {
            self.mode_glyphs[prev_idx].sync(window, theme, false);
            self.mode_glyphs[next_idx].sync(window, theme, true);
        }
        if self.active_mode == mode {
            return;
        }
        self.active_mode = mode;
        let show_asks = !matches!(mode, BookMode::BidsOnly);
        let show_bids = !matches!(mode, BookMode::AsksOnly);
        if self.asks.shown != show_asks {
            self.asks.shown = show_asks;
            let _ = window.set_layout_style(self.asks.slot, side_slot_layout(show_asks));
            let _ = window.set_layout_style(self.mid_divider_top, divider_layout(show_asks));
            if !show_asks {
                self.asks.list.clear_content(window);
                if self.hover_card.active.is_some_and(|a| a.is_ask) {
                    self.hide_hover(window, theme);
                }
            }
        }
        if self.bids.shown != show_bids {
            self.bids.shown = show_bids;
            let _ = window.set_layout_style(self.bids.slot, side_slot_layout(show_bids));
            let _ = window.set_layout_style(self.mid_divider_bottom, divider_layout(show_bids));
            if !show_bids {
                self.bids.list.clear_content(window);
                if self.hover_card.active.is_some_and(|a| !a.is_ask) {
                    self.hide_hover(window, theme);
                }
            }
        }
        self.last_version = u64::MAX;
    }

    pub fn suspend_loading(&mut self, window: &mut Window) {
        if matches!(self.rendered_overlay, Some(BookOverlayState::Loading)) {
            self.rendered_overlay = None;
            window.clear_children(self.overlay_slot);
            let _ =
                window.set_layout_style(self.overlay_slot, LayoutStyle::default().display_none());
        }
    }

    pub fn set_overlay_state(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        state: BookOverlayState,
    ) {
        if self.rendered_overlay.as_ref() == Some(&state) {
            return;
        }
        let theme = ui.theme.clone();
        self.rendered_overlay = Some(state.clone());
        ui.clear_children(self.overlay_slot);
        match state {
            BookOverlayState::Ready => {
                let _ = ui
                    .window
                    .set_layout_style(self.content_host, book_content_host_layout(true));
                let _ = ui
                    .window
                    .set_layout_style(self.overlay_slot, LayoutStyle::default().display_none());
                self.last_version = u64::MAX;
            }
            BookOverlayState::Loading => {
                let _ = self.grouping_select.close(ui.window);
                self.hide_hover(ui.window, &theme);
                let _ = ui
                    .window
                    .set_layout_style(self.content_host, book_content_host_layout(false));
                let _ = ui.window.set_layout_style(
                    self.overlay_slot,
                    LayoutStyle::default()
                        .column()
                        .fill()
                        .min_size(px(0.0), px(0.0))
                        .align_center()
                        .justify_center(),
                );
                let _ = ui
                    .window
                    .set_visual_style(self.overlay_slot, VisualStyle::default());
                BrandLoader::new(px(24.0)).mount(ui, self.overlay_slot);
            }
            BookOverlayState::Empty => {
                let _ = self.grouping_select.close(ui.window);
                self.hide_hover(ui.window, &theme);
                let _ = ui
                    .window
                    .set_layout_style(self.content_host, book_content_host_layout(false));
                let _ = ui.window.set_layout_style(
                    self.overlay_slot,
                    LayoutStyle::default()
                        .column()
                        .fill()
                        .min_size(px(0.0), px(0.0))
                        .align_center()
                        .justify_center(),
                );
                let _ = ui
                    .window
                    .set_visual_style(self.overlay_slot, VisualStyle::default());
                EmptyState::new(lang.text("widget.prediction_market.book_empty"))
                    .icon(Some(IconName::Empty))
                    .mount(ui, self.overlay_slot);
            }
            BookOverlayState::NoOrderBook => {
                let _ = self.grouping_select.close(ui.window);
                self.hide_hover(ui.window, &theme);
                let _ = ui
                    .window
                    .set_layout_style(self.content_host, book_content_host_layout(false));
                let _ = ui.window.set_layout_style(
                    self.overlay_slot,
                    LayoutStyle::default()
                        .column()
                        .fill()
                        .min_size(px(0.0), px(0.0))
                        .align_center()
                        .justify_center(),
                );
                let _ = ui
                    .window
                    .set_visual_style(self.overlay_slot, VisualStyle::default());
                EmptyState::new(lang.text("widget.prediction_market.book_no_book"))
                    .icon(Some(IconName::Empty))
                    .mount(ui, self.overlay_slot);
            }
            BookOverlayState::Error(msg) => {
                let _ = self.grouping_select.close(ui.window);
                self.hide_hover(ui.window, &theme);
                let _ = ui
                    .window
                    .set_layout_style(self.content_host, book_content_host_layout(false));
                let _ = ui.window.set_layout_style(
                    self.overlay_slot,
                    LayoutStyle::default()
                        .column()
                        .fill()
                        .min_size(px(0.0), px(0.0))
                        .align_center()
                        .justify_center()
                        .gap(px(0.0), theme.spacing.sm),
                );
                let _ = ui
                    .window
                    .set_visual_style(self.overlay_slot, VisualStyle::default());
                let mut empty =
                    EmptyState::new(lang.text("widget.prediction_market.book_load_failed"))
                        .icon(Some(IconName::AlertTriangle));
                if !msg.is_empty() {
                    empty = empty.description(msg);
                }
                let box_n = empty.mount(ui, self.overlay_slot);
                let a = Rc::clone(&self.actions);
                let d = self.dispatcher.clone();
                Button::new(lang.text("common.retry"))
                    .tone(ButtonTone::Default)
                    .size(ControlSize::Xs)
                    .mount_with(ui, box_n, move || {
                        push_action(&a, &d, ViewAction::BookRetry);
                    });
            }
        }
    }

    pub fn apply_theme_or_locale(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        config: &PredictionMarketTabConfig,
    ) {
        let theme = ui.theme.clone();
        let muted = theme.palette.text_muted;
        self.asks.list.sync_theme(ui.window, &theme);
        self.bids.list.sync_theme(ui.window, &theme);
        ui.window.set_a11y_label(
            self.asks.list.root(),
            lang.text("widget.prediction_market.book_asks"),
        );
        ui.window.set_a11y_label(
            self.bids.list.root(),
            lang.text("widget.prediction_market.book_bids"),
        );
        self.hover_card.handle.apply_theme(ui.window, &theme);
        self.mode_seg.sync_theme(ui.window, &theme);
        for (idx, glyph) in self.mode_glyphs.iter_mut().enumerate() {
            glyph.sync(ui.window, &theme, idx == mode_index(self.active_mode));
        }
        self.header_price.sync_theme(ui.window, &theme, muted);
        self.header_size.sync_theme(ui.window, &theme, muted);
        self.header_total.sync_theme(ui.window, &theme, muted);
        self.header_price.set_text(
            ui.window,
            lang.text("widget.prediction_market.book_price").as_str(),
        );
        self.header_size.set_text(
            ui.window,
            lang.text("widget.prediction_market.book_size").as_str(),
        );
        self.header_total.set_text(
            ui.window,
            lang.text("widget.prediction_market.book_total").as_str(),
        );
        self.mid_price_text
            .sync_theme(ui.window, &theme, theme.palette.text_primary);
        self.last_price_text.sync_theme(ui.window, &theme, muted);
        self.spread_text.sync_theme(ui.window, &theme, muted);
        for chip in &mut self.slippage_chips {
            chip.sync_theme(ui.window, &theme, theme.palette.text_secondary);
        }
        let lbl_keys = [
            "widget.prediction_market.book.hover_avg_price",
            "widget.prediction_market.book.hover_cum_qty",
            "widget.prediction_market.book.hover_cum_notional",
            "widget.prediction_market.book.hover_slippage",
        ];
        for (i, key) in lbl_keys.iter().enumerate() {
            self.hover_card.labels[i].sync_theme(ui.window, &theme, muted);
            self.hover_card.labels[i].set_text(ui.window, lang.text(key).as_str());
            self.hover_card.values[i].sync_theme(ui.window, &theme, theme.palette.text_primary);
        }
        self.hover_card.last_unit = None;
        let grp_sel = BOOK_GROUPING_MULTIPLIERS
            .iter()
            .position(|&m| m == config.book_grouping_mult)
            .unwrap_or(0);
        self.grouping_select.set_options(
            ui.window,
            build_grouping_options(self.last_tick_size, config.odds_unit),
            Some(grp_sel),
            &theme,
        );
        if let Some(cur_ov) = self.rendered_overlay.take() {
            self.set_overlay_state(ui, lang, cur_ov);
        }
        self.last_version = u64::MAX;
        self.last_mid_bits = u64::MAX;
        self.last_last_bits = u64::MAX;
        self.last_spread_bits = u64::MAX;
        self.last_chip_sig = [(false, false, i32::MIN); 3];
    }

    pub fn sync(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        snapshot: &GroupedBookSnapshot,
        config: &PredictionMarketTabConfig,
    ) {
        if self.rendered_overlay != Some(BookOverlayState::Ready) {
            return;
        }
        let theme = ui.theme.clone();
        self.set_mode(ui.window, &theme, config.book_mode);
        let grp_sel = BOOK_GROUPING_MULTIPLIERS
            .iter()
            .position(|&m| m == config.book_grouping_mult)
            .unwrap_or(0);
        let unit_changed = self.last_unit != config.odds_unit;
        if self.last_tick_size != snapshot.tick_size || unit_changed {
            self.last_tick_size = snapshot.tick_size;
            self.last_grp_sel = grp_sel;
            self.grouping_select.set_options(
                ui.window,
                build_grouping_options(snapshot.tick_size, config.odds_unit),
                Some(grp_sel),
                &theme,
            );
        } else if self.last_grp_sel != grp_sel {
            self.last_grp_sel = grp_sel;
            self.grouping_select
                .set_selected(ui.window, Some(grp_sel), &theme);
        }

        let asks_rect = ui.window.node_screen_rect(self.asks.slot);
        let bids_rect = ui.window.node_screen_rect(self.bids.slot);
        let asks_rect_changed = !rects_close(asks_rect, self.asks.last_rect);
        let bids_rect_changed = !rects_close(bids_rect, self.bids.last_rect);
        let scroll_dirty =
            self.asks.scroll_dirty.replace(false) || self.bids.scroll_dirty.replace(false);
        let rect_changed = asks_rect_changed || bids_rect_changed;

        let data_changed = self.last_version != snapshot.version || unit_changed;
        if !rect_changed && !scroll_dirty && !data_changed {
            return;
        }
        self.last_version = snapshot.version;
        self.last_unit = config.odds_unit;

        if data_changed {
            let chip_keys = [
                "widget.prediction_market.book.slippage_1k",
                "widget.prediction_market.book.slippage_5k",
                "widget.prediction_market.book.slippage_25k",
            ];
            for i in 0..3 {
                let chip = snapshot.slippage.chips[i];
                let imp = chip.buy_impact_pp.unwrap_or(0.0);
                let sig = (
                    snapshot.is_empty,
                    chip.buy_fillable,
                    (imp * 10.0).round() as i32,
                );
                if self.last_chip_sig[i] != sig {
                    self.last_chip_sig[i] = sig;
                    let prefix = lang.text(chip_keys[i]);
                    let (txt, col) = if snapshot.is_empty {
                        (format_smolstr!("{prefix} --"), theme.palette.text_dim)
                    } else if chip.buy_fillable {
                        let col = if imp.abs() >= 3.0 {
                            theme.palette.warning
                        } else {
                            theme.palette.text_secondary
                        };
                        (format_smolstr!("{prefix} +{imp:.1}pp"), col)
                    } else {
                        let illiquid =
                            lang.text("widget.prediction_market.book.slippage_unfillable");
                        (format_smolstr!("{prefix} {illiquid}"), theme.palette.danger)
                    };
                    self.slippage_chips[i].set_color(ui.window, col);
                    self.slippage_chips[i].set_text(ui.window, txt.as_str());
                }
            }

            let wide_info = snapshot
                .headline
                .filter(|h| h.is_wide_spread)
                .and_then(|h| h.spread);
            match wide_info {
                Some(sp) => {
                    let sp_txt = format_odds(sp, OddsUnit::Percent);
                    let msg = lang
                        .translate()
                        .try_format(
                            "widget.prediction_market.book.wide_spread_warning",
                            &[("spread", &sp_txt)],
                        )
                        .unwrap_or(sp_txt);
                    self.wide_spread_badge
                        .set_content(ui.window, msg, BadgeTone::Warning, &theme);
                    if !self.wide_spread_shown {
                        self.wide_spread_shown = true;
                        let _ = ui.window.set_layout_style(
                            self.wide_spread_badge.root(),
                            LayoutStyle::default()
                                .row()
                                .align_center()
                                .height(px(18.0))
                                .padding(LogicalEdges::xy(px(5.0), px(0.0)))
                                .flex_shrink(0.0),
                        );
                    }
                }
                None => {
                    if self.wide_spread_shown {
                        self.wide_spread_shown = false;
                        let _ = ui.window.set_layout_style(
                            self.wide_spread_badge.root(),
                            LayoutStyle::default().display_none(),
                        );
                    }
                }
            }

            let mid_opt = snapshot.headline.map(|h| h.price).or(snapshot.mid);
            let mid_bits = mid_opt.map_or(u64::MAX - 1, f64::to_bits);
            if unit_changed || self.last_mid_bits != mid_bits {
                self.last_mid_bits = mid_bits;
                let mid_txt = mid_opt
                    .map(|m| format_odds(m, config.odds_unit))
                    .unwrap_or_else(|| SmolStr::new_static("--"));
                self.mid_price_text.set_text(ui.window, mid_txt.as_str());
            }

            let last_bits = snapshot.last_trade_price.map_or(u64::MAX - 1, f64::to_bits);
            if unit_changed || self.last_last_bits != last_bits {
                self.last_last_bits = last_bits;
                let last_txt = match snapshot.last_trade_price {
                    Some(lt) => format_smolstr!(
                        "{} {}",
                        lang.text("widget.prediction_market.book.last"),
                        format_odds(lt, config.odds_unit)
                    ),
                    None => SmolStr::new_static(""),
                };
                self.last_price_text.set_text(ui.window, last_txt.as_str());
            }

            let spread_bits = snapshot.spread.map_or(u64::MAX - 1, f64::to_bits);
            if unit_changed || self.last_spread_bits != spread_bits {
                self.last_spread_bits = spread_bits;
                let spread_txt = match snapshot.spread {
                    Some(sp) => {
                        let s = format_odds(sp, config.odds_unit);
                        lang.translate()
                            .try_format("widget.prediction_market.book.spread", &[("spread", &s)])
                            .unwrap_or(s)
                    }
                    None => SmolStr::new_static(""),
                };
                self.spread_text.set_text(ui.window, spread_txt.as_str());
            }
        }

        let dpr = ui.window.scale().value().max(1.0);
        let inset = snap_hairline_px(1.0, dpr) / dpr;
        let reduce_motion = theme.config.reduce_motion || ui.window.reduce_motion();

        sync_book_side_list(
            ui,
            &mut self.asks,
            &snapshot.asks,
            BookSideSyncParams {
                unit: config.odds_unit,
                inset,
                slot_rect: asks_rect,
                rect_changed: asks_rect_changed,
                data_changed,
                scroll_dirty,
                reduce_motion,
            },
        );
        sync_book_side_list(
            ui,
            &mut self.bids,
            &snapshot.bids,
            BookSideSyncParams {
                unit: config.odds_unit,
                inset,
                slot_rect: bids_rect,
                rect_changed: bids_rect_changed,
                data_changed,
                scroll_dirty,
                reduce_motion,
            },
        );
    }

    pub fn handle_hover(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        snapshot: &GroupedBookSnapshot,
        unit: OddsUnit,
        input: BookHoverInput,
    ) -> Option<f64> {
        let shown = if input.is_ask {
            self.asks.shown
        } else {
            self.bids.shown
        };
        let levels = if input.is_ask {
            &snapshot.asks
        } else {
            &snapshot.bids
        };
        if !shown || !input.cursor.is_finite() {
            self.hide_hover(window, theme);
            return None;
        }
        let Some(level) = levels.get(input.row_index) else {
            self.hide_hover(window, theme);
            return None;
        };
        let Some(summary) = snapshot.hover_summary(input.is_ask, input.row_index) else {
            self.hide_hover(window, theme);
            return None;
        };

        let next_active = ActiveBookHover {
            is_ask: input.is_ask,
            rank: input.row_index,
            price_bits: input.price_bits,
        };
        let same_content = self.hover_card.active == Some(next_active)
            && self.hover_card.last_snapshot_version == snapshot.version
            && self.hover_card.last_unit == Some(unit);

        if !same_content {
            let side_col = theme.market_color(!input.is_ask);
            let vwap_txt = format_odds(summary.vwap, unit);
            self.hover_card.values[0].set_color(window, side_col);
            self.hover_card.values[0].set_text(window, vwap_txt.as_str());
            let qty_txt = format_compact_qty(summary.cum_qty);
            self.hover_card.values[1].set_text(window, qty_txt.as_str());
            let not_txt = format_compact_usd(summary.cum_notional);
            self.hover_card.values[2].set_text(window, not_txt.as_str());
            let slip_txt = match summary.slippage_pp {
                Some(pp) => format_smolstr!("{pp:+.2}pp"),
                None => SmolStr::new_static("--"),
            };
            self.hover_card.values[3].set_text(window, slip_txt.as_str());
            self.hover_card.active = Some(next_active);
            self.hover_card.last_snapshot_version = snapshot.version;
            self.hover_card.last_unit = Some(unit);
        }

        self.hover_card
            .handle
            .show_at_point(window, input.cursor, None, theme);
        Some(level.price_f64)
    }

    pub fn handle_hover_move(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        snapshot: &GroupedBookSnapshot,
        unit: OddsUnit,
        input: BookHoverInput,
    ) -> bool {
        if !input.cursor.is_finite() {
            return false;
        }
        let expected = ActiveBookHover {
            is_ask: input.is_ask,
            rank: input.row_index,
            price_bits: input.price_bits,
        };
        if self.hover_card.handle.is_visible()
            && self.hover_card.active == Some(expected)
            && self.hover_card.last_snapshot_version == snapshot.version
            && self.hover_card.last_unit == Some(unit)
        {
            self.hover_card.handle.move_to(window, input.cursor, theme);
            return true;
        }
        false
    }

    pub fn hide_hover_for_side(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        is_ask: bool,
    ) -> bool {
        let other_hovered = if is_ask {
            self.bids.list.hovered_index().is_some()
        } else {
            self.asks.list.hovered_index().is_some()
        };
        if other_hovered {
            return false;
        }
        if self.hover_card.active.is_some_and(|a| a.is_ask != is_ask) {
            return false;
        }
        self.hide_hover(window, theme);
        true
    }

    pub fn hide_hover(&mut self, window: &mut Window, theme: &Theme) {
        self.hover_card.active = None;
        self.hover_card.handle.hide(window, theme);
    }

    pub fn unmount(&mut self, window: &mut Window) {
        self.suspend_loading(window);
        let _ = self.grouping_select.close(window);
        self.hover_card.active = None;
        self.hover_card.handle.unmount(window);
    }
}

fn mount_side_list<const IS_ASK: bool>(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    a11y_label: SmolStr,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
) -> BookSideList<IS_ASK> {
    let slot = ui.mount_box(parent, side_slot_layout(true), VisualStyle::default());

    let prev_rect = Rc::new(Cell::new([0.0f32; 4]));
    let a_lay = Rc::clone(actions);
    let d_lay = dispatcher.clone();
    ui.window.on_layout_change(slot, move |geom, _| {
        let x = geom.world_rect.origin.x.0;
        let y = geom.world_rect.origin.y.0;
        let w = geom.world_rect.size.width.0;
        let h = geom.world_rect.size.height.0;
        if x.is_finite() && y.is_finite() && w.is_finite() && h.is_finite() && w > 1.0 && h > 1.0 {
            let prev = prev_rect.get();
            if (x - prev[0]).abs() > 0.25
                || (y - prev[1]).abs() > 0.25
                || (w - prev[2]).abs() > 0.25
                || (h - prev[3]).abs() > 0.25
            {
                prev_rect.set([x, y, w, h]);
                push_action(&a_lay, &d_lay, ViewAction::BookListResized);
            }
        }
    });

    let scroll_dirty = Rc::new(Cell::new(false));
    let sd_cb = Rc::clone(&scroll_dirty);
    let a_sc = Rc::clone(actions);
    let d_sc = dispatcher.clone();

    let a_hv = Rc::clone(actions);
    let d_hv = dispatcher.clone();
    let a_hm = Rc::clone(actions);
    let d_hm = dispatcher.clone();

    let direction = if IS_ASK {
        StackDirection::BottomUp
    } else {
        StackDirection::TopDown
    };
    let list = VirtualList::<u64, BookRowSlot<IS_ASK>>::mount(
        ui,
        slot,
        VirtualListConfig::<u64>::new(a11y_label)
            .direction(direction)
            .extent(RowExtent::Uniform(BOOK_ROW_H_PX))
            .overscan(0)
            .hover_overlay(HoverOverlay::None)
            .on_scroll(move |_| {
                sd_cb.set(true);
                push_action(&a_sc, &d_sc, ViewAction::BookListResized);
            })
            .on_hover(move |hovered| match hovered {
                Some(ev) => {
                    push_action(
                        &a_hv,
                        &d_hv,
                        ViewAction::BookHover {
                            is_ask: IS_ASK,
                            row_index: ev.row_index,
                            price_bits: *ev.key,
                            cursor: ev.cursor,
                        },
                    );
                }
                None => {
                    push_action(&a_hv, &d_hv, ViewAction::BookHoverLeave { is_ask: IS_ASK });
                }
            })
            .on_hover_move(move |ev| {
                push_action(
                    &a_hm,
                    &d_hm,
                    ViewAction::BookHoverMove {
                        is_ask: IS_ASK,
                        row_index: ev.row_index,
                        price_bits: *ev.key,
                        cursor: ev.cursor,
                    },
                );
            }),
    );

    BookSideList {
        slot,
        list,
        keys_scratch: Vec::new(),
        scroll_dirty,
        shown: true,
        last_rect: LogicalRect::ZERO,
    }
}

struct BookSideSyncParams {
    unit: OddsUnit,
    inset: f32,
    slot_rect: LogicalRect,
    rect_changed: bool,
    data_changed: bool,
    scroll_dirty: bool,
    reduce_motion: bool,
}

fn sync_book_side_list<const IS_ASK: bool>(
    ui: &mut UiContext<'_>,
    side: &mut BookSideList<IS_ASK>,
    all_levels: &[GroupedBookLevel],
    params: BookSideSyncParams,
) {
    let prev_rect = side.last_rect;
    side.last_rect = params.slot_rect;
    if !side.shown || all_levels.is_empty() {
        side.keys_scratch.clear();
        side.list.clear_content(ui.window);
        return;
    }

    let mut bind_ctx = BookBindCtx {
        unit: params.unit,
        inset: params.inset,
        rect_changed: params.rect_changed,
        reduce_motion: params.reduce_motion,
    };
    let same_height = (params.slot_rect.size.height.0 - prev_rect.size.height.0).abs() <= 0.05;
    if !params.data_changed
        && !params.scroll_dirty
        && same_height
        && side.list.row_count() == all_levels.len()
        && !side.list.visible_range().is_empty()
    {
        side.list
            .rebind_visible(ui, |idx| &all_levels[idx], &mut bind_ctx);
        return;
    }

    side.keys_scratch.clear();
    side.keys_scratch.reserve(all_levels.len());
    for lvl in all_levels {
        side.keys_scratch.push(lvl.price_f64.to_bits());
    }

    side.list.sync_uniform(
        ui,
        &side.keys_scratch,
        |idx| &all_levels[idx],
        &mut bind_ctx,
    );
}

fn visible_rows_for_side<const IS_ASK: bool>(side: &BookSideList<IS_ASK>) -> Vec<[NodeId; 3]> {
    if !side.shown {
        return Vec::new();
    }
    let range = side.list.visible_range();
    let eff_h = side.list.effective_row_height().max(1.0);
    let vp_h = side.list.viewport_height();
    let full_cap = if vp_h.is_finite() && vp_h > 1.0 {
        (vp_h / eff_h).floor().max(1.0) as usize
    } else {
        range.len()
    };
    let count = range.len().min(full_cap);
    (0..count)
        .filter_map(|vi| {
            let s = side.list.slot_for_visible(vi)?;
            Some([s.price_text.node(), s.size_text.node(), s.total_text.node()])
        })
        .collect()
}

fn mount_mode_segmented(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    lang: &LanguageState,
    active_mode: BookMode,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
) -> (SegmentedControlHandle, [MarketModeGlyphHandle; 3]) {
    let keys = [
        "widget.prediction_market.book_all",
        "widget.prediction_market.book_bids",
        "widget.prediction_market.book_asks",
    ];
    let opts: Vec<SegmentedOption> = keys
        .iter()
        .map(|&k| {
            let lbl = lang.text(k);
            SegmentedOption::new(k, lbl.clone()).tooltip(lbl)
        })
        .collect();
    let a = Rc::clone(actions);
    let d = dispatcher.clone();
    let (handle, glyphs) = SegmentedControl::new(opts, mode_index(active_mode))
        .size(ControlSize::Xs)
        .a11y_label(lang.text("widget.prediction_market.tab_book"))
        .mount_custom_with(
            ui,
            parent,
            |ctx, btn, idx, active| {
                let kind = match idx {
                    1 => MarketModeGlyphKind::UpOnly,
                    2 => MarketModeGlyphKind::DownOnly,
                    _ => MarketModeGlyphKind::OrderBookBoth,
                };
                MarketModeGlyph::new(kind).active(active).mount(ctx, btn)
            },
            move |idx| {
                push_action(&a, &d, ViewAction::SelectBookMode(mode_from_index(idx)));
            },
        );
    (handle, [glyphs[0], glyphs[1], glyphs[2]])
}

fn mount_book_hover_card(ui: &mut UiContext<'_>, lang: &LanguageState) -> BookHoverCardState {
    let theme = ui.theme.clone();
    let sp = theme.spacing;
    let p = theme.palette;
    let keys = [
        "widget.prediction_market.book.hover_avg_price",
        "widget.prediction_market.book.hover_cum_qty",
        "widget.prediction_market.book.hover_cum_notional",
        "widget.prediction_market.book.hover_slippage",
    ];
    let mut built_labels = Vec::with_capacity(4);
    let mut built_values = Vec::with_capacity(4);
    let handle = HoverCard::cursor_follow()
        .width(px(BOOK_HOVER_CARD_W_PX))
        .padding(LogicalEdges::xy(sp.md, sp.xs))
        .mount_persistent(ui, |ctx, root| {
            for &key in &keys {
                let row = ctx.mount_box(
                    root,
                    LayoutStyle::default()
                        .row()
                        .width_percent(1.0)
                        .height(px(18.0))
                        .align_center()
                        .justify_between()
                        .gap(sp.xs, px(0.0)),
                    VisualStyle::default(),
                );
                ctx.window.set_pointer_transparent(row, true);
                let l_txt = lang.text(key);
                let lbl =
                    RetainedText::new(RetainedTextMode::FixedBox, TextRole::Meta, p.text_muted)
                        .align(TextAlign::Start)
                        .wrap(TextWrap::NoWrap)
                        .overflow(TextOverflow::Clip)
                        .layout(LayoutStyle::default().width(px(96.0)).flex_shrink(0.0))
                        .mount(ctx, row, l_txt.as_str());
                let val = RetainedText::new(
                    RetainedTextMode::FixedBox,
                    TextRole::NumericCompact,
                    p.text_primary,
                )
                .align(TextAlign::End)
                .wrap(TextWrap::NoWrap)
                .overflow(TextOverflow::Clip)
                .layout(
                    LayoutStyle::default()
                        .flex_grow(1.0)
                        .flex_basis(px(0.0))
                        .min_width(px(0.0)),
                )
                .mount(ctx, row, "--");
                built_labels.push(lbl);
                built_values.push(val);
            }
        });
    let labels = built_labels
        .try_into()
        .expect("4 book hover card label slots");
    let values = built_values
        .try_into()
        .expect("4 book hover card value slots");
    BookHoverCardState {
        handle,
        labels,
        values,
        active: None,
        last_snapshot_version: u64::MAX,
        last_unit: None,
    }
}

fn build_grouping_options(tick_size: Decimal, unit: OddsUnit) -> Vec<SelectOption> {
    let base = if tick_size > Decimal::ZERO {
        tick_size.normalize()
    } else {
        Decimal::new(1, 2)
    };
    BOOK_GROUPING_MULTIPLIERS
        .iter()
        .map(|&mult| {
            let step = base.saturating_mul(Decimal::from(mult)).normalize();
            let step_f = step.to_f64().unwrap_or(0.01);
            let lbl = match unit {
                OddsUnit::Cents => format_smolstr!("{:.1}¢", step_f * 100.0),
                OddsUnit::Percent | OddsUnit::Decimal | OddsUnit::American => {
                    format_smolstr!("{:.1}%", step_f * 100.0)
                }
            };
            SelectOption::new(format_smolstr!("{mult}"), lbl)
        })
        .collect()
}

const fn mode_index(mode: BookMode) -> usize {
    match mode {
        BookMode::Both => 0,
        BookMode::BidsOnly => 1,
        BookMode::AsksOnly => 2,
    }
}

const fn mode_from_index(idx: usize) -> BookMode {
    match idx {
        1 => BookMode::BidsOnly,
        2 => BookMode::AsksOnly,
        _ => BookMode::Both,
    }
}

fn rects_close(a: LogicalRect, b: LogicalRect) -> bool {
    (a.origin.x.0 - b.origin.x.0).abs() <= 0.25
        && (a.origin.y.0 - b.origin.y.0).abs() <= 0.25
        && (a.size.width.0 - b.size.width.0).abs() <= 0.25
        && (a.size.height.0 - b.size.height.0).abs() <= 0.25
}

fn book_content_host_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .column()
        .fill()
        .min_size(px(0.0), px(0.0))
        .overflow_hidden();
    if shown { base } else { base.display_none() }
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

fn book_header_layout() -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .height(px(BOOK_HEADER_H_PX))
        .flex_shrink(0.0)
        .padding(LogicalEdges::xy(px(8.0), px(0.0)))
        .align_center()
        .gap(px(4.0), px(0.0))
        .overflow_hidden()
}

fn book_row_inner_layout() -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .fill()
        .padding(LogicalEdges::xy(px(8.0), px(0.0)))
        .align_center()
        .gap(px(4.0), px(0.0))
}

fn price_col_layout() -> LayoutStyle {
    LayoutStyle::default()
        .flex_grow(1.1)
        .flex_basis(px(0.0))
        .min_width(px(0.0))
        .height(px(15.0))
}

fn size_col_layout() -> LayoutStyle {
    LayoutStyle::default()
        .flex_grow(1.0)
        .flex_basis(px(0.0))
        .min_width(px(0.0))
        .height(px(15.0))
}

fn total_col_layout() -> LayoutStyle {
    LayoutStyle::default()
        .flex_grow(1.0)
        .flex_basis(px(0.0))
        .min_width(px(0.0))
        .height(px(15.0))
}

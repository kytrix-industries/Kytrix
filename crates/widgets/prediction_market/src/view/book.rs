use std::{cell::Cell, rc::Rc};

use data_core::decimal::Decimal;
use rust_decimal::prelude::ToPrimitive as _;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    animation::{PropertyKind, SpringConfig, TransitionCurve},
    app::Window,
    color::Color,
    controls::{
        button::{Button, ButtonTone, SegmentedControl, SegmentedControlHandle, SegmentedOption},
        feedback::{Badge, BadgeHandle, BadgeTone, BrandLoader},
        overlay::{HoverCard, PersistentHoverCardHandle},
        pane::PaneToolbar,
        scrollbar::{OverlayScrollbar, OverlayScrollbarHandle},
        select::{Select, SelectHandle, SelectOption},
        virtual_list::KeyedSlotPool,
    },
    finance::mode_glyph::{MarketModeGlyph, MarketModeGlyphHandle, MarketModeGlyphKind},
    interaction::{EventPhase, PopupAlign, PopupSide, Propagation, RoutedEvent},
    kit::{
        context::UiContext,
        icon::IconName,
        surface::{EmptyState, Separator},
    },
    math::{LogicalEdges, LogicalPoint, LogicalRect, clamp_f32, px, snap_hairline_px},
    runtime::types::Dispatcher,
    style::{GradientKind, GradientStyle, LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextOverflow, TextStyle, TextWrap},
    theme::{ControlSize, TextRole, Theme},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::{
    config::{BOOK_GROUPING_MULTIPLIERS, BookMode, OddsUnit, PredictionMarketTabConfig},
    math::{format_compact_qty, format_compact_usd, format_odds},
    store::{GroupedBookLevel, GroupedBookSnapshot},
    view::{
        actions::{ActionSink, ViewAction, push_action},
        text_sync::{FixedBoxText, MAX_VIRTUAL_POOL_SLOTS, effective_row_height},
    },
};

const BOOK_HEADER_H_PX: f32 = 24.0;
const BOOK_ROW_H_PX: f32 = 22.0;
const BOOK_MID_H_PX: f32 = 26.0;
const BOOK_SLIPPAGE_H_PX: f32 = 24.0;
const BOOK_HOVER_CARD_W_PX: f32 = 216.0;
const DEPTH_SPRING_STIFFNESS: f64 = 340.0;
const DEPTH_SPRING_MIN_DELTA_PX: f32 = 4.0;
const DEPTH_SNAP_DEADBAND_PX: f32 = 0.25;

fn depth_bar_spring() -> TransitionCurve {
    let mut cfg = SpringConfig::critical(DEPTH_SPRING_STIFFNESS, 1.0);
    cfg.rest_displacement = 0.35;
    cfg.rest_velocity = 4.0;
    TransitionCurve::Spring(cfg)
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum BookOverlayState {
    #[default]
    Loading,
    Ready,
    Empty,
    NoOrderBook,
    Error(SmolStr),
}

struct BookRowSlot {
    bar_node: NodeId,
    row_node: NodeId,
    price_text: FixedBoxText,
    size_text: FixedBoxText,
    total_text: FixedBoxText,
    active: bool,
    bar_visible: bool,
    last_translate_y: f32,
    last_bar_x: f32,
    last_bar_w: f32,
    last_bar_y: f32,
    last_bar_h: f32,
    last_price_bits: u64,
    last_qty_bits: u64,
    last_cum_bits: u64,
    last_unit: Option<OddsUnit>,
}

struct BookSidePool {
    is_ask: bool,
    slot: NodeId,
    bars_layer: NodeId,
    rows_layer: NodeId,
    rows: Vec<BookRowSlot>,
    pool: KeyedSlotPool<Decimal>,
    last_visible_prices: Vec<Decimal>,
    scrollbar: OverlayScrollbarHandle,
    last_sb_state: (f32, f32, f32),
    row_h_cell: Rc<Cell<f32>>,
    scroll_offset: usize,
    visible_count: usize,
    shown: bool,
    last_rect: LogicalRect,
}

struct BookHoverCardState {
    handle: PersistentHoverCardHandle,
    labels: [FixedBoxText; 4],
    values: [FixedBoxText; 4],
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
    slippage_chips: [FixedBoxText; 3],
    wide_spread_badge: BadgeHandle,
    wide_spread_shown: bool,
    header_price: FixedBoxText,
    header_size: FixedBoxText,
    header_total: FixedBoxText,
    body_stack: NodeId,
    asks: BookSidePool,
    mid_divider_top: NodeId,
    mid_price_text: FixedBoxText,
    last_price_text: FixedBoxText,
    spread_text: FixedBoxText,
    mid_divider_bottom: NodeId,
    bids: BookSidePool,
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
        let chip_ts = book_chip_style(&theme, p.text_secondary);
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
            let txt_n = ui.mount_text_styled(
                chip_box,
                SmolStr::new_static("--"),
                chip_ts.clone(),
                LayoutStyle::default().width_percent(1.0),
            );
            FixedBoxText::new(txt_n, SmolStr::new_static("--"), &chip_ts)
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
        let h_start = book_header_ts(&theme, TextAlign::Start);
        let h_end = book_header_ts(&theme, TextAlign::End);
        let p_lbl = lang.text("widget.prediction_market.book_price");
        let s_lbl = lang.text("widget.prediction_market.book_size");
        let t_lbl = lang.text("widget.prediction_market.book_total");
        let hp_n =
            ui.mount_text_styled(hdr_row, p_lbl.clone(), h_start.clone(), price_col_layout());
        let hs_n = ui.mount_text_styled(hdr_row, s_lbl.clone(), h_end.clone(), size_col_layout());
        let ht_n = ui.mount_text_styled(hdr_row, t_lbl.clone(), h_end.clone(), total_col_layout());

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

        let asks = mount_side_pool(ui, body_stack, true, &actions, &dispatcher);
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
        let mid_ts = book_mid_ts(&theme, p.text_primary);
        let mid_n = ui.mount_text_styled(
            mid_bar,
            SmolStr::new_static("--"),
            mid_ts.clone(),
            LayoutStyle::default().width(px(62.0)).flex_shrink(0.0),
        );
        let last_ts = book_meta_ts(&theme, TextAlign::Center);
        let last_n = ui.mount_text_styled(
            mid_bar,
            SmolStr::new_static(""),
            last_ts.clone(),
            LayoutStyle::default()
                .flex_grow(1.0)
                .flex_basis(px(0.0))
                .min_width(px(0.0))
                .overflow_hidden(),
        );
        let spread_ts = book_meta_ts(&theme, TextAlign::End);
        let spread_n = ui.mount_text_styled(
            mid_bar,
            SmolStr::new_static(""),
            spread_ts.clone(),
            LayoutStyle::default().width(px(88.0)).flex_shrink(0.0),
        );

        let mid_divider_bottom = ui.mount_box(
            body_stack,
            divider_layout(true),
            VisualStyle::default().with_background(p.divider),
        );

        let bids = mount_side_pool(ui, body_stack, false, &actions, &dispatcher);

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
            header_price: FixedBoxText::new(hp_n, p_lbl, &h_start),
            header_size: FixedBoxText::new(hs_n, s_lbl, &h_end),
            header_total: FixedBoxText::new(ht_n, t_lbl, &h_end),
            body_stack,
            asks,
            mid_divider_top,
            mid_price_text: FixedBoxText::new(mid_n, SmolStr::new_static("--"), &mid_ts),
            last_price_text: FixedBoxText::new(last_n, SmolStr::new_static(""), &last_ts),
            spread_text: FixedBoxText::new(spread_n, SmolStr::new_static(""), &spread_ts),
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
        let dpr = window.scale().value().max(1.0);
        let inset = snap_hairline_px(1.0, dpr) / dpr;
        !rects_close(asks_rect, self.asks.last_rect)
            || !rects_close(bids_rect, self.bids.last_rect)
            || side_bar_alignment_stale(window, &self.asks, inset)
            || side_bar_alignment_stale(window, &self.bids, inset)
    }

    pub const fn header_nodes(&self) -> [NodeId; 3] {
        [
            self.header_price.node(),
            self.header_size.node(),
            self.header_total.node(),
        ]
    }

    pub fn visible_side_rows(&self, is_ask: bool) -> Vec<[NodeId; 3]> {
        let pool = if is_ask { &self.asks } else { &self.bids };
        pool.pool
            .bindings()
            .iter()
            .filter_map(|b| {
                let s = pool.rows.get(b.slot)?;
                s.active
                    .then_some([s.price_text.node(), s.size_text.node(), s.total_text.node()])
            })
            .collect()
    }

    pub fn side_bar_and_row(&self, is_ask: bool, vis_idx: usize) -> Option<(NodeId, NodeId)> {
        let pool = if is_ask { &self.asks } else { &self.bids };
        let b = pool.pool.bindings().get(vis_idx)?;
        let s = pool.rows.get(b.slot)?;
        s.active.then_some((s.bar_node, s.row_node))
    }

    pub fn side_scrollbar(&self, is_ask: bool) -> &OverlayScrollbarHandle {
        if is_ask {
            &self.asks.scrollbar
        } else {
            &self.bids.scrollbar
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
        let pool = if is_ask { &self.asks } else { &self.bids };
        if !pool.shown {
            return 0;
        }
        let h = window.node_screen_rect(pool.slot).size.height.0;
        let eff_h = pool.row_h_cell.get().max(1.0);
        if h.is_finite() && h > 1.0 {
            ((h / eff_h).floor() as usize).clamp(1, MAX_VIRTUAL_POOL_SLOTS)
        } else {
            12
        }
    }

    pub fn required_window_rows(&self, window: &Window) -> usize {
        self.window_rows_for_side(true, window)
            .max(self.window_rows_for_side(false, window))
    }

    pub fn scroll_side_by(
        &mut self,
        is_ask: bool,
        delta_y: f32,
        total_levels: usize,
        window: &Window,
    ) {
        let cap = self.window_rows_for_side(is_ask, window);
        let max_off = total_levels.saturating_sub(cap);
        let pool = if is_ask {
            &mut self.asks
        } else {
            &mut self.bids
        };
        let step = if delta_y > 0.0 { 1isize } else { -1isize };
        let signed = if is_ask { -step } else { step };
        let next = (pool.scroll_offset as isize + signed).clamp(0, max_off as isize) as usize;
        if pool.scroll_offset != next {
            pool.scroll_offset = next;
            self.last_version = u64::MAX;
        }
    }

    pub fn set_side_scroll(
        &mut self,
        is_ask: bool,
        row: usize,
        total_levels: usize,
        window: &Window,
    ) {
        let cap = self.window_rows_for_side(is_ask, window);
        let max_off = total_levels.saturating_sub(cap);
        let pool = if is_ask {
            &mut self.asks
        } else {
            &mut self.bids
        };
        let next = row.min(max_off);
        if pool.scroll_offset != next {
            pool.scroll_offset = next;
            self.last_version = u64::MAX;
        }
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
                self.asks.scrollbar.sync(window, 0.0, 0.0, 0.0);
            }
        }
        if self.bids.shown != show_bids {
            self.bids.shown = show_bids;
            let _ = window.set_layout_style(self.bids.slot, side_slot_layout(show_bids));
            let _ = window.set_layout_style(self.mid_divider_bottom, divider_layout(show_bids));
            if !show_bids {
                self.bids.scrollbar.sync(window, 0.0, 0.0, 0.0);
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
        self.asks.scrollbar.sync_theme(ui.window, &theme);
        self.bids.scrollbar.sync_theme(ui.window, &theme);
        self.hover_card.handle.apply_theme(ui.window, &theme);
        self.mode_seg.sync_theme(ui.window, &theme);
        for (idx, glyph) in self.mode_glyphs.iter_mut().enumerate() {
            glyph.sync(ui.window, &theme, idx == mode_index(self.active_mode));
        }
        self.header_price.invalidate_style();
        self.header_size.invalidate_style();
        self.header_total.invalidate_style();
        self.header_price.sync_styled(
            ui.window,
            lang.text("widget.prediction_market.book_price"),
            book_header_ts(&theme, TextAlign::Start),
        );
        self.header_size.sync_styled(
            ui.window,
            lang.text("widget.prediction_market.book_size"),
            book_header_ts(&theme, TextAlign::End),
        );
        self.header_total.sync_styled(
            ui.window,
            lang.text("widget.prediction_market.book_total"),
            book_header_ts(&theme, TextAlign::End),
        );
        let ask_bar_vis = depth_bar_visual(theme.market_color(false));
        let bid_bar_vis = depth_bar_visual(theme.market_color(true));
        for s in &mut self.asks.rows {
            let _ = ui.window.set_visual_style(s.bar_node, ask_bar_vis.clone());
            s.price_text.invalidate_style();
            s.size_text.invalidate_style();
            s.total_text.invalidate_style();
            s.last_unit = None;
        }
        for s in &mut self.bids.rows {
            let _ = ui.window.set_visual_style(s.bar_node, bid_bar_vis.clone());
            s.price_text.invalidate_style();
            s.size_text.invalidate_style();
            s.total_text.invalidate_style();
            s.last_unit = None;
        }
        let lbl_keys = [
            "widget.prediction_market.book.hover_avg_price",
            "widget.prediction_market.book.hover_cum_qty",
            "widget.prediction_market.book.hover_cum_notional",
            "widget.prediction_market.book.hover_slippage",
        ];
        let lbl_ts = book_header_ts(&theme, TextAlign::Start);
        for (i, key) in lbl_keys.iter().enumerate() {
            self.hover_card.labels[i].invalidate_style();
            self.hover_card.labels[i].sync_styled(ui.window, lang.text(key), lbl_ts.clone());
            self.hover_card.values[i].invalidate_style();
        }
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
        let dpr = ui.window.scale().value().max(1.0);
        let inset = snap_hairline_px(1.0, dpr) / dpr;
        let rect_changed = !rects_close(asks_rect, self.asks.last_rect)
            || !rects_close(bids_rect, self.bids.last_rect)
            || side_bar_alignment_stale(ui.window, &self.asks, inset)
            || side_bar_alignment_stale(ui.window, &self.bids, inset);

        if !rect_changed && self.last_version == snapshot.version && !unit_changed {
            return;
        }
        self.last_version = snapshot.version;
        self.last_unit = config.odds_unit;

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
                    let illiquid = lang.text("widget.prediction_market.book.slippage_unfillable");
                    (format_smolstr!("{prefix} {illiquid}"), theme.palette.danger)
                };
                self.slippage_chips[i].sync_styled(ui.window, txt, book_chip_style(&theme, col));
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
            self.mid_price_text.sync_styled(
                ui.window,
                mid_txt,
                book_mid_ts(&theme, theme.palette.text_primary),
            );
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
            self.last_price_text.sync_styled(
                ui.window,
                last_txt,
                book_meta_ts(&theme, TextAlign::Center),
            );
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
            self.spread_text.sync_styled(
                ui.window,
                spread_txt,
                book_meta_ts(&theme, TextAlign::End),
            );
        }

        sync_book_side_pool(ui, &mut self.asks, &snapshot.asks, config.odds_unit);
        sync_book_side_pool(ui, &mut self.bids, &snapshot.bids, config.odds_unit);
        let _ = self.body_stack;
    }

    pub fn handle_hover(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        snapshot: &GroupedBookSnapshot,
        unit: OddsUnit,
        is_ask: bool,
        position: LogicalPoint,
    ) -> Option<f64> {
        let pool = if is_ask { &self.asks } else { &self.bids };
        if !pool.shown || pool.visible_count == 0 {
            self.hide_hover(window, theme);
            return None;
        }
        let rect = window.node_screen_rect(pool.slot);
        if !(rect.size.width.0.is_finite()
            && rect.size.width.0 > 1.0
            && rect.size.height.0.is_finite()
            && rect.size.height.0 > 1.0)
        {
            self.hide_hover(window, theme);
            return None;
        }
        let eff_h = pool.row_h_cell.get().max(1.0);
        let slot_f = if is_ask {
            ((rect.origin.y.0 + rect.size.height.0) - position.y.0) / eff_h
        } else {
            (position.y.0 - rect.origin.y.0) / eff_h
        };
        if !(slot_f.is_finite() && slot_f >= 0.0) {
            self.hide_hover(window, theme);
            return None;
        }
        let vis_idx = slot_f.floor() as usize;
        if vis_idx >= pool.visible_count {
            self.hide_hover(window, theme);
            return None;
        }
        let rank = pool.scroll_offset + vis_idx;
        let summary = snapshot.hover_summary(is_ask, rank)?;
        let levels = if is_ask {
            &snapshot.asks
        } else {
            &snapshot.bids
        };
        let level_price = levels.get(rank).map(|l| l.price_f64);

        let side_col = theme.market_color(!is_ask);
        let vwap_ts = book_numeric_ts(theme, side_col, TextAlign::End);
        let prim_ts = book_numeric_ts(theme, theme.palette.text_primary, TextAlign::End);
        self.hover_card.values[0].sync_styled(window, format_odds(summary.vwap, unit), vwap_ts);
        self.hover_card.values[1].sync_styled(
            window,
            format_compact_qty(summary.cum_qty),
            prim_ts.clone(),
        );
        self.hover_card.values[2].sync_styled(
            window,
            format_compact_usd(summary.cum_notional),
            prim_ts.clone(),
        );
        let slip_txt = match summary.slippage_pp {
            Some(pp) => format_smolstr!("{pp:+.2}pp"),
            None => SmolStr::new_static("--"),
        };
        self.hover_card.values[3].sync_styled(window, slip_txt, prim_ts);

        let anchor_row = pool
            .pool
            .bindings()
            .get(vis_idx)
            .and_then(|b| pool.rows.get(b.slot))
            .map(|s| s.row_node);
        if let Some(anchor) = anchor_row {
            self.hover_card.handle.show_anchored(window, anchor, theme);
        }
        level_price
    }

    pub fn hide_hover(&mut self, window: &mut Window, theme: &Theme) {
        self.hover_card.handle.hide(window, theme);
    }

    pub fn unmount(&mut self, window: &mut Window) {
        self.suspend_loading(window);
        let _ = self.grouping_select.close(window);
        self.hover_card.handle.unmount(window);
    }
}

fn mount_side_pool(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    is_ask: bool,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
) -> BookSidePool {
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

    let a_t = Rc::clone(actions);
    let d_t = dispatcher.clone();
    ui.window
        .on_event(slot, EventPhase::Target, move |ev, _| match ev.event {
            RoutedEvent::PointerMove { position, .. }
            | RoutedEvent::PointerEnter { position, .. } => {
                push_action(&a_t, &d_t, ViewAction::BookHover { is_ask, position });
                Propagation::Continue
            }
            RoutedEvent::PointerLeave => {
                push_action(&a_t, &d_t, ViewAction::BookHoverLeave);
                Propagation::Continue
            }
            RoutedEvent::Scroll { delta_y, .. } if delta_y.is_finite() && delta_y != 0.0 => {
                push_action(&a_t, &d_t, ViewAction::BookScrollBy { is_ask, delta_y });
                Propagation::Stop
            }
            _ => Propagation::Continue,
        });
    let a_b = Rc::clone(actions);
    let d_b = dispatcher.clone();
    ui.window.on_event(slot, EventPhase::Bubble, move |ev, _| {
        if let RoutedEvent::Scroll { delta_y, .. } = ev.event
            && delta_y.is_finite()
            && delta_y != 0.0
        {
            push_action(&a_b, &d_b, ViewAction::BookScrollBy { is_ask, delta_y });
            return Propagation::Stop;
        }
        Propagation::Continue
    });

    let bars_layer = ui.mount_box(
        slot,
        LayoutStyle::default()
            .absolute()
            .inset_all(px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );
    ui.window.set_pointer_transparent(bars_layer, true);
    ui.set_a11y_hidden(bars_layer, true);

    let rows_layout = if is_ask {
        LayoutStyle::default()
            .column_reverse()
            .fill()
            .min_size(px(0.0), px(0.0))
            .overflow_hidden()
    } else {
        LayoutStyle::default()
            .column()
            .fill()
            .min_size(px(0.0), px(0.0))
            .overflow_hidden()
    };
    let rows_layer = ui.mount_box(slot, rows_layout, VisualStyle::default());
    ui.window.set_pointer_transparent(rows_layer, true);

    let eff_h = effective_row_height(BOOK_ROW_H_PX, ui.window.scale().value());
    let row_h_cell = Rc::new(Cell::new(eff_h));
    let row_h_cb = Rc::clone(&row_h_cell);
    let a_sb = Rc::clone(actions);
    let d_sb = dispatcher.clone();
    let scrollbar =
        OverlayScrollbar::vertical()
            .reversed(is_ask)
            .mount(ui, slot, move |next_off| {
                let rh = row_h_cb.get().max(1.0);
                let row = (next_off / rh).round().max(0.0) as usize;
                push_action(&a_sb, &d_sb, ViewAction::BookSetScroll { is_ask, row });
            });

    BookSidePool {
        is_ask,
        slot,
        bars_layer,
        rows_layer,
        rows: Vec::new(),
        pool: KeyedSlotPool::with_capacity(0),
        last_visible_prices: Vec::new(),
        scrollbar,
        last_sb_state: (f32::NAN, f32::NAN, f32::NAN),
        row_h_cell,
        scroll_offset: 0,
        visible_count: 0,
        shown: true,
        last_rect: LogicalRect::ZERO,
    }
}

fn ensure_book_side_slots(ui: &mut UiContext<'_>, pool: &mut BookSidePool, needed: usize) {
    let target = needed.min(MAX_VIRTUAL_POOL_SLOTS);
    if pool.rows.len() >= target {
        return;
    }
    let theme = ui.theme.clone();
    let side_col = theme.market_color(!pool.is_ask);
    let bar_vis = depth_bar_visual(side_col);
    let price_ts = book_numeric_ts(&theme, side_col, TextAlign::Start);
    let size_ts = book_numeric_ts(&theme, theme.palette.text_primary, TextAlign::End);
    let total_ts = book_numeric_ts(&theme, theme.palette.text_muted, TextAlign::End);

    while pool.rows.len() < target {
        let bar_node = ui.mount_box(
            pool.bars_layer,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .size(px(1.0), px(1.0)),
            bar_vis.clone(),
        );
        ui.window.set_pointer_transparent(bar_node, true);
        ui.set_a11y_hidden(bar_node, true);
        ui.window.set_motion_rect(bar_node, [0.0; 4]);
        ui.window
            .set_motion_scalar(bar_node, PropertyKind::Opacity, 0.0);

        let row_node = ui.mount_box(
            pool.rows_layer,
            book_row_layout(BOOK_ROW_H_PX),
            VisualStyle::default(),
        );
        ui.window.set_pointer_transparent(row_node, true);
        ui.window
            .set_motion_scalar(row_node, PropertyKind::Opacity, 0.0);
        ui.set_a11y_hidden(row_node, true);

        let pn = ui.mount_text_styled(
            row_node,
            SmolStr::new_static(""),
            price_ts.clone(),
            price_col_layout(),
        );
        let sn = ui.mount_text_styled(
            row_node,
            SmolStr::new_static(""),
            size_ts.clone(),
            size_col_layout(),
        );
        let tn = ui.mount_text_styled(
            row_node,
            SmolStr::new_static(""),
            total_ts.clone(),
            total_col_layout(),
        );

        pool.rows.push(BookRowSlot {
            bar_node,
            row_node,
            price_text: FixedBoxText::new(pn, SmolStr::new_static(""), &price_ts),
            size_text: FixedBoxText::new(sn, SmolStr::new_static(""), &size_ts),
            total_text: FixedBoxText::new(tn, SmolStr::new_static(""), &total_ts),
            active: false,
            bar_visible: false,
            last_translate_y: 0.0,
            last_bar_x: f32::NAN,
            last_bar_w: f32::NAN,
            last_bar_y: f32::NAN,
            last_bar_h: f32::NAN,
            last_price_bits: u64::MAX,
            last_qty_bits: u64::MAX,
            last_cum_bits: u64::MAX,
            last_unit: None,
        });
    }
    pool.pool.ensure_capacity(pool.rows.len());
}

fn sync_book_side_pool(
    ui: &mut UiContext<'_>,
    pool: &mut BookSidePool,
    all_levels: &[GroupedBookLevel],
    unit: OddsUnit,
) {
    let slot_rect = ui.window.node_screen_rect(pool.slot);
    let side_rect_changed = !rects_close(slot_rect, pool.last_rect);
    pool.last_rect = slot_rect;
    let dpr = ui.window.scale().value().max(1.0);
    let eff_h = effective_row_height(BOOK_ROW_H_PX, dpr);
    pool.row_h_cell.set(eff_h);
    let inset = snap_hairline_px(1.0, dpr) / dpr;

    if !pool.shown || all_levels.is_empty() {
        pool.visible_count = 0;
        pool.pool.clear();
        pool.last_visible_prices.clear();
        for s in &mut pool.rows {
            deactivate_book_slot(ui.window, s);
        }
        sync_scrollbar_cached(
            ui.window,
            &mut pool.scrollbar,
            &mut pool.last_sb_state,
            0.0,
            0.0,
            0.0,
        );
        return;
    }

    let slot_h = slot_rect.size.height.0;
    let cap = if slot_h.is_finite() && slot_h > 1.0 {
        ((slot_h / eff_h).floor() as usize).clamp(1, MAX_VIRTUAL_POOL_SLOTS)
    } else {
        10
    };
    ensure_book_side_slots(ui, pool, cap);
    let theme = ui.theme.clone();
    let window = &mut *ui.window;
    let max_off = all_levels.len().saturating_sub(cap);
    pool.scroll_offset = pool.scroll_offset.min(max_off);

    let end = (pool.scroll_offset + cap).min(all_levels.len());
    let visible = &all_levels[pool.scroll_offset..end];
    pool.visible_count = visible.len();

    let keys_same = pool.last_visible_prices.len() == visible.len()
        && pool
            .last_visible_prices
            .iter()
            .zip(visible.iter())
            .all(|(p, l)| *p == l.price);
    if !keys_same {
        pool.last_visible_prices.clear();
        pool.last_visible_prices
            .extend(visible.iter().map(|l| l.price));
        pool.pool.reconcile(visible.iter().map(|l| l.price));
        for &vac in pool.pool.vacated() {
            deactivate_book_slot(window, &mut pool.rows[vac]);
        }
    }

    let side_col = theme.market_color(!pool.is_ask);
    let has_rect = slot_rect.origin.x.0.is_finite()
        && slot_rect.origin.y.0.is_finite()
        && slot_rect.size.width.0.is_finite()
        && slot_rect.size.height.0.is_finite()
        && slot_rect.size.width.0 > 1.0
        && slot_rect.size.height.0 > 1.0;
    let right_edge = slot_rect.origin.x.0 + slot_rect.size.width.0;

    let bindings_len = pool.pool.bindings().len().min(visible.len());
    for bi in 0..bindings_len {
        let binding = pool.pool.bindings()[bi];
        let phys_slot = binding.slot;
        let vis_idx = binding.visible_index;
        let level = &visible[vis_idx];
        let (vis_y, vis_h) = row_node_vertical_span(
            window,
            pool.rows.get(vis_idx).map(|s| s.row_node),
            pool.is_ask,
            slot_rect,
            eff_h,
            vis_idx,
        );
        let (phys_y, _) = row_node_vertical_span(
            window,
            pool.rows.get(phys_slot).map(|s| s.row_node),
            pool.is_ask,
            slot_rect,
            eff_h,
            phys_slot,
        );
        let translate_y = if has_rect { vis_y - phys_y } else { 0.0 };

        let slot = &mut pool.rows[phys_slot];
        let was_inactive = !slot.active;
        if was_inactive {
            slot.active = true;
            window.set_motion_scalar(slot.row_node, PropertyKind::Opacity, 1.0);
            window.set_a11y_hidden(slot.row_node, false);
        }
        if was_inactive || (slot.last_translate_y - translate_y).abs() > 0.05 {
            if translate_y.abs() <= 0.05 {
                window.clear_motion_property(slot.row_node, PropertyKind::TranslateY);
                slot.last_translate_y = 0.0;
            } else {
                window.set_motion_scalar(slot.row_node, PropertyKind::TranslateY, translate_y);
                slot.last_translate_y = translate_y;
            }
        }

        let p_bits = level.price_f64.to_bits();
        let q_bits = level.qty_f64.to_bits();
        let c_bits = level.cum_notional_f64.to_bits();
        let row_unit_changed = slot.last_unit != Some(unit);
        if row_unit_changed || slot.last_price_bits != p_bits {
            slot.last_price_bits = p_bits;
            if slot.last_unit.is_none() {
                slot.price_text.sync_styled(
                    window,
                    format_odds(level.price_f64, unit),
                    book_numeric_ts(&theme, side_col, TextAlign::Start),
                );
            } else {
                slot.price_text
                    .sync_text(window, format_odds(level.price_f64, unit));
            }
        }
        if row_unit_changed || slot.last_qty_bits != q_bits {
            slot.last_qty_bits = q_bits;
            if slot.last_unit.is_none() {
                slot.size_text.sync_styled(
                    window,
                    format_compact_qty(level.qty_f64),
                    book_numeric_ts(&theme, theme.palette.text_primary, TextAlign::End),
                );
            } else {
                slot.size_text
                    .sync_text(window, format_compact_qty(level.qty_f64));
            }
        }
        if row_unit_changed || slot.last_cum_bits != c_bits {
            slot.last_cum_bits = c_bits;
            if slot.last_unit.is_none() {
                slot.total_text.sync_styled(
                    window,
                    format_compact_usd(level.cum_notional_f64),
                    book_numeric_ts(&theme, theme.palette.text_muted, TextAlign::End),
                );
            } else {
                slot.total_text
                    .sync_text(window, format_compact_usd(level.cum_notional_f64));
            }
        }
        slot.last_unit = Some(unit);

        if has_rect && level.depth_ratio > 0.002 {
            let ratio = clamp_f32(level.depth_ratio, 0.0, 1.0);
            let bar_w = (slot_rect.size.width.0 * ratio)
                .max(2.0)
                .min(slot_rect.size.width.0);
            let bar_x = right_edge - bar_w;
            let bar_y = vis_y + inset;
            let bar_h = (vis_h - inset * 2.0).max(2.0);
            let reused = keys_same || binding.reused;
            let snap_bar = side_rect_changed
                || !reused
                || !slot.last_bar_w.is_finite()
                || slot.last_bar_w <= 0.0
                || theme.config.reduce_motion
                || window.reduce_motion()
                || (slot.last_bar_y - bar_y).abs() > 0.5
                || (slot.last_bar_h - bar_h).abs() > 0.5;
            if snap_bar {
                window.cancel_node_animations(slot.bar_node);
                window.set_motion_rect(slot.bar_node, [bar_x, bar_y, bar_w, bar_h]);
                slot.last_bar_x = bar_x;
                slot.last_bar_w = bar_w;
                slot.last_bar_y = bar_y;
                slot.last_bar_h = bar_h;
            } else {
                let dw = (slot.last_bar_w - bar_w).abs();
                let dx = (slot.last_bar_x - bar_x).abs();
                if dw >= DEPTH_SPRING_MIN_DELTA_PX {
                    let curve = depth_bar_spring();
                    window.set_motion_scalar(slot.bar_node, PropertyKind::RectY, bar_y);
                    window.set_motion_scalar(slot.bar_node, PropertyKind::RectH, bar_h);
                    window.animate_scalar(
                        Some(slot.bar_node),
                        PropertyKind::RectX,
                        slot.last_bar_x,
                        bar_x,
                        curve,
                        0.0,
                    );
                    window.animate_scalar(
                        Some(slot.bar_node),
                        PropertyKind::RectW,
                        slot.last_bar_w,
                        bar_w,
                        curve,
                        0.0,
                    );
                    slot.last_bar_x = bar_x;
                    slot.last_bar_w = bar_w;
                    slot.last_bar_y = bar_y;
                    slot.last_bar_h = bar_h;
                } else if dw >= DEPTH_SNAP_DEADBAND_PX || dx >= DEPTH_SNAP_DEADBAND_PX {
                    window.set_motion_rect(slot.bar_node, [bar_x, bar_y, bar_w, bar_h]);
                    slot.last_bar_x = bar_x;
                    slot.last_bar_w = bar_w;
                    slot.last_bar_y = bar_y;
                    slot.last_bar_h = bar_h;
                } else if (slot.last_bar_y - bar_y).abs() > 0.05
                    || (slot.last_bar_h - bar_h).abs() > 0.05
                {
                    window.set_motion_scalar(slot.bar_node, PropertyKind::RectY, bar_y);
                    window.set_motion_scalar(slot.bar_node, PropertyKind::RectH, bar_h);
                    slot.last_bar_y = bar_y;
                    slot.last_bar_h = bar_h;
                }
            }
            if !slot.bar_visible {
                slot.bar_visible = true;
                window.set_motion_scalar(slot.bar_node, PropertyKind::Opacity, 1.0);
            }
        } else if slot.bar_visible {
            slot.bar_visible = false;
            window.cancel_node_animations(slot.bar_node);
            window.set_motion_rect(slot.bar_node, [0.0; 4]);
            window.set_motion_scalar(slot.bar_node, PropertyKind::Opacity, 0.0);
            slot.last_bar_w = 0.0;
            slot.last_bar_y = f32::NAN;
            slot.last_bar_h = f32::NAN;
        }
    }

    if slot_h > 0.5 {
        sync_scrollbar_cached(
            window,
            &mut pool.scrollbar,
            &mut pool.last_sb_state,
            cap as f32 * eff_h,
            all_levels.len() as f32 * eff_h,
            pool.scroll_offset as f32 * eff_h,
        );
    } else {
        sync_scrollbar_cached(
            window,
            &mut pool.scrollbar,
            &mut pool.last_sb_state,
            0.0,
            0.0,
            0.0,
        );
    }
}

fn sync_scrollbar_cached(
    window: &mut Window,
    scrollbar: &mut OverlayScrollbarHandle,
    last: &mut (f32, f32, f32),
    vp: f32,
    content: f32,
    offset: f32,
) {
    if (last.0 - vp).abs() <= 0.25
        && (last.1 - content).abs() <= 0.25
        && (last.2 - offset).abs() <= 0.25
    {
        return;
    }
    *last = (vp, content, offset);
    scrollbar.sync(window, vp, content, offset);
}

fn deactivate_book_slot(window: &mut Window, slot: &mut BookRowSlot) {
    if !slot.active && !slot.bar_visible {
        return;
    }
    slot.active = false;
    slot.bar_visible = false;
    slot.last_translate_y = 0.0;
    slot.last_bar_w = f32::NAN;
    slot.last_bar_y = f32::NAN;
    slot.last_bar_h = f32::NAN;
    window.clear_motion_property(slot.row_node, PropertyKind::TranslateY);
    window.set_motion_scalar(slot.row_node, PropertyKind::Opacity, 0.0);
    window.set_a11y_hidden(slot.row_node, true);
    window.cancel_node_animations(slot.bar_node);
    window.set_motion_rect(slot.bar_node, [0.0; 4]);
    window.set_motion_scalar(slot.bar_node, PropertyKind::Opacity, 0.0);
}

fn side_row_y(is_ask: bool, slot_rect: LogicalRect, eff_row_h: f32, slot_idx: usize) -> f32 {
    if is_ask {
        slot_rect.origin.y.0 + slot_rect.size.height.0 - (slot_idx + 1) as f32 * eff_row_h
    } else {
        slot_rect.origin.y.0 + slot_idx as f32 * eff_row_h
    }
}

fn row_node_vertical_span(
    window: &Window,
    row_node: Option<NodeId>,
    is_ask: bool,
    slot_rect: LogicalRect,
    eff_row_h: f32,
    slot_idx: usize,
) -> (f32, f32) {
    if let Some(node) = row_node {
        let r = window.node_screen_rect(node);
        if r.size.height.0.is_finite() && r.size.height.0 > 1.0 && r.origin.y.0.is_finite() {
            return (r.origin.y.0, r.size.height.0);
        }
    }
    (
        side_row_y(is_ask, slot_rect, eff_row_h, slot_idx),
        eff_row_h,
    )
}

fn side_bar_alignment_stale(window: &Window, pool: &BookSidePool, inset: f32) -> bool {
    if !pool.shown || pool.visible_count == 0 {
        return false;
    }
    let check = |vis_idx: usize| {
        let Some(binding) = pool.pool.bindings().get(vis_idx) else {
            return false;
        };
        let Some(slot) = pool.rows.get(binding.slot) else {
            return false;
        };
        if !slot.bar_visible || !slot.last_bar_y.is_finite() || !slot.last_bar_h.is_finite() {
            return false;
        }
        let Some(layout_row) = pool.rows.get(vis_idx) else {
            return false;
        };
        let r = window.node_screen_rect(layout_row.row_node);
        if !(r.size.height.0.is_finite() && r.size.height.0 > 1.0 && r.origin.y.0.is_finite()) {
            return false;
        }
        let expected_y = r.origin.y.0 + inset;
        let expected_h = (r.size.height.0 - inset * 2.0).max(2.0);
        (slot.last_bar_y - expected_y).abs() > 0.05 || (slot.last_bar_h - expected_h).abs() > 0.05
    };
    check(0) || check(pool.visible_count - 1)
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
    let lbl_ts = book_header_ts(&theme, TextAlign::Start);
    let val_ts = book_numeric_ts(&theme, theme.palette.text_primary, TextAlign::End);
    let keys = [
        "widget.prediction_market.book.hover_avg_price",
        "widget.prediction_market.book.hover_cum_qty",
        "widget.prediction_market.book.hover_cum_notional",
        "widget.prediction_market.book.hover_slippage",
    ];
    let mut built_labels = Vec::with_capacity(4);
    let mut built_values = Vec::with_capacity(4);
    let handle = HoverCard::new()
        .side(PopupSide::Left)
        .align(PopupAlign::Center)
        .offset(8.0)
        .margin(6.0)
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
                let ln = ctx.mount_text_styled(
                    row,
                    l_txt.clone(),
                    lbl_ts.clone(),
                    LayoutStyle::default().width(px(96.0)).flex_shrink(0.0),
                );
                let vn = ctx.mount_text_styled(
                    row,
                    SmolStr::new_static("--"),
                    val_ts.clone(),
                    LayoutStyle::default()
                        .flex_grow(1.0)
                        .flex_basis(px(0.0))
                        .min_width(px(0.0)),
                );
                built_labels.push(FixedBoxText::new(ln, l_txt, &lbl_ts));
                built_values.push(FixedBoxText::new(vn, SmolStr::new_static("--"), &val_ts));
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

fn depth_bar_visual(side_col: Color) -> VisualStyle {
    VisualStyle::default().with_gradient(GradientStyle {
        kind: GradientKind::Horizontal,
        start: side_col.with_opacity(0.06),
        end: side_col.with_opacity(0.34),
    })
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

fn book_row_layout(h: f32) -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .height(px(h))
        .flex_shrink(0.0)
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
        .height(px(15.0))
        .overflow_hidden()
}

fn size_col_layout() -> LayoutStyle {
    LayoutStyle::default()
        .flex_grow(1.0)
        .flex_basis(px(0.0))
        .min_width(px(0.0))
        .height(px(15.0))
        .overflow_hidden()
}

fn total_col_layout() -> LayoutStyle {
    LayoutStyle::default()
        .flex_grow(1.0)
        .flex_basis(px(0.0))
        .min_width(px(0.0))
        .height(px(15.0))
        .overflow_hidden()
}

fn book_header_ts(theme: &Theme, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Meta, theme.palette.text_muted);
    ts.align = align;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

fn book_numeric_ts(theme: &Theme, color: Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(TextRole::NumericCompact, color);
    ts.align = align;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

fn book_mid_ts(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Numeric, color).with_weight(600);
    ts.align = TextAlign::Start;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

fn book_meta_ts(theme: &Theme, align: TextAlign) -> TextStyle {
    let mut ts = theme
        .text_style(TextRole::Meta, theme.palette.text_muted)
        .tabular();
    ts.align = align;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

fn book_chip_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::NumericCompact, color);
    ts.align = TextAlign::Center;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

use std::{cell::Cell, rc::Rc};

use market_model::market::TradeSide;
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    animation::PropertyKind,
    app::{LocalLayer, Window},
    controls::{
        button::{Button, ButtonHandle, ButtonTone},
        feedback::{BrandLoader, RatioBar, RatioBarHandle},
        pane::PaneToolbar,
        scrollbar::{OverlayScrollbar, OverlayScrollbarHandle},
        select::{Select, SelectHandle, SelectOption},
    },
    interaction::{EventPhase, PopupAlign, PopupSide, Propagation, RoutedEvent},
    kit::{
        context::UiContext,
        icon::IconName,
        surface::{EmptyState, Separator},
    },
    math::{LogicalEdges, LogicalRect, clamp_f32, px},
    runtime::types::Dispatcher,
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextOverflow, TextStyle, TextWrap},
    theme::{ControlSize, TextRole, Theme},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::{
    config::{OddsUnit, PredictionMarketTabConfig},
    math::{format_compact_qty, format_compact_usd, format_local_hhmmss, format_odds},
    store::TradeTapeRing,
    view::{
        actions::{ActionSink, ViewAction, push_action},
        text_sync::{
            FixedBoxText, MAX_VIRTUAL_POOL_SLOTS, compute_visible_pool_count, effective_row_height,
        },
    },
};

const TRADES_FLOW_H_PX: f32 = 22.0;
const TRADES_ROW_H_PX: f32 = 24.0;
const TRADES_HEADER_H_PX: f32 = 24.0;
const WHALE_BAR_OPACITY: f32 = 0.22;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TradesOverlayState {
    Loading,
    HasRows,
    FilteredEmpty,
    RawEmpty,
    Error(SmolStr),
}

const MIN_NOTIONAL_PRESETS: [f64; 6] = [0.0, 100.0, 500.0, 1_000.0, 5_000.0, 10_000.0];
const WHALE_THRESHOLD_PRESETS: [f64; 5] = [500.0, 1_000.0, 5_000.0, 10_000.0, 25_000.0];

#[derive(Clone, Copy, PartialEq, Eq)]
struct TradeSlotCache {
    ts_sec: i64,
    side: TradeSide,
    price_bits: u64,
    size_bits: u64,
    notional_bits: u64,
    is_whale: bool,
    unit: OddsUnit,
    tz_secs: i32,
}

struct TradeRowSlot {
    bar_node: NodeId,
    row_node: NodeId,
    time_text: FixedBoxText,
    price_text: FixedBoxText,
    size_text: FixedBoxText,
    notional_text: FixedBoxText,
    active: bool,
    whale_shown: bool,
    last_y: f32,
    cache: Option<TradeSlotCache>,
}

pub struct TradesView {
    root: NodeId,
    ctrl_bar_root: NodeId,
    flow_bar_root: NodeId,
    hdr_bar_root: NodeId,
    min_notional_select: SelectHandle,
    whale_select: SelectHandle,
    sound_btn: ButtonHandle,
    buy_flow_text: FixedBoxText,
    ratio_bar: RatioBarHandle,
    sell_flow_text: FixedBoxText,
    header_time: FixedBoxText,
    header_price: FixedBoxText,
    header_size: FixedBoxText,
    header_notional: FixedBoxText,
    list_slot: NodeId,
    bars_layer: NodeId,
    rows_layer: NodeId,
    empty_slot: NodeId,
    rendered_overlay: Option<TradesOverlayState>,
    ctrl_shown: bool,
    flow_hdr_shown: bool,
    slots: Vec<TradeRowSlot>,
    active_count: usize,
    scrollbar: OverlayScrollbarHandle,
    last_sb_state: (f32, f32, f32),
    scroll_y: f32,
    row_h_cell: Rc<Cell<f32>>,
    last_rect: LogicalRect,
    last_version: u64,
    last_unit: OddsUnit,
    last_whale_threshold: f64,
    last_tz_secs: i32,
    last_buy_pct: Option<u32>,
    last_ratio_bits: u32,
    last_min_sel: usize,
    last_whale_sel: usize,
    last_sound_enabled: Option<bool>,
    actions: ActionSink,
    dispatcher: Dispatcher,
}

impl TradesView {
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

        let (ctrl_bar_root, ctrl_row) = PaneToolbar::new().justify_between(true).mount(ui, root);
        let _ = ui
            .window
            .set_layout_style(ctrl_bar_root, LayoutStyle::default().display_none());

        let min_opts = build_min_notional_options(lang);
        let min_sel = nearest_preset_index(&MIN_NOTIONAL_PRESETS, config.trade_min_notional);
        let a_min = Rc::clone(&actions);
        let d_min = dispatcher.clone();
        let min_notional_select = Select::new(min_opts, Some(min_sel))
            .size(ControlSize::Xs)
            .fit_content(true)
            .popup_min_width(px(88.0))
            .popup_side(PopupSide::Bottom)
            .popup_align(PopupAlign::Start)
            .tooltip(lang.text("widget.prediction_market.trades_min_filter"))
            .mount_with(ui, ctrl_row, move |idx| {
                if let Some(&val) = MIN_NOTIONAL_PRESETS.get(idx) {
                    push_action(&a_min, &d_min, ViewAction::SelectTradeMinNotional(val));
                }
            });

        let right_ctrls = ui.mount_box(
            ctrl_row,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(sp.xs, px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );

        let whale_opts = build_whale_options();
        let whale_sel = nearest_preset_index(&WHALE_THRESHOLD_PRESETS, config.whale_threshold);
        let a_wh = Rc::clone(&actions);
        let d_wh = dispatcher.clone();
        let whale_select = Select::new(whale_opts, Some(whale_sel))
            .size(ControlSize::Xs)
            .fit_content(true)
            .popup_min_width(px(88.0))
            .popup_side(PopupSide::Bottom)
            .popup_align(PopupAlign::End)
            .tooltip(lang.text("widget.prediction_market.trades.whale_threshold_tooltip"))
            .mount_with(ui, right_ctrls, move |idx| {
                if let Some(&val) = WHALE_THRESHOLD_PRESETS.get(idx) {
                    push_action(&a_wh, &d_wh, ViewAction::SelectWhaleThreshold(val));
                }
            });

        let sound_tip = lang.text("widget.prediction_market.trades_whale_sound");
        let a_snd = Rc::clone(&actions);
        let d_snd = dispatcher.clone();
        let sound_btn = Button::icon(
            if config.whale_sound_enabled {
                IconName::VolumeOn
            } else {
                IconName::VolumeOff
            },
            sound_tip.clone(),
        )
        .tone(ButtonTone::Default)
        .size(ControlSize::Xs)
        .active(config.whale_sound_enabled)
        .tooltip(sound_tip)
        .mount_with(ui, right_ctrls, move || {
            push_action(&a_snd, &d_snd, ViewAction::ToggleWhaleSound);
        });

        let flow_bar_root =
            ui.mount_box(root, trades_flow_bar_layout(false), VisualStyle::default());
        let flow_row = ui.mount_box(
            flow_bar_root,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(TRADES_FLOW_H_PX))
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(sp.sm, px(0.0)))
                .align_center()
                .gap(sp.xs, px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let buy_ts = trade_numeric_style(&theme, p.market_up, TextAlign::Start);
        let buy_node = ui.mount_text_styled(
            flow_row,
            SmolStr::new_static("50%"),
            buy_ts.clone(),
            LayoutStyle::default().width(px(58.0)).flex_shrink(0.0),
        );
        let bar_wrap = ui.mount_box(
            flow_row,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .min_width(px(20.0))
                .align_center(),
            VisualStyle::default(),
        );
        let ratio_bar = RatioBar::new(0.5).height(px(4.0)).mount(ui, bar_wrap);
        let sell_ts = trade_numeric_style(&theme, p.market_down, TextAlign::End);
        let sell_node = ui.mount_text_styled(
            flow_row,
            SmolStr::new_static("50%"),
            sell_ts.clone(),
            LayoutStyle::default().width(px(58.0)).flex_shrink(0.0),
        );
        Separator::horizontal().mount(ui, flow_bar_root);

        let hdr_bar_root = ui.mount_box(
            root,
            trades_header_bar_layout(false),
            VisualStyle::default(),
        );
        let hdr_row = ui.mount_box(hdr_bar_root, trades_header_layout(), VisualStyle::default());
        let hdr_start = trade_header_style(&theme, TextAlign::Start);
        let hdr_end = trade_header_style(&theme, TextAlign::End);
        let t_lbl = lang.text("widget.prediction_market.trades_time");
        let p_lbl = lang.text("widget.prediction_market.trades_price");
        let s_lbl = lang.text("widget.prediction_market.trades_size");
        let n_lbl = lang.text("widget.prediction_market.trades_notional");
        let hdr_time_n =
            ui.mount_text_styled(hdr_row, t_lbl.clone(), hdr_start.clone(), time_col_layout());
        let hdr_price_n =
            ui.mount_text_styled(hdr_row, p_lbl.clone(), hdr_end.clone(), price_col_layout());
        let hdr_size_n =
            ui.mount_text_styled(hdr_row, s_lbl.clone(), hdr_end.clone(), size_col_layout());
        let hdr_notional_n = ui.mount_text_styled(
            hdr_row,
            n_lbl.clone(),
            hdr_end.clone(),
            notional_col_layout(),
        );
        Separator::horizontal().mount(ui, hdr_bar_root);

        let list_slot = ui.mount_box(
            root,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let prev_rect = Rc::new(Cell::new([f32::NAN; 4]));
        let a_lay = Rc::clone(&actions);
        let d_lay = dispatcher.clone();
        ui.window.on_layout_change(list_slot, move |geom, _| {
            let x = geom.world_rect.origin.x.0;
            let y = geom.world_rect.origin.y.0;
            let w = geom.world_rect.size.width.0;
            let h = geom.world_rect.size.height.0;
            if x.is_finite()
                && y.is_finite()
                && w.is_finite()
                && h.is_finite()
                && w > 1.0
                && h > 1.0
            {
                let [px0, py0, pw, ph] = prev_rect.get();
                if !pw.is_finite()
                    || (x - px0).abs() > 0.25
                    || (y - py0).abs() > 0.25
                    || (w - pw).abs() > 0.25
                    || (h - ph).abs() > 0.25
                {
                    prev_rect.set([x, y, w, h]);
                    push_action(&a_lay, &d_lay, ViewAction::TradesListResized);
                }
            }
        });

        let a_sc_t = Rc::clone(&actions);
        let d_sc_t = dispatcher.clone();
        ui.window
            .on_event(list_slot, EventPhase::Target, move |ev, _| {
                if let RoutedEvent::Scroll { delta_y, .. } = ev.event
                    && delta_y.is_finite()
                    && delta_y != 0.0
                {
                    push_action(&a_sc_t, &d_sc_t, ViewAction::TradesScrollBy(delta_y));
                    return Propagation::Stop;
                }
                Propagation::Continue
            });
        let a_sc_b = Rc::clone(&actions);
        let d_sc_b = dispatcher.clone();
        ui.window
            .on_event(list_slot, EventPhase::Bubble, move |ev, _| {
                if let RoutedEvent::Scroll { delta_y, .. } = ev.event
                    && delta_y.is_finite()
                    && delta_y != 0.0
                {
                    push_action(&a_sc_b, &d_sc_b, ViewAction::TradesScrollBy(delta_y));
                    return Propagation::Stop;
                }
                Propagation::Continue
            });

        let bars_layer = ui.mount_box(
            list_slot,
            LayoutStyle::default()
                .absolute()
                .inset_all(px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ui.window.set_pointer_transparent(bars_layer, true);
        ui.set_a11y_hidden(bars_layer, true);

        let rows_layer = ui.mount_box(
            list_slot,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ui.window.set_pointer_transparent(rows_layer, true);

        let empty_slot = ui.mount_box(
            list_slot,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        ui.set_local_layer(empty_slot, LocalLayer::Hud);

        let eff_h = effective_row_height(TRADES_ROW_H_PX, ui.window.scale().value());
        let row_h_cell = Rc::new(Cell::new(eff_h));
        let a_sb = Rc::clone(&actions);
        let d_sb = dispatcher.clone();
        let scrollbar = OverlayScrollbar::vertical().mount(ui, list_slot, move |next_off| {
            push_action(&a_sb, &d_sb, ViewAction::TradesSetScroll(next_off));
        });

        Self {
            root,
            ctrl_bar_root,
            flow_bar_root,
            hdr_bar_root,
            min_notional_select,
            whale_select,
            sound_btn,
            buy_flow_text: FixedBoxText::new(buy_node, SmolStr::new_static("50%"), &buy_ts),
            ratio_bar,
            sell_flow_text: FixedBoxText::new(sell_node, SmolStr::new_static("50%"), &sell_ts),
            header_time: FixedBoxText::new(hdr_time_n, t_lbl, &hdr_start),
            header_price: FixedBoxText::new(hdr_price_n, p_lbl, &hdr_end),
            header_size: FixedBoxText::new(hdr_size_n, s_lbl, &hdr_end),
            header_notional: FixedBoxText::new(hdr_notional_n, n_lbl, &hdr_end),
            list_slot,
            bars_layer,
            rows_layer,
            empty_slot,
            rendered_overlay: None,
            ctrl_shown: false,
            flow_hdr_shown: false,
            slots: Vec::new(),
            active_count: 0,
            scrollbar,
            last_sb_state: (f32::NAN, f32::NAN, f32::NAN),
            scroll_y: 0.0,
            row_h_cell,
            last_rect: LogicalRect::ZERO,
            last_version: u64::MAX,
            last_unit: OddsUnit::Percent,
            last_whale_threshold: -1.0,
            last_tz_secs: i32::MIN,
            last_buy_pct: None,
            last_ratio_bits: f32::NAN.to_bits(),
            last_min_sel: usize::MAX,
            last_whale_sel: usize::MAX,
            last_sound_enabled: None,
            actions,
            dispatcher,
        }
    }

    fn ensure_slots(&mut self, ui: &mut UiContext<'_>, needed: usize) {
        let target = needed.min(MAX_VIRTUAL_POOL_SLOTS);
        if self.slots.len() >= target {
            return;
        }
        let theme = ui.theme.clone();
        let p = theme.palette;
        let time_ts = trade_numeric_style(&theme, p.text_muted, TextAlign::Start);
        let price_ts = trade_numeric_style(&theme, p.market_up, TextAlign::End);
        let size_ts = trade_numeric_style(&theme, p.text_primary, TextAlign::End);
        let notional_ts = trade_numeric_style(&theme, p.text_secondary, TextAlign::End);
        let bar_vis =
            VisualStyle::default().with_background(p.warning.with_opacity(WHALE_BAR_OPACITY));

        while self.slots.len() < target {
            let bar_node = ui.mount_box(
                self.bars_layer,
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
                self.rows_layer,
                trades_row_layout(TRADES_ROW_H_PX),
                VisualStyle::default(),
            );
            ui.window.set_pointer_transparent(row_node, true);
            ui.window
                .set_motion_scalar(row_node, PropertyKind::Opacity, 0.0);
            ui.set_a11y_hidden(row_node, true);

            let time_n = ui.mount_text_styled(
                row_node,
                SmolStr::new_static(""),
                time_ts.clone(),
                time_col_layout(),
            );
            let price_n = ui.mount_text_styled(
                row_node,
                SmolStr::new_static(""),
                price_ts.clone(),
                price_col_layout(),
            );
            let size_n = ui.mount_text_styled(
                row_node,
                SmolStr::new_static(""),
                size_ts.clone(),
                size_col_layout(),
            );
            let notional_n = ui.mount_text_styled(
                row_node,
                SmolStr::new_static(""),
                notional_ts.clone(),
                notional_col_layout(),
            );
            self.slots.push(TradeRowSlot {
                bar_node,
                row_node,
                time_text: FixedBoxText::new(time_n, SmolStr::new_static(""), &time_ts),
                price_text: FixedBoxText::new(price_n, SmolStr::new_static(""), &price_ts),
                size_text: FixedBoxText::new(size_n, SmolStr::new_static(""), &size_ts),
                notional_text: FixedBoxText::new(notional_n, SmolStr::new_static(""), &notional_ts),
                active: false,
                whale_shown: false,
                last_y: f32::NAN,
                cache: None,
            });
        }
    }

    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn ctrl_bar_root(&self) -> NodeId {
        self.ctrl_bar_root
    }

    pub const fn flow_bar_root(&self) -> NodeId {
        self.flow_bar_root
    }

    pub const fn hdr_bar_root(&self) -> NodeId {
        self.hdr_bar_root
    }

    pub const fn list_slot(&self) -> NodeId {
        self.list_slot
    }

    pub fn visible_row_nodes(&self) -> Vec<NodeId> {
        self.slots
            .iter()
            .take(self.active_count)
            .filter(|s| s.active)
            .map(|s| s.row_node)
            .collect()
    }

    pub fn rect_changed(&self, window: &Window) -> bool {
        let r = window.node_screen_rect(self.list_slot);
        (r.origin.x.0 - self.last_rect.origin.x.0).abs() > 0.25
            || (r.origin.y.0 - self.last_rect.origin.y.0).abs() > 0.25
            || (r.size.width.0 - self.last_rect.size.width.0).abs() > 0.25
            || (r.size.height.0 - self.last_rect.size.height.0).abs() > 0.25
    }

    pub const fn header_nodes(&self) -> [NodeId; 4] {
        [
            self.header_time.node(),
            self.header_price.node(),
            self.header_size.node(),
            self.header_notional.node(),
        ]
    }

    pub fn visible_row_cells(&self) -> Vec<[NodeId; 4]> {
        self.slots
            .iter()
            .take(self.active_count)
            .filter(|s| s.active)
            .map(|s| {
                [
                    s.time_text.node(),
                    s.price_text.node(),
                    s.size_text.node(),
                    s.notional_text.node(),
                ]
            })
            .collect()
    }

    pub fn first_whale_bar_and_row(&self) -> Option<(NodeId, NodeId)> {
        self.slots
            .iter()
            .take(self.active_count)
            .find(|s| s.active && s.whale_shown)
            .map(|s| (s.bar_node, s.row_node))
    }

    pub const fn scrollbar(&self) -> &OverlayScrollbarHandle {
        &self.scrollbar
    }

    pub fn scroll_by(&mut self, delta_y: f32, total_rows: usize, window: &Window) {
        let vp_h = window
            .node_screen_rect(self.list_slot)
            .size
            .height
            .0
            .max(0.0);
        let eff_h = self.row_h_cell.get().max(1.0);
        let max_y = (total_rows as f32 * eff_h - vp_h).max(0.0);
        self.scroll_y = clamp_f32(self.scroll_y + delta_y, 0.0, max_y);
        self.last_version = u64::MAX;
    }

    pub fn set_scroll_y(&mut self, offset: f32, total_rows: usize, window: &Window) {
        let vp_h = window
            .node_screen_rect(self.list_slot)
            .size
            .height
            .0
            .max(0.0);
        let eff_h = self.row_h_cell.get().max(1.0);
        let max_y = (total_rows as f32 * eff_h - vp_h).max(0.0);
        self.scroll_y = clamp_f32(offset, 0.0, max_y);
        self.last_version = u64::MAX;
    }

    pub fn apply_theme_or_locale(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        config: &PredictionMarketTabConfig,
    ) {
        let theme = ui.theme.clone();
        self.scrollbar.sync_theme(ui.window, &theme);
        self.sound_btn.sync_theme(ui.window, &theme);
        let min_sel = nearest_preset_index(&MIN_NOTIONAL_PRESETS, config.trade_min_notional);
        self.min_notional_select.set_options(
            ui.window,
            build_min_notional_options(lang),
            Some(min_sel),
            &theme,
        );
        self.header_time.invalidate_style();
        self.header_price.invalidate_style();
        self.header_size.invalidate_style();
        self.header_notional.invalidate_style();
        self.header_time.sync_styled(
            ui.window,
            lang.text("widget.prediction_market.trades_time"),
            trade_header_style(&theme, TextAlign::Start),
        );
        self.header_price.sync_styled(
            ui.window,
            lang.text("widget.prediction_market.trades_price"),
            trade_header_style(&theme, TextAlign::End),
        );
        self.header_size.sync_styled(
            ui.window,
            lang.text("widget.prediction_market.trades_size"),
            trade_header_style(&theme, TextAlign::End),
        );
        self.header_notional.sync_styled(
            ui.window,
            lang.text("widget.prediction_market.trades_notional"),
            trade_header_style(&theme, TextAlign::End),
        );
        let bar_vis = VisualStyle::default()
            .with_background(theme.palette.warning.with_opacity(WHALE_BAR_OPACITY));
        for slot in &mut self.slots {
            let _ = ui.window.set_visual_style(slot.bar_node, bar_vis.clone());
            slot.time_text.invalidate_style();
            slot.price_text.invalidate_style();
            slot.size_text.invalidate_style();
            slot.notional_text.invalidate_style();
            slot.cache = None;
        }
        if let Some(cur_ov) = self.rendered_overlay.take() {
            self.apply_overlay(ui, lang, cur_ov);
        }
        self.last_version = u64::MAX;
        self.last_buy_pct = None;
        self.last_min_sel = usize::MAX;
        self.last_whale_sel = usize::MAX;
        self.last_sound_enabled = None;
    }

    pub fn sync_controls(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        config: &PredictionMarketTabConfig,
    ) {
        let min_sel = nearest_preset_index(&MIN_NOTIONAL_PRESETS, config.trade_min_notional);
        if self.last_min_sel != min_sel {
            self.last_min_sel = min_sel;
            self.min_notional_select
                .set_selected(window, Some(min_sel), theme);
        }
        let whale_sel = nearest_preset_index(&WHALE_THRESHOLD_PRESETS, config.whale_threshold);
        if self.last_whale_sel != whale_sel {
            self.last_whale_sel = whale_sel;
            self.whale_select
                .set_selected(window, Some(whale_sel), theme);
        }
        if self.last_sound_enabled != Some(config.whale_sound_enabled) {
            self.last_sound_enabled = Some(config.whale_sound_enabled);
            self.sound_btn
                .set_active(window, config.whale_sound_enabled, theme);
            self.sound_btn.set_icon(
                window,
                if config.whale_sound_enabled {
                    IconName::VolumeOn
                } else {
                    IconName::VolumeOff
                },
                theme,
            );
        }
    }

    pub fn suspend_loading(&mut self, window: &mut Window) {
        let _ = self.min_notional_select.close(window);
        let _ = self.whale_select.close(window);
        if matches!(self.rendered_overlay, Some(TradesOverlayState::Loading)) {
            self.rendered_overlay = None;
            window.clear_children(self.empty_slot);
            let _ = window.set_layout_style(self.empty_slot, LayoutStyle::default().display_none());
        }
    }

    pub fn sync(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        trades: &TradeTapeRing,
        config: &PredictionMarketTabConfig,
        utc_offset: UtcOffset,
        loading: bool,
        error: Option<&str>,
    ) {
        let total_rows = trades.filtered_indices().len();
        let target_overlay = if total_rows > 0 {
            TradesOverlayState::HasRows
        } else if !trades.is_empty() {
            TradesOverlayState::FilteredEmpty
        } else if loading {
            TradesOverlayState::Loading
        } else if let Some(err) = error {
            TradesOverlayState::Error(SmolStr::new(err))
        } else {
            TradesOverlayState::RawEmpty
        };

        let slot_rect = ui.window.node_screen_rect(self.list_slot);
        let rect_changed = (slot_rect.origin.x.0 - self.last_rect.origin.x.0).abs() > 0.25
            || (slot_rect.origin.y.0 - self.last_rect.origin.y.0).abs() > 0.25
            || (slot_rect.size.width.0 - self.last_rect.size.width.0).abs() > 0.25
            || (slot_rect.size.height.0 - self.last_rect.size.height.0).abs() > 0.25;
        let tz_secs = utc_offset.whole_seconds();
        let overlay_changed = self.rendered_overlay.as_ref() != Some(&target_overlay);
        if !overlay_changed
            && !rect_changed
            && self.last_version == trades.version()
            && self.last_unit == config.odds_unit
            && (self.last_whale_threshold - config.whale_threshold).abs() <= 1e-6
            && self.last_tz_secs == tz_secs
        {
            return;
        }
        self.last_rect = slot_rect;
        self.last_version = trades.version();
        self.last_unit = config.odds_unit;
        self.last_whale_threshold = config.whale_threshold;
        self.last_tz_secs = tz_secs;

        if target_overlay != TradesOverlayState::HasRows {
            self.apply_overlay(ui, lang, target_overlay);
            for slot in &mut self.slots[..self.active_count] {
                deactivate_trade_slot(ui.window, slot);
            }
            self.active_count = 0;
            self.sync_scrollbar_cached(ui.window, 0.0, 0.0, 0.0);
            return;
        }
        self.apply_overlay(ui, lang, TradesOverlayState::HasRows);

        let theme = ui.theme.clone();
        let buy_ratio = trades.buy_flow_ratio();
        let buy_pct = (buy_ratio * 100.0).round() as u32;
        if self.last_buy_pct != Some(buy_pct) {
            self.last_buy_pct = Some(buy_pct);
            let sell_pct = 100u32.saturating_sub(buy_pct);
            let buy_pct_str = format_smolstr!("{buy_pct}%");
            let sell_pct_str = format_smolstr!("{sell_pct}%");
            let buy_txt = lang
                .translate()
                .try_format(
                    "widget.prediction_market.trades.buy_flow",
                    &[("pct", &buy_pct_str)],
                )
                .unwrap_or(buy_pct_str);
            let sell_txt = lang
                .translate()
                .try_format(
                    "widget.prediction_market.trades.sell_flow",
                    &[("pct", &sell_pct_str)],
                )
                .unwrap_or(sell_pct_str);
            self.buy_flow_text.sync_styled(
                ui.window,
                buy_txt,
                trade_numeric_style(&theme, theme.palette.market_up, TextAlign::Start),
            );
            self.sell_flow_text.sync_styled(
                ui.window,
                sell_txt,
                trade_numeric_style(&theme, theme.palette.market_down, TextAlign::End),
            );
        }
        let ratio_bits = buy_ratio.to_bits();
        if self.last_ratio_bits != ratio_bits {
            self.last_ratio_bits = ratio_bits;
            self.ratio_bar.set_ratio(ui.window, buy_ratio);
        }

        let eff_h = effective_row_height(TRADES_ROW_H_PX, ui.window.scale().value());
        self.row_h_cell.set(eff_h);
        let vp_h = slot_rect.size.height.0.max(0.0);
        let total_h = total_rows as f32 * eff_h;
        let max_scroll = (total_h - vp_h).max(0.0);
        self.scroll_y = clamp_f32(self.scroll_y, 0.0, max_scroll);

        let first_idx = ((self.scroll_y / eff_h).floor().max(0.0) as usize).min(total_rows);
        let vis_count = compute_visible_pool_count(vp_h, eff_h, 2, 16);
        let end_idx = (first_idx + vis_count).min(total_rows);
        let used = end_idx.saturating_sub(first_idx);
        self.ensure_slots(ui, vis_count);

        let window = &mut *ui.window;
        if used < self.active_count {
            for slot in &mut self.slots[used..self.active_count] {
                deactivate_trade_slot(window, slot);
            }
        }
        self.active_count = used;

        let p = theme.palette;
        let time_ts = trade_numeric_style(&theme, p.text_muted, TextAlign::Start);
        let buy_price_ts = trade_numeric_style(&theme, p.market_up, TextAlign::End);
        let sell_price_ts = trade_numeric_style(&theme, p.market_down, TextAlign::End);
        let size_ts = trade_numeric_style(&theme, p.text_primary, TextAlign::End);
        let normal_notional_ts = trade_numeric_style(&theme, p.text_secondary, TextAlign::End);
        let whale_notional_ts = trade_numeric_style(&theme, p.warning, TextAlign::End);

        let has_rect = slot_rect.origin.x.0.is_finite()
            && slot_rect.origin.y.0.is_finite()
            && slot_rect.size.width.0.is_finite()
            && slot_rect.size.height.0.is_finite()
            && slot_rect.size.width.0 > 1.0
            && slot_rect.size.height.0 > 1.0;
        for si in 0..used {
            let row_idx = first_idx + si;
            let Some(row) = trades.filtered_row(row_idx) else {
                continue;
            };
            let slot = &mut self.slots[si];
            let local_y = row_idx as f32 * eff_h - self.scroll_y;
            let y_changed = !slot.active || (slot.last_y - local_y).abs() > 0.05;
            if y_changed {
                window.set_motion_scalar(slot.row_node, PropertyKind::TranslateY, local_y);
                slot.last_y = local_y;
            }
            if !slot.active {
                slot.active = true;
                window.set_motion_scalar(slot.row_node, PropertyKind::Opacity, 1.0);
                window.set_a11y_hidden(slot.row_node, false);
            }

            let is_whale = config.whale_threshold.is_finite()
                && config.whale_threshold > 0.0
                && row.notional >= config.whale_threshold;
            let next_cache = TradeSlotCache {
                ts_sec: row.timestamp_ms.div_euclid(1_000),
                side: row.side,
                price_bits: row.price.to_bits(),
                size_bits: row.size.to_bits(),
                notional_bits: row.notional.to_bits(),
                is_whale,
                unit: config.odds_unit,
                tz_secs,
            };
            let prev_cache = slot.cache;
            if prev_cache != Some(next_cache) {
                slot.cache = Some(next_cache);
                if prev_cache.is_none_or(|c| c.ts_sec != next_cache.ts_sec || c.tz_secs != tz_secs)
                {
                    if prev_cache.is_none() {
                        slot.time_text.sync_styled(
                            window,
                            format_local_hhmmss(row.timestamp_ms, utc_offset),
                            time_ts.clone(),
                        );
                    } else {
                        slot.time_text
                            .sync_text(window, format_local_hhmmss(row.timestamp_ms, utc_offset));
                    }
                }
                if prev_cache.is_none_or(|c| {
                    c.price_bits != next_cache.price_bits
                        || c.side != next_cache.side
                        || c.unit != next_cache.unit
                }) {
                    if prev_cache.is_some_and(|c| c.side == next_cache.side) {
                        slot.price_text
                            .sync_text(window, format_odds(row.price, config.odds_unit));
                    } else {
                        let p_ts = match row.side {
                            TradeSide::Buy => buy_price_ts.clone(),
                            TradeSide::Sell => sell_price_ts.clone(),
                        };
                        slot.price_text.sync_styled(
                            window,
                            format_odds(row.price, config.odds_unit),
                            p_ts,
                        );
                    }
                }
                if prev_cache.is_none_or(|c| c.size_bits != next_cache.size_bits) {
                    if prev_cache.is_none() {
                        slot.size_text.sync_styled(
                            window,
                            format_compact_qty(row.size),
                            size_ts.clone(),
                        );
                    } else {
                        slot.size_text
                            .sync_text(window, format_compact_qty(row.size));
                    }
                }
                if prev_cache.is_none_or(|c| {
                    c.notional_bits != next_cache.notional_bits || c.is_whale != next_cache.is_whale
                }) {
                    if prev_cache.is_some_and(|c| c.is_whale == next_cache.is_whale) {
                        slot.notional_text
                            .sync_text(window, format_compact_usd(row.notional));
                    } else {
                        slot.notional_text.sync_styled(
                            window,
                            format_compact_usd(row.notional),
                            if is_whale {
                                whale_notional_ts.clone()
                            } else {
                                normal_notional_ts.clone()
                            },
                        );
                    }
                }
            }

            if is_whale && has_rect {
                if !slot.whale_shown || y_changed || rect_changed {
                    let bar_y = slot_rect.origin.y.0 + local_y + 1.0;
                    let bar_h = (eff_h - 2.0).max(2.0);
                    window.set_motion_rect(
                        slot.bar_node,
                        [slot_rect.origin.x.0, bar_y, slot_rect.size.width.0, bar_h],
                    );
                }
                if !slot.whale_shown {
                    slot.whale_shown = true;
                    window.set_motion_scalar(slot.bar_node, PropertyKind::Opacity, 1.0);
                }
            } else if slot.whale_shown {
                slot.whale_shown = false;
                window.set_motion_rect(slot.bar_node, [0.0; 4]);
                window.set_motion_scalar(slot.bar_node, PropertyKind::Opacity, 0.0);
            }
        }

        let _ = (self.bars_layer, self.rows_layer);
        self.sync_scrollbar_cached(window, vp_h, total_h, self.scroll_y);
    }

    fn sync_scrollbar_cached(&mut self, window: &mut Window, vp: f32, content: f32, offset: f32) {
        if (self.last_sb_state.0 - vp).abs() <= 0.25
            && (self.last_sb_state.1 - content).abs() <= 0.25
            && (self.last_sb_state.2 - offset).abs() <= 0.25
        {
            return;
        }
        self.last_sb_state = (vp, content, offset);
        self.scrollbar.sync(window, vp, content, offset);
    }

    fn apply_overlay(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        state: TradesOverlayState,
    ) {
        if self.rendered_overlay.as_ref() == Some(&state) {
            return;
        }
        let theme = ui.theme.clone();
        self.rendered_overlay = Some(state.clone());
        let show_ctrl = matches!(
            state,
            TradesOverlayState::HasRows | TradesOverlayState::FilteredEmpty
        );
        let show_flow_hdr = matches!(state, TradesOverlayState::HasRows);
        if self.ctrl_shown != show_ctrl {
            self.ctrl_shown = show_ctrl;
            if !show_ctrl {
                let _ = self.min_notional_select.close(ui.window);
                let _ = self.whale_select.close(ui.window);
            }
            let _ = ui.window.set_layout_style(
                self.ctrl_bar_root,
                trades_ctrl_bar_layout(show_ctrl, theme.chrome.pane_toolbar.0),
            );
        }
        if self.flow_hdr_shown != show_flow_hdr {
            self.flow_hdr_shown = show_flow_hdr;
            let _ = ui
                .window
                .set_layout_style(self.flow_bar_root, trades_flow_bar_layout(show_flow_hdr));
            let _ = ui
                .window
                .set_layout_style(self.hdr_bar_root, trades_header_bar_layout(show_flow_hdr));
        }
        ui.clear_children(self.empty_slot);
        match state {
            TradesOverlayState::HasRows => {
                let _ = ui
                    .window
                    .set_layout_style(self.empty_slot, LayoutStyle::default().display_none());
            }
            TradesOverlayState::Loading => {
                let _ = ui
                    .window
                    .set_layout_style(self.empty_slot, trades_overlay_slot_layout());
                BrandLoader::new(px(24.0)).mount(ui, self.empty_slot);
            }
            TradesOverlayState::FilteredEmpty => {
                let _ = ui
                    .window
                    .set_layout_style(self.empty_slot, trades_overlay_slot_layout());
                EmptyState::new(lang.text("widget.prediction_market.trades_filtered_empty"))
                    .icon(Some(IconName::ListDashes))
                    .mount(ui, self.empty_slot);
            }
            TradesOverlayState::RawEmpty => {
                let _ = ui
                    .window
                    .set_layout_style(self.empty_slot, trades_overlay_slot_layout());
                EmptyState::new(lang.text("widget.prediction_market.trades_empty"))
                    .icon(Some(IconName::ListDashes))
                    .mount(ui, self.empty_slot);
            }
            TradesOverlayState::Error(err) => {
                let _ = ui
                    .window
                    .set_layout_style(self.empty_slot, trades_overlay_slot_layout());
                let mut empty =
                    EmptyState::new(lang.text("widget.prediction_market.trades_load_failed"))
                        .icon(Some(IconName::AlertTriangle));
                if !err.is_empty() {
                    empty = empty.description(err);
                }
                let box_n = empty.mount(ui, self.empty_slot);
                let a = Rc::clone(&self.actions);
                let d = self.dispatcher.clone();
                Button::new(lang.text("common.retry"))
                    .tone(ButtonTone::Default)
                    .size(ControlSize::Xs)
                    .mount_with(ui, box_n, move || {
                        push_action(&a, &d, ViewAction::TradesRetry);
                    });
            }
        }
    }

    pub fn unmount(&mut self, window: &mut Window) {
        self.suspend_loading(window);
    }
}

fn trades_overlay_slot_layout() -> LayoutStyle {
    LayoutStyle::default()
        .absolute()
        .inset_all(px(0.0))
        .column()
        .align_center()
        .justify_center()
}

fn deactivate_trade_slot(window: &mut Window, slot: &mut TradeRowSlot) {
    if !slot.active && !slot.whale_shown {
        return;
    }
    slot.active = false;
    slot.whale_shown = false;
    slot.last_y = f32::NAN;
    slot.cache = None;
    window.set_motion_scalar(slot.row_node, PropertyKind::Opacity, 0.0);
    window.set_a11y_hidden(slot.row_node, true);
    window.set_motion_rect(slot.bar_node, [0.0; 4]);
    window.set_motion_scalar(slot.bar_node, PropertyKind::Opacity, 0.0);
}

fn nearest_preset_index(presets: &[f64], val: f64) -> usize {
    if !val.is_finite() {
        return 0;
    }
    presets
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| (*a - val).abs().total_cmp(&(*b - val).abs()))
        .map_or(0, |(idx, _)| idx)
}

fn build_min_notional_options(lang: &LanguageState) -> Vec<SelectOption> {
    let all = lang.text("widget.prediction_market.trades.all");
    vec![
        SelectOption::new("0", all),
        SelectOption::new("100", "≥$100"),
        SelectOption::new("500", "≥$500"),
        SelectOption::new("1000", "≥$1K"),
        SelectOption::new("5000", "≥$5K"),
        SelectOption::new("10000", "≥$10K"),
    ]
}

fn build_whale_options() -> Vec<SelectOption> {
    vec![
        SelectOption::new("500", "$500"),
        SelectOption::new("1000", "$1K"),
        SelectOption::new("5000", "$5K"),
        SelectOption::new("10000", "$10K"),
        SelectOption::new("25000", "$25K"),
    ]
}

fn trades_ctrl_bar_layout(shown: bool, bar_h: f32) -> LayoutStyle {
    let base = LayoutStyle::default()
        .column()
        .width_percent(1.0)
        .height(px(bar_h + 1.0))
        .flex_shrink(0.0);
    if shown { base } else { base.display_none() }
}

fn trades_flow_bar_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .column()
        .width_percent(1.0)
        .height(px(TRADES_FLOW_H_PX + 1.0))
        .flex_shrink(0.0)
        .overflow_hidden();
    if shown { base } else { base.display_none() }
}

fn trades_header_bar_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .column()
        .width_percent(1.0)
        .height(px(TRADES_HEADER_H_PX + 1.0))
        .flex_shrink(0.0)
        .overflow_hidden();
    if shown { base } else { base.display_none() }
}

fn trades_header_layout() -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .height(px(TRADES_HEADER_H_PX))
        .flex_shrink(0.0)
        .padding(LogicalEdges::xy(px(8.0), px(0.0)))
        .align_center()
        .gap(px(4.0), px(0.0))
        .overflow_hidden()
}

fn trades_row_layout(h: f32) -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .absolute()
        .inset_xy(px(0.0), px(0.0))
        .width_percent(1.0)
        .height(px(h))
        .padding(LogicalEdges::xy(px(8.0), px(0.0)))
        .align_center()
        .gap(px(4.0), px(0.0))
        .overflow_hidden()
}

fn time_col_layout() -> LayoutStyle {
    LayoutStyle::default()
        .width(px(58.0))
        .height(px(15.0))
        .flex_shrink(0.0)
        .overflow_hidden()
}

fn price_col_layout() -> LayoutStyle {
    LayoutStyle::default()
        .flex_grow(1.0)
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

fn notional_col_layout() -> LayoutStyle {
    LayoutStyle::default()
        .flex_grow(1.0)
        .flex_basis(px(0.0))
        .min_width(px(0.0))
        .height(px(15.0))
        .overflow_hidden()
}

fn trade_header_style(theme: &Theme, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Meta, theme.palette.text_muted);
    ts.align = align;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

fn trade_numeric_style(theme: &Theme, color: ui::color::Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(TextRole::NumericCompact, color);
    ts.align = align;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

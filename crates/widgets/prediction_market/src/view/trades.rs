use std::{cell::Cell, rc::Rc};

use market_model::market::TradeSide;
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    app::{LocalLayer, Window},
    context::UiContext,
    controls::{
        button::{Button, ButtonHandle, ButtonTone},
        feedback::{BrandLoader, RatioBar, RatioBarHandle},
        icon::IconName,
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
    math::{LogicalEdges, LogicalRect, px},
    runtime::types::Dispatcher,
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextOverflow, TextWrap},
    theme::{ControlSize, TextRole, Theme},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::{
    config::{OddsUnit, PredictionMarketTabConfig},
    math::{format_compact_qty, format_compact_usd, format_local_hhmmss, format_odds},
    store::{TradeRow, TradeTapeRing},
    view::actions::{ActionSink, ViewAction, push_action},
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

struct TradeBindCtx {
    unit: OddsUnit,
    whale_threshold: f64,
    utc_offset: UtcOffset,
    tz_secs: i32,
}

struct TradeRowSlot {
    whale_fill: RowFillHandle,
    time_text: RetainedTextHandle,
    price_text: RetainedTextHandle,
    size_text: RetainedTextHandle,
    notional_text: RetainedTextHandle,
    whale_shown: bool,
    cache: Option<TradeSlotCache>,
}

impl RowSlot for TradeRowSlot {
    type Item<'a> = &'a TradeRow;
    type Context<'a> = TradeBindCtx;

    fn mount_slot(ctx: &mut UiContext<'_>, host: RowSlotHost) -> Self {
        let p = ctx.theme.palette;
        let whale_fill = RowFill::new(p.warning.with_opacity(WHALE_BAR_OPACITY))
            .anchor(RowFillAnchor::Leading)
            .inset_y(px(1.0))
            .mount(ctx, host.backdrop_slot.fill_host);

        let inner = ctx.mount_box(
            host.row_node,
            trades_row_inner_layout(),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(inner, true);

        let time_text = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            p.text_muted,
        )
        .align(TextAlign::Start)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Clip)
        .pointer_transparent(true)
        .layout(time_col_layout())
        .mount(ctx, inner, "");

        let price_text = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            p.market_up,
        )
        .align(TextAlign::End)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Clip)
        .pointer_transparent(true)
        .layout(price_col_layout())
        .mount(ctx, inner, "");

        let size_text = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            p.text_primary,
        )
        .align(TextAlign::End)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Clip)
        .pointer_transparent(true)
        .layout(size_col_layout())
        .mount(ctx, inner, "");

        let notional_text = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            p.text_secondary,
        )
        .align(TextAlign::End)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Clip)
        .pointer_transparent(true)
        .layout(notional_col_layout())
        .mount(ctx, inner, "");

        Self {
            whale_fill,
            time_text,
            price_text,
            size_text,
            notional_text,
            whale_shown: false,
            cache: None,
        }
    }

    fn bind_slot(
        &mut self,
        ctx: &mut UiContext<'_>,
        meta: &RowBindMeta,
        row: Self::Item<'_>,
        user: &mut Self::Context<'_>,
    ) {
        let p = ctx.theme.palette;
        let is_whale = user.whale_threshold.is_finite()
            && user.whale_threshold > 0.0
            && row.notional >= user.whale_threshold;
        let next_cache = TradeSlotCache {
            ts_sec: row.timestamp_ms.div_euclid(1_000),
            side: row.side,
            price_bits: row.price.to_bits(),
            size_bits: row.size.to_bits(),
            notional_bits: row.notional.to_bits(),
            is_whale,
            unit: user.unit,
            tz_secs: user.tz_secs,
        };
        let prev_cache = self.cache;
        if prev_cache != Some(next_cache) {
            self.cache = Some(next_cache);
            if prev_cache.is_none_or(|c| c.ts_sec != next_cache.ts_sec || c.tz_secs != user.tz_secs)
            {
                let txt = format_local_hhmmss(row.timestamp_ms, user.utc_offset);
                self.time_text.set_text(ctx.window, txt.as_str());
            }
            if prev_cache.is_none_or(|c| c.side != next_cache.side) {
                let col = match row.side {
                    TradeSide::Buy => p.market_up,
                    TradeSide::Sell => p.market_down,
                };
                self.price_text.set_color(ctx.window, col);
            }
            if prev_cache
                .is_none_or(|c| c.price_bits != next_cache.price_bits || c.unit != next_cache.unit)
            {
                let txt = format_odds(row.price, user.unit);
                self.price_text.set_text(ctx.window, txt.as_str());
            }
            if prev_cache.is_none_or(|c| c.size_bits != next_cache.size_bits) {
                let txt = format_compact_qty(row.size);
                self.size_text.set_text(ctx.window, txt.as_str());
            }
            if prev_cache.is_none_or(|c| c.is_whale != next_cache.is_whale) {
                let col = if is_whale {
                    p.warning
                } else {
                    p.text_secondary
                };
                self.notional_text.set_color(ctx.window, col);
            }
            if prev_cache.is_none_or(|c| c.notional_bits != next_cache.notional_bits) {
                let txt = format_compact_usd(row.notional);
                self.notional_text.set_text(ctx.window, txt.as_str());
            }
        }

        if is_whale {
            self.whale_fill
                .sync_geometry(ctx.window, meta.row_rect, 1.0, false);
            self.whale_shown = true;
        } else if self.whale_shown {
            self.whale_fill.hide(ctx.window);
            self.whale_shown = false;
        }
    }

    fn deactivate_slot(&mut self, window: &mut Window) {
        self.whale_fill.hide(window);
        self.whale_shown = false;
        self.cache = None;
    }

    fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        let p = theme.palette;
        self.whale_fill
            .set_color(window, p.warning.with_opacity(WHALE_BAR_OPACITY));
        self.time_text.sync_theme(window, theme, p.text_muted);
        self.price_text.sync_theme(window, theme, p.market_up);
        self.size_text.sync_theme(window, theme, p.text_primary);
        self.notional_text
            .sync_theme(window, theme, p.text_secondary);
        self.cache = None;
    }
}

pub struct TradesView {
    root: NodeId,
    ctrl_bar_root: NodeId,
    flow_bar_root: NodeId,
    hdr_bar_root: NodeId,
    min_notional_select: SelectHandle,
    whale_select: SelectHandle,
    sound_btn: ButtonHandle,
    buy_flow_text: RetainedTextHandle,
    ratio_bar: RatioBarHandle,
    sell_flow_text: RetainedTextHandle,
    header_time: RetainedTextHandle,
    header_price: RetainedTextHandle,
    header_size: RetainedTextHandle,
    header_notional: RetainedTextHandle,
    list_slot: NodeId,
    list: VirtualListHandle<u64, TradeRowSlot>,
    keys_scratch: Vec<u64>,
    empty_slot: NodeId,
    rendered_overlay: Option<TradesOverlayState>,
    ctrl_shown: bool,
    flow_hdr_shown: bool,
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
        let buy_flow_text = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            p.market_up,
        )
        .align(TextAlign::Start)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Clip)
        .layout(LayoutStyle::default().width(px(58.0)).flex_shrink(0.0))
        .mount(ui, flow_row, "50%");
        let bar_wrap = ui.mount_box(
            flow_row,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .min_width(px(20.0))
                .align_center(),
            VisualStyle::default(),
        );
        let ratio_bar = RatioBar::new(0.5)
            .height(px(4.0))
            .colors(p.market_up, p.market_down)
            .mount(ui, bar_wrap);
        let sell_flow_text = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            p.market_down,
        )
        .align(TextAlign::End)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Clip)
        .layout(LayoutStyle::default().width(px(58.0)).flex_shrink(0.0))
        .mount(ui, flow_row, "50%");
        Separator::horizontal().mount(ui, flow_bar_root);

        let hdr_bar_root = ui.mount_box(
            root,
            trades_header_bar_layout(false),
            VisualStyle::default(),
        );
        let hdr_row = ui.mount_box(hdr_bar_root, trades_header_layout(), VisualStyle::default());
        let t_lbl = lang.text("widget.prediction_market.trades_time");
        let p_lbl = lang.text("widget.prediction_market.trades_price");
        let s_lbl = lang.text("widget.prediction_market.trades_size");
        let n_lbl = lang.text("widget.prediction_market.trades_notional");
        let header_time =
            RetainedText::new(RetainedTextMode::FixedBox, TextRole::Meta, p.text_muted)
                .align(TextAlign::Start)
                .wrap(TextWrap::NoWrap)
                .overflow(TextOverflow::Clip)
                .layout(time_col_layout())
                .mount(ui, hdr_row, t_lbl.as_str());
        let header_price =
            RetainedText::new(RetainedTextMode::FixedBox, TextRole::Meta, p.text_muted)
                .align(TextAlign::End)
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
        let header_notional =
            RetainedText::new(RetainedTextMode::FixedBox, TextRole::Meta, p.text_muted)
                .align(TextAlign::End)
                .wrap(TextWrap::NoWrap)
                .overflow(TextOverflow::Clip)
                .layout(notional_col_layout())
                .mount(ui, hdr_row, n_lbl.as_str());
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

        let a_sc = Rc::clone(&actions);
        let d_sc = dispatcher.clone();
        let list = VirtualList::<u64, TradeRowSlot>::mount(
            ui,
            list_slot,
            VirtualListConfig::<u64>::new(lang.text("widget.prediction_market.tab_trades"))
                .direction(StackDirection::TopDown)
                .extent(RowExtent::Uniform(TRADES_ROW_H_PX))
                .overscan(2)
                .hover_overlay(HoverOverlay::None)
                .on_scroll(move |next_off| {
                    push_action(&a_sc, &d_sc, ViewAction::TradesSetScroll(next_off));
                }),
        );

        let empty_slot = ui.mount_box(
            list_slot,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        ui.set_local_layer(empty_slot, LocalLayer::Hud);

        Self {
            root,
            ctrl_bar_root,
            flow_bar_root,
            hdr_bar_root,
            min_notional_select,
            whale_select,
            sound_btn,
            buy_flow_text,
            ratio_bar,
            sell_flow_text,
            header_time,
            header_price,
            header_size,
            header_notional,
            list_slot,
            list,
            keys_scratch: Vec::new(),
            empty_slot,
            rendered_overlay: None,
            ctrl_shown: false,
            flow_hdr_shown: false,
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
        let len = self.list.visible_range().len();
        (0..len)
            .filter_map(|vi| self.list.row_node_for_visible(vi))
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
        let len = self.list.visible_range().len();
        (0..len)
            .filter_map(|vi| {
                let s = self.list.slot_for_visible(vi)?;
                Some([
                    s.time_text.node(),
                    s.price_text.node(),
                    s.size_text.node(),
                    s.notional_text.node(),
                ])
            })
            .collect()
    }

    pub fn first_whale_bar_and_row(&self) -> Option<(NodeId, NodeId)> {
        let len = self.list.visible_range().len();
        for vi in 0..len {
            let s = self.list.slot_for_visible(vi)?;
            if s.whale_shown {
                let row = self.list.row_node_for_visible(vi)?;
                return Some((s.whale_fill.node(), row));
            }
        }
        None
    }

    pub fn is_scrollbar_visible(&self) -> bool {
        self.list.is_scrollbar_visible()
    }

    pub fn set_scroll_y(&mut self, offset: f32, _total_rows: usize, window: &mut Window) {
        self.list.set_scroll_y(window, offset);
        self.last_version = u64::MAX;
    }

    pub fn apply_theme_or_locale(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        config: &PredictionMarketTabConfig,
    ) {
        let theme = ui.theme.clone();
        let muted = theme.palette.text_muted;
        self.list.sync_theme(ui.window, &theme);
        ui.window.set_a11y_label(
            self.list.root(),
            lang.text("widget.prediction_market.tab_trades"),
        );
        self.sound_btn.sync_theme(ui.window, &theme);
        let min_sel = nearest_preset_index(&MIN_NOTIONAL_PRESETS, config.trade_min_notional);
        self.min_notional_select.set_options(
            ui.window,
            build_min_notional_options(lang),
            Some(min_sel),
            &theme,
        );
        self.buy_flow_text
            .sync_theme(ui.window, &theme, theme.palette.market_up);
        self.sell_flow_text
            .sync_theme(ui.window, &theme, theme.palette.market_down);
        self.header_time.sync_theme(ui.window, &theme, muted);
        self.header_price.sync_theme(ui.window, &theme, muted);
        self.header_size.sync_theme(ui.window, &theme, muted);
        self.header_notional.sync_theme(ui.window, &theme, muted);
        self.header_time.set_text(
            ui.window,
            lang.text("widget.prediction_market.trades_time").as_str(),
        );
        self.header_price.set_text(
            ui.window,
            lang.text("widget.prediction_market.trades_price").as_str(),
        );
        self.header_size.set_text(
            ui.window,
            lang.text("widget.prediction_market.trades_size").as_str(),
        );
        self.header_notional.set_text(
            ui.window,
            lang.text("widget.prediction_market.trades_notional")
                .as_str(),
        );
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
        let filtered_indices = trades.filtered_indices();
        let total_rows = filtered_indices.len();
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
            self.keys_scratch.clear();
            self.list.clear_content(ui.window);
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
            self.buy_flow_text.set_text(ui.window, buy_txt.as_str());
            self.sell_flow_text.set_text(ui.window, sell_txt.as_str());
        }
        let ratio_bits = buy_ratio.to_bits();
        self.ratio_bar.set_colors(
            ui.window,
            theme.palette.market_up,
            theme.palette.market_down,
        );
        if self.last_ratio_bits != ratio_bits {
            self.last_ratio_bits = ratio_bits;
            self.ratio_bar.set_ratio(ui.window, buy_ratio);
        }

        self.keys_scratch.clear();
        self.keys_scratch.reserve(total_rows);
        for &raw_idx in filtered_indices {
            self.keys_scratch.push(raw_idx as u64);
        }

        let mut bind_ctx = TradeBindCtx {
            unit: config.odds_unit,
            whale_threshold: config.whale_threshold,
            utc_offset,
            tz_secs,
        };
        self.list.sync_uniform(
            ui,
            &self.keys_scratch,
            |row_idx| trades.filtered_row(row_idx).expect("trade row"),
            &mut bind_ctx,
        );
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

fn trades_row_inner_layout() -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .fill()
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

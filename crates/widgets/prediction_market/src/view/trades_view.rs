use std::{cell::RefCell, rc::Rc, sync::Arc};

use market_model::market::TradeSide;
use smol_str::SmolStr;
use ui::{
    app::Window,
    controls::{
        button::{Button, ButtonHandle, ButtonStyle},
        feedback::{Badge, BadgeHandle, BadgeTone, RatioBar, RatioBarHandle},
        scrollbar::{OverlayScrollbar, OverlayScrollbarHandle},
        select::{Select, SelectHandle, SelectOption},
    },
    kit::{context::UiContext, icon::IconName},
    math::{LogicalEdges, LogicalRect, px},
    style::{LayoutStyle, VisualStyle},
    theme::{ControlSize, SurfaceRole, TextRole, Theme},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::{
    config::OddsDisplayUnit,
    math::{format_compact_shares, format_compact_usdc, format_odds},
    store::{TradeRow, TradeTapeStore},
    view::actions::ViewAction,
};

pub const TRADE_ROW_POOL: usize = 64;
const TRADE_ROW_HEIGHT: f32 = 22.0;
const FILTER_OPTIONS: [f64; 5] = [0.0, 100.0, 500.0, 1_000.0, 5_000.0];

#[derive(Clone, Copy)]
pub struct TradesSyncParams<'a> {
    pub theme: &'a Theme,
    pub lang: &'a LanguageState,
    pub tape: &'a TradeTapeStore,
    pub min_notional: f64,
    pub whale_threshold: f64,
    pub whale_sound_enabled: bool,
    pub odds_unit: OddsDisplayUnit,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct TradeRowCache {
    timestamp_ms: i64,
    side: TradeSide,
    price_bits: u64,
    size_bits: u64,
    notional_bits: u64,
    is_whale: bool,
    odds_unit: OddsDisplayUnit,
    locale_gen: u32,
}

struct TradeRowDom {
    root: NodeId,
    time_node: NodeId,
    side_node: NodeId,
    price_node: NodeId,
    size_node: NodeId,
    notional_node: NodeId,
    whale_badge: BadgeHandle,
    visible: bool,
    whale_visible: bool,
    cache: Option<TradeRowCache>,
}

pub struct TradesView {
    pub root: NodeId,
    filter_select: SelectHandle,
    flow_label: NodeId,
    flow_bar: RatioBarHandle,
    sound_btn: ButtonHandle,
    empty_node: NodeId,
    list_slot: NodeId,
    rows: Vec<TradeRowDom>,
    scrollbar: OverlayScrollbarHandle,
    pub scroll_offset: usize,
    filtered_indices: Vec<usize>,
    last_tape_version: u64,
    last_filter_min_notional: f64,
    last_min_notional: f64,
    last_sound_enabled: bool,
    last_ratio_bits: u32,
    last_buy_pct: Option<u32>,
    last_empty_visible: Option<bool>,
    last_visible_count: usize,
    last_sb_state: (f32, f32, f32),
    locale_gen: u32,
}

impl TradesView {
    pub fn mount(
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        lang: &LanguageState,
        actions: Rc<RefCell<Vec<ViewAction>>>,
    ) -> Self {
        let p = ctx.theme.palette;
        let root = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let header = ctx.mount_surface(
            root,
            SurfaceRole::FlatRow,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(28.0))
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                .align_center()
                .justify_between()
                .gap(px(8.0), px(0.0)),
        );

        let filter_opts: Vec<SelectOption> = FILTER_OPTIONS
            .iter()
            .map(|&v| {
                if v <= 0.0 {
                    let lbl = lang.text("widget.prediction_market.trades_min_filter");
                    SelectOption::new("all", lbl)
                } else {
                    let lbl = SmolStr::from(format!("≥{}", format_compact_usdc(v)));
                    SelectOption::new(lbl.clone(), lbl)
                }
            })
            .collect();
        let act_filt = Rc::clone(&actions);
        let filter_select = Select::new(filter_opts, Some(0))
            .size(ControlSize::Xs)
            .fit_content(true)
            .mount_with(ctx, header, move |idx| {
                if let Some(&val) = FILTER_OPTIONS.get(idx) {
                    act_filt
                        .borrow_mut()
                        .push(ViewAction::SelectTradeMinNotional(val));
                }
            });

        let flow_group = ctx.mount_box(
            header,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(6.0), px(0.0)),
            VisualStyle::default(),
        );
        let flow_label = ctx.mount_text(
            flow_group,
            lang.text("widget.prediction_market.trades_net_flow"),
            TextRole::NumericCompact,
            p.text_secondary,
            LayoutStyle::default().flex_shrink(0.0),
        );
        let flow_bar = RatioBar::new(0.5).height(px(6.0)).mount(ctx, flow_group);
        let _ = ctx.window.set_layout_style(
            flow_bar.root(),
            LayoutStyle::default()
                .width(px(72.0))
                .height(px(6.0))
                .flex_shrink(0.0),
        );

        let act_snd = Rc::clone(&actions);
        let sound_btn = Button::icon(
            IconName::VolumeOff,
            lang.text("widget.prediction_market.trades_whale_sound"),
        )
        .size(ControlSize::Xs)
        .style(ButtonStyle::TintOnly)
        .tooltip(lang.text("widget.prediction_market.trades_whale_sound"))
        .mount_with(ctx, header, move || {
            act_snd.borrow_mut().push(ViewAction::ToggleWhaleSound);
        });

        let col_hdr = ctx.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(20.0))
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                .align_center(),
            VisualStyle::default().with_border(px(0.0), p.divider),
        );
        for (key, w) in [
            ("widget.prediction_market.trades_time", 0.20),
            ("widget.prediction_market.trades_side", 0.14),
            ("widget.prediction_market.trades_price", 0.18),
            ("widget.prediction_market.trades_size", 0.20),
            ("widget.prediction_market.trades_notional", 0.28),
        ] {
            let _ = ctx.mount_text(
                col_hdr,
                lang.text(key),
                TextRole::CompactLabel,
                p.text_muted,
                LayoutStyle::default().width_percent(w),
            );
        }

        let empty_node = ctx.mount_text(
            root,
            lang.text("widget.prediction_market.trades_empty"),
            TextRole::Meta,
            p.text_muted,
            LayoutStyle::default().display_none(),
        );

        let list_slot = ctx.mount_box(
            root,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden()
                .relative(),
            VisualStyle::default(),
        );

        let act_scroll = Rc::clone(&actions);
        let scrollbar = OverlayScrollbar::vertical().mount(ctx, list_slot, move |next_off| {
            let idx = (next_off / TRADE_ROW_HEIGHT).round().max(0.0) as usize;
            act_scroll.borrow_mut().push(ViewAction::TradesScroll(idx));
        });

        Self {
            root,
            filter_select,
            flow_label,
            flow_bar,
            sound_btn,
            empty_node,
            list_slot,
            rows: Vec::new(),
            scrollbar,
            scroll_offset: 0,
            filtered_indices: Vec::with_capacity(64),
            last_tape_version: u64::MAX,
            last_filter_min_notional: -1.0,
            last_min_notional: 0.0,
            last_sound_enabled: false,
            last_ratio_bits: f32::NAN.to_bits(),
            last_buy_pct: None,
            last_empty_visible: None,
            last_visible_count: 0,
            last_sb_state: (f32::NAN, f32::NAN, f32::NAN),
            locale_gen: 0,
        }
    }

    fn ensure_rows_mounted(&mut self, window: &mut Window, theme: &Theme, lang: &LanguageState) {
        if self.rows.len() >= TRADE_ROW_POOL {
            return;
        }
        let mut ctx = UiContext::new(window, Arc::new(theme.clone()));
        let p = ctx.theme.palette;
        let whale_text = lang.text("widget.prediction_market.trades_whale");
        while self.rows.len() < TRADE_ROW_POOL {
            let row = ctx.mount_box(
                self.list_slot,
                LayoutStyle::default().display_none(),
                VisualStyle::default(),
            );
            let time_node = ctx.mount_text(
                row,
                SmolStr::new_static(""),
                TextRole::NumericCompact,
                p.text_muted,
                LayoutStyle::default().width_percent(0.20),
            );
            let side_node = ctx.mount_text(
                row,
                SmolStr::new_static(""),
                TextRole::CompactLabel,
                p.market_up,
                LayoutStyle::default().width_percent(0.14),
            );
            let price_node = ctx.mount_text(
                row,
                SmolStr::new_static(""),
                TextRole::NumericCompact,
                p.text_primary,
                LayoutStyle::default().width_percent(0.18),
            );
            let size_node = ctx.mount_text(
                row,
                SmolStr::new_static(""),
                TextRole::NumericCompact,
                p.text_secondary,
                LayoutStyle::default().width_percent(0.20),
            );
            let notional_box = ctx.mount_box(
                row,
                LayoutStyle::default()
                    .row()
                    .width_percent(0.28)
                    .align_center()
                    .gap(px(4.0), px(0.0)),
                VisualStyle::default(),
            );
            let notional_node = ctx.mount_text(
                notional_box,
                SmolStr::new_static(""),
                TextRole::NumericCompact,
                p.text_primary,
                LayoutStyle::default(),
            );
            let whale_badge = Badge::new(whale_text.clone())
                .tone(BadgeTone::Accent)
                .leading_icon(IconName::Flame)
                .mount(&mut ctx, notional_box);
            let _ = ctx
                .window
                .set_layout_style(whale_badge.root(), LayoutStyle::default().display_none());

            self.rows.push(TradeRowDom {
                root: row,
                time_node,
                side_node,
                price_node,
                size_node,
                notional_node,
                whale_badge,
                visible: false,
                whale_visible: false,
                cache: None,
            });
        }
    }

    fn format_trade_time(ts_ms: i64) -> SmolStr {
        let day_secs = ts_ms.div_euclid(1_000).rem_euclid(86_400) as u32;
        let h = day_secs / 3_600;
        let m = (day_secs % 3_600) / 60;
        let s = day_secs % 60;
        let buf = [
            b'0' + (h / 10) as u8,
            b'0' + (h % 10) as u8,
            b':',
            b'0' + (m / 10) as u8,
            b'0' + (m % 10) as u8,
            b':',
            b'0' + (s / 10) as u8,
            b'0' + (s % 10) as u8,
        ];
        let text = std::str::from_utf8(&buf).unwrap_or("--:--:--");
        SmolStr::new_inline(text)
    }

    pub fn sync(&mut self, window: &mut Window, params: TradesSyncParams<'_>) {
        let TradesSyncParams {
            theme,
            lang,
            tape,
            min_notional,
            whale_threshold,
            whale_sound_enabled,
            odds_unit,
        } = params;
        if (self.last_min_notional - min_notional).abs() > 1e-6 {
            self.last_min_notional = min_notional;
            let idx = FILTER_OPTIONS
                .iter()
                .position(|&v| (v - min_notional).abs() < 1e-6);
            let _ = self.filter_select.set_selected(window, idx, theme);
        }

        if self.last_sound_enabled != whale_sound_enabled {
            self.last_sound_enabled = whale_sound_enabled;
            let _ = self
                .sound_btn
                .set_active(window, whale_sound_enabled, theme);
            let icon = if whale_sound_enabled {
                IconName::VolumeOn
            } else {
                IconName::VolumeOff
            };
            let _ = self.sound_btn.set_icon(window, icon, theme);
        }

        let ratio = tape.buy_ratio();
        if self.last_ratio_bits != ratio.to_bits() {
            self.last_ratio_bits = ratio.to_bits();
            let _ = self.flow_bar.set_ratio(window, ratio);
        }
        let buy_pct = (ratio * 100.0).round() as u32;
        if self.last_buy_pct != Some(buy_pct) {
            self.last_buy_pct = Some(buy_pct);
            window.set_text_paint_only(
                self.flow_label,
                SmolStr::from(format!(
                    "{} {buy_pct}% / {}%",
                    lang.text("widget.prediction_market.trades_net_flow"),
                    100 - buy_pct
                )),
            );
        }

        if self.last_tape_version != tape.version
            || (self.last_filter_min_notional - min_notional).abs() > 1e-6
        {
            self.last_tape_version = tape.version;
            self.last_filter_min_notional = min_notional;
            self.filtered_indices.clear();
            for (idx, row) in tape.rows.iter().enumerate() {
                if row.notional >= min_notional {
                    self.filtered_indices.push(idx);
                }
            }
        }

        let total_filtered = self.filtered_indices.len();
        let is_empty = total_filtered == 0;
        if self.last_empty_visible != Some(is_empty) {
            self.last_empty_visible = Some(is_empty);
            let _ = window.set_layout_style(
                self.empty_node,
                if is_empty {
                    LayoutStyle::default().padding(LogicalEdges::all(px(12.0)))
                } else {
                    LayoutStyle::default().display_none()
                },
            );
        }

        let slot_rect = window
            .node_geometry(self.list_slot)
            .map_or(LogicalRect::ZERO, |g| g.local_rect);
        let visible_cap = if slot_rect.size.height.0 > 1.0 {
            ((slot_rect.size.height.0 / TRADE_ROW_HEIGHT).ceil() as usize + 1).min(TRADE_ROW_POOL)
        } else {
            16.min(TRADE_ROW_POOL)
        };
        self.ensure_rows_mounted(window, theme, lang);

        let max_off = total_filtered.saturating_sub(visible_cap.max(1));
        if self.scroll_offset > max_off {
            self.scroll_offset = max_off;
        }
        let start = self.scroll_offset;
        let active_count = total_filtered.saturating_sub(start).min(visible_cap);

        let buy_label = lang.text("widget.prediction_market.trades_buy");
        let sell_label = lang.text("widget.prediction_market.trades_sell");
        let iter_limit = active_count
            .max(self.last_visible_count)
            .min(self.rows.len());

        for slot_idx in 0..iter_limit {
            let dom = &mut self.rows[slot_idx];
            if slot_idx < active_count
                && let Some(&tape_idx) = self.filtered_indices.get(start + slot_idx)
                && let Some(trade) = tape.rows.get(tape_idx)
            {
                let row: &TradeRow = trade;
                if !dom.visible {
                    dom.visible = true;
                    let _ = window.set_layout_style(
                        dom.root,
                        LayoutStyle::default()
                            .row()
                            .width_percent(1.0)
                            .height(px(TRADE_ROW_HEIGHT))
                            .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                            .align_center(),
                    );
                }
                let is_whale = row.notional >= whale_threshold;
                let next_cache = TradeRowCache {
                    timestamp_ms: row.timestamp_ms,
                    side: row.side,
                    price_bits: row.price.to_bits(),
                    size_bits: row.size.to_bits(),
                    notional_bits: row.notional.to_bits(),
                    is_whale,
                    odds_unit,
                    locale_gen: self.locale_gen,
                };
                if dom.cache != Some(next_cache) {
                    let prev = dom.cache;
                    if prev.is_none_or(|c| c.timestamp_ms != next_cache.timestamp_ms) {
                        window.set_text_paint_only(
                            dom.time_node,
                            Self::format_trade_time(row.timestamp_ms),
                        );
                    }
                    if prev.is_none_or(|c| {
                        c.side != next_cache.side || c.locale_gen != next_cache.locale_gen
                    }) {
                        let (side_col, side_lbl) = match row.side {
                            TradeSide::Buy => (theme.palette.market_up, buy_label.as_str()),
                            TradeSide::Sell => (theme.palette.market_down, sell_label.as_str()),
                        };
                        window.set_text_color(dom.side_node, side_col);
                        window.set_text_paint_only(dom.side_node, side_lbl);
                    }
                    if prev.is_none_or(|c| {
                        c.price_bits != next_cache.price_bits || c.odds_unit != next_cache.odds_unit
                    }) {
                        window
                            .set_text_paint_only(dom.price_node, format_odds(row.price, odds_unit));
                    }
                    if prev.is_none_or(|c| c.size_bits != next_cache.size_bits) {
                        window.set_text_paint_only(dom.size_node, format_compact_shares(row.size));
                    }
                    if prev.is_none_or(|c| c.notional_bits != next_cache.notional_bits) {
                        window.set_text_paint_only(
                            dom.notional_node,
                            format_compact_usdc(row.notional),
                        );
                    }
                    if is_whale != dom.whale_visible {
                        dom.whale_visible = is_whale;
                        let _ = window.set_layout_style(
                            dom.whale_badge.root(),
                            if is_whale {
                                LayoutStyle::default().flex_shrink(0.0)
                            } else {
                                LayoutStyle::default().display_none()
                            },
                        );
                    }
                    dom.cache = Some(next_cache);
                }
            } else if dom.visible {
                dom.visible = false;
                dom.cache = None;
                let _ = window.set_layout_style(dom.root, LayoutStyle::default().display_none());
            }
        }
        self.last_visible_count = active_count;

        let vp_len = slot_rect.size.height.0.max(TRADE_ROW_HEIGHT);
        let content_len = (total_filtered as f32) * TRADE_ROW_HEIGHT;
        let off_px = (self.scroll_offset as f32) * TRADE_ROW_HEIGHT;
        let sb_state = (vp_len, content_len, off_px);
        if (self.last_sb_state.0 - sb_state.0).abs() > 0.25
            || (self.last_sb_state.1 - sb_state.1).abs() > 0.25
            || (self.last_sb_state.2 - sb_state.2).abs() > 0.25
            || self.last_sb_state.0.is_nan()
        {
            self.last_sb_state = sb_state;
            self.scrollbar.sync(window, vp_len, content_len, off_px);
        }
    }

    pub fn refresh_locale(&mut self, window: &mut Window, lang: &LanguageState) {
        self.locale_gen = self.locale_gen.wrapping_add(1);
        self.last_buy_pct = None;
        window.set_text_paint_only(
            self.empty_node,
            lang.text("widget.prediction_market.trades_empty"),
        );
        window.set_tooltip(
            self.sound_btn.root(),
            Some(lang.text("widget.prediction_market.trades_whale_sound")),
        );
    }
}

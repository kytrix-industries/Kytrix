use std::{cell::RefCell, rc::Rc};

use market_model::market::TradeSide;
use smol_str::SmolStr;
use time::{OffsetDateTime, UtcOffset};
use ui::{
    app::Window,
    controls::{
        button::{IconButton, IconButtonHandle, IconButtonStyle},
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
}

pub struct TradesView {
    pub root: NodeId,
    filter_select: SelectHandle,
    flow_label: NodeId,
    flow_bar: RatioBarHandle,
    sound_btn: IconButtonHandle,
    empty_node: NodeId,
    list_slot: NodeId,
    rows: Vec<TradeRowDom>,
    scrollbar: OverlayScrollbarHandle,
    pub scroll_offset: usize,
    filtered_indices: Vec<usize>,
    last_min_notional: f64,
    last_sound_enabled: bool,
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
        let sound_btn = IconButton::new(
            IconName::VolumeOff,
            lang.text("widget.prediction_market.trades_whale_sound"),
        )
        .size(ControlSize::Xs)
        .style(IconButtonStyle::TintOnly)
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

        let mut rows = Vec::with_capacity(TRADE_ROW_POOL);
        for _ in 0..TRADE_ROW_POOL {
            let row = ctx.mount_box(
                list_slot,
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
            let whale_badge = Badge::new(lang.text("widget.prediction_market.trades_whale"))
                .tone(BadgeTone::Accent)
                .leading_icon(IconName::Flame)
                .mount(ctx, notional_box);
            let _ = ctx
                .window
                .set_layout_style(whale_badge.root(), LayoutStyle::default().display_none());

            rows.push(TradeRowDom {
                root: row,
                time_node,
                side_node,
                price_node,
                size_node,
                notional_node,
                whale_badge,
                visible: false,
                whale_visible: false,
            });
        }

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
            rows,
            scrollbar,
            scroll_offset: 0,
            filtered_indices: Vec::with_capacity(64),
            last_min_notional: 0.0,
            last_sound_enabled: false,
        }
    }

    fn format_trade_time(ts_ms: i64) -> SmolStr {
        let secs = ts_ms / 1_000;
        let Ok(dt) = OffsetDateTime::from_unix_timestamp(secs) else {
            return SmolStr::new_static("--:--:--");
        };
        let utc = dt.to_offset(UtcOffset::UTC);
        SmolStr::from(format!(
            "{:02}:{:02}:{:02}",
            utc.hour(),
            utc.minute(),
            utc.second()
        ))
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
        let _ = self.flow_bar.set_ratio(window, ratio);
        let buy_pct = (ratio * 100.0).round() as u32;
        window.set_text_paint_only(
            self.flow_label,
            SmolStr::from(format!(
                "{} {buy_pct}% / {}%",
                lang.text("widget.prediction_market.trades_net_flow"),
                100 - buy_pct
            )),
        );

        self.filtered_indices.clear();
        for (idx, row) in tape.rows.iter().enumerate() {
            if row.notional >= min_notional {
                self.filtered_indices.push(idx);
            }
        }

        let total_filtered = self.filtered_indices.len();
        let _ = window.set_layout_style(
            self.empty_node,
            if total_filtered == 0 {
                LayoutStyle::default().padding(LogicalEdges::all(px(12.0)))
            } else {
                LayoutStyle::default().display_none()
            },
        );

        let max_off = total_filtered.saturating_sub(TRADE_ROW_POOL);
        if self.scroll_offset > max_off {
            self.scroll_offset = max_off;
        }
        let start = self.scroll_offset;

        let buy_label = lang.text("widget.prediction_market.trades_buy");
        let sell_label = lang.text("widget.prediction_market.trades_sell");

        for (slot_idx, dom) in self.rows.iter_mut().enumerate() {
            if let Some(&tape_idx) = self.filtered_indices.get(start + slot_idx)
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
                let (side_col, side_lbl) = match row.side {
                    TradeSide::Buy => (theme.palette.market_up, buy_label.as_str()),
                    TradeSide::Sell => (theme.palette.market_down, sell_label.as_str()),
                };
                window
                    .set_text_paint_only(dom.time_node, Self::format_trade_time(row.timestamp_ms));
                window.set_text_color(dom.side_node, side_col);
                window.set_text_paint_only(dom.side_node, side_lbl);
                window.set_text_paint_only(dom.price_node, format_odds(row.price, odds_unit));
                window.set_text_paint_only(dom.size_node, format_compact_shares(row.size));
                window.set_text_paint_only(dom.notional_node, format_compact_usdc(row.notional));

                let is_whale = row.notional >= whale_threshold;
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
            } else if dom.visible {
                dom.visible = false;
                let _ = window.set_layout_style(dom.root, LayoutStyle::default().display_none());
            }
        }

        let slot_rect = window
            .node_geometry(self.list_slot)
            .map_or(LogicalRect::ZERO, |g| g.local_rect);
        let vp_len = slot_rect.size.height.0.max(TRADE_ROW_HEIGHT);
        let content_len = (total_filtered as f32) * TRADE_ROW_HEIGHT;
        let off_px = (self.scroll_offset as f32) * TRADE_ROW_HEIGHT;
        self.scrollbar.sync(window, vp_len, content_len, off_px);
    }

    pub fn refresh_locale(&mut self, window: &mut Window, lang: &LanguageState) {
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

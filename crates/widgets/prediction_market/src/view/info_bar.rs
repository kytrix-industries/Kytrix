use std::{cell::RefCell, rc::Rc};

use market_model::prediction::{PredictionEventDetail, PredictionMarketStatus};
use smol_str::SmolStr;
use ui::{
    app::Window,
    controls::{
        button::{Button, ButtonHandle, ButtonTone},
        feedback::{Badge, BadgeHandle, BadgeTone},
        overlay::{Popover, PopoverHandle},
    },
    interaction::{PopupAlign, PopupSide},
    kit::{context::UiContext, icon::IconName},
    math::{LogicalEdges, px},
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextOverflow, TextWrap},
    theme::{ControlSize, TextRole, Theme},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::{
    math::{OverroundClass, OverroundSummary, format_compact_usdc, format_odds},
    store::{TranslationCache, decimal_to_f64},
    view::actions::ViewAction,
};

pub const INFO_BAR_HEIGHT_PX: f32 = 28.0;

#[derive(Clone, Copy)]
pub struct InfoBarSyncParams<'a> {
    pub theme: &'a Theme,
    pub lang: &'a LanguageState,
    pub event: Option<&'a PredictionEventDetail>,
    pub overround: Option<OverroundSummary>,
    pub translation: &'a TranslationCache,
    pub ai_translated: bool,
    pub now_ms: i64,
    pub available_width: f32,
}

#[derive(Clone, Copy)]
pub struct RulesPopoverParams<'a> {
    pub lang: &'a LanguageState,
    pub event: Option<&'a PredictionEventDetail>,
    pub condition_id: Option<&'a str>,
    pub translation: &'a TranslationCache,
    pub ai_translated: bool,
}

pub struct InfoBarView {
    pub root: NodeId,
    title_node: NodeId,
    status_badge: BadgeHandle,
    meta_group: NodeId,
    volume_total_node: NodeId,
    volume_24h_node: NodeId,
    liquidity_node: NodeId,
    countdown_node: NodeId,
    overround_badge: BadgeHandle,
    overround_label_node: Option<NodeId>,
    rules_btn: ButtonHandle,
    rules_popover: Option<PopoverHandle>,
    actions: Rc<RefCell<Vec<ViewAction>>>,
    last_narrow: bool,
    locale_gen: u32,
    has_event: bool,
    last_title: SmolStr,
    last_status_key: Option<(u8, u32)>,
    last_vol_total: Option<(u64, u32)>,
    last_vol_24h: Option<(u64, u32)>,
    last_liquidity: Option<(u64, u32)>,
    last_countdown_key: Option<(i64, u32)>,
    last_overround_key: Option<(i32, i32, OverroundClass)>,
    last_overround_none: bool,
    last_overround_tone: BadgeTone,
    last_overround_len: usize,
}

impl InfoBarView {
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
                .row()
                .width_percent(1.0)
                .min_width(px(0.0))
                .height(px(INFO_BAR_HEIGHT_PX))
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                .align_center()
                .justify_between()
                .gap(px(8.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default().with_border(px(0.0), p.divider),
        );

        let left = ctx.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(6.0), px(0.0))
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_width(px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let mut title_style = ctx.theme.text_style(TextRole::PanelTitle, p.text_primary);
        title_style.wrap = TextWrap::NoWrap;
        title_style.overflow = TextOverflow::Ellipsis;
        title_style.max_lines = Some(1);
        let title_node = ctx.mount_text_styled(
            left,
            SmolStr::new_static(""),
            title_style,
            LayoutStyle::default()
                .flex_grow(0.0)
                .flex_shrink(1.0)
                .min_width(px(0.0)),
        );

        let status_badge = Badge::new(lang.text("widget.prediction_market.status_open"))
            .tone(BadgeTone::Success)
            .live_dot(true)
            .mount(ctx, left);

        let meta_group = ctx.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(8.0), px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );

        let volume_total_node = ctx.mount_text(
            meta_group,
            SmolStr::new_static(""),
            TextRole::NumericCompact,
            p.text_secondary,
            LayoutStyle::default().flex_shrink(0.0),
        );
        let volume_24h_node = ctx.mount_text(
            meta_group,
            SmolStr::new_static(""),
            TextRole::NumericCompact,
            p.text_secondary,
            LayoutStyle::default().flex_shrink(0.0),
        );
        let liquidity_node = ctx.mount_text(
            meta_group,
            SmolStr::new_static(""),
            TextRole::NumericCompact,
            p.text_secondary,
            LayoutStyle::default().flex_shrink(0.0),
        );
        let countdown_node = ctx.mount_text(
            meta_group,
            SmolStr::new_static(""),
            TextRole::NumericCompact,
            p.text_muted,
            LayoutStyle::default().flex_shrink(0.0),
        );

        let overround_badge = Badge::new(SmolStr::new_static("Σ --"))
            .tone(BadgeTone::Neutral)
            .tabular(true)
            .mount(ctx, meta_group);
        let overround_label_node = ctx.window.children(overround_badge.root()).last().copied();
        ctx.window.set_tooltip(
            overround_badge.root(),
            Some(lang.text("widget.prediction_market.overround_tooltip")),
        );

        let act_rules = Rc::clone(&actions);
        let rules_btn = Button::new(lang.text("widget.prediction_market.rules_button"))
            .size(ControlSize::Xs)
            .tone(ButtonTone::Ghost)
            .leading_icon(IconName::Info)
            .mount_with(ctx, root, move || {
                act_rules.borrow_mut().push(ViewAction::ToggleRulesPopover);
            });

        Self {
            root,
            title_node,
            status_badge,
            meta_group,
            volume_total_node,
            volume_24h_node,
            liquidity_node,
            countdown_node,
            overround_badge,
            overround_label_node,
            rules_btn,
            rules_popover: None,
            actions,
            last_narrow: false,
            locale_gen: 0,
            has_event: false,
            last_title: SmolStr::new_static(""),
            last_status_key: None,
            last_vol_total: None,
            last_vol_24h: None,
            last_liquidity: None,
            last_countdown_key: None,
            last_overround_key: None,
            last_overround_none: true,
            last_overround_tone: BadgeTone::Neutral,
            last_overround_len: "Σ --".len(),
        }
    }

    fn format_countdown(end_ms: i64, now_ms: i64, lang: &LanguageState) -> SmolStr {
        let diff = end_ms - now_ms;
        if diff <= 0 {
            return lang.text("widget.prediction_market.countdown_ended");
        }
        let secs = diff / 1_000;
        let days = secs / 86_400;
        let hours = (secs % 86_400) / 3_600;
        let mins = (secs % 3_600) / 60;
        if days > 0 {
            SmolStr::from(format!("{days}d {hours}h"))
        } else if hours > 0 {
            SmolStr::from(format!("{hours}h {mins}m"))
        } else {
            SmolStr::from(format!("{mins}m"))
        }
    }

    pub fn sync(&mut self, window: &mut Window, params: InfoBarSyncParams<'_>) {
        let InfoBarSyncParams {
            theme,
            lang,
            event,
            overround,
            translation,
            ai_translated,
            now_ms,
            available_width,
        } = params;
        let narrow = available_width < 640.0;
        if self.last_narrow != narrow {
            self.last_narrow = narrow;
            let lay = if narrow {
                LayoutStyle::default().display_none()
            } else {
                LayoutStyle::default()
                    .row()
                    .align_center()
                    .gap(px(8.0), px(0.0))
                    .flex_shrink(0.0)
            };
            let _ = window.set_layout_style(self.meta_group, lay);
        }

        let Some(ev) = event else {
            if self.has_event {
                self.has_event = false;
                self.last_title = SmolStr::new_static("");
                self.last_status_key = None;
                self.last_vol_total = None;
                self.last_vol_24h = None;
                self.last_liquidity = None;
                self.last_countdown_key = None;
                window.set_text_paint_only(self.title_node, "");
                window.set_text_paint_only(self.volume_total_node, "");
                window.set_text_paint_only(self.volume_24h_node, "");
                window.set_text_paint_only(self.liquidity_node, "");
                window.set_text_paint_only(self.countdown_node, "");
            }
            return;
        };
        self.has_event = true;

        let title_str = if ai_translated && let Some(t) = translation.title.as_deref() {
            t
        } else {
            ev.title.as_str()
        };
        if self.last_title.as_str() != title_str {
            self.last_title = SmolStr::new(title_str);
            window.set_text_paint_only(self.title_node, title_str);
        }

        let all_resolved = !ev.markets.is_empty()
            && ev
                .markets
                .iter()
                .all(|m| m.status == PredictionMarketStatus::Resolved);
        let any_open = ev
            .markets
            .iter()
            .any(|m| m.open && m.status == PredictionMarketStatus::Open);
        let status_code = if all_resolved {
            2u8
        } else if any_open {
            0u8
        } else {
            1u8
        };
        let status_key = (status_code, self.locale_gen);
        if self.last_status_key != Some(status_key) {
            self.last_status_key = Some(status_key);
            let (st_label, st_tone) = match status_code {
                2 => (
                    lang.text("widget.prediction_market.status_resolved"),
                    BadgeTone::Info,
                ),
                0 => (
                    lang.text("widget.prediction_market.status_open"),
                    BadgeTone::Success,
                ),
                _ => (
                    lang.text("widget.prediction_market.status_closed"),
                    BadgeTone::Warning,
                ),
            };
            self.status_badge
                .set_content(window, st_label, st_tone, theme);
        }

        let vol_total_key = ev
            .volume
            .map(|v| (decimal_to_f64(v).to_bits(), self.locale_gen));
        if self.last_vol_total != vol_total_key {
            self.last_vol_total = vol_total_key;
            let vol_total_text = ev
                .volume
                .map(|v| {
                    SmolStr::from(format!(
                        "{} {}",
                        lang.text("widget.prediction_market.volume"),
                        format_compact_usdc(decimal_to_f64(v))
                    ))
                })
                .unwrap_or_default();
            window.set_text_paint_only(self.volume_total_node, vol_total_text);
        }

        let vol_24h_key = ev
            .volume_24h
            .map(|v| (decimal_to_f64(v).to_bits(), self.locale_gen));
        if self.last_vol_24h != vol_24h_key {
            self.last_vol_24h = vol_24h_key;
            let vol_24h_text = ev
                .volume_24h
                .map(|v| {
                    SmolStr::from(format!(
                        "{} {}",
                        lang.text("widget.prediction_market.volume_24h"),
                        format_compact_usdc(decimal_to_f64(v))
                    ))
                })
                .unwrap_or_default();
            window.set_text_paint_only(self.volume_24h_node, vol_24h_text);
        }

        let liq_key = ev
            .liquidity
            .map(|v| (decimal_to_f64(v).to_bits(), self.locale_gen));
        if self.last_liquidity != liq_key {
            self.last_liquidity = liq_key;
            let liq_text = ev
                .liquidity
                .map(|v| {
                    SmolStr::from(format!(
                        "{} {}",
                        lang.text("widget.prediction_market.liquidity"),
                        format_compact_usdc(decimal_to_f64(v))
                    ))
                })
                .unwrap_or_default();
            window.set_text_paint_only(self.liquidity_node, liq_text);
        }

        let countdown_key = ev.end_time.map(|t| {
            let diff = t.as_i64() - now_ms;
            let bucket = if diff <= 0 { -1 } else { diff / 60_000 };
            (bucket, self.locale_gen)
        });
        if self.last_countdown_key != countdown_key {
            self.last_countdown_key = countdown_key;
            let cd_text = ev
                .end_time
                .map(|t| Self::format_countdown(t.as_i64(), now_ms, lang))
                .unwrap_or_default();
            window.set_text_paint_only(self.countdown_node, cd_text);
        }

        if let Some(ov) = overround {
            let sum_q = (ov.sum_prob * 1_000.0).round() as i32;
            let delta_q = (ov.vig_delta * 1_000.0).round() as i32;
            let ov_key = (sum_q, delta_q, ov.class);
            if self.last_overround_none || self.last_overround_key != Some(ov_key) {
                self.last_overround_none = false;
                self.last_overround_key = Some(ov_key);
                let tone = match ov.class {
                    OverroundClass::Thin => BadgeTone::Success,
                    OverroundClass::Normal => BadgeTone::Neutral,
                    OverroundClass::Wide => BadgeTone::Warning,
                };
                let delta_pp = ov.vig_delta * 100.0;
                let sign = if delta_pp >= 0.0 { "+" } else { "" };
                let label = SmolStr::from(format!(
                    "Σ {} ({sign}{delta_pp:.1}%)",
                    format_odds(ov.sum_prob, crate::config::OddsDisplayUnit::Percent)
                ));
                if tone == self.last_overround_tone
                    && label.len() == self.last_overround_len
                    && let Some(lbl_node) = self.overround_label_node
                {
                    window.set_text_paint_only(lbl_node, label);
                } else {
                    self.last_overround_tone = tone;
                    self.last_overround_len = label.len();
                    self.overround_badge.set_content(window, label, tone, theme);
                }
            }
        } else if !self.last_overround_none {
            self.last_overround_none = true;
            self.last_overround_key = None;
            let label = SmolStr::new_static("Σ --");
            self.last_overround_tone = BadgeTone::Neutral;
            self.last_overround_len = label.len();
            self.overround_badge
                .set_content(window, label, BadgeTone::Neutral, theme);
        }
    }

    pub fn refresh_locale(&mut self, window: &mut Window, lang: &LanguageState) {
        self.locale_gen = self.locale_gen.wrapping_add(1);
        self.last_status_key = None;
        self.last_vol_total = None;
        self.last_vol_24h = None;
        self.last_liquidity = None;
        self.last_countdown_key = None;
        let _ = self
            .rules_btn
            .set_label(window, lang.text("widget.prediction_market.rules_button"));
        window.set_tooltip(
            self.overround_badge.root(),
            Some(lang.text("widget.prediction_market.overround_tooltip")),
        );
    }

    pub fn toggle_rules_popover(
        &mut self,
        ctx: &mut UiContext<'_>,
        params: RulesPopoverParams<'_>,
    ) {
        let RulesPopoverParams {
            lang,
            event,
            condition_id,
            translation,
            ai_translated,
        } = params;
        if let Some(pop) = self.rules_popover.take() {
            pop.dismiss(ctx.window);
            return;
        }
        let anchor = self.rules_btn.root();
        if !ctx.window.is_alive(anchor) {
            return;
        }

        let rules_title = lang.text("widget.prediction_market.rules_title");
        let desc_text: SmolStr = event
            .and_then(|ev| {
                if ai_translated && let Some(t) = translation.description.as_deref() {
                    Some(SmolStr::from(t))
                } else {
                    ev.description.clone()
                }
            })
            .unwrap_or_else(|| lang.text("widget.prediction_market.no_rules"));
        let source_label = lang.text("widget.prediction_market.resolution_source");
        let source_text = event
            .and_then(|ev| {
                if ai_translated && let Some(t) = translation.resolution_source.as_deref() {
                    Some(SmolStr::from(t))
                } else {
                    ev.resolution_source.clone()
                }
            })
            .unwrap_or_else(|| SmolStr::new_static("—"));
        let vol_total = event.and_then(|ev| ev.volume).map_or_else(
            || SmolStr::new_static("—"),
            |v| format_compact_usdc(decimal_to_f64(v)),
        );
        let vol_24h = event.and_then(|ev| ev.volume_24h).map_or_else(
            || SmolStr::new_static("—"),
            |v| format_compact_usdc(decimal_to_f64(v)),
        );
        let liq = event.and_then(|ev| ev.liquidity).map_or_else(
            || SmolStr::new_static("—"),
            |v| format_compact_usdc(decimal_to_f64(v)),
        );
        let meta_line = SmolStr::from(format!(
            "{}: {} · {}: {} · {}: {}",
            lang.text("widget.prediction_market.volume"),
            vol_total,
            lang.text("widget.prediction_market.volume_24h"),
            vol_24h,
            lang.text("widget.prediction_market.liquidity"),
            liq
        ));
        let ev_id_label = lang.text("widget.prediction_market.event_id");
        let ev_id_text = event
            .map(|ev| ev.event.event_id.clone())
            .unwrap_or_else(|| SmolStr::new_static("—"));
        let cond_label = lang.text("widget.prediction_market.condition_id");
        let cond_text = condition_id
            .filter(|s| !s.is_empty())
            .map_or_else(|| SmolStr::new_static("—"), SmolStr::new);

        let act_dismiss = Rc::clone(&self.actions);
        let handle = Popover::new()
            .side(PopupSide::Bottom)
            .align(PopupAlign::End)
            .offset(4.0)
            .margin(8.0)
            .width(px(340.0))
            .padding(LogicalEdges::all(px(12.0)))
            .a11y_label(rules_title.clone())
            .open_anchored(
                ctx,
                anchor,
                move |c, overlay| {
                    let p = c.theme.palette;
                    let col = c.mount_box(
                        overlay,
                        LayoutStyle::default()
                            .column()
                            .width_percent(1.0)
                            .gap(px(0.0), px(6.0)),
                        VisualStyle::default(),
                    );
                    let _ = c.mount_text(
                        col,
                        rules_title,
                        TextRole::PanelTitle,
                        p.text_primary,
                        LayoutStyle::default(),
                    );
                    let mut body_st = c.theme.text_style(TextRole::Body, p.text_secondary);
                    body_st.wrap = TextWrap::Word;
                    let _ = c.mount_text_styled(
                        col,
                        desc_text,
                        body_st,
                        LayoutStyle::default().width_percent(1.0),
                    );
                    let _ = c.mount_text(
                        col,
                        meta_line,
                        TextRole::NumericCompact,
                        p.text_secondary,
                        LayoutStyle::default().width_percent(1.0),
                    );
                    let _ = c.mount_text(
                        col,
                        SmolStr::from(format!("{source_label}: {source_text}")),
                        TextRole::Meta,
                        p.text_muted,
                        LayoutStyle::default().width_percent(1.0),
                    );
                    let _ = c.mount_text(
                        col,
                        SmolStr::from(format!("{ev_id_label}: {ev_id_text}")),
                        TextRole::Code,
                        p.text_dim,
                        LayoutStyle::default().width_percent(1.0),
                    );
                    let _ = c.mount_text(
                        col,
                        SmolStr::from(format!("{cond_label}: {cond_text}")),
                        TextRole::Code,
                        p.text_dim,
                        LayoutStyle::default().width_percent(1.0),
                    );
                },
                Some(Box::new(move |_, _| {
                    act_dismiss.borrow_mut().push(ViewAction::CloseRulesPopover);
                })),
            );
        self.rules_popover = Some(handle);
    }

    pub fn close_rules_popover(&mut self, window: &mut Window, dismiss_overlay: bool) {
        if let Some(pop) = self.rules_popover.take()
            && dismiss_overlay
        {
            pop.dismiss(window);
        }
    }
}

use std::rc::Rc;

use market_model::prediction::{PredictionEventDetail, PredictionMarket};
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    app::{LocalLayer, Window},
    context::UiContext,
    controls::{
        button::{Button, ButtonTone},
        card::SectionCard,
        feedback::{Badge, BadgeTone, BrandLoader},
        icon::IconName,
        markdown::MarkdownView,
        scroll_area::{ScrollArea, ScrollAreaHandle},
        surface::EmptyState,
    },
    math::{LogicalEdges, px},
    runtime::types::Dispatcher,
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextOverflow, TextWrap},
    theme::{ControlSize, TextRole, Theme},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::{
    math::format_local_date_full,
    store::TranslationCache,
    view::actions::{ActionSink, ChartSurfaceId, ViewAction, push_action},
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RulesOverlayState {
    Content,
    Loading,
    Empty,
    Error(SmolStr),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RulesSignature {
    event_id: SmolStr,
    market_id: Option<SmolStr>,
    locale: i18n::locale::Locale,
    tz_secs: i32,
    translated: bool,
    translation_len: usize,
    market_scheme: ui::theme::MarketColorScheme,
}

pub struct RulesView {
    root: NodeId,
    content_host: NodeId,
    scroll: ScrollAreaHandle,
    content_col: NodeId,
    overlay_slot: NodeId,
    rendered_overlay: Option<RulesOverlayState>,
    content_shown: bool,
    actions: ActionSink,
    dispatcher: Dispatcher,
    last_sig: Option<RulesSignature>,
}

impl RulesView {
    pub(crate) fn mount(
        parent: NodeId,
        ui: &mut UiContext<'_>,
        actions: ActionSink,
        dispatcher: Dispatcher,
    ) -> Self {
        let root = ui.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let content_host = ui.mount_box(
            root,
            rules_content_host_layout(true),
            VisualStyle::default(),
        );
        let scroll = ScrollArea::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .fill()
                    .min_size(px(0.0), px(0.0)),
            )
            .mount(ui, content_host);
        let sp = ui.theme.spacing;
        let content_col = ui.mount_box(
            scroll.viewport(),
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .padding(LogicalEdges::all(sp.sm))
                .gap(px(0.0), sp.sm),
            VisualStyle::default(),
        );
        let overlay_slot = ui.mount_box(
            root,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        ui.set_local_layer(overlay_slot, LocalLayer::Hud);
        Self {
            root,
            content_host,
            scroll,
            content_col,
            overlay_slot,
            rendered_overlay: None,
            content_shown: true,
            actions,
            dispatcher,
            last_sig: None,
        }
    }

    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub fn invalidate(&mut self) {
        self.last_sig = None;
    }

    pub fn apply_theme(&mut self, window: &mut Window, theme: &Theme) {
        self.scroll.sync_theme(window, theme);
        self.last_sig = None;
        if self.rendered_overlay.take().is_some() {
            window.clear_children(self.overlay_slot);
            let _ =
                window.set_layout_style(self.overlay_slot, LayoutStyle::default().display_none());
        }
    }

    pub fn set_overlay_state(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        state: RulesOverlayState,
    ) {
        if self.rendered_overlay.as_ref() == Some(&state) {
            return;
        }
        self.rendered_overlay = Some(state.clone());
        let show_content = matches!(state, RulesOverlayState::Content);
        if self.content_shown != show_content {
            self.content_shown = show_content;
            let _ = ui
                .window
                .set_layout_style(self.content_host, rules_content_host_layout(show_content));
        }
        ui.clear_children(self.overlay_slot);
        match state {
            RulesOverlayState::Content => {
                let _ = ui
                    .window
                    .set_layout_style(self.overlay_slot, LayoutStyle::default().display_none());
            }
            RulesOverlayState::Loading => {
                let _ = ui
                    .window
                    .set_layout_style(self.overlay_slot, rules_overlay_slot_layout());
                BrandLoader::new(px(24.0)).mount(ui, self.overlay_slot);
            }
            RulesOverlayState::Empty => {
                let _ = ui
                    .window
                    .set_layout_style(self.overlay_slot, rules_overlay_slot_layout());
                EmptyState::new(lang.text("widget.prediction_market.no_rules"))
                    .icon(Some(IconName::Empty))
                    .mount(ui, self.overlay_slot);
            }
            RulesOverlayState::Error(err) => {
                let _ = ui
                    .window
                    .set_layout_style(self.overlay_slot, rules_overlay_slot_layout());
                let mut empty =
                    EmptyState::new(lang.text("widget.prediction_market.event_load_failed"))
                        .icon(Some(IconName::AlertTriangle));
                if !err.is_empty() {
                    empty = empty.description(err);
                }
                let box_n = empty.mount(ui, self.overlay_slot);
                let a = Rc::clone(&self.actions);
                let d = self.dispatcher.clone();
                Button::new(lang.text("common.retry"))
                    .tone(ButtonTone::Default)
                    .size(ControlSize::Xs)
                    .mount_with(ui, box_n, move || {
                        push_action(&a, &d, ViewAction::ChartRetry(ChartSurfaceId::Main));
                    });
            }
        }
    }

    pub fn overlay_state(&self) -> Option<&RulesOverlayState> {
        self.rendered_overlay.as_ref()
    }

    pub fn suspend_loading(&mut self, window: &mut Window) {
        if matches!(self.rendered_overlay, Some(RulesOverlayState::Loading)) {
            self.rendered_overlay = None;
            window.clear_children(self.overlay_slot);
            let _ =
                window.set_layout_style(self.overlay_slot, LayoutStyle::default().display_none());
        }
    }

    pub fn sync(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        detail: Option<&PredictionEventDetail>,
        focused_market: Option<&PredictionMarket>,
        utc_offset: UtcOffset,
        ai_translate: bool,
        translations: &TranslationCache,
    ) {
        let Some(detail) = detail else {
            if self.last_sig.is_some() {
                self.last_sig = None;
                ui.clear_children(self.content_col);
            }
            if !matches!(
                self.rendered_overlay,
                Some(RulesOverlayState::Loading | RulesOverlayState::Error(_))
            ) {
                self.set_overlay_state(ui, lang, RulesOverlayState::Empty);
            }
            return;
        };
        if matches!(
            self.rendered_overlay,
            Some(RulesOverlayState::Loading | RulesOverlayState::Error(_))
        ) {
            return;
        }
        self.set_overlay_state(ui, lang, RulesOverlayState::Content);

        let locale = lang.current();
        let sig = RulesSignature {
            event_id: detail.event.event_id.clone(),
            market_id: focused_market.map(|m| m.market.market_id.clone()),
            locale,
            tz_secs: utc_offset.whole_seconds(),
            translated: ai_translate,
            translation_len: translations.len(),
            market_scheme: ui.theme.config.market_scheme,
        };
        if self.last_sig.as_ref() == Some(&sig) {
            return;
        }
        self.last_sig = Some(sig);

        ui.clear_children(self.content_col);
        let sp = ui.theme.spacing;
        let p = ui.theme.palette;

        let event_card = SectionCard::new()
            .title(lang.text("widget.prediction_market.rules.event_section"))
            .padding(LogicalEdges::all(sp.sm))
            .gap(sp.xs)
            .mount(ui, self.content_col);

        let event_desc = detail.description.as_deref().and_then(|raw| {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                None
            } else if ai_translate {
                let key = format_smolstr!("ev_desc:{}", detail.event.event_id);
                Some(translations.get(locale, key.as_str()).unwrap_or(trimmed))
            } else {
                Some(trimmed)
            }
        });
        match event_desc {
            Some(md) => {
                MarkdownView::new(md).compact(true).mount(ui, event_card);
            }
            None => {
                ui.mount_text(
                    event_card,
                    lang.text("widget.prediction_market.no_rules"),
                    TextRole::Meta,
                    p.text_muted,
                    LayoutStyle::default().width_percent(1.0),
                );
            }
        }

        if let Some(market) = focused_market
            && let Some(raw_md) = market.description.as_deref()
        {
            let trimmed = raw_md.trim();
            let differs = detail
                .description
                .as_deref()
                .map(str::trim)
                .is_none_or(|ev_d| ev_d != trimmed);
            if !trimmed.is_empty() && differs {
                let market_md = if ai_translate {
                    let key = format_smolstr!("mkt_desc:{}", market.market.market_id);
                    translations.get(locale, key.as_str()).unwrap_or(trimmed)
                } else {
                    trimmed
                };
                let market_card = SectionCard::new()
                    .title(lang.text("widget.prediction_market.rules.market_section"))
                    .padding(LogicalEdges::all(sp.sm))
                    .gap(sp.xs)
                    .mount(ui, self.content_col);
                MarkdownView::new(market_md)
                    .compact(true)
                    .mount(ui, market_card);
            }
        }

        let meta_card = SectionCard::new()
            .title(lang.text("widget.prediction_market.rules_title"))
            .padding(LogicalEdges::all(sp.sm))
            .gap(sp.xs)
            .mount(ui, self.content_col);

        if let Some(src) = detail.resolution_source.as_deref()
            && !src.trim().is_empty()
        {
            mount_meta_row(
                ui,
                meta_card,
                lang.text("widget.prediction_market.resolution_source"),
                SmolStr::new(src.trim()),
                false,
            );
        }

        let close_ts = focused_market
            .and_then(|m| m.close_time)
            .or(detail.close_time);
        if let Some(ts) = close_ts {
            mount_meta_row(
                ui,
                meta_card,
                lang.text("widget.prediction_market.rules.close_time"),
                format_local_date_full(ts.as_i64(), utc_offset, lang),
                true,
            );
        }

        let expiry_ts = focused_market.and_then(|m| m.end_time).or(detail.end_time);
        if let Some(ts) = expiry_ts {
            mount_meta_row(
                ui,
                meta_card,
                lang.text("widget.prediction_market.rules.expiry_time"),
                format_local_date_full(ts.as_i64(), utc_offset, lang),
                true,
            );
        }

        if let Some(outcome) = focused_market.and_then(|m| m.resolved_outcome.as_deref())
            && !outcome.trim().is_empty()
        {
            let row = ui.mount_box(
                meta_card,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .align_center()
                    .justify_between()
                    .gap(sp.sm, px(0.0)),
                VisualStyle::default(),
            );
            ui.mount_text(
                row,
                lang.text("widget.prediction_market.resolved_outcome"),
                TextRole::Meta,
                p.text_muted,
                LayoutStyle::default().flex_shrink(0.0),
            );
            Badge::new(SmolStr::new(outcome.trim()))
                .tone(BadgeTone::Success)
                .truncate(true)
                .mount(ui, row);
        }

        if let Some(tick) = focused_market.and_then(|m| m.tick_size) {
            mount_meta_row(
                ui,
                meta_card,
                lang.text("widget.prediction_market.rules.tick_size"),
                SmolStr::new(tick.normalize().to_string()),
                true,
            );
        }

        if let Some(me) = detail.mutually_exclusive {
            let label = if me {
                lang.text("widget.prediction_market.rules.mutually_exclusive")
            } else {
                lang.text("widget.prediction_market.rules.independent_markets")
            };
            let row = ui.mount_box(
                meta_card,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .align_center()
                    .justify_between()
                    .gap(sp.sm, px(0.0)),
                VisualStyle::default(),
            );
            ui.mount_text(
                row,
                lang.text("widget.prediction_market.overround_sum"),
                TextRole::Meta,
                p.text_muted,
                LayoutStyle::default().flex_shrink(0.0),
            );
            Badge::new(label)
                .tone(if me {
                    BadgeTone::Accent
                } else {
                    BadgeTone::Neutral
                })
                .mount(ui, row);
        }

        mount_copyable_id_row(
            ui,
            meta_card,
            lang.text("widget.prediction_market.event_id"),
            detail.event.event_id.clone(),
            lang.text("widget.prediction_market.rules.copy_id"),
            &self.actions,
            &self.dispatcher,
        );

        if let Some(cond_id) = focused_market.and_then(|m| m.condition_id.as_ref())
            && !cond_id.is_empty()
        {
            mount_copyable_id_row(
                ui,
                meta_card,
                lang.text("widget.prediction_market.condition_id"),
                cond_id.clone(),
                lang.text("widget.prediction_market.rules.copy_id"),
                &self.actions,
                &self.dispatcher,
            );
        }

        let venue_name = lang.text(detail.event.route.venue.display_name_key());
        let ext_label = lang
            .translate()
            .try_format(
                "widget.prediction_market.rules.open_external",
                &[("venue", &venue_name)],
            )
            .unwrap_or_else(|| lang.text("widget.prediction_market.rules.open_external_generic"));
        let actions_sink = Rc::clone(&self.actions);
        let disp = self.dispatcher.clone();
        let ext_row = ui.mount_box(
            self.content_col,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center(),
            VisualStyle::default(),
        );
        Button::new(ext_label)
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .leading_icon(IconName::ExternalLink)
            .mount_with(ui, ext_row, move || {
                push_action(&actions_sink, &disp, ViewAction::OpenExternalUrl);
            });
    }
}

fn rules_content_host_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .column()
        .fill()
        .min_size(px(0.0), px(0.0))
        .overflow_hidden();
    if shown { base } else { base.display_none() }
}

fn rules_overlay_slot_layout() -> LayoutStyle {
    LayoutStyle::default()
        .absolute()
        .inset_all(px(0.0))
        .column()
        .align_center()
        .justify_center()
}

fn mount_meta_row(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    label: SmolStr,
    value: SmolStr,
    mono: bool,
) {
    let sp = ui.theme.spacing;
    let p = ui.theme.palette;
    let row = ui.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .justify_between()
            .gap(sp.sm, px(0.0)),
        VisualStyle::default(),
    );
    ui.mount_text(
        row,
        label,
        TextRole::Meta,
        p.text_muted,
        LayoutStyle::default().flex_shrink(0.0),
    );
    let mut ts = ui.theme.text_style(
        if mono {
            TextRole::NumericCompact
        } else {
            TextRole::CompactLabel
        },
        p.text_primary,
    );
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    let val_node = ui.mount_text_styled(
        row,
        value.clone(),
        ts,
        LayoutStyle::default()
            .flex_shrink(1.0)
            .min_width(px(0.0))
            .overflow_hidden(),
    );
    ui.window
        .set_tooltip_when_truncated(row, val_node, Some(value));
}

fn mount_copyable_id_row(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    label: SmolStr,
    value: SmolStr,
    copy_tip: SmolStr,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
) {
    let sp = ui.theme.spacing;
    let p = ui.theme.palette;
    let row = ui.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .justify_between()
            .gap(sp.xs, px(0.0)),
        VisualStyle::default(),
    );
    ui.mount_text(
        row,
        label,
        TextRole::Meta,
        p.text_muted,
        LayoutStyle::default().flex_shrink(0.0),
    );
    let right = ui.mount_box(
        row,
        LayoutStyle::default()
            .row()
            .align_center()
            .gap(sp.xs, px(0.0))
            .flex_shrink(1.0)
            .min_width(px(0.0)),
        VisualStyle::default(),
    );
    let mut ts = ui.theme.text_style(TextRole::Code, p.text_secondary);
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    let id_node = ui.mount_text_styled(
        right,
        value.clone(),
        ts,
        LayoutStyle::default()
            .flex_shrink(1.0)
            .min_width(px(0.0))
            .overflow_hidden(),
    );
    ui.window
        .set_tooltip_when_truncated(right, id_node, Some(value.clone()));
    let sink = Rc::clone(actions);
    let disp = dispatcher.clone();
    Button::icon(IconName::Copy, copy_tip.clone())
        .tone(ButtonTone::Ghost)
        .size(ControlSize::Xs)
        .tooltip(copy_tip)
        .mount_with(ui, right, move || {
            push_action(&sink, &disp, ViewAction::CopyText(value.clone()));
        });
}

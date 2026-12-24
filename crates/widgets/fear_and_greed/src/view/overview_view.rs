use std::{cell::RefCell, rc::Rc};

use i18n::{locale::Locale, t};
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    app::{LocalLayer, Window},
    color::Color,
    controls::{
        button::{Button, ButtonHandle, ButtonStyle},
        feedback::{Badge, BadgeHandle, BadgeTone},
        forms::SectionCard,
        navigation::{ScrollArea, ScrollAreaHandle},
        overlay::{HoverCard, PersistentHoverCardHandle},
        tooltip::Tooltip,
    },
    event::{KeyCode, PointerButton},
    finance::gauge::{ArcGauge, ArcGaugeHandle, ArcGaugeState},
    interaction::{EventPhase, PopupAlign, PopupSide, Propagation, RoutedEvent},
    kit::{context::UiContext, icon::IconName, interactive::attach_row_motion},
    math::{LogicalEdges, LogicalPoint, LogicalPx, LogicalSize, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextOverflow, TextWrap},
    theme::{ControlSize, TextRole, Theme},
    tooltip::TooltipContent,
    tree::{FocusPolicy, NodeId, ScrollAxes},
};
use widget::services::LanguageState;

use crate::{
    analytics::{HistoryReference, MarketSeriesStore, WindowSummary},
    config::SentimentMarket,
    model::{
        MISSING_VALUE, format_observed_timestamp, format_score_delta_int, format_score_hover,
        format_score_int, format_short_date, format_utc_offset, score_bps_to_f32,
    },
    scene::{OverviewBaseScene, OverviewHoverFrame, format_price_tick, level_color},
    view::{
        chart_surface::{ChartHoverSync, ChartSurface, ChartSurfaceMode},
        shell::{ActionSink, ViewAction, emit_action},
    },
};

const GAUGE_CARD_WIDTH_PX: f32 = 184.0;
const HOVER_CARD_WIDTH_PX: f32 = 256.0;
const HOVER_ROW_HEIGHT_PX: f32 = 16.0;

pub struct KpiCardUi {
    pub root: NodeId,
    pub label: NodeId,
    pub date: NodeId,
    pub score_node: NodeId,
    pub level_node: NodeId,
    pub delta_node: NodeId,
}

pub struct OverviewHoverCardUi {
    pub handle: PersistentHoverCardHandle,
    pub date_node: NodeId,
    pub primary_score_node: NodeId,
    pub primary_badge_box: NodeId,
    pub primary_badge_text: NodeId,
    pub ma7_row: NodeId,
    pub ma7_label: NodeId,
    pub ma7_val: NodeId,
    pub ma30_row: NodeId,
    pub ma30_label: NodeId,
    pub ma30_val: NodeId,
    pub comp_row: NodeId,
    pub comp_label: NodeId,
    pub comp_val: NodeId,
    pub price_row: NodeId,
    pub price_label: NodeId,
    pub price_val: NodeId,
    pub price_ret: NodeId,
    schema: Option<(bool, bool, bool, bool)>,
    est_h: f32,
    last_locale: Locale,
    last_comp_market: Option<SentimentMarket>,
    last_price_symbol: SmolStr,
}

pub struct OverviewView {
    pub scroll: ScrollAreaHandle,
    pub root: NodeId,
    pub root_col: NodeId,
    pub wide_top: bool,
    pub top_section: NodeId,
    pub gauge_card: NodeId,
    pub methodology_btn: ButtonHandle,
    pub gauge: ArcGaugeHandle,
    pub delta_label: NodeId,
    pub delta_badge: BadgeHandle,
    pub updated_at_node: NodeId,
    updated_tooltip_text: Rc<RefCell<SmolStr>>,
    pub kpi_grid: NodeId,
    pub kpi_cards: [KpiCardUi; 6],
    kpi_indices: Rc<RefCell<[Option<usize>; 6]>>,
    pub chart: ChartSurface,
    pub dist_strip: NodeId,
    pub dist_divider: NodeId,
    pub dist_bar: NodeId,
    pub dist_segments: [NodeId; 5],
    pub streak_label: NodeId,
    pub percentile_label: NodeId,
    pub mean_label: NodeId,
    pub hover_card: OverviewHoverCardUi,
    visible: bool,
    last_zone_counts: Option<[u32; 5]>,
    last_streak_text: SmolStr,
    last_percentile_text: SmolStr,
    last_mean_text: SmolStr,
    last_hover_badge_tone: Option<BadgeTone>,
    last_price_ret_positive: Option<Option<bool>>,
    last_locale: Locale,
}

impl OverviewView {
    pub fn mount(
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        wide_top: bool,
        market: SentimentMarket,
        lang: &LanguageState,
        on_action: &ActionSink,
    ) -> Self {
        let sp = ctx.theme.spacing;
        let p = ctx.theme.palette;
        let scroll = ScrollArea::new()
            .layout(LayoutStyle::default().column().fill())
            .axes(ScrollAxes::Vertical)
            .mount(ctx, parent);

        let root = scroll.viewport();
        let root_col = ctx.mount_box(
            root,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_height(px(0.0))
                .padding(LogicalEdges::all(sp.sm))
                .gap(px(0.0), sp.sm),
            VisualStyle::default(),
        );

        let top_section = ctx.mount_box(
            root_col,
            top_section_layout(wide_top, sp.sm),
            VisualStyle::default(),
        );

        let gauge_card = SectionCard::new()
            .padding(LogicalEdges::all(sp.sm))
            .gap(sp.xxs)
            .mount(ctx, top_section);
        ctx.set_layout_style(gauge_card, gauge_card_layout(wide_top, &ctx.theme));

        let methodology_wrap = ctx.mount_box(
            gauge_card,
            LayoutStyle::default()
                .row()
                .absolute()
                .inset_all(px(0.0))
                .justify_end()
                .padding(LogicalEdges::all(sp.xs)),
            VisualStyle::default(),
        );
        ctx.set_local_layer(methodology_wrap, LocalLayer::Hud);
        ctx.window.set_pointer_transparent(methodology_wrap, true);
        let methodology_label = lang.text("widget.fear_and_greed.toolbar.methodology");
        let sink_meth = Rc::clone(on_action);
        let methodology_btn = Button::icon(IconName::Info, methodology_label.clone())
            .size(ControlSize::Xs)
            .style(ButtonStyle::TintOnly)
            .tooltip(methodology_label)
            .mount_with(ctx, methodology_wrap, move || {
                emit_action(&sink_meth, ViewAction::ToggleMethodologyPopover);
            });

        let (gw, gh) = gauge_dims(wide_top);
        let gauge = ArcGauge::new(50.0, MISSING_VALUE, gw, gh)
            .band_thresholds(market.thresholds())
            .mount(ctx, gauge_card);

        let delta_row = ctx.mount_box(
            gauge_card,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .justify_center()
                .gap(sp.xs, px(0.0)),
            VisualStyle::default(),
        );
        let delta_label = ctx.mount_text_styled(
            delta_row,
            lang.text("widget.fear_and_greed.vs_yesterday"),
            ctx.theme.text_style(TextRole::Meta, p.text_secondary),
            LayoutStyle::default(),
        );
        let delta_badge = Badge::new(MISSING_VALUE)
            .tone(BadgeTone::Neutral)
            .tabular(true)
            .mount(ctx, delta_row);

        let mut ts_style = ctx
            .theme
            .text_style(TextRole::NumericCompact, p.text_muted)
            .tabular();
        ts_style.align = TextAlign::Center;
        ts_style.wrap = TextWrap::NoWrap;
        ts_style.overflow = TextOverflow::Ellipsis;
        ts_style.max_lines = Some(1);
        let updated_at_node = ctx.mount_text_styled(
            gauge_card,
            MISSING_VALUE,
            ts_style,
            LayoutStyle::default().width_percent(1.0).min_width(px(0.0)),
        );
        let updated_tooltip_text = Rc::new(RefCell::new(SmolStr::new_static("")));
        let tip_ref = Rc::clone(&updated_tooltip_text);
        Tooltip::attach_dynamic(ctx, updated_at_node, move || {
            let txt = tip_ref.borrow().clone();
            (!txt.is_empty()).then(|| TooltipContent::plain(txt).with_tabular_nums(true))
        });

        let kpi_grid = ctx.mount_box(
            top_section,
            kpi_grid_layout(wide_top, sp.sm),
            VisualStyle::default(),
        );

        let kpi_indices = Rc::new(RefCell::new([None; 6]));
        let keys = [
            "widget.fear_and_greed.yesterday",
            "widget.fear_and_greed.last_week",
            "widget.fear_and_greed.last_month",
            "widget.fear_and_greed.last_year",
            "widget.fear_and_greed.yearly_high",
            "widget.fear_and_greed.yearly_low",
        ];
        let kpi_cards = std::array::from_fn(|slot| {
            mount_kpi_card(
                ctx,
                KpiCardMountSpec {
                    kpi_grid,
                    slot_idx: slot,
                    key: keys[slot],
                    wide_top,
                    kpi_indices: &kpi_indices,
                },
                lang,
                on_action,
            )
        });

        let chart = ChartSurface::mount(ctx, root_col, ChartSurfaceMode::Overview, lang, on_action);

        let dist_strip = ctx.mount_box(
            root_col,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .gap(px(0.0), sp.xs)
                .flex_shrink(0.0),
            VisualStyle::default(),
        );

        let dist_divider = ctx.mount_box(
            dist_strip,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(p.divider),
        );

        let dist_bar = ctx.mount_box(
            dist_strip,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(6.0))
                .gap(px(1.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default()
                .with_background(p.control)
                .with_radius(ctx.theme.radius.pill),
        );
        let dist_segments = std::array::from_fn(|idx| {
            ctx.mount_box(
                dist_bar,
                LayoutStyle::default().height_percent(1.0).flex_grow(1.0),
                VisualStyle::default().with_background(p.sentiment_scale[idx]),
            )
        });

        let dist_meta = ctx.mount_box(
            dist_strip,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .wrap()
                .align_center()
                .justify_between()
                .gap(sp.md, sp.xxs),
            VisualStyle::default(),
        );
        let mut meta_ts = ctx
            .theme
            .text_style(TextRole::CompactLabel, p.text_secondary)
            .tabular();
        meta_ts.wrap = TextWrap::NoWrap;
        let streak_label =
            ctx.mount_text_styled(dist_meta, "", meta_ts.clone(), LayoutStyle::default());
        let percentile_label =
            ctx.mount_text_styled(dist_meta, "", meta_ts.clone(), LayoutStyle::default());
        let mean_label = ctx.mount_text_styled(dist_meta, "", meta_ts, LayoutStyle::default());

        let hover_card = build_hover_card(ctx, lang);

        Self {
            scroll,
            root,
            root_col,
            wide_top,
            top_section,
            gauge_card,
            methodology_btn,
            gauge,
            delta_label,
            delta_badge,
            updated_at_node,
            updated_tooltip_text,
            kpi_grid,
            kpi_cards,
            kpi_indices,
            chart,
            dist_strip,
            dist_divider,
            dist_bar,
            dist_segments,
            streak_label,
            percentile_label,
            mean_label,
            hover_card,
            visible: true,
            last_zone_counts: None,
            last_streak_text: SmolStr::new_static(""),
            last_percentile_text: SmolStr::new_static(""),
            last_mean_text: SmolStr::new_static(""),
            last_hover_badge_tone: None,
            last_price_ret_positive: None,
            last_locale: lang.current(),
        }
    }

    pub fn set_visible(&mut self, window: &mut Window, visible: bool, theme: &Theme) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        let layout = if visible {
            LayoutStyle::default().column().fill()
        } else {
            self.hover_card.handle.hide(window, theme);
            LayoutStyle::default().display_none()
        };
        let _ = window.set_layout_style(self.scroll.outer(), layout);
    }

    pub fn plot_size(&self, window: &Window) -> (f32, f32) {
        self.chart.plot_size(window)
    }

    pub const fn methodology_anchor(&self) -> NodeId {
        self.methodology_btn.root()
    }

    pub fn apply_wide_top(&mut self, window: &mut Window, wide_top: bool, theme: &Theme) -> bool {
        if self.wide_top == wide_top {
            return false;
        }
        self.wide_top = wide_top;
        let sp = theme.spacing;
        let _ = window.set_layout_style(self.top_section, top_section_layout(wide_top, sp.sm));
        let _ = window.set_layout_style(self.gauge_card, gauge_card_layout(wide_top, theme));
        let _ = window.set_layout_style(self.kpi_grid, kpi_grid_layout(wide_top, sp.sm));
        for card in &self.kpi_cards {
            let _ = window.set_layout_style(card.root, kpi_card_layout(wide_top, theme));
        }
        let (gw, gh) = gauge_dims(wide_top);
        let _ = self.gauge.set_size(window, gw, gh, theme);
        true
    }

    pub fn apply_theme_or_locale(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
    ) {
        let p = theme.palette;
        let cur_locale = lang.current();
        let locale_changed = self.last_locale != cur_locale;
        self.last_locale = cur_locale;

        self.scroll.sync_theme(window, theme);
        let _ = window.set_visual_style(
            self.gauge_card,
            theme.surface_visual(ui::theme::SurfaceRole::SectionCard),
        );
        for card in &self.kpi_cards {
            let _ = window.set_visual_style(
                card.root,
                theme.surface_visual(ui::theme::SurfaceRole::SectionCard),
            );
            let m = theme.motion;
            window.set_state_style(
                card.root,
                ui::style::NodeStateStyle::default()
                    .with_rest(ui::style::StateStyleTarget {
                        fill: Some(p.section_card),
                        ..Default::default()
                    })
                    .with_hover(ui::style::StateStyleTarget {
                        fill: Some(p.hover_veil),
                        ..Default::default()
                    })
                    .with_pressed(ui::style::StateStyleTarget {
                        fill: Some(p.active_veil),
                        ..Default::default()
                    })
                    .with_focus_ring(theme.focus_ring())
                    .with_durations(m.hover_duration_s, m.press_duration_s),
            );
            window.set_text_color(card.label, p.text_muted);
            window.set_text_color(card.date, p.text_dim);
            window.set_text_color(card.level_node, p.text_secondary);
        }
        window.set_text_color(self.delta_label, p.text_secondary);
        window.set_text_color(self.updated_at_node, p.text_muted);
        self.methodology_btn.sync_theme(window, theme);
        if locale_changed {
            let methodology_label = lang.text("widget.fear_and_greed.toolbar.methodology");
            window.set_a11y_label(self.methodology_btn.root(), methodology_label.clone());
            window.set_tooltip(self.methodology_btn.root(), Some(methodology_label));
        }
        let _ = window.set_visual_style(
            self.dist_divider,
            VisualStyle::default().with_background(p.divider),
        );
        let _ = window.set_visual_style(
            self.dist_bar,
            VisualStyle::default()
                .with_background(p.control)
                .with_radius(theme.radius.pill),
        );
        for (idx, &seg) in self.dist_segments.iter().enumerate() {
            let _ = window.set_visual_style(
                seg,
                VisualStyle::default().with_background(p.sentiment_scale[idx]),
            );
        }
        window.set_text_color(self.streak_label, p.text_secondary);
        window.set_text_color(self.percentile_label, p.text_secondary);
        window.set_text_color(self.mean_label, p.text_secondary);

        self.chart
            .apply_theme_or_locale(window, theme, lang, locale_changed);
        self.hover_card.handle.apply_theme(window, theme);
        let comp_market = self
            .hover_card
            .last_comp_market
            .unwrap_or(SentimentMarket::UsStocks);
        self.sync_hover_card_static_labels(window, lang, comp_market, None);
        self.last_hover_badge_tone = None;
        self.last_price_ret_positive = None;
    }

    pub fn sync_summary(
        &mut self,
        window: &mut Window,
        store: &MarketSeriesStore,
        window_summary: &WindowSummary,
        time_zone: UtcOffset,
        lang: &LanguageState,
        theme: &Theme,
    ) -> bool {
        let level = store.current_level();
        let score_f = score_bps_to_f32(store.current_score_bps);
        let yesterday_f = store
            .reference
            .yesterday
            .map(|r| score_bps_to_f32(r.score_bps));
        let gauge_state = ArcGaugeState::new(score_f, level.localized_label(lang))
            .yesterday_score(yesterday_f)
            .band_thresholds(store.market.thresholds());
        let gauge_changed = self.gauge.set_state(window, gauge_state, theme);

        window.set_text(
            self.delta_label,
            lang.text("widget.fear_and_greed.vs_yesterday"),
        );

        let (delta_text, delta_tone) = match store.reference.yesterday {
            Some(y) => {
                let (txt, diff) = format_score_delta_int(store.current_score_bps, y.score_bps);
                let tone = if diff > 0 {
                    BadgeTone::Up
                } else if diff < 0 {
                    BadgeTone::Down
                } else {
                    BadgeTone::Neutral
                };
                (txt, tone)
            }
            None => (SmolStr::new_static(MISSING_VALUE), BadgeTone::Neutral),
        };
        self.delta_badge
            .set_content(window, delta_text, delta_tone, theme);

        let ts_str = if store.updated_at_ms > 0 {
            format_observed_timestamp(store.updated_at_ms, time_zone)
        } else {
            SmolStr::new_static(MISSING_VALUE)
        };
        window.set_text(self.updated_at_node, ts_str.clone());
        let tip_str = if store.updated_at_ms > 0 {
            let tz_str = format_utc_offset(time_zone);
            t!(
                lang.translate(),
                "widget.fear_and_greed.updated_at",
                time = ts_str,
                tz = tz_str
            )
        } else {
            SmolStr::new_static("")
        };
        *self.updated_tooltip_text.borrow_mut() = tip_str;

        let refs: [(Option<HistoryReference>, &str); 6] = [
            (store.reference.yesterday, "widget.fear_and_greed.yesterday"),
            (store.reference.last_week, "widget.fear_and_greed.last_week"),
            (
                store.reference.last_month,
                "widget.fear_and_greed.last_month",
            ),
            (store.reference.last_year, "widget.fear_and_greed.last_year"),
            (
                store.reference.yearly_high,
                "widget.fear_and_greed.yearly_high",
            ),
            (
                store.reference.yearly_low,
                "widget.fear_and_greed.yearly_low",
            ),
        ];

        {
            let mut indices = self.kpi_indices.borrow_mut();
            for (slot, (ref_opt, key)) in refs.iter().enumerate() {
                let ui = &self.kpi_cards[slot];
                let lbl_text = lang.text(key);
                window.set_text(ui.label, lbl_text.clone());
                window.set_a11y_label(ui.root, lbl_text);
                if let Some(item) = ref_opt {
                    indices[slot] = Some(item.history_idx);
                    window.set_text(ui.date, format_short_date(item.date));
                    window.set_text(ui.score_node, format_score_int(item.score_bps));
                    window.set_text_color(ui.score_node, level_color(item.level, theme));
                    window.set_text(ui.level_node, item.level.localized_label(lang));

                    let (delta_str, diff) =
                        format_score_delta_int(store.current_score_bps, item.score_bps);
                    let delta_col = if diff > 0 {
                        theme.palette.market_up
                    } else if diff < 0 {
                        theme.palette.market_down
                    } else {
                        theme.palette.text_muted
                    };
                    window.set_text(ui.delta_node, delta_str);
                    window.set_text_color(ui.delta_node, delta_col);
                } else {
                    indices[slot] = None;
                    window.set_text(ui.date, MISSING_VALUE);
                    window.set_text(ui.score_node, MISSING_VALUE);
                    window.set_text_color(ui.score_node, theme.palette.text_muted);
                    window.set_text(ui.level_node, "");
                    window.set_text(ui.delta_node, "");
                }
            }
        }

        self.sync_distribution(window, store, window_summary, lang);
        gauge_changed
    }

    pub fn sync_distribution(
        &mut self,
        window: &mut Window,
        store: &MarketSeriesStore,
        summary: &WindowSummary,
        lang: &LanguageState,
    ) {
        let total = summary.stats.count;
        let counts = if total == 0 {
            [0; 5]
        } else {
            summary.stats.zone_counts
        };
        if self.last_zone_counts != Some(counts) {
            self.last_zone_counts = Some(counts);
            for (idx, &seg) in self.dist_segments.iter().enumerate() {
                let count = counts[idx];
                if total == 0 || count == 0 {
                    let _ = window.set_layout_style(seg, LayoutStyle::default().display_none());
                } else {
                    let _ = window.set_layout_style(
                        seg,
                        LayoutStyle::default()
                            .height_percent(1.0)
                            .flex_grow(count as f32),
                    );
                }
            }
        }

        let streak_text = format_smolstr!(
            "{}: {}d · {}",
            lang.text("widget.fear_and_greed.stats.streak"),
            store.streak.days,
            store.streak.level.localized_label(lang),
        );
        let pct_text = summary
            .percentile_rank
            .map(|p| {
                format_smolstr!(
                    "{}: P{}",
                    lang.text("widget.fear_and_greed.stats.percentile"),
                    p
                )
            })
            .unwrap_or_else(|| SmolStr::new_static(MISSING_VALUE));
        let mean_text = summary
            .stats
            .mean_bps
            .map(|m| {
                format_smolstr!(
                    "{}: {}",
                    lang.text("widget.fear_and_greed.stats.mean"),
                    format_score_int(m)
                )
            })
            .unwrap_or_else(|| SmolStr::new_static(MISSING_VALUE));

        if self.last_streak_text != streak_text {
            self.last_streak_text = streak_text.clone();
            window.set_text(self.streak_label, streak_text);
        }
        if self.last_percentile_text != pct_text {
            self.last_percentile_text = pct_text.clone();
            window.set_text(self.percentile_label, pct_text);
        }
        if self.last_mean_text != mean_text {
            self.last_mean_text = mean_text.clone();
            window.set_text(self.mean_label, mean_text);
        }
    }

    pub fn apply_base_scene(
        &mut self,
        window: &mut Window,
        scene: &mut OverviewBaseScene,
        args: OverviewBaseSyncArgs<'_>,
        lang: &LanguageState,
        theme: &Theme,
    ) {
        self.chart.sync_overview_base(
            window,
            theme,
            scene,
            args.canvas_w,
            args.canvas_h,
            args.show_jump_latest,
        );
        self.sync_hover_card_static_labels(window, lang, args.market.other(), args.price_symbol);
        let show_cross = scene.show_cross_market && args.has_comparison;
        let show_price =
            scene.show_price_overlay && scene.price_scale.is_some() && args.price_symbol.is_some();
        self.sync_hover_card_schema(
            window,
            theme,
            scene.show_ma7,
            scene.show_ma30,
            show_cross,
            show_price,
        );
    }

    pub fn set_jump_latest_visible(&mut self, window: &mut Window, visible: bool) {
        self.chart.set_jump_latest_visible(window, visible);
    }

    pub fn apply_hover_frame(
        &mut self,
        window: &mut Window,
        frame: Option<OverviewHoverFrame>,
        market: SentimentMarket,
        canvas_size: (f32, f32),
        lang: &LanguageState,
        theme: &Theme,
    ) {
        let (canvas_w, canvas_h) = canvas_size;
        let Some(frame) = frame else {
            self.chart.sync_hover(window, None, canvas_w, canvas_h);
            self.hover_card.handle.hide(window, theme);
            return;
        };

        let snapped_x = frame.snapped_x;
        let crosshair_y = frame.crosshair_y;
        let payload = frame.payload;
        self.chart.sync_hover(
            window,
            Some(ChartHoverSync {
                snapped_x,
                crosshair_y,
                hover_content: frame.hover_content,
                right_pill: frame.right_pill,
                left_pill: frame.left_pill,
                x_pill: frame.x_pill,
            }),
            canvas_w,
            canvas_h,
        );

        let (show_ma7, show_ma30, show_cross, show_price) = self
            .hover_card
            .schema
            .unwrap_or((false, false, false, false));

        window.set_text_paint_only(self.hover_card.date_node, payload.date_label);
        window.set_text_paint_only(self.hover_card.primary_score_node, payload.score_label);

        let tone = payload.level.badge_tone();
        if self.last_hover_badge_tone != Some(tone) {
            let (fg, bg) = hover_badge_colors(theme, tone);
            let _ = window.set_visual_style(
                self.hover_card.primary_badge_box,
                VisualStyle::default()
                    .with_background(bg)
                    .with_radius(theme.radius.base),
            );
            window.set_text_color(self.hover_card.primary_badge_text, fg);
            self.last_hover_badge_tone = Some(tone);
        }
        window.set_text_paint_only(
            self.hover_card.primary_badge_text,
            payload.level.localized_label(lang),
        );

        if show_ma7 {
            let txt = payload.ma7_bps.map_or_else(
                || SmolStr::new_static(MISSING_VALUE),
                |v| format_score_hover(v, market),
            );
            window.set_text_paint_only(self.hover_card.ma7_val, txt);
        }
        if show_ma30 {
            let txt = payload.ma30_bps.map_or_else(
                || SmolStr::new_static(MISSING_VALUE),
                |v| format_score_hover(v, market),
            );
            window.set_text_paint_only(self.hover_card.ma30_val, txt);
        }
        if show_cross {
            let comp_txt = match (payload.comparison_score_bps, payload.comparison_level) {
                (Some(comp_bps), Some(comp_lvl)) => format_smolstr!(
                    "{} · {}",
                    format_score_hover(comp_bps, payload.comparison_market),
                    comp_lvl.localized_label(lang)
                ),
                _ => SmolStr::new_static(MISSING_VALUE),
            };
            window.set_text_paint_only(self.hover_card.comp_val, comp_txt);
        }
        if show_price {
            let val_txt = payload
                .price_value
                .map_or_else(|| SmolStr::new_static(MISSING_VALUE), format_price_tick);
            window.set_text_paint_only(self.hover_card.price_val, val_txt);
            if let Some(ret) = payload.price_return_pct {
                let pos = Some(ret >= 0.0);
                if self.last_price_ret_positive != Some(pos) {
                    let col = if ret >= 0.0 {
                        theme.palette.market_up
                    } else {
                        theme.palette.market_down
                    };
                    window.set_text_color(self.hover_card.price_ret, col);
                    self.last_price_ret_positive = Some(pos);
                }
                window.set_text_paint_only(
                    self.hover_card.price_ret,
                    format_smolstr!("({ret:+.2}%)"),
                );
            } else {
                if self.last_price_ret_positive != Some(None) {
                    window.set_text_color(self.hover_card.price_ret, theme.palette.text_muted);
                    self.last_price_ret_positive = Some(None);
                }
                window.set_text_paint_only(self.hover_card.price_ret, MISSING_VALUE);
            }
        }

        let plot_screen = window.node_screen_rect(self.chart.plot_host());
        let target_pt = LogicalPoint::new(
            px(plot_screen.origin.x.0 + frame.cursor_x),
            px(plot_screen.origin.y.0 + frame.cursor_y),
        );
        self.hover_card.handle.show_at_point(
            window,
            target_pt,
            Some(LogicalSize::new(
                px(HOVER_CARD_WIDTH_PX),
                px(self.hover_card.est_h),
            )),
            theme,
        );
    }

    pub fn move_hover_cursor(
        &mut self,
        window: &mut Window,
        cursor_x: f32,
        crosshair_y: f32,
        left_pill: Option<&(f32, SmolStr, Color)>,
        right_pill: &(f32, SmolStr, Color),
        canvas_h: f32,
        theme: &Theme,
    ) {
        self.chart
            .sync_hover_cursor_y(window, crosshair_y, left_pill, right_pill, canvas_h);
        let plot_screen = window.node_screen_rect(self.chart.plot_host());
        let target_pt = LogicalPoint::new(
            px(plot_screen.origin.x.0 + cursor_x),
            px(plot_screen.origin.y.0 + crosshair_y),
        );
        self.hover_card.handle.show_at_point(
            window,
            target_pt,
            Some(LogicalSize::new(
                px(HOVER_CARD_WIDTH_PX),
                px(self.hover_card.est_h),
            )),
            theme,
        );
    }

    fn sync_hover_card_static_labels(
        &mut self,
        window: &mut Window,
        lang: &LanguageState,
        comp_market: SentimentMarket,
        price_symbol: Option<&str>,
    ) {
        let cur_locale = lang.current();
        if self.hover_card.last_locale != cur_locale {
            self.hover_card.last_locale = cur_locale;
            self.hover_card.last_comp_market = None;
            window.set_text(
                self.hover_card.ma7_label,
                lang.text("widget.fear_and_greed.overlay.ma7"),
            );
            window.set_text(
                self.hover_card.ma30_label,
                lang.text("widget.fear_and_greed.overlay.ma30"),
            );
        }
        if self.hover_card.last_comp_market != Some(comp_market) {
            self.hover_card.last_comp_market = Some(comp_market);
            let market_key = match comp_market {
                SentimentMarket::Crypto => "widget.fear_and_greed.tab.crypto",
                SentimentMarket::UsStocks => "widget.fear_and_greed.tab.us_stocks",
            };
            window.set_text(self.hover_card.comp_label, lang.text(market_key));
        }
        if let Some(sym) = price_symbol
            && self.hover_card.last_price_symbol.as_str() != sym
        {
            self.hover_card.last_price_symbol = SmolStr::from(sym);
            window.set_text(self.hover_card.price_label, sym);
        }
    }

    fn sync_hover_card_schema(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        show_ma7: bool,
        show_ma30: bool,
        show_cross: bool,
        show_price: bool,
    ) {
        let next = (show_ma7, show_ma30, show_cross, show_price);
        if self.hover_card.schema == Some(next) {
            return;
        }
        self.hover_card.schema = Some(next);
        let _ = window.set_layout_style(
            self.hover_card.ma7_row,
            if show_ma7 {
                hover_row_layout()
            } else {
                LayoutStyle::default().display_none()
            },
        );
        let _ = window.set_layout_style(
            self.hover_card.ma30_row,
            if show_ma30 {
                hover_row_layout()
            } else {
                LayoutStyle::default().display_none()
            },
        );
        let _ = window.set_layout_style(
            self.hover_card.comp_row,
            if show_cross {
                hover_row_layout()
            } else {
                LayoutStyle::default().display_none()
            },
        );
        let _ = window.set_layout_style(
            self.hover_card.price_row,
            if show_price {
                hover_row_layout()
            } else {
                LayoutStyle::default().display_none()
            },
        );

        let extra_rows = usize::from(show_ma7)
            + usize::from(show_ma30)
            + usize::from(show_cross)
            + usize::from(show_price);
        let items = 2 + extra_rows;
        let sp = theme.spacing;
        let rows_h = 15.0 + 20.0 + (extra_rows as f32) * HOVER_ROW_HEIGHT_PX;
        let gaps_h = (items.saturating_sub(1) as f32) * sp.xs.value();
        self.hover_card.est_h = 2.0 * sp.sm.value() + rows_h + gaps_h;
    }

    pub fn unmount_overlays(&mut self, window: &mut Window) {
        self.hover_card.handle.unmount(window);
    }
}

struct KpiCardMountSpec<'a> {
    kpi_grid: NodeId,
    slot_idx: usize,
    key: &'a str,
    wide_top: bool,
    kpi_indices: &'a Rc<RefCell<[Option<usize>; 6]>>,
}

pub struct OverviewBaseSyncArgs<'a> {
    pub market: SentimentMarket,
    pub has_comparison: bool,
    pub price_symbol: Option<&'a str>,
    pub canvas_w: f32,
    pub canvas_h: f32,
    pub show_jump_latest: bool,
}

fn mount_kpi_card(
    ctx: &mut UiContext<'_>,
    spec: KpiCardMountSpec<'_>,
    lang: &LanguageState,
    on_action: &ActionSink,
) -> KpiCardUi {
    let sp = ctx.theme.spacing;
    let p = ctx.theme.palette;
    let root = SectionCard::new()
        .padding(LogicalEdges::all(sp.sm))
        .gap(sp.xs)
        .mount(ctx, spec.kpi_grid);
    ctx.set_layout_style(root, kpi_card_layout(spec.wide_top, &ctx.theme));
    ctx.set_a11y(root, accesskit::Role::Button, lang.text(spec.key), None);
    ctx.set_focusable(root, FocusPolicy::TabStop);
    ctx.set_cursor(root, Cursor::Pointer);
    attach_row_motion(ctx, root, p.section_card, false);

    let indices = Rc::clone(spec.kpi_indices);
    let slot_idx = spec.slot_idx;
    let sink = Rc::clone(on_action);
    ctx.window.on_event(root, EventPhase::Target, move |ev, _| {
        if is_routed_activate(&ev.event)
            && let Some(hist_idx) = indices.borrow()[slot_idx]
        {
            emit_action(&sink, ViewAction::LocateHistoryIdx(hist_idx));
            return Propagation::Stop;
        }
        Propagation::Continue
    });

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
    ctx.window.set_pointer_transparent(top_row, true);

    let mut lbl_ts = ctx.theme.text_style(TextRole::Meta, p.text_muted);
    lbl_ts.wrap = TextWrap::NoWrap;
    lbl_ts.overflow = TextOverflow::Ellipsis;
    lbl_ts.max_lines = Some(1);
    let label = ctx.mount_text_styled(
        top_row,
        lang.text(spec.key),
        lbl_ts,
        LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
    );
    ctx.window.set_pointer_transparent(label, true);

    let mut date_ts = ctx
        .theme
        .text_style(TextRole::NumericCompact, p.text_dim)
        .tabular();
    date_ts.wrap = TextWrap::NoWrap;
    let date = ctx.mount_text_styled(
        top_row,
        MISSING_VALUE,
        date_ts,
        LayoutStyle::default().flex_shrink(0.0),
    );
    ctx.window.set_pointer_transparent(date, true);

    let mut score_ts = ctx
        .theme
        .text_style(TextRole::DisplayKpi, p.text_muted)
        .tabular();
    score_ts.wrap = TextWrap::NoWrap;
    let score_node = ctx.mount_text_styled(
        root,
        MISSING_VALUE,
        score_ts,
        LayoutStyle::default().width_percent(1.0),
    );
    ctx.window.set_pointer_transparent(score_node, true);

    let bot_row = ctx.mount_box(
        root,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .justify_between()
            .gap(sp.xs, px(0.0)),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(bot_row, true);

    let mut level_ts = ctx.theme.text_style(TextRole::Meta, p.text_secondary);
    level_ts.wrap = TextWrap::NoWrap;
    level_ts.overflow = TextOverflow::Ellipsis;
    level_ts.max_lines = Some(1);
    let level_node = ctx.mount_text_styled(
        bot_row,
        "",
        level_ts,
        LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
    );
    ctx.window.set_pointer_transparent(level_node, true);

    let mut delta_ts = ctx
        .theme
        .text_style(TextRole::NumericCompact, p.text_muted)
        .tabular();
    delta_ts.font_weight = 500;
    delta_ts.wrap = TextWrap::NoWrap;
    let delta_node = ctx.mount_text_styled(
        bot_row,
        "",
        delta_ts,
        LayoutStyle::default().flex_shrink(0.0),
    );
    ctx.window.set_pointer_transparent(delta_node, true);

    KpiCardUi {
        root,
        label,
        date,
        score_node,
        level_node,
        delta_node,
    }
}

fn is_routed_activate(ev: &RoutedEvent) -> bool {
    matches!(
        ev,
        RoutedEvent::PointerUp {
            button: PointerButton::Primary,
            ..
        } | RoutedEvent::KeyDown {
            key: KeyCode::Enter | KeyCode::Space,
            ..
        }
    )
}

fn build_hover_card(ctx: &mut UiContext<'_>, lang: &LanguageState) -> OverviewHoverCardUi {
    let p = ctx.theme.palette;
    let sp = ctx.theme.spacing;
    let mut date_node = None;
    let mut primary_score_node = None;
    let mut primary_badge_box = None;
    let mut primary_badge_text = None;
    let mut ma7_row = None;
    let mut ma7_label = None;
    let mut ma7_val = None;
    let mut ma30_row = None;
    let mut ma30_label = None;
    let mut ma30_val = None;
    let mut comp_row = None;
    let mut comp_label = None;
    let mut comp_val = None;
    let mut price_row = None;
    let mut price_label = None;
    let mut price_val = None;
    let mut price_ret = None;

    let ma7_text = lang.text("widget.fear_and_greed.overlay.ma7");
    let ma30_text = lang.text("widget.fear_and_greed.overlay.ma30");

    let handle = HoverCard::new()
        .side(PopupSide::Right)
        .align(PopupAlign::Start)
        .offset(12.0)
        .margin(8.0)
        .width(px(HOVER_CARD_WIDTH_PX))
        .padding(LogicalEdges::all(sp.sm))
        .animate_enter(false)
        .mount_persistent(ctx, |c, root| {
            let mut date_ts = c
                .theme
                .text_style(TextRole::Meta, p.text_secondary)
                .tabular();
            date_ts.wrap = TextWrap::NoWrap;
            date_node = Some(c.mount_text_styled(
                root,
                "",
                date_ts,
                LayoutStyle::default().width_percent(1.0).height(px(15.0)),
            ));

            let head_row = c.mount_box(
                root,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .height(px(20.0))
                    .align_center()
                    .justify_between()
                    .gap(sp.xs, px(0.0)),
                VisualStyle::default(),
            );
            let mut score_ts = c
                .theme
                .text_style(TextRole::SectionTitle, p.text_primary)
                .tabular();
            score_ts.wrap = TextWrap::NoWrap;
            primary_score_node = Some(c.mount_text_styled(
                head_row,
                "",
                score_ts,
                LayoutStyle::default().width(px(56.0)).flex_shrink(0.0),
            ));
            let badge_box = c.mount_box(
                head_row,
                LayoutStyle::default()
                    .row()
                    .flex_grow(1.0)
                    .min_width(px(0.0))
                    .height(px(18.0))
                    .align_center()
                    .justify_center()
                    .padding(LogicalEdges::xy(px(6.0), px(1.0))),
                VisualStyle::default()
                    .with_background(p.control)
                    .with_radius(c.theme.radius.base),
            );
            let mut badge_ts = c
                .theme
                .text_style(TextRole::CompactLabel, p.text_secondary)
                .tabular();
            badge_ts.align = TextAlign::Center;
            badge_ts.wrap = TextWrap::NoWrap;
            badge_ts.overflow = TextOverflow::Ellipsis;
            badge_ts.max_lines = Some(1);
            let badge_text = c.mount_text_styled(
                badge_box,
                MISSING_VALUE,
                badge_ts,
                LayoutStyle::default().width_percent(1.0).min_width(px(0.0)),
            );
            primary_badge_box = Some(badge_box);
            primary_badge_text = Some(badge_text);

            let mut lbl_ts = c.theme.text_style(TextRole::Meta, p.text_muted);
            lbl_ts.wrap = TextWrap::NoWrap;
            lbl_ts.overflow = TextOverflow::Ellipsis;
            lbl_ts.max_lines = Some(1);

            let mut val_ts = c
                .theme
                .text_style(TextRole::NumericCompact, p.text_primary)
                .tabular();
            val_ts.align = TextAlign::End;
            val_ts.wrap = TextWrap::NoWrap;

            let m7r = c.mount_box(
                root,
                LayoutStyle::default().display_none(),
                VisualStyle::default(),
            );
            ma7_label = Some(c.mount_text_styled(
                m7r,
                ma7_text,
                lbl_ts.clone(),
                LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
            ));
            ma7_val = Some(c.mount_text_styled(
                m7r,
                "",
                val_ts.clone(),
                LayoutStyle::default().width(px(80.0)).flex_shrink(0.0),
            ));
            ma7_row = Some(m7r);

            let m30r = c.mount_box(
                root,
                LayoutStyle::default().display_none(),
                VisualStyle::default(),
            );
            ma30_label = Some(c.mount_text_styled(
                m30r,
                ma30_text,
                lbl_ts.clone(),
                LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
            ));
            ma30_val = Some(c.mount_text_styled(
                m30r,
                "",
                val_ts.clone(),
                LayoutStyle::default().width(px(80.0)).flex_shrink(0.0),
            ));
            ma30_row = Some(m30r);

            let cr = c.mount_box(
                root,
                LayoutStyle::default().display_none(),
                VisualStyle::default(),
            );
            comp_label = Some(c.mount_text_styled(
                cr,
                "",
                lbl_ts.clone(),
                LayoutStyle::default().width(px(96.0)).flex_shrink(0.0),
            ));
            let mut comp_val_ts = val_ts.clone();
            comp_val_ts.overflow = TextOverflow::Ellipsis;
            comp_val_ts.max_lines = Some(1);
            comp_val = Some(c.mount_text_styled(
                cr,
                "",
                comp_val_ts,
                LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
            ));
            comp_row = Some(cr);

            let pr = c.mount_box(
                root,
                LayoutStyle::default().display_none(),
                VisualStyle::default(),
            );
            price_label = Some(c.mount_text_styled(
                pr,
                "",
                lbl_ts,
                LayoutStyle::default().width(px(82.0)).flex_shrink(0.0),
            ));
            let price_right = c.mount_box(
                pr,
                LayoutStyle::default()
                    .row()
                    .flex_grow(1.0)
                    .min_width(px(0.0))
                    .align_center()
                    .justify_end()
                    .gap(px(2.0), px(0.0)),
                VisualStyle::default(),
            );
            price_val = Some(c.mount_text_styled(
                price_right,
                "",
                val_ts.clone(),
                LayoutStyle::default().width(px(72.0)).flex_shrink(0.0),
            ));
            price_ret = Some(c.mount_text_styled(
                price_right,
                "",
                val_ts,
                LayoutStyle::default().width(px(66.0)).flex_shrink(0.0),
            ));
            price_row = Some(pr);
        });
    mark_subtree_pointer_transparent(ctx.window, handle.root());

    OverviewHoverCardUi {
        handle,
        date_node: date_node.expect("hover card date node"),
        primary_score_node: primary_score_node.expect("hover card primary score node"),
        primary_badge_box: primary_badge_box.expect("hover card badge box"),
        primary_badge_text: primary_badge_text.expect("hover card badge text"),
        ma7_row: ma7_row.expect("hover card ma7 row"),
        ma7_label: ma7_label.expect("hover card ma7 label"),
        ma7_val: ma7_val.expect("hover card ma7 val"),
        ma30_row: ma30_row.expect("hover card ma30 row"),
        ma30_label: ma30_label.expect("hover card ma30 label"),
        ma30_val: ma30_val.expect("hover card ma30 val"),
        comp_row: comp_row.expect("hover card comp row"),
        comp_label: comp_label.expect("hover card comp label"),
        comp_val: comp_val.expect("hover card comp val"),
        price_row: price_row.expect("hover card price row"),
        price_label: price_label.expect("hover card price label"),
        price_val: price_val.expect("hover card price val"),
        price_ret: price_ret.expect("hover card price ret"),
        schema: None,
        est_h: 64.0,
        last_locale: lang.current(),
        last_comp_market: None,
        last_price_symbol: SmolStr::new_static(""),
    }
}

fn mark_subtree_pointer_transparent(window: &mut Window, root: NodeId) {
    let mut stack = Vec::with_capacity(24);
    stack.push(root);
    while let Some(node) = stack.pop() {
        window.set_pointer_transparent(node, true);
        let mut child = window.first_child(node);
        while let Some(c) = child {
            stack.push(c);
            child = window.next_sibling(c);
        }
    }
}

fn hover_badge_colors(theme: &Theme, tone: BadgeTone) -> (Color, Color) {
    let p = theme.palette;
    match tone {
        BadgeTone::Danger => (p.danger, p.danger_soft),
        BadgeTone::Warning => (p.warning, p.warning_soft),
        BadgeTone::Success => (p.success, p.success_soft),
        BadgeTone::Neutral => (p.text_secondary, p.control),
        BadgeTone::Accent => (p.accent, p.accent_soft),
        BadgeTone::Up => (p.market_up, p.market_up_soft),
        BadgeTone::Down => (p.market_down, p.market_down_soft),
        BadgeTone::Info => (p.info, p.info_soft),
    }
}

fn hover_row_layout() -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .height(px(HOVER_ROW_HEIGHT_PX))
        .align_center()
        .justify_between()
        .gap(px(6.0), px(0.0))
}

fn top_section_layout(wide_top: bool, gap: LogicalPx) -> LayoutStyle {
    if wide_top {
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .gap(gap, gap)
            .flex_shrink(0.0)
    } else {
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .gap(gap, gap)
            .flex_shrink(0.0)
    }
}

fn gauge_card_layout(wide_top: bool, theme: &Theme) -> LayoutStyle {
    let sp = theme.spacing;
    let base = LayoutStyle::default()
        .column()
        .align_center()
        .justify_between()
        .padding(LogicalEdges::all(sp.sm))
        .gap(px(0.0), sp.xxs)
        .flex_shrink(0.0)
        .relative();
    if wide_top {
        base.width(px(GAUGE_CARD_WIDTH_PX))
    } else {
        base.width_percent(1.0)
    }
}

fn kpi_grid_layout(wide_top: bool, gap: LogicalPx) -> LayoutStyle {
    if wide_top {
        LayoutStyle::default()
            .row()
            .wrap()
            .flex_grow(1.0)
            .min_width(px(0.0))
            .gap(gap, gap)
    } else {
        LayoutStyle::default()
            .row()
            .wrap()
            .width_percent(1.0)
            .gap(gap, gap)
    }
}

fn kpi_card_layout(wide_top: bool, theme: &Theme) -> LayoutStyle {
    let sp = theme.spacing;
    let base = LayoutStyle::default()
        .column()
        .flex_grow(1.0)
        .padding(LogicalEdges::all(sp.sm))
        .gap(px(0.0), sp.xs)
        .justify_between();
    if wide_top {
        base.width_percent(0.315).min_width(px(120.0))
    } else {
        base.width_percent(0.47).min_width(px(90.0))
    }
}

fn gauge_dims(wide_top: bool) -> (LogicalPx, LogicalPx) {
    if wide_top {
        (px(160.0), px(104.0))
    } else {
        (px(148.0), px(96.0))
    }
}

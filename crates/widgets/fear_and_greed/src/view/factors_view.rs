use std::rc::Rc;

use i18n::locale::Locale;
use kytrix_model::domains::CnnIndicatorKind;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    app::Window,
    chart::ChartContent,
    controls::{
        feedback::{Badge, BadgeHandle, BadgeTone},
        forms::SectionCard,
        navigation::{ScrollArea, ScrollAreaHandle},
        overlay::{HoverCard, PersistentHoverCardHandle},
    },
    event::{KeyCode, PointerButton},
    interaction::{EventPhase, PopupAlign, PopupSide, Propagation, RoutedEvent},
    kit::{context::UiContext, interactive::attach_row_motion},
    math::{LogicalEdges, LogicalPoint, LogicalSize, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextOverflow, TextWrap},
    theme::{SurfaceRole, TextRole, Theme},
    tree::{FocusPolicy, NodeId, ScrollAxes},
};
use widget::services::LanguageState;

use crate::{
    analytics::DualMarketAnalytics,
    model::{
        MISSING_VALUE, cnn_indicator_desc_key, cnn_indicator_name_key, cnn_indicator_ref_label_key,
        format_indicator_value, format_score_int,
    },
    scene::{FactorBaseScene, FactorHoverFrame, build_factor_sparkline},
    view::{
        chart_surface::{ChartHoverSync, ChartSurface, ChartSurfaceMode},
        shell::{ActionSink, ViewAction, emit_action},
    },
};

const SPARKLINE_W_PX: f32 = 72.0;
const SPARKLINE_H_PX: f32 = 26.0;
const HOVER_CARD_WIDTH_PX: f32 = 244.0;
const HOVER_ROW_HEIGHT_PX: f32 = 16.0;

pub struct FactorCardUi {
    pub kind: CnnIndicatorKind,
    pub root: NodeId,
    pub name_node: NodeId,
    pub badge: BadgeHandle,
    pub value_node: NodeId,
    pub score_node: NodeId,
    pub sparkline_node: NodeId,
}

pub struct FactorHoverCardUi {
    pub handle: PersistentHoverCardHandle,
    pub date_node: NodeId,
    pub value_node: NodeId,
    pub ref_row: NodeId,
    pub ref_label: NodeId,
    pub ref_val: NodeId,
    pub delta_row: NodeId,
    pub delta_val: NodeId,
    has_ref_schema: Option<bool>,
    est_h: f32,
    last_ref_key: Option<&'static str>,
    last_locale: Locale,
}

pub struct FactorsView {
    pub scroll: ScrollAreaHandle,
    pub root: NodeId,
    pub root_col: NodeId,
    pub cards_grid: NodeId,
    pub cards: [FactorCardUi; 7],
    pub detail_area: NodeId,
    pub detail_title: NodeId,
    pub detail_badge: BadgeHandle,
    pub detail_value: NodeId,
    pub detail_desc: NodeId,
    pub detail_divider: NodeId,
    pub chart: ChartSurface,
    pub hover_card: FactorHoverCardUi,
    visible: bool,
    selected_kind: CnnIndicatorKind,
    last_locale: Locale,
}

impl FactorsView {
    pub fn mount(
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        selected: CnnIndicatorKind,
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

        let cards_grid = ctx.mount_box(
            root_col,
            LayoutStyle::default()
                .row()
                .wrap()
                .width_percent(1.0)
                .gap(sp.sm, sp.sm)
                .flex_shrink(0.0),
            VisualStyle::default(),
        );

        let cards = std::array::from_fn(|idx| {
            let kind = CnnIndicatorKind::ALL[idx];
            mount_factor_card(ctx, cards_grid, kind, kind == selected, lang, on_action)
        });

        let detail_area = ctx.mount_box(
            root_col,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_width(px(0.0))
                .min_height(px(230.0)),
            VisualStyle::default(),
        );

        let header = ctx.mount_box(
            detail_area,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .padding(LogicalEdges::new(px(0.0), px(0.0), sp.xs, px(0.0)))
                .gap(px(0.0), sp.xxs)
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let header_top = ctx.mount_box(
            header,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .justify_between()
                .gap(sp.xs, px(0.0)),
            VisualStyle::default(),
        );
        let mut title_ts = ctx.theme.text_style(TextRole::SectionTitle, p.text_primary);
        title_ts.wrap = TextWrap::NoWrap;
        title_ts.overflow = TextOverflow::Ellipsis;
        title_ts.max_lines = Some(1);
        let detail_title = ctx.mount_text_styled(
            header_top,
            lang.text(cnn_indicator_name_key(selected)),
            title_ts,
            LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
        );
        let header_right = ctx.mount_box(
            header_top,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(sp.xs, px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let detail_value = ctx.mount_text_styled(
            header_right,
            MISSING_VALUE,
            ctx.theme
                .text_style(TextRole::Numeric, p.text_primary)
                .tabular(),
            LayoutStyle::default(),
        );
        let detail_badge = Badge::new(MISSING_VALUE)
            .tone(BadgeTone::Neutral)
            .tabular(true)
            .mount(ctx, header_right);

        let mut desc_ts = ctx.theme.text_style(TextRole::Meta, p.text_secondary);
        desc_ts.wrap = TextWrap::Word;
        let detail_desc = ctx.mount_text_styled(
            header,
            lang.text(cnn_indicator_desc_key(selected)),
            desc_ts,
            LayoutStyle::default().width_percent(1.0),
        );

        let detail_divider = ctx.mount_box(
            detail_area,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(p.divider),
        );

        let chart =
            ChartSurface::mount(ctx, detail_area, ChartSurfaceMode::Factors, lang, on_action);

        let hover_card = build_factor_hover_card(ctx, lang);

        Self {
            scroll,
            root,
            root_col,
            cards_grid,
            cards,
            detail_area,
            detail_title,
            detail_badge,
            detail_value,
            detail_desc,
            detail_divider,
            chart,
            hover_card,
            visible: true,
            selected_kind: selected,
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
        for card in &self.cards {
            let is_sel = card.kind == self.selected_kind;
            apply_factor_card_visual(window, card.root, is_sel, theme);
            window.set_text_color(card.name_node, p.text_primary);
            window.set_text_color(card.value_node, p.text_primary);
            window.set_text_color(card.score_node, p.text_muted);
        }
        window.set_text_color(self.detail_title, p.text_primary);
        window.set_text_color(self.detail_value, p.text_primary);
        window.set_text_color(self.detail_desc, p.text_secondary);
        let _ = window.set_visual_style(
            self.detail_divider,
            VisualStyle::default().with_background(p.divider),
        );
        self.chart
            .apply_theme_or_locale(window, theme, lang, locale_changed);
        self.hover_card.handle.apply_theme(window, theme);
        self.sync_hover_card_ref_schema(window, theme, self.selected_kind, lang);
    }

    pub fn sync_cards_and_header(
        &mut self,
        window: &mut Window,
        analytics: &DualMarketAnalytics,
        selected: CnnIndicatorKind,
        lang: &LanguageState,
        theme: &Theme,
    ) {
        self.selected_kind = selected;
        for card in &mut self.cards {
            let is_sel = card.kind == selected;
            apply_factor_card_visual(window, card.root, is_sel, theme);
            let name = lang.text(cnn_indicator_name_key(card.kind));
            window.set_text(card.name_node, name.clone());
            window.set_a11y_label(card.root, name);
            window.set_tooltip(
                card.root,
                Some(lang.text(cnn_indicator_desc_key(card.kind))),
            );

            if let Some(factor) = analytics.cnn_factor(card.kind) {
                let lvl = factor.level();
                card.badge
                    .set_content(window, lvl.localized_label(lang), lvl.badge_tone(), theme);
                let val_str = factor.latest_value.map_or_else(
                    || SmolStr::new_static(MISSING_VALUE),
                    |v| format_indicator_value(card.kind, v),
                );
                window.set_text(card.value_node, val_str);
                window.set_text(
                    card.score_node,
                    format_smolstr!(
                        "{}: {}",
                        lang.text("widget.fear_and_greed.factors.score"),
                        format_score_int(factor.current_score_bps)
                    ),
                );
                let spark = build_factor_sparkline(factor, SPARKLINE_W_PX, SPARKLINE_H_PX, theme);
                window.set_chart(card.sparkline_node, spark);
            } else {
                card.badge
                    .set_content(window, MISSING_VALUE, BadgeTone::Neutral, theme);
                window.set_text(card.value_node, MISSING_VALUE);
                window.set_text(card.score_node, "");
                window.set_chart(card.sparkline_node, ChartContent::new());
            }
        }

        self.sync_detail_header(window, analytics, selected, lang, theme);
    }

    pub fn sync_card_selection(
        &mut self,
        window: &mut Window,
        analytics: &DualMarketAnalytics,
        selected: CnnIndicatorKind,
        lang: &LanguageState,
        theme: &Theme,
    ) {
        let prev = self.selected_kind;
        if prev != selected {
            self.selected_kind = selected;
            apply_factor_card_visual(window, self.cards[prev.index()].root, false, theme);
            apply_factor_card_visual(window, self.cards[selected.index()].root, true, theme);
        }
        self.sync_detail_header(window, analytics, selected, lang, theme);
    }

    fn sync_detail_header(
        &mut self,
        window: &mut Window,
        analytics: &DualMarketAnalytics,
        selected: CnnIndicatorKind,
        lang: &LanguageState,
        theme: &Theme,
    ) {
        window.set_text(
            self.detail_title,
            lang.text(cnn_indicator_name_key(selected)),
        );
        window.set_text(
            self.detail_desc,
            lang.text(cnn_indicator_desc_key(selected)),
        );
        if let Some(factor) = analytics.cnn_factor(selected) {
            let lvl = factor.level();
            self.detail_badge.set_content(
                window,
                lvl.localized_label(lang),
                lvl.badge_tone(),
                theme,
            );
            let val_str = factor.latest_value.map_or_else(
                || SmolStr::new_static(MISSING_VALUE),
                |v| format_indicator_value(selected, v),
            );
            window.set_text(self.detail_value, val_str);
        } else {
            self.detail_badge
                .set_content(window, MISSING_VALUE, BadgeTone::Neutral, theme);
            window.set_text(self.detail_value, MISSING_VALUE);
        }
        self.sync_hover_card_ref_schema(window, theme, selected, lang);
    }

    pub fn apply_base_scene(
        &mut self,
        window: &mut Window,
        scene: &mut FactorBaseScene,
        canvas_w: f32,
        canvas_h: f32,
        theme: &Theme,
    ) {
        self.chart
            .sync_factor_base(window, theme, scene, canvas_w, canvas_h);
    }

    pub fn clear_charts(&mut self, window: &mut Window, theme: &Theme) {
        self.chart.clear(window);
        self.hover_card.handle.hide(window, theme);
    }

    pub fn apply_hover_frame(
        &mut self,
        window: &mut Window,
        frame: Option<FactorHoverFrame>,
        canvas_size: (f32, f32),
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
                left_pill: None,
                x_pill: frame.x_pill,
            }),
            canvas_w,
            canvas_h,
        );

        let has_ref = self.hover_card.has_ref_schema.unwrap_or(false);

        window.set_text_paint_only(self.hover_card.date_node, payload.date_label);
        window.set_text_paint_only(self.hover_card.value_node, payload.value_label);

        if has_ref {
            let ref_txt = payload
                .reference_label
                .unwrap_or_else(|| SmolStr::new_static(MISSING_VALUE));
            let delta_txt = payload
                .delta_label
                .unwrap_or_else(|| SmolStr::new_static(MISSING_VALUE));
            window.set_text_paint_only(self.hover_card.ref_val, ref_txt);
            window.set_text_paint_only(self.hover_card.delta_val, delta_txt);
        }

        let plot_screen = window.node_screen_rect(self.chart.plot_host());
        let target_pt = LogicalPoint::new(
            px(plot_screen.origin.x.0 + snapped_x),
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

    fn sync_hover_card_ref_schema(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        selected: CnnIndicatorKind,
        lang: &LanguageState,
    ) {
        let ref_key = cnn_indicator_ref_label_key(selected);
        let has_ref = ref_key.is_some();
        let cur_locale = lang.current();
        if (self.hover_card.last_ref_key != ref_key || self.hover_card.last_locale != cur_locale)
            && let Some(key) = ref_key
        {
            window.set_text(self.hover_card.ref_label, lang.text(key));
        }
        self.hover_card.last_ref_key = ref_key;
        self.hover_card.last_locale = cur_locale;
        self.sync_hover_card_schema(window, theme, has_ref);
    }

    fn sync_hover_card_schema(&mut self, window: &mut Window, theme: &Theme, has_ref: bool) {
        if self.hover_card.has_ref_schema == Some(has_ref) {
            return;
        }
        self.hover_card.has_ref_schema = Some(has_ref);
        let _ = window.set_layout_style(
            self.hover_card.ref_row,
            if has_ref {
                hover_row_layout()
            } else {
                LayoutStyle::default().display_none()
            },
        );
        let _ = window.set_layout_style(
            self.hover_card.delta_row,
            if has_ref {
                hover_row_layout()
            } else {
                LayoutStyle::default().display_none()
            },
        );

        let extra_rows: usize = if has_ref { 2 } else { 0 };
        let items: usize = 2 + extra_rows;
        let sp = theme.spacing;
        let rows_h = 15.0 + 20.0 + (extra_rows as f32) * HOVER_ROW_HEIGHT_PX;
        let gaps_h = (items.saturating_sub(1) as f32) * sp.xs.value();
        self.hover_card.est_h = 2.0 * sp.sm.value() + rows_h + gaps_h;
    }

    pub fn unmount_overlays(&mut self, window: &mut Window) {
        self.hover_card.handle.unmount(window);
    }
}

fn apply_factor_card_visual(window: &mut Window, card: NodeId, selected: bool, theme: &Theme) {
    let p = theme.palette;
    let m = theme.motion;
    if selected {
        let _ = window.set_visual_style(
            card,
            VisualStyle::default()
                .with_background(p.accent_soft)
                .with_radius(theme.radius.base),
        );
        window.set_state_style(
            card,
            ui::style::NodeStateStyle::default()
                .with_rest(ui::style::StateStyleTarget {
                    fill: Some(p.accent_soft),
                    ..Default::default()
                })
                .with_hover(ui::style::StateStyleTarget {
                    fill: Some(p.accent_soft_hover),
                    ..Default::default()
                })
                .with_pressed(ui::style::StateStyleTarget {
                    fill: Some(p.accent_soft_press),
                    ..Default::default()
                })
                .with_focus_ring(theme.focus_ring())
                .with_durations(m.hover_duration_s, m.press_duration_s),
        );
    } else {
        let _ = window.set_visual_style(card, theme.surface_visual(SurfaceRole::SectionCard));
        window.set_state_style(
            card,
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
    }
}

fn mount_factor_card(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    kind: CnnIndicatorKind,
    selected: bool,
    lang: &LanguageState,
    on_action: &ActionSink,
) -> FactorCardUi {
    let sp = ctx.theme.spacing;
    let p = ctx.theme.palette;
    let root = SectionCard::new()
        .padding(LogicalEdges::all(sp.xs))
        .gap(sp.xxs)
        .mount(ctx, parent);
    ctx.set_layout_style(
        root,
        LayoutStyle::default()
            .column()
            .flex_grow(1.0)
            .flex_basis(px(148.0))
            .min_width(px(136.0))
            .padding(LogicalEdges::all(sp.xs))
            .gap(px(0.0), sp.xxs),
    );
    if selected {
        attach_row_motion(ctx, root, p.accent_soft, false);
        ctx.set_visual_style(
            root,
            VisualStyle::default()
                .with_background(p.accent_soft)
                .with_radius(ctx.theme.radius.base),
        );
    } else {
        attach_row_motion(ctx, root, p.section_card, false);
    }
    ctx.set_a11y(
        root,
        accesskit::Role::Button,
        lang.text(cnn_indicator_name_key(kind)),
        None,
    );
    ctx.set_focusable(root, FocusPolicy::TabStop);
    ctx.set_cursor(root, Cursor::Pointer);
    ctx.window
        .set_tooltip(root, Some(lang.text(cnn_indicator_desc_key(kind))));
    let sink = Rc::clone(on_action);
    ctx.window.on_event(root, EventPhase::Target, move |ev, _| {
        if matches!(
            ev.event,
            RoutedEvent::PointerUp {
                button: PointerButton::Primary,
                ..
            } | RoutedEvent::KeyDown {
                key: KeyCode::Enter | KeyCode::Space,
                ..
            }
        ) {
            emit_action(&sink, ViewAction::SelectCnnIndicator(kind));
            return Propagation::Stop;
        }
        Propagation::Continue
    });

    let top = ctx.mount_box(
        root,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .justify_between()
            .gap(sp.xs, px(0.0)),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(top, true);

    let mut name_ts = ctx.theme.text_style(TextRole::CompactLabel, p.text_primary);
    name_ts.wrap = TextWrap::NoWrap;
    name_ts.overflow = TextOverflow::Ellipsis;
    name_ts.max_lines = Some(1);
    let name_node = ctx.mount_text_styled(
        top,
        lang.text(cnn_indicator_name_key(kind)),
        name_ts,
        LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
    );
    ctx.window.set_pointer_transparent(name_node, true);

    let badge = Badge::new(MISSING_VALUE)
        .tone(BadgeTone::Neutral)
        .tabular(true)
        .mount(ctx, top);
    ctx.window.set_pointer_transparent(badge.root(), true);

    let bottom = ctx.mount_box(
        root,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .justify_between()
            .gap(sp.xs, px(0.0)),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(bottom, true);

    let metrics = ctx.mount_box(
        bottom,
        LayoutStyle::default()
            .column()
            .flex_grow(1.0)
            .min_width(px(0.0))
            .gap(px(0.0), px(1.0)),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(metrics, true);

    let value_node = ctx.mount_text_styled(
        metrics,
        MISSING_VALUE,
        ctx.theme
            .text_style(TextRole::NumericCompact, p.text_primary)
            .tabular(),
        LayoutStyle::default(),
    );
    ctx.window.set_pointer_transparent(value_node, true);

    let score_node = ctx.mount_text_styled(
        metrics,
        "",
        ctx.theme.text_style(TextRole::Meta, p.text_muted).tabular(),
        LayoutStyle::default(),
    );
    ctx.window.set_pointer_transparent(score_node, true);

    let sparkline_node = ctx.mount_chart(
        bottom,
        ChartContent::new(),
        LayoutStyle::default()
            .size(px(SPARKLINE_W_PX), px(SPARKLINE_H_PX))
            .flex_shrink(0.0),
    );
    ctx.window.set_pointer_transparent(sparkline_node, true);

    FactorCardUi {
        kind,
        root,
        name_node,
        badge,
        value_node,
        score_node,
        sparkline_node,
    }
}

fn build_factor_hover_card(ctx: &mut UiContext<'_>, lang: &LanguageState) -> FactorHoverCardUi {
    let p = ctx.theme.palette;
    let sp = ctx.theme.spacing;
    let mut date_node = None;
    let mut value_node = None;
    let mut ref_row = None;
    let mut ref_label = None;
    let mut ref_val = None;
    let mut delta_row = None;
    let mut delta_val = None;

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
            let mut head_val_ts = c
                .theme
                .text_style(TextRole::SectionTitle, p.text_primary)
                .tabular();
            head_val_ts.wrap = TextWrap::NoWrap;
            value_node = Some(c.mount_text_styled(
                root,
                "",
                head_val_ts,
                LayoutStyle::default().width_percent(1.0).height(px(20.0)),
            ));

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

            let rr = c.mount_box(
                root,
                LayoutStyle::default().display_none(),
                VisualStyle::default(),
            );
            ref_label = Some(c.mount_text_styled(
                rr,
                "",
                lbl_ts.clone(),
                LayoutStyle::default().width(px(108.0)).flex_shrink(0.0),
            ));
            ref_val = Some(c.mount_text_styled(
                rr,
                "",
                val_ts.clone(),
                LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
            ));
            ref_row = Some(rr);

            let dr = c.mount_box(
                root,
                LayoutStyle::default().display_none(),
                VisualStyle::default(),
            );
            c.mount_text_styled(
                dr,
                "Δ",
                lbl_ts,
                LayoutStyle::default().width(px(40.0)).flex_shrink(0.0),
            );
            delta_val = Some(c.mount_text_styled(
                dr,
                "",
                val_ts,
                LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
            ));
            delta_row = Some(dr);
        });
    mark_subtree_pointer_transparent(ctx.window, handle.root());

    FactorHoverCardUi {
        handle,
        date_node: date_node.expect("factor hover date node"),
        value_node: value_node.expect("factor hover value node"),
        ref_row: ref_row.expect("factor hover ref row"),
        ref_label: ref_label.expect("factor hover ref label"),
        ref_val: ref_val.expect("factor hover ref val"),
        delta_row: delta_row.expect("factor hover delta row"),
        delta_val: delta_val.expect("factor hover delta val"),
        has_ref_schema: None,
        est_h: 64.0,
        last_ref_key: None,
        last_locale: lang.current(),
    }
}

fn mark_subtree_pointer_transparent(window: &mut Window, root: NodeId) {
    let mut stack = Vec::with_capacity(16);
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

fn hover_row_layout() -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .height(px(HOVER_ROW_HEIGHT_PX))
        .align_center()
        .justify_between()
        .gap(px(6.0), px(0.0))
}

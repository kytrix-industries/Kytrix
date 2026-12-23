use kytrix_model::domains::CnnIndicatorKind;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    animation::PropertyKind,
    app::{LocalLayer, Window},
    chart::ChartContent,
    color::Color,
    controls::{
        feedback::{Badge, BadgeHandle, BadgeTone},
        navigation::{ScrollArea, ScrollAreaHandle},
        overlay::{HoverCard, PersistentHoverCardHandle},
    },
    event::{KeyCode, PointerButton},
    interaction::{EventPhase, PopupAlign, PopupSide, Propagation, RoutedEvent},
    kit::context::UiContext,
    math::{LogicalEdges, LogicalPoint, px},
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
    scene::{AxisTick, FactorBaseScene, FactorHoverFrame, XTick, build_factor_sparkline},
    view::shell::{ActionSink, ResponsiveTier, ViewAction, emit_action},
};

const MAX_Y_TICKS: usize = 6;
const MAX_X_TICKS: usize = 7;
const LEFT_AXIS_WIDTH_PX: f32 = 52.0;
const X_AXIS_HEIGHT_PX: f32 = 20.0;
const MASTER_WIDTH_PX: f32 = 280.0;
const SPARKLINE_W_PX: f32 = 72.0;
const SPARKLINE_H_PX: f32 = 26.0;

struct FactorCardUi {
    kind: CnnIndicatorKind,
    root: NodeId,
    name_node: NodeId,
    badge: BadgeHandle,
    value_node: NodeId,
    score_node: NodeId,
    sparkline_node: NodeId,
}

struct FactorHoverCardUi {
    handle: PersistentHoverCardHandle,
    date_node: NodeId,
    value_node: NodeId,
    ref_row: NodeId,
    ref_label: NodeId,
    ref_val: NodeId,
    delta_row: NodeId,
    delta_val: NodeId,
}

pub struct FactorsView {
    pub scroll: ScrollAreaHandle,
    pub root: NodeId,
    pub tier: ResponsiveTier,
    pub split_host: NodeId,
    pub cards_scroll: ScrollAreaHandle,
    pub cards_list: NodeId,
    cards: [FactorCardUi; 7],
    pub detail_card: NodeId,
    pub detail_title: NodeId,
    pub detail_badge: BadgeHandle,
    pub detail_value: NodeId,
    pub detail_desc: NodeId,
    pub plot_row: NodeId,
    pub left_axis_col: NodeId,
    pub left_y_ticks: [NodeId; MAX_Y_TICKS],
    pub latest_left_badge: NodeId,
    pub latest_left_text: NodeId,
    pub hover_left_pill: NodeId,
    pub hover_left_text: NodeId,
    pub left_divider: NodeId,
    pub plot_host: NodeId,
    pub base_chart_node: NodeId,
    pub hover_chart_node: NodeId,
    pub x_divider: NodeId,
    pub x_axis_row: NodeId,
    pub x_left_spacer: NodeId,
    pub x_ticks_host: NodeId,
    pub x_ticks: [NodeId; MAX_X_TICKS],
    pub hover_x_pill: NodeId,
    pub hover_x_text: NodeId,
    hover_card: FactorHoverCardUi,
    visible: bool,
    selected_kind: CnnIndicatorKind,
    hover_chart_non_empty: bool,
    left_y_tick_pos: [f32; MAX_Y_TICKS],
    left_y_tick_labels: [SmolStr; MAX_Y_TICKS],
    x_tick_pos: [f32; MAX_X_TICKS],
    x_tick_labels: [SmolStr; MAX_X_TICKS],
    last_left_badge_y: f32,
    last_left_badge_bg: Option<Color>,
    last_left_badge_text: SmolStr,
    last_hover_left_bg: Option<Color>,
}

impl FactorsView {
    pub fn mount(
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        tier: ResponsiveTier,
        selected: CnnIndicatorKind,
        lang: &LanguageState,
        on_action: &ActionSink,
    ) -> Self {
        let sp = ctx.theme.spacing;
        let scroll = ScrollArea::new()
            .layout(LayoutStyle::default().column().fill())
            .axes(ScrollAxes::Vertical)
            .mount(ctx, parent);
        let root = scroll.viewport();

        let split_host = ctx.mount_box(root, split_layout(tier, sp.sm), VisualStyle::default());
        let cards_scroll = ScrollArea::new()
            .layout(cards_scroll_layout(tier))
            .axes(ScrollAxes::Vertical)
            .mount(ctx, split_host);
        let cards_list = ctx.mount_box(
            cards_scroll.viewport(),
            cards_list_layout(tier, sp.xs),
            VisualStyle::default(),
        );

        let cards = std::array::from_fn(|idx| {
            let kind = CnnIndicatorKind::ALL[idx];
            mount_factor_card(ctx, cards_list, kind, kind == selected, lang, on_action)
        });

        let detail_card = ctx.mount_box(
            split_host,
            detail_card_layout(tier),
            ctx.theme.surface_visual(SurfaceRole::SectionCard),
        );

        let header = ctx.mount_box(
            detail_card,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .padding(LogicalEdges::all(sp.sm))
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
        let mut title_ts = ctx
            .theme
            .text_style(TextRole::SectionTitle, ctx.theme.palette.text_primary);
        title_ts.overflow = TextOverflow::Ellipsis;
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
                .text_style(TextRole::Numeric, ctx.theme.palette.text_primary)
                .tabular(),
            LayoutStyle::default(),
        );
        let detail_badge = Badge::new(MISSING_VALUE)
            .tone(BadgeTone::Neutral)
            .tabular(true)
            .mount(ctx, header_right);

        let mut desc_ts = ctx
            .theme
            .text_style(TextRole::Meta, ctx.theme.palette.text_secondary);
        desc_ts.wrap = TextWrap::Word;
        let detail_desc = ctx.mount_text_styled(
            header,
            lang.text(cnn_indicator_desc_key(selected)),
            desc_ts,
            LayoutStyle::default().width_percent(1.0),
        );

        ctx.mount_box(
            detail_card,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(ctx.theme.palette.divider),
        );

        let plot_row = ctx.mount_box(
            detail_card,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_height(px(130.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let left_axis_col = ctx.mount_box(
            plot_row,
            LayoutStyle::default()
                .relative()
                .width(px(LEFT_AXIS_WIDTH_PX))
                .height_percent(1.0)
                .flex_shrink(0.0)
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let tick_ts = axis_tick_style(&ctx.theme, ctx.theme.palette.text_secondary, TextAlign::End);
        let left_y_ticks = std::array::from_fn(|_| {
            let n = ctx.mount_text_styled(
                left_axis_col,
                "",
                tick_ts.clone(),
                LayoutStyle::default().display_none(),
            );
            ctx.window.set_pointer_transparent(n, true);
            n
        });

        let pill_vis = ctx
            .theme
            .surface_visual(SurfaceRole::Control)
            .with_radius(ctx.theme.radius.base);
        let latest_left_badge = ctx.mount_box(
            left_axis_col,
            LayoutStyle::default().display_none(),
            VisualStyle::default().with_radius(ctx.theme.radius.base),
        );
        ctx.set_local_layer(latest_left_badge, LocalLayer::Raised);
        ctx.window.set_pointer_transparent(latest_left_badge, true);
        let latest_left_text = ctx.mount_text_styled(
            latest_left_badge,
            "",
            axis_tick_style(&ctx.theme, ctx.theme.palette.on_accent, TextAlign::End),
            LayoutStyle::default().width_percent(1.0),
        );
        ctx.window.set_pointer_transparent(latest_left_text, true);

        let hover_left_pill = ctx.mount_box(left_axis_col, hover_y_pill_layout(), pill_vis.clone());
        ctx.set_local_layer(hover_left_pill, LocalLayer::Overlay);
        ctx.window.set_pointer_transparent(hover_left_pill, true);
        ctx.window
            .set_motion_scalar(hover_left_pill, PropertyKind::Opacity, 0.0);
        let hover_left_text = ctx.mount_text_styled(
            hover_left_pill,
            "",
            axis_tick_style(&ctx.theme, ctx.theme.palette.text_primary, TextAlign::End),
            LayoutStyle::default().width_percent(1.0),
        );
        ctx.window.set_pointer_transparent(hover_left_text, true);

        let left_divider = ctx.mount_box(
            plot_row,
            LayoutStyle::default()
                .width(px(1.0))
                .height_percent(1.0)
                .flex_shrink(0.0),
            VisualStyle::default().with_background(ctx.theme.palette.divider),
        );

        let plot_host = ctx.mount_box(
            plot_row,
            LayoutStyle::default()
                .relative()
                .flex_grow(1.0)
                .min_width(px(40.0))
                .height_percent(1.0)
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.set_cursor(plot_host, Cursor::Crosshair);
        ctx.set_focusable(plot_host, FocusPolicy::None);

        let base_chart_node = ctx.mount_chart(
            plot_host,
            ChartContent::new(),
            LayoutStyle::default().absolute().fill(),
        );
        ctx.window.set_pointer_transparent(base_chart_node, true);

        let hover_chart_node = ctx.mount_chart(
            plot_host,
            ChartContent::new(),
            LayoutStyle::default().absolute().fill(),
        );
        ctx.set_local_layer(hover_chart_node, LocalLayer::Overlay);
        ctx.window.set_pointer_transparent(hover_chart_node, true);

        let sink_move = std::rc::Rc::clone(on_action);
        ctx.window
            .on_event(plot_host, EventPhase::Target, move |ev, window| {
                match ev.event {
                    RoutedEvent::PointerMove { position, .. }
                    | RoutedEvent::PointerEnter { position } => {
                        let origin = window.node_screen_rect(plot_host).origin;
                        let local = LogicalPoint::new(
                            px(position.x.0 - origin.x.0),
                            px(position.y.0 - origin.y.0),
                        );
                        emit_action(&sink_move, ViewAction::FactorPlotPointerMove(local));
                        Propagation::Continue
                    }
                    RoutedEvent::PointerLeave | RoutedEvent::PointerCancel => {
                        emit_action(&sink_move, ViewAction::FactorPlotPointerLeave);
                        Propagation::Continue
                    }
                    _ => Propagation::Continue,
                }
            });

        let x_divider = ctx.mount_box(
            detail_card,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(ctx.theme.palette.divider),
        );

        let x_axis_row = ctx.mount_box(
            detail_card,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(X_AXIS_HEIGHT_PX))
                .flex_shrink(0.0)
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let x_left_spacer = ctx.mount_box(
            x_axis_row,
            LayoutStyle::default()
                .width(px(LEFT_AXIS_WIDTH_PX + 1.0))
                .height_percent(1.0)
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let x_ticks_host = ctx.mount_box(
            x_axis_row,
            LayoutStyle::default()
                .relative()
                .flex_grow(1.0)
                .min_width(px(40.0))
                .height_percent(1.0)
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let x_tick_ts = axis_tick_style(
            &ctx.theme,
            ctx.theme.palette.text_secondary,
            TextAlign::Center,
        );
        let x_ticks = std::array::from_fn(|_| {
            let n = ctx.mount_text_styled(
                x_ticks_host,
                "",
                x_tick_ts.clone(),
                LayoutStyle::default().display_none(),
            );
            ctx.window.set_pointer_transparent(n, true);
            n
        });

        let hover_x_pill = ctx.mount_box(x_ticks_host, hover_x_pill_layout(), pill_vis);
        ctx.set_local_layer(hover_x_pill, LocalLayer::Overlay);
        ctx.window.set_pointer_transparent(hover_x_pill, true);
        ctx.window
            .set_motion_scalar(hover_x_pill, PropertyKind::Opacity, 0.0);
        let hover_x_text = ctx.mount_text_styled(
            hover_x_pill,
            "",
            axis_tick_style(
                &ctx.theme,
                ctx.theme.palette.text_primary,
                TextAlign::Center,
            ),
            LayoutStyle::default().width_percent(1.0),
        );
        ctx.window.set_pointer_transparent(hover_x_text, true);

        let hover_card = build_factor_hover_card(ctx);

        Self {
            scroll,
            root,
            tier,
            split_host,
            cards_scroll,
            cards_list,
            cards,
            detail_card,
            detail_title,
            detail_badge,
            detail_value,
            detail_desc,
            plot_row,
            left_axis_col,
            left_y_ticks,
            latest_left_badge,
            latest_left_text,
            hover_left_pill,
            hover_left_text,
            left_divider,
            plot_host,
            base_chart_node,
            hover_chart_node,
            x_divider,
            x_axis_row,
            x_left_spacer,
            x_ticks_host,
            x_ticks,
            hover_x_pill,
            hover_x_text,
            hover_card,
            visible: true,
            selected_kind: selected,
            hover_chart_non_empty: false,
            left_y_tick_pos: [f32::NAN; MAX_Y_TICKS],
            left_y_tick_labels: std::array::from_fn(|_| SmolStr::new_static("")),
            x_tick_pos: [f32::NAN; MAX_X_TICKS],
            x_tick_labels: std::array::from_fn(|_| SmolStr::new_static("")),
            last_left_badge_y: f32::NAN,
            last_left_badge_bg: None,
            last_left_badge_text: SmolStr::new_static(""),
            last_hover_left_bg: None,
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
        window
            .node_geometry(self.plot_host)
            .map_or((0.0, 0.0), |g| {
                (
                    g.local_rect.size.width.0.max(0.0),
                    g.local_rect.size.height.0.max(0.0),
                )
            })
    }

    pub fn apply_tier(&mut self, window: &mut Window, tier: ResponsiveTier, theme: &Theme) -> bool {
        if self.tier == tier {
            return false;
        }
        self.tier = tier;
        let sp = theme.spacing;
        let _ = window.set_layout_style(self.split_host, split_layout(tier, sp.sm));
        let _ = window.set_layout_style(self.cards_scroll.outer(), cards_scroll_layout(tier));
        let _ = window.set_layout_style(self.cards_list, cards_list_layout(tier, sp.xs));
        let _ = window.set_layout_style(self.detail_card, detail_card_layout(tier));
        true
    }

    pub fn sync_theme(&self, window: &mut Window, theme: &Theme) {
        let p = theme.palette;
        self.scroll.sync_theme(window, theme);
        self.cards_scroll.sync_theme(window, theme);
        let _ = window.set_visual_style(
            self.detail_card,
            theme.surface_visual(SurfaceRole::SectionCard),
        );
        let _ = window.set_visual_style(
            self.left_divider,
            VisualStyle::default().with_background(p.divider),
        );
        let _ = window.set_visual_style(
            self.x_divider,
            VisualStyle::default().with_background(p.divider),
        );
        self.hover_card.handle.apply_theme(window, theme);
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
            let mut vis = theme.surface_visual(SurfaceRole::SectionCard);
            if is_sel {
                vis = vis.with_border(px(1.0), theme.palette.accent);
            }
            let _ = window.set_visual_style(card.root, vis);
            window.set_text(card.name_node, lang.text(cnn_indicator_name_key(card.kind)));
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
            let base_vis = theme.surface_visual(SurfaceRole::SectionCard);
            let _ = window.set_visual_style(self.cards[prev.index()].root, base_vis.clone());
            let _ = window.set_visual_style(
                self.cards[selected.index()].root,
                base_vis.with_border(px(1.0), theme.palette.accent),
            );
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
    }

    pub fn apply_base_scene(
        &mut self,
        window: &mut Window,
        scene: &mut FactorBaseScene,
        theme: &Theme,
    ) {
        let content = std::mem::take(&mut scene.content);
        window.set_chart(self.base_chart_node, content);
        apply_y_ticks(
            window,
            &self.left_y_ticks,
            &mut self.left_y_tick_pos,
            &mut self.left_y_tick_labels,
            &scene.left_axis.ticks,
        );
        apply_axis_badge(
            window,
            self.latest_left_badge,
            self.latest_left_text,
            &mut self.last_left_badge_y,
            &mut self.last_left_badge_bg,
            &mut self.last_left_badge_text,
            scene.latest_badge.as_ref(),
            theme,
        );
        apply_x_ticks(
            window,
            &self.x_ticks,
            &mut self.x_tick_pos,
            &mut self.x_tick_labels,
            &scene.x_ticks,
        );
    }

    pub fn clear_charts(&mut self, window: &mut Window, theme: &Theme) {
        window.set_chart(self.base_chart_node, ChartContent::new());
        if self.hover_chart_non_empty {
            self.hover_chart_non_empty = false;
            window.set_chart(self.hover_chart_node, ChartContent::new());
        }
        apply_y_ticks(
            window,
            &self.left_y_ticks,
            &mut self.left_y_tick_pos,
            &mut self.left_y_tick_labels,
            &[],
        );
        apply_axis_badge(
            window,
            self.latest_left_badge,
            self.latest_left_text,
            &mut self.last_left_badge_y,
            &mut self.last_left_badge_bg,
            &mut self.last_left_badge_text,
            None,
            theme,
        );
        apply_x_ticks(
            window,
            &self.x_ticks,
            &mut self.x_tick_pos,
            &mut self.x_tick_labels,
            &[],
        );
        window.set_motion_scalar(self.hover_left_pill, PropertyKind::Opacity, 0.0);
        window.set_motion_scalar(self.hover_x_pill, PropertyKind::Opacity, 0.0);
        self.hover_card.handle.hide(window, theme);
    }

    pub fn apply_hover_frame(
        &mut self,
        window: &mut Window,
        frame: Option<FactorHoverFrame>,
        selected: CnnIndicatorKind,
        lang: &LanguageState,
        theme: &Theme,
    ) {
        let Some(frame) = frame else {
            if self.hover_chart_non_empty {
                self.hover_chart_non_empty = false;
                window.set_chart(self.hover_chart_node, ChartContent::new());
            }
            window.set_motion_scalar(self.hover_left_pill, PropertyKind::Opacity, 0.0);
            window.set_motion_scalar(self.hover_x_pill, PropertyKind::Opacity, 0.0);
            self.hover_card.handle.hide(window, theme);
            return;
        };

        self.hover_chart_non_empty = true;
        window.set_chart(self.hover_chart_node, frame.hover_content);
        apply_hover_axis_pill(
            window,
            self.hover_left_pill,
            self.hover_left_text,
            Some(&frame.left_pill),
            &mut self.last_hover_left_bg,
            theme,
        );

        let pill_w = 72.0_f32;
        let x_left = (frame.x_pill.0 - pill_w * 0.5).max(0.0);
        window.set_motion_scalar(self.hover_x_pill, PropertyKind::TranslateX, x_left);
        window.set_motion_scalar(self.hover_x_pill, PropertyKind::Opacity, 1.0);
        window.set_text_paint_only(self.hover_x_text, frame.x_pill.1.clone());

        window.set_text_paint_only(self.hover_card.date_node, frame.payload.date_label.clone());
        window.set_text_paint_only(
            self.hover_card.value_node,
            frame.payload.value_label.clone(),
        );

        if let (Some(ref_val), Some(ref_key)) = (
            &frame.payload.reference_label,
            cnn_indicator_ref_label_key(selected),
        ) {
            window.set_motion_scalar(self.hover_card.ref_row, PropertyKind::Opacity, 1.0);
            window.set_text_paint_only(self.hover_card.ref_label, lang.text(ref_key));
            window.set_text_paint_only(self.hover_card.ref_val, ref_val.clone());
        } else {
            window.set_motion_scalar(self.hover_card.ref_row, PropertyKind::Opacity, 0.0);
            window.set_text_paint_only(self.hover_card.ref_label, "");
            window.set_text_paint_only(self.hover_card.ref_val, "");
        }

        if let Some(delta) = &frame.payload.delta_label {
            window.set_motion_scalar(self.hover_card.delta_row, PropertyKind::Opacity, 1.0);
            window.set_text_paint_only(self.hover_card.delta_val, delta.clone());
        } else {
            window.set_motion_scalar(self.hover_card.delta_row, PropertyKind::Opacity, 0.0);
            window.set_text_paint_only(self.hover_card.delta_val, "");
        }

        let plot_screen = window.node_screen_rect(self.plot_host);
        let target_pt = LogicalPoint::new(
            px(plot_screen.origin.x.0 + frame.snapped_x + 12.0),
            px(plot_screen.origin.y.0 + frame.crosshair_y.max(16.0)),
        );
        self.hover_card
            .handle
            .show_at_point(window, target_pt, None, theme);
    }

    pub fn unmount_overlays(&mut self, window: &mut Window) {
        self.hover_card.handle.unmount(window);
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
    let mut vis = ctx.theme.surface_visual(SurfaceRole::SectionCard);
    if selected {
        vis = vis.with_border(px(1.0), p.accent);
    }
    let root = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .padding(LogicalEdges::all(sp.xs))
            .gap(px(0.0), sp.xxs)
            .flex_shrink(0.0),
        vis,
    );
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
    let sink = std::rc::Rc::clone(on_action);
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
    name_ts.overflow = TextOverflow::Ellipsis;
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

fn build_factor_hover_card(ctx: &mut UiContext<'_>) -> FactorHoverCardUi {
    let p = ctx.theme.palette;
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
        .width(px(196.0))
        .animate_enter(false)
        .mount_persistent(ctx, |c, root| {
            date_node = Some(
                c.mount_text_styled(
                    root,
                    "",
                    c.theme
                        .text_style(TextRole::Meta, p.text_secondary)
                        .tabular(),
                    LayoutStyle::default().width_percent(1.0).height(px(15.0)),
                ),
            );
            value_node = Some(
                c.mount_text_styled(
                    root,
                    "",
                    c.theme
                        .text_style(TextRole::SectionTitle, p.text_primary)
                        .tabular(),
                    LayoutStyle::default().width_percent(1.0).height(px(20.0)),
                ),
            );
            let rr = c.mount_box(root, hover_row_layout(), VisualStyle::default());
            ref_label = Some(c.mount_text_styled(
                rr,
                "",
                c.theme.text_style(TextRole::Meta, p.text_muted),
                LayoutStyle::default().width(px(84.0)),
            ));
            let mut val_ts = c
                .theme
                .text_style(TextRole::NumericCompact, p.text_primary)
                .tabular();
            val_ts.align = TextAlign::End;
            ref_val = Some(c.mount_text_styled(
                rr,
                "",
                val_ts.clone(),
                LayoutStyle::default().width(px(90.0)),
            ));
            ref_row = Some(rr);

            let dr = c.mount_box(root, hover_row_layout(), VisualStyle::default());
            c.mount_text_styled(
                dr,
                "Δ",
                c.theme.text_style(TextRole::Meta, p.text_muted),
                LayoutStyle::default().width(px(40.0)),
            );
            delta_val =
                Some(c.mount_text_styled(dr, "", val_ts, LayoutStyle::default().width(px(120.0))));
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

fn hover_y_pill_layout() -> LayoutStyle {
    LayoutStyle::default()
        .absolute()
        .inset_xy(px(2.0), px(0.0))
        .width(px((LEFT_AXIS_WIDTH_PX - 4.0).max(16.0)))
        .height(px(18.0))
        .padding(LogicalEdges::xy(px(3.0), px(1.0)))
}

fn hover_x_pill_layout() -> LayoutStyle {
    LayoutStyle::default()
        .absolute()
        .inset_xy(px(0.0), px(2.0))
        .width(px(72.0))
        .height(px(16.0))
        .padding(LogicalEdges::xy(px(4.0), px(1.0)))
}

fn apply_hover_axis_pill(
    window: &mut Window,
    box_node: NodeId,
    text_node: NodeId,
    data: Option<&(f32, SmolStr, Color)>,
    last_bg: &mut Option<Color>,
    theme: &Theme,
) {
    if let Some((y, text, bg)) = data {
        window.set_motion_scalar(box_node, PropertyKind::TranslateY, (y - 9.0).max(1.0));
        window.set_motion_scalar(box_node, PropertyKind::Opacity, 1.0);
        if *last_bg != Some(*bg) {
            let _ = window.set_visual_style(
                box_node,
                VisualStyle::default()
                    .with_background(*bg)
                    .with_radius(theme.radius.base),
            );
            *last_bg = Some(*bg);
        }
        window.set_text_paint_only(text_node, text.clone());
    } else {
        window.set_motion_scalar(box_node, PropertyKind::Opacity, 0.0);
    }
}

fn hover_row_layout() -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .height(px(16.0))
        .align_center()
        .justify_between()
}

fn split_layout(tier: ResponsiveTier, gap: ui::math::LogicalPx) -> LayoutStyle {
    match tier {
        ResponsiveTier::Wide => LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .flex_grow(1.0)
            .min_width(px(0.0))
            .min_height(px(0.0))
            .overflow_hidden()
            .padding(LogicalEdges::all(gap))
            .gap(gap, gap),
        ResponsiveTier::Medium => LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .flex_grow(1.0)
            .min_width(px(0.0))
            .min_height(px(0.0))
            .overflow_hidden()
            .padding(LogicalEdges::all(gap))
            .gap(gap, gap),
        ResponsiveTier::Narrow => LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .min_width(px(0.0))
            .padding(LogicalEdges::all(gap))
            .gap(gap, gap),
    }
}

fn cards_scroll_layout(tier: ResponsiveTier) -> LayoutStyle {
    match tier {
        ResponsiveTier::Wide => LayoutStyle::default()
            .column()
            .width(px(MASTER_WIDTH_PX))
            .min_width(px(0.0))
            .height_percent(1.0)
            .flex_shrink(1.0),
        ResponsiveTier::Medium => LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .min_width(px(0.0))
            .height(px(164.0))
            .flex_shrink(0.0),
        ResponsiveTier::Narrow => LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .min_width(px(0.0))
            .flex_shrink(0.0),
    }
}

fn cards_list_layout(tier: ResponsiveTier, gap: ui::math::LogicalPx) -> LayoutStyle {
    match tier {
        ResponsiveTier::Wide | ResponsiveTier::Narrow => LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .gap(px(0.0), gap),
        ResponsiveTier::Medium => LayoutStyle::default()
            .row()
            .wrap()
            .width_percent(1.0)
            .gap(gap, gap),
    }
}

fn detail_card_layout(tier: ResponsiveTier) -> LayoutStyle {
    match tier {
        ResponsiveTier::Wide | ResponsiveTier::Medium => LayoutStyle::default()
            .column()
            .flex_grow(1.0)
            .min_width(px(0.0))
            .min_height(px(0.0))
            .overflow_hidden(),
        ResponsiveTier::Narrow => LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .min_width(px(0.0))
            .height(px(230.0))
            .flex_shrink(0.0)
            .overflow_hidden(),
    }
}

fn axis_tick_style(theme: &Theme, color: Color, align: TextAlign) -> ui::text::shaper::TextStyle {
    let mut ts = theme.text_style(TextRole::NumericCompact, color).tabular();
    ts.align = align;
    ts.overflow = TextOverflow::Clip;
    ts
}

fn apply_y_ticks(
    window: &mut Window,
    nodes: &[NodeId; MAX_Y_TICKS],
    last_pos: &mut [f32; MAX_Y_TICKS],
    last_labels: &mut [SmolStr; MAX_Y_TICKS],
    ticks: &[AxisTick],
) {
    let w = (LEFT_AXIS_WIDTH_PX - 4.0).max(16.0);
    for (idx, &node) in nodes.iter().enumerate() {
        if let Some(tick) = ticks.get(idx) {
            let ty = (tick.y - 7.0).max(0.0).round();
            if last_pos[idx] != ty {
                last_pos[idx] = ty;
                let _ = window.set_layout_style(
                    node,
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(0.0), px(ty))
                        .width(px(w)),
                );
            }
            if last_labels[idx] != tick.label {
                last_labels[idx] = tick.label.clone();
                window.set_text_paint_only(node, tick.label.clone());
            }
        } else if last_pos[idx].is_finite() {
            last_pos[idx] = f32::NAN;
            last_labels[idx] = SmolStr::new_static("");
            let _ = window.set_layout_style(node, LayoutStyle::default().display_none());
            window.set_text_paint_only(node, "");
        }
    }
}

fn apply_axis_badge(
    window: &mut Window,
    box_node: NodeId,
    text_node: NodeId,
    last_y: &mut f32,
    last_bg: &mut Option<Color>,
    last_text: &mut SmolStr,
    data: Option<&(f32, SmolStr, Color)>,
    theme: &Theme,
) {
    if let Some((y, text, bg)) = data {
        let w = (LEFT_AXIS_WIDTH_PX - 4.0).max(16.0);
        let ty = (*y - 9.0).max(1.0).round();
        if !last_y.is_finite() {
            let _ = window.set_layout_style(
                box_node,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(2.0), px(0.0))
                    .width(px(w))
                    .padding(LogicalEdges::xy(px(3.0), px(1.0))),
            );
            window.set_motion_scalar(box_node, PropertyKind::Opacity, 1.0);
        }
        if *last_y != ty {
            *last_y = ty;
            window.set_motion_scalar(box_node, PropertyKind::TranslateY, ty);
        }
        if *last_bg != Some(*bg) {
            *last_bg = Some(*bg);
            let _ = window.set_visual_style(
                box_node,
                VisualStyle::default()
                    .with_background(*bg)
                    .with_radius(theme.radius.base),
            );
        }
        if *last_text != *text {
            *last_text = text.clone();
            window.set_text_paint_only(text_node, text.clone());
        }
    } else if last_y.is_finite() {
        *last_y = f32::NAN;
        *last_bg = None;
        *last_text = SmolStr::new_static("");
        let _ = window.set_layout_style(box_node, LayoutStyle::default().display_none());
        window.set_text_paint_only(text_node, "");
    }
}

fn apply_x_ticks(
    window: &mut Window,
    nodes: &[NodeId; MAX_X_TICKS],
    last_pos: &mut [f32; MAX_X_TICKS],
    last_labels: &mut [SmolStr; MAX_X_TICKS],
    ticks: &[XTick],
) {
    for (idx, &node) in nodes.iter().enumerate() {
        if let Some(tick) = ticks.get(idx) {
            let tx = (tick.x - 28.0).max(0.0).round();
            if last_pos[idx] != tx {
                last_pos[idx] = tx;
                let _ = window.set_layout_style(
                    node,
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(tx), px(3.0))
                        .width(px(56.0)),
                );
            }
            if last_labels[idx] != tick.label {
                last_labels[idx] = tick.label.clone();
                window.set_text_paint_only(node, tick.label.clone());
            }
        } else if last_pos[idx].is_finite() {
            last_pos[idx] = f32::NAN;
            last_labels[idx] = SmolStr::new_static("");
            let _ = window.set_layout_style(node, LayoutStyle::default().display_none());
            window.set_text_paint_only(node, "");
        }
    }
}

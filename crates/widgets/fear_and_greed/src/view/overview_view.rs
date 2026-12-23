use std::{cell::RefCell, rc::Rc};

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
    finance::gauge::{ArcGauge, ArcGaugeHandle, ArcGaugeState},
    interaction::{EventPhase, PopupAlign, PopupSide, Propagation, RoutedEvent},
    kit::context::UiContext,
    math::{LogicalEdges, LogicalPoint, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextOverflow},
    theme::{SurfaceRole, TextRole, Theme},
    tree::{FocusPolicy, NodeId, ScrollAxes},
};
use widget::services::LanguageState;

use crate::{
    analytics::{HistoryReference, MarketSeriesStore, WindowSummary},
    config::SentimentMarket,
    model::{
        MISSING_VALUE, format_score_delta_int, format_score_hover, format_score_int,
        format_short_date, score_bps_to_f32,
    },
    scene::{OverviewBaseScene, OverviewHoverFrame},
    view::shell::{ActionSink, ResponsiveTier, ViewAction, emit_action},
};

const MAX_Y_TICKS: usize = 6;
const MAX_X_TICKS: usize = 7;
const LEFT_AXIS_WIDTH_PX: f32 = 34.0;
const RIGHT_AXIS_WIDTH_PX: f32 = 54.0;
const X_AXIS_HEIGHT_PX: f32 = 20.0;
const RAIL_WIDTH_PX: f32 = 252.0;

struct ReferenceRowUi {
    label: NodeId,
    date: NodeId,
    delta_node: NodeId,
    score_badge: BadgeHandle,
}

struct HoverCardUi {
    handle: PersistentHoverCardHandle,
    date_node: NodeId,
    primary_score_node: NodeId,
    primary_badge_box: NodeId,
    primary_badge_text: NodeId,
    ma7_row: NodeId,
    ma7_val: NodeId,
    ma30_row: NodeId,
    ma30_val: NodeId,
    comp_row: NodeId,
    comp_label: NodeId,
    comp_val: NodeId,
    price_row: NodeId,
    price_label: NodeId,
    price_val: NodeId,
    price_ret: NodeId,
}

pub struct OverviewView {
    pub scroll: ScrollAreaHandle,
    pub root: NodeId,
    pub tier: ResponsiveTier,
    pub split_host: NodeId,
    pub rail_col: NodeId,
    pub main_col: NodeId,
    pub hero_card: NodeId,
    pub gauge: ArcGaugeHandle,
    pub delta_label: NodeId,
    pub delta_badge: BadgeHandle,
    pub matrix_card: NodeId,
    pub history_title: NodeId,
    pub yearly_title: NodeId,
    ref_rows: [ReferenceRowUi; 6],
    ref_indices: Rc<RefCell<[Option<usize>; 6]>>,
    pub range_track: NodeId,
    pub range_fill: NodeId,
    pub range_thumb: NodeId,
    pub chart_card: NodeId,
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
    pub right_divider: NodeId,
    pub right_axis_col: NodeId,
    pub right_y_ticks: [NodeId; MAX_Y_TICKS],
    pub latest_right_badge: NodeId,
    pub latest_right_text: NodeId,
    pub hover_right_pill: NodeId,
    pub hover_right_text: NodeId,
    pub x_divider: NodeId,
    pub x_axis_row: NodeId,
    pub x_left_spacer: NodeId,
    pub x_ticks_host: NodeId,
    pub x_ticks: [NodeId; MAX_X_TICKS],
    pub hover_x_pill: NodeId,
    pub hover_x_text: NodeId,
    pub x_right_spacer: NodeId,
    pub dist_card: NodeId,
    pub dist_bar: NodeId,
    pub dist_segments: [NodeId; 5],
    pub streak_label: NodeId,
    pub percentile_label: NodeId,
    pub mean_label: NodeId,
    hover_card: HoverCardUi,
    visible: bool,
    hover_chart_non_empty: bool,
    last_right_axis_visible: Option<bool>,
    left_y_tick_pos: [f32; MAX_Y_TICKS],
    left_y_tick_labels: [SmolStr; MAX_Y_TICKS],
    right_y_tick_pos: [f32; MAX_Y_TICKS],
    right_y_tick_labels: [SmolStr; MAX_Y_TICKS],
    x_tick_pos: [f32; MAX_X_TICKS],
    x_tick_labels: [SmolStr; MAX_X_TICKS],
    last_left_badge_y: f32,
    last_left_badge_bg: Option<Color>,
    last_left_badge_text: SmolStr,
    last_right_badge_y: f32,
    last_right_badge_bg: Option<Color>,
    last_right_badge_text: SmolStr,
    last_zone_counts: Option<[u32; 5]>,
    last_streak_text: SmolStr,
    last_percentile_text: SmolStr,
    last_mean_text: SmolStr,
    dist_labels_initialized: bool,
    last_hover_left_bg: Option<Color>,
    last_hover_right_bg: Option<Color>,
    last_hover_badge_tone: Option<BadgeTone>,
    last_price_ret_positive: Option<bool>,
}

impl OverviewView {
    pub fn mount(
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        tier: ResponsiveTier,
        market: SentimentMarket,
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
        let rail_col = ctx.mount_box(split_host, rail_layout(tier, sp.sm), VisualStyle::default());
        let main_col = ctx.mount_box(split_host, main_layout(tier, sp.sm), VisualStyle::default());

        let hero_card = ctx.mount_box(
            rail_col,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .align_center()
                .padding(LogicalEdges::all(sp.sm))
                .gap(px(0.0), sp.xs)
                .flex_shrink(0.0),
            ctx.theme.surface_visual(SurfaceRole::SectionCard),
        );

        let (gw, gh) = gauge_dims(tier);
        let gauge = ArcGauge::new(50.0, MISSING_VALUE, gw, gh)
            .band_thresholds(market.thresholds())
            .mount(ctx, hero_card);

        let delta_row = ctx.mount_box(
            hero_card,
            LayoutStyle::default()
                .row()
                .align_center()
                .justify_center()
                .gap(sp.xs, px(0.0)),
            VisualStyle::default(),
        );
        let delta_label = ctx.mount_text_styled(
            delta_row,
            lang.text("widget.fear_and_greed.vs_yesterday"),
            ctx.theme
                .text_style(TextRole::Meta, ctx.theme.palette.text_secondary),
            LayoutStyle::default(),
        );
        let delta_badge = Badge::new(MISSING_VALUE)
            .tone(BadgeTone::Neutral)
            .tabular(true)
            .mount(ctx, delta_row);

        let matrix_card = ctx.mount_box(
            rail_col,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .padding(LogicalEdges::all(sp.sm))
                .gap(px(0.0), sp.xs)
                .flex_shrink(0.0),
            ctx.theme.surface_visual(SurfaceRole::SectionCard),
        );

        let history_title = ctx.mount_text_styled(
            matrix_card,
            lang.text("widget.fear_and_greed.info_history"),
            ctx.theme
                .text_style(TextRole::CompactLabel, ctx.theme.palette.text_secondary),
            LayoutStyle::default(),
        );

        let ref_indices = Rc::new(RefCell::new([None; 6]));
        let row_keys = [
            "widget.fear_and_greed.yesterday",
            "widget.fear_and_greed.last_week",
            "widget.fear_and_greed.last_month",
            "widget.fear_and_greed.last_year",
            "widget.fear_and_greed.yearly_high",
            "widget.fear_and_greed.yearly_low",
        ];

        let r0 = mount_reference_row(
            ctx,
            matrix_card,
            0,
            row_keys[0],
            &ref_indices,
            lang,
            on_action,
        );
        let r1 = mount_reference_row(
            ctx,
            matrix_card,
            1,
            row_keys[1],
            &ref_indices,
            lang,
            on_action,
        );
        let r2 = mount_reference_row(
            ctx,
            matrix_card,
            2,
            row_keys[2],
            &ref_indices,
            lang,
            on_action,
        );
        let r3 = mount_reference_row(
            ctx,
            matrix_card,
            3,
            row_keys[3],
            &ref_indices,
            lang,
            on_action,
        );

        ctx.mount_box(
            matrix_card,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .margin(LogicalEdges::xy(px(0.0), px(2.0))),
            VisualStyle::default().with_background(ctx.theme.palette.divider),
        );

        let yearly_title = ctx.mount_text_styled(
            matrix_card,
            lang.text("widget.fear_and_greed.yearly_extremes"),
            ctx.theme
                .text_style(TextRole::CompactLabel, ctx.theme.palette.text_secondary),
            LayoutStyle::default(),
        );

        let r4 = mount_reference_row(
            ctx,
            matrix_card,
            4,
            row_keys[4],
            &ref_indices,
            lang,
            on_action,
        );
        let r5 = mount_reference_row(
            ctx,
            matrix_card,
            5,
            row_keys[5],
            &ref_indices,
            lang,
            on_action,
        );

        let range_track = ctx.mount_box(
            matrix_card,
            LayoutStyle::default()
                .relative()
                .width_percent(1.0)
                .height(px(6.0))
                .overflow_hidden(),
            VisualStyle::default()
                .with_background(ctx.theme.palette.control)
                .with_radius(ctx.theme.radius.pill),
        );
        let range_fill = ctx.mount_box(
            range_track,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .width_percent(0.5)
                .height(px(6.0)),
            VisualStyle::default()
                .with_background(ctx.theme.palette.accent)
                .with_radius(ctx.theme.radius.pill),
        );
        let range_thumb = ctx.mount_box(
            range_track,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .size(px(6.0), px(6.0)),
            VisualStyle::default()
                .with_background(ctx.theme.palette.text_primary)
                .with_radius(ctx.theme.radius.pill),
        );

        let chart_card = ctx.mount_box(
            main_col,
            chart_card_layout(tier),
            ctx.theme.surface_visual(SurfaceRole::SectionCard),
        );

        let plot_row = ctx.mount_box(
            chart_card,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_height(px(120.0))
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

        let hover_left_pill = ctx.mount_box(
            left_axis_col,
            hover_y_pill_layout(LEFT_AXIS_WIDTH_PX),
            pill_vis.clone(),
        );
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

        let pointer_panning = Rc::new(RefCell::new(false));
        wire_plot_events(ctx, plot_host, &pointer_panning, on_action);

        let right_divider = ctx.mount_box(
            plot_row,
            LayoutStyle::default().display_none(),
            VisualStyle::default().with_background(ctx.theme.palette.divider),
        );

        let right_axis_col = ctx.mount_box(
            plot_row,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let r_tick_ts = axis_tick_style(
            &ctx.theme,
            ctx.theme.palette.text_secondary,
            TextAlign::Start,
        );
        let right_y_ticks = std::array::from_fn(|_| {
            let n = ctx.mount_text_styled(
                right_axis_col,
                "",
                r_tick_ts.clone(),
                LayoutStyle::default().display_none(),
            );
            ctx.window.set_pointer_transparent(n, true);
            n
        });

        let latest_right_badge = ctx.mount_box(
            right_axis_col,
            LayoutStyle::default().display_none(),
            VisualStyle::default().with_radius(ctx.theme.radius.base),
        );
        ctx.set_local_layer(latest_right_badge, LocalLayer::Raised);
        ctx.window.set_pointer_transparent(latest_right_badge, true);
        let latest_right_text = ctx.mount_text_styled(
            latest_right_badge,
            "",
            axis_tick_style(&ctx.theme, ctx.theme.palette.on_accent, TextAlign::Start),
            LayoutStyle::default().width_percent(1.0),
        );
        ctx.window.set_pointer_transparent(latest_right_text, true);

        let hover_right_pill = ctx.mount_box(
            right_axis_col,
            hover_y_pill_layout(RIGHT_AXIS_WIDTH_PX),
            pill_vis.clone(),
        );
        ctx.set_local_layer(hover_right_pill, LocalLayer::Overlay);
        ctx.window.set_pointer_transparent(hover_right_pill, true);
        ctx.window
            .set_motion_scalar(hover_right_pill, PropertyKind::Opacity, 0.0);
        let hover_right_text = ctx.mount_text_styled(
            hover_right_pill,
            "",
            axis_tick_style(&ctx.theme, ctx.theme.palette.text_primary, TextAlign::Start),
            LayoutStyle::default().width_percent(1.0),
        );
        ctx.window.set_pointer_transparent(hover_right_text, true);

        let x_divider = ctx.mount_box(
            chart_card,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(ctx.theme.palette.divider),
        );

        let x_axis_row = ctx.mount_box(
            chart_card,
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
        ctx.set_cursor(x_ticks_host, Cursor::ResizeEw);
        let xaxis_dragging = Rc::new(RefCell::new(false));
        wire_xaxis_events(ctx, x_ticks_host, &xaxis_dragging, on_action);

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

        let x_right_spacer = ctx.mount_box(
            x_axis_row,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );

        let dist_card = ctx.mount_box(
            main_col,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .padding(LogicalEdges::xy(sp.sm, sp.xs))
                .gap(px(0.0), sp.xs)
                .flex_shrink(0.0),
            ctx.theme.surface_visual(SurfaceRole::SectionCard),
        );

        let dist_bar = ctx.mount_box(
            dist_card,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(6.0))
                .gap(px(1.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default()
                .with_background(ctx.theme.palette.control)
                .with_radius(ctx.theme.radius.pill),
        );
        let dist_segments = std::array::from_fn(|idx| {
            ctx.mount_box(
                dist_bar,
                LayoutStyle::default().height_percent(1.0).flex_grow(1.0),
                VisualStyle::default().with_background(ctx.theme.palette.sentiment_scale[idx]),
            )
        });

        let dist_meta = ctx.mount_box(
            dist_card,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .wrap()
                .align_center()
                .justify_between()
                .gap(sp.md, sp.xxs),
            VisualStyle::default(),
        );
        let meta_ts = ctx
            .theme
            .text_style(TextRole::CompactLabel, ctx.theme.palette.text_secondary)
            .tabular();
        let streak_label =
            ctx.mount_text_styled(dist_meta, "", meta_ts.clone(), LayoutStyle::default());
        let percentile_label = ctx.mount_text_styled(
            dist_meta,
            "",
            meta_ts.clone(),
            LayoutStyle::default().min_width(px(84.0)),
        );
        let mean_label = ctx.mount_text_styled(
            dist_meta,
            "",
            meta_ts,
            LayoutStyle::default().min_width(px(64.0)),
        );

        let hover_card = build_hover_card(ctx);

        Self {
            scroll,
            root,
            tier,
            split_host,
            rail_col,
            main_col,
            hero_card,
            gauge,
            delta_label,
            delta_badge,
            matrix_card,
            history_title,
            yearly_title,
            ref_rows: [r0, r1, r2, r3, r4, r5],
            ref_indices,
            range_track,
            range_fill,
            range_thumb,
            chart_card,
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
            right_divider,
            right_axis_col,
            right_y_ticks,
            latest_right_badge,
            latest_right_text,
            hover_right_pill,
            hover_right_text,
            x_divider,
            x_axis_row,
            x_left_spacer,
            x_ticks_host,
            x_ticks,
            hover_x_pill,
            hover_x_text,
            x_right_spacer,
            dist_card,
            dist_bar,
            dist_segments,
            streak_label,
            percentile_label,
            mean_label,
            hover_card,
            visible: true,
            hover_chart_non_empty: false,
            last_right_axis_visible: None,
            left_y_tick_pos: [f32::NAN; MAX_Y_TICKS],
            left_y_tick_labels: std::array::from_fn(|_| SmolStr::new_static("")),
            right_y_tick_pos: [f32::NAN; MAX_Y_TICKS],
            right_y_tick_labels: std::array::from_fn(|_| SmolStr::new_static("")),
            x_tick_pos: [f32::NAN; MAX_X_TICKS],
            x_tick_labels: std::array::from_fn(|_| SmolStr::new_static("")),
            last_left_badge_y: f32::NAN,
            last_left_badge_bg: None,
            last_left_badge_text: SmolStr::new_static(""),
            last_right_badge_y: f32::NAN,
            last_right_badge_bg: None,
            last_right_badge_text: SmolStr::new_static(""),
            last_zone_counts: None,
            last_streak_text: SmolStr::new_static(""),
            last_percentile_text: SmolStr::new_static(""),
            last_mean_text: SmolStr::new_static(""),
            dist_labels_initialized: false,
            last_hover_left_bg: None,
            last_hover_right_bg: None,
            last_hover_badge_tone: None,
            last_price_ret_positive: None,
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
        let _ = window.set_layout_style(self.rail_col, rail_layout(tier, sp.sm));
        let _ = window.set_layout_style(self.main_col, main_layout(tier, sp.sm));
        let _ = window.set_layout_style(self.chart_card, chart_card_layout(tier));
        let (gw, gh) = gauge_dims(tier);
        let _ = self.gauge.set_size(window, gw, gh, theme);
        true
    }

    pub fn sync_theme(&self, window: &mut Window, theme: &Theme) {
        let p = theme.palette;
        self.scroll.sync_theme(window, theme);
        let card_vis = theme.surface_visual(SurfaceRole::SectionCard);
        let _ = window.set_visual_style(self.hero_card, card_vis.clone());
        let _ = window.set_visual_style(self.matrix_card, card_vis.clone());
        let _ = window.set_visual_style(self.chart_card, card_vis.clone());
        let _ = window.set_visual_style(self.dist_card, card_vis);
        let _ = window.set_visual_style(
            self.left_divider,
            VisualStyle::default().with_background(p.divider),
        );
        let _ = window.set_visual_style(
            self.right_divider,
            VisualStyle::default().with_background(p.divider),
        );
        let _ = window.set_visual_style(
            self.x_divider,
            VisualStyle::default().with_background(p.divider),
        );
        let _ = window.set_visual_style(
            self.range_track,
            VisualStyle::default()
                .with_background(p.control)
                .with_radius(theme.radius.pill),
        );
        let _ = window.set_visual_style(
            self.range_fill,
            VisualStyle::default()
                .with_background(p.accent)
                .with_radius(theme.radius.pill),
        );
        let _ = window.set_visual_style(
            self.range_thumb,
            VisualStyle::default()
                .with_background(p.text_primary)
                .with_radius(theme.radius.pill),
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
        self.hover_card.handle.apply_theme(window, theme);
    }

    pub fn sync_summary(
        &mut self,
        window: &mut Window,
        store: &MarketSeriesStore,
        window_summary: &WindowSummary,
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
        window.set_text(
            self.history_title,
            lang.text("widget.fear_and_greed.info_history"),
        );
        window.set_text(
            self.yearly_title,
            lang.text("widget.fear_and_greed.yearly_extremes"),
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
            let mut indices = self.ref_indices.borrow_mut();
            for (slot, (ref_opt, key)) in refs.iter().enumerate() {
                let ui = &mut self.ref_rows[slot];
                window.set_text(ui.label, lang.text(key));
                if let Some(item) = ref_opt {
                    indices[slot] = Some(item.history_idx);
                    window.set_text(ui.date, format_short_date(item.date));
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
                    ui.score_badge.set_content(
                        window,
                        format_score_int(item.score_bps),
                        item.level.badge_tone(),
                        theme,
                    );
                } else {
                    indices[slot] = None;
                    window.set_text(ui.date, "");
                    window.set_text(ui.delta_node, "");
                    ui.score_badge
                        .set_content(window, MISSING_VALUE, BadgeTone::Neutral, theme);
                }
            }
        }

        let ratio =
            ui::math::clamp_f32(store.reference.yearly_range_ratio.unwrap_or(0.5), 0.0, 1.0);
        let _ = window.set_layout_style(
            self.range_fill,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .width_percent(ratio)
                .height(px(6.0)),
        );
        let track_w = window
            .node_geometry(self.range_track)
            .map_or(24.0, |g| g.local_rect.size.width.0.max(24.0));
        let max_thumb_x = (track_w - 6.0).max(0.0);
        let thumb_x = ui::math::clamp_f32(ratio * max_thumb_x, 0.0, max_thumb_x);
        let _ = window.set_layout_style(
            self.range_thumb,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(thumb_x), px(0.0))
                .size(px(6.0), px(6.0)),
        );

        self.sync_distribution_strip(window, store, window_summary, lang, false);
        gauge_changed
    }

    pub fn sync_distribution(
        &mut self,
        window: &mut Window,
        store: &MarketSeriesStore,
        summary: &WindowSummary,
        lang: &LanguageState,
    ) {
        let paint_only = self.dist_labels_initialized;
        self.sync_distribution_strip(window, store, summary, lang, paint_only);
    }

    fn sync_distribution_strip(
        &mut self,
        window: &mut Window,
        store: &MarketSeriesStore,
        summary: &WindowSummary,
        lang: &LanguageState,
        paint_only: bool,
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
            if paint_only {
                window.set_text_paint_only(self.streak_label, streak_text);
            } else {
                window.set_text(self.streak_label, streak_text);
            }
        }
        if self.last_percentile_text != pct_text {
            self.last_percentile_text = pct_text.clone();
            if paint_only {
                window.set_text_paint_only(self.percentile_label, pct_text);
            } else {
                window.set_text(self.percentile_label, pct_text);
            }
        }
        if self.last_mean_text != mean_text {
            self.last_mean_text = mean_text.clone();
            if paint_only {
                window.set_text_paint_only(self.mean_label, mean_text);
            } else {
                window.set_text(self.mean_label, mean_text);
            }
        }
        self.dist_labels_initialized = true;
    }

    pub fn apply_base_scene(
        &mut self,
        window: &mut Window,
        scene: &mut OverviewBaseScene,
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
            LEFT_AXIS_WIDTH_PX,
            true,
        );
        apply_axis_badge(
            window,
            self.latest_left_badge,
            self.latest_left_text,
            &mut self.last_left_badge_y,
            &mut self.last_left_badge_bg,
            &mut self.last_left_badge_text,
            scene.latest_left_badge.as_ref(),
            LEFT_AXIS_WIDTH_PX,
            theme,
        );

        let right_visible = scene.right_axis.is_some();
        if self.last_right_axis_visible != Some(right_visible) {
            self.last_right_axis_visible = Some(right_visible);
            if right_visible {
                let _ = window.set_layout_style(
                    self.right_divider,
                    LayoutStyle::default()
                        .width(px(1.0))
                        .height_percent(1.0)
                        .flex_shrink(0.0),
                );
                let _ = window.set_layout_style(
                    self.right_axis_col,
                    LayoutStyle::default()
                        .relative()
                        .width(px(RIGHT_AXIS_WIDTH_PX))
                        .height_percent(1.0)
                        .flex_shrink(0.0)
                        .overflow_hidden(),
                );
                let _ = window.set_layout_style(
                    self.x_right_spacer,
                    LayoutStyle::default()
                        .width(px(RIGHT_AXIS_WIDTH_PX + 1.0))
                        .height_percent(1.0)
                        .flex_shrink(0.0),
                );
            } else {
                let _ = window
                    .set_layout_style(self.right_divider, LayoutStyle::default().display_none());
                let _ = window
                    .set_layout_style(self.right_axis_col, LayoutStyle::default().display_none());
                let _ = window
                    .set_layout_style(self.x_right_spacer, LayoutStyle::default().display_none());
                window.set_motion_scalar(self.hover_right_pill, PropertyKind::Opacity, 0.0);
            }
        }

        if let Some(right_axis) = &scene.right_axis {
            apply_y_ticks(
                window,
                &self.right_y_ticks,
                &mut self.right_y_tick_pos,
                &mut self.right_y_tick_labels,
                &right_axis.ticks,
                RIGHT_AXIS_WIDTH_PX,
                false,
            );
            apply_axis_badge(
                window,
                self.latest_right_badge,
                self.latest_right_text,
                &mut self.last_right_badge_y,
                &mut self.last_right_badge_bg,
                &mut self.last_right_badge_text,
                scene.latest_right_badge.as_ref(),
                RIGHT_AXIS_WIDTH_PX,
                theme,
            );
        }

        apply_x_ticks(
            window,
            &self.x_ticks,
            &mut self.x_tick_pos,
            &mut self.x_tick_labels,
            &scene.x_ticks,
        );
    }

    pub fn apply_hover_frame(
        &mut self,
        window: &mut Window,
        frame: Option<OverviewHoverFrame>,
        market: SentimentMarket,
        lang: &LanguageState,
        theme: &Theme,
    ) {
        let Some(frame) = frame else {
            if self.hover_chart_non_empty {
                self.hover_chart_non_empty = false;
                window.set_chart(self.hover_chart_node, ChartContent::new());
            }
            window.set_motion_scalar(self.hover_left_pill, PropertyKind::Opacity, 0.0);
            window.set_motion_scalar(self.hover_right_pill, PropertyKind::Opacity, 0.0);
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
        apply_hover_axis_pill(
            window,
            self.hover_right_pill,
            self.hover_right_text,
            frame.right_pill.as_ref(),
            &mut self.last_hover_right_bg,
            theme,
        );

        let pill_w = 72.0_f32;
        let x_left = (frame.x_pill.0 - pill_w * 0.5).max(0.0);
        window.set_motion_scalar(self.hover_x_pill, PropertyKind::TranslateX, x_left);
        window.set_motion_scalar(self.hover_x_pill, PropertyKind::Opacity, 1.0);
        window.set_text_paint_only(self.hover_x_text, frame.x_pill.1.clone());

        let payload = &frame.payload;
        window.set_text_paint_only(self.hover_card.date_node, payload.date_label.clone());
        window.set_text_paint_only(
            self.hover_card.primary_score_node,
            payload.score_label.clone(),
        );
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

        if let Some(ma7) = payload.ma7_bps {
            window.set_motion_scalar(self.hover_card.ma7_row, PropertyKind::Opacity, 1.0);
            window.set_text_paint_only(self.hover_card.ma7_val, format_score_hover(ma7, market));
        } else {
            window.set_motion_scalar(self.hover_card.ma7_row, PropertyKind::Opacity, 0.0);
            window.set_text_paint_only(self.hover_card.ma7_val, "");
        }

        if let Some(ma30) = payload.ma30_bps {
            window.set_motion_scalar(self.hover_card.ma30_row, PropertyKind::Opacity, 1.0);
            window.set_text_paint_only(self.hover_card.ma30_val, format_score_hover(ma30, market));
        } else {
            window.set_motion_scalar(self.hover_card.ma30_row, PropertyKind::Opacity, 0.0);
            window.set_text_paint_only(self.hover_card.ma30_val, "");
        }

        if let (Some(comp_bps), Some(comp_lvl)) =
            (payload.comparison_score_bps, payload.comparison_level)
        {
            window.set_motion_scalar(self.hover_card.comp_row, PropertyKind::Opacity, 1.0);
            let market_key = match payload.comparison_market {
                SentimentMarket::Crypto => "widget.fear_and_greed.tab.crypto",
                SentimentMarket::UsStocks => "widget.fear_and_greed.tab.us_stocks",
            };
            window.set_text_paint_only(self.hover_card.comp_label, lang.text(market_key));
            window.set_text_paint_only(
                self.hover_card.comp_val,
                format_smolstr!(
                    "{} · {}",
                    format_score_hover(comp_bps, payload.comparison_market),
                    comp_lvl.localized_label(lang)
                ),
            );
        } else {
            window.set_motion_scalar(self.hover_card.comp_row, PropertyKind::Opacity, 0.0);
            window.set_text_paint_only(self.hover_card.comp_label, "");
            window.set_text_paint_only(self.hover_card.comp_val, "");
        }

        if let (Some(sym), Some(price)) = (&payload.price_symbol, payload.price_value) {
            window.set_motion_scalar(self.hover_card.price_row, PropertyKind::Opacity, 1.0);
            window.set_text_paint_only(self.hover_card.price_label, sym.clone());
            window.set_text_paint_only(
                self.hover_card.price_val,
                crate::scene::format_price_tick(price),
            );
            if let Some(ret) = payload.price_return_pct {
                let pos = ret >= 0.0;
                if self.last_price_ret_positive != Some(pos) {
                    let col = if pos {
                        theme.palette.market_up
                    } else {
                        theme.palette.market_down
                    };
                    window.set_text_color(self.hover_card.price_ret, col);
                    self.last_price_ret_positive = Some(pos);
                }
                window.set_text_paint_only(
                    self.hover_card.price_ret,
                    format_smolstr!(" ({ret:+.2}%)"),
                );
            } else {
                window.set_text_paint_only(self.hover_card.price_ret, "");
            }
        } else {
            window.set_motion_scalar(self.hover_card.price_row, PropertyKind::Opacity, 0.0);
            window.set_text_paint_only(self.hover_card.price_label, "");
            window.set_text_paint_only(self.hover_card.price_val, "");
            window.set_text_paint_only(self.hover_card.price_ret, "");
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

fn mount_reference_row(
    ctx: &mut UiContext<'_>,
    matrix_card: NodeId,
    slot_idx: usize,
    key: &str,
    ref_indices: &Rc<RefCell<[Option<usize>; 6]>>,
    lang: &LanguageState,
    on_action: &ActionSink,
) -> ReferenceRowUi {
    let sp = ctx.theme.spacing;
    let r_vis = VisualStyle::default()
        .with_background(Color::TRANSPARENT)
        .with_radius(ctx.theme.radius.base);
    let row = ctx.mount_box(
        matrix_card,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .justify_between()
            .padding(LogicalEdges::xy(sp.xs, px(3.0)))
            .gap(sp.xs, px(0.0)),
        r_vis,
    );
    ctx.set_a11y(row, accesskit::Role::Button, lang.text(key), None);
    ctx.set_focusable(row, FocusPolicy::TabStop);
    ctx.set_cursor(row, Cursor::Pointer);
    let indices = Rc::clone(ref_indices);
    let sink = Rc::clone(on_action);
    ctx.window.on_event(row, EventPhase::Target, move |ev, _| {
        if is_routed_activate(&ev.event)
            && let Some(hist_idx) = indices.borrow()[slot_idx]
        {
            emit_action(&sink, ViewAction::LocateHistoryIdx(hist_idx));
            return Propagation::Stop;
        }
        Propagation::Continue
    });

    let mut lbl_ts = ctx
        .theme
        .text_style(TextRole::CompactLabel, ctx.theme.palette.text_primary);
    lbl_ts.overflow = TextOverflow::Ellipsis;
    let label = ctx.mount_text_styled(
        row,
        lang.text(key),
        lbl_ts,
        LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
    );
    ctx.window.set_pointer_transparent(label, true);

    let right = ctx.mount_box(
        row,
        LayoutStyle::default()
            .row()
            .align_center()
            .gap(sp.xs, px(0.0))
            .flex_shrink(0.0),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(right, true);

    let date = ctx.mount_text_styled(
        right,
        "",
        ctx.theme
            .text_style(TextRole::Meta, ctx.theme.palette.text_muted)
            .tabular(),
        LayoutStyle::default(),
    );
    ctx.window.set_pointer_transparent(date, true);

    let delta_node = ctx.mount_text_styled(
        right,
        "",
        ctx.theme
            .text_style(TextRole::NumericCompact, ctx.theme.palette.text_muted)
            .tabular(),
        LayoutStyle::default(),
    );
    ctx.window.set_pointer_transparent(delta_node, true);

    let score_badge = Badge::new(MISSING_VALUE)
        .tone(BadgeTone::Neutral)
        .tabular(true)
        .mount(ctx, right);
    ctx.window.set_pointer_transparent(score_badge.root(), true);

    ReferenceRowUi {
        label,
        date,
        delta_node,
        score_badge,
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

fn wire_plot_events(
    ctx: &mut UiContext<'_>,
    plot_host: NodeId,
    panning: &Rc<RefCell<bool>>,
    on_action: &ActionSink,
) {
    let sink_move = Rc::clone(on_action);
    let pan = Rc::clone(panning);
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
                    emit_action(&sink_move, ViewAction::OverviewPlotPointerMove(local));
                    Propagation::Continue
                }
                RoutedEvent::PointerLeave => {
                    emit_action(&sink_move, ViewAction::OverviewPlotPointerLeave);
                    Propagation::Continue
                }
                RoutedEvent::PointerDown {
                    button: PointerButton::Primary,
                    position,
                    ..
                } => {
                    let origin = window.node_screen_rect(plot_host).origin;
                    let local = LogicalPoint::new(
                        px(position.x.0 - origin.x.0),
                        px(position.y.0 - origin.y.0),
                    );
                    window.capture_pointer_with_cursor(plot_host, Cursor::Grabbing);
                    *pan.borrow_mut() = true;
                    emit_action(&sink_move, ViewAction::OverviewPlotPointerDown(local));
                    Propagation::Stop
                }
                RoutedEvent::PointerUp {
                    button: PointerButton::Primary,
                    ..
                }
                | RoutedEvent::PointerCancel => {
                    if *pan.borrow() {
                        *pan.borrow_mut() = false;
                        window.release_pointer(plot_host);
                        emit_action(&sink_move, ViewAction::OverviewPlotPointerUp);
                        return Propagation::Stop;
                    }
                    Propagation::Continue
                }
                RoutedEvent::Scroll {
                    position, delta_y, ..
                } if delta_y != 0.0 => {
                    let origin = window.node_screen_rect(plot_host).origin;
                    let local = LogicalPoint::new(
                        px(position.x.0 - origin.x.0),
                        px(position.y.0 - origin.y.0),
                    );
                    emit_action(
                        &sink_move,
                        ViewAction::OverviewPlotWheel {
                            position: local,
                            delta_y,
                        },
                    );
                    Propagation::Stop
                }
                _ => Propagation::Continue,
            }
        });
}

fn wire_xaxis_events(
    ctx: &mut UiContext<'_>,
    x_ticks_host: NodeId,
    dragging: &Rc<RefCell<bool>>,
    on_action: &ActionSink,
) {
    let sink = Rc::clone(on_action);
    let drag = Rc::clone(dragging);
    ctx.window.on_event(
        x_ticks_host,
        EventPhase::Target,
        move |ev, window| match ev.event {
            RoutedEvent::PointerDown {
                button: PointerButton::Primary,
                position,
                click_count,
                ..
            } => {
                let origin = window.node_screen_rect(x_ticks_host).origin;
                let local =
                    LogicalPoint::new(px(position.x.0 - origin.x.0), px(position.y.0 - origin.y.0));
                window.capture_pointer_with_cursor(x_ticks_host, Cursor::ResizeEw);
                *drag.borrow_mut() = true;
                emit_action(
                    &sink,
                    ViewAction::OverviewXAxisPointerDown {
                        position: local,
                        click_count,
                    },
                );
                Propagation::Stop
            }
            RoutedEvent::PointerMove { position, .. } => {
                if *drag.borrow() {
                    let origin = window.node_screen_rect(x_ticks_host).origin;
                    let local = LogicalPoint::new(
                        px(position.x.0 - origin.x.0),
                        px(position.y.0 - origin.y.0),
                    );
                    emit_action(&sink, ViewAction::OverviewXAxisPointerMove(local));
                }
                Propagation::Continue
            }
            RoutedEvent::PointerUp {
                button: PointerButton::Primary,
                ..
            }
            | RoutedEvent::PointerCancel => {
                if *drag.borrow() {
                    *drag.borrow_mut() = false;
                    window.release_pointer(x_ticks_host);
                    emit_action(&sink, ViewAction::OverviewXAxisPointerUp);
                    return Propagation::Stop;
                }
                Propagation::Continue
            }
            _ => Propagation::Continue,
        },
    );
}

fn build_hover_card(ctx: &mut UiContext<'_>) -> HoverCardUi {
    let p = ctx.theme.palette;
    let mut date_node = None;
    let mut primary_score_node = None;
    let mut primary_badge_box = None;
    let mut primary_badge_text = None;
    let mut ma7_row = None;
    let mut ma7_val = None;
    let mut ma30_row = None;
    let mut ma30_val = None;
    let mut comp_row = None;
    let mut comp_label = None;
    let mut comp_val = None;
    let mut price_row = None;
    let mut price_label = None;
    let mut price_val = None;
    let mut price_ret = None;

    let handle = HoverCard::new()
        .side(PopupSide::Right)
        .align(PopupAlign::Start)
        .width(px(236.0))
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
            let head_row = c.mount_box(
                root,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .height(px(20.0))
                    .align_center()
                    .justify_between()
                    .gap(c.theme.spacing.xs, px(0.0)),
                VisualStyle::default(),
            );
            primary_score_node = Some(
                c.mount_text_styled(
                    head_row,
                    "",
                    c.theme
                        .text_style(TextRole::SectionTitle, p.text_primary)
                        .tabular(),
                    LayoutStyle::default().width(px(72.0)),
                ),
            );
            let badge_box = c.mount_box(
                head_row,
                LayoutStyle::default()
                    .row()
                    .width(px(112.0))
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
            badge_ts.overflow = TextOverflow::Clip;
            let badge_text = c.mount_text_styled(
                badge_box,
                "—",
                badge_ts,
                LayoutStyle::default().width_percent(1.0),
            );
            primary_badge_box = Some(badge_box);
            primary_badge_text = Some(badge_text);

            let m7r = c.mount_box(root, hover_row_layout(), VisualStyle::default());
            c.mount_text_styled(
                m7r,
                "7D MA",
                c.theme.text_style(TextRole::Meta, p.text_muted),
                LayoutStyle::default(),
            );
            let mut val_ts = c
                .theme
                .text_style(TextRole::NumericCompact, p.text_primary)
                .tabular();
            val_ts.align = TextAlign::End;
            ma7_val = Some(c.mount_text_styled(
                m7r,
                "",
                val_ts.clone(),
                LayoutStyle::default().width(px(90.0)),
            ));
            ma7_row = Some(m7r);

            let m30r = c.mount_box(root, hover_row_layout(), VisualStyle::default());
            c.mount_text_styled(
                m30r,
                "30D MA",
                c.theme.text_style(TextRole::Meta, p.text_muted),
                LayoutStyle::default(),
            );
            ma30_val = Some(c.mount_text_styled(
                m30r,
                "",
                val_ts.clone(),
                LayoutStyle::default().width(px(90.0)),
            ));
            ma30_row = Some(m30r);

            let cr = c.mount_box(root, hover_row_layout(), VisualStyle::default());
            comp_label = Some(c.mount_text_styled(
                cr,
                "",
                c.theme.text_style(TextRole::Meta, p.text_muted),
                LayoutStyle::default().width(px(88.0)),
            ));
            comp_val = Some(c.mount_text_styled(
                cr,
                "",
                val_ts.clone(),
                LayoutStyle::default().width(px(128.0)),
            ));
            comp_row = Some(cr);

            let pr = c.mount_box(root, hover_row_layout(), VisualStyle::default());
            price_label = Some(c.mount_text_styled(
                pr,
                "",
                c.theme.text_style(TextRole::Meta, p.text_muted),
                LayoutStyle::default().width(px(76.0)),
            ));
            let price_right = c.mount_box(
                pr,
                LayoutStyle::default()
                    .row()
                    .align_center()
                    .justify_end()
                    .gap(px(2.0), px(0.0)),
                VisualStyle::default(),
            );
            price_val = Some(c.mount_text_styled(
                price_right,
                "",
                val_ts.clone(),
                LayoutStyle::default().width(px(72.0)),
            ));
            price_ret = Some(c.mount_text_styled(
                price_right,
                "",
                val_ts,
                LayoutStyle::default().width(px(64.0)),
            ));
            price_row = Some(pr);
        });
    mark_subtree_pointer_transparent(ctx.window, handle.root());

    HoverCardUi {
        handle,
        date_node: date_node.expect("hover card date node"),
        primary_score_node: primary_score_node.expect("hover card primary score node"),
        primary_badge_box: primary_badge_box.expect("hover card badge box"),
        primary_badge_text: primary_badge_text.expect("hover card badge text"),
        ma7_row: ma7_row.expect("hover card ma7 row"),
        ma7_val: ma7_val.expect("hover card ma7 val"),
        ma30_row: ma30_row.expect("hover card ma30 row"),
        ma30_val: ma30_val.expect("hover card ma30 val"),
        comp_row: comp_row.expect("hover card comp row"),
        comp_label: comp_label.expect("hover card comp label"),
        comp_val: comp_val.expect("hover card comp val"),
        price_row: price_row.expect("hover card price row"),
        price_label: price_label.expect("hover card price label"),
        price_val: price_val.expect("hover card price val"),
        price_ret: price_ret.expect("hover card price ret"),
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

fn hover_y_pill_layout(col_w: f32) -> LayoutStyle {
    LayoutStyle::default()
        .absolute()
        .inset_xy(px(2.0), px(0.0))
        .width(px((col_w - 4.0).max(16.0)))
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
            .min_height(px(0.0))
            .padding(LogicalEdges::all(gap))
            .gap(gap, gap),
        ResponsiveTier::Medium => LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .flex_grow(1.0)
            .min_height(px(0.0))
            .padding(LogicalEdges::all(gap))
            .gap(gap, gap),
        ResponsiveTier::Narrow => LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .padding(LogicalEdges::all(gap))
            .gap(gap, gap),
    }
}

fn rail_layout(tier: ResponsiveTier, gap: ui::math::LogicalPx) -> LayoutStyle {
    match tier {
        ResponsiveTier::Wide => LayoutStyle::default()
            .column()
            .width(px(RAIL_WIDTH_PX))
            .flex_shrink(0.0)
            .gap(px(0.0), gap),
        ResponsiveTier::Medium => LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .flex_shrink(0.0)
            .gap(gap, px(0.0)),
        ResponsiveTier::Narrow => LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .flex_shrink(0.0)
            .gap(px(0.0), gap),
    }
}

fn main_layout(tier: ResponsiveTier, gap: ui::math::LogicalPx) -> LayoutStyle {
    match tier {
        ResponsiveTier::Wide | ResponsiveTier::Medium => LayoutStyle::default()
            .column()
            .flex_grow(1.0)
            .min_width(px(0.0))
            .min_height(px(160.0))
            .gap(px(0.0), gap),
        ResponsiveTier::Narrow => LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .flex_shrink(0.0)
            .gap(px(0.0), gap),
    }
}

fn chart_card_layout(tier: ResponsiveTier) -> LayoutStyle {
    match tier {
        ResponsiveTier::Wide | ResponsiveTier::Medium => LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .flex_grow(1.0)
            .min_height(px(150.0))
            .overflow_hidden(),
        ResponsiveTier::Narrow => LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .height(px(210.0))
            .flex_shrink(0.0)
            .overflow_hidden(),
    }
}

fn gauge_dims(tier: ResponsiveTier) -> (ui::math::LogicalPx, ui::math::LogicalPx) {
    match tier {
        ResponsiveTier::Wide => (px(176.0), px(116.0)),
        ResponsiveTier::Medium => (px(138.0), px(92.0)),
        ResponsiveTier::Narrow => (px(128.0), px(86.0)),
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
    ticks: &[crate::scene::AxisTick],
    col_w: f32,
    is_left: bool,
) {
    let x = if is_left { 0.0 } else { 4.0 };
    let w = (col_w - 4.0).max(12.0);
    for (idx, &node) in nodes.iter().enumerate() {
        if let Some(tick) = ticks.get(idx) {
            let ty = (tick.y - 7.0).max(0.0).round();
            if last_pos[idx] != ty {
                last_pos[idx] = ty;
                let _ = window.set_layout_style(
                    node,
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(x), px(ty))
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
    col_w: f32,
    theme: &Theme,
) {
    if let Some((y, text, bg)) = data {
        let w = (col_w - 4.0).max(16.0);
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
    ticks: &[crate::scene::XTick],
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

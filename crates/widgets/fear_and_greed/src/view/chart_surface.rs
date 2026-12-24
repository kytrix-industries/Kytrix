use std::{cell::RefCell, rc::Rc};

use smol_str::SmolStr;
use ui::{
    animation::PropertyKind,
    app::{LocalLayer, Window},
    chart::ChartContent,
    color::Color,
    controls::button::{Button, ButtonHandle, ButtonTone},
    event::PointerButton,
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::{context::UiContext, icon::IconName},
    math::{LogicalEdges, LogicalPoint, clamp_f32, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextStyle, TextWrap},
    theme::{ControlSize, TextRole, Theme, blend_over},
    tree::{FocusPolicy, NodeId},
};
use widget::services::LanguageState;

use crate::{
    scene::{
        AxisTick, ChartLegend, FactorBaseScene, LegendItem, MAX_OVERVIEW_LEGEND_ITEMS,
        OverviewBaseScene, XTick, YAxisGeometry,
    },
    view::shell::{ActionSink, ViewAction, emit_action},
};

pub const LEFT_AXIS_WIDTH_PX: f32 = 54.0;
pub const RIGHT_AXIS_WIDTH_PX: f32 = 56.0;
pub const X_AXIS_HEIGHT_PX: f32 = 22.0;

const MAX_Y_TICKS: usize = 8;
const MAX_X_TICKS: usize = 10;
const MAX_LEGEND_SLOTS: usize = MAX_OVERVIEW_LEGEND_ITEMS;
const Y_TICK_HEIGHT_PX: f32 = 15.0;
const BADGE_HEIGHT_PX: f32 = 20.0;
const PILL_HEIGHT_PX: f32 = 20.0;
const X_TICK_WIDTH_PX: f32 = 76.0;
const HOVER_X_PILL_WIDTH_PX: f32 = 96.0;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChartSurfaceMode {
    Overview,
    Factors,
}

pub struct ChartHoverSync {
    pub snapped_x: f32,
    pub crosshair_y: f32,
    pub hover_content: ChartContent,
    pub right_pill: (f32, SmolStr, Color),
    pub left_pill: Option<(f32, SmolStr, Color)>,
    pub x_pill: (f32, SmolStr),
}

struct LegendSlotDom {
    container: NodeId,
    dash_a: NodeId,
    dash_b: NodeId,
    label: NodeId,
    active: bool,
    swatch_color: Option<Color>,
    dashed: bool,
    last_label: SmolStr,
}

pub struct ChartSurface {
    mode: ChartSurfaceMode,
    root: NodeId,
    left_axis_col: NodeId,
    left_axis_divider: NodeId,
    left_axis_visible: bool,
    left_y_ticks: [NodeId; MAX_Y_TICKS],
    left_y_tick_y: [f32; MAX_Y_TICKS],
    left_y_tick_labels: [SmolStr; MAX_Y_TICKS],
    left_y_tick_occluded: [bool; MAX_Y_TICKS],
    left_y_tick_color: Option<Color>,
    latest_left_badge: NodeId,
    latest_left_text: NodeId,
    latest_left_shown: bool,
    latest_left_y: f32,
    latest_left_bg: Option<Color>,
    last_latest_left: SmolStr,
    hover_left_pill: NodeId,
    hover_left_text: NodeId,
    hover_left_shown: bool,
    last_hover_left: SmolStr,

    plot_host: NodeId,
    base_chart_node: NodeId,
    hover_chart_node: NodeId,
    hover_chart_non_empty: bool,
    crosshair_v: NodeId,
    crosshair_h: NodeId,
    crosshair_shown: bool,

    legend_bar: NodeId,
    legend_bar_visible: bool,
    legend_slots: Vec<LegendSlotDom>,

    jump_latest_wrap: Option<NodeId>,
    jump_latest_panel: Option<NodeId>,
    jump_latest_btn: Option<ButtonHandle>,
    jump_latest_visible: bool,

    right_axis_divider: NodeId,
    right_axis_col: NodeId,
    right_y_ticks: [NodeId; MAX_Y_TICKS],
    right_y_tick_y: [f32; MAX_Y_TICKS],
    right_y_tick_labels: [SmolStr; MAX_Y_TICKS],
    right_y_tick_occluded: [bool; MAX_Y_TICKS],
    latest_right_badge: NodeId,
    latest_right_text: NodeId,
    latest_right_shown: bool,
    latest_right_y: f32,
    latest_right_bg: Option<Color>,
    last_latest_right: SmolStr,
    hover_right_pill: NodeId,
    hover_right_text: NodeId,
    hover_right_shown: bool,
    last_hover_right: SmolStr,

    x_axis_divider: NodeId,
    left_axis_corner_spacer: NodeId,
    x_axis_row: NodeId,
    x_ticks: [NodeId; MAX_X_TICKS],
    x_tick_x: [f32; MAX_X_TICKS],
    x_tick_labels: [SmolStr; MAX_X_TICKS],
    hover_x_pill: NodeId,
    hover_x_text: NodeId,
    hover_x_shown: bool,
    last_hover_x: SmolStr,
}

impl ChartSurface {
    pub fn mount(
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        mode: ChartSurfaceMode,
        lang: &LanguageState,
        on_action: &ActionSink,
    ) -> Self {
        let theme = ctx.theme.clone();
        let p = theme.palette;

        let root = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_width(px(0.0))
                .min_height(px(200.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let plot_row = ctx.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0)),
            VisualStyle::default(),
        );

        let left_axis_col = ctx.mount_box(
            plot_row,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let left_y_tick_style = compact_numeric_style(&theme, p.text_secondary, TextAlign::End);
        let left_y_ticks = std::array::from_fn(|_| {
            let n = ctx.mount_text_styled(
                left_axis_col,
                "",
                left_y_tick_style.clone(),
                LayoutStyle::default().display_none(),
            );
            ctx.window.set_pointer_transparent(n, true);
            n
        });

        let latest_left_badge = ctx.mount_box(
            left_axis_col,
            LayoutStyle::default().display_none(),
            VisualStyle::default().with_radius(theme.radius.base),
        );
        ctx.set_local_layer(latest_left_badge, LocalLayer::Raised);
        ctx.window.set_pointer_transparent(latest_left_badge, true);
        let mut badge_left_ts = compact_numeric_style(&theme, p.on_accent, TextAlign::End);
        badge_left_ts.font_weight = 600;
        let latest_left_text = ctx.mount_text_styled(
            latest_left_badge,
            "",
            badge_left_ts,
            LayoutStyle::default().width_percent(1.0),
        );
        ctx.window.set_pointer_transparent(latest_left_text, true);

        let pill_vis = VisualStyle::default()
            .with_background(blend_over(p.glass_floating, p.canvas))
            .with_radius(theme.radius.base);
        let hover_left_pill = ctx.mount_box(
            left_axis_col,
            hover_y_pill_layout(LEFT_AXIS_WIDTH_PX, true),
            pill_vis.clone(),
        );
        ctx.set_local_layer(hover_left_pill, LocalLayer::Overlay);
        ctx.window.set_pointer_transparent(hover_left_pill, true);
        ctx.window
            .set_motion_scalar(hover_left_pill, PropertyKind::Opacity, 0.0);
        let hover_left_text = ctx.mount_text_styled(
            hover_left_pill,
            "",
            compact_numeric_style(&theme, p.text_primary, TextAlign::End),
            LayoutStyle::default().width_percent(1.0),
        );
        ctx.window.set_pointer_transparent(hover_left_text, true);

        let left_axis_divider = ctx.mount_box(
            plot_row,
            LayoutStyle::default().display_none(),
            VisualStyle::default().with_background(p.divider),
        );

        let plot_host = ctx.mount_box(
            plot_row,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .height_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.set_cursor(plot_host, Cursor::Crosshair);
        ctx.set_focusable(plot_host, FocusPolicy::None);
        ctx.set_a11y(
            plot_host,
            accesskit::Role::Canvas,
            lang.text("widget.names.fear_and_greed"),
            None,
        );

        let base_chart_node = ctx.mount_chart(
            plot_host,
            ChartContent::default(),
            LayoutStyle::default().fill(),
        );
        ctx.set_local_layer(base_chart_node, LocalLayer::Base);
        ctx.window.set_pointer_transparent(base_chart_node, true);

        let hover_chart_node = ctx.mount_chart(
            plot_host,
            ChartContent::default(),
            LayoutStyle::default().absolute().inset_all(px(0.0)),
        );
        ctx.set_local_layer(hover_chart_node, LocalLayer::Overlay);
        ctx.window.set_pointer_transparent(hover_chart_node, true);

        let ch_vis = VisualStyle::default().with_background(p.text_muted.with_opacity(0.45));
        let crosshair_v = ctx.mount_box(
            plot_host,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .width(px(1.0))
                .height_percent(1.0),
            ch_vis.clone(),
        );
        ctx.set_local_layer(crosshair_v, LocalLayer::Overlay);
        ctx.window.set_pointer_transparent(crosshair_v, true);
        ctx.window
            .set_motion_scalar(crosshair_v, PropertyKind::Opacity, 0.0);

        let crosshair_h = ctx.mount_box(
            plot_host,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .width_percent(1.0)
                .height(px(1.0)),
            ch_vis,
        );
        ctx.set_local_layer(crosshair_h, LocalLayer::Overlay);
        ctx.window.set_pointer_transparent(crosshair_h, true);
        ctx.window
            .set_motion_scalar(crosshair_h, PropertyKind::Opacity, 0.0);

        let legend_bar = ctx.mount_box(
            plot_host,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        ctx.set_local_layer(legend_bar, LocalLayer::Hud);
        ctx.window.set_pointer_transparent(legend_bar, true);

        let legend_row = ctx.mount_box(
            legend_bar,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .wrap()
                .align_center()
                .gap(px(8.0), px(2.0)),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(legend_row, true);

        let legend_label_ts = legend_label_style(&theme, p.text_secondary);
        let legend_cap = match mode {
            ChartSurfaceMode::Overview => MAX_LEGEND_SLOTS,
            ChartSurfaceMode::Factors => 2,
        };
        let legend_slots: Vec<LegendSlotDom> = (0..legend_cap)
            .map(|_| {
                let container = ctx.mount_box(
                    legend_row,
                    LayoutStyle::default().display_none(),
                    VisualStyle::default(),
                );
                ctx.window.set_pointer_transparent(container, true);
                let dash_a = ctx.mount_box(
                    container,
                    LayoutStyle::default().display_none(),
                    VisualStyle::default().with_radius(theme.radius.base),
                );
                ctx.window.set_pointer_transparent(dash_a, true);
                let dash_b = ctx.mount_box(
                    container,
                    LayoutStyle::default().display_none(),
                    VisualStyle::default().with_radius(theme.radius.base),
                );
                ctx.window.set_pointer_transparent(dash_b, true);
                let label = ctx.mount_text_styled(
                    container,
                    "",
                    legend_label_ts.clone(),
                    LayoutStyle::default()
                        .margin(LogicalEdges::new(px(2.0), px(0.0), px(0.0), px(0.0)))
                        .flex_shrink(0.0),
                );
                ctx.window.set_pointer_transparent(label, true);
                LegendSlotDom {
                    container,
                    dash_a,
                    dash_b,
                    label,
                    active: false,
                    swatch_color: None,
                    dashed: false,
                    last_label: SmolStr::new_static(""),
                }
            })
            .collect();

        let (jump_latest_wrap, jump_latest_panel, jump_latest_btn) =
            if mode == ChartSurfaceMode::Overview {
                let wrap = ctx.mount_box(
                    plot_host,
                    LayoutStyle::default().display_none(),
                    VisualStyle::default(),
                );
                ctx.set_local_layer(wrap, LocalLayer::Hud);
                ctx.window.set_pointer_transparent(wrap, true);

                let row = ctx.mount_box(
                    wrap,
                    LayoutStyle::default()
                        .row()
                        .width_percent(1.0)
                        .justify_end(),
                    VisualStyle::default(),
                );
                ctx.window.set_pointer_transparent(row, true);

                let panel = ctx.mount_box(
                    row,
                    LayoutStyle::default().row().align_center().flex_shrink(0.0),
                    jump_panel_visual(&theme),
                );
                let jump_label = lang.text("widget.fear_and_greed.toolbar.jump_latest");
                let sink = Rc::clone(on_action);
                let btn = Button::new(jump_label.clone())
                    .tone(ButtonTone::Ghost)
                    .size(ControlSize::Xs)
                    .trailing_icon(IconName::CaretLineRight)
                    .mount_with(ctx, panel, move || {
                        emit_action(&sink, ViewAction::JumpToLatest);
                    });
                ctx.window.set_tooltip(btn.root(), Some(jump_label));
                (Some(wrap), Some(panel), Some(btn))
            } else {
                (None, None, None)
            };

        let right_axis_divider = ctx.mount_box(
            plot_row,
            LayoutStyle::default()
                .width(px(1.0))
                .height_percent(1.0)
                .flex_shrink(0.0),
            VisualStyle::default().with_background(p.divider),
        );

        let right_axis_col = ctx.mount_box(
            plot_row,
            LayoutStyle::default()
                .column()
                .width(px(RIGHT_AXIS_WIDTH_PX))
                .height_percent(1.0)
                .flex_shrink(0.0)
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let right_y_tick_style = compact_numeric_style(&theme, p.text_secondary, TextAlign::Start);
        let right_y_ticks = std::array::from_fn(|_| {
            let n = ctx.mount_text_styled(
                right_axis_col,
                "",
                right_y_tick_style.clone(),
                LayoutStyle::default().display_none(),
            );
            ctx.window.set_pointer_transparent(n, true);
            n
        });

        let latest_right_badge = ctx.mount_box(
            right_axis_col,
            LayoutStyle::default().display_none(),
            VisualStyle::default().with_radius(theme.radius.base),
        );
        ctx.set_local_layer(latest_right_badge, LocalLayer::Raised);
        ctx.window.set_pointer_transparent(latest_right_badge, true);
        let mut badge_right_ts = compact_numeric_style(&theme, p.on_accent, TextAlign::Start);
        badge_right_ts.font_weight = 600;
        let latest_right_text = ctx.mount_text_styled(
            latest_right_badge,
            "",
            badge_right_ts,
            LayoutStyle::default().width_percent(1.0),
        );
        ctx.window.set_pointer_transparent(latest_right_text, true);

        let hover_right_pill = ctx.mount_box(
            right_axis_col,
            hover_y_pill_layout(RIGHT_AXIS_WIDTH_PX, false),
            pill_vis.clone(),
        );
        ctx.set_local_layer(hover_right_pill, LocalLayer::Overlay);
        ctx.window.set_pointer_transparent(hover_right_pill, true);
        ctx.window
            .set_motion_scalar(hover_right_pill, PropertyKind::Opacity, 0.0);
        let hover_right_text = ctx.mount_text_styled(
            hover_right_pill,
            "",
            compact_numeric_style(&theme, p.text_primary, TextAlign::Start),
            LayoutStyle::default().width_percent(1.0),
        );
        ctx.window.set_pointer_transparent(hover_right_text, true);

        let x_axis_divider = ctx.mount_box(
            root,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(p.divider),
        );

        let xaxis_and_corner = ctx.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(X_AXIS_HEIGHT_PX))
                .flex_shrink(0.0)
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let left_axis_corner_spacer = ctx.mount_box(
            xaxis_and_corner,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );

        let x_axis_row = ctx.mount_box(
            xaxis_and_corner,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .height_percent(1.0)
                .min_width(px(0.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        if mode == ChartSurfaceMode::Overview {
            ctx.set_cursor(x_axis_row, Cursor::ResizeEw);
        }

        let x_tick_style = compact_numeric_style(&theme, p.text_muted, TextAlign::Center);
        let x_ticks = std::array::from_fn(|_| {
            let n = ctx.mount_text_styled(
                x_axis_row,
                "",
                x_tick_style.clone(),
                LayoutStyle::default().display_none(),
            );
            ctx.window.set_pointer_transparent(n, true);
            n
        });

        let hover_x_pill = ctx.mount_box(x_axis_row, hover_x_pill_layout(), pill_vis);
        ctx.set_local_layer(hover_x_pill, LocalLayer::Overlay);
        ctx.window.set_pointer_transparent(hover_x_pill, true);
        ctx.window
            .set_motion_scalar(hover_x_pill, PropertyKind::Opacity, 0.0);
        let hover_x_text = ctx.mount_text_styled(
            hover_x_pill,
            "",
            compact_numeric_style(&theme, p.text_primary, TextAlign::Center),
            LayoutStyle::default().width_percent(1.0),
        );
        ctx.window.set_pointer_transparent(hover_x_text, true);

        ctx.mount_box(
            xaxis_and_corner,
            LayoutStyle::default()
                .width(px(RIGHT_AXIS_WIDTH_PX + 1.0))
                .height_percent(1.0)
                .flex_shrink(0.0),
            VisualStyle::default(),
        );

        match mode {
            ChartSurfaceMode::Overview => {
                wire_overview_plot_events(ctx, plot_host, on_action);
                wire_overview_xaxis_events(ctx, x_axis_row, on_action);
            }
            ChartSurfaceMode::Factors => {
                wire_factor_plot_events(ctx, plot_host, on_action);
            }
        }

        Self {
            mode,
            root,
            left_axis_col,
            left_axis_divider,
            left_axis_visible: false,
            left_y_ticks,
            left_y_tick_y: [f32::NAN; MAX_Y_TICKS],
            left_y_tick_labels: std::array::from_fn(|_| SmolStr::new_static("")),
            left_y_tick_occluded: [false; MAX_Y_TICKS],
            left_y_tick_color: None,
            latest_left_badge,
            latest_left_text,
            latest_left_shown: false,
            latest_left_y: f32::NAN,
            latest_left_bg: None,
            last_latest_left: SmolStr::new_static(""),
            hover_left_pill,
            hover_left_text,
            hover_left_shown: false,
            last_hover_left: SmolStr::new_static(""),
            plot_host,
            base_chart_node,
            hover_chart_node,
            hover_chart_non_empty: false,
            crosshair_v,
            crosshair_h,
            crosshair_shown: false,
            legend_bar,
            legend_bar_visible: false,
            legend_slots,
            jump_latest_wrap,
            jump_latest_panel,
            jump_latest_btn,
            jump_latest_visible: false,
            right_axis_divider,
            right_axis_col,
            right_y_ticks,
            right_y_tick_y: [f32::NAN; MAX_Y_TICKS],
            right_y_tick_labels: std::array::from_fn(|_| SmolStr::new_static("")),
            right_y_tick_occluded: [false; MAX_Y_TICKS],
            latest_right_badge,
            latest_right_text,
            latest_right_shown: false,
            latest_right_y: f32::NAN,
            latest_right_bg: None,
            last_latest_right: SmolStr::new_static(""),
            hover_right_pill,
            hover_right_text,
            hover_right_shown: false,
            last_hover_right: SmolStr::new_static(""),
            x_axis_divider,
            left_axis_corner_spacer,
            x_axis_row,
            x_ticks,
            x_tick_x: [f32::NAN; MAX_X_TICKS],
            x_tick_labels: std::array::from_fn(|_| SmolStr::new_static("")),
            hover_x_pill,
            hover_x_text,
            hover_x_shown: false,
            last_hover_x: SmolStr::new_static(""),
        }
    }

    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn plot_host(&self) -> NodeId {
        self.plot_host
    }

    pub const fn left_axis_col(&self) -> NodeId {
        self.left_axis_col
    }

    pub const fn right_axis_col(&self) -> NodeId {
        self.right_axis_col
    }

    pub const fn x_axis_row(&self) -> NodeId {
        self.x_axis_row
    }

    pub const fn x_ticks_host(&self) -> NodeId {
        self.x_axis_row
    }

    pub const fn legend_bar(&self) -> NodeId {
        self.legend_bar
    }

    pub fn jump_latest_btn(&self) -> Option<NodeId> {
        self.jump_latest_btn.as_ref().map(ButtonHandle::root)
    }

    pub const fn base_chart_node(&self) -> NodeId {
        self.base_chart_node
    }

    pub const fn hover_chart_node(&self) -> NodeId {
        self.hover_chart_node
    }

    pub const fn crosshair_v(&self) -> NodeId {
        self.crosshair_v
    }

    pub const fn crosshair_h(&self) -> NodeId {
        self.crosshair_h
    }

    pub const fn latest_right_badge(&self) -> NodeId {
        self.latest_right_badge
    }

    pub const fn latest_left_badge(&self) -> NodeId {
        self.latest_left_badge
    }

    pub const fn right_y_ticks(&self) -> &[NodeId; MAX_Y_TICKS] {
        &self.right_y_ticks
    }

    pub const fn left_y_ticks(&self) -> &[NodeId; MAX_Y_TICKS] {
        &self.left_y_ticks
    }

    pub const fn hover_right_pill(&self) -> NodeId {
        self.hover_right_pill
    }

    pub const fn hover_left_pill(&self) -> NodeId {
        self.hover_left_pill
    }

    pub const fn hover_x_pill(&self) -> NodeId {
        self.hover_x_pill
    }

    pub fn legend_slot_nodes(&self) -> Vec<NodeId> {
        self.legend_slots.iter().map(|s| s.container).collect()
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

    pub fn apply_theme_or_locale(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        locale_changed: bool,
    ) {
        let p = theme.palette;
        let r = theme.radius.base;
        let div_vis = VisualStyle::default().with_background(p.divider);
        let _ = window.set_visual_style(self.left_axis_divider, div_vis.clone());
        let _ = window.set_visual_style(self.right_axis_divider, div_vis.clone());
        let _ = window.set_visual_style(self.x_axis_divider, div_vis);

        let ch_vis = VisualStyle::default().with_background(p.text_muted.with_opacity(0.45));
        let _ = window.set_visual_style(self.crosshair_v, ch_vis.clone());
        let _ = window.set_visual_style(self.crosshair_h, ch_vis);

        let pill_vis = VisualStyle::default()
            .with_background(blend_over(p.glass_floating, p.canvas))
            .with_radius(r);
        let _ = window.set_visual_style(self.hover_left_pill, pill_vis.clone());
        let _ = window.set_visual_style(self.hover_right_pill, pill_vis.clone());
        let _ = window.set_visual_style(self.hover_x_pill, pill_vis);

        window.set_text_color(self.hover_left_text, p.text_primary);
        window.set_text_color(self.hover_right_text, p.text_primary);
        window.set_text_color(self.hover_x_text, p.text_primary);
        window.set_text_color(self.latest_left_text, p.on_accent);
        window.set_text_color(self.latest_right_text, p.on_accent);
        self.latest_left_bg = None;
        self.latest_right_bg = None;

        for &n in &self.left_y_ticks {
            window.set_text_color(n, p.text_secondary);
        }
        self.left_y_tick_color = Some(p.text_secondary);
        for &n in &self.right_y_ticks {
            window.set_text_color(n, p.text_secondary);
        }
        for &n in &self.x_ticks {
            window.set_text_color(n, p.text_muted);
        }

        for slot in &mut self.legend_slots {
            slot.swatch_color = None;
            window.set_text_color(slot.label, p.text_secondary);
        }

        if let Some(panel) = self.jump_latest_panel {
            let _ = window.set_visual_style(panel, jump_panel_visual(theme));
        }

        if let Some(btn) = &mut self.jump_latest_btn {
            if locale_changed {
                let jump_label = lang.text("widget.fear_and_greed.toolbar.jump_latest");
                btn.set_label(window, jump_label.clone());
                window.set_tooltip(btn.root(), Some(jump_label));
            } else {
                btn.sync_theme(window, theme);
            }
        }
        if locale_changed {
            window.set_a11y_label(self.plot_host, lang.text("widget.names.fear_and_greed"));
        }
    }

    pub fn sync_overview_base(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        scene: &mut OverviewBaseScene,
        canvas_w: f32,
        canvas_h: f32,
        show_jump_latest: bool,
    ) {
        let content = std::mem::take(&mut scene.content);
        window.set_chart(self.base_chart_node, content);

        self.set_left_axis_visible(window, scene.left_axis.is_some());
        if let Some(left) = &scene.left_axis {
            let badge_span = self.sync_latest_left_badge(
                window,
                theme,
                scene.latest_left_badge.as_ref(),
                canvas_h,
            );
            self.sync_left_axis_ticks(window, left, canvas_h, badge_span);
        } else {
            self.hide_latest_left_badge(window);
            self.hide_left_ticks(window);
            self.hide_hover_left_pill(window);
        }

        let right_badge_span = self.sync_latest_right_badge(
            window,
            theme,
            scene.latest_right_badge.as_ref(),
            canvas_h,
        );
        self.sync_right_axis_ticks(window, &scene.right_axis, canvas_h, right_badge_span);
        self.sync_x_ticks(window, &scene.x_ticks, canvas_w);
        self.sync_legend(window, theme, &scene.legend);
        self.set_jump_latest_visible(window, show_jump_latest);
    }

    pub fn sync_factor_base(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        scene: &mut FactorBaseScene,
        canvas_w: f32,
        canvas_h: f32,
    ) {
        let content = std::mem::take(&mut scene.content);
        window.set_chart(self.base_chart_node, content);

        self.set_left_axis_visible(window, false);
        self.hide_latest_left_badge(window);
        self.hide_left_ticks(window);
        self.hide_hover_left_pill(window);

        let right_badge_span = self.sync_latest_right_badge(
            window,
            theme,
            scene.latest_right_badge.as_ref(),
            canvas_h,
        );
        self.sync_right_axis_ticks(window, &scene.right_axis, canvas_h, right_badge_span);
        self.sync_x_ticks(window, &scene.x_ticks, canvas_w);
        self.sync_legend(window, theme, &scene.legend);
        self.set_jump_latest_visible(window, false);
    }

    pub fn sync_hover(
        &mut self,
        window: &mut Window,
        hover: Option<ChartHoverSync>,
        canvas_w: f32,
        canvas_h: f32,
    ) {
        let Some(frame) = hover else {
            if self.hover_chart_non_empty {
                self.hover_chart_non_empty = false;
                window.set_chart(self.hover_chart_node, ChartContent::default());
            }
            self.hide_crosshair_and_pills(window);
            return;
        };

        self.hover_chart_non_empty = true;
        window.set_chart(self.hover_chart_node, frame.hover_content);
        let dpr = window.scale().value().max(1.0);
        let vx = snap_physical(frame.snapped_x, dpr);
        let cy = snap_physical(frame.crosshair_y, dpr);

        window.set_motion_scalar(self.crosshair_v, PropertyKind::TranslateX, vx);
        window.set_motion_scalar(self.crosshair_h, PropertyKind::TranslateY, cy);
        if !self.crosshair_shown {
            self.crosshair_shown = true;
            window.set_motion_scalar(self.crosshair_v, PropertyKind::Opacity, 1.0);
            window.set_motion_scalar(self.crosshair_h, PropertyKind::Opacity, 1.0);
        }

        if let Some((ly, llabel, _)) = frame.left_pill.as_ref()
            && self.left_axis_visible
        {
            let hy = snap_clamped_physical(
                *ly - PILL_HEIGHT_PX * 0.5,
                (canvas_h - PILL_HEIGHT_PX).max(0.0),
                dpr,
            );
            if self.last_hover_left != *llabel {
                self.last_hover_left = llabel.clone();
                window.set_text_paint_only(self.hover_left_text, llabel.clone());
            }
            window.set_motion_scalar(self.hover_left_pill, PropertyKind::TranslateY, hy);
            if !self.hover_left_shown {
                self.hover_left_shown = true;
                window.set_motion_scalar(self.hover_left_pill, PropertyKind::Opacity, 1.0);
            }
        } else {
            self.hide_hover_left_pill(window);
        }

        let (ry, rlabel, _) = &frame.right_pill;
        let hy = snap_clamped_physical(
            *ry - PILL_HEIGHT_PX * 0.5,
            (canvas_h - PILL_HEIGHT_PX).max(0.0),
            dpr,
        );
        if self.last_hover_right != *rlabel {
            self.last_hover_right = rlabel.clone();
            window.set_text_paint_only(self.hover_right_text, rlabel.clone());
        }
        window.set_motion_scalar(self.hover_right_pill, PropertyKind::TranslateY, hy);
        if !self.hover_right_shown {
            self.hover_right_shown = true;
            window.set_motion_scalar(self.hover_right_pill, PropertyKind::Opacity, 1.0);
        }

        let (xx, xlabel) = &frame.x_pill;
        let hx = snap_clamped_physical(
            *xx - HOVER_X_PILL_WIDTH_PX * 0.5,
            (canvas_w - HOVER_X_PILL_WIDTH_PX).max(0.0),
            dpr,
        );
        if self.last_hover_x != *xlabel {
            self.last_hover_x = xlabel.clone();
            window.set_text_paint_only(self.hover_x_text, xlabel.clone());
        }
        window.set_motion_scalar(self.hover_x_pill, PropertyKind::TranslateX, hx);
        if !self.hover_x_shown {
            self.hover_x_shown = true;
            window.set_motion_scalar(self.hover_x_pill, PropertyKind::Opacity, 1.0);
        }
    }

    pub fn sync_hover_cursor_y(
        &mut self,
        window: &mut Window,
        crosshair_y: f32,
        left_pill: Option<&(f32, SmolStr, Color)>,
        right_pill: &(f32, SmolStr, Color),
        canvas_h: f32,
    ) {
        if !self.crosshair_shown {
            return;
        }
        let dpr = window.scale().value().max(1.0);
        let cy = snap_physical(crosshair_y, dpr);
        window.set_motion_scalar(self.crosshair_h, PropertyKind::TranslateY, cy);

        if self.hover_left_shown
            && self.left_axis_visible
            && let Some((ly, llabel, _)) = left_pill
        {
            let hy = snap_clamped_physical(
                *ly - PILL_HEIGHT_PX * 0.5,
                (canvas_h - PILL_HEIGHT_PX).max(0.0),
                dpr,
            );
            if self.last_hover_left != *llabel {
                self.last_hover_left = llabel.clone();
                window.set_text_paint_only(self.hover_left_text, llabel.clone());
            }
            window.set_motion_scalar(self.hover_left_pill, PropertyKind::TranslateY, hy);
        }

        if self.hover_right_shown {
            let (ry, rlabel, _) = right_pill;
            let hy = snap_clamped_physical(
                *ry - PILL_HEIGHT_PX * 0.5,
                (canvas_h - PILL_HEIGHT_PX).max(0.0),
                dpr,
            );
            if self.last_hover_right != *rlabel {
                self.last_hover_right = rlabel.clone();
                window.set_text_paint_only(self.hover_right_text, rlabel.clone());
            }
            window.set_motion_scalar(self.hover_right_pill, PropertyKind::TranslateY, hy);
        }
    }

    pub fn clear(&mut self, window: &mut Window) {
        window.set_chart(self.base_chart_node, ChartContent::default());
        if self.hover_chart_non_empty {
            self.hover_chart_non_empty = false;
            window.set_chart(self.hover_chart_node, ChartContent::default());
        }
        self.set_left_axis_visible(window, false);
        self.hide_crosshair_and_pills(window);
        self.hide_legend(window);
        self.set_jump_latest_visible(window, false);
        self.hide_latest_left_badge(window);
        self.hide_latest_right_badge(window);
        self.hide_all_ticks(window);
    }

    pub fn set_jump_latest_visible(&mut self, window: &mut Window, visible: bool) {
        let Some(wrap) = self.jump_latest_wrap else {
            return;
        };
        let show = visible && self.mode == ChartSurfaceMode::Overview;
        if self.jump_latest_visible == show {
            return;
        }
        self.jump_latest_visible = show;
        let layout = if show {
            LayoutStyle::default()
                .column()
                .absolute()
                .inset_all(px(0.0))
                .justify_end()
                .padding(LogicalEdges::all(px(10.0)))
        } else {
            LayoutStyle::default().display_none()
        };
        let _ = window.set_layout_style(wrap, layout);
    }

    fn set_left_axis_visible(&mut self, window: &mut Window, visible: bool) {
        if self.left_axis_visible == visible {
            return;
        }
        self.left_axis_visible = visible;
        if visible {
            let _ = window.set_layout_style(
                self.left_axis_col,
                LayoutStyle::default()
                    .column()
                    .width(px(LEFT_AXIS_WIDTH_PX))
                    .height_percent(1.0)
                    .flex_shrink(0.0)
                    .relative()
                    .overflow_hidden(),
            );
            let _ = window.set_layout_style(
                self.left_axis_divider,
                LayoutStyle::default()
                    .width(px(1.0))
                    .height_percent(1.0)
                    .flex_shrink(0.0),
            );
            let _ = window.set_layout_style(
                self.left_axis_corner_spacer,
                LayoutStyle::default()
                    .width(px(LEFT_AXIS_WIDTH_PX + 1.0))
                    .height_percent(1.0)
                    .flex_shrink(0.0),
            );
        } else {
            let _ =
                window.set_layout_style(self.left_axis_col, LayoutStyle::default().display_none());
            let _ = window.set_layout_style(
                self.left_axis_divider,
                LayoutStyle::default().display_none(),
            );
            let _ = window.set_layout_style(
                self.left_axis_corner_spacer,
                LayoutStyle::default().display_none(),
            );
        }
    }

    fn sync_left_axis_ticks(
        &mut self,
        window: &mut Window,
        axis: &YAxisGeometry,
        canvas_h: f32,
        badge_span: Option<(f32, f32)>,
    ) {
        if self.left_y_tick_color != Some(axis.accent_color) {
            self.left_y_tick_color = Some(axis.accent_color);
            for &node in &self.left_y_ticks {
                window.set_text_color(node, axis.accent_color);
            }
        }
        sync_y_ticks_with_occlusion(
            window,
            YAxisTickState {
                nodes: &self.left_y_ticks,
                tick_y: &mut self.left_y_tick_y,
                tick_labels: &mut self.left_y_tick_labels,
                tick_occluded: &mut self.left_y_tick_occluded,
                inset_x: 4.0,
                tick_w: LEFT_AXIS_WIDTH_PX - 8.0,
            },
            &axis.ticks,
            canvas_h,
            badge_span,
        );
    }

    fn sync_right_axis_ticks(
        &mut self,
        window: &mut Window,
        axis: &YAxisGeometry,
        canvas_h: f32,
        badge_span: Option<(f32, f32)>,
    ) {
        sync_y_ticks_with_occlusion(
            window,
            YAxisTickState {
                nodes: &self.right_y_ticks,
                tick_y: &mut self.right_y_tick_y,
                tick_labels: &mut self.right_y_tick_labels,
                tick_occluded: &mut self.right_y_tick_occluded,
                inset_x: 6.0,
                tick_w: RIGHT_AXIS_WIDTH_PX - 8.0,
            },
            &axis.ticks,
            canvas_h,
            badge_span,
        );
    }

    fn sync_latest_left_badge(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        badge: Option<&(f32, SmolStr, Color)>,
        canvas_h: f32,
    ) -> Option<(f32, f32)> {
        sync_latest_badge(
            window,
            theme,
            LatestBadgeTarget {
                badge_node: self.latest_left_badge,
                text_node: self.latest_left_text,
                shown: &mut self.latest_left_shown,
                last_y: &mut self.latest_left_y,
                last_bg: &mut self.latest_left_bg,
                last_text: &mut self.last_latest_left,
                col_w: LEFT_AXIS_WIDTH_PX,
            },
            badge,
            canvas_h,
        )
    }

    fn sync_latest_right_badge(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        badge: Option<&(f32, SmolStr, Color)>,
        canvas_h: f32,
    ) -> Option<(f32, f32)> {
        sync_latest_badge(
            window,
            theme,
            LatestBadgeTarget {
                badge_node: self.latest_right_badge,
                text_node: self.latest_right_text,
                shown: &mut self.latest_right_shown,
                last_y: &mut self.latest_right_y,
                last_bg: &mut self.latest_right_bg,
                last_text: &mut self.last_latest_right,
                col_w: RIGHT_AXIS_WIDTH_PX,
            },
            badge,
            canvas_h,
        )
    }

    fn hide_latest_left_badge(&mut self, window: &mut Window) {
        if self.latest_left_shown {
            self.latest_left_shown = false;
            self.latest_left_y = f32::NAN;
            self.last_latest_left = SmolStr::new_static("");
            let _ = window.set_layout_style(
                self.latest_left_badge,
                LayoutStyle::default().display_none(),
            );
            window.set_text_paint_only(self.latest_left_text, "");
            window.set_motion_scalar(self.latest_left_badge, PropertyKind::TranslateY, 0.0);
        }
    }

    fn hide_latest_right_badge(&mut self, window: &mut Window) {
        if self.latest_right_shown {
            self.latest_right_shown = false;
            self.latest_right_y = f32::NAN;
            self.last_latest_right = SmolStr::new_static("");
            let _ = window.set_layout_style(
                self.latest_right_badge,
                LayoutStyle::default().display_none(),
            );
            window.set_text_paint_only(self.latest_right_text, "");
            window.set_motion_scalar(self.latest_right_badge, PropertyKind::TranslateY, 0.0);
        }
    }

    fn sync_x_ticks(&mut self, window: &mut Window, x_ticks: &[XTick], canvas_w: f32) {
        let max_x = (canvas_w - X_TICK_WIDTH_PX).max(0.0);
        let mut used = 0usize;
        let mut last_right = f32::NEG_INFINITY;
        for tick in x_ticks {
            if used >= MAX_X_TICKS {
                break;
            }
            let tx = clamp_f32(tick.x - X_TICK_WIDTH_PX * 0.5, 0.0, max_x).round();
            if tx < last_right + 4.0 {
                continue;
            }
            last_right = tx + X_TICK_WIDTH_PX;
            let node = self.x_ticks[used];
            if self.x_tick_labels[used] != tick.label {
                self.x_tick_labels[used] = tick.label.clone();
                window.set_text_paint_only(node, tick.label.clone());
            }
            if self.x_tick_x[used] != tx {
                self.x_tick_x[used] = tx;
                let _ = window.set_layout_style(
                    node,
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(tx), px(4.0))
                        .width(px(X_TICK_WIDTH_PX)),
                );
            }
            used += 1;
        }
        for i in used..MAX_X_TICKS {
            if self.x_tick_x[i].is_finite() {
                self.x_tick_x[i] = f32::NAN;
                self.x_tick_labels[i] = SmolStr::new_static("");
                let _ =
                    window.set_layout_style(self.x_ticks[i], LayoutStyle::default().display_none());
                window.set_text_paint_only(self.x_ticks[i], "");
            }
        }
    }

    fn sync_legend<const N: usize>(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        legend: &ChartLegend<N>,
    ) {
        let items: &[LegendItem] = legend.as_slice();
        let used = items.len().min(self.legend_slots.len());
        if used == 0 {
            self.hide_legend(window);
            return;
        }
        if !self.legend_bar_visible {
            self.legend_bar_visible = true;
            let _ = window.set_layout_style(
                self.legend_bar,
                LayoutStyle::default()
                    .column()
                    .absolute()
                    .inset_all(px(0.0))
                    .padding(LogicalEdges::xy(px(8.0), px(4.0))),
            );
        }

        for (i, item) in items.iter().enumerate().take(used) {
            let slot = &mut self.legend_slots[i];
            if !slot.active {
                slot.active = true;
                let _ = window.set_layout_style(
                    slot.container,
                    LayoutStyle::default()
                        .row()
                        .align_center()
                        .gap(px(2.0), px(0.0))
                        .flex_shrink(0.0),
                );
            }
            let style_changed =
                slot.swatch_color != Some(item.swatch) || slot.dashed != item.dashed;
            if style_changed {
                let shape_changed = slot.swatch_color.is_none() || slot.dashed != item.dashed;
                slot.swatch_color = Some(item.swatch);
                slot.dashed = item.dashed;
                if shape_changed {
                    if item.dashed {
                        let _ = window.set_layout_style(
                            slot.dash_a,
                            LayoutStyle::default()
                                .size(px(5.0), px(2.0))
                                .flex_shrink(0.0),
                        );
                        let _ = window.set_layout_style(
                            slot.dash_b,
                            LayoutStyle::default()
                                .size(px(5.0), px(2.0))
                                .flex_shrink(0.0),
                        );
                    } else {
                        let _ = window.set_layout_style(
                            slot.dash_a,
                            LayoutStyle::default()
                                .size(px(8.0), px(8.0))
                                .flex_shrink(0.0),
                        );
                        let _ = window
                            .set_layout_style(slot.dash_b, LayoutStyle::default().display_none());
                    }
                }
                let sw_vis = VisualStyle::default()
                    .with_background(item.swatch)
                    .with_radius(theme.radius.base);
                let _ = window.set_visual_style(slot.dash_a, sw_vis.clone());
                if item.dashed {
                    let _ = window.set_visual_style(slot.dash_b, sw_vis);
                }
            }
            if slot.last_label != item.label {
                slot.last_label = item.label.clone();
                window.set_text(slot.label, item.label.clone());
            }
        }

        for slot in self.legend_slots.iter_mut().skip(used) {
            if slot.active {
                slot.active = false;
                slot.swatch_color = None;
                slot.dashed = false;
                slot.last_label = SmolStr::new_static("");
                let _ =
                    window.set_layout_style(slot.container, LayoutStyle::default().display_none());
                let _ = window.set_layout_style(slot.dash_a, LayoutStyle::default().display_none());
                let _ = window.set_layout_style(slot.dash_b, LayoutStyle::default().display_none());
                window.set_text(slot.label, "");
            }
        }
    }

    fn hide_legend(&mut self, window: &mut Window) {
        if self.legend_bar_visible {
            self.legend_bar_visible = false;
            let _ = window.set_layout_style(self.legend_bar, LayoutStyle::default().display_none());
        }
        for slot in &mut self.legend_slots {
            if slot.active {
                slot.active = false;
                slot.swatch_color = None;
                slot.dashed = false;
                slot.last_label = SmolStr::new_static("");
                let _ =
                    window.set_layout_style(slot.container, LayoutStyle::default().display_none());
                let _ = window.set_layout_style(slot.dash_a, LayoutStyle::default().display_none());
                let _ = window.set_layout_style(slot.dash_b, LayoutStyle::default().display_none());
                window.set_text(slot.label, "");
            }
        }
    }

    fn hide_crosshair_and_pills(&mut self, window: &mut Window) {
        if self.crosshair_shown {
            self.crosshair_shown = false;
            window.set_motion_scalar(self.crosshair_v, PropertyKind::Opacity, 0.0);
            window.set_motion_scalar(self.crosshair_h, PropertyKind::Opacity, 0.0);
        }
        self.hide_hover_left_pill(window);
        self.hide_hover_right_pill(window);
        if self.hover_x_shown {
            self.hover_x_shown = false;
            self.last_hover_x = SmolStr::new_static("");
            window.set_motion_scalar(self.hover_x_pill, PropertyKind::Opacity, 0.0);
            window.set_text_paint_only(self.hover_x_text, "");
        }
    }

    fn hide_hover_left_pill(&mut self, window: &mut Window) {
        if self.hover_left_shown {
            self.hover_left_shown = false;
            self.last_hover_left = SmolStr::new_static("");
            window.set_motion_scalar(self.hover_left_pill, PropertyKind::Opacity, 0.0);
            window.set_text_paint_only(self.hover_left_text, "");
        }
    }

    fn hide_hover_right_pill(&mut self, window: &mut Window) {
        if self.hover_right_shown {
            self.hover_right_shown = false;
            self.last_hover_right = SmolStr::new_static("");
            window.set_motion_scalar(self.hover_right_pill, PropertyKind::Opacity, 0.0);
            window.set_text_paint_only(self.hover_right_text, "");
        }
    }

    fn hide_left_ticks(&mut self, window: &mut Window) {
        for i in 0..MAX_Y_TICKS {
            if self.left_y_tick_y[i].is_finite() || self.left_y_tick_occluded[i] {
                self.left_y_tick_y[i] = f32::NAN;
                self.left_y_tick_occluded[i] = false;
                self.left_y_tick_labels[i] = SmolStr::new_static("");
                let _ = window
                    .set_layout_style(self.left_y_ticks[i], LayoutStyle::default().display_none());
                window.set_text_paint_only(self.left_y_ticks[i], "");
            }
        }
    }

    fn hide_right_ticks(&mut self, window: &mut Window) {
        for i in 0..MAX_Y_TICKS {
            if self.right_y_tick_y[i].is_finite() || self.right_y_tick_occluded[i] {
                self.right_y_tick_y[i] = f32::NAN;
                self.right_y_tick_occluded[i] = false;
                self.right_y_tick_labels[i] = SmolStr::new_static("");
                let _ = window
                    .set_layout_style(self.right_y_ticks[i], LayoutStyle::default().display_none());
                window.set_text_paint_only(self.right_y_ticks[i], "");
            }
        }
    }

    fn hide_all_ticks(&mut self, window: &mut Window) {
        self.hide_left_ticks(window);
        self.hide_right_ticks(window);
        for i in 0..MAX_X_TICKS {
            if self.x_tick_x[i].is_finite() {
                self.x_tick_x[i] = f32::NAN;
                self.x_tick_labels[i] = SmolStr::new_static("");
                let _ =
                    window.set_layout_style(self.x_ticks[i], LayoutStyle::default().display_none());
                window.set_text_paint_only(self.x_ticks[i], "");
            }
        }
    }
}

struct YAxisTickState<'a> {
    nodes: &'a [NodeId; MAX_Y_TICKS],
    tick_y: &'a mut [f32; MAX_Y_TICKS],
    tick_labels: &'a mut [SmolStr; MAX_Y_TICKS],
    tick_occluded: &'a mut [bool; MAX_Y_TICKS],
    inset_x: f32,
    tick_w: f32,
}

fn sync_y_ticks_with_occlusion(
    window: &mut Window,
    state: YAxisTickState<'_>,
    ticks: &[AxisTick],
    canvas_h: f32,
    badge_span: Option<(f32, f32)>,
) {
    let max_y = (canvas_h - Y_TICK_HEIGHT_PX).max(0.0);
    let count = ticks.len().min(MAX_Y_TICKS);
    let mut ordered: [(f32, usize); MAX_Y_TICKS] = [(0.0, 0); MAX_Y_TICKS];
    for (idx, tick) in ticks.iter().take(count).enumerate() {
        let ty = clamp_f32(tick.y - Y_TICK_HEIGHT_PX * 0.5, 0.0, max_y).round();
        ordered[idx] = (ty, idx);
    }
    ordered[..count].sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let mut used = 0usize;
    let mut last_bot = f32::NEG_INFINITY;
    for &(ty, orig_idx) in ordered.iter().take(count) {
        if ty < last_bot + 2.0 {
            continue;
        }
        last_bot = ty + Y_TICK_HEIGHT_PX;
        let occ =
            badge_span.is_some_and(|(b_top, b_bot)| ty < b_bot && (ty + Y_TICK_HEIGHT_PX) > b_top);
        let node = state.nodes[used];
        let tick = &ticks[orig_idx];
        if occ {
            if !state.tick_occluded[used] {
                state.tick_occluded[used] = true;
                state.tick_y[used] = ty;
                state.tick_labels[used] = SmolStr::new_static("");
                let _ = window.set_layout_style(node, LayoutStyle::default().display_none());
                window.set_text_paint_only(node, "");
            } else {
                state.tick_y[used] = ty;
            }
        } else {
            if state.tick_labels[used] != tick.label {
                state.tick_labels[used] = tick.label.clone();
                window.set_text_paint_only(node, tick.label.clone());
            }
            if state.tick_y[used] != ty || state.tick_occluded[used] {
                state.tick_y[used] = ty;
                state.tick_occluded[used] = false;
                let _ = window.set_layout_style(
                    node,
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(state.inset_x), px(ty))
                        .width(px(state.tick_w.max(12.0))),
                );
            }
        }
        used += 1;
    }
    for i in used..MAX_Y_TICKS {
        if state.tick_y[i].is_finite() || state.tick_occluded[i] {
            state.tick_y[i] = f32::NAN;
            state.tick_occluded[i] = false;
            state.tick_labels[i] = SmolStr::new_static("");
            let _ = window.set_layout_style(state.nodes[i], LayoutStyle::default().display_none());
            window.set_text_paint_only(state.nodes[i], "");
        }
    }
}

struct LatestBadgeTarget<'a> {
    badge_node: NodeId,
    text_node: NodeId,
    shown: &'a mut bool,
    last_y: &'a mut f32,
    last_bg: &'a mut Option<Color>,
    last_text: &'a mut SmolStr,
    col_w: f32,
}

fn sync_latest_badge(
    window: &mut Window,
    theme: &Theme,
    target: LatestBadgeTarget<'_>,
    badge: Option<&(f32, SmolStr, Color)>,
    canvas_h: f32,
) -> Option<(f32, f32)> {
    let Some((y, label, bg)) = badge else {
        if *target.shown {
            *target.shown = false;
            *target.last_y = f32::NAN;
            *target.last_text = SmolStr::new_static("");
            let _ =
                window.set_layout_style(target.badge_node, LayoutStyle::default().display_none());
            window.set_text_paint_only(target.text_node, "");
            window.set_motion_scalar(target.badge_node, PropertyKind::TranslateY, 0.0);
        }
        return None;
    };
    if *target.last_bg != Some(*bg) {
        *target.last_bg = Some(*bg);
        let _ = window.set_visual_style(
            target.badge_node,
            VisualStyle::default()
                .with_background(*bg)
                .with_radius(theme.radius.base),
        );
    }
    if !*target.shown {
        *target.shown = true;
        let _ = window.set_layout_style(
            target.badge_node,
            LayoutStyle::default()
                .row()
                .absolute()
                .inset_xy(px(2.0), px(0.0))
                .width(px((target.col_w - 4.0).max(16.0)))
                .height(px(BADGE_HEIGHT_PX))
                .padding(LogicalEdges::xy(px(4.0), px(0.0)))
                .align_center(),
        );
    }
    if *target.last_text != *label {
        *target.last_text = label.clone();
        window.set_text_paint_only(target.text_node, label.clone());
    }
    let dpr = window.scale().value().max(1.0);
    let ty = snap_clamped_physical(
        *y - BADGE_HEIGHT_PX * 0.5,
        (canvas_h - BADGE_HEIGHT_PX).max(0.0),
        dpr,
    );
    if !target.last_y.is_finite() || (*target.last_y - ty).abs() > 0.01 {
        *target.last_y = ty;
        window.set_motion_scalar(target.badge_node, PropertyKind::TranslateY, ty);
    }
    Some((ty - 1.0, ty + BADGE_HEIGHT_PX + 1.0))
}

fn wire_overview_plot_events(ctx: &mut UiContext<'_>, plot_host: NodeId, on_action: &ActionSink) {
    let panning = Rc::new(RefCell::new(false));
    let sink = Rc::clone(on_action);
    let sink_scroll = Rc::clone(on_action);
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
                    emit_action(&sink, ViewAction::OverviewPlotPointerMove(local));
                    Propagation::Continue
                }
                RoutedEvent::PointerLeave => {
                    emit_action(&sink, ViewAction::OverviewPlotPointerLeave);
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
                    *panning.borrow_mut() = true;
                    emit_action(&sink, ViewAction::OverviewPlotPointerDown(local));
                    Propagation::Stop
                }
                RoutedEvent::PointerUp {
                    button: PointerButton::Primary,
                    ..
                } => {
                    if *panning.borrow() {
                        *panning.borrow_mut() = false;
                        window.release_pointer(plot_host);
                        emit_action(&sink, ViewAction::OverviewPlotPointerUp);
                        return Propagation::Stop;
                    }
                    Propagation::Continue
                }
                RoutedEvent::PointerCancel => {
                    if *panning.borrow() {
                        *panning.borrow_mut() = false;
                        window.release_pointer(plot_host);
                        emit_action(&sink, ViewAction::OverviewPlotPointerUp);
                    }
                    emit_action(&sink, ViewAction::OverviewPlotPointerLeave);
                    Propagation::Continue
                }
                RoutedEvent::Scroll {
                    position,
                    delta_x,
                    delta_y,
                    ..
                } if delta_x != 0.0 || delta_y != 0.0 => {
                    let origin = window.node_screen_rect(plot_host).origin;
                    let local = LogicalPoint::new(
                        px(position.x.0 - origin.x.0),
                        px(position.y.0 - origin.y.0),
                    );
                    emit_action(
                        &sink,
                        ViewAction::OverviewPlotWheel {
                            position: local,
                            delta_x,
                            delta_y,
                        },
                    );
                    Propagation::Stop
                }
                _ => Propagation::Continue,
            }
        });
    ctx.window
        .on_event(plot_host, EventPhase::Bubble, move |ev, window| {
            if let RoutedEvent::Scroll {
                position,
                delta_x,
                delta_y,
                ..
            } = ev.event
                && (delta_x != 0.0 || delta_y != 0.0)
            {
                let origin = window.node_screen_rect(plot_host).origin;
                let local =
                    LogicalPoint::new(px(position.x.0 - origin.x.0), px(position.y.0 - origin.y.0));
                emit_action(
                    &sink_scroll,
                    ViewAction::OverviewPlotWheel {
                        position: local,
                        delta_x,
                        delta_y,
                    },
                );
                return Propagation::Stop;
            }
            Propagation::Continue
        });
}

fn wire_overview_xaxis_events(ctx: &mut UiContext<'_>, x_axis_row: NodeId, on_action: &ActionSink) {
    let dragging = Rc::new(RefCell::new(false));
    let sink = Rc::clone(on_action);
    ctx.window
        .on_event(x_axis_row, EventPhase::Target, move |ev, window| {
            match ev.event {
                RoutedEvent::PointerDown {
                    button: PointerButton::Primary,
                    position,
                    click_count,
                    ..
                } => {
                    let origin = window.node_screen_rect(x_axis_row).origin;
                    let local = LogicalPoint::new(
                        px(position.x.0 - origin.x.0),
                        px(position.y.0 - origin.y.0),
                    );
                    window.capture_pointer_with_cursor(x_axis_row, Cursor::ResizeEw);
                    *dragging.borrow_mut() = true;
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
                    if *dragging.borrow() {
                        let origin = window.node_screen_rect(x_axis_row).origin;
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
                    if *dragging.borrow() {
                        *dragging.borrow_mut() = false;
                        window.release_pointer(x_axis_row);
                        emit_action(&sink, ViewAction::OverviewXAxisPointerUp);
                        return Propagation::Stop;
                    }
                    Propagation::Continue
                }
                _ => Propagation::Continue,
            }
        });
}

fn wire_factor_plot_events(ctx: &mut UiContext<'_>, plot_host: NodeId, on_action: &ActionSink) {
    let sink = Rc::clone(on_action);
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
                    emit_action(&sink, ViewAction::FactorPlotPointerMove(local));
                    Propagation::Continue
                }
                RoutedEvent::PointerLeave | RoutedEvent::PointerCancel => {
                    emit_action(&sink, ViewAction::FactorPlotPointerLeave);
                    Propagation::Continue
                }
                _ => Propagation::Continue,
            }
        });
}

fn compact_numeric_style(theme: &Theme, color: Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(TextRole::NumericCompact, color);
    ts.align = align;
    ts.tabular_nums = true;
    ts.wrap = TextWrap::NoWrap;
    ts
}

fn legend_label_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Meta, color);
    ts.wrap = TextWrap::NoWrap;
    ts
}

fn jump_panel_visual(theme: &Theme) -> VisualStyle {
    let p = theme.palette;
    VisualStyle::default()
        .with_background(blend_over(p.glass_floating, p.canvas))
        .with_radius(theme.radius.base)
        .with_shadow(p.shadow_tooltip)
}

fn hover_y_pill_layout(col_w: f32, align_end: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .row()
        .absolute()
        .inset_xy(px(2.0), px(0.0))
        .width(px((col_w - 4.0).max(16.0)))
        .height(px(PILL_HEIGHT_PX))
        .padding(LogicalEdges::xy(px(4.0), px(0.0)))
        .align_center();
    if align_end { base.justify_end() } else { base }
}

fn hover_x_pill_layout() -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .absolute()
        .inset_xy(px(0.0), px(2.0))
        .width(px(HOVER_X_PILL_WIDTH_PX))
        .height(px(PILL_HEIGHT_PX))
        .align_center()
        .justify_center()
}

#[inline]
fn snap_physical(logical: f32, dpr: f32) -> f32 {
    let safe_dpr = if dpr.is_finite() && dpr > 0.0 {
        dpr
    } else {
        1.0
    };
    (logical * safe_dpr + 0.5).floor() / safe_dpr
}

#[inline]
fn snap_clamped_physical(logical: f32, max_logical: f32, dpr: f32) -> f32 {
    let safe_dpr = if dpr.is_finite() && dpr > 0.0 {
        dpr
    } else {
        1.0
    };
    let max_phys = (max_logical.max(0.0) * safe_dpr).floor().max(0.0);
    clamp_f32((logical * safe_dpr + 0.5).floor(), 0.0, max_phys) / safe_dpr
}

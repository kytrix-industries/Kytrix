use std::{cell::RefCell, rc::Rc};

use smol_str::SmolStr;
use ui::{
    animation::PropertyKind,
    app::{LocalLayer, Window},
    chart::ChartContent,
    color::Color,
    controls::button::{Button, ButtonHandle, ButtonTone},
    event::{Modifiers, PointerButton},
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::{context::UiContext, icon::IconName},
    math::{LogicalEdges, LogicalPoint, LogicalRect, clamp_f32, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextWrap},
    theme::{ControlSize, SurfaceRole, TextRole, Theme},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::{
    config::MAX_CHART_CURVES,
    scene::{
        AXIS_BOTTOM_HEIGHT, AXIS_RIGHT_WIDTH, BaseChartOutput, HoverOverlayOutput, PILL_HEIGHT,
    },
    view::actions::ViewAction,
    viewport::PlotRect,
};

const Y_TICK_POOL: usize = 12;
const X_TICK_POOL: usize = 8;
const AXIS_TICK_HEIGHT: f32 = 16.0;
const X_TICK_WIDTH: f32 = 64.0;

struct AxisTickDom {
    node: NodeId,
    base_pos: f32,
    visible: bool,
    last_pos: f32,
    last_text: SmolStr,
}

struct RightPillDom {
    box_node: NodeId,
    text_node: NodeId,
    base_y: f32,
    visible: bool,
    last_y: f32,
    last_bg: Option<Color>,
    last_fg: Option<Color>,
    last_label: SmolStr,
}

struct ReadoutRowDom {
    row: NodeId,
    dot: NodeId,
    label: NodeId,
    value: NodeId,
    visible: bool,
    last_color: Option<Color>,
    last_label: SmolStr,
    last_value: SmolStr,
}

pub struct ChartView {
    pub root: NodeId,
    pub plot_box: NodeId,
    pub base_chart_node: NodeId,
    pub hover_chart_node: NodeId,
    y_tick_nodes: Vec<AxisTickDom>,
    x_tick_nodes: Vec<AxisTickDom>,
    right_pills: Vec<RightPillDom>,
    hover_y_pill: NodeId,
    hover_y_text: NodeId,
    hover_y_visible: bool,
    last_hover_y_text: SmolStr,
    hover_x_pill: NodeId,
    hover_x_text: NodeId,
    hover_x_visible: bool,
    last_hover_x_text: SmolStr,
    ruler_pill: NodeId,
    ruler_text: NodeId,
    ruler_visible: bool,
    last_ruler_text: SmolStr,
    readout_box: NodeId,
    readout_ts: NodeId,
    readout_visible: bool,
    last_readout_ts: SmolStr,
    readout_rows: Vec<ReadoutRowDom>,
    active_readout_count: usize,
    back_latest_btn: ButtonHandle,
    back_latest_visible: bool,
    pub last_rect: LogicalRect,
    last_plot: PlotRect,
    last_x_dragging: bool,
}

impl ChartView {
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
                .overflow_hidden()
                .relative(),
            VisualStyle::default(),
        );

        let top_row = ctx.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let plot_box = ctx.mount_box(
            top_row,
            LayoutStyle::default()
                .flex_grow(1.0)
                .height_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden()
                .relative(),
            VisualStyle::default(),
        );
        ctx.set_cursor(plot_box, Cursor::Crosshair);

        let base_chart_node = ctx.mount_chart(
            plot_box,
            ChartContent::new(),
            LayoutStyle::default().absolute().inset_xy(px(0.0), px(0.0)),
        );
        ctx.window.set_pointer_transparent(base_chart_node, true);

        let hover_chart_node = ctx.mount_chart(
            plot_box,
            ChartContent::new(),
            LayoutStyle::default().absolute().inset_xy(px(0.0), px(0.0)),
        );
        ctx.window.set_pointer_transparent(hover_chart_node, true);

        let y_axis_box = ctx.mount_box(
            top_row,
            LayoutStyle::default()
                .width(px(AXIS_RIGHT_WIDTH))
                .height_percent(1.0)
                .flex_shrink(0.0)
                .overflow_hidden()
                .relative(),
            VisualStyle::default(),
        );

        let mut y_tick_nodes = Vec::with_capacity(Y_TICK_POOL);
        for i in 0..Y_TICK_POOL {
            let base_y = (i as f32) * AXIS_TICK_HEIGHT;
            let mut ts = ctx.theme.text_style(TextRole::NumericCompact, p.text_muted);
            ts.wrap = TextWrap::NoWrap;
            let n = ctx.mount_text_styled(
                y_axis_box,
                SmolStr::new_static(""),
                ts,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(6.0), px(base_y))
                    .width(px((AXIS_RIGHT_WIDTH - 8.0).max(20.0)))
                    .height(px(AXIS_TICK_HEIGHT)),
            );
            ctx.window.set_pointer_transparent(n, true);
            ctx.window.set_motion_scalar(n, PropertyKind::Opacity, 0.0);
            y_tick_nodes.push(AxisTickDom {
                node: n,
                base_pos: base_y,
                visible: false,
                last_pos: f32::NAN,
                last_text: SmolStr::new_static(""),
            });
        }

        let mut right_pills = Vec::with_capacity(MAX_CHART_CURVES);
        for i in 0..MAX_CHART_CURVES {
            let base_y = (i as f32) * PILL_HEIGHT;
            let box_node = ctx.mount_box(
                y_axis_box,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(4.0), px(base_y))
                    .width(px((AXIS_RIGHT_WIDTH - 8.0).max(24.0)))
                    .height(px(PILL_HEIGHT))
                    .padding(LogicalEdges::xy(px(4.0), px(0.0)))
                    .align_center()
                    .justify_center(),
                VisualStyle::default()
                    .with_background(p.accent)
                    .with_radius(ctx.theme.radius.base),
            );
            ctx.window.set_local_layer(box_node, LocalLayer::Raised);
            ctx.window.set_pointer_transparent(box_node, true);
            ctx.window
                .set_motion_scalar(box_node, PropertyKind::Opacity, 0.0);
            let mut pill_ts = ctx.theme.text_style(TextRole::NumericCompact, p.on_accent);
            pill_ts.align = TextAlign::Center;
            pill_ts.wrap = TextWrap::NoWrap;
            let text_node = ctx.mount_text_styled(
                box_node,
                SmolStr::new_static(""),
                pill_ts,
                LayoutStyle::default().width_percent(1.0),
            );
            ctx.window.set_pointer_transparent(text_node, true);
            right_pills.push(RightPillDom {
                box_node,
                text_node,
                base_y,
                visible: false,
                last_y: f32::NAN,
                last_bg: None,
                last_fg: None,
                last_label: SmolStr::new_static(""),
            });
        }

        let hover_y_pill = ctx.mount_surface(
            y_axis_box,
            SurfaceRole::GlassPanel,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(4.0), px(0.0))
                .height(px(PILL_HEIGHT))
                .padding(LogicalEdges::xy(px(5.0), px(0.0)))
                .align_center()
                .justify_center(),
        );
        ctx.window.set_pointer_transparent(hover_y_pill, true);
        ctx.window
            .set_motion_scalar(hover_y_pill, PropertyKind::Opacity, 0.0);
        let hover_y_text = ctx.mount_text(
            hover_y_pill,
            SmolStr::new_static(""),
            TextRole::NumericCompact,
            p.text_primary,
            LayoutStyle::default(),
        );
        ctx.window.set_pointer_transparent(hover_y_text, true);

        let x_axis_box = ctx.mount_box(
            root,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(AXIS_BOTTOM_HEIGHT))
                .flex_shrink(0.0)
                .overflow_hidden()
                .relative(),
            VisualStyle::default(),
        );
        ctx.set_cursor(x_axis_box, Cursor::ResizeEw);

        let mut x_tick_nodes = Vec::with_capacity(X_TICK_POOL);
        for i in 0..X_TICK_POOL {
            let base_x = (i as f32) * X_TICK_WIDTH;
            let mut ts = ctx.theme.text_style(TextRole::NumericCompact, p.text_muted);
            ts.wrap = TextWrap::NoWrap;
            let n = ctx.mount_text_styled(
                x_axis_box,
                SmolStr::new_static(""),
                ts,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(base_x), px(4.0))
                    .width(px(X_TICK_WIDTH))
                    .height(px(AXIS_TICK_HEIGHT)),
            );
            ctx.window.set_pointer_transparent(n, true);
            ctx.window.set_motion_scalar(n, PropertyKind::Opacity, 0.0);
            x_tick_nodes.push(AxisTickDom {
                node: n,
                base_pos: base_x,
                visible: false,
                last_pos: f32::NAN,
                last_text: SmolStr::new_static(""),
            });
        }

        let hover_x_pill = ctx.mount_surface(
            x_axis_box,
            SurfaceRole::GlassPanel,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(2.0))
                .height(px(18.0))
                .padding(LogicalEdges::xy(px(6.0), px(0.0)))
                .align_center()
                .justify_center(),
        );
        ctx.window.set_pointer_transparent(hover_x_pill, true);
        ctx.window
            .set_motion_scalar(hover_x_pill, PropertyKind::Opacity, 0.0);
        let hover_x_text = ctx.mount_text(
            hover_x_pill,
            SmolStr::new_static(""),
            TextRole::NumericCompact,
            p.text_primary,
            LayoutStyle::default(),
        );
        ctx.window.set_pointer_transparent(hover_x_text, true);

        let ruler_pill = ctx.mount_surface(
            plot_box,
            SurfaceRole::GlassPanel,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .padding(LogicalEdges::xy(px(8.0), px(4.0)))
                .align_center(),
        );
        ctx.window.set_pointer_transparent(ruler_pill, true);
        ctx.window
            .set_motion_scalar(ruler_pill, PropertyKind::Opacity, 0.0);
        let ruler_text = ctx.mount_text(
            ruler_pill,
            SmolStr::new_static(""),
            TextRole::NumericCompact,
            p.accent,
            LayoutStyle::default(),
        );
        ctx.window.set_pointer_transparent(ruler_text, true);

        let readout_box = ctx.mount_surface(
            plot_box,
            SurfaceRole::GlassPanel,
            LayoutStyle::default()
                .column()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .padding(LogicalEdges::all(px(6.0)))
                .gap(px(0.0), px(3.0)),
        );
        ctx.window.set_local_layer(readout_box, LocalLayer::Hud);
        ctx.window.set_pointer_transparent(readout_box, true);
        ctx.window
            .set_motion_scalar(readout_box, PropertyKind::Opacity, 0.0);
        let readout_ts = ctx.mount_text(
            readout_box,
            SmolStr::new_static(""),
            TextRole::NumericCompact,
            p.text_secondary,
            LayoutStyle::default(),
        );
        ctx.window.set_pointer_transparent(readout_ts, true);

        let mut readout_rows = Vec::with_capacity(MAX_CHART_CURVES);
        for _ in 0..MAX_CHART_CURVES {
            let row = ctx.mount_box(
                readout_box,
                LayoutStyle::default()
                    .row()
                    .align_center()
                    .gap(px(6.0), px(0.0)),
                VisualStyle::default(),
            );
            ctx.window.set_pointer_transparent(row, true);
            ctx.window
                .set_motion_scalar(row, PropertyKind::Opacity, 0.0);
            let dot = ctx.mount_box(
                row,
                LayoutStyle::default().size(px(6.0), px(6.0)),
                VisualStyle::default()
                    .with_background(p.accent)
                    .with_radius(ctx.theme.radius.pill),
            );
            ctx.window.set_pointer_transparent(dot, true);
            let label = ctx.mount_text(
                row,
                SmolStr::new_static(""),
                TextRole::CompactLabel,
                p.text_secondary,
                LayoutStyle::default().max_size(px(120.0), px(20.0)),
            );
            ctx.window.set_pointer_transparent(label, true);
            let value = ctx.mount_text(
                row,
                SmolStr::new_static(""),
                TextRole::NumericCompact,
                p.text_primary,
                LayoutStyle::default(),
            );
            ctx.window.set_pointer_transparent(value, true);
            readout_rows.push(ReadoutRowDom {
                row,
                dot,
                label,
                value,
                visible: false,
                last_color: None,
                last_label: SmolStr::new_static(""),
                last_value: SmolStr::new_static(""),
            });
        }

        let act_latest = Rc::clone(&actions);
        let back_latest_btn = Button::new(lang.text("widget.prediction_market.back_to_latest"))
            .size(ControlSize::Xs)
            .tone(ButtonTone::Default)
            .leading_icon(IconName::CaretLineRight)
            .mount_with(ctx, plot_box, move || {
                act_latest.borrow_mut().push(ViewAction::BackToLatest);
            });
        let _ = ctx.window.set_layout_style(
            back_latest_btn.root(),
            LayoutStyle::default().display_none(),
        );

        let act_plot = Rc::clone(&actions);
        ctx.window
            .on_event(plot_box, EventPhase::Target, move |ev, win| {
                let local_pt = |pos: LogicalPoint| {
                    LogicalPoint::new(
                        px(pos.x.0 - ev.current_rect.origin.x.0),
                        px(pos.y.0 - ev.current_rect.origin.y.0),
                    )
                };
                match ev.event {
                    RoutedEvent::PointerMove { position, .. } => {
                        act_plot
                            .borrow_mut()
                            .push(ViewAction::ChartPointerMove(local_pt(position)));
                        Propagation::Continue
                    }
                    RoutedEvent::PointerLeave => {
                        act_plot.borrow_mut().push(ViewAction::ChartPointerLeave);
                        Propagation::Continue
                    }
                    RoutedEvent::PointerDown {
                        position,
                        button: PointerButton::Primary,
                        modifiers,
                        click_count,
                    } => {
                        win.capture_pointer(plot_box);
                        act_plot.borrow_mut().push(ViewAction::ChartPointerDown {
                            position: local_pt(position),
                            shift: modifiers.contains(Modifiers::SHIFT),
                            click_count,
                        });
                        Propagation::Stop
                    }
                    RoutedEvent::PointerUp {
                        button: PointerButton::Primary,
                        ..
                    } => {
                        win.release_pointer(plot_box);
                        act_plot.borrow_mut().push(ViewAction::ChartPointerUp);
                        Propagation::Stop
                    }
                    RoutedEvent::Scroll {
                        position, delta_y, ..
                    } => {
                        act_plot.borrow_mut().push(ViewAction::ChartWheel {
                            position: local_pt(position),
                            delta_y,
                        });
                        Propagation::Stop
                    }
                    _ => Propagation::Continue,
                }
            });

        let act_x = Rc::clone(&actions);
        let x_dragging = Rc::new(RefCell::new(false));
        let x_drag_flag = Rc::clone(&x_dragging);
        ctx.window
            .on_event(x_axis_box, EventPhase::Target, move |ev, win| {
                let local_pt = |pos: LogicalPoint| {
                    LogicalPoint::new(
                        px(pos.x.0 - ev.current_rect.origin.x.0),
                        px(pos.y.0 - ev.current_rect.origin.y.0),
                    )
                };
                match ev.event {
                    RoutedEvent::PointerDown {
                        position,
                        button: PointerButton::Primary,
                        click_count,
                        ..
                    } => {
                        if click_count >= 2 {
                            act_x.borrow_mut().push(ViewAction::XAxisDoubleClick);
                        } else {
                            *x_drag_flag.borrow_mut() = true;
                            win.capture_pointer(x_axis_box);
                            act_x
                                .borrow_mut()
                                .push(ViewAction::XAxisDragStart(local_pt(position)));
                        }
                        Propagation::Stop
                    }
                    RoutedEvent::PointerMove { position, .. } => {
                        if *x_drag_flag.borrow() {
                            act_x
                                .borrow_mut()
                                .push(ViewAction::XAxisDragMove(local_pt(position)));
                        }
                        Propagation::Continue
                    }
                    RoutedEvent::PointerUp {
                        button: PointerButton::Primary,
                        ..
                    } => {
                        *x_drag_flag.borrow_mut() = false;
                        win.release_pointer(x_axis_box);
                        act_x.borrow_mut().push(ViewAction::XAxisDragEnd);
                        Propagation::Stop
                    }
                    _ => Propagation::Continue,
                }
            });

        Self {
            root,
            plot_box,
            base_chart_node,
            hover_chart_node,
            y_tick_nodes,
            x_tick_nodes,
            right_pills,
            hover_y_pill,
            hover_y_text,
            hover_y_visible: false,
            last_hover_y_text: SmolStr::new_static(""),
            hover_x_pill,
            hover_x_text,
            hover_x_visible: false,
            last_hover_x_text: SmolStr::new_static(""),
            ruler_pill,
            ruler_text,
            ruler_visible: false,
            last_ruler_text: SmolStr::new_static(""),
            readout_box,
            readout_ts,
            readout_visible: false,
            last_readout_ts: SmolStr::new_static(""),
            readout_rows,
            active_readout_count: 0,
            back_latest_btn,
            back_latest_visible: false,
            last_rect: LogicalRect::ZERO,
            last_plot: PlotRect::default(),
            last_x_dragging: false,
        }
    }

    pub fn set_base_chart_content(&self, window: &mut Window, content: ChartContent) {
        window.set_chart(self.base_chart_node, content);
    }

    pub fn chart_bounds(&self, window: &Window) -> (f32, f32) {
        if let Some(geom) = window.node_geometry(self.root)
            && geom.local_rect.size.width.0 > 40.0
            && geom.local_rect.size.height.0 > 40.0
        {
            return (geom.local_rect.size.width.0, geom.local_rect.size.height.0);
        }
        (680.0, 340.0)
    }

    pub fn sync_base(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        base: BaseChartOutput,
        away_from_latest: bool,
    ) {
        self.last_plot = base.plot;
        window.set_chart(self.base_chart_node, base.content);

        for (i, tick_dom) in self.y_tick_nodes.iter_mut().enumerate() {
            if let Some(tick) = base.y_ticks.get(i) {
                let y = (tick.y - 7.0).max(0.0);
                if !tick_dom.visible
                    || !(tick_dom.last_pos.is_finite() && (tick_dom.last_pos - y).abs() <= 0.05)
                {
                    tick_dom.last_pos = y;
                    window.set_motion_scalar(
                        tick_dom.node,
                        PropertyKind::TranslateY,
                        y - tick_dom.base_pos,
                    );
                }
                if tick_dom.last_text != tick.text {
                    tick_dom.last_text = tick.text.clone();
                    window.set_text_paint_only(tick_dom.node, tick.text.as_str());
                }
                if !tick_dom.visible {
                    tick_dom.visible = true;
                    window.set_motion_scalar(tick_dom.node, PropertyKind::Opacity, 1.0);
                }
            } else if tick_dom.visible {
                tick_dom.visible = false;
                window.set_motion_scalar(tick_dom.node, PropertyKind::Opacity, 0.0);
                if !tick_dom.last_text.is_empty() {
                    tick_dom.last_text = SmolStr::new_static("");
                    window.set_text_paint_only(tick_dom.node, "");
                }
            }
        }

        for (i, tick_dom) in self.x_tick_nodes.iter_mut().enumerate() {
            if let Some(tick) = base.x_ticks.get(i) {
                let x = (tick.x - 18.0).max(2.0);
                if !tick_dom.visible
                    || !(tick_dom.last_pos.is_finite() && (tick_dom.last_pos - x).abs() <= 0.05)
                {
                    tick_dom.last_pos = x;
                    window.set_motion_scalar(
                        tick_dom.node,
                        PropertyKind::TranslateX,
                        x - tick_dom.base_pos,
                    );
                }
                if tick_dom.last_text != tick.text {
                    tick_dom.last_text = tick.text.clone();
                    window.set_text_paint_only(tick_dom.node, tick.text.as_str());
                }
                if !tick_dom.visible {
                    tick_dom.visible = true;
                    window.set_motion_scalar(tick_dom.node, PropertyKind::Opacity, 1.0);
                }
            } else if tick_dom.visible {
                tick_dom.visible = false;
                window.set_motion_scalar(tick_dom.node, PropertyKind::Opacity, 0.0);
                if !tick_dom.last_text.is_empty() {
                    tick_dom.last_text = SmolStr::new_static("");
                    window.set_text_paint_only(tick_dom.node, "");
                }
            }
        }

        for (i, pill) in self.right_pills.iter_mut().enumerate() {
            if let Some(layout) = base.right_pills.get(i) {
                let y = (layout.y_placed - PILL_HEIGHT * 0.5).max(0.0);
                if !pill.visible || !(pill.last_y.is_finite() && (pill.last_y - y).abs() <= 0.05) {
                    pill.last_y = y;
                    window.set_motion_scalar(
                        pill.box_node,
                        PropertyKind::TranslateY,
                        y - pill.base_y,
                    );
                }
                if pill.last_bg != Some(layout.bg) {
                    pill.last_bg = Some(layout.bg);
                    let _ = window.set_visual_style(
                        pill.box_node,
                        VisualStyle::default()
                            .with_background(layout.bg)
                            .with_radius(theme.radius.base),
                    );
                }
                if pill.last_fg != Some(layout.fg) {
                    pill.last_fg = Some(layout.fg);
                    window.set_text_color(pill.text_node, layout.fg);
                }
                if pill.last_label != layout.label {
                    pill.last_label = layout.label.clone();
                    window.set_text_paint_only(pill.text_node, layout.label.as_str());
                }
                if !pill.visible {
                    pill.visible = true;
                    window.set_motion_scalar(pill.box_node, PropertyKind::Opacity, 1.0);
                }
            } else if pill.visible {
                pill.visible = false;
                window.set_motion_scalar(pill.box_node, PropertyKind::Opacity, 0.0);
                if !pill.last_label.is_empty() {
                    pill.last_label = SmolStr::new_static("");
                    window.set_text_paint_only(pill.text_node, "");
                }
            }
        }

        if away_from_latest != self.back_latest_visible {
            self.back_latest_visible = away_from_latest;
            let lay = if away_from_latest {
                LayoutStyle::default()
                    .absolute()
                    .inset_right_top(px(12.0), px(12.0))
            } else {
                LayoutStyle::default().display_none()
            };
            let _ = window.set_layout_style(self.back_latest_btn.root(), lay);
        }
    }

    pub fn sync_hover(&mut self, window: &mut Window, theme: &Theme, hover: HoverOverlayOutput) {
        window.set_chart(self.hover_chart_node, hover.content);

        if let (Some(y), Some(prob_s)) = (hover.hover_y, hover.hover_prob_text) {
            if self.last_hover_y_text != prob_s {
                self.last_hover_y_text = prob_s.clone();
                window.set_text_paint_only(self.hover_y_text, prob_s);
            }
            window.set_motion_scalar(
                self.hover_y_pill,
                PropertyKind::TranslateY,
                (y - PILL_HEIGHT * 0.5).max(0.0),
            );
            if !self.hover_y_visible {
                self.hover_y_visible = true;
                window.set_motion_scalar(self.hover_y_pill, PropertyKind::Opacity, 1.0);
            }
        } else if self.hover_y_visible {
            self.hover_y_visible = false;
            window.set_motion_scalar(self.hover_y_pill, PropertyKind::Opacity, 0.0);
        }

        if let (Some(x), Some(ts_s)) = (hover.hover_x, hover.hover_ts_text.as_ref()) {
            if self.last_hover_x_text != *ts_s {
                self.last_hover_x_text = ts_s.clone();
                window.set_text_paint_only(self.hover_x_text, ts_s.as_str());
            }
            window.set_motion_scalar(
                self.hover_x_pill,
                PropertyKind::TranslateX,
                clamp_f32(x - 38.0, 2.0, (self.last_plot.right() - 78.0).max(2.0)),
            );
            if !self.hover_x_visible {
                self.hover_x_visible = true;
                window.set_motion_scalar(self.hover_x_pill, PropertyKind::Opacity, 1.0);
            }
        } else if self.hover_x_visible {
            self.hover_x_visible = false;
            window.set_motion_scalar(self.hover_x_pill, PropertyKind::Opacity, 0.0);
        }

        if let Some(ruler) = hover.ruler_readout {
            let txt = SmolStr::from(format!(
                "{} ({}, {})",
                ruler.delta_prob_text, ruler.delta_pct_text, ruler.delta_time_text
            ));
            if self.last_ruler_text != txt {
                self.last_ruler_text = txt.clone();
                window.set_text_paint_only(self.ruler_text, txt);
            }
            window.set_motion_scalar(
                self.ruler_pill,
                PropertyKind::TranslateX,
                clamp_f32(
                    ruler.x - 54.0,
                    4.0,
                    (self.last_plot.right() - 140.0).max(4.0),
                ),
            );
            window.set_motion_scalar(
                self.ruler_pill,
                PropertyKind::TranslateY,
                clamp_f32(
                    ruler.y - 28.0,
                    4.0,
                    (self.last_plot.bottom() - 28.0).max(4.0),
                ),
            );
            if !self.ruler_visible {
                self.ruler_visible = true;
                window.set_motion_scalar(self.ruler_pill, PropertyKind::Opacity, 1.0);
            }
        } else if self.ruler_visible {
            self.ruler_visible = false;
            window.set_motion_scalar(self.ruler_pill, PropertyKind::Opacity, 0.0);
        }

        if let Some(x_h) = hover.hover_x
            && !hover.curve_readouts.is_empty()
        {
            if let Some(ts_s) = hover.hover_ts_text
                && self.last_readout_ts != ts_s
            {
                self.last_readout_ts = ts_s.clone();
                window.set_text_paint_only(self.readout_ts, ts_s);
            }
            let new_count = hover.curve_readouts.len().min(self.readout_rows.len());
            let limit = new_count
                .max(self.active_readout_count)
                .min(self.readout_rows.len());
            for (i, row) in self.readout_rows.iter_mut().enumerate().take(limit) {
                if let Some(item) = hover.curve_readouts.get(i) {
                    if row.last_color != Some(item.color) {
                        row.last_color = Some(item.color);
                        let _ = window.set_visual_style(
                            row.dot,
                            VisualStyle::default()
                                .with_background(item.color)
                                .with_radius(theme.radius.pill),
                        );
                    }
                    if row.last_label != item.label {
                        row.last_label = item.label.clone();
                        window.set_text_paint_only(row.label, item.label.as_str());
                    }
                    if row.last_value != item.value_text {
                        row.last_value = item.value_text.clone();
                        window.set_text_paint_only(row.value, item.value_text.as_str());
                    }
                    if !row.visible {
                        row.visible = true;
                        window.set_motion_scalar(row.row, PropertyKind::Opacity, 1.0);
                    }
                } else if row.visible {
                    row.visible = false;
                    if !row.last_label.is_empty() {
                        row.last_label = SmolStr::new_static("");
                        window.set_text_paint_only(row.label, "");
                    }
                    if !row.last_value.is_empty() {
                        row.last_value = SmolStr::new_static("");
                        window.set_text_paint_only(row.value, "");
                    }
                    window.set_motion_scalar(row.row, PropertyKind::Opacity, 0.0);
                }
            }
            self.active_readout_count = new_count;
            let est_w = 190.0f32;
            let plot_left = if self.last_plot.left().is_finite() {
                self.last_plot.left()
            } else {
                0.0
            };
            let plot_right = if self.last_plot.right().is_finite() {
                self.last_plot.right().max(plot_left)
            } else {
                plot_left
            };
            let plot_top = if self.last_plot.top().is_finite() {
                self.last_plot.top()
            } else {
                0.0
            };
            let plot_bottom = if self.last_plot.bottom().is_finite() {
                self.last_plot.bottom().max(plot_top)
            } else {
                plot_top
            };
            let plot_h = (plot_bottom - plot_top).max(0.0);
            let est_h = (28.0 + (hover.curve_readouts.len() as f32) * 18.0).min(plot_h);
            let min_x = plot_left + 6.0;
            let max_x = (plot_right - est_w).max(min_x);
            let raw_rx = if x_h + 14.0 + est_w <= plot_right {
                x_h + 14.0
            } else {
                x_h - est_w - 14.0
            };
            let rx = clamp_f32(raw_rx, min_x, max_x);
            let y_h = hover.hover_y.unwrap_or(plot_top + 8.0);
            let min_y = plot_top + 6.0;
            let max_y = (plot_bottom - est_h - 6.0).max(min_y);
            let ry = clamp_f32(y_h + 10.0, min_y, max_y);
            window.set_motion_scalar(self.readout_box, PropertyKind::TranslateX, rx);
            window.set_motion_scalar(self.readout_box, PropertyKind::TranslateY, ry);
            if !self.readout_visible {
                self.readout_visible = true;
                window.set_motion_scalar(self.readout_box, PropertyKind::Opacity, 1.0);
            }
        } else if self.readout_visible {
            self.readout_visible = false;
            window.set_motion_scalar(self.readout_box, PropertyKind::Opacity, 0.0);
        }
    }

    pub fn refresh_locale(&mut self, window: &mut Window, lang: &LanguageState) {
        let _ = self
            .back_latest_btn
            .set_label(window, lang.text("widget.prediction_market.back_to_latest"));
    }

    pub fn set_x_dragging(&mut self, dragging: bool) {
        self.last_x_dragging = dragging;
    }
}

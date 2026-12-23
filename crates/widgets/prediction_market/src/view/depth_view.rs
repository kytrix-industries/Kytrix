use std::{cell::RefCell, rc::Rc};

use smol_str::SmolStr;
use ui::{
    animation::PropertyKind,
    app::Window,
    chart::ChartContent,
    controls::button::{SegmentedControl, SegmentedControlHandle, SegmentedOption},
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::context::UiContext,
    math::{LogicalEdges, LogicalPoint, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    theme::{ControlSize, SurfaceRole, TextRole, Theme},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::{
    config::DepthYAxisUnit,
    scene::{AXIS_BOTTOM_HEIGHT, DEPTH_AXIS_LEFT_WIDTH, DepthBaseOutput, DepthHoverOutput},
    view::actions::ViewAction,
};

const DEPTH_Y_TICKS: usize = 5;
const DEPTH_X_TICKS: usize = 6;

struct DepthTickSlot {
    node: NodeId,
    visible: bool,
    last_x: f32,
    last_y: f32,
    last_text: SmolStr,
}

pub struct DepthView {
    pub root: NodeId,
    unit_ctrl: SegmentedControlHandle,
    pub plot_box: NodeId,
    pub base_chart_node: NodeId,
    pub hover_chart_node: NodeId,
    y_tick_nodes: Vec<DepthTickSlot>,
    x_tick_nodes: Vec<DepthTickSlot>,
    hover_pill: NodeId,
    hover_text: NodeId,
    hover_visible: bool,
    last_hover_text: SmolStr,
    last_unit: DepthYAxisUnit,
}

impl DepthView {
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
                .justify_between(),
        );
        let _ = ctx.mount_text(
            header,
            lang.text("widget.prediction_market.depth_cumulative"),
            TextRole::CompactLabel,
            p.text_secondary,
            LayoutStyle::default(),
        );

        let unit_opts: Vec<SegmentedOption> = DepthYAxisUnit::ALL
            .iter()
            .map(|u| SegmentedOption::new(u.label_key(), lang.text(u.label_key())))
            .collect();
        let act_u = Rc::clone(&actions);
        let unit_ctrl = SegmentedControl::new(unit_opts, 0)
            .size(ControlSize::Xs)
            .mount_with(ctx, header, move |idx| {
                if let Some(&u) = DepthYAxisUnit::ALL.get(idx) {
                    act_u.borrow_mut().push(ViewAction::SelectDepthYUnit(u));
                }
            });

        let plot_box = ctx.mount_box(
            root,
            LayoutStyle::default()
                .width_percent(1.0)
                .flex_grow(1.0)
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

        let mut y_tick_nodes = Vec::with_capacity(DEPTH_Y_TICKS);
        for _ in 0..DEPTH_Y_TICKS {
            let n = ctx.mount_text(
                plot_box,
                SmolStr::new_static(""),
                TextRole::NumericCompact,
                p.text_muted,
                LayoutStyle::default().display_none(),
            );
            ctx.window.set_pointer_transparent(n, true);
            y_tick_nodes.push(DepthTickSlot {
                node: n,
                visible: false,
                last_x: f32::NAN,
                last_y: f32::NAN,
                last_text: SmolStr::new_static(""),
            });
        }

        let mut x_tick_nodes = Vec::with_capacity(DEPTH_X_TICKS);
        for _ in 0..DEPTH_X_TICKS {
            let n = ctx.mount_text(
                plot_box,
                SmolStr::new_static(""),
                TextRole::NumericCompact,
                p.text_muted,
                LayoutStyle::default().display_none(),
            );
            ctx.window.set_pointer_transparent(n, true);
            x_tick_nodes.push(DepthTickSlot {
                node: n,
                visible: false,
                last_x: f32::NAN,
                last_y: f32::NAN,
                last_text: SmolStr::new_static(""),
            });
        }

        let hover_pill = ctx.mount_surface(
            plot_box,
            SurfaceRole::GlassPanel,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(DEPTH_AXIS_LEFT_WIDTH + 8.0), px(8.0))
                .padding(LogicalEdges::xy(px(8.0), px(4.0))),
        );
        ctx.window.set_pointer_transparent(hover_pill, true);
        ctx.window
            .set_motion_scalar(hover_pill, PropertyKind::Opacity, 0.0);
        let hover_text = ctx.mount_text(
            hover_pill,
            SmolStr::new_static(""),
            TextRole::NumericCompact,
            p.text_primary,
            LayoutStyle::default(),
        );
        ctx.window.set_pointer_transparent(hover_text, true);

        let act_ptr = Rc::clone(&actions);
        ctx.window
            .on_event(plot_box, EventPhase::Target, move |ev, _win| {
                match ev.event {
                    RoutedEvent::PointerMove { position, .. } => {
                        let local = LogicalPoint::new(
                            px(position.x.0 - ev.current_rect.origin.x.0),
                            px(position.y.0 - ev.current_rect.origin.y.0),
                        );
                        act_ptr
                            .borrow_mut()
                            .push(ViewAction::DepthPointerMove(local));
                        Propagation::Continue
                    }
                    RoutedEvent::PointerLeave => {
                        act_ptr.borrow_mut().push(ViewAction::DepthPointerLeave);
                        Propagation::Continue
                    }
                    _ => Propagation::Continue,
                }
            });

        Self {
            root,
            unit_ctrl,
            plot_box,
            base_chart_node,
            hover_chart_node,
            y_tick_nodes,
            x_tick_nodes,
            hover_pill,
            hover_text,
            hover_visible: false,
            last_hover_text: SmolStr::new_static(""),
            last_unit: DepthYAxisUnit::Shares,
        }
    }

    pub fn plot_bounds(&self, window: &Window) -> (f32, f32) {
        if let Some(geom) = window.node_geometry(self.plot_box)
            && geom.local_rect.size.width.0 > 40.0
            && geom.local_rect.size.height.0 > 40.0
        {
            return (geom.local_rect.size.width.0, geom.local_rect.size.height.0);
        }
        (520.0, 200.0)
    }

    pub fn sync_base(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        base: DepthBaseOutput,
        unit: DepthYAxisUnit,
    ) {
        if self.last_unit != unit {
            self.last_unit = unit;
            if let Some(idx) = DepthYAxisUnit::ALL.iter().position(|&u| u == unit) {
                let _ = self.unit_ctrl.set_selected(window, idx, theme);
            }
        }
        window.set_chart(self.base_chart_node, base.content);

        for (i, slot) in self.y_tick_nodes.iter_mut().enumerate() {
            if let Some(tick) = base.y_ticks.get(i) {
                let y = (tick.y - 7.0).max(0.0);
                if !slot.visible || slot.last_y.is_nan() || (slot.last_y - y).abs() > 0.25 {
                    slot.visible = true;
                    slot.last_y = y;
                    let _ = window.set_layout_style(
                        slot.node,
                        LayoutStyle::default().absolute().inset_xy(px(4.0), px(y)),
                    );
                }
                if slot.last_text != tick.text {
                    slot.last_text = tick.text.clone();
                    window.set_text_paint_only(slot.node, tick.text.as_str());
                }
            } else if slot.visible {
                slot.visible = false;
                slot.last_y = f32::NAN;
                let _ = window.set_layout_style(slot.node, LayoutStyle::default().display_none());
            }
        }

        let bottom_y = (base.plot.bottom() + 4.0)
            .max(0.0)
            .min(base.plot.bottom() + AXIS_BOTTOM_HEIGHT - 14.0);
        for (i, slot) in self.x_tick_nodes.iter_mut().enumerate() {
            if let Some(tick) = base.x_ticks.get(i) {
                let x = (tick.x - 16.0).max(DEPTH_AXIS_LEFT_WIDTH);
                if !slot.visible
                    || slot.last_x.is_nan()
                    || (slot.last_x - x).abs() > 0.25
                    || (slot.last_y - bottom_y).abs() > 0.25
                {
                    slot.visible = true;
                    slot.last_x = x;
                    slot.last_y = bottom_y;
                    let _ = window.set_layout_style(
                        slot.node,
                        LayoutStyle::default()
                            .absolute()
                            .inset_xy(px(x), px(bottom_y)),
                    );
                }
                if slot.last_text != tick.text {
                    slot.last_text = tick.text.clone();
                    window.set_text_paint_only(slot.node, tick.text.as_str());
                }
            } else if slot.visible {
                slot.visible = false;
                slot.last_x = f32::NAN;
                slot.last_y = f32::NAN;
                let _ = window.set_layout_style(slot.node, LayoutStyle::default().display_none());
            }
        }
    }

    pub fn sync_hover(
        &mut self,
        window: &mut Window,
        lang: &LanguageState,
        hover: DepthHoverOutput,
    ) {
        window.set_chart(self.hover_chart_node, hover.content);
        if hover.hover_x.is_some() {
            let text = SmolStr::from(format!(
                "{} | {}: {} | {}: {}",
                hover.price_text,
                lang.text("widget.prediction_market.depth_cumulative"),
                hover.cum_text,
                lang.text("widget.prediction_market.depth_avg_price"),
                hover.avg_price_text,
            ));
            if self.last_hover_text != text {
                self.last_hover_text = text.clone();
                window.set_text_paint_only(self.hover_text, text);
            }
            if !self.hover_visible {
                self.hover_visible = true;
                window.set_motion_scalar(self.hover_pill, PropertyKind::Opacity, 1.0);
            }
        } else if self.hover_visible {
            self.hover_visible = false;
            window.set_motion_scalar(self.hover_pill, PropertyKind::Opacity, 0.0);
        }
    }
}

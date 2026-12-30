use crate::{
    animation::{Easing, PropertyKind, RepeatMode, SpringConfig, TransitionCurve},
    app::Window,
    color::Color,
    context::UiContext,
    internal::layout_helpers::ls,
    math::{LogicalPx, clamp_f32, px},
    style::{GradientKind, GradientStyle, VisualStyle},
    tree::NodeId,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RowFillAnchor {
    #[default]
    Leading,
    Trailing,
}

fn fill_visual(
    color: Color,
    gradient: bool,
    gradient_opacities: Option<(f32, f32)>,
    anchor: RowFillAnchor,
    radius: LogicalPx,
) -> VisualStyle {
    let vis = VisualStyle::default().with_radius(radius);
    if gradient {
        let (start_op, end_op) = gradient_opacities.unwrap_or(match anchor {
            RowFillAnchor::Leading => (0.095, 0.015),
            RowFillAnchor::Trailing => (0.015, 0.095),
        });
        vis.with_gradient(GradientStyle {
            kind: GradientKind::Horizontal,
            start: color.with_opacity(start_op),
            end: color.with_opacity(end_op),
        })
    } else {
        vis.with_background(color)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct RowFillHandle {
    node: NodeId,
    anchor: RowFillAnchor,
    inset_y: f32,
    min_width: f32,
    spring_min_delta: f32,
    gradient: bool,
    gradient_opacities: Option<(f32, f32)>,
    color: Color,
    radius: LogicalPx,
    last_rect: [f32; 4],
}

impl RowFillHandle {
    pub const fn node(&self) -> NodeId {
        self.node
    }

    pub const fn last_rect(&self) -> [f32; 4] {
        self.last_rect
    }

    pub fn set_inset_y(&mut self, inset_y: f32) {
        self.inset_y = if inset_y.is_finite() && inset_y >= 0.0 {
            inset_y
        } else {
            0.0
        };
    }

    pub fn sync_geometry(
        &mut self,
        window: &mut Window,
        row_rect: [f32; 4],
        ratio: f32,
        animate: bool,
    ) {
        if !window.is_alive(self.node) {
            return;
        }
        let r = clamp_f32(ratio, 0.0, 1.0);
        let (rx, ry, rw, rh) = (row_rect[0], row_rect[1], row_rect[2], row_rect[3]);
        if !(rx.is_finite()
            && ry.is_finite()
            && rw.is_finite()
            && rh.is_finite()
            && rw > 0.5
            && rh > 0.5
            && r > 0.001)
        {
            self.hide(window);
            return;
        }
        let inset = clamp_f32(self.inset_y, 0.0, (rh * 0.45).max(0.0));
        let h = (rh - inset * 2.0).max(1.0);
        let w = (rw * r).max(self.min_width).min(rw);
        let x = match self.anchor {
            RowFillAnchor::Leading => rx,
            RowFillAnchor::Trailing => rx + (rw - w).max(0.0),
        };
        let target = [x, ry + inset, w, h];
        if (target[0] - self.last_rect[0]).abs() <= 0.1
            && (target[1] - self.last_rect[1]).abs() <= 0.1
            && (target[2] - self.last_rect[2]).abs() <= 0.1
            && (target[3] - self.last_rect[3]).abs() <= 0.1
        {
            return;
        }
        let delta_w = (self.last_rect[2] - target[2]).abs();
        let can_animate = animate
            && !window.reduce_motion()
            && self.last_rect[2] > 0.5
            && (self.last_rect[1] - target[1]).abs() <= 0.5
            && delta_w >= self.spring_min_delta;
        if can_animate {
            let mut cfg = SpringConfig::critical(340.0, 1.0);
            cfg.rest_displacement = 0.35;
            cfg.rest_velocity = 4.0;
            let curve = TransitionCurve::Spring(cfg);
            window.animate_scalar(
                Some(self.node),
                PropertyKind::RectX,
                self.last_rect[0],
                target[0],
                curve,
                0.0,
            );
            window.set_motion_scalar(self.node, PropertyKind::RectY, target[1]);
            window.animate_scalar(
                Some(self.node),
                PropertyKind::RectW,
                self.last_rect[2],
                target[2],
                curve,
                0.0,
            );
            window.set_motion_scalar(self.node, PropertyKind::RectH, target[3]);
        } else {
            window.set_motion_rect(self.node, target);
        }
        self.last_rect = target;
    }

    pub fn hide(&mut self, window: &mut Window) {
        if !window.is_alive(self.node) {
            return;
        }
        if self.last_rect == [0.0; 4] {
            return;
        }
        window.set_motion_rect(self.node, [0.0; 4]);
        self.last_rect = [0.0; 4];
    }

    pub fn set_color(&mut self, window: &mut Window, color: Color) {
        if self.color == color || !window.is_alive(self.node) {
            return;
        }
        self.color = color;
        if self.gradient {
            let _ = window.set_visual_style(
                self.node,
                fill_visual(
                    color,
                    true,
                    self.gradient_opacities,
                    self.anchor,
                    self.radius,
                ),
            );
        } else {
            window.animate_color(
                Some(self.node),
                PropertyKind::Fill,
                color,
                color,
                0.0,
                Easing::Linear,
                RepeatMode::Once,
                0.0,
            );
        }
    }
}

widget_struct! {
    #[derive(Clone, Copy, Debug)]
    pub struct RowFill {
        anchor: RowFillAnchor = RowFillAnchor::Leading,
        inset_y: LogicalPx = px(1.0),
        min_width: f32 = 0.0,
        spring_min_delta: f32 = 0.1,
        gradient: bool = false,
        gradient_opacities: Option<(f32, f32)> = None,
        radius: LogicalPx = px(0.0),
    }
    const new(color: Color => color: Color = color)
    setters {
        const anchor: RowFillAnchor;
        const inset_y: LogicalPx;
        const min_width: f32;
        const spring_min_delta: f32;
        const gradient: bool;
        const gradient_opacities: Option<(f32, f32)>;
        const radius: LogicalPx;
    }
}

impl RowFill {
    pub fn mount(&self, ctx: &mut UiContext<'_>, backdrop_parent: NodeId) -> RowFillHandle {
        let vis = fill_visual(
            self.color,
            self.gradient,
            self.gradient_opacities,
            self.anchor,
            self.radius,
        );
        let node = ctx.mount_box(
            backdrop_parent,
            ls().absolute()
                .inset_xy(px(0.0), px(0.0))
                .size(px(1.0), px(1.0)),
            vis,
        );
        ctx.set_pointer_transparent(node);
        ctx.set_a11y_hidden(node, true);
        ctx.window.set_motion_rect(node, [0.0; 4]);
        RowFillHandle {
            node,
            anchor: self.anchor,
            inset_y: self.inset_y.0,
            min_width: self.min_width.max(0.0),
            spring_min_delta: self.spring_min_delta.max(0.0),
            gradient: self.gradient,
            gradient_opacities: self.gradient_opacities,
            color: self.color,
            radius: self.radius,
            last_rect: [0.0; 4],
        }
    }
}

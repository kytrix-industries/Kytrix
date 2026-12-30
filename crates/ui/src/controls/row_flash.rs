use crate::{
    animation::{Easing, PropertyKind, RepeatMode, TransitionCurve},
    app::Window,
    color::Color,
    context::UiContext,
    internal::layout_helpers::{bg_vis, ls},
    math::{clamp_f32, px},
    tree::NodeId,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RowFlashSpec {
    pub peak_opacity: f32,
    pub rest_opacity: f32,
    pub duration_s: f64,
}

impl Default for RowFlashSpec {
    fn default() -> Self {
        Self {
            peak_opacity: 0.28,
            rest_opacity: 0.0,
            duration_s: 0.42,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowFlashTarget {
    OverlayNode(NodeId),
    BoundFillNode(NodeId),
}

#[derive(Clone, Copy, Debug)]
pub struct RowFlashHandle {
    target: RowFlashTarget,
    color: Color,
}

impl RowFlashHandle {
    pub fn mount_overlay(ctx: &mut UiContext<'_>, backdrop_parent: NodeId, color: Color) -> Self {
        let node = ctx.mount_box(
            backdrop_parent,
            ls().absolute().inset_all(px(0.0)),
            bg_vis(color, ctx.theme.radius.base).with_opacity(0.0),
        );
        ctx.set_pointer_transparent(node);
        ctx.set_a11y_hidden(node, true);
        Self {
            target: RowFlashTarget::OverlayNode(node),
            color,
        }
    }

    pub const fn bind_existing(node: NodeId) -> Self {
        Self {
            target: RowFlashTarget::BoundFillNode(node),
            color: Color::TRANSPARENT,
        }
    }

    pub const fn target(&self) -> RowFlashTarget {
        self.target
    }

    pub const fn node(&self) -> NodeId {
        match self.target {
            RowFlashTarget::OverlayNode(n) | RowFlashTarget::BoundFillNode(n) => n,
        }
    }

    pub fn trigger(&mut self, window: &mut Window, color: Option<Color>, spec: RowFlashSpec) {
        let node = self.node();
        if !window.is_alive(node) {
            return;
        }
        let peak = clamp_f32(spec.peak_opacity, 0.0, 1.0);
        let rest = clamp_f32(spec.rest_opacity, 0.0, 1.0);
        if matches!(self.target, RowFlashTarget::OverlayNode(_))
            && let Some(next_col) = color
            && self.color != next_col
        {
            self.color = next_col;
            window.animate_color(
                Some(node),
                PropertyKind::Fill,
                next_col,
                next_col,
                0.0,
                Easing::Linear,
                RepeatMode::Once,
                0.0,
            );
        }
        if window.reduce_motion() || !(spec.duration_s.is_finite() && spec.duration_s > 0.0) {
            window.clear_motion_property(node, PropertyKind::Opacity);
            if matches!(self.target, RowFlashTarget::OverlayNode(_)) {
                let _ =
                    window.set_node_opacity_paint_only(node, if rest > 0.0 { 1.0 } else { 0.0 });
            }
            window.set_motion_scalar(node, PropertyKind::Opacity, rest);
            return;
        }
        if matches!(self.target, RowFlashTarget::OverlayNode(_)) {
            let _ = window.set_node_opacity_paint_only(node, 1.0);
        }
        window.clear_motion_property(node, PropertyKind::Opacity);
        window.set_motion_scalar(node, PropertyKind::Opacity, peak);
        window.animate_scalar(
            Some(node),
            PropertyKind::Opacity,
            peak,
            rest,
            TransitionCurve::Timed {
                duration_s: spec.duration_s,
                easing: Easing::EaseOut,
                repeat: RepeatMode::Once,
            },
            0.0,
        );
    }

    pub fn reset(&mut self, window: &mut Window, rest_opacity: f32) {
        let node = self.node();
        if !window.is_alive(node) {
            return;
        }
        let rest = clamp_f32(rest_opacity, 0.0, 1.0);
        window.clear_motion_property(node, PropertyKind::Opacity);
        if matches!(self.target, RowFlashTarget::OverlayNode(_)) && rest <= 0.0 {
            let _ = window.set_node_opacity_paint_only(node, 0.0);
        } else {
            if matches!(self.target, RowFlashTarget::OverlayNode(_)) {
                let _ = window.set_node_opacity_paint_only(node, 1.0);
            }
            window.set_motion_scalar(node, PropertyKind::Opacity, rest);
        }
    }
}

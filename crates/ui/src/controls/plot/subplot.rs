use crate::{
    animation::PropertyKind,
    app::{LocalLayer, Window},
    context::UiContext,
    controls::plot::viewport::PlotViewport,
    internal::layout_helpers::{bg_vis, fill_col, ls},
    math::px,
    theme::Theme,
    tree::NodeId,
};

pub struct SubplotStack;

pub struct SubplotStackHandle {
    root: NodeId,
    panes: Vec<NodeId>,
    separators: Vec<NodeId>,
    crosshair: NodeId,
    left_axis_w: f32,
    right_axis_w: f32,
    viewport: PlotViewport,
    crosshair_visible: bool,
    last_crosshair_x: f32,
}

impl SubplotStack {
    pub fn mount(ctx: &mut UiContext<'_>, parent: NodeId, weights: &[f32]) -> SubplotStackHandle {
        Self::mount_with_axes(ctx, parent, weights, 0.0, 0.0)
    }

    pub fn mount_with_axes(
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        weights: &[f32],
        left_axis_w: f32,
        right_axis_w: f32,
    ) -> SubplotStackHandle {
        let p = ctx.theme.palette;
        let left_w = if left_axis_w.is_finite() && left_axis_w > 0.0 {
            left_axis_w
        } else {
            0.0
        };
        let right_w = if right_axis_w.is_finite() && right_axis_w > 0.0 {
            right_axis_w
        } else {
            0.0
        };
        let root = ctx.mount_box_plain(parent, fill_col().relative());
        let effective: &[f32] = if weights.is_empty() { &[1.0] } else { weights };
        let mut panes = Vec::with_capacity(effective.len());
        let mut separators = Vec::with_capacity(effective.len().saturating_sub(1));

        for (idx, &raw_w) in effective.iter().enumerate() {
            if idx > 0 {
                let sep = ctx.mount_box(
                    root,
                    ls().width_percent(1.0).height(px(1.0)).flex_shrink(0.0),
                    bg_vis(p.divider, px(0.0)),
                );
                separators.push(sep);
            }
            let w = if raw_w.is_finite() && raw_w > 0.0 {
                raw_w
            } else {
                1.0
            };
            let pane = ctx.mount_box_plain(
                root,
                ls().column()
                    .width_percent(1.0)
                    .flex_grow(w)
                    .flex_basis(px(0.0))
                    .min_size(px(0.0), px(0.0))
                    .relative()
                    .overflow_hidden(),
            );
            panes.push(pane);
        }

        let crosshair = ctx.mount_box(
            root,
            ls().absolute()
                .inset_xy(px(left_w), px(0.0))
                .width(px(1.0))
                .height_percent(1.0),
            bg_vis(p.text_muted.with_opacity(0.45), px(0.0)),
        );
        ctx.set_local_layer(crosshair, LocalLayer::Overlay);
        ctx.set_pointer_transparent(crosshair);
        ctx.set_a11y_hidden(crosshair, true);
        ctx.window
            .set_motion_scalar(crosshair, PropertyKind::Opacity, 0.0);
        ctx.window
            .set_motion_scalar(crosshair, PropertyKind::TranslateX, 0.0);

        SubplotStackHandle {
            root,
            panes,
            separators,
            crosshair,
            left_axis_w: left_w,
            right_axis_w: right_w,
            viewport: PlotViewport::default(),
            crosshair_visible: false,
            last_crosshair_x: f32::NAN,
        }
    }
}

impl SubplotStackHandle {
    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub fn pane_host(&self, idx: usize) -> Option<NodeId> {
        self.panes.get(idx).copied()
    }

    pub fn pane_count(&self) -> usize {
        self.panes.len()
    }

    pub const fn left_axis_width(&self) -> f32 {
        self.left_axis_w
    }

    pub const fn right_axis_width(&self) -> f32 {
        self.right_axis_w
    }

    pub const fn viewport(&self) -> PlotViewport {
        self.viewport
    }

    pub fn set_viewport(&mut self, vp: PlotViewport) {
        self.viewport = vp;
    }

    pub const fn is_crosshair_visible(&self) -> bool {
        self.crosshair_visible
    }

    pub fn set_shared_crosshair_x(&mut self, window: &mut Window, x_px: Option<f32>) {
        if !window.is_alive(self.crosshair) {
            return;
        }
        match x_px.filter(|x| x.is_finite()) {
            Some(x) => {
                if !self.crosshair_visible || (self.last_crosshair_x - x).abs() > 0.05 {
                    self.last_crosshair_x = x;
                    window.set_motion_scalar(self.crosshair, PropertyKind::TranslateX, x);
                }
                if !self.crosshair_visible {
                    self.crosshair_visible = true;
                    window.set_motion_scalar(self.crosshair, PropertyKind::Opacity, 1.0);
                }
            }
            None => {
                if self.crosshair_visible {
                    self.crosshair_visible = false;
                    window.set_motion_scalar(self.crosshair, PropertyKind::Opacity, 0.0);
                }
            }
        }
    }

    pub fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        if !window.is_alive(self.root) {
            return;
        }
        let p = theme.palette;
        for &sep in &self.separators {
            let _ = window.set_visual_style(sep, bg_vis(p.divider, px(0.0)));
        }
        let _ = window.set_visual_style(
            self.crosshair,
            bg_vis(p.text_muted.with_opacity(0.45), px(0.0)),
        );
    }
}

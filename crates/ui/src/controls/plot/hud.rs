use crate::{
    animation::PropertyKind,
    app::{LocalLayer, Window},
    color::Color,
    context::UiContext,
    controls::{
        plot::scale::PlotRect,
        text::{RetainedText, RetainedTextHandle, RetainedTextMode},
    },
    internal::layout_helpers::{bg_vis, ls},
    math::{LogicalEdges, LogicalPx, clamp_f32, px},
    text::shaper::{TextAlign, TextWrap},
    theme::{TextRole, Theme, blend_over, wcag_contrast_ratio},
    tree::NodeId,
};

const SNAP_DOT_DIAMETER_PX: f32 = 7.0;
const SNAP_DOT_HALF_PX: f32 = SNAP_DOT_DIAMETER_PX * 0.5;
const AXIS_PILL_HEIGHT_PX: f32 = 20.0;
const X_PILL_WIDTH_PX: f32 = 96.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlotSnapDot {
    pub x_px: f32,
    pub y_px: f32,
    pub color: Color,
}

#[derive(Clone, Copy, Debug)]
pub struct PlotPointerInput<'a> {
    pub plot_rect: PlotRect,
    pub x_px: f32,
    pub y_px: Option<f32>,
    pub dots: &'a [PlotSnapDot],
    pub x_pill_x_px: Option<f32>,
    pub left_pill_y_px: Option<f32>,
    pub right_pill_y_px: Option<f32>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct PlotBucketReadout<'a> {
    pub x_label: Option<&'a str>,
    pub left_label: Option<&'a str>,
    pub left_bg: Option<Color>,
    pub right_label: Option<&'a str>,
    pub right_bg: Option<Color>,
}

struct SnapDotSlot {
    node: NodeId,
    radius: LogicalPx,
    visible: bool,
    last_x: f32,
    last_y: f32,
    last_color: Option<Color>,
}

struct AxisPillSlot {
    root: NodeId,
    text: RetainedTextHandle,
    radius: LogicalPx,
    default_bg: Color,
    dark_ink: Color,
    light_ink: Color,
    last_bg: Color,
    has_text: bool,
    has_pos: bool,
    visible: bool,
    last_pos: f32,
}

fn pick_contrast_ink(bg: Color, dark_ink: Color, light_ink: Color) -> Color {
    if wcag_contrast_ratio(dark_ink, bg) >= wcag_contrast_ratio(light_ink, bg) {
        dark_ink
    } else {
        light_ink
    }
}

impl AxisPillSlot {
    fn mount_y(ctx: &mut UiContext<'_>, axis_host: NodeId, align: TextAlign) -> Self {
        let p = ctx.theme.palette;
        let radius = ctx.theme.radius.base;
        let default_bg = blend_over(p.glass_floating, p.window_backdrop);
        let root = ctx.mount_box(
            axis_host,
            ls().row()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .width_percent(1.0)
                .height(px(AXIS_PILL_HEIGHT_PX))
                .padding(LogicalEdges::xy(px(4.0), px(0.0)))
                .align_center()
                .overflow_hidden(),
            bg_vis(default_bg, radius),
        );
        ctx.set_local_layer(root, LocalLayer::Hud);
        ctx.set_pointer_transparent(root);
        ctx.set_a11y_hidden(root, true);
        ctx.window
            .set_motion_scalar(root, PropertyKind::Opacity, 0.0);
        ctx.window
            .set_motion_scalar(root, PropertyKind::TranslateY, 0.0);
        let text = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            p.text_primary,
        )
        .align(align)
        .wrap(TextWrap::NoWrap)
        .tabular(true)
        .layout(ls().width_percent(1.0))
        .pointer_transparent(true)
        .a11y_hidden(true)
        .mount(ctx, root, "");
        Self {
            root,
            text,
            radius,
            default_bg,
            dark_ink: p.chart_contrast_ink,
            light_ink: p.text_primary,
            last_bg: default_bg,
            has_text: false,
            has_pos: false,
            visible: false,
            last_pos: f32::NAN,
        }
    }

    fn mount_x(ctx: &mut UiContext<'_>, axis_host: NodeId) -> Self {
        let p = ctx.theme.palette;
        let radius = ctx.theme.radius.base;
        let default_bg = blend_over(p.glass_floating, p.window_backdrop);
        let root = ctx.mount_box(
            axis_host,
            ls().row()
                .absolute()
                .inset_xy(px(0.0), px(1.0))
                .size(px(X_PILL_WIDTH_PX), px(AXIS_PILL_HEIGHT_PX))
                .padding(LogicalEdges::xy(px(4.0), px(0.0)))
                .align_center()
                .justify_center()
                .overflow_hidden(),
            bg_vis(default_bg, radius),
        );
        ctx.set_local_layer(root, LocalLayer::Hud);
        ctx.set_pointer_transparent(root);
        ctx.set_a11y_hidden(root, true);
        ctx.window
            .set_motion_scalar(root, PropertyKind::Opacity, 0.0);
        ctx.window
            .set_motion_scalar(root, PropertyKind::TranslateX, 0.0);
        let text = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            p.text_primary,
        )
        .align(TextAlign::Center)
        .wrap(TextWrap::NoWrap)
        .tabular(true)
        .layout(ls().width_percent(1.0))
        .pointer_transparent(true)
        .a11y_hidden(true)
        .mount(ctx, root, "");
        Self {
            root,
            text,
            radius,
            default_bg,
            dark_ink: p.chart_contrast_ink,
            light_ink: p.text_primary,
            last_bg: default_bg,
            has_text: false,
            has_pos: false,
            visible: false,
            last_pos: f32::NAN,
        }
    }

    fn sync_opacity(&mut self, window: &mut Window) {
        let want = self.has_pos && self.has_text;
        if self.visible != want {
            self.visible = want;
            window.set_motion_scalar(
                self.root,
                PropertyKind::Opacity,
                if want { 1.0 } else { 0.0 },
            );
        }
    }

    fn set_pos(&mut self, window: &mut Window, prop: PropertyKind, pos: Option<f32>, max_pos: f32) {
        match pos.filter(|v| v.is_finite()) {
            Some(v) => {
                let clamped = clamp_f32(v, 0.0, max_pos.max(0.0));
                if !self.has_pos || (self.last_pos - clamped).abs() > 0.05 {
                    self.last_pos = clamped;
                    window.set_motion_scalar(self.root, prop, clamped);
                }
                self.has_pos = true;
            }
            None => {
                self.has_pos = false;
            }
        }
        self.sync_opacity(window);
    }

    fn set_readout(&mut self, window: &mut Window, label: Option<&str>, bg: Option<Color>) {
        let non_empty = label.filter(|s| !s.is_empty());
        self.has_text = non_empty.is_some();
        if let Some(txt) = non_empty {
            let target_bg = bg.unwrap_or(self.default_bg);
            if self.last_bg != target_bg {
                self.last_bg = target_bg;
                let _ = window.set_visual_style(self.root, bg_vis(target_bg, self.radius));
                let fg = pick_contrast_ink(target_bg, self.dark_ink, self.light_ink);
                let _ = self.text.set_color(window, fg);
            }
            let _ = self.text.set_text(window, txt);
        }
        self.sync_opacity(window);
    }

    fn hide(&mut self, window: &mut Window) {
        self.has_pos = false;
        if self.visible {
            self.visible = false;
            window.set_motion_scalar(self.root, PropertyKind::Opacity, 0.0);
        }
    }

    fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        let p = theme.palette;
        self.radius = theme.radius.base;
        self.default_bg = blend_over(p.glass_floating, p.window_backdrop);
        self.dark_ink = p.chart_contrast_ink;
        self.light_ink = p.text_primary;
        self.last_bg = self.default_bg;
        let _ = window.set_visual_style(self.root, bg_vis(self.default_bg, self.radius));
        self.text.sync_theme(window, theme, p.text_primary);
    }
}

pub struct PlotHudHandle {
    plot_host: NodeId,
    crosshair_v: NodeId,
    crosshair_h: NodeId,
    dots: Vec<SnapDotSlot>,
    left_pill: Option<AxisPillSlot>,
    right_pill: Option<AxisPillSlot>,
    x_pill: Option<AxisPillSlot>,
    visible: bool,
    v_visible: bool,
    h_visible: bool,
    last_vx: f32,
    last_hy: f32,
}

impl PlotHudHandle {
    pub fn mount(
        ctx: &mut UiContext<'_>,
        plot_host: NodeId,
        left_axis: Option<NodeId>,
        right_axis: Option<NodeId>,
        x_axis: Option<NodeId>,
        max_dots: usize,
    ) -> Self {
        let p = ctx.theme.palette;
        let ch_vis = bg_vis(p.text_muted.with_opacity(0.45), px(0.0));
        let crosshair_v = ctx.mount_box(
            plot_host,
            ls().absolute()
                .inset_xy(px(0.0), px(0.0))
                .width(px(1.0))
                .height_percent(1.0),
            ch_vis.clone(),
        );
        ctx.set_local_layer(crosshair_v, LocalLayer::Overlay);
        ctx.set_pointer_transparent(crosshair_v);
        ctx.set_a11y_hidden(crosshair_v, true);
        ctx.window
            .set_motion_scalar(crosshair_v, PropertyKind::Opacity, 0.0);
        ctx.window
            .set_motion_scalar(crosshair_v, PropertyKind::TranslateX, 0.0);

        let crosshair_h = ctx.mount_box(
            plot_host,
            ls().absolute()
                .inset_xy(px(0.0), px(0.0))
                .width_percent(1.0)
                .height(px(1.0)),
            ch_vis,
        );
        ctx.set_local_layer(crosshair_h, LocalLayer::Overlay);
        ctx.set_pointer_transparent(crosshair_h);
        ctx.set_a11y_hidden(crosshair_h, true);
        ctx.window
            .set_motion_scalar(crosshair_h, PropertyKind::Opacity, 0.0);
        ctx.window
            .set_motion_scalar(crosshair_h, PropertyKind::TranslateY, 0.0);

        let dot_radius = ctx.theme.radius.pill;
        let mut dots = Vec::with_capacity(max_dots);
        for _ in 0..max_dots {
            let node = ctx.mount_box(
                plot_host,
                ls().absolute()
                    .inset_xy(px(0.0), px(0.0))
                    .size(px(SNAP_DOT_DIAMETER_PX), px(SNAP_DOT_DIAMETER_PX)),
                bg_vis(p.accent, dot_radius),
            );
            ctx.set_local_layer(node, LocalLayer::Hud);
            ctx.set_pointer_transparent(node);
            ctx.set_a11y_hidden(node, true);
            ctx.window
                .set_motion_scalar(node, PropertyKind::Opacity, 0.0);
            ctx.window
                .set_motion_scalar(node, PropertyKind::TranslateX, 0.0);
            ctx.window
                .set_motion_scalar(node, PropertyKind::TranslateY, 0.0);
            dots.push(SnapDotSlot {
                node,
                radius: dot_radius,
                visible: false,
                last_x: f32::NAN,
                last_y: f32::NAN,
                last_color: Some(p.accent),
            });
        }

        let left_pill = left_axis.map(|axis| AxisPillSlot::mount_y(ctx, axis, TextAlign::End));
        let right_pill = right_axis.map(|axis| AxisPillSlot::mount_y(ctx, axis, TextAlign::Start));
        let x_pill = x_axis.map(|axis| AxisPillSlot::mount_x(ctx, axis));

        Self {
            plot_host,
            crosshair_v,
            crosshair_h,
            dots,
            left_pill,
            right_pill,
            x_pill,
            visible: false,
            v_visible: false,
            h_visible: false,
            last_vx: f32::NAN,
            last_hy: f32::NAN,
        }
    }

    pub const fn is_visible(&self) -> bool {
        self.visible
    }

    pub fn update_pointer_motion(&mut self, window: &mut Window, input: PlotPointerInput<'_>) {
        if !window.is_alive(self.plot_host)
            || !input.plot_rect.is_valid()
            || !input.x_px.is_finite()
        {
            self.hide(window);
            return;
        }
        let rect = input.plot_rect;
        let vx = clamp_f32(input.x_px, rect.x, rect.x + rect.width);
        if !self.v_visible || (self.last_vx - vx).abs() > 0.05 {
            self.last_vx = vx;
            window.set_motion_scalar(self.crosshair_v, PropertyKind::TranslateX, vx);
        }
        if !self.v_visible {
            self.v_visible = true;
            window.set_motion_scalar(self.crosshair_v, PropertyKind::Opacity, 1.0);
        }

        match input.y_px.filter(|y| y.is_finite()) {
            Some(raw_y) => {
                let hy = clamp_f32(raw_y, rect.y, rect.y + rect.height);
                if !self.h_visible || (self.last_hy - hy).abs() > 0.05 {
                    self.last_hy = hy;
                    window.set_motion_scalar(self.crosshair_h, PropertyKind::TranslateY, hy);
                }
                if !self.h_visible {
                    self.h_visible = true;
                    window.set_motion_scalar(self.crosshair_h, PropertyKind::Opacity, 1.0);
                }
            }
            None => {
                if self.h_visible {
                    self.h_visible = false;
                    window.set_motion_scalar(self.crosshair_h, PropertyKind::Opacity, 0.0);
                }
            }
        }

        for (idx, slot) in self.dots.iter_mut().enumerate() {
            if let Some(d) = input
                .dots
                .get(idx)
                .filter(|d| d.x_px.is_finite() && d.y_px.is_finite())
            {
                if slot.last_color != Some(d.color) {
                    slot.last_color = Some(d.color);
                    let _ = window.set_visual_style(slot.node, bg_vis(d.color, slot.radius));
                }
                let dx = d.x_px - SNAP_DOT_HALF_PX;
                let dy = d.y_px - SNAP_DOT_HALF_PX;
                if !slot.visible || (slot.last_x - dx).abs() > 0.05 {
                    slot.last_x = dx;
                    window.set_motion_scalar(slot.node, PropertyKind::TranslateX, dx);
                }
                if !slot.visible || (slot.last_y - dy).abs() > 0.05 {
                    slot.last_y = dy;
                    window.set_motion_scalar(slot.node, PropertyKind::TranslateY, dy);
                }
                if !slot.visible {
                    slot.visible = true;
                    window.set_motion_scalar(slot.node, PropertyKind::Opacity, 1.0);
                }
            } else if slot.visible {
                slot.visible = false;
                window.set_motion_scalar(slot.node, PropertyKind::Opacity, 0.0);
            }
        }

        let max_y_pill = (rect.height - AXIS_PILL_HEIGHT_PX).max(0.0);
        let max_x_pill = (rect.width - X_PILL_WIDTH_PX).max(0.0);
        if let Some(pill) = &mut self.left_pill {
            let pos = input.left_pill_y_px.map(|y| y - AXIS_PILL_HEIGHT_PX * 0.5);
            pill.set_pos(window, PropertyKind::TranslateY, pos, max_y_pill);
        }
        if let Some(pill) = &mut self.right_pill {
            let pos = input.right_pill_y_px.map(|y| y - AXIS_PILL_HEIGHT_PX * 0.5);
            pill.set_pos(window, PropertyKind::TranslateY, pos, max_y_pill);
        }
        if let Some(pill) = &mut self.x_pill {
            let pos = input.x_pill_x_px.map(|x| x - X_PILL_WIDTH_PX * 0.5);
            pill.set_pos(window, PropertyKind::TranslateX, pos, max_x_pill);
        }

        self.visible = true;
    }

    pub fn update_bucket_text(&mut self, window: &mut Window, readout: PlotBucketReadout<'_>) {
        if !window.is_alive(self.plot_host) {
            return;
        }
        if let Some(pill) = &mut self.x_pill {
            pill.set_readout(window, readout.x_label, None);
        }
        if let Some(pill) = &mut self.left_pill {
            pill.set_readout(window, readout.left_label, readout.left_bg);
        }
        if let Some(pill) = &mut self.right_pill {
            pill.set_readout(window, readout.right_label, readout.right_bg);
        }
    }

    pub fn hide(&mut self, window: &mut Window) {
        if !window.is_alive(self.plot_host) {
            self.visible = false;
            return;
        }
        if self.v_visible {
            self.v_visible = false;
            window.set_motion_scalar(self.crosshair_v, PropertyKind::Opacity, 0.0);
        }
        if self.h_visible {
            self.h_visible = false;
            window.set_motion_scalar(self.crosshair_h, PropertyKind::Opacity, 0.0);
        }
        for slot in &mut self.dots {
            if slot.visible {
                slot.visible = false;
                window.set_motion_scalar(slot.node, PropertyKind::Opacity, 0.0);
            }
        }
        if let Some(pill) = &mut self.left_pill {
            pill.hide(window);
        }
        if let Some(pill) = &mut self.right_pill {
            pill.hide(window);
        }
        if let Some(pill) = &mut self.x_pill {
            pill.hide(window);
        }
        self.visible = false;
    }

    pub fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        if !window.is_alive(self.plot_host) {
            return;
        }
        let ch_vis = bg_vis(theme.palette.text_muted.with_opacity(0.45), px(0.0));
        let _ = window.set_visual_style(self.crosshair_v, ch_vis.clone());
        let _ = window.set_visual_style(self.crosshair_h, ch_vis);
        for slot in &mut self.dots {
            slot.radius = theme.radius.pill;
            let col = slot.last_color.unwrap_or(theme.palette.accent);
            let _ = window.set_visual_style(slot.node, bg_vis(col, slot.radius));
        }
        if let Some(pill) = &mut self.left_pill {
            pill.sync_theme(window, theme);
        }
        if let Some(pill) = &mut self.right_pill {
            pill.sync_theme(window, theme);
        }
        if let Some(pill) = &mut self.x_pill {
            pill.sync_theme(window, theme);
        }
    }
}

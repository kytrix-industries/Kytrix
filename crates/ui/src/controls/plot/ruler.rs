use crate::{
    animation::{Easing, PropertyKind, RepeatMode},
    app::{LocalLayer, Window},
    color::Color,
    context::UiContext,
    controls::text::{RetainedText, RetainedTextHandle, RetainedTextMode},
    internal::layout_helpers::{bg_vis, ls},
    math::{LogicalEdges, clamp_f32, px},
    text::shaper::{TextAlign, TextWrap},
    theme::{TextRole, Theme, blend_over},
    tree::NodeId,
};

const RULER_PILL_WIDTH_PX: f32 = 152.0;
const RULER_PILL_HEIGHT_PX: f32 = 22.0;
const RULER_PILL_TOP_PX: f32 = 8.0;

pub struct PlotRulerHandle {
    plot_host: NodeId,
    band: NodeId,
    start_line: NodeId,
    end_line: NodeId,
    pill: NodeId,
    pill_text: RetainedTextHandle,
    up_color: Color,
    down_color: Color,
    last_positive: Option<bool>,
    anchor: Option<(f32, f64)>,
    active: bool,
    last_pill_x: f32,
}

impl PlotRulerHandle {
    pub fn mount(ctx: &mut UiContext<'_>, plot_host: NodeId) -> Self {
        let p = ctx.theme.palette;
        let band = ctx.mount_box(
            plot_host,
            ls().absolute()
                .inset_xy(px(0.0), px(0.0))
                .size(px(1.0), px(1.0)),
            bg_vis(p.market_up.with_opacity(0.14), px(0.0)),
        );
        ctx.set_local_layer(band, LocalLayer::Overlay);
        ctx.set_pointer_transparent(band);
        ctx.set_a11y_hidden(band, true);
        ctx.window.set_motion_rect(band, [0.0; 4]);
        ctx.window
            .set_motion_scalar(band, PropertyKind::Opacity, 0.0);

        let line_vis = bg_vis(p.market_up.with_opacity(0.75), px(0.0));
        let start_line = ctx.mount_box(
            plot_host,
            ls().absolute()
                .inset_xy(px(0.0), px(0.0))
                .size(px(1.0), px(1.0)),
            line_vis.clone(),
        );
        ctx.set_local_layer(start_line, LocalLayer::Overlay);
        ctx.set_pointer_transparent(start_line);
        ctx.set_a11y_hidden(start_line, true);
        ctx.window.set_motion_rect(start_line, [0.0; 4]);
        ctx.window
            .set_motion_scalar(start_line, PropertyKind::Opacity, 0.0);

        let end_line = ctx.mount_box(
            plot_host,
            ls().absolute()
                .inset_xy(px(0.0), px(0.0))
                .size(px(1.0), px(1.0)),
            line_vis,
        );
        ctx.set_local_layer(end_line, LocalLayer::Overlay);
        ctx.set_pointer_transparent(end_line);
        ctx.set_a11y_hidden(end_line, true);
        ctx.window.set_motion_rect(end_line, [0.0; 4]);
        ctx.window
            .set_motion_scalar(end_line, PropertyKind::Opacity, 0.0);

        let pill_bg = blend_over(p.glass_floating, p.window_backdrop);
        let pill = ctx.mount_box(
            plot_host,
            ls().row()
                .absolute()
                .inset_xy(px(0.0), px(RULER_PILL_TOP_PX))
                .size(px(RULER_PILL_WIDTH_PX), px(RULER_PILL_HEIGHT_PX))
                .padding(LogicalEdges::xy(px(6.0), px(0.0)))
                .align_center()
                .justify_center()
                .overflow_hidden(),
            bg_vis(pill_bg, ctx.theme.radius.base),
        );
        ctx.set_local_layer(pill, LocalLayer::Hud);
        ctx.set_pointer_transparent(pill);
        ctx.set_a11y_hidden(pill, true);
        ctx.window
            .set_motion_scalar(pill, PropertyKind::Opacity, 0.0);
        ctx.window
            .set_motion_scalar(pill, PropertyKind::TranslateX, 0.0);

        let pill_text = RetainedText::new(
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
        .mount(ctx, pill, "");

        Self {
            plot_host,
            band,
            start_line,
            end_line,
            pill,
            pill_text,
            up_color: p.market_up,
            down_color: p.market_down,
            last_positive: None,
            anchor: None,
            active: false,
            last_pill_x: f32::NAN,
        }
    }

    pub const fn is_active(&self) -> bool {
        self.active
    }

    pub const fn anchor(&self) -> Option<(f32, f64)> {
        self.anchor
    }

    fn apply_tone(&mut self, window: &mut Window, positive: bool) {
        if self.last_positive == Some(positive) {
            return;
        }
        self.last_positive = Some(positive);
        let base = if positive {
            self.up_color
        } else {
            self.down_color
        };
        let band_col = base.with_opacity(0.14);
        let line_col = base.with_opacity(0.75);
        window.animate_color(
            Some(self.band),
            PropertyKind::Fill,
            band_col,
            band_col,
            0.0,
            Easing::Linear,
            RepeatMode::Once,
            0.0,
        );
        window.animate_color(
            Some(self.start_line),
            PropertyKind::Fill,
            line_col,
            line_col,
            0.0,
            Easing::Linear,
            RepeatMode::Once,
            0.0,
        );
        window.animate_color(
            Some(self.end_line),
            PropertyKind::Fill,
            line_col,
            line_col,
            0.0,
            Easing::Linear,
            RepeatMode::Once,
            0.0,
        );
        let _ = self.pill_text.set_color(window, base);
    }

    pub fn begin(&mut self, window: &mut Window, anchor_x_px: f32, anchor_val: f64) {
        if !window.is_alive(self.plot_host) || !(anchor_x_px.is_finite() && anchor_val.is_finite())
        {
            return;
        }
        let host = window.node_screen_rect(self.plot_host);
        let host_w = host.size.width.0.max(0.0);
        let host_h = host.size.height.0.max(0.0);
        let x0 = clamp_f32(anchor_x_px, 0.0, host_w);
        self.anchor = Some((x0, anchor_val));
        self.active = true;
        window.set_motion_rect(
            self.start_line,
            [host.origin.x.0 + x0, host.origin.y.0, 1.0, host_h],
        );
        window.set_motion_scalar(self.start_line, PropertyKind::Opacity, 1.0);
        window.set_motion_rect(self.band, [0.0; 4]);
        window.set_motion_scalar(self.band, PropertyKind::Opacity, 0.0);
        window.set_motion_rect(self.end_line, [0.0; 4]);
        window.set_motion_scalar(self.end_line, PropertyKind::Opacity, 0.0);
        window.set_motion_scalar(self.pill, PropertyKind::Opacity, 0.0);
    }

    pub fn update(&mut self, window: &mut Window, cur_x_px: f32, cur_val: f64, label: &str) {
        let Some((anchor_x, anchor_val)) = self.anchor else {
            return;
        };
        if !window.is_alive(self.plot_host) || !(cur_x_px.is_finite() && cur_val.is_finite()) {
            return;
        }
        let host = window.node_screen_rect(self.plot_host);
        let host_w = host.size.width.0.max(0.0);
        let host_h = host.size.height.0.max(0.0);
        let x0 = clamp_f32(anchor_x, 0.0, host_w);
        let x1 = clamp_f32(cur_x_px, 0.0, host_w);
        let left = x0.min(x1);
        let right = x0.max(x1);
        let span = (right - left).max(1.0);

        self.apply_tone(window, cur_val >= anchor_val);
        window.set_motion_rect(
            self.band,
            [host.origin.x.0 + left, host.origin.y.0, span, host_h],
        );
        window.set_motion_scalar(self.band, PropertyKind::Opacity, 1.0);
        window.set_motion_rect(
            self.start_line,
            [host.origin.x.0 + x0, host.origin.y.0, 1.0, host_h],
        );
        window.set_motion_scalar(self.start_line, PropertyKind::Opacity, 1.0);
        window.set_motion_rect(
            self.end_line,
            [host.origin.x.0 + x1, host.origin.y.0, 1.0, host_h],
        );
        window.set_motion_scalar(self.end_line, PropertyKind::Opacity, 1.0);

        let max_pill_x = (host_w - RULER_PILL_WIDTH_PX - 4.0).max(4.0);
        let pill_x = clamp_f32(
            (left + right) * 0.5 - RULER_PILL_WIDTH_PX * 0.5,
            4.0,
            max_pill_x,
        );
        if (self.last_pill_x - pill_x).abs() > 0.05 {
            self.last_pill_x = pill_x;
            window.set_motion_scalar(self.pill, PropertyKind::TranslateX, pill_x);
        }
        window.set_motion_scalar(self.pill, PropertyKind::Opacity, 1.0);
        let _ = self.pill_text.set_text(window, label);
    }

    pub fn clear(&mut self, window: &mut Window) {
        self.anchor = None;
        self.active = false;
        if !window.is_alive(self.plot_host) {
            return;
        }
        window.set_motion_rect(self.band, [0.0; 4]);
        window.set_motion_scalar(self.band, PropertyKind::Opacity, 0.0);
        window.set_motion_rect(self.start_line, [0.0; 4]);
        window.set_motion_scalar(self.start_line, PropertyKind::Opacity, 0.0);
        window.set_motion_rect(self.end_line, [0.0; 4]);
        window.set_motion_scalar(self.end_line, PropertyKind::Opacity, 0.0);
        window.set_motion_scalar(self.pill, PropertyKind::Opacity, 0.0);
    }

    pub fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        if !window.is_alive(self.plot_host) {
            return;
        }
        let p = theme.palette;
        self.up_color = p.market_up;
        self.down_color = p.market_down;
        let pill_bg = blend_over(p.glass_floating, p.window_backdrop);
        let _ = window.set_visual_style(self.pill, bg_vis(pill_bg, theme.radius.base));
        let pos = self.last_positive.unwrap_or(true);
        self.last_positive = None;
        self.apply_tone(window, pos);
        let text_col = if pos { self.up_color } else { self.down_color };
        self.pill_text.sync_theme(window, theme, text_col);
    }
}

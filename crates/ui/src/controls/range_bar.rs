use crate::{
    app::Window,
    canvas::{BarInstance, CanvasContent, DiscInstance},
    color::Color,
    context::UiContext,
    internal::layout_helpers::ls,
    math::{LogicalPoint, LogicalPx, clamp_f32, px},
    theme::Theme,
    tree::NodeId,
};

#[derive(Clone, Copy, Debug, PartialEq)]
struct RangeBarState {
    width: f32,
    height: f32,
    track_h: f32,
    marker_r: f32,
    start: f32,
    end: f32,
    marker: Option<f32>,
    track_color: Color,
    fill_color: Color,
    marker_color: Color,
}

impl RangeBarState {
    fn approx_eq(&self, other: &Self) -> bool {
        (self.width - other.width).abs() <= 0.1
            && (self.height - other.height).abs() <= 0.1
            && (self.track_h - other.track_h).abs() <= 0.05
            && (self.marker_r - other.marker_r).abs() <= 0.05
            && (self.start - other.start).abs() <= 1e-3
            && (self.end - other.end).abs() <= 1e-3
            && match (self.marker, other.marker) {
                (Some(a), Some(b)) => (a - b).abs() <= 1e-3,
                (None, None) => true,
                _ => false,
            }
            && self.track_color == other.track_color
            && self.fill_color == other.fill_color
            && self.marker_color == other.marker_color
    }

    fn build_canvas(&self) -> CanvasContent {
        let mut content = CanvasContent::new();
        self.build_canvas_into(&mut content);
        content
    }

    fn build_canvas_into(&self, out: &mut CanvasContent) {
        let mut reused_bars: Option<Vec<BarInstance>> = None;
        let mut reused_discs: Option<Vec<DiscInstance>> = None;
        for layer in out.layers.drain(..) {
            match layer {
                crate::canvas::CanvasLayer::Bars(mut b) if reused_bars.is_none() => {
                    b.clear();
                    reused_bars = Some(b);
                }
                crate::canvas::CanvasLayer::Discs(mut d) if reused_discs.is_none() => {
                    d.clear();
                    reused_discs = Some(d);
                }
                _ => {}
            }
        }
        out.version = out.version.wrapping_add(1).max(1);
        if !(self.width.is_finite()
            && self.height.is_finite()
            && self.width > 2.0
            && self.height > 1.0)
        {
            return;
        }
        let pad_x = if self.marker.is_some() {
            self.marker_r.min(self.width * 0.25)
        } else {
            0.0
        };
        let usable_w = (self.width - pad_x * 2.0).max(1.0);
        let cy = self.height * 0.5;
        let half_t = clamp_f32(self.track_h * 0.5, 0.5, (self.height * 0.5).max(0.5));
        let y0 = cy - half_t;
        let y1 = cy + half_t;

        let mut bars = reused_bars.unwrap_or_else(|| Vec::with_capacity(2));
        bars.push(BarInstance::volume_bar(
            pad_x + usable_w * 0.5,
            usable_w,
            y0,
            y1,
            self.track_color,
        ));
        let lo = clamp_f32(self.start.min(self.end), 0.0, 1.0);
        let hi = clamp_f32(self.start.max(self.end), lo, 1.0);
        let span = hi - lo;
        if span > 0.002 {
            let fw = (usable_w * span).max(1.0);
            let fx = pad_x + usable_w * lo + fw * 0.5;
            bars.push(BarInstance::volume_bar(fx, fw, y0, y1, self.fill_color));
        }
        out.layers.push(crate::canvas::CanvasLayer::Bars(bars));

        if let Some(m) = self.marker {
            let mf = clamp_f32(m, 0.0, 1.0);
            let mx = pad_x + usable_w * mf;
            let mut discs = reused_discs.unwrap_or_else(|| Vec::with_capacity(1));
            discs.push(DiscInstance::new(
                LogicalPoint::new(px(mx), px(cy)),
                self.marker_r,
                self.marker_color,
            ));
            out.layers.push(crate::canvas::CanvasLayer::Discs(discs));
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct RangeBarHandle {
    node: NodeId,
    state: RangeBarState,
}

impl RangeBarHandle {
    pub const fn node(&self) -> NodeId {
        self.node
    }

    pub fn set_value(
        &mut self,
        window: &mut Window,
        value: f32,
        fill_color: Color,
        marker_color: Color,
    ) -> bool {
        let v = clamp_f32(value, 0.0, 1.0);
        self.set_span(
            window,
            0.0,
            v,
            self.state.marker.map(|_| v),
            fill_color,
            marker_color,
        )
    }

    pub fn set_span(
        &mut self,
        window: &mut Window,
        start: f32,
        end: f32,
        marker: Option<f32>,
        fill_color: Color,
        marker_color: Color,
    ) -> bool {
        if !window.is_alive(self.node) {
            return false;
        }
        let next = RangeBarState {
            start: clamp_f32(start, 0.0, 1.0),
            end: clamp_f32(end, 0.0, 1.0),
            marker: marker.map(|m| clamp_f32(m, 0.0, 1.0)),
            fill_color,
            marker_color,
            ..self.state
        };
        if self.state.approx_eq(&next) {
            return false;
        }
        self.state = next;
        window.update_canvas_in_place(self.node, |out| next.build_canvas_into(out));
        true
    }

    pub fn set_size(&mut self, window: &mut Window, width: LogicalPx, height: LogicalPx) -> bool {
        if !window.is_alive(self.node) {
            return false;
        }
        let w = if width.0.is_finite() && width.0 > 0.0 {
            width.0
        } else {
            0.0
        };
        let h = if height.0.is_finite() && height.0 > 0.0 {
            height.0
        } else {
            0.0
        };
        if (self.state.width - w).abs() <= 0.1 && (self.state.height - h).abs() <= 0.1 {
            return false;
        }
        self.state.width = w;
        self.state.height = h;
        let _ = window.set_layout_style(self.node, ls().size(px(w), px(h)).flex_shrink(0.0));
        let st = self.state;
        window.update_canvas_in_place(self.node, |out| st.build_canvas_into(out));
        true
    }

    pub fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        if !window.is_alive(self.node) {
            return;
        }
        let next_track = theme.palette.control_hover;
        if self.state.track_color == next_track {
            return;
        }
        self.state.track_color = next_track;
        let st = self.state;
        window.update_canvas_in_place(self.node, |out| st.build_canvas_into(out));
    }
}

widget_struct! {
    #[derive(Clone, Copy, Debug)]
    pub struct RangeBar {
        width: LogicalPx = px(56.0),
        height: LogicalPx = px(12.0),
        track_height: LogicalPx = px(3.0),
        marker_radius: f32 = 2.5,
        start: f32 = 0.0,
        end: f32 = 0.0,
        show_marker: bool = true,
        track_color: Option<Color> = None,
        fill_color: Option<Color> = None,
        marker_color: Option<Color> = None,
    }
    const new(value: f32 => value: f32 = value)
    setters {
        const width: LogicalPx;
        const height: LogicalPx;
        const track_height: LogicalPx;
        const marker_radius: f32;
        const start: f32;
        const end: f32;
        const show_marker: bool;
        const_some track_color: Color;
        const_some fill_color: Color;
        const_some marker_color: Color;
    }
}

impl RangeBar {
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> RangeBarHandle {
        let p = ctx.theme.palette;
        let v = clamp_f32(self.value, 0.0, 1.0);
        let (start, end) = if self.start == 0.0 && self.end == 0.0 {
            (0.0, v)
        } else {
            (
                clamp_f32(self.start, 0.0, 1.0),
                clamp_f32(self.end, 0.0, 1.0),
            )
        };
        let state = RangeBarState {
            width: if self.width.0.is_finite() {
                self.width.0.max(0.0)
            } else {
                0.0
            },
            height: if self.height.0.is_finite() {
                self.height.0.max(0.0)
            } else {
                0.0
            },
            track_h: clamp_f32(self.track_height.0, 1.0, 12.0),
            marker_r: clamp_f32(self.marker_radius, 1.0, 6.0),
            start,
            end,
            marker: self.show_marker.then_some(v),
            track_color: self.track_color.unwrap_or(p.control_hover),
            fill_color: self.fill_color.unwrap_or(p.accent),
            marker_color: self.marker_color.unwrap_or(p.text_primary),
        };
        let node = ctx.mount_canvas_internal(
            parent,
            state.build_canvas(),
            ls().size(px(state.width), px(state.height))
                .flex_shrink(0.0),
        );
        ctx.set_pointer_transparent(node);
        ctx.set_a11y_hidden(node, true);
        RangeBarHandle { node, state }
    }
}

use ui::{
    controls::plot::scale::PlotRect,
    math::{clamp_f32, clamp_f64},
};

use crate::config::SubPanelDock;

pub const BREAKPOINT_NARROW_MAX: f32 = 520.0;
pub const BREAKPOINT_MEDIUM_MAX: f32 = 840.0;
pub const DETAIL_DOCK_RIGHT_MIN_W_PX: f32 = 620.0;
pub const DETAIL_DOCK_BOTTOM_MIN_H_PX: f32 = 380.0;
pub const DETAIL_SPLITTER_FLOW_PX: f32 = 1.0;
pub const DETAIL_SPLITTER_HIT_PX: f32 = 6.0;
pub const DETAIL_RIGHT_RATIO: f32 = 0.45;
pub const DETAIL_RIGHT_MIN_W_PX: f32 = 280.0;
pub const DETAIL_RIGHT_MAX_W_PX: f32 = 480.0;
pub const DETAIL_RIGHT_DRAG_MAX_W_PX: f32 = 720.0;
pub const DETAIL_RIGHT_OUTCOMES_MIN_W_PX: f32 = 280.0;
pub const DETAIL_BOTTOM_RATIO: f32 = 0.48;
pub const DETAIL_BOTTOM_MIN_H_PX: f32 = 200.0;
pub const DETAIL_BOTTOM_MAX_H_PX: f32 = 320.0;
pub const DETAIL_BOTTOM_DRAG_MAX_H_PX: f32 = 560.0;
pub const DETAIL_BOTTOM_OUTCOMES_MIN_H_PX: f32 = 140.0;
pub const MIN_VISIBLE_SPAN_MS: f64 = 60_000.0;
pub const WHEEL_ZOOM_SENSITIVITY: f64 = 0.0018;
pub const XAXIS_STRETCH_SENSITIVITY: f64 = 0.006;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum BreakpointTier {
    Narrow,
    Medium,
    #[default]
    Wide,
}

impl BreakpointTier {
    pub fn from_width(width_px: f32) -> Self {
        if !(width_px.is_finite() && width_px >= BREAKPOINT_NARROW_MAX) {
            Self::Narrow
        } else if width_px < BREAKPOINT_MEDIUM_MAX {
            Self::Medium
        } else {
            Self::Wide
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DetailInlineDock {
    Right,
    Bottom,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DetailInlinePrefs {
    pub dock_pref: Option<DetailInlineDock>,
    pub right_width_px: Option<f32>,
    pub bottom_height_px: Option<f32>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum DetailHostMode {
    #[default]
    Hidden,
    DockRight,
    DockBottom,
    Modal,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DetailHostLayout {
    pub mode: DetailHostMode,
    pub inline_extent_px: f32,
}

#[inline]
fn finite_pos(v: f32) -> f32 {
    if v.is_finite() && v > 0.0 { v } else { 0.0 }
}

pub fn can_toggle_detail_inline_dock(sub_w: f32, sub_h: f32) -> bool {
    sub_w.is_finite()
        && sub_w >= DETAIL_DOCK_RIGHT_MIN_W_PX
        && sub_h.is_finite()
        && sub_h >= DETAIL_DOCK_BOTTOM_MIN_H_PX
}

pub fn clamp_detail_right_width(desired_px: f32, sub_w: f32) -> f32 {
    let w = finite_pos(sub_w);
    let avail = (w - DETAIL_SPLITTER_FLOW_PX).max(0.0);
    let lo = DETAIL_RIGHT_MIN_W_PX.min(avail);
    let hi = DETAIL_RIGHT_DRAG_MAX_W_PX
        .min((avail - DETAIL_RIGHT_OUTCOMES_MIN_W_PX).max(0.0))
        .max(lo);
    let d = if desired_px.is_finite() {
        desired_px
    } else if desired_px.is_sign_positive() && desired_px.is_infinite() {
        hi
    } else {
        lo
    };
    clamp_f32(d, lo, hi)
}

pub fn clamp_detail_bottom_height(desired_px: f32, sub_h: f32) -> f32 {
    let h = finite_pos(sub_h);
    let avail = (h - DETAIL_SPLITTER_FLOW_PX).max(0.0);
    let lo = DETAIL_BOTTOM_MIN_H_PX.min(avail);
    let hi = DETAIL_BOTTOM_DRAG_MAX_H_PX
        .min((avail - DETAIL_BOTTOM_OUTCOMES_MIN_H_PX).max(0.0))
        .max(lo);
    let d = if desired_px.is_finite() {
        desired_px
    } else if desired_px.is_sign_positive() && desired_px.is_infinite() {
        hi
    } else {
        lo
    };
    clamp_f32(d, lo, hi)
}

fn detail_right_layout(w: f32, right_width_px: Option<f32>) -> DetailHostLayout {
    let inline_extent_px = match right_width_px {
        Some(desired) => clamp_detail_right_width(desired, w),
        None => clamp_f32(
            w * DETAIL_RIGHT_RATIO,
            DETAIL_RIGHT_MIN_W_PX,
            DETAIL_RIGHT_MAX_W_PX,
        ),
    };
    DetailHostLayout {
        mode: DetailHostMode::DockRight,
        inline_extent_px,
    }
}

fn detail_bottom_layout(h: f32, bottom_height_px: Option<f32>) -> DetailHostLayout {
    let inline_extent_px = match bottom_height_px {
        Some(desired) => clamp_detail_bottom_height(desired, h),
        None => clamp_f32(
            h * DETAIL_BOTTOM_RATIO,
            DETAIL_BOTTOM_MIN_H_PX,
            DETAIL_BOTTOM_MAX_H_PX,
        ),
    };
    DetailHostLayout {
        mode: DetailHostMode::DockBottom,
        inline_extent_px,
    }
}

pub fn resolve_detail_inline_tier(
    sub_w: f32,
    sub_h: f32,
    prefs: DetailInlinePrefs,
) -> DetailHostLayout {
    let w = finite_pos(sub_w);
    let h = finite_pos(sub_h);
    let fits_right = w >= DETAIL_DOCK_RIGHT_MIN_W_PX;
    let fits_bottom = h >= DETAIL_DOCK_BOTTOM_MIN_H_PX;
    match prefs.dock_pref {
        Some(DetailInlineDock::Bottom) => {
            if fits_bottom {
                detail_bottom_layout(h, prefs.bottom_height_px)
            } else if fits_right {
                detail_right_layout(w, prefs.right_width_px)
            } else {
                DetailHostLayout {
                    mode: DetailHostMode::Hidden,
                    inline_extent_px: 0.0,
                }
            }
        }
        None | Some(DetailInlineDock::Right) => {
            if fits_right {
                detail_right_layout(w, prefs.right_width_px)
            } else if fits_bottom {
                detail_bottom_layout(h, prefs.bottom_height_px)
            } else {
                DetailHostLayout {
                    mode: DetailHostMode::Hidden,
                    inline_extent_px: 0.0,
                }
            }
        }
    }
}

pub fn resolve_detail_host_mode(
    outcomes_visible: bool,
    has_detail_market: bool,
    modal_requested: bool,
    sub_w: f32,
    sub_h: f32,
    prefs: DetailInlinePrefs,
) -> DetailHostLayout {
    if !outcomes_visible || !has_detail_market {
        return DetailHostLayout {
            mode: DetailHostMode::Hidden,
            inline_extent_px: 0.0,
        };
    }
    let inline = resolve_detail_inline_tier(sub_w, sub_h, prefs);
    if inline.mode != DetailHostMode::Hidden {
        inline
    } else if modal_requested {
        DetailHostLayout {
            mode: DetailHostMode::Modal,
            inline_extent_px: 0.0,
        }
    } else {
        DetailHostLayout {
            mode: DetailHostMode::Hidden,
            inline_extent_px: 0.0,
        }
    }
}

pub const fn effective_subpanel_dock(
    tier: BreakpointTier,
    configured: SubPanelDock,
) -> SubPanelDock {
    match tier {
        BreakpointTier::Wide => configured,
        BreakpointTier::Medium | BreakpointTier::Narrow => SubPanelDock::Bottom,
    }
}

pub fn compute_safe_plot_rect(
    container_w: f32,
    container_h: f32,
    pad_left: f32,
    pad_top: f32,
    pad_right: f32,
    pad_bottom: f32,
) -> PlotRect {
    let cw = if container_w.is_finite() && container_w > 0.0 {
        container_w
    } else {
        0.0
    };
    let ch = if container_h.is_finite() && container_h > 0.0 {
        container_h
    } else {
        0.0
    };
    let pl = clamp_f32(pad_left, 0.0, cw);
    let pr = clamp_f32(pad_right, 0.0, (cw - pl).max(0.0));
    let w = (cw - pl - pr).max(0.0);

    let pt = clamp_f32(pad_top, 0.0, ch);
    let pb = clamp_f32(pad_bottom, 0.0, (ch - pt).max(0.0));
    let h = (ch - pt - pb).max(0.0);

    PlotRect::new(pl, pt, w, h)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChartViewport {
    pub data_min_ms: i64,
    pub data_max_ms: i64,
    pub x_min_ms: f64,
    pub x_max_ms: f64,
    pub is_following_latest: bool,
    pub has_data: bool,
}

impl Default for ChartViewport {
    fn default() -> Self {
        Self {
            data_min_ms: 0,
            data_max_ms: 0,
            x_min_ms: 0.0,
            x_max_ms: 0.0,
            is_following_latest: true,
            has_data: false,
        }
    }
}

impl ChartViewport {
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn set_data_bounds(&mut self, min_ms: i64, max_ms: i64) {
        let (lo, hi) = if min_ms <= max_ms {
            (min_ms, max_ms)
        } else {
            (max_ms, min_ms)
        };
        let lo_f = lo as f64;
        let hi_f = hi as f64;
        let full_span = (hi_f - lo_f).max(0.0);

        if !self.has_data {
            self.data_min_ms = lo;
            self.data_max_ms = hi;
            self.x_min_ms = lo_f;
            self.x_max_ms = hi_f;
            self.is_following_latest = true;
            self.has_data = true;
            return;
        }

        let prev_full = (self.data_max_ms as f64 - self.data_min_ms as f64).max(0.0);
        let prev_span = (self.x_max_ms - self.x_min_ms).max(0.0);
        let was_full = prev_full <= 1.0 || prev_span >= prev_full - 1.0;

        self.data_min_ms = lo;
        self.data_max_ms = hi;

        if self.is_following_latest {
            if was_full || full_span <= 1.0 {
                self.x_min_ms = lo_f;
                self.x_max_ms = hi_f;
            } else {
                let min_span = self.effective_min_span(full_span);
                let keep_span = clamp_f64(prev_span, min_span, full_span);
                self.x_max_ms = hi_f;
                self.x_min_ms = clamp_f64(hi_f - keep_span, lo_f, hi_f);
            }
        } else {
            let min_span = self.effective_min_span(full_span);
            let keep_span = clamp_f64(prev_span, min_span, full_span);
            let max_start = lo_f + (full_span - keep_span).max(0.0);
            let start = clamp_f64(self.x_min_ms, lo_f, max_start.max(lo_f));
            self.x_min_ms = start;
            self.x_max_ms = clamp_f64(start + keep_span, start, hi_f);
            self.update_following_flag();
        }
    }

    pub fn reset(&mut self) {
        self.x_min_ms = self.data_min_ms as f64;
        self.x_max_ms = self.data_max_ms as f64;
        self.is_following_latest = true;
    }

    pub fn back_to_latest(&mut self) -> bool {
        if !self.has_data {
            return false;
        }
        let lo_f = self.data_min_ms as f64;
        let hi_f = self.data_max_ms as f64;
        let full_span = (hi_f - lo_f).max(0.0);
        let cur_span = clamp_f64(
            self.x_max_ms - self.x_min_ms,
            self.effective_min_span(full_span),
            full_span,
        );
        let next_max = hi_f;
        let next_min = clamp_f64(hi_f - cur_span, lo_f, hi_f);
        let changed = (next_min - self.x_min_ms).abs() > 1e-3
            || (next_max - self.x_max_ms).abs() > 1e-3
            || !self.is_following_latest;
        self.x_min_ms = next_min;
        self.x_max_ms = next_max;
        self.is_following_latest = true;
        changed
    }

    pub fn zoom_wheel(&mut self, anchor_norm: f64, wheel_delta_y: f64) -> bool {
        if !self.has_data || !(wheel_delta_y.is_finite() && wheel_delta_y.abs() > 1e-6) {
            return false;
        }
        let lo_f = self.data_min_ms as f64;
        let hi_f = self.data_max_ms as f64;
        let full_span = (hi_f - lo_f).max(0.0);
        if full_span <= 1.0 {
            return false;
        }
        let min_span = self.effective_min_span(full_span);
        let cur_span = clamp_f64(self.x_max_ms - self.x_min_ms, min_span, full_span);
        let scale = (wheel_delta_y * WHEEL_ZOOM_SENSITIVITY).exp();
        if !scale.is_finite() {
            return false;
        }
        let next_span = clamp_f64(cur_span * scale, min_span, full_span);
        if (next_span - cur_span).abs() <= 1e-3 {
            return false;
        }

        let norm = clamp_f64(anchor_norm, 0.0, 1.0);
        let anchor_ts = self.x_min_ms + norm * cur_span;
        let max_start = lo_f + (full_span - next_span).max(0.0);
        let next_min = clamp_f64(anchor_ts - norm * next_span, lo_f, max_start.max(lo_f));
        let next_max = clamp_f64(next_min + next_span, next_min, hi_f);

        let changed =
            (next_min - self.x_min_ms).abs() > 1e-3 || (next_max - self.x_max_ms).abs() > 1e-3;
        if changed {
            self.x_min_ms = next_min;
            self.x_max_ms = next_max;
            self.update_following_flag();
        }
        changed
    }

    pub fn drag_pan(&mut self, dx_px: f64, plot_w: f32) -> bool {
        if !self.has_data
            || !(plot_w.is_finite() && plot_w > 1.0)
            || !(dx_px.is_finite() && dx_px.abs() > 1e-6)
        {
            return false;
        }
        let lo_f = self.data_min_ms as f64;
        let hi_f = self.data_max_ms as f64;
        let full_span = (hi_f - lo_f).max(0.0);
        let span = clamp_f64(self.x_max_ms - self.x_min_ms, 0.0, full_span);
        if span >= full_span - 1.0 {
            return false;
        }
        let delta_ms = -(dx_px / f64::from(plot_w)) * span;
        let max_start = lo_f + (full_span - span).max(0.0);
        let next_min = clamp_f64(self.x_min_ms + delta_ms, lo_f, max_start.max(lo_f));
        let next_max = clamp_f64(next_min + span, next_min, hi_f);
        let changed =
            (next_min - self.x_min_ms).abs() > 1e-3 || (next_max - self.x_max_ms).abs() > 1e-3;
        if changed {
            self.x_min_ms = next_min;
            self.x_max_ms = next_max;
            self.update_following_flag();
        }
        changed
    }

    pub fn stretch_x_axis(
        &mut self,
        initial_min_ms: f64,
        initial_max_ms: f64,
        drag_dx_px: f64,
        anchor_norm: f64,
    ) -> bool {
        if !self.has_data
            || !initial_min_ms.is_finite()
            || !initial_max_ms.is_finite()
            || !drag_dx_px.is_finite()
        {
            return false;
        }
        let lo_f = self.data_min_ms as f64;
        let hi_f = self.data_max_ms as f64;
        let full_span = (hi_f - lo_f).max(0.0);
        if full_span <= 1.0 {
            return false;
        }
        let min_span = self.effective_min_span(full_span);
        let init_span = clamp_f64(initial_max_ms - initial_min_ms, min_span, full_span);
        let scale = (drag_dx_px * XAXIS_STRETCH_SENSITIVITY).exp();
        if !scale.is_finite() {
            return false;
        }
        let next_span = clamp_f64(init_span * scale, min_span, full_span);
        let norm = clamp_f64(anchor_norm, 0.0, 1.0);
        let anchor_ts = initial_min_ms + norm * init_span;
        let max_start = lo_f + (full_span - next_span).max(0.0);
        let next_min = clamp_f64(anchor_ts - norm * next_span, lo_f, max_start.max(lo_f));
        let next_max = clamp_f64(next_min + next_span, next_min, hi_f);
        let changed =
            (next_min - self.x_min_ms).abs() > 1e-3 || (next_max - self.x_max_ms).abs() > 1e-3;
        if changed {
            self.x_min_ms = next_min;
            self.x_max_ms = next_max;
            self.update_following_flag();
        }
        changed
    }

    pub fn ts_to_x(&self, ts_ms: i64, plot: PlotRect) -> f32 {
        if !(plot.width.is_finite() && plot.width > 0.0) {
            return plot.x;
        }
        let span = self.x_max_ms - self.x_min_ms;
        if !(span.is_finite() && span > 1e-6) {
            return plot.x + plot.width * 0.5;
        }
        let t = ((ts_ms as f64) - self.x_min_ms) / span;
        plot.x + (t as f32) * plot.width
    }

    pub fn x_to_ts(&self, x: f32, plot: PlotRect) -> Option<f64> {
        if !self.has_data || !(plot.width.is_finite() && plot.width > 0.0) || !x.is_finite() {
            return None;
        }
        let span = self.x_max_ms - self.x_min_ms;
        if !(span.is_finite() && span > 1e-6) {
            return Some(self.x_min_ms);
        }
        let norm = f64::from((x - plot.x) / plot.width);
        Some(self.x_min_ms + norm * span)
    }

    pub fn span_ms(&self) -> f64 {
        (self.x_max_ms - self.x_min_ms).max(0.0)
    }

    pub fn is_zoomed(&self) -> bool {
        if !self.has_data {
            return false;
        }
        let full_span = (self.data_max_ms as f64 - self.data_min_ms as f64).max(0.0);
        full_span > 1.0 && self.span_ms() < full_span - 1.0
    }

    fn effective_min_span(&self, full_span: f64) -> f64 {
        MIN_VISIBLE_SPAN_MS.min(full_span.max(0.0))
    }

    fn update_following_flag(&mut self) {
        let full_span = (self.data_max_ms as f64 - self.data_min_ms as f64).max(0.0);
        let eps = (full_span * 0.002).max(1.0);
        self.is_following_latest = self.x_max_ms >= (self.data_max_ms as f64) - eps;
    }
}

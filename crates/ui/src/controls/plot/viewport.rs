use std::ops::Range;

use crate::{controls::plot::scale::PlotRect, math::clamp_f64};

const EPS_SPAN: f64 = 1e-12;
const EPS_CHANGE: f64 = 1e-9;

fn sanitize_pair(a: f64, b: f64) -> (f64, f64) {
    if !(a.is_finite() && b.is_finite()) {
        return (0.0, 1.0);
    }
    let (lo, hi) = (a.min(b), a.max(b));
    if hi - lo < EPS_SPAN {
        (lo, lo + 1.0)
    } else {
        (lo, hi)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlotViewport {
    pub x_min: f64,
    pub x_max: f64,
    pub full_min: f64,
    pub full_max: f64,
}

impl Default for PlotViewport {
    fn default() -> Self {
        Self::new(0.0, 1.0)
    }
}

impl PlotViewport {
    pub fn new(full_min: f64, full_max: f64) -> Self {
        let (lo, hi) = sanitize_pair(full_min, full_max);
        Self {
            x_min: lo,
            x_max: hi,
            full_min: lo,
            full_max: hi,
        }
    }

    pub fn from_bounds(x_min: f64, x_max: f64, full_min: f64, full_max: f64) -> Self {
        let (f_lo, f_hi) = sanitize_pair(full_min, full_max);
        let (v_lo, v_hi) = if x_min.is_finite() && x_max.is_finite() {
            let a = clamp_f64(x_min.min(x_max), f_lo, f_hi);
            let b = clamp_f64(x_min.max(x_max), f_lo, f_hi);
            if b - a < EPS_SPAN {
                (f_lo, f_hi)
            } else {
                (a, b)
            }
        } else {
            (f_lo, f_hi)
        };
        Self {
            x_min: v_lo,
            x_max: v_hi,
            full_min: f_lo,
            full_max: f_hi,
        }
    }

    pub fn span(&self) -> f64 {
        let d = self.x_max - self.x_min;
        if d.is_finite() && d > 0.0 { d } else { 0.0 }
    }

    pub fn full_span(&self) -> f64 {
        let d = self.full_max - self.full_min;
        if d.is_finite() && d > 0.0 { d } else { 0.0 }
    }

    pub fn zoom_at(&mut self, anchor_norm: f64, factor: f64, min_span: f64) -> bool {
        if !(anchor_norm.is_finite() && factor.is_finite() && factor > 0.0) {
            return false;
        }
        let full = self.full_span();
        let cur = self.span();
        if !(full.is_finite() && full > EPS_SPAN && cur.is_finite() && cur > EPS_SPAN) {
            return false;
        }
        let anchor = clamp_f64(anchor_norm, 0.0, 1.0);
        let safe_min = if min_span.is_finite() && min_span > 0.0 {
            min_span.min(full)
        } else {
            (full * 1e-6).max(EPS_SPAN)
        };
        let next_span = clamp_f64(cur * factor, safe_min, full);
        let pivot = self.x_min + anchor * cur;
        let mut next_min = pivot - anchor * next_span;
        let mut next_max = next_min + next_span;
        if next_min < self.full_min {
            next_min = self.full_min;
            next_max = (next_min + next_span).min(self.full_max);
        }
        if next_max > self.full_max {
            next_max = self.full_max;
            next_min = (next_max - next_span).max(self.full_min);
        }
        if (next_min - self.x_min).abs() <= EPS_CHANGE
            && (next_max - self.x_max).abs() <= EPS_CHANGE
        {
            return false;
        }
        self.x_min = next_min;
        self.x_max = next_max;
        true
    }

    pub fn pan_px(&mut self, dx_px: f32, plot_w: f32) -> bool {
        if !(dx_px.is_finite() && plot_w.is_finite() && plot_w > 0.0) {
            return false;
        }
        let cur = self.span();
        let full = self.full_span();
        if !(cur.is_finite() && cur > EPS_SPAN && full > cur + EPS_SPAN) {
            return false;
        }
        let delta_x = -(f64::from(dx_px) / f64::from(plot_w)) * cur;
        let max_min = (self.full_min + (full - cur).max(0.0)).max(self.full_min);
        let next_min = clamp_f64(self.x_min + delta_x, self.full_min, max_min);
        let next_max = (next_min + cur).min(self.full_max);
        if (next_min - self.x_min).abs() <= EPS_CHANGE
            && (next_max - self.x_max).abs() <= EPS_CHANGE
        {
            return false;
        }
        self.x_min = next_min;
        self.x_max = next_max;
        true
    }

    pub fn reset(&mut self) -> bool {
        if (self.x_min - self.full_min).abs() <= EPS_CHANGE
            && (self.x_max - self.full_max).abs() <= EPS_CHANGE
        {
            return false;
        }
        self.x_min = self.full_min;
        self.x_max = self.full_max;
        true
    }

    pub fn is_at_latest(&self) -> bool {
        let tol = (self.full_span() * 1e-4).max(EPS_CHANGE);
        self.x_max >= self.full_max - tol
    }

    pub fn x_to_px(&self, x: f64, rect: PlotRect) -> f32 {
        if !(x.is_finite() && rect.is_valid()) {
            return if rect.x.is_finite() { rect.x } else { 0.0 };
        }
        let span = self.span().max(EPS_SPAN);
        let t = clamp_f64((x - self.x_min) / span, -1e6, 1e6);
        rect.x + (t * f64::from(rect.width)) as f32
    }

    pub fn px_to_x(&self, px_x: f32, rect: PlotRect) -> f64 {
        if !(px_x.is_finite() && rect.is_valid()) {
            return self.x_min;
        }
        let t = f64::from(px_x - rect.x) / f64::from(rect.width);
        self.x_min + t * self.span()
    }

    pub fn visible_slice_range(&self, xs: &[f64]) -> Range<usize> {
        if xs.is_empty() || !(self.x_min.is_finite() && self.x_max.is_finite()) {
            return 0..0;
        }
        let first = xs.partition_point(|&x| x < self.x_min);
        let last = xs.partition_point(|&x| x <= self.x_max);
        if first == xs.len() || last == 0 {
            return 0..0;
        }
        let start = first.saturating_sub(1);
        let end = (last + 1).min(xs.len());
        start..end
    }
}

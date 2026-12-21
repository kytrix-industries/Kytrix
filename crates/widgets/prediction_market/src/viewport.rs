use ui::math::LogicalPoint;

use crate::math::YRange;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PlotRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl PlotRect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub const fn left(self) -> f32 {
        self.x
    }

    pub const fn right(self) -> f32 {
        self.x + self.w
    }

    pub const fn top(self) -> f32 {
        self.y
    }

    pub const fn bottom(self) -> f32 {
        self.y + self.h
    }

    pub fn contains(self, pt: LogicalPoint) -> bool {
        pt.x.0 >= self.x && pt.x.0 <= self.right() && pt.y.0 >= self.y && pt.y.0 <= self.bottom()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ChartViewport {
    pub data_x_min: i64,
    pub data_x_max: i64,
    pub view_x_min: i64,
    pub view_x_max: i64,
    pub user_panned: bool,
    pub user_y_range: Option<YRange>,
    pub hover_pos: Option<LogicalPoint>,
    pub hover_ts: Option<i64>,
    pub ruler_anchor: Option<(i64, f64)>,
    pub book_hover_price: Option<f64>,
    pub depth_hover_pos: Option<LogicalPoint>,
}

impl Default for ChartViewport {
    fn default() -> Self {
        Self {
            data_x_min: 0,
            data_x_max: 1,
            view_x_min: 0,
            view_x_max: 1,
            user_panned: false,
            user_y_range: None,
            hover_pos: None,
            hover_ts: None,
            ruler_anchor: None,
            book_hover_price: None,
            depth_hover_pos: None,
        }
    }
}

impl ChartViewport {
    pub fn set_data_bounds(&mut self, x_min: i64, x_max: i64) {
        let clamped_max = x_max.max(x_min + 1);
        self.data_x_min = x_min;
        self.data_x_max = clamped_max;
        if !self.user_panned {
            self.view_x_min = x_min;
            self.view_x_max = clamped_max;
        } else {
            let span = (self.view_x_max - self.view_x_min).max(1_000);
            if self.view_x_max < x_min {
                self.view_x_min = x_min;
                self.view_x_max = (x_min + span).min(clamped_max);
            }
            if self.view_x_min > clamped_max {
                self.view_x_max = clamped_max;
                self.view_x_min = (clamped_max - span).max(x_min);
            }
        }
    }

    pub fn zoom_x_at(&mut self, factor: f64, cursor_norm_x: f64) {
        let data_span = (self.data_x_max - self.data_x_min).max(1);
        let cur_span = (self.view_x_max - self.view_x_min).max(1) as f64;
        let min_span = (data_span as f64 * 0.01)
            .max(60_000.0)
            .min(data_span as f64);
        let next_span = (cur_span * factor).clamp(min_span, data_span as f64);
        let norm = cursor_norm_x.clamp(0.0, 1.0);
        let anchor_ts = self.view_x_min as f64 + norm * cur_span;
        let mut next_min = (anchor_ts - norm * next_span).round() as i64;
        let mut next_max = (next_min as f64 + next_span).round() as i64;

        if next_min < self.data_x_min {
            let shift = self.data_x_min - next_min;
            next_min += shift;
            next_max = (next_max + shift).min(self.data_x_max);
        }
        if next_max > self.data_x_max {
            let shift = next_max - self.data_x_max;
            next_max -= shift;
            next_min = (next_min - shift).max(self.data_x_min);
        }

        self.view_x_min = next_min;
        self.view_x_max = next_max.max(next_min + 1);
        self.user_panned = self.view_x_min > self.data_x_min || self.view_x_max < self.data_x_max;
    }

    pub fn pan_x_by_px(&mut self, delta_px: f32, plot_width: f32) {
        if plot_width <= 1.0 {
            return;
        }
        let span = (self.view_x_max - self.view_x_min).max(1);
        let dt = ((-f64::from(delta_px) / f64::from(plot_width)) * span as f64).round() as i64;
        let mut next_min = self.view_x_min.saturating_add(dt);
        let mut next_max = self.view_x_max.saturating_add(dt);
        if next_min < self.data_x_min {
            next_min = self.data_x_min;
            next_max = (next_min + span).min(self.data_x_max);
        }
        if next_max > self.data_x_max {
            next_max = self.data_x_max;
            next_min = (next_max - span).max(self.data_x_min);
        }
        self.view_x_min = next_min;
        self.view_x_max = next_max.max(next_min + 1);
        self.user_panned = self.view_x_min > self.data_x_min || self.view_x_max < self.data_x_max;
    }

    pub fn stretch_x_axis(&mut self, delta_px: f32, plot_width: f32) {
        if plot_width <= 1.0 {
            return;
        }
        let factor = (1.0 - f64::from(delta_px) / f64::from(plot_width) * 1.5).clamp(0.5, 2.0);
        self.zoom_x_at(factor, 1.0);
    }

    pub fn reset(&mut self) {
        self.view_x_min = self.data_x_min;
        self.view_x_max = self.data_x_max.max(self.data_x_min + 1);
        self.user_panned = false;
        self.user_y_range = None;
    }

    pub fn back_to_latest(&mut self) {
        let span = (self.view_x_max - self.view_x_min).max(1);
        self.view_x_max = self.data_x_max;
        self.view_x_min = (self.data_x_max - span).max(self.data_x_min);
        self.user_panned = self.view_x_min > self.data_x_min;
    }

    pub fn is_away_from_latest(&self) -> bool {
        let span = (self.data_x_max - self.data_x_min).max(1);
        let tol = (span / 200).max(1_000);
        self.user_panned && self.view_x_max + tol < self.data_x_max
    }

    pub fn x_to_ts(&self, x: f32, plot: PlotRect) -> i64 {
        let norm = f64::from(((x - plot.x) / plot.w.max(1.0)).clamp(0.0, 1.0));
        let span = (self.view_x_max - self.view_x_min).max(1) as f64;
        self.view_x_min + (norm * span).round() as i64
    }

    pub fn ts_to_x(&self, ts: i64, plot: PlotRect) -> f32 {
        let span = (self.view_x_max - self.view_x_min).max(1) as f64;
        let norm = (ts - self.view_x_min) as f64 / span;
        plot.x + (norm as f32) * plot.w
    }
}

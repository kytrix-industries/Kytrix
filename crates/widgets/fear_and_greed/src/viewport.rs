use crate::config::SentimentRangePreset;

pub const MIN_VISIBLE_POINTS: f64 = 7.0;
pub const WHEEL_ZOOM_SENSITIVITY: f64 = 0.0018;
pub const XAXIS_DRAG_SENSITIVITY: f64 = 0.006;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SentimentXProjection {
    pub plot_x: f32,
    pub plot_w: f32,
    pub start_idx: f64,
    pub end_idx: f64,
    pub total_len: usize,
}

impl SentimentXProjection {
    pub fn index_to_x(&self, idx: f64) -> f32 {
        if self.plot_w <= 0.0 || self.total_len == 0 {
            return self.plot_x;
        }
        let span = self.end_idx - self.start_idx;
        if span <= 1e-6 {
            return self.plot_x + self.plot_w * 0.5;
        }
        let t = ((idx - self.start_idx) / span) as f32;
        self.plot_x + t * self.plot_w
    }

    pub fn x_to_index_f64(&self, x: f32) -> Option<f64> {
        if self.plot_w <= 0.0 || self.total_len == 0 {
            return None;
        }
        let span = self.end_idx - self.start_idx;
        if span <= 1e-6 {
            return Some(self.start_idx);
        }
        let norm = f64::from((x - self.plot_x) / self.plot_w);
        Some(self.start_idx + norm * span)
    }

    pub fn x_to_nearest_index(&self, x: f32) -> Option<usize> {
        if self.total_len == 0 {
            return None;
        }
        let raw = self.x_to_index_f64(x)?;
        let max_idx = (self.total_len - 1) as f64;
        Some(ui::math::clamp_f64(raw, 0.0, max_idx).round() as usize)
    }

    pub fn visible_slice_bounds(&self) -> (usize, usize) {
        if self.total_len == 0 {
            return (0, 0);
        }
        let max_idx = self.total_len - 1;
        let start = (self.start_idx.floor().max(0.0) as usize).min(max_idx);
        let end_incl = (self.end_idx.ceil().max(0.0) as usize).min(max_idx);
        let end_excl = (end_incl + 1).max(start + 1).min(self.total_len);
        (start, end_excl)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SentimentViewport {
    pub start_idx: f64,
    pub end_idx: f64,
    pub is_following_latest: bool,
    pub total_len: usize,
    pub focused_idx: Option<usize>,
}

impl Default for SentimentViewport {
    fn default() -> Self {
        Self {
            start_idx: 0.0,
            end_idx: 0.0,
            is_following_latest: true,
            total_len: 0,
            focused_idx: None,
        }
    }
}

impl SentimentViewport {
    pub fn apply_range_preset(&mut self, preset: SentimentRangePreset, epoch_days: &[i32]) {
        let len = epoch_days.len();
        self.total_len = len;
        if len == 0 {
            self.start_idx = 0.0;
            self.end_idx = 0.0;
            self.is_following_latest = true;
            return;
        }
        let max_idx = (len - 1) as f64;
        self.end_idx = max_idx;
        self.start_idx = preset_start_index(preset, epoch_days) as f64;
        if self.end_idx - self.start_idx < MIN_VISIBLE_POINTS && len > 1 {
            self.start_idx = (self.end_idx - (MIN_VISIBLE_POINTS - 1.0)).max(0.0);
        }
        self.is_following_latest = true;
    }

    pub fn reconcile_after_snapshot(&mut self, epoch_days: &[i32], preset: SentimentRangePreset) {
        let prev_len = self.total_len;
        let new_len = epoch_days.len();
        self.total_len = new_len;
        if new_len == 0 {
            self.start_idx = 0.0;
            self.end_idx = 0.0;
            self.focused_idx = None;
            return;
        }
        if prev_len == 0 {
            self.apply_range_preset(preset, epoch_days);
            return;
        }
        let max_idx = (new_len - 1) as f64;
        if self.is_following_latest {
            if preset == SentimentRangePreset::All {
                self.start_idx = 0.0;
                self.end_idx = max_idx;
            } else {
                let prev_span = (self.end_idx - self.start_idx).max(self.min_span(new_len));
                self.end_idx = max_idx;
                self.start_idx = (max_idx - prev_span).max(0.0);
            }
        } else {
            let span = (self.end_idx - self.start_idx).max(self.min_span(new_len));
            self.end_idx = self.end_idx.min(max_idx);
            self.start_idx = ui::math::clamp_f64(self.end_idx - span, 0.0, self.end_idx);
        }
        if let Some(focused) = self.focused_idx
            && focused >= new_len
        {
            self.focused_idx = Some(new_len - 1);
        }
    }

    pub fn projection(&self, plot_x: f32, plot_w: f32) -> SentimentXProjection {
        SentimentXProjection {
            plot_x,
            plot_w,
            start_idx: self.start_idx,
            end_idx: self.end_idx,
            total_len: self.total_len,
        }
    }

    pub fn visible_slice_bounds(&self) -> (usize, usize) {
        if self.total_len == 0 {
            return (0, 0);
        }
        let max_idx = self.total_len - 1;
        let start = (self.start_idx.floor().max(0.0) as usize).min(max_idx);
        let end_incl = (self.end_idx.ceil().max(0.0) as usize).min(max_idx);
        let end_excl = (end_incl + 1).max(start + 1).min(self.total_len);
        (start, end_excl)
    }

    pub fn is_at_latest(&self) -> bool {
        if self.total_len <= 1 {
            return true;
        }
        let max_idx = (self.total_len - 1) as f64;
        self.is_following_latest || self.end_idx >= max_idx - 0.15
    }

    pub fn zoom_at(&mut self, anchor_norm: f64, wheel_delta_y: f64) -> bool {
        if self.total_len <= 2 || !wheel_delta_y.is_finite() || wheel_delta_y.abs() <= 1e-6 {
            return false;
        }
        let max_idx = (self.total_len - 1) as f64;
        let min_span = self.min_span(self.total_len).min(max_idx);
        let cur_span = ui::math::clamp_f64(self.end_idx - self.start_idx, min_span, max_idx);
        let scale = (-wheel_delta_y * WHEEL_ZOOM_SENSITIVITY).exp();
        let next_span = ui::math::clamp_f64(cur_span * scale, min_span, max_idx);
        if (next_span - cur_span).abs() <= 1e-5 {
            return false;
        }

        let norm = ui::math::clamp_f64(anchor_norm, 0.0, 1.0);
        let anchor_data = self.start_idx + norm * cur_span;
        let mut next_start = anchor_data - norm * next_span;
        let mut next_end = next_start + next_span;

        if next_start < 0.0 {
            next_start = 0.0;
            next_end = next_span.min(max_idx);
        }
        if next_end > max_idx {
            next_end = max_idx;
            next_start = (max_idx - next_span).max(0.0);
        }

        let changed =
            (next_start - self.start_idx).abs() > 1e-5 || (next_end - self.end_idx).abs() > 1e-5;
        if changed {
            self.start_idx = next_start;
            self.end_idx = next_end;
            self.is_following_latest = self.end_idx >= max_idx - 0.15;
        }
        changed
    }

    pub fn zoom_from_xaxis_drag(
        &mut self,
        initial_start: f64,
        initial_end: f64,
        drag_dx_px: f64,
        anchor_norm: f64,
    ) -> bool {
        if self.total_len <= 2 || !drag_dx_px.is_finite() {
            return false;
        }
        let max_idx = (self.total_len - 1) as f64;
        let min_span = self.min_span(self.total_len).min(max_idx);
        let init_span = ui::math::clamp_f64(initial_end - initial_start, min_span, max_idx);
        let scale = (-drag_dx_px * XAXIS_DRAG_SENSITIVITY).exp();
        let next_span = ui::math::clamp_f64(init_span * scale, min_span, max_idx);
        let norm = ui::math::clamp_f64(anchor_norm, 0.0, 1.0);
        let anchor_data = initial_start + norm * init_span;
        let mut next_start = anchor_data - norm * next_span;
        let mut next_end = next_start + next_span;
        if next_start < 0.0 {
            next_start = 0.0;
            next_end = next_span.min(max_idx);
        }
        if next_end > max_idx {
            next_end = max_idx;
            next_start = (max_idx - next_span).max(0.0);
        }
        let changed =
            (next_start - self.start_idx).abs() > 1e-5 || (next_end - self.end_idx).abs() > 1e-5;
        if changed {
            self.start_idx = next_start;
            self.end_idx = next_end;
            self.is_following_latest = self.end_idx >= max_idx - 0.15;
        }
        changed
    }

    pub fn pan_by_px(&mut self, dx_px: f64, plot_w: f32) -> bool {
        if self.total_len <= 1 || !(plot_w.is_finite() && plot_w > 1.0) || !dx_px.is_finite() {
            return false;
        }
        let max_idx = (self.total_len - 1) as f64;
        let span = ui::math::clamp_f64(self.end_idx - self.start_idx, 0.0, max_idx);
        if span >= max_idx - 1e-5 {
            return false;
        }
        let delta_idx = -(dx_px / f64::from(plot_w)) * span;
        let mut next_start = self.start_idx + delta_idx;
        let mut next_end = next_start + span;
        if next_start < 0.0 {
            next_start = 0.0;
            next_end = span;
        }
        if next_end > max_idx {
            next_end = max_idx;
            next_start = (max_idx - span).max(0.0);
        }
        let changed =
            (next_start - self.start_idx).abs() > 1e-5 || (next_end - self.end_idx).abs() > 1e-5;
        if changed {
            self.start_idx = next_start;
            self.end_idx = next_end;
            self.is_following_latest = self.end_idx >= max_idx - 0.15;
        }
        changed
    }

    pub fn jump_to_latest(&mut self, preset: SentimentRangePreset, epoch_days: &[i32]) {
        self.focused_idx = None;
        self.apply_range_preset(preset, epoch_days);
    }

    pub fn locate_history_index(
        &mut self,
        target_idx: usize,
        epoch_days: &[i32],
        current_preset: SentimentRangePreset,
    ) -> Option<SentimentRangePreset> {
        let len = epoch_days.len();
        if len == 0 {
            return None;
        }
        self.total_len = len;
        let clamped_target = target_idx.min(len - 1);
        self.focused_idx = Some(clamped_target);
        let max_idx = (len - 1) as f64;

        let target_f = clamped_target as f64;
        if target_f >= self.start_idx && target_f <= self.end_idx {
            return None;
        }

        let current_start = preset_start_index(current_preset, epoch_days);
        if clamped_target >= current_start {
            self.apply_range_preset(current_preset, epoch_days);
            return None;
        }

        let expanded = expand_preset_for_index(clamped_target, epoch_days, current_preset);
        if expanded != current_preset {
            self.apply_range_preset(expanded, epoch_days);
            return Some(expanded);
        }

        let span = (self.end_idx - self.start_idx).max(self.min_span(len));
        let half = span * 0.5;
        let mut next_start = (target_f - half).max(0.0);
        let mut next_end = next_start + span;
        if next_end > max_idx {
            next_end = max_idx;
            next_start = (max_idx - span).max(0.0);
        }
        self.start_idx = next_start;
        self.end_idx = next_end;
        self.is_following_latest = self.end_idx >= max_idx - 0.15;
        None
    }

    fn min_span(&self, total_len: usize) -> f64 {
        if total_len <= 1 {
            return 0.0;
        }
        (MIN_VISIBLE_POINTS - 1.0).min((total_len - 1) as f64)
    }
}

pub fn preset_start_index(preset: SentimentRangePreset, epoch_days: &[i32]) -> usize {
    let len = epoch_days.len();
    if len <= 1 {
        return 0;
    }
    let Some(days) = preset.days() else {
        return 0;
    };
    let latest_day = epoch_days[len - 1];
    let cutoff = latest_day - days as i32;
    let idx = epoch_days.partition_point(|&d| d < cutoff);
    idx.min(len.saturating_sub(2))
}

pub fn expand_preset_for_index(
    target_idx: usize,
    epoch_days: &[i32],
    current_preset: SentimentRangePreset,
) -> SentimentRangePreset {
    let mut reached_current = false;
    for preset in SentimentRangePreset::ALL {
        if preset == current_preset {
            reached_current = true;
        }
        if !reached_current {
            continue;
        }
        if target_idx >= preset_start_index(preset, epoch_days) {
            return preset;
        }
    }
    SentimentRangePreset::All
}

use crate::math::{clamp_f32, clamp_f64};

pub const LOGIT_PROB_MIN: f64 = 0.001;
pub const LOGIT_PROB_MAX: f64 = 0.999;

const LOG_MIN_POSITIVE: f64 = 1e-12;
const SCALE_ABS_LIMIT: f64 = 1e150;
const LOGIT_CANDIDATES: &[f64] = &[
    0.001, 0.005, 0.01, 0.02, 0.05, 0.1, 0.2, 0.25, 0.3, 0.4, 0.5, 0.6, 0.7, 0.75, 0.8, 0.9, 0.95,
    0.98, 0.99, 0.995, 0.999,
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AxisScale {
    #[default]
    Linear,
    Logit,
    Log,
}

#[inline]
pub fn prob_to_logit(prob: f64) -> f64 {
    let p = clamp_f64(prob, LOGIT_PROB_MIN, LOGIT_PROB_MAX);
    (p / (1.0 - p)).ln()
}

#[inline]
pub fn logit_to_prob(logit: f64) -> f64 {
    if !logit.is_finite() {
        return 0.5;
    }
    let clamped = clamp_f64(logit, -40.0, 40.0);
    clamp_f64(
        1.0 / (1.0 + (-clamped).exp()),
        LOGIT_PROB_MIN,
        LOGIT_PROB_MAX,
    )
}

#[inline]
fn transform_value(v: f64, scale: AxisScale) -> f64 {
    match scale {
        AxisScale::Linear => v,
        AxisScale::Logit => prob_to_logit(v),
        AxisScale::Log => clamp_f64(v, LOG_MIN_POSITIVE, SCALE_ABS_LIMIT).log10(),
    }
}

#[inline]
fn inverse_transform(t: f64, scale: AxisScale) -> f64 {
    match scale {
        AxisScale::Linear => t,
        AxisScale::Logit => logit_to_prob(t),
        AxisScale::Log => 10f64.powf(clamp_f64(t, -12.0, 150.0)),
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PlotRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl PlotRect {
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    #[inline]
    pub fn is_valid(&self) -> bool {
        self.x.is_finite()
            && self.y.is_finite()
            && self.width.is_finite()
            && self.height.is_finite()
            && self.width > 0.0
            && self.height > 0.0
    }

    #[inline]
    fn fallback_bottom(&self) -> f32 {
        if self.y.is_finite() && self.height.is_finite() {
            self.y + self.height.max(0.0)
        } else {
            0.0
        }
    }

    #[inline]
    pub fn value_to_y_linear(&self, value: f64, min: f64, max: f64) -> f32 {
        if !(value.is_finite()
            && min.is_finite()
            && max.is_finite()
            && self.y.is_finite()
            && self.height.is_finite()
            && self.height > 0.0)
        {
            return self.fallback_bottom();
        }
        let (lo, hi) = (min.min(max), min.max(max));
        let norm = clamp_f64((value - lo) / (hi - lo).max(1e-12), 0.0, 1.0) as f32;
        self.y + (1.0 - norm) * self.height
    }

    #[inline]
    pub fn value_to_y(&self, value: f64, min: f64, max: f64, scale: AxisScale) -> f32 {
        if !(value.is_finite()
            && min.is_finite()
            && max.is_finite()
            && self.y.is_finite()
            && self.height.is_finite()
            && self.height > 0.0)
        {
            return self.fallback_bottom();
        }
        match scale {
            AxisScale::Linear => self.value_to_y_linear(value, min, max),
            AxisScale::Logit | AxisScale::Log => self.value_to_y_linear(
                transform_value(value, scale),
                transform_value(min, scale),
                transform_value(max, scale),
            ),
        }
    }

    #[inline]
    pub fn y_to_value(&self, y_px: f32, min: f64, max: f64, scale: AxisScale) -> f64 {
        if !(y_px.is_finite()
            && min.is_finite()
            && max.is_finite()
            && self.y.is_finite()
            && self.height.is_finite()
            && self.height > 0.0)
        {
            return if min.is_finite() { min } else { 0.0 };
        }
        let norm = clamp_f64(
            1.0 - f64::from(y_px - self.y) / f64::from(self.height),
            0.0,
            1.0,
        );
        let (lo, hi) = (min.min(max), min.max(max));
        let t_lo = transform_value(lo, scale);
        let t_hi = transform_value(hi, scale);
        inverse_transform(t_lo + norm * (t_hi - t_lo), scale)
    }

    #[inline]
    pub fn index_to_x(&self, index: usize, count: usize) -> f32 {
        if !(self.x.is_finite() && self.width.is_finite() && self.width > 0.0) {
            return if self.x.is_finite() { self.x } else { 0.0 };
        }
        if count <= 1 {
            self.x + self.width * 0.5
        } else {
            self.x + (index as f32 + 0.5) * (self.width / count as f32)
        }
    }

    #[inline]
    pub fn x_to_index(&self, local_x: f32, count: usize) -> Option<usize> {
        if count == 0
            || !local_x.is_finite()
            || !(self.x.is_finite() && self.width.is_finite() && self.width > 0.0)
            || local_x < self.x
            || local_x > self.x + self.width
        {
            return None;
        }
        let norm = clamp_f32((local_x - self.x) / self.width, 0.0, 0.9999);
        Some(((norm * count as f32).floor() as usize).min(count - 1))
    }

    #[inline]
    pub fn contains_x(&self, x: f32) -> bool {
        self.is_valid() && x.is_finite() && x >= self.x && x <= self.x + self.width
    }

    #[inline]
    pub fn contains_point(&self, x: f32, y: f32) -> bool {
        self.contains_x(x) && y.is_finite() && y >= self.y && y <= self.y + self.height
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct NiceScale {
    pub min: f64,
    pub max: f64,
    pub step: f64,
    pub scale: AxisScale,
    pub ticks: Vec<f64>,
}

fn nice_number(range: f64, round: bool) -> f64 {
    let safe = range.abs().max(1e-12);
    let pow10 = 10f64.powf(safe.log10().floor());
    let frac = safe / pow10;
    let table: [(f64, f64); 3] = if round {
        [(1.5, 1.0), (3.0, 2.0), (7.0, 5.0)]
    } else {
        [(1.0, 1.0), (2.0, 2.0), (5.0, 5.0)]
    };
    table
        .iter()
        .find(|&&(t, _)| if round { frac < t } else { frac <= t })
        .map_or(10.0, |&(_, v)| v)
        * pow10
}

fn compute_linear_scale(raw_min: f64, raw_max: f64, target: usize) -> NiceScale {
    let (mut lo, mut hi) = if !(raw_min.is_finite() && raw_max.is_finite()) {
        (0.0, 1.0)
    } else {
        let a = clamp_f64(raw_min.min(raw_max), -SCALE_ABS_LIMIT, SCALE_ABS_LIMIT);
        let b = clamp_f64(raw_min.max(raw_max), -SCALE_ABS_LIMIT, SCALE_ABS_LIMIT);
        if b - a < 1e-12 {
            if a.abs() < 1e-12 {
                (0.0, 1.0)
            } else {
                let pad = a.abs() * 0.1;
                (a - pad, b + pad)
            }
        } else {
            (a, b)
        }
    };
    let range = nice_number(hi - lo, false);
    let step = nice_number(range / (target - 1) as f64, true)
        .max(lo.abs().max(hi.abs()) * 1e-12)
        .max(1e-12);
    lo = (lo / step).floor() * step;
    hi = (hi / step).ceil() * step;
    if hi <= lo {
        hi = lo + step;
    }
    let mut ticks = Vec::with_capacity(target + 2);
    for i in 0..24usize {
        let v = lo + i as f64 * step;
        if v > hi + step * 0.25 {
            break;
        }
        ticks.push(if v.abs() < step * 1e-6 { 0.0 } else { v });
    }
    NiceScale {
        min: lo,
        max: hi,
        step,
        scale: AxisScale::Linear,
        ticks,
    }
}

fn compute_logit_scale(raw_min: f64, raw_max: f64, target: usize) -> NiceScale {
    let (mut lo, mut hi) = if !(raw_min.is_finite() && raw_max.is_finite()) {
        (0.05, 0.95)
    } else {
        let a = clamp_f64(raw_min.min(raw_max), LOGIT_PROB_MIN, LOGIT_PROB_MAX);
        let b = clamp_f64(raw_min.max(raw_max), LOGIT_PROB_MIN, LOGIT_PROB_MAX);
        (a, b)
    };
    if hi - lo < 1e-4 {
        let center_l = prob_to_logit((lo + hi) * 0.5);
        lo = logit_to_prob(center_l - 0.6);
        hi = logit_to_prob(center_l + 0.6);
        if hi <= lo {
            lo = LOGIT_PROB_MIN;
            hi = LOGIT_PROB_MAX;
        }
    }
    let l_lo = prob_to_logit(lo);
    let l_hi = prob_to_logit(hi);
    let l_span = (l_hi - l_lo).max(1e-6);
    let min_l_gap = l_span / (target.saturating_sub(1).max(1) as f64) * 0.65;

    let mut ticks = Vec::with_capacity(target);
    let mut last_l = f64::NEG_INFINITY;
    for &cand in LOGIT_CANDIDATES {
        if cand < lo - 1e-9 || cand > hi + 1e-9 {
            continue;
        }
        let cl = prob_to_logit(cand);
        if ticks.is_empty() || cl - last_l >= min_l_gap {
            ticks.push(cand);
            last_l = cl;
        }
    }
    if ticks.len() < 2 {
        ticks.clear();
        let denom = (target - 1).max(1) as f64;
        for i in 0..target {
            let l = l_lo + (i as f64 / denom) * l_span;
            ticks.push(logit_to_prob(l));
        }
    }
    let step = (hi - lo) / (ticks.len().saturating_sub(1).max(1) as f64);
    NiceScale {
        min: lo,
        max: hi,
        step,
        scale: AxisScale::Logit,
        ticks,
    }
}

fn compute_log_scale(raw_min: f64, raw_max: f64, target: usize) -> NiceScale {
    let (mut lo, mut hi) = if !(raw_min.is_finite() && raw_max.is_finite()) {
        (1.0, 100.0)
    } else {
        let a = raw_min.min(raw_max);
        let b = raw_min.max(raw_max);
        if b <= 0.0 {
            (1.0, 100.0)
        } else {
            let safe_lo = if a > 0.0 {
                clamp_f64(a, LOG_MIN_POSITIVE, SCALE_ABS_LIMIT)
            } else {
                clamp_f64(b * 0.01, LOG_MIN_POSITIVE, SCALE_ABS_LIMIT)
            };
            let safe_hi = clamp_f64(b, safe_lo, SCALE_ABS_LIMIT);
            (safe_lo, safe_hi)
        }
    };
    if hi <= lo * (1.0 + 1e-9) {
        lo = clamp_f64(lo * 0.5, LOG_MIN_POSITIVE, SCALE_ABS_LIMIT);
        hi = clamp_f64(hi * 2.0, lo * 1.1, SCALE_ABS_LIMIT);
    }
    let exp_lo = lo.log10().floor();
    let mut exp_hi = hi.log10().ceil();
    if exp_hi <= exp_lo {
        exp_hi = exp_lo + 1.0;
    }
    let out_min = 10f64.powf(exp_lo);
    let out_max = 10f64.powf(exp_hi);
    let decades = ((exp_hi - exp_lo).round() as usize).max(1);
    let mut ticks = Vec::with_capacity(target + 2);
    if decades <= 2 && target >= 4 {
        for d in 0..decades {
            let base = 10f64.powf(exp_lo + d as f64);
            for mult in [1.0, 2.0, 5.0] {
                let v = base * mult;
                if v <= out_max * (1.0 + 1e-9) {
                    ticks.push(v);
                }
            }
        }
        ticks.push(out_max);
    } else {
        let stride = (decades / (target - 1).max(1)).max(1);
        let mut d = 0usize;
        while d <= decades {
            ticks.push(10f64.powf(exp_lo + d as f64));
            d += stride;
        }
        if ticks.last().is_none_or(|&last| last < out_max * 0.999) {
            ticks.push(out_max);
        }
    }
    let step = (exp_hi - exp_lo) / (ticks.len().saturating_sub(1).max(1) as f64);
    NiceScale {
        min: out_min,
        max: out_max,
        step,
        scale: AxisScale::Log,
        ticks,
    }
}

pub fn compute_nice_scale(min: f64, max: f64, target_ticks: usize, scale: AxisScale) -> NiceScale {
    let target = target_ticks.clamp(2, 12);
    match scale {
        AxisScale::Linear => compute_linear_scale(min, max, target),
        AxisScale::Logit => compute_logit_scale(min, max, target),
        AxisScale::Log => compute_log_scale(min, max, target),
    }
}

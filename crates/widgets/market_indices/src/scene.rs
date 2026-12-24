use std::hash::{Hash, Hasher};

use ahash::AHasher;
use data_core::time::UnixMillis;
use kytrix_model::domains::MarketIndexAssetClass;
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    chart::{
        ActiveBarGlow, ActiveBarGlowShape, BarInstance, ChartContent, ColoredMesh, DiscInstance,
        PolylineLayer,
    },
    color::Color,
    finance::{
        plot_frame::{PlotRect, compute_nice_scale, push_horizontal_grid, push_vertical_crosshair},
        treemap::{TreemapColor, TreemapLayoutRect, compute_treemap_layout_into},
    },
    math::{LogicalPoint, LogicalRect, px},
    theme::{MarketColorScheme, Theme, blend_over},
};

use crate::{
    config::{CompareAxis, MAX_COMPARE_SERIES},
    engine::{CompareResolution, MarketIndicesEngine, UniverseId},
    format::{format_clock_hhmmss, format_price, normalized_move},
    model::{IntradayBuffer, MarketIndexDirection, MarketIndexQuote},
};

pub const TREEMAP_MIN_WEIGHT: f64 = 0.15;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeatmapTileGeom {
    pub id: UniverseId,
    pub rect: LogicalRect,
    pub color: TreemapColor,
    pub norm_move: f64,
}

#[derive(Default)]
pub struct SceneScratch {
    pub points: Vec<LogicalPoint>,
    pub treemap_weights: Vec<f64>,
    pub treemap_layout: Vec<TreemapLayoutRect>,
    pub heatmap_tiles: Vec<HeatmapTileGeom>,
}

impl SceneScratch {
    pub fn new() -> Self {
        Self::default()
    }
}

pub fn direction_color(direction: MarketIndexDirection, flat_color: Color, theme: &Theme) -> Color {
    match direction {
        MarketIndexDirection::Up => theme.palette.market_up,
        MarketIndexDirection::Down => theme.palette.market_down,
        MarketIndexDirection::Flat => flat_color,
    }
}

pub fn heatmap_tile_colors(
    norm_move: f64,
    direction: MarketIndexDirection,
    hovered: bool,
    overflow: bool,
    theme: &Theme,
) -> (Color, Color) {
    let p = theme.palette;
    if overflow {
        return (p.control, p.text_dim);
    }
    let mag = norm_move.abs().clamp(0.0, 1.0) as f32;
    let alpha = if hovered {
        (0.24 + mag * 0.56).clamp(0.24, 0.80)
    } else {
        (0.14 + mag * 0.48).clamp(0.14, 0.62)
    };
    let bg = match direction {
        MarketIndexDirection::Up => blend_over(p.market_up.with_opacity(alpha), p.section_card),
        MarketIndexDirection::Down => blend_over(p.market_down.with_opacity(alpha), p.section_card),
        MarketIndexDirection::Flat => {
            if hovered {
                p.control_hover
            } else {
                p.section_card
            }
        }
    };
    let fg = p.text_primary;
    (bg, fg)
}

pub fn treemap_color(direction: MarketIndexDirection) -> TreemapColor {
    match direction {
        MarketIndexDirection::Up => TreemapColor::up(1.0),
        MarketIndexDirection::Down => TreemapColor::down(1.0),
        MarketIndexDirection::Flat => TreemapColor::Neutral,
    }
}

pub fn build_sparkline(
    scratch: &mut SceneScratch,
    intraday: &IntradayBuffer,
    quote: Option<MarketIndexQuote>,
    asset_class: MarketIndexAssetClass,
    width: f32,
    height: f32,
    theme: &Theme,
) -> ChartContent {
    let mut content = ChartContent::new();
    let w = width.max(12.0);
    let h = height.max(8.0);
    let pad_y = 2.0_f32;
    let plot = PlotRect::new(1.0, pad_y, (w - 2.0).max(4.0), (h - pad_y * 2.0).max(4.0));
    let p = theme.palette;

    let direction = quote.map_or(MarketIndexDirection::Flat, |q| q.direction(asset_class));
    let line_col = direction_color(direction, p.text_muted, theme);

    let raw_prev = if intraday.prev_close_price.is_finite() && intraday.prev_close_price != 0.0 {
        Some(intraday.prev_close_price)
    } else {
        quote
            .and_then(|q| q.baseline_price(asset_class))
            .filter(|v| v.is_finite())
    };

    let pts = intraday.points();
    if pts.is_empty() {
        let mid_y = plot.y + plot.height * 0.5;
        content.push_polyline(
            PolylineLayer::new(
                vec![
                    LogicalPoint::new(px(plot.x), px(mid_y)),
                    LogicalPoint::new(px(plot.x + plot.width), px(mid_y)),
                ],
                px(1.0),
                p.divider,
            )
            .with_dash(3.0, 2.0),
        );
        return content;
    }

    let (mut lo, mut hi) = intraday.min_max().unwrap_or((0.0, 1.0));
    if let Some(prev) = raw_prev {
        lo = lo.min(prev);
        hi = hi.max(prev);
    }
    if (hi - lo).abs() < 1e-12 {
        lo -= 0.5;
        hi += 0.5;
    }

    if let Some(prev) = raw_prev {
        let py = plot.value_to_y(prev, lo, hi);
        content.push_polyline(
            PolylineLayer::new(
                vec![
                    LogicalPoint::new(px(plot.x), px(py)),
                    LogicalPoint::new(px(plot.x + plot.width), px(py)),
                ],
                px(1.0),
                p.divider,
            )
            .with_dash(3.0, 2.0),
        );
    }

    scratch.points.clear();
    let count = pts.len();
    if count == 1 {
        let y = plot.value_to_y(pts[0].price, lo, hi);
        scratch.points.push(LogicalPoint::new(px(plot.x), px(y)));
        scratch
            .points
            .push(LogicalPoint::new(px(plot.x + plot.width), px(y)));
    } else {
        let denom = (count - 1) as f32;
        for (idx, pt) in pts.iter().enumerate() {
            let x = plot.x + (idx as f32 / denom) * plot.width;
            let y = plot.value_to_y(pt.price, lo, hi);
            scratch.points.push(LogicalPoint::new(px(x), px(y)));
        }
    }

    let base_y = plot.y + plot.height;
    let mesh = ColoredMesh::area_strip(
        &scratch.points,
        base_y,
        line_col.with_opacity(0.22),
        line_col.with_opacity(0.0),
    );
    if !mesh.indices.is_empty() {
        content.push_mesh(mesh);
    }
    let tip = *scratch.points.last().expect("at least 2 sparkline points");
    content.push_polyline(PolylineLayer::new(
        scratch.points.clone(),
        px(1.3),
        line_col,
    ));
    content.push_discs(vec![DiscInstance::new(tip, 2.2, line_col)]);
    content
}

pub fn build_range_bar(
    quote: Option<MarketIndexQuote>,
    asset_class: MarketIndexAssetClass,
    width: f32,
    height: f32,
    theme: &Theme,
) -> ChartContent {
    let mut content = ChartContent::new();
    let w = width.max(24.0);
    let h = height.max(8.0);
    let cy = h * 0.5;
    let p = theme.palette;
    let track_x0 = 2.0_f32;
    let track_x1 = (w - 2.0).max(track_x0 + 4.0);
    let track_w = track_x1 - track_x0;

    let mut bars = Vec::with_capacity(3);
    bars.push(BarInstance::volume_bar(
        track_x0 + track_w * 0.5,
        track_w,
        cy - 1.5,
        cy + 1.5,
        p.divider,
    ));

    let Some(q) = quote else {
        content.push_bars(bars);
        return content;
    };
    let Some(pos) = q.range_position() else {
        content.push_bars(bars);
        return content;
    };

    let dir = q.direction(asset_class);
    let fill_col = direction_color(dir, p.text_secondary, theme);
    let dot_x = track_x0 + (pos as f32) * track_w;

    if let Some(prev_pos) = q.prev_close_range_position() {
        let prev_x = track_x0 + (prev_pos as f32) * track_w;
        let seg_x0 = prev_x.min(dot_x);
        let seg_x1 = prev_x.max(dot_x);
        let seg_w = (seg_x1 - seg_x0).max(2.0);
        bars.push(BarInstance::volume_bar(
            seg_x0 + seg_w * 0.5,
            seg_w,
            cy - 1.5,
            cy + 1.5,
            fill_col.with_opacity(0.65),
        ));
        bars.push(BarInstance::volume_bar(
            prev_x,
            1.2,
            cy - 4.0,
            cy + 4.0,
            p.text_muted,
        ));
    } else {
        let seg_w = (dot_x - track_x0).max(2.0);
        bars.push(BarInstance::volume_bar(
            track_x0 + seg_w * 0.5,
            seg_w,
            cy - 1.5,
            cy + 1.5,
            fill_col.with_opacity(0.55),
        ));
    }

    content.push_bars(bars);
    content.push_discs(vec![DiscInstance::new(
        LogicalPoint::new(px(dot_x), px(cy)),
        3.0,
        fill_col,
    )]);
    content
}

pub fn compute_heatmap_layout_into(
    engine: &MarketIndicesEngine,
    items: &[UniverseId],
    bounds: LogicalRect,
    weighted: bool,
    scratch: &mut SceneScratch,
) {
    scratch.heatmap_tiles.clear();
    if items.is_empty() || bounds.size.width.0 <= 2.0 || bounds.size.height.0 <= 2.0 {
        return;
    }

    if !weighted {
        let count = items.len();
        let aspect = (bounds.size.width.0 / bounds.size.height.0.max(1.0)).clamp(0.4, 4.0);
        let cols = ((count as f32 * aspect).sqrt().round() as usize).clamp(1, count);
        let rows = count.div_ceil(cols).max(1);
        let gutter = 3.0_f32;
        let cell_w = ((bounds.size.width.0 - gutter * (cols.saturating_sub(1) as f32))
            / cols as f32)
            .max(1.0);
        let cell_h = ((bounds.size.height.0 - gutter * (rows.saturating_sub(1) as f32))
            / rows as f32)
            .max(1.0);

        for (idx, &id) in items.iter().enumerate() {
            let r = idx / cols;
            let c = idx % cols;
            let x = bounds.origin.x.0 + c as f32 * (cell_w + gutter);
            let y = bounds.origin.y.0 + r as f32 * (cell_h + gutter);
            let ac = engine.asset_class(id);
            let q = engine.quote(id);
            let dir = q.map_or(MarketIndexDirection::Flat, |qq| qq.direction(ac));
            let norm = q.map_or(0.0, |qq| normalized_move(qq, ac));
            scratch.heatmap_tiles.push(HeatmapTileGeom {
                id,
                rect: LogicalRect::new(px(x), px(y), px(cell_w), px(cell_h)),
                color: treemap_color(dir),
                norm_move: norm,
            });
        }
        return;
    }

    scratch.treemap_weights.clear();
    scratch.treemap_weights.reserve(items.len());
    for &id in items {
        let ac = engine.asset_class(id);
        let mag = engine
            .quote(id)
            .map_or(0.0, |q| normalized_move(q, ac).abs());
        scratch.treemap_weights.push(mag.max(TREEMAP_MIN_WEIGHT));
    }
    compute_treemap_layout_into(
        &scratch.treemap_weights,
        bounds,
        3.0,
        &mut scratch.treemap_layout,
    );
    for lr in &scratch.treemap_layout {
        let id = items[lr.index];
        let ac = engine.asset_class(id);
        let q = engine.quote(id);
        let dir = q.map_or(MarketIndexDirection::Flat, |qq| qq.direction(ac));
        let norm = q.map_or(0.0, |qq| normalized_move(qq, ac));
        scratch.heatmap_tiles.push(HeatmapTileGeom {
            id,
            rect: lr.rect,
            color: treemap_color(dir),
            norm_move: norm,
        });
    }
}

#[derive(Clone, Debug)]
pub struct CompareRenderedSeries {
    pub id: UniverseId,
    pub color: Color,
    pub is_bond_yield: bool,
    pub screen_pts: Vec<LogicalPoint>,
    pub samples: Vec<(i64, f64)>,
}

#[derive(Clone, Debug)]
pub struct CompareCrosshairLine {
    pub id: UniverseId,
    pub color: Color,
    pub value: f64,
    pub is_bond_yield: bool,
}

#[derive(Clone, Debug, Default)]
pub struct CompareCrosshairReadout {
    pub title: SmolStr,
    pub lines: Vec<CompareCrosshairLine>,
    pub anchor_x: f32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct CompareCacheKey {
    width_q: i32,
    height_q: i32,
    axis: CompareAxis,
    market_scheme: MarketColorScheme,
    data_hash: u64,
}

#[derive(Clone, Debug)]
pub struct CompareChartGeom {
    key: Option<CompareCacheKey>,
    pub width: f32,
    pub height: f32,
    pub plot: PlotRect,
    pub zero_y: f32,
    pub min_norm: f64,
    pub max_norm: f64,
    pub min_ts: i64,
    pub max_ts: i64,
    pub series: Vec<CompareRenderedSeries>,
    pub y_ticks: Vec<(f32, SmolStr)>,
    pub x_ticks: Vec<(f32, SmolStr)>,
    pub base_content: Option<ChartContent>,
    pub build_count: u64,
}

impl Default for CompareChartGeom {
    fn default() -> Self {
        Self::new()
    }
}

impl CompareChartGeom {
    pub fn new() -> Self {
        Self {
            key: None,
            width: 0.0,
            height: 0.0,
            plot: PlotRect::new(0.0, 0.0, 0.0, 0.0),
            zero_y: 0.0,
            min_norm: -1.0,
            max_norm: 1.0,
            min_ts: 0,
            max_ts: 1,
            series: Vec::new(),
            y_ticks: Vec::new(),
            x_ticks: Vec::new(),
            base_content: None,
            build_count: 0,
        }
    }

    pub fn take_base_content(&mut self) -> Option<ChartContent> {
        self.base_content.take()
    }

    pub fn invalidate(&mut self) {
        self.key = None;
    }

    pub fn rebuild_if_needed(
        &mut self,
        resolution: &CompareResolution,
        axis: CompareAxis,
        offset: UtcOffset,
        width: f32,
        height: f32,
        theme: &Theme,
    ) -> bool {
        let w = if width.is_finite() {
            width.max(40.0)
        } else {
            40.0
        };
        let h = if height.is_finite() {
            height.max(60.0)
        } else {
            60.0
        };
        let next_key = CompareCacheKey {
            width_q: (w * 2.0).round() as i32,
            height_q: (h * 2.0).round() as i32,
            axis,
            market_scheme: theme.config.market_scheme,
            data_hash: hash_compare_resolution(resolution),
        };
        if self.key == Some(next_key) {
            return false;
        }
        self.key = Some(next_key);
        self.width = w;
        self.height = h;
        self.rebuild_geometry(resolution, axis, offset, w, h, theme);
        self.build_count = self.build_count.wrapping_add(1);
        true
    }

    fn rebuild_geometry(
        &mut self,
        resolution: &CompareResolution,
        axis: CompareAxis,
        offset: UtcOffset,
        width: f32,
        height: f32,
        theme: &Theme,
    ) {
        self.base_content = None;
        self.series.clear();
        self.y_ticks.clear();
        self.x_ticks.clear();

        let plot = PlotRect::new(
            6.0,
            8.0,
            (width - 12.0).max(16.0),
            (height - 16.0).max(16.0),
        );
        self.plot = plot;

        let max_y_ticks = ((plot.height / 32.0).floor() as usize).clamp(2, 5);
        let scale = compute_nice_scale(resolution.min_norm, resolution.max_norm, max_y_ticks);
        self.min_norm = scale.min;
        self.max_norm = scale.max;
        self.zero_y = plot.value_to_y(0.0, scale.min, scale.max);

        let mut tick_ys = Vec::with_capacity(scale.ticks.len());
        let mut last_y = f32::NEG_INFINITY;
        for &v in &scale.ticks {
            let y = plot.value_to_y(v, scale.min, scale.max);
            if (y - last_y).abs() < 18.0 {
                continue;
            }
            last_y = y;
            tick_ys.push(y);
            let lbl = if v.abs() < 1e-6 {
                SmolStr::new_static("0%")
            } else if v > 0.0 {
                format_smolstr!("+{v:.1}%")
            } else {
                format_smolstr!("{v:.1}%")
            };
            self.y_ticks.push((y, lbl));
        }

        let p = theme.palette;
        let mut content = ChartContent::new();
        push_horizontal_grid(&mut content, plot, &tick_ys, p.grid_line, true);
        push_horizontal_grid(&mut content, plot, &[self.zero_y], p.divider, false);

        let mut min_ts = i64::MAX;
        let mut max_ts = i64::MIN;
        for s in &resolution.series {
            for &(t, _) in &s.points {
                min_ts = min_ts.min(t);
                max_ts = max_ts.max(t);
            }
        }
        if min_ts >= max_ts {
            min_ts = 0;
            max_ts = 1;
        }
        self.min_ts = min_ts;
        self.max_ts = max_ts;

        for s in &resolution.series {
            let col = p.chart_series[s.color_index % p.chart_series.len()];
            let mut screen_pts = Vec::with_capacity(s.points.len());
            match axis {
                CompareAxis::Clock => {
                    let span = (max_ts - min_ts).max(1) as f64;
                    for &(t, val) in &s.points {
                        let frac = ((t - min_ts) as f64 / span).clamp(0.0, 1.0) as f32;
                        let x = plot.x + frac * plot.width;
                        let y = plot.value_to_y(val, scale.min, scale.max);
                        screen_pts.push(LogicalPoint::new(px(x), px(y)));
                    }
                }
                CompareAxis::SessionProgress => {
                    let len = s.points.len();
                    for (idx, &(_, val)) in s.points.iter().enumerate() {
                        let frac = if len <= 1 {
                            0.5
                        } else {
                            idx as f32 / (len - 1) as f32
                        };
                        let x = plot.x + frac * plot.width;
                        let y = plot.value_to_y(val, scale.min, scale.max);
                        screen_pts.push(LogicalPoint::new(px(x), px(y)));
                    }
                }
            }
            if screen_pts.len() >= 2 {
                content.push_polyline(PolylineLayer::new(screen_pts.clone(), px(1.75), col));
            }
            if let Some(&tip) = screen_pts.last() {
                content.push_discs(vec![DiscInstance::new(tip, 3.0, col)]);
            }
            self.series.push(CompareRenderedSeries {
                id: s.id,
                color: col,
                is_bond_yield: s.is_bond_yield,
                screen_pts,
                samples: s.points.clone(),
            });
        }

        match axis {
            CompareAxis::Clock => {
                if max_ts > min_ts {
                    let steps = ((plot.width / 76.0).floor() as usize).clamp(2, 4);
                    let mut last_x = f32::NEG_INFINITY;
                    for step in 0..steps {
                        let frac = step as f32 / (steps - 1) as f32;
                        let x = plot.x + frac * plot.width;
                        if (x - last_x).abs() < 52.0 && step + 1 < steps {
                            continue;
                        }
                        last_x = x;
                        let ts_ms = min_ts + (((max_ts - min_ts) as f64) * f64::from(frac)) as i64;
                        let lbl = UnixMillis::new(ts_ms).map_or_else(
                            || SmolStr::new_static("--:--"),
                            |u| format_clock_hhmmss(u, offset),
                        );
                        self.x_ticks.push((x, lbl));
                    }
                }
            }
            CompareAxis::SessionProgress => {
                if plot.width < 180.0 {
                    for (frac, lbl) in [(0.0_f32, "0%"), (1.0_f32, "100%")] {
                        self.x_ticks
                            .push((plot.x + frac * plot.width, SmolStr::new_static(lbl)));
                    }
                } else {
                    for (frac, lbl) in [(0.0_f32, "0%"), (0.5_f32, "50%"), (1.0_f32, "100%")] {
                        self.x_ticks
                            .push((plot.x + frac * plot.width, SmolStr::new_static(lbl)));
                    }
                }
            }
        }

        self.base_content = Some(content);
    }

    pub fn hit_test_frac(&self, local_x: f32, local_y: f32) -> Option<f32> {
        if self.series.is_empty()
            || !local_x.is_finite()
            || !local_y.is_finite()
            || local_y < 0.0
            || local_y > self.height
            || local_x < self.plot.x
            || local_x > self.plot.x + self.plot.width
            || self.plot.width <= 1.0
        {
            return None;
        }
        Some(((local_x - self.plot.x) / self.plot.width).clamp(0.0, 1.0))
    }

    pub fn snapped_indices(&self, frac: f32, out: &mut [usize; MAX_COMPARE_SERIES]) -> usize {
        let x = self.plot.x + frac.clamp(0.0, 1.0) * self.plot.width;
        let count = self.series.len().min(MAX_COMPARE_SERIES);
        for (dst, s) in out[..count].iter_mut().zip(self.series.iter()) {
            *dst = nearest_screen_pt_index(&s.screen_pts, x);
        }
        count
    }

    pub fn build_crosshair_overlay(
        &self,
        frac: f32,
        axis: CompareAxis,
        offset: UtcOffset,
        theme: &Theme,
    ) -> (ChartContent, CompareCrosshairReadout) {
        let mut overlay = ChartContent::new();
        let mut readout = CompareCrosshairReadout::default();
        let p = theme.palette;
        let clamped_frac = frac.clamp(0.0, 1.0);
        let x = self.plot.x + clamped_frac * self.plot.width;

        let mut discs = Vec::with_capacity(self.series.len());
        let mut primary_x: Option<f32> = None;

        for s in &self.series {
            if s.screen_pts.is_empty() {
                continue;
            }
            let best_idx = nearest_screen_pt_index(&s.screen_pts, x);
            let pt = s.screen_pts[best_idx];
            if primary_x.is_none() {
                primary_x = Some(pt.x.0);
            }
            discs.push(DiscInstance::new(pt, 4.0, s.color));
            if let Some(&(_, val)) = s.samples.get(best_idx) {
                readout.lines.push(CompareCrosshairLine {
                    id: s.id,
                    color: s.color,
                    value: val,
                    is_bond_yield: s.is_bond_yield,
                });
            }
        }

        let snapped_x = primary_x.unwrap_or(x);
        readout.anchor_x = snapped_x;
        push_vertical_crosshair(
            &mut overlay,
            self.plot,
            snapped_x,
            p.text_muted.with_opacity(0.65),
        );

        readout.title = match axis {
            CompareAxis::Clock => {
                let ts_ms = self.min_ts
                    + (((self.max_ts - self.min_ts) as f64) * f64::from(clamped_frac)) as i64;
                UnixMillis::new(ts_ms).map_or_else(
                    || SmolStr::new_static("--:--"),
                    |u| format_clock_hhmmss(u, offset),
                )
            }
            CompareAxis::SessionProgress => format_smolstr!("{:.0}%", clamped_frac * 100.0),
        };

        if !discs.is_empty() {
            overlay.push_discs(discs);
        }
        (overlay, readout)
    }
}

fn nearest_screen_pt_index(pts: &[LogicalPoint], x: f32) -> usize {
    if pts.len() <= 1 {
        return 0;
    }
    let right = pts.partition_point(|pt| pt.x.0 < x);
    if right == 0 {
        0
    } else if right >= pts.len() {
        pts.len() - 1
    } else {
        let left = right - 1;
        let dl = (pts[left].x.0 - x).abs();
        let dr = (pts[right].x.0 - x).abs();
        if dr < dl { right } else { left }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InspectorPointGeom {
    pub timestamp: UnixMillis,
    pub price: f64,
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct InspectorCacheKey {
    width_q: i32,
    height_q: i32,
    asset_class: MarketIndexAssetClass,
    price_decimals: u8,
    intraday_version: u64,
    market_scheme: MarketColorScheme,
    tz_secs: i32,
}

#[derive(Clone, Debug)]
pub struct InspectorChartGeom {
    key: Option<InspectorCacheKey>,
    pub width: f32,
    pub height: f32,
    pub plot: PlotRect,
    pub prev_close_y: Option<f32>,
    pub points: Vec<InspectorPointGeom>,
    pub y_ticks: Vec<(f32, SmolStr)>,
    pub x_ticks: Vec<(f32, SmolStr)>,
    pub base_content: Option<ChartContent>,
    pub build_count: u64,
}

impl Default for InspectorChartGeom {
    fn default() -> Self {
        Self::new()
    }
}

impl InspectorChartGeom {
    pub fn new() -> Self {
        Self {
            key: None,
            width: 0.0,
            height: 0.0,
            plot: PlotRect::new(0.0, 0.0, 0.0, 0.0),
            prev_close_y: None,
            points: Vec::new(),
            y_ticks: Vec::new(),
            x_ticks: Vec::new(),
            base_content: None,
            build_count: 0,
        }
    }

    pub fn take_base_content(&mut self) -> Option<ChartContent> {
        self.base_content.take()
    }

    pub fn invalidate(&mut self) {
        self.key = None;
    }

    pub fn rebuild_if_needed(
        &mut self,
        intraday: &IntradayBuffer,
        quote: Option<MarketIndexQuote>,
        asset_class: MarketIndexAssetClass,
        price_decimals: u8,
        offset: UtcOffset,
        width: f32,
        height: f32,
        theme: &Theme,
    ) -> bool {
        let w = if width.is_finite() {
            width.max(40.0)
        } else {
            40.0
        };
        let h = if height.is_finite() {
            height.max(60.0)
        } else {
            60.0
        };
        let next_key = InspectorCacheKey {
            width_q: (w * 2.0).round() as i32,
            height_q: (h * 2.0).round() as i32,
            asset_class,
            price_decimals,
            intraday_version: intraday.version(),
            market_scheme: theme.config.market_scheme,
            tz_secs: offset.whole_seconds(),
        };
        if self.key == Some(next_key) {
            return false;
        }
        self.key = Some(next_key);
        self.width = w;
        self.height = h;
        self.rebuild_geometry(
            intraday,
            quote,
            asset_class,
            price_decimals,
            offset,
            w,
            h,
            theme,
        );
        self.build_count = self.build_count.wrapping_add(1);
        true
    }

    fn rebuild_geometry(
        &mut self,
        intraday: &IntradayBuffer,
        quote: Option<MarketIndexQuote>,
        asset_class: MarketIndexAssetClass,
        price_decimals: u8,
        offset: UtcOffset,
        width: f32,
        height: f32,
        theme: &Theme,
    ) {
        self.base_content = Some(ChartContent::default());
        self.points.clear();
        self.y_ticks.clear();
        self.x_ticks.clear();
        self.prev_close_y = None;

        let pts = intraday.points();
        if pts.is_empty() {
            return;
        }

        let plot = PlotRect::new(4.0, 6.0, (width - 8.0).max(16.0), (height - 12.0).max(16.0));
        self.plot = plot;

        let (mut lo, mut hi) = intraday.min_max().unwrap_or((0.0, 1.0));
        let prev = if intraday.prev_close_price.is_finite() && intraday.prev_close_price != 0.0 {
            Some(intraday.prev_close_price)
        } else {
            quote.and_then(|q| q.baseline_price(asset_class))
        };
        if let Some(pv) = prev {
            lo = lo.min(pv);
            hi = hi.max(pv);
        }

        let scale = compute_nice_scale(lo, hi, 4);
        let mut tick_ys = Vec::with_capacity(scale.ticks.len());
        for &val in &scale.ticks {
            let y = plot.value_to_y(val, scale.min, scale.max);
            tick_ys.push(y);
            self.y_ticks
                .push((y, format_price(val, asset_class, price_decimals)));
        }

        let p = theme.palette;
        let mut content = ChartContent::new();
        push_horizontal_grid(&mut content, plot, &tick_ys, p.grid_line, true);
        if let Some(pv) = prev {
            let py = plot.value_to_y(pv, scale.min, scale.max);
            self.prev_close_y = Some(py);
            push_horizontal_grid(&mut content, plot, &[py], p.divider, true);
        }

        let dir = quote.map_or(MarketIndexDirection::Flat, |q| q.direction(asset_class));
        let line_col = direction_color(dir, p.chart_series[0], theme);

        let count = pts.len();
        let mut line_pts = Vec::with_capacity(count);
        for (idx, pt) in pts.iter().enumerate() {
            let x = plot.index_to_x(idx, count);
            let y = plot.value_to_y(pt.price, scale.min, scale.max);
            let lp = LogicalPoint::new(px(x), px(y));
            line_pts.push(lp);
            self.points.push(InspectorPointGeom {
                timestamp: pt.timestamp_ms,
                price: pt.price,
                x,
                y,
            });
        }

        let tip = line_pts.last().copied();
        if line_pts.len() >= 2 {
            let mesh = ColoredMesh::area_strip(
                &line_pts,
                plot.y + plot.height,
                line_col.with_opacity(0.24),
                line_col.with_opacity(0.0),
            );
            if !mesh.indices.is_empty() {
                content.push_mesh(mesh);
            }
            content.push_polyline(PolylineLayer::new(line_pts, px(1.75), line_col));
        }
        if let Some(tip) = tip {
            content.push_discs(vec![DiscInstance::new(tip, 3.2, line_col)]);
        }

        if count == 1 {
            let pt = self.points[0];
            self.x_ticks
                .push((pt.x, format_clock_hhmmss(pt.timestamp, offset)));
        } else if count >= 2 {
            let max_ticks = (plot.width / 76.0).floor().clamp(2.0, 4.0) as usize;
            let step = ((count - 1) as f32 / (max_ticks - 1) as f32).ceil() as usize;
            let mut idx = 0usize;
            while idx < count {
                let pt = self.points[idx];
                self.x_ticks
                    .push((pt.x, format_clock_hhmmss(pt.timestamp, offset)));
                if idx + step >= count && idx != count - 1 {
                    let last = self.points[count - 1];
                    self.x_ticks
                        .push((last.x, format_clock_hhmmss(last.timestamp, offset)));
                    break;
                }
                idx += step.max(1);
            }
        }

        self.base_content = Some(content);
    }

    pub fn hit_test(&self, local_x: f32, local_y: f32) -> Option<usize> {
        if self.points.is_empty()
            || !local_x.is_finite()
            || !local_y.is_finite()
            || local_y < 0.0
            || local_y > self.height
        {
            return None;
        }
        self.plot.x_to_index(local_x, self.points.len())
    }

    pub fn build_crosshair_overlay(
        &self,
        index: usize,
        direction: MarketIndexDirection,
        theme: &Theme,
    ) -> ChartContent {
        let mut overlay = ChartContent::new();
        let Some(pt) = self.points.get(index) else {
            return overlay;
        };
        let p = theme.palette;
        let line_color = p.text_muted.with_opacity(0.65);
        push_vertical_crosshair(&mut overlay, self.plot, pt.x, line_color);
        let col = direction_color(direction, p.chart_series[0], theme);
        let tip = LogicalPoint::new(px(pt.x), px(pt.y));
        overlay.push_discs(vec![DiscInstance::new(tip, 4.5, col)]);
        let g = p.glow;
        overlay.push_active_glow(ActiveBarGlow {
            shape: ActiveBarGlowShape::SegmentTip {
                tip,
                tip_radius: 4.5,
                stroke_width: 1.75,
                seg1_start: None,
                seg2_start: None,
            },
            color: col,
            inner_sigma: g.active_tip_inner_sigma,
            outer_sigma: g.active_tip_outer_sigma,
            inner_alpha: g.active_tip_inner_alpha,
            outer_alpha: g.active_tip_outer_alpha,
        });
        overlay
    }
}

fn hash_compare_resolution(res: &CompareResolution) -> u64 {
    let mut hasher = AHasher::default();
    res.revision.hash(&mut hasher);
    res.series.len().hash(&mut hasher);
    res.has_bond_yield.hash(&mut hasher);
    for s in &res.series {
        s.id.hash(&mut hasher);
        s.color_index.hash(&mut hasher);
        s.version.hash(&mut hasher);
        s.points.len().hash(&mut hasher);
        s.last_norm_value.to_bits().hash(&mut hasher);
    }
    hasher.finish()
}

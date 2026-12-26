use std::sync::Arc;

use ahash::AHashMap;
use market_model::instrument::ListingKey;
use ui::{
    chart::{
        BarInstance, ChartContent, ChartLayer, ColoredMesh, ColoredVertex, DiscInstance,
        PolylineLayer,
    },
    color::Color,
    math::{LogicalPoint, LogicalSize, clamp_f32, clamp_f64, px},
    theme::{MarketColorScheme, TerminalPalette},
};

use crate::market::{SparklineSeries, SpotQuote};

const SPARKLINE_SAMPLES_COMPACT: usize = 24;
const SPARKLINE_SAMPLES_WIDE: usize = 48;
const SPARKLINE_STROKE_WIDTH_PX: f32 = 1.35;
const END_DOT_RADIUS_PX: f32 = 1.8;
const TWEET_MARKER_RADIUS_PX: f32 = 2.0;

#[derive(Clone, Debug, Default)]
pub struct LayerPool {
    meshes: Vec<ColoredMesh>,
    polylines: Vec<Vec<LogicalPoint>>,
    discs: Vec<Vec<DiscInstance>>,
    bars: Vec<Vec<BarInstance>>,
}

impl LayerPool {
    pub fn drain_from(&mut self, layers: &mut Vec<ChartLayer>) {
        for layer in layers.drain(..) {
            match layer {
                ChartLayer::Mesh(mut mesh) => {
                    mesh.vertices.clear();
                    mesh.indices.clear();
                    self.meshes.push(mesh);
                }
                ChartLayer::Polyline(mut line) => {
                    line.points.clear();
                    self.polylines.push(line.points);
                }
                ChartLayer::Discs(mut discs) => {
                    discs.clear();
                    self.discs.push(discs);
                }
                ChartLayer::Bars(mut bars) => {
                    bars.clear();
                    self.bars.push(bars);
                }
                ChartLayer::Arc(_) | ChartLayer::ActiveGlow(_) => {}
            }
        }
    }

    fn take_mesh(&mut self) -> ColoredMesh {
        self.meshes.pop().unwrap_or_default()
    }

    fn take_polyline_pts(&mut self) -> Vec<LogicalPoint> {
        self.polylines.pop().unwrap_or_default()
    }

    fn take_discs(&mut self) -> Vec<DiscInstance> {
        self.discs.pop().unwrap_or_default()
    }

    fn take_bars(&mut self) -> Vec<BarInstance> {
        self.bars.pop().unwrap_or_default()
    }
}

fn append_area_strip(
    top: &[LogicalPoint],
    base_y: f32,
    top_col: Color,
    bot_col: Color,
    mesh: &mut ColoredMesh,
) {
    if top.len() < 2 {
        return;
    }
    let base_v = mesh.vertices.len() as u32;
    mesh.vertices.reserve(top.len() * 2);
    mesh.indices.reserve((top.len() - 1) * 6);
    for p in top {
        mesh.vertices
            .push(ColoredVertex::new(p.x.0, p.y.0, top_col));
        mesh.vertices
            .push(ColoredVertex::new(p.x.0, base_y, bot_col));
    }
    for i in 0..top.len() - 1 {
        let b = base_v + (i * 2) as u32;
        mesh.indices
            .extend_from_slice(&[b, b + 1, b + 2, b + 2, b + 1, b + 3]);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct SparklineKey {
    series_ver: u64,
    quote_ver: u64,
    sample_cap: u8,
    scheme: u8,
}

#[derive(Clone, Debug)]
struct CachedSparkline {
    key: SparklineKey,
    unit_pts: Arc<[[f32; 2]]>,
    open_ref_unit_y: f32,
    window_start_ms: i64,
    window_end_ms: i64,
    polarity: i8,
}

#[derive(Clone, Debug)]
pub struct SparklineSlot {
    pub listing_key: ListingKey,
    pub post_timestamp_ms: i64,
    pub chart_origin: LogicalPoint,
    pub chart_size: LogicalSize,
}

#[derive(Default)]
pub struct SparklineCache {
    entries: AHashMap<ListingKey, CachedSparkline>,
    pool: LayerPool,
    pts_scratch: Vec<[f32; 2]>,
    discs_scratch: Vec<DiscInstance>,
    bars_scratch: Vec<BarInstance>,
    baked_scroll_y: f32,
    resamples_total: u64,
    cache_hits_total: u64,
    batches_built_total: u64,
}

impl SparklineCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.baked_scroll_y = 0.0;
    }

    pub const fn baked_scroll_y(&self) -> f32 {
        self.baked_scroll_y
    }

    pub fn set_baked_scroll_y(&mut self, scroll_y: f32) {
        self.baked_scroll_y = if scroll_y.is_finite() { scroll_y } else { 0.0 };
    }

    pub const fn resamples_total(&self) -> u64 {
        self.resamples_total
    }

    pub const fn cache_hits_total(&self) -> u64 {
        self.cache_hits_total
    }

    pub const fn batches_built_total(&self) -> u64 {
        self.batches_built_total
    }

    pub fn build_viewport_batch_into<'a>(
        &mut self,
        slots: &[SparklineSlot],
        lookup_series: impl Fn(&ListingKey) -> Option<&'a SparklineSeries>,
        lookup_quote: impl Fn(&ListingKey) -> Option<&'a SpotQuote>,
        palette: &TerminalPalette,
        scheme: MarketColorScheme,
        out: &mut ChartContent,
    ) {
        self.pool.drain_from(&mut out.layers);
        out.version = out.version.wrapping_add(1).max(1);
        self.batches_built_total = self.batches_built_total.wrapping_add(1);

        let scheme_u8 = match scheme {
            MarketColorScheme::International => 0,
            MarketColorScheme::Asia => 1,
        };

        self.discs_scratch.clear();
        self.bars_scratch.clear();
        let mut area_mesh = self.pool.take_mesh();

        for slot in slots {
            let w = slot.chart_size.width.0;
            let h = slot.chart_size.height.0;
            let ox = slot.chart_origin.x.0;
            let oy = slot.chart_origin.y.0;
            if !(ox.is_finite()
                && oy.is_finite()
                && w.is_finite()
                && h.is_finite()
                && w > 2.0
                && h > 2.0)
            {
                continue;
            }

            let series = lookup_series(&slot.listing_key);
            let quote = lookup_quote(&slot.listing_key);
            if series.is_none() && quote.is_none() {
                continue;
            }

            let sample_cap = if w < 90.0 {
                SPARKLINE_SAMPLES_COMPACT as u8
            } else {
                SPARKLINE_SAMPLES_WIDE as u8
            };
            let key = SparklineKey {
                series_ver: series.map_or(0, |s| s.version),
                quote_ver: quote.map_or(0, |q| q.version),
                sample_cap,
                scheme: scheme_u8,
            };

            let cached = match self.entries.get_mut(&slot.listing_key) {
                Some(existing) if existing.key == key => {
                    self.cache_hits_total = self.cache_hits_total.wrapping_add(1);
                    existing
                }
                Some(existing) => {
                    resample_sparkline(series, quote, key, &mut self.pts_scratch, existing);
                    self.resamples_total = self.resamples_total.wrapping_add(1);
                    existing
                }
                None => {
                    let mut created = CachedSparkline {
                        key,
                        unit_pts: Arc::from([]),
                        open_ref_unit_y: 0.5,
                        window_start_ms: 0,
                        window_end_ms: 0,
                        polarity: 0,
                    };
                    resample_sparkline(series, quote, key, &mut self.pts_scratch, &mut created);
                    self.resamples_total = self.resamples_total.wrapping_add(1);
                    self.entries
                        .entry(slot.listing_key.clone())
                        .or_insert(created)
                }
            };

            project_sparkline_slot(
                SparkProjection {
                    ox,
                    oy,
                    w,
                    h,
                    post_timestamp_ms: slot.post_timestamp_ms,
                    cached,
                },
                palette,
                &mut self.pool,
                &mut area_mesh,
                &mut self.bars_scratch,
                &mut self.discs_scratch,
                out,
            );
        }

        let mut prefix_len = 0usize;
        if !area_mesh.vertices.is_empty() {
            out.layers.insert(0, ChartLayer::Mesh(area_mesh));
            prefix_len = 1;
        } else {
            self.pool.meshes.push(area_mesh);
        }
        if !self.bars_scratch.is_empty() {
            let mut bars = self.pool.take_bars();
            bars.extend_from_slice(&self.bars_scratch);
            out.layers.insert(prefix_len, ChartLayer::Bars(bars));
        }
        if !self.discs_scratch.is_empty() {
            let mut discs = self.pool.take_discs();
            discs.extend_from_slice(&self.discs_scratch);
            out.layers.push(ChartLayer::Discs(discs));
        }
    }
}

struct SparkProjection<'a> {
    ox: f32,
    oy: f32,
    w: f32,
    h: f32,
    post_timestamp_ms: i64,
    cached: &'a CachedSparkline,
}

fn interpolate_unit_y(unit_pts: &[[f32; 2]], u_target: f32) -> f32 {
    if unit_pts.is_empty() {
        return 0.5;
    }
    if u_target <= unit_pts[0][0] {
        return unit_pts[0][1];
    }
    let last = unit_pts[unit_pts.len() - 1];
    if u_target >= last[0] {
        return last[1];
    }
    let idx = unit_pts.partition_point(|p| p[0] < u_target);
    if idx == 0 {
        return unit_pts[0][1];
    }
    let a = unit_pts[idx - 1];
    let b = unit_pts[idx];
    let dx = b[0] - a[0];
    if !(dx.is_finite() && dx > 1e-6) {
        return b[1];
    }
    let t = clamp_f32((u_target - a[0]) / dx, 0.0, 1.0);
    a[1] + (b[1] - a[1]) * t
}

fn project_sparkline_slot(
    target: SparkProjection<'_>,
    palette: &TerminalPalette,
    pool: &mut LayerPool,
    area_mesh: &mut ColoredMesh,
    bars_scratch: &mut Vec<BarInstance>,
    discs_scratch: &mut Vec<DiscInstance>,
    out: &mut ChartContent,
) {
    let SparkProjection {
        ox,
        oy,
        w,
        h,
        post_timestamp_ms,
        cached,
    } = target;
    let unit_pts = &cached.unit_pts;
    if unit_pts.len() < 2 {
        return;
    }

    let pad_y = 2.0_f32.min(h * 0.25);
    let usable_h = (h - pad_y * 2.0).max(1.0);

    let mut pts = pool.take_polyline_pts();
    pts.reserve(unit_pts.len());
    for &[u, v] in unit_pts.iter() {
        let cu = clamp_f32(u, 0.0, 1.0);
        let cv = clamp_f32(v, 0.0, 1.0);
        pts.push(LogicalPoint::new(
            px(ox + cu * w),
            px(oy + pad_y + cv * usable_h),
        ));
    }

    let line_col = if cached.polarity > 0 {
        palette.market_up
    } else if cached.polarity < 0 {
        palette.market_down
    } else {
        palette.text_muted
    };

    let base_y = oy + h;
    let top_alpha = if cached.polarity == 0 { 0.08 } else { 0.16 };
    append_area_strip(
        &pts,
        base_y,
        line_col.with_opacity(top_alpha),
        line_col.with_opacity(0.0),
        area_mesh,
    );

    let ref_v = clamp_f32(cached.open_ref_unit_y, 0.0, 1.0);
    let ref_y = oy + pad_y + ref_v * usable_h;
    let dash_count = if w < 90.0 { 4usize } else { 6usize };
    let pitch = w / dash_count as f32;
    let dash_w = (pitch * 0.5).max(1.5);
    let top_y = ref_y - 0.5;
    let bot_y = ref_y + 0.5;
    let baseline_col = palette.text_dim.with_opacity(0.45);
    for d in 0..dash_count {
        let cx = ox + (d as f32 + 0.5) * pitch;
        bars_scratch.push(BarInstance::volume_bar(
            cx,
            dash_w,
            top_y,
            bot_y,
            baseline_col,
        ));
    }

    if let Some(&end_pt) = pts.last() {
        discs_scratch.push(DiscInstance::new(end_pt, END_DOT_RADIUS_PX, line_col));
    }

    if cached.window_end_ms > cached.window_start_ms
        && post_timestamp_ms >= cached.window_start_ms
        && post_timestamp_ms <= cached.window_end_ms
    {
        let span = (cached.window_end_ms - cached.window_start_ms) as f64;
        let frac = clamp_f64(
            (post_timestamp_ms - cached.window_start_ms) as f64 / span,
            0.0,
            1.0,
        ) as f32;
        let marker_v = clamp_f32(interpolate_unit_y(unit_pts, frac), 0.0, 1.0);
        let marker_pt = LogicalPoint::new(px(ox + frac * w), px(oy + pad_y + marker_v * usable_h));
        discs_scratch.push(DiscInstance::new(
            marker_pt,
            TWEET_MARKER_RADIUS_PX,
            palette.accent,
        ));
    }

    out.layers.push(ChartLayer::Polyline(PolylineLayer::new(
        pts,
        px(SPARKLINE_STROKE_WIDTH_PX),
        line_col,
    )));
}

fn resample_sparkline(
    series: Option<&SparklineSeries>,
    quote: Option<&SpotQuote>,
    key: SparklineKey,
    pts_scratch: &mut Vec<[f32; 2]>,
    out: &mut CachedSparkline,
) {
    out.key = key;
    pts_scratch.clear();

    let polarity = if let Some(q) = quote {
        if q.change_pct > 0.0001 {
            1
        } else if q.change_pct < -0.0001 {
            -1
        } else {
            0
        }
    } else if let Some(s) = series
        && let Some(last) = s.points.last()
    {
        if last.price > s.open_ref {
            1
        } else if last.price < s.open_ref {
            -1
        } else {
            0
        }
    } else {
        0
    };
    out.polarity = polarity;

    let Some(series) = series.filter(|s| s.points.len() >= 2) else {
        out.window_start_ms = 0;
        out.window_end_ms = 0;
        out.open_ref_unit_y = 0.5;
        if let Some(q) = quote {
            let p0 = if q.open_or_prev_close.is_finite() && q.open_or_prev_close > 0.0 {
                q.open_or_prev_close
            } else {
                q.last
            };
            let p1 = q.last;
            let lo = p0.min(p1);
            let hi = p0.max(p1);
            let pad = (hi - lo).abs().max(p1.abs() * 0.002).max(1e-6);
            let min_v = lo - pad * 0.2;
            let max_v = hi + pad * 0.2;
            let span = (max_v - min_v).max(1e-9);
            let v0 = (1.0 - clamp_f64((p0 - min_v) / span, 0.0, 1.0)) as f32;
            let v1 = (1.0 - clamp_f64((p1 - min_v) / span, 0.0, 1.0)) as f32;
            pts_scratch.push([0.0, v0]);
            pts_scratch.push([1.0, v1]);
            out.open_ref_unit_y = v0;
        }
        out.unit_pts = Arc::from(pts_scratch.as_slice());
        return;
    };

    out.window_start_ms = series.window_start_ms;
    out.window_end_ms = series.window_end_ms;

    let pts = &series.points;
    let mut min_v = f64::INFINITY;
    let mut max_v = f64::NEG_INFINITY;
    for p in pts {
        if p.price.is_finite() {
            min_v = min_v.min(p.price);
            max_v = max_v.max(p.price);
        }
    }
    let open_ref = if series.open_ref.is_finite() && series.open_ref > 0.0 {
        series.open_ref
    } else if let Some(q) = quote
        && q.open_or_prev_close.is_finite()
        && q.open_or_prev_close > 0.0
    {
        q.open_or_prev_close
    } else {
        pts[0].price
    };
    if open_ref.is_finite() && open_ref > 0.0 {
        min_v = min_v.min(open_ref);
        max_v = max_v.max(open_ref);
    }
    if !min_v.is_finite() || !max_v.is_finite() {
        min_v = 0.0;
        max_v = 1.0;
    }

    let raw_span = (max_v - min_v).abs();
    let pad = if !(raw_span.is_finite() && raw_span > 1e-9) {
        max_v.abs().max(1.0) * 0.005
    } else {
        raw_span * 0.08
    };
    let lo = min_v - pad;
    let hi = max_v + pad;
    let span = (hi - lo).max(1e-9);

    let max_samples = (key.sample_cap as usize).max(2);
    let sample_count = pts.len().min(max_samples);
    pts_scratch.reserve(sample_count);

    for i in 0..sample_count {
        let src_idx = if sample_count == pts.len() {
            i
        } else {
            ((i as f64 * (pts.len() - 1) as f64) / (sample_count - 1) as f64).round() as usize
        };
        let price = pts[src_idx.min(pts.len() - 1)].price;
        let u = i as f32 / (sample_count - 1) as f32;
        let v = 1.0 - clamp_f64((price - lo) / span, 0.0, 1.0) as f32;
        pts_scratch.push([u, v]);
    }

    out.unit_pts = Arc::from(pts_scratch.as_slice());
    out.open_ref_unit_y = if open_ref.is_finite() && open_ref > 0.0 {
        1.0 - clamp_f64((open_ref - lo) / span, 0.0, 1.0) as f32
    } else {
        0.5
    };
}

use std::{
    cell::{Cell, RefCell},
    ops::Range,
    rc::Rc,
    sync::OnceLock,
};

use smol_str::{SmolStr, format_smolstr};

use crate::{
    app::Window,
    color::Color,
    context::UiContext,
    event::PointerButton,
    interaction::{EventPhase, Propagation, RoutedEvent},
    internal::layout_helpers::ls,
    math::{
        LogicalEdges, LogicalPoint, LogicalRect, LogicalSize, clamp_f32, clamp_f64, nn_f32, px,
    },
    style::{Cursor, FontFamilyRole, LayoutStyle, NodeStateStyle, StateStyleTarget, VisualStyle},
    text::shaper::{TextAlign, TextContent, TextOverflow, TextStyle, TextWrap, UnitGlyphMetrics},
    theme::{TextRole, Theme, ThemeConfig, blend_over, wcag_contrast_ratio},
    tree::{FocusPolicy, NodeId},
};

pub const TREEMAP_GUTTER: f32 = 2.0;
pub const TREEMAP_GROUP_GUTTER: f32 = 2.0;
pub const TREEMAP_GROUP_HEADER_H: f32 = 20.0;
pub const TREEMAP_GROUP_PAD_X: f32 = 1.0;
pub const TREEMAP_GROUP_PAD_BOTTOM: f32 = 1.0;
pub const MIN_GROUP_HEADER_W: f32 = 40.0;
pub const MIN_GROUP_BODY_H: f32 = 16.0;
pub const MIN_TITLE_FS: f32 = 8.0;
pub const MAX_TITLE_FS: f32 = 30.0;
pub const MIN_SUBTITLE_FS: f32 = 8.0;
pub const MAX_SUBTITLE_FS: f32 = 18.0;
pub const MIN_DETAIL_FS: f32 = 9.0;
pub const MAX_DETAIL_FS: f32 = 15.0;
pub const TILE_PAD_X: f32 = 4.0;
pub const COMPACT_TILE_PAD_X: f32 = 2.0;
pub const COMPACT_TILE_WIDTH_THRESHOLD: f32 = 56.0;
pub const TILE_PAD_Y: f32 = 3.0;
pub const TILE_LINE_GAP: f32 = 1.0;

#[inline(always)]
pub fn tile_pad_x(rect_width: f32) -> f32 {
    if rect_width.is_finite() && rect_width < COMPACT_TILE_WIDTH_THRESHOLD {
        COMPACT_TILE_PAD_X
    } else {
        TILE_PAD_X
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum TreemapColorValue {
    Diverging {
        normalized: f32,
    },
    Sequential {
        normalized: f32,
    },
    Categorical(usize),
    Solid(Color),
    #[default]
    Neutral,
}

impl TreemapColorValue {
    pub fn diverging(val: f64, clamp_abs: f64) -> Self {
        if !(val.is_finite() && clamp_abs.is_finite() && clamp_abs > 0.0) {
            return Self::Neutral;
        }
        let norm = clamp_f64(val / clamp_abs, -1.0, 1.0) as f32;
        if norm.abs() <= 1e-4 {
            Self::Neutral
        } else {
            Self::Diverging { normalized: norm }
        }
    }

    pub fn sequential(val: f64, clamp_max: f64) -> Self {
        if !(val.is_finite() && clamp_max.is_finite() && clamp_max > 0.0 && val > 0.0) {
            return Self::Neutral;
        }
        let norm = clamp_f64(val / clamp_max, 0.0, 1.0) as f32;
        Self::Sequential { normalized: norm }
    }

    pub fn positive(intensity: f32) -> Self {
        if !(intensity.is_finite() && intensity > 1e-4) {
            Self::Neutral
        } else {
            Self::Diverging {
                normalized: clamp_f32(intensity, 0.0, 1.0),
            }
        }
    }

    pub fn negative(intensity: f32) -> Self {
        if !(intensity.is_finite() && intensity > 1e-4) {
            Self::Neutral
        } else {
            Self::Diverging {
                normalized: -clamp_f32(intensity, 0.0, 1.0),
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TreemapScaleKind {
    Diverging,
    Sequential,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TreemapColorResolver {
    pub neutral: Color,
    pub positive: Color,
    pub negative: Color,
    pub sequential_low: Color,
    pub sequential_high: Color,
    pub categorical: [Color; 6],
}

impl TreemapColorResolver {
    pub const fn default_for_theme(theme: &Theme) -> Self {
        let p = &theme.palette;
        Self {
            neutral: p.control,
            positive: p.market_up,
            negative: p.market_down,
            sequential_low: p.info,
            sequential_high: p.accent,
            categorical: p.chart_series,
        }
    }

    pub const fn with_diverging(mut self, positive: Color, negative: Color) -> Self {
        self.positive = positive;
        self.negative = negative;
        self
    }

    pub const fn with_sequential(mut self, low: Color, high: Color) -> Self {
        self.sequential_low = low;
        self.sequential_high = high;
        self
    }

    pub const fn with_neutral(mut self, neutral: Color) -> Self {
        self.neutral = neutral;
        self
    }

    pub const fn with_categorical(mut self, categorical: [Color; 6]) -> Self {
        self.categorical = categorical;
        self
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TreemapFitMode {
    #[default]
    PruneToFitTitle,
    KeepAllHideOverflowLabels,
}

#[derive(Clone, Debug)]
pub struct TreemapItem {
    pub id: SmolStr,
    pub title: SmolStr,
    pub subtitle: SmolStr,
    pub detail: SmolStr,
    pub weight: f64,
    pub color: TreemapColorValue,
    pub highlighted: bool,
    pub dimmed: bool,
}

#[derive(Clone, Debug)]
pub struct TreemapGroup {
    pub id: SmolStr,
    pub title: SmolStr,
    pub meta: SmolStr,
    pub color: TreemapColorValue,
    pub weight: f64,
    pub items_range: Range<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TreemapLayoutRect {
    pub index: usize,
    pub rect: LogicalRect,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TreemapFittedTile {
    pub index: usize,
    pub rect: LogicalRect,
    pub title_font_size: Option<f32>,
    pub subtitle_font_size: Option<f32>,
    pub detail_font_size: Option<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TreemapFittedGroup {
    pub group_index: usize,
    pub rect: LogicalRect,
    pub show_header: bool,
}

pub type TreemapHoverCallback = Rc<RefCell<dyn FnMut(Option<usize>)>>;
pub type TreemapClickCallback = Rc<RefCell<dyn FnMut(usize)>>;
pub type TreemapContextMenuCallback = Rc<RefCell<dyn FnMut(usize, LogicalPoint)>>;
pub type TreemapGroupClickCallback = Rc<RefCell<dyn FnMut(usize)>>;

#[derive(Default)]
pub struct TreemapCallbacks {
    pub on_hover: Option<TreemapHoverCallback>,
    pub on_click: Option<TreemapClickCallback>,
    pub on_context_menu: Option<TreemapContextMenuCallback>,
    pub on_group_click: Option<TreemapGroupClickCallback>,
}

#[inline(always)]
fn finite_clamp_f32(v: f32, lo: f32, hi: f32, fallback: f32) -> f32 {
    if v.is_finite() {
        clamp_f32(v, lo, hi)
    } else {
        fallback
    }
}

fn lerp_color(a: Color, b: Color, t: f32) -> Color {
    let k = finite_clamp_f32(t, 0.0, 1.0, 0.0);
    let [ar, ag, ab, aa] = a.linear_rgba();
    let [br, bg, bb, ba] = b.linear_rgba();
    Color::from_linear(
        ar + (br - ar) * k,
        ag + (bg - ag) * k,
        ab + (bb - ab) * k,
        aa + (ba - aa) * k,
    )
}

fn resolve_raw_color(
    resolver: &TreemapColorResolver,
    color: TreemapColorValue,
    hover_neutral: Color,
    hover_lift: Color,
    hovered: bool,
) -> Color {
    match color {
        TreemapColorValue::Diverging { normalized } => {
            let t = finite_clamp_f32(normalized, -1.0, 1.0, 0.0);
            if t.abs() <= 1e-4 {
                if hovered {
                    hover_neutral
                } else {
                    resolver.neutral
                }
            } else {
                let hue = if t > 0.0 {
                    resolver.positive
                } else {
                    resolver.negative
                };
                let mag = t.abs().powf(0.75);
                let alpha = if hovered {
                    clamp_f32(0.32 + mag * 0.60, 0.32, 0.92)
                } else {
                    0.18 + mag * 0.60
                };
                hue.with_opacity(alpha)
            }
        }
        TreemapColorValue::Sequential { normalized } => {
            let t = finite_clamp_f32(normalized, 0.0, 1.0, 0.0);
            if t < 0.12 {
                if hovered {
                    hover_neutral
                } else {
                    resolver.neutral
                }
            } else {
                let u = clamp_f32((t - 0.12) / 0.88, 0.0, 1.0);
                let hue = lerp_color(resolver.sequential_low, resolver.sequential_high, u);
                let base_alpha = 0.14 + u * 0.54;
                let alpha = if hovered {
                    clamp_f32(base_alpha + 0.14, 0.28, 0.84)
                } else {
                    base_alpha
                };
                hue.with_opacity(alpha)
            }
        }
        TreemapColorValue::Categorical(idx) => {
            let hue = resolver.categorical[idx % resolver.categorical.len()];
            let alpha = if hovered { 0.54 } else { 0.38 };
            hue.with_opacity(alpha)
        }
        TreemapColorValue::Solid(col) => {
            let base_a = finite_clamp_f32(col.alpha(), 0.0, 1.0, 1.0);
            if hovered {
                if base_a < 0.85 {
                    col.with_opacity(clamp_f32(base_a + 0.12, 0.12, 0.94))
                } else {
                    lerp_color(col.with_opacity(base_a), hover_lift, 0.10)
                }
            } else {
                col.with_opacity(base_a)
            }
        }
        TreemapColorValue::Neutral => {
            if hovered {
                hover_neutral
            } else {
                resolver.neutral
            }
        }
    }
}

fn ensure_wcag_tile_pair(theme: &Theme, mut bg: Color) -> (Color, Color) {
    let p = theme.palette;
    let backdrop = blend_over(p.glass_panel, p.window_backdrop);
    let eff = blend_over(bg, backdrop);
    let cr_light = wcag_contrast_ratio(p.text_primary, eff);
    let cr_dark = wcag_contrast_ratio(p.chart_contrast_ink, eff);
    if cr_light.max(cr_dark) < 4.55 {
        let a = finite_clamp_f32(bg.alpha(), 0.0, 1.0, 1.0);
        if cr_light >= cr_dark || a >= 0.94 {
            bg = bg.with_opacity(clamp_f32(a * 0.72, 0.06, 0.94));
        } else {
            bg = bg.with_opacity(clamp_f32(a * 1.24, 0.06, 0.94));
        }
        let eff_adj = blend_over(bg, backdrop);
        let fg = if wcag_contrast_ratio(p.text_primary, eff_adj)
            >= wcag_contrast_ratio(p.chart_contrast_ink, eff_adj)
        {
            p.text_primary
        } else {
            p.chart_contrast_ink
        };
        return (bg, fg);
    }
    let fg = if cr_light >= cr_dark {
        p.text_primary
    } else {
        p.chart_contrast_ink
    };
    (bg, fg)
}

pub fn resolve_treemap_tile_colors(
    theme: &Theme,
    resolver: &TreemapColorResolver,
    color: TreemapColorValue,
    hovered: bool,
    dimmed: bool,
) -> (Color, Color) {
    let p = theme.palette;
    let raw_bg = resolve_raw_color(resolver, color, p.control_hover, p.text_primary, hovered);

    if dimmed {
        let dim_bg = raw_bg.with_opacity(clamp_f32(raw_bg.alpha() * 0.28, 0.06, 0.26));
        return (dim_bg, p.text_dim);
    }
    ensure_wcag_tile_pair(theme, raw_bg)
}

pub fn treemap_legend_stops(
    resolver: &TreemapColorResolver,
    kind: TreemapScaleKind,
) -> Vec<(f32, Color)> {
    match kind {
        TreemapScaleKind::Diverging => [-1.0_f32, -0.45, 0.0, 0.45, 1.0]
            .into_iter()
            .map(|t| {
                let value = if t.abs() <= 1e-4 {
                    TreemapColorValue::Neutral
                } else {
                    TreemapColorValue::Diverging { normalized: t }
                };
                (
                    t,
                    resolve_raw_color(resolver, value, resolver.neutral, Color::WHITE, false),
                )
            })
            .collect(),
        TreemapScaleKind::Sequential => [0.0_f32, 0.25, 0.5, 0.75, 1.0]
            .into_iter()
            .map(|t| {
                let value = TreemapColorValue::Sequential { normalized: t };
                (
                    t,
                    resolve_raw_color(resolver, value, resolver.neutral, Color::WHITE, false),
                )
            })
            .collect(),
    }
}

fn group_meta_color(
    theme: &Theme,
    resolver: &TreemapColorResolver,
    color: TreemapColorValue,
) -> Color {
    let p = theme.palette;
    match color {
        TreemapColorValue::Diverging { normalized } => {
            let t = finite_clamp_f32(normalized, -1.0, 1.0, 0.0);
            if t > 1e-4 {
                resolver.positive
            } else if t < -1e-4 {
                resolver.negative
            } else {
                p.text_muted
            }
        }
        TreemapColorValue::Sequential { normalized } => {
            let t = finite_clamp_f32(normalized, 0.0, 1.0, 0.0);
            if t >= 0.60 {
                resolver.sequential_high
            } else if t >= 0.25 {
                resolver.sequential_low
            } else {
                p.text_muted
            }
        }
        TreemapColorValue::Categorical(idx) => {
            resolver.categorical[idx % resolver.categorical.len()]
        }
        TreemapColorValue::Solid(col) => col,
        TreemapColorValue::Neutral => p.text_muted,
    }
}

fn squarify_worst(row_sum: f64, a_max: f64, a_min: f64, s: f64) -> f64 {
    let s2 = s * s;
    let sum2 = row_sum * row_sum;
    ((s2 * a_max) / sum2.max(f64::MIN_POSITIVE)).max(sum2 / (s2 * a_min).max(f64::MIN_POSITIVE))
}

#[inline(always)]
fn push_treemap_tile(
    index: usize,
    tx: f64,
    ty: f64,
    tw: f64,
    th: f64,
    clip: [f32; 4],
    gutter: f32,
    out: &mut Vec<TreemapLayoutRect>,
) {
    let [bx0, by0, bx1, by1] = clip;
    let x0 = clamp_f32(tx as f32, bx0, bx1);
    let x1 = clamp_f32((tx + tw) as f32, x0, bx1);
    let y0 = clamp_f32(ty as f32, by0, by1);
    let y1 = clamp_f32((ty + th) as f32, y0, by1);
    let bw = (x1 - x0).max(0.0);
    let bh = (y1 - y0).max(0.0);
    let (gx, gy) = (
        gutter.min((bw - 1.0).max(0.0)),
        gutter.min((bh - 1.0).max(0.0)),
    );
    out.push(TreemapLayoutRect {
        index,
        rect: LogicalRect::new(
            px(x0 + gx * 0.5),
            px(y0 + gy * 0.5),
            px((bw - gx).max(0.0)),
            px((bh - gy).max(0.0)),
        ),
    });
}

const TREEMAP_RECT_EPSILON: f32 = 0.25;

#[derive(Default)]
struct TreemapFlatScratch {
    norm_items: Vec<(usize, f64)>,
    weights: Vec<f64>,
    unit_title_w: Vec<f32>,
}

#[derive(Default)]
pub struct TreemapGroupedScratch {
    flat: TreemapFlatScratch,
    group_candidates: Vec<(usize, f64, usize)>,
    group_weights: Vec<f64>,
    group_indices: Vec<usize>,
    group_valid_counts: Vec<usize>,
    group_rects: Vec<TreemapLayoutRect>,
    group_budgets: Vec<usize>,
    child_indices: Vec<usize>,
    child_sort_buf: Vec<(f64, usize)>,
}

fn rect_close(a: LogicalRect, b: LogicalRect) -> bool {
    (a.origin.x.0 - b.origin.x.0).abs() <= TREEMAP_RECT_EPSILON
        && (a.origin.y.0 - b.origin.y.0).abs() <= TREEMAP_RECT_EPSILON
        && (a.size.width.0 - b.size.width.0).abs() <= TREEMAP_RECT_EPSILON
        && (a.size.height.0 - b.size.height.0).abs() <= TREEMAP_RECT_EPSILON
}

fn compute_treemap_layout_with_scratch(
    weights: &[f64],
    bounds: LogicalRect,
    gutter: f32,
    items: &mut Vec<(usize, f64)>,
    out: &mut Vec<TreemapLayoutRect>,
) {
    out.clear();
    items.clear();
    if !(bounds.is_finite() && bounds.size.width.0 > 1.0 && bounds.size.height.0 > 1.0) {
        return;
    }
    let mut max_w = 0.0f64;
    let mut count = 0usize;
    for &w in weights {
        if w.is_finite() && w > 0.0 {
            if w > max_w {
                max_w = w;
            }
            count += 1;
        }
    }
    if !(max_w.is_finite() && max_w > 0.0) || count == 0 {
        return;
    }
    items.reserve(count);
    let mut total_weight = 0.0f64;
    for (idx, &w) in weights.iter().enumerate() {
        if w.is_finite() && w > 0.0 {
            let wn = (w / max_w).max(1e-15);
            items.push((idx, wn));
            total_weight += wn;
        }
    }
    if !items.is_sorted_by(|a, b| b.1.total_cmp(&a.1).is_le()) {
        items.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    }
    out.reserve(items.len());
    let g = nn_f32(gutter);
    let clip = [
        bounds.origin.x.0,
        bounds.origin.y.0,
        bounds.right().0,
        bounds.bottom().0,
    ];
    let mut rx = f64::from(bounds.origin.x.0);
    let mut ry = f64::from(bounds.origin.y.0);
    let mut rw = f64::from(bounds.size.width.0);
    let mut rh = f64::from(bounds.size.height.0);
    let mut rem_weight = total_weight;
    let mut start = 0usize;
    let n = items.len();
    while start < n {
        if !(rw.is_finite() && rw > 0.0 && rh.is_finite() && rh > 0.0 && rem_weight > 0.0) {
            for &(idx, _) in &items[start..] {
                push_treemap_tile(idx, rx, ry, 0.0, 0.0, clip, g, out);
            }
            break;
        }
        let scale = (rw * rh) / rem_weight;
        let s = rw.min(rh);
        let w0 = items[start].1;
        let a0 = w0 * scale;
        let mut row_w_sum = w0;
        let mut row_a_sum = a0;
        let row_a_max = a0;
        let mut row_a_min = a0;
        let mut cur_worst = squarify_worst(row_a_sum, row_a_max, row_a_min, s);
        let mut end = start + 1;
        while end < n {
            let wi = items[end].1;
            let ai = wi * scale;
            let next_sum = row_a_sum + ai;
            let next_min = row_a_min.min(ai);
            let next_max = row_a_max.max(ai);
            let next_worst = squarify_worst(next_sum, next_max, next_min, s);
            if next_worst <= cur_worst {
                row_w_sum += wi;
                row_a_sum = next_sum;
                row_a_min = next_min;
                cur_worst = next_worst;
                end += 1;
            } else {
                break;
            }
        }
        let is_last_row = end == n;
        let row_frac = if is_last_row {
            1.0
        } else {
            clamp_f64(row_w_sum / rem_weight, 0.0, 1.0)
        };
        if rw >= rh {
            let strip_w = if is_last_row { rw } else { rw * row_frac };
            let row_end_y = ry + rh;
            let mut cy = ry;
            for (pos, &(orig_idx, wk)) in items[start..end].iter().enumerate() {
                let rem_y = (row_end_y - cy).max(0.0);
                let tile_h = if start + pos + 1 == end {
                    rem_y
                } else {
                    clamp_f64(rh * (wk / row_w_sum), 0.0, rem_y)
                };
                push_treemap_tile(orig_idx, rx, cy, strip_w, tile_h, clip, g, out);
                cy += tile_h;
            }
            rx += strip_w;
            rw = (rw - strip_w).max(0.0);
        } else {
            let strip_h = if is_last_row { rh } else { rh * row_frac };
            let row_end_x = rx + rw;
            let mut cx = rx;
            for (pos, &(orig_idx, wk)) in items[start..end].iter().enumerate() {
                let rem_x = (row_end_x - cx).max(0.0);
                let tile_w = if start + pos + 1 == end {
                    rem_x
                } else {
                    clamp_f64(rw * (wk / row_w_sum), 0.0, rem_x)
                };
                push_treemap_tile(orig_idx, cx, ry, tile_w, strip_h, clip, g, out);
                cx += tile_w;
            }
            ry += strip_h;
            rh = (rh - strip_h).max(0.0);
        }
        start = end;
        rem_weight = (rem_weight - row_w_sum).max(0.0);
        if start < n && rem_weight <= 0.0 {
            rem_weight = items[start..].iter().map(|i| i.1).sum();
        }
    }
}

pub fn compute_treemap_layout_into(
    weights: &[f64],
    bounds: LogicalRect,
    gutter: f32,
    out: &mut Vec<TreemapLayoutRect>,
) {
    let mut items = Vec::new();
    compute_treemap_layout_with_scratch(weights, bounds, gutter, &mut items, out);
}

pub fn compute_treemap_layout(
    weights: &[f64],
    bounds: LogicalRect,
    gutter: f32,
) -> Vec<TreemapLayoutRect> {
    let mut out = Vec::new();
    compute_treemap_layout_into(weights, bounds, gutter, &mut out);
    out
}

fn title_metrics() -> &'static UnitGlyphMetrics {
    static METRICS: OnceLock<UnitGlyphMetrics> = OnceLock::new();
    METRICS.get_or_init(|| {
        let mut st = TextStyle::default()
            .with_family_role(FontFamilyRole::Sans)
            .with_weight(700)
            .with_wrap(TextWrap::NoWrap);
        st.line_height = 1.15;
        UnitGlyphMetrics::from_style(&st)
    })
}

fn subtitle_metrics() -> &'static UnitGlyphMetrics {
    static METRICS: OnceLock<UnitGlyphMetrics> = OnceLock::new();
    METRICS.get_or_init(|| {
        let mut st = TextStyle::default()
            .with_family_role(FontFamilyRole::Sans)
            .with_weight(500)
            .with_tabular_nums(true)
            .with_wrap(TextWrap::NoWrap);
        st.line_height = 1.15;
        UnitGlyphMetrics::from_style(&st)
    })
}

fn detail_metrics() -> &'static UnitGlyphMetrics {
    static METRICS: OnceLock<UnitGlyphMetrics> = OnceLock::new();
    METRICS.get_or_init(|| {
        let mut st = TextStyle::default()
            .with_family_role(FontFamilyRole::Sans)
            .with_weight(400)
            .with_tabular_nums(true)
            .with_wrap(TextWrap::NoWrap);
        st.line_height = 1.15;
        UnitGlyphMetrics::from_style(&st)
    })
}

#[inline(always)]
fn tile_avail_space(rect: LogicalRect) -> (f32, f32) {
    let pad_x = tile_pad_x(rect.size.width.0);
    (
        rect.size.width.0 - 2.0 * (pad_x + 1.5),
        rect.size.height.0 - 2.0 * (TILE_PAD_Y + 1.5),
    )
}

#[inline(always)]
fn tile_avail_if_title_fits(
    rect: LogicalRect,
    title: &str,
    unit_title_w: f32,
    t_metrics: &UnitGlyphMetrics,
) -> Option<(f32, f32)> {
    if title.is_empty() {
        return None;
    }
    let (avail_w, avail_h) = tile_avail_space(rect);
    if !(avail_w.is_finite() && avail_h.is_finite() && avail_w > 0.0 && avail_h > 0.0) {
        return None;
    }
    let (req_w, req_h) = t_metrics.measure_size(unit_title_w, MIN_TITLE_FS);
    (avail_w >= req_w && avail_h >= req_h).then_some((avail_w, avail_h))
}

#[inline(always)]
fn fit_tile_typography(
    index: usize,
    rect: LogicalRect,
    item: &TreemapItem,
    unit_title_w: f32,
    total_area: f32,
    t_metrics: &UnitGlyphMetrics,
    s_metrics: &UnitGlyphMetrics,
    d_metrics: &UnitGlyphMetrics,
) -> TreemapFittedTile {
    let Some((avail_w, avail_h)) =
        tile_avail_if_title_fits(rect, &item.title, unit_title_w, t_metrics)
    else {
        return TreemapFittedTile {
            index,
            rect,
            title_font_size: None,
            subtitle_font_size: None,
            detail_font_size: None,
        };
    };
    let title_lh = t_metrics.line_height_per_px();
    let area_fs = clamp_f32(
        (rect.size.width.0 * rect.size.height.0 / total_area).sqrt() * 56.0,
        MIN_TITLE_FS,
        MAX_TITLE_FS,
    );
    let fit_fs = ((avail_w - 0.5) / unit_title_w.max(1e-4)).min((avail_h - 0.5) / title_lh);
    let title_fs = clamp_f32(area_fs.min(fit_fs).floor(), MIN_TITLE_FS, MAX_TITLE_FS);

    let mut title_h = 0.0f32;
    let mut sub_h = 0.0f32;
    let subtitle_font_size = if !item.subtitle.is_empty() {
        let sub_cand = clamp_f32((title_fs * 0.76).floor(), MIN_SUBTITLE_FS, MAX_SUBTITLE_FS);
        let unit_sub_w = s_metrics.measure_unit_width(&item.subtitle);
        let (sw, sh) = s_metrics.measure_size(unit_sub_w, sub_cand);
        let (_, th) = t_metrics.measure_size(unit_title_w, title_fs);
        title_h = th;
        sub_h = sh;
        (avail_w >= sw && avail_h >= th + sh + TILE_LINE_GAP).then_some(sub_cand)
    } else {
        None
    };

    let detail_font_size = if let Some(sub_fs) = subtitle_font_size
        && sub_fs >= MIN_DETAIL_FS
        && !item.detail.is_empty()
    {
        let det_cand = clamp_f32((sub_fs * 0.88).floor(), MIN_DETAIL_FS, MAX_DETAIL_FS);
        let unit_det_w = d_metrics.measure_unit_width(&item.detail);
        let (dw, dh) = d_metrics.measure_size(unit_det_w, det_cand);
        (avail_w >= dw && avail_h >= title_h + sub_h + dh + 2.0 * TILE_LINE_GAP).then_some(det_cand)
    } else {
        None
    };

    TreemapFittedTile {
        index,
        rect,
        title_font_size: Some(title_fs),
        subtitle_font_size,
        detail_font_size,
    }
}

fn fit_treemap_flat_with_scratch(
    items: &[TreemapItem],
    bounds: LogicalRect,
    gutter: f32,
    max_tiles: usize,
    fit_mode: TreemapFitMode,
    fit_scratch: &mut TreemapFlatScratch,
    scratch: &mut Vec<TreemapLayoutRect>,
    out: &mut Vec<TreemapFittedTile>,
) {
    out.clear();
    if !(bounds.is_finite() && bounds.size.width.0 > 1.0 && bounds.size.height.0 > 1.0) {
        return;
    }
    let limit = items
        .iter()
        .take(max_tiles)
        .take_while(|i| i.weight.is_finite() && i.weight > 0.0)
        .count();
    if limit == 0 {
        return;
    }
    let t_metrics = title_metrics();
    let s_metrics = subtitle_metrics();
    let d_metrics = detail_metrics();
    fit_scratch.weights.clear();
    fit_scratch.unit_title_w.clear();
    fit_scratch.weights.reserve(limit);
    fit_scratch.unit_title_w.reserve(limit);
    for item in &items[..limit] {
        fit_scratch.weights.push(item.weight);
        fit_scratch
            .unit_title_w
            .push(t_metrics.measure_unit_width(&item.title));
    }
    let total_area = (bounds.size.width.0 * bounds.size.height.0).max(1.0);

    match fit_mode {
        TreemapFitMode::KeepAllHideOverflowLabels => {
            compute_treemap_layout_with_scratch(
                &fit_scratch.weights[..limit],
                bounds,
                gutter,
                &mut fit_scratch.norm_items,
                scratch,
            );
            out.reserve(scratch.len());
            for lr in scratch.iter() {
                out.push(fit_tile_typography(
                    lr.index,
                    lr.rect,
                    &items[lr.index],
                    fit_scratch.unit_title_w[lr.index],
                    total_area,
                    t_metrics,
                    s_metrics,
                    d_metrics,
                ));
            }
        }
        TreemapFitMode::PruneToFitTitle => {
            for k in (1..=limit).rev() {
                compute_treemap_layout_with_scratch(
                    &fit_scratch.weights[..k],
                    bounds,
                    gutter,
                    &mut fit_scratch.norm_items,
                    scratch,
                );
                let all_fit = !scratch.is_empty()
                    && scratch.iter().all(|lr| {
                        tile_avail_if_title_fits(
                            lr.rect,
                            &items[lr.index].title,
                            fit_scratch.unit_title_w[lr.index],
                            t_metrics,
                        )
                        .is_some()
                    });
                if !all_fit {
                    continue;
                }
                out.reserve(k);
                for lr in scratch.iter() {
                    out.push(fit_tile_typography(
                        lr.index,
                        lr.rect,
                        &items[lr.index],
                        fit_scratch.unit_title_w[lr.index],
                        total_area,
                        t_metrics,
                        s_metrics,
                        d_metrics,
                    ));
                }
                return;
            }
        }
    }
}

pub fn fit_treemap_top_k(
    items: &[TreemapItem],
    bounds: LogicalRect,
    gutter: f32,
    max_tiles: usize,
    scratch: &mut Vec<TreemapLayoutRect>,
    out: &mut Vec<TreemapFittedTile>,
) {
    let mut fit_scratch = TreemapFlatScratch::default();
    fit_treemap_flat_with_scratch(
        items,
        bounds,
        gutter,
        max_tiles,
        TreemapFitMode::PruneToFitTitle,
        &mut fit_scratch,
        scratch,
        out,
    );
}

pub fn fit_grouped_treemap_with_scratch(
    items: &[TreemapItem],
    groups: &[TreemapGroup],
    bounds: LogicalRect,
    max_tiles: usize,
    fit_mode: TreemapFitMode,
    fit_scratch: &mut TreemapGroupedScratch,
    scratch: &mut Vec<TreemapLayoutRect>,
    out_groups: &mut Vec<TreemapFittedGroup>,
    out_tiles: &mut Vec<TreemapFittedTile>,
) {
    out_groups.clear();
    out_tiles.clear();
    if !(bounds.is_finite() && bounds.size.width.0 > 1.0 && bounds.size.height.0 > 1.0)
        || groups.is_empty()
        || items.is_empty()
        || max_tiles == 0
    {
        return;
    }

    fit_scratch.group_candidates.clear();
    for (g_idx, group) in groups.iter().enumerate() {
        let start = group.items_range.start.min(items.len());
        let end = group.items_range.end.min(items.len());
        if start >= end || !(group.weight.is_finite() && group.weight > 0.0) {
            continue;
        }
        let valid_count = items[start..end]
            .iter()
            .filter(|item| item.weight.is_finite() && item.weight > 0.0)
            .count();
        if valid_count == 0 {
            continue;
        }
        fit_scratch
            .group_candidates
            .push((g_idx, group.weight, valid_count));
    }
    if fit_scratch.group_candidates.is_empty() {
        return;
    }
    if fit_scratch.group_candidates.len() > max_tiles {
        fit_scratch
            .group_candidates
            .sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        fit_scratch.group_candidates.truncate(max_tiles);
    }

    fit_scratch.group_weights.clear();
    fit_scratch.group_indices.clear();
    fit_scratch.group_valid_counts.clear();
    let cand_len = fit_scratch.group_candidates.len();
    fit_scratch.group_weights.reserve(cand_len);
    fit_scratch.group_indices.reserve(cand_len);
    fit_scratch.group_valid_counts.reserve(cand_len);
    for &(g_idx, weight, valid_count) in &fit_scratch.group_candidates {
        fit_scratch.group_indices.push(g_idx);
        fit_scratch.group_weights.push(weight);
        fit_scratch.group_valid_counts.push(valid_count);
    }

    compute_treemap_layout_with_scratch(
        &fit_scratch.group_weights,
        bounds,
        TREEMAP_GROUP_GUTTER,
        &mut fit_scratch.flat.norm_items,
        &mut fit_scratch.group_rects,
    );

    let n_rects = fit_scratch.group_rects.len();
    fit_scratch.group_budgets.clear();
    let total_valid: usize = fit_scratch
        .group_rects
        .iter()
        .map(|glr| fit_scratch.group_valid_counts[glr.index])
        .sum();
    if total_valid <= max_tiles {
        fit_scratch.group_budgets.reserve(n_rects);
        for glr in &fit_scratch.group_rects {
            fit_scratch
                .group_budgets
                .push(fit_scratch.group_valid_counts[glr.index]);
        }
    } else {
        fit_scratch.group_budgets.resize(n_rects, 1);
        let mut rem = max_tiles.saturating_sub(n_rects);
        let mut total_gw = 0.0f64;
        for (i, glr) in fit_scratch.group_rects.iter().enumerate() {
            if fit_scratch.group_budgets[i] < fit_scratch.group_valid_counts[glr.index] {
                total_gw += fit_scratch.group_weights[glr.index];
            }
        }
        if total_gw.is_finite() && total_gw > 0.0 && rem > 0 {
            let base_rem = rem as f64;
            for (i, glr) in fit_scratch.group_rects.iter().enumerate() {
                let cap = fit_scratch.group_valid_counts[glr.index];
                if fit_scratch.group_budgets[i] >= cap {
                    continue;
                }
                let share = ((base_rem * (fit_scratch.group_weights[glr.index] / total_gw)).floor()
                    as usize)
                    .min(cap - fit_scratch.group_budgets[i])
                    .min(rem);
                fit_scratch.group_budgets[i] += share;
                rem -= share;
            }
        }
        while rem > 0 {
            let mut progressed = false;
            for (i, glr) in fit_scratch.group_rects.iter().enumerate() {
                if rem == 0 {
                    break;
                }
                if fit_scratch.group_budgets[i] < fit_scratch.group_valid_counts[glr.index] {
                    fit_scratch.group_budgets[i] += 1;
                    rem -= 1;
                    progressed = true;
                }
            }
            if !progressed {
                break;
            }
        }
    }

    let t_metrics = title_metrics();
    let s_metrics = subtitle_metrics();
    let d_metrics = detail_metrics();
    let total_area = (bounds.size.width.0 * bounds.size.height.0).max(1.0);

    out_groups.reserve(n_rects);
    for i in 0..n_rects {
        let budget = fit_scratch.group_budgets[i];
        if budget == 0 {
            continue;
        }
        let glr = fit_scratch.group_rects[i];
        let g_idx = fit_scratch.group_indices[glr.index];
        let r = glr.rect;
        if !(r.size.width.0 > 1.0 && r.size.height.0 > 1.0) {
            continue;
        }
        let show_header = r.size.width.0 >= MIN_GROUP_HEADER_W
            && r.size.height.0 >= TREEMAP_GROUP_HEADER_H + MIN_GROUP_BODY_H;

        let child_bounds = if show_header {
            let cw = (r.size.width.0 - 2.0 * TREEMAP_GROUP_PAD_X).max(0.0);
            let ch = (r.size.height.0 - TREEMAP_GROUP_HEADER_H - TREEMAP_GROUP_PAD_BOTTOM).max(0.0);
            LogicalRect::new(
                px(r.origin.x.0 + TREEMAP_GROUP_PAD_X),
                px(r.origin.y.0 + TREEMAP_GROUP_HEADER_H),
                px(cw),
                px(ch),
            )
        } else {
            r
        };

        let group = &groups[g_idx];
        let start = group.items_range.start.min(items.len());
        let end = group.items_range.end.min(items.len());
        let valid_count = fit_scratch.group_valid_counts[glr.index];
        fit_scratch.flat.weights.clear();
        fit_scratch.child_indices.clear();
        if valid_count <= budget {
            let mut prev_w = f64::INFINITY;
            let mut sorted_desc = true;
            for (offset, item) in items[start..end].iter().enumerate() {
                if item.weight.is_finite() && item.weight > 0.0 {
                    if item.weight > prev_w {
                        sorted_desc = false;
                    }
                    prev_w = item.weight;
                    fit_scratch.flat.weights.push(item.weight);
                    fit_scratch.child_indices.push(start + offset);
                }
            }
            if !sorted_desc && fit_mode == TreemapFitMode::PruneToFitTitle {
                fit_scratch.child_sort_buf.clear();
                for (&w, &idx) in fit_scratch
                    .flat
                    .weights
                    .iter()
                    .zip(fit_scratch.child_indices.iter())
                {
                    fit_scratch.child_sort_buf.push((w, idx));
                }
                fit_scratch
                    .child_sort_buf
                    .sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
                fit_scratch.flat.weights.clear();
                fit_scratch.child_indices.clear();
                for &(w, idx) in &fit_scratch.child_sort_buf {
                    fit_scratch.flat.weights.push(w);
                    fit_scratch.child_indices.push(idx);
                }
            }
        } else {
            fit_scratch.child_sort_buf.clear();
            for (offset, item) in items[start..end].iter().enumerate() {
                if item.weight.is_finite() && item.weight > 0.0 {
                    fit_scratch
                        .child_sort_buf
                        .push((item.weight, start + offset));
                }
            }
            fit_scratch
                .child_sort_buf
                .sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            for &(w, idx) in fit_scratch.child_sort_buf.iter().take(budget) {
                fit_scratch.flat.weights.push(w);
                fit_scratch.child_indices.push(idx);
            }
        }

        match fit_mode {
            TreemapFitMode::KeepAllHideOverflowLabels => {
                out_groups.push(TreemapFittedGroup {
                    group_index: g_idx,
                    rect: r,
                    show_header,
                });
                compute_treemap_layout_with_scratch(
                    &fit_scratch.flat.weights,
                    child_bounds,
                    TREEMAP_GUTTER,
                    &mut fit_scratch.flat.norm_items,
                    scratch,
                );
                out_tiles.reserve(scratch.len());
                for lr in scratch.iter() {
                    let global_idx = fit_scratch.child_indices[lr.index];
                    let item = &items[global_idx];
                    let unit_tw = t_metrics.measure_unit_width(&item.title);
                    out_tiles.push(fit_tile_typography(
                        global_idx, lr.rect, item, unit_tw, total_area, t_metrics, s_metrics,
                        d_metrics,
                    ));
                }
            }
            TreemapFitMode::PruneToFitTitle => {
                let group_limit = fit_scratch.flat.weights.len();
                fit_scratch.flat.unit_title_w.clear();
                fit_scratch.flat.unit_title_w.reserve(group_limit);
                for &global_idx in &fit_scratch.child_indices {
                    fit_scratch
                        .flat
                        .unit_title_w
                        .push(t_metrics.measure_unit_width(&items[global_idx].title));
                }
                for k in (1..=group_limit).rev() {
                    compute_treemap_layout_with_scratch(
                        &fit_scratch.flat.weights[..k],
                        child_bounds,
                        TREEMAP_GUTTER,
                        &mut fit_scratch.flat.norm_items,
                        scratch,
                    );
                    let all_fit = !scratch.is_empty()
                        && scratch.iter().all(|lr| {
                            let global_idx = fit_scratch.child_indices[lr.index];
                            tile_avail_if_title_fits(
                                lr.rect,
                                &items[global_idx].title,
                                fit_scratch.flat.unit_title_w[lr.index],
                                t_metrics,
                            )
                            .is_some()
                        });
                    if !all_fit {
                        continue;
                    }
                    out_groups.push(TreemapFittedGroup {
                        group_index: g_idx,
                        rect: r,
                        show_header,
                    });
                    out_tiles.reserve(scratch.len());
                    for lr in scratch.iter() {
                        let global_idx = fit_scratch.child_indices[lr.index];
                        out_tiles.push(fit_tile_typography(
                            global_idx,
                            lr.rect,
                            &items[global_idx],
                            fit_scratch.flat.unit_title_w[lr.index],
                            total_area,
                            t_metrics,
                            s_metrics,
                            d_metrics,
                        ));
                    }
                    break;
                }
            }
        }
    }
}

pub fn fit_grouped_treemap(
    items: &[TreemapItem],
    groups: &[TreemapGroup],
    bounds: LogicalRect,
    max_tiles: usize,
    out_groups: &mut Vec<TreemapFittedGroup>,
    out_tiles: &mut Vec<TreemapFittedTile>,
) {
    fit_grouped_treemap_with_mode(
        items,
        groups,
        bounds,
        max_tiles,
        TreemapFitMode::PruneToFitTitle,
        out_groups,
        out_tiles,
    );
}

pub fn fit_grouped_treemap_with_mode(
    items: &[TreemapItem],
    groups: &[TreemapGroup],
    bounds: LogicalRect,
    max_tiles: usize,
    fit_mode: TreemapFitMode,
    out_groups: &mut Vec<TreemapFittedGroup>,
    out_tiles: &mut Vec<TreemapFittedTile>,
) {
    let mut fit_scratch = TreemapGroupedScratch::default();
    let mut scratch = Vec::new();
    fit_grouped_treemap_with_scratch(
        items,
        groups,
        bounds,
        max_tiles,
        fit_mode,
        &mut fit_scratch,
        &mut scratch,
        out_groups,
        out_tiles,
    );
}

fn make_title_style(fs: f32, color: Color) -> TextStyle {
    let mut st = TextStyle::default()
        .with_family_role(FontFamilyRole::Sans)
        .with_size(px(fs))
        .with_weight(700)
        .with_color(color)
        .with_wrap(TextWrap::NoWrap)
        .with_overflow(TextOverflow::Clip)
        .with_max_lines(Some(1));
    st.line_height = 1.15;
    st
}

fn make_subtitle_style(fs: f32, color: Color) -> TextStyle {
    let mut st = TextStyle::default()
        .with_family_role(FontFamilyRole::Sans)
        .with_size(px(fs))
        .with_weight(500)
        .with_color(color)
        .with_tabular_nums(true)
        .with_wrap(TextWrap::NoWrap)
        .with_overflow(TextOverflow::Clip)
        .with_max_lines(Some(1));
    st.line_height = 1.15;
    st
}

fn make_detail_style(fs: f32, color: Color) -> TextStyle {
    let mut st = TextStyle::default()
        .with_family_role(FontFamilyRole::Sans)
        .with_size(px(fs))
        .with_weight(400)
        .with_color(color)
        .with_tabular_nums(true)
        .with_wrap(TextWrap::NoWrap)
        .with_overflow(TextOverflow::Clip)
        .with_max_lines(Some(1));
    st.line_height = 1.15;
    st
}

fn tile_visual_parts(
    theme: &Theme,
    resolver: &TreemapColorResolver,
    color: TreemapColorValue,
    hovered: bool,
    highlighted: bool,
    dimmed: bool,
    rect: LogicalRect,
) -> (Color, Color, f32, Color, f32) {
    let p = theme.palette;
    let (bg, fg) = resolve_treemap_tile_colors(theme, resolver, color, hovered, dimmed);
    let (border_w, border_color) = if hovered {
        (1.5, p.text_primary)
    } else if highlighted {
        (1.5, p.accent)
    } else {
        (1.0, p.divider)
    };
    let radius = clamp_f32(
        rect.size.width.0.min(rect.size.height.0) * 0.2,
        0.0,
        theme.radius.base.0,
    );
    (bg, fg, border_w, border_color, radius)
}

fn tile_layout(rect: LogicalRect) -> LayoutStyle {
    ls().column()
        .absolute()
        .inset_xy(rect.origin.x, rect.origin.y)
        .size(rect.size.width, rect.size.height)
        .padding(LogicalEdges::xy(
            px(tile_pad_x(rect.size.width.0)),
            px(TILE_PAD_Y),
        ))
        .gap(px(0.0), px(TILE_LINE_GAP))
        .align_center()
        .justify_center()
        .overflow_hidden()
}

fn tile_visual(bg: Color, border_w: f32, border_color: Color, radius: f32) -> VisualStyle {
    VisualStyle::default()
        .with_background(bg)
        .with_border(px(border_w), border_color)
        .with_radius(px(radius))
}

fn group_frame_layout(rect: LogicalRect) -> LayoutStyle {
    ls().column()
        .absolute()
        .inset_xy(rect.origin.x, rect.origin.y)
        .size(rect.size.width, rect.size.height)
        .overflow_hidden()
}

fn group_header_layout(visible: bool) -> LayoutStyle {
    if visible {
        ls().row()
            .width_percent(1.0)
            .height(px(TREEMAP_GROUP_HEADER_H))
            .flex_shrink(0.0)
            .padding(LogicalEdges::xy(px(4.0), px(0.0)))
            .align_center()
            .justify_between()
            .gap(px(4.0), px(0.0))
            .overflow_hidden()
    } else {
        ls().display_none()
    }
}

fn group_title_style(theme: &Theme) -> TextStyle {
    let mut st = theme.text_style(TextRole::CompactLabel, theme.palette.text_secondary);
    st.wrap = TextWrap::NoWrap;
    st.overflow = TextOverflow::Ellipsis;
    st.max_lines = Some(1);
    st
}

fn group_meta_style(theme: &Theme, color: Color) -> TextStyle {
    let mut st = theme.text_style(TextRole::CompactLabel, color).tabular();
    st.align = TextAlign::End;
    st.wrap = TextWrap::NoWrap;
    st.overflow = TextOverflow::Clip;
    st.max_lines = Some(1);
    st
}

fn format_tile_a11y(item: &TreemapItem) -> SmolStr {
    if item.detail.is_empty() {
        format_smolstr!("{} {}", item.title, item.subtitle)
    } else {
        format_smolstr!("{} {} {}", item.title, item.subtitle, item.detail)
    }
}

struct TreemapSlot {
    tile_node: NodeId,
    title_node: NodeId,
    subtitle_node: NodeId,
    detail_node: NodeId,
    bound_index: Rc<Cell<Option<usize>>>,
    hidden: bool,
    rect: LogicalRect,
    bg: Color,
    fg: Color,
    border_w: f32,
    border_color: Color,
    radius: f32,
    color: TreemapColorValue,
    resolver: TreemapColorResolver,
    hovered: bool,
    highlighted: bool,
    dimmed: bool,
    theme_config: ThemeConfig,
    title: SmolStr,
    title_fs: Option<f32>,
    title_color: Color,
    subtitle: SmolStr,
    subtitle_fs: Option<f32>,
    subtitle_color: Color,
    detail: SmolStr,
    detail_fs: Option<f32>,
    detail_color: Color,
    a11y_label: SmolStr,
    a11y_dirty: bool,
}

struct TreemapGroupSlot {
    frame_node: NodeId,
    header_node: NodeId,
    title_node: NodeId,
    meta_node: NodeId,
    bound_group_index: Rc<Cell<Option<usize>>>,
    hidden: bool,
    rect: LogicalRect,
    show_header: bool,
    bg: Color,
    border_color: Color,
    title: SmolStr,
    meta: SmolStr,
    meta_color: Color,
}

#[derive(Clone, PartialEq)]
struct CachedGroupSig {
    norm_weight: f64,
    start: usize,
    end: usize,
}

pub struct TreemapPool {
    root: NodeId,
    groups_layer: NodeId,
    tiles_layer: NodeId,
    slots: Vec<TreemapSlot>,
    group_slots: Vec<TreemapGroupSlot>,
    fit_scratch: TreemapGroupedScratch,
    layout_scratch: Vec<TreemapLayoutRect>,
    fitted: Vec<TreemapFittedTile>,
    fitted_groups: Vec<TreemapFittedGroup>,
    cached_valid: bool,
    cached_size: LogicalSize,
    cached_max_tiles: usize,
    cached_fit_mode: TreemapFitMode,
    cached_norm_weights: Vec<f64>,
    cached_titles: Vec<SmolStr>,
    cached_sub_lens: Vec<usize>,
    cached_det_lens: Vec<usize>,
    cached_groups: Vec<CachedGroupSig>,
    custom_resolver: Option<TreemapColorResolver>,
    hovered_index: Option<usize>,
    visible_count: usize,
    visible_group_count: usize,
    visible: bool,
    callbacks: TreemapCallbacks,
}

impl TreemapPool {
    pub fn mount(ctx: &mut UiContext<'_>, parent: NodeId, callbacks: TreemapCallbacks) -> Self {
        let root = ctx.mount_box_plain(parent, ls().relative().fill().overflow_hidden());
        ctx.set_a11y(root, accesskit::Role::Group, "treemap", None);
        let groups_layer =
            ctx.mount_box_plain(root, ls().absolute().inset_xy(px(0.0), px(0.0)).fill());
        ctx.set_pointer_transparent(groups_layer);
        let tiles_layer =
            ctx.mount_box_plain(root, ls().absolute().inset_xy(px(0.0), px(0.0)).fill());
        ctx.set_pointer_transparent(tiles_layer);
        Self {
            root,
            groups_layer,
            tiles_layer,
            slots: Vec::new(),
            group_slots: Vec::new(),
            fit_scratch: TreemapGroupedScratch::default(),
            layout_scratch: Vec::new(),
            fitted: Vec::new(),
            fitted_groups: Vec::new(),
            cached_valid: false,
            cached_size: LogicalSize::ZERO,
            cached_max_tiles: 0,
            cached_fit_mode: TreemapFitMode::PruneToFitTitle,
            cached_norm_weights: Vec::new(),
            cached_titles: Vec::new(),
            cached_sub_lens: Vec::new(),
            cached_det_lens: Vec::new(),
            cached_groups: Vec::new(),
            custom_resolver: None,
            hovered_index: None,
            visible_count: 0,
            visible_group_count: 0,
            visible: true,
            callbacks,
        }
    }

    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn groups_layer(&self) -> NodeId {
        self.groups_layer
    }

    pub const fn tiles_layer(&self) -> NodeId {
        self.tiles_layer
    }

    pub fn fitted(&self) -> &[TreemapFittedTile] {
        &self.fitted
    }

    pub fn fitted_groups(&self) -> &[TreemapFittedGroup] {
        &self.fitted_groups
    }

    pub fn set_resolver(&mut self, resolver: Option<TreemapColorResolver>) {
        self.custom_resolver = resolver;
    }

    pub fn resolver_for_theme(&self, theme: &Theme) -> TreemapColorResolver {
        self.custom_resolver
            .unwrap_or_else(|| TreemapColorResolver::default_for_theme(theme))
    }

    pub fn group_header_node(&self, group_index: usize) -> Option<NodeId> {
        for slot_idx in 0..self.visible_group_count {
            let fg = self.fitted_groups[slot_idx];
            if fg.group_index == group_index && fg.show_header {
                return Some(self.group_slots[slot_idx].header_node);
            }
        }
        None
    }

    fn can_reuse_fitted(
        &self,
        items: &[TreemapItem],
        groups: &[TreemapGroup],
        size: LogicalSize,
        max_tiles: usize,
        fit_mode: TreemapFitMode,
    ) -> bool {
        if !self.cached_valid
            || self.cached_max_tiles != max_tiles
            || self.cached_fit_mode != fit_mode
            || !(size.width.0.is_finite() && size.height.0.is_finite())
            || (self.cached_size.width.0 - size.width.0).abs() > TREEMAP_RECT_EPSILON
            || (self.cached_size.height.0 - size.height.0).abs() > TREEMAP_RECT_EPSILON
        {
            return false;
        }
        let max_dim = f64::from(size.width.0.max(size.height.0).max(1.0));
        let weight_tol = (0.20 / max_dim).min(1e-3);

        if !groups.is_empty() {
            if groups.len() != self.cached_groups.len() {
                return false;
            }
            let total_gw: f64 = groups
                .iter()
                .filter(|g| g.weight.is_finite() && g.weight > 0.0)
                .map(|g| g.weight)
                .sum();
            if !(total_gw.is_finite() && total_gw > 0.0) {
                return false;
            }
            let mut cursor = 0usize;
            for (g, cg) in groups.iter().zip(self.cached_groups.iter()) {
                let start = g.items_range.start.min(items.len());
                let end = g.items_range.end.min(items.len());
                let norm = if g.weight.is_finite() && g.weight > 0.0 {
                    g.weight / total_gw
                } else {
                    0.0
                };
                if (norm - cg.norm_weight).abs() > weight_tol || start != cg.start || end != cg.end
                {
                    return false;
                }
                if start >= end {
                    continue;
                }
                let group_item_w: f64 = items[start..end]
                    .iter()
                    .filter(|i| i.weight.is_finite() && i.weight > 0.0)
                    .map(|i| i.weight)
                    .sum();
                let inv_group_w = if group_item_w.is_finite() && group_item_w > 0.0 {
                    1.0 / group_item_w
                } else {
                    0.0
                };
                for item in &items[start..end] {
                    if cursor >= self.cached_norm_weights.len() {
                        return false;
                    }
                    let inorm = if item.weight.is_finite() && item.weight > 0.0 {
                        item.weight * inv_group_w
                    } else {
                        0.0
                    };
                    if (inorm - self.cached_norm_weights[cursor]).abs() > weight_tol
                        || item.title != self.cached_titles[cursor]
                        || item.subtitle.len() != self.cached_sub_lens[cursor]
                        || item.detail.len() != self.cached_det_lens[cursor]
                    {
                        return false;
                    }
                    cursor += 1;
                }
            }
            return cursor == self.cached_norm_weights.len();
        }

        if !self.cached_groups.is_empty() {
            return false;
        }
        let limit = items
            .iter()
            .take(max_tiles)
            .take_while(|i| i.weight.is_finite() && i.weight > 0.0)
            .count();
        if limit != self.cached_norm_weights.len() {
            return false;
        }
        if limit == 0 {
            return true;
        }
        let total_w: f64 = items[..limit].iter().map(|i| i.weight).sum();
        if !(total_w.is_finite() && total_w > 0.0) {
            return false;
        }
        for (i, item) in items[..limit].iter().enumerate() {
            let norm = item.weight / total_w;
            if (norm - self.cached_norm_weights[i]).abs() > weight_tol
                || item.title != self.cached_titles[i]
                || item.subtitle.len() != self.cached_sub_lens[i]
                || item.detail.len() != self.cached_det_lens[i]
            {
                return false;
            }
        }
        true
    }

    fn store_fit_cache(
        &mut self,
        items: &[TreemapItem],
        groups: &[TreemapGroup],
        size: LogicalSize,
        max_tiles: usize,
        fit_mode: TreemapFitMode,
    ) {
        self.cached_valid = size.width.0.is_finite() && size.height.0.is_finite();
        self.cached_size = size;
        self.cached_max_tiles = max_tiles;
        self.cached_fit_mode = fit_mode;
        self.cached_norm_weights.clear();
        self.cached_titles.clear();
        self.cached_sub_lens.clear();
        self.cached_det_lens.clear();
        self.cached_groups.clear();

        if !groups.is_empty() {
            let total_gw: f64 = groups
                .iter()
                .filter(|g| g.weight.is_finite() && g.weight > 0.0)
                .map(|g| g.weight)
                .sum();
            if !(total_gw.is_finite() && total_gw > 0.0) {
                self.cached_valid = false;
                return;
            }
            self.cached_groups.reserve(groups.len());
            for g in groups {
                let start = g.items_range.start.min(items.len());
                let end = g.items_range.end.min(items.len());
                let norm_weight = if g.weight.is_finite() && g.weight > 0.0 {
                    g.weight / total_gw
                } else {
                    0.0
                };
                self.cached_groups.push(CachedGroupSig {
                    norm_weight,
                    start,
                    end,
                });
                if start >= end {
                    continue;
                }
                let group_item_w: f64 = items[start..end]
                    .iter()
                    .filter(|i| i.weight.is_finite() && i.weight > 0.0)
                    .map(|i| i.weight)
                    .sum();
                let inv_group_w = if group_item_w.is_finite() && group_item_w > 0.0 {
                    1.0 / group_item_w
                } else {
                    0.0
                };
                for item in &items[start..end] {
                    let norm = if item.weight.is_finite() && item.weight > 0.0 {
                        item.weight * inv_group_w
                    } else {
                        0.0
                    };
                    self.cached_norm_weights.push(norm);
                    self.cached_titles.push(item.title.clone());
                    self.cached_sub_lens.push(item.subtitle.len());
                    self.cached_det_lens.push(item.detail.len());
                }
            }
            return;
        }

        let limit = items
            .iter()
            .take(max_tiles)
            .take_while(|i| i.weight.is_finite() && i.weight > 0.0)
            .count();
        if limit == 0 {
            return;
        }
        let total_w: f64 = items[..limit].iter().map(|i| i.weight).sum();
        if !(total_w.is_finite() && total_w > 0.0) {
            self.cached_valid = false;
            return;
        }
        self.cached_norm_weights.reserve(limit);
        self.cached_titles.reserve(limit);
        self.cached_sub_lens.reserve(limit);
        self.cached_det_lens.reserve(limit);
        for item in &items[..limit] {
            self.cached_norm_weights.push(item.weight / total_w);
            self.cached_titles.push(item.title.clone());
            self.cached_sub_lens.push(item.subtitle.len());
            self.cached_det_lens.push(item.detail.len());
        }
    }

    pub fn sync(
        &mut self,
        ctx: &mut UiContext<'_>,
        items: &[TreemapItem],
        size: LogicalSize,
        max_tiles: usize,
        hovered: Option<usize>,
    ) -> &[TreemapFittedTile] {
        self.sync_with_mode(
            ctx,
            items,
            &[],
            size,
            max_tiles,
            TreemapFitMode::PruneToFitTitle,
            hovered,
        )
    }

    pub fn sync_with_mode(
        &mut self,
        ctx: &mut UiContext<'_>,
        items: &[TreemapItem],
        groups: &[TreemapGroup],
        size: LogicalSize,
        max_tiles: usize,
        fit_mode: TreemapFitMode,
        hovered: Option<usize>,
    ) -> &[TreemapFittedTile] {
        let resolver = self.resolver_for_theme(&ctx.theme);
        self.sync_with_resolver(
            ctx, items, groups, size, max_tiles, fit_mode, hovered, &resolver,
        )
    }

    pub fn sync_with_resolver(
        &mut self,
        ctx: &mut UiContext<'_>,
        items: &[TreemapItem],
        groups: &[TreemapGroup],
        size: LogicalSize,
        max_tiles: usize,
        fit_mode: TreemapFitMode,
        hovered: Option<usize>,
        resolver: &TreemapColorResolver,
    ) -> &[TreemapFittedTile] {
        if !self.can_reuse_fitted(items, groups, size, max_tiles, fit_mode) {
            let bounds = LogicalRect::new(px(0.0), px(0.0), size.width, size.height);
            if groups.is_empty() {
                self.fitted_groups.clear();
                fit_treemap_flat_with_scratch(
                    items,
                    bounds,
                    TREEMAP_GUTTER,
                    max_tiles,
                    fit_mode,
                    &mut self.fit_scratch.flat,
                    &mut self.layout_scratch,
                    &mut self.fitted,
                );
            } else {
                fit_grouped_treemap_with_scratch(
                    items,
                    groups,
                    bounds,
                    max_tiles,
                    fit_mode,
                    &mut self.fit_scratch,
                    &mut self.layout_scratch,
                    &mut self.fitted_groups,
                    &mut self.fitted,
                );
            }
            self.store_fit_cache(items, groups, size, max_tiles, fit_mode);
        }

        self.sync_group_slots(ctx, groups, resolver);
        self.sync_tile_slots(ctx, items, hovered, resolver);
        &self.fitted
    }

    fn sync_group_slots(
        &mut self,
        ctx: &mut UiContext<'_>,
        groups: &[TreemapGroup],
        resolver: &TreemapColorResolver,
    ) {
        self.visible_group_count = self.fitted_groups.len();
        let p = ctx.theme.palette;
        let frame_bg = p.section_card;
        let frame_border = p.divider;
        let frame_radius = ctx.theme.radius.base;
        let clickable = self.callbacks.on_group_click.is_some();

        for (slot_idx, &fg) in self.fitted_groups.iter().enumerate() {
            let group = &groups[fg.group_index];
            let m_col = group_meta_color(ctx.theme.as_ref(), resolver, group.color);
            if slot_idx < self.group_slots.len() {
                let slot = &mut self.group_slots[slot_idx];
                slot.bound_group_index.set(Some(fg.group_index));
                if slot.hidden || !rect_close(slot.rect, fg.rect) {
                    ctx.set_layout_style(slot.frame_node, group_frame_layout(fg.rect));
                    slot.rect = fg.rect;
                    slot.hidden = false;
                }
                if slot.bg != frame_bg || slot.border_color != frame_border {
                    ctx.set_visual_style(
                        slot.frame_node,
                        VisualStyle::default()
                            .with_background(frame_bg)
                            .with_border(px(1.0), frame_border)
                            .with_radius(frame_radius),
                    );
                    slot.bg = frame_bg;
                    slot.border_color = frame_border;
                }
                if slot.show_header != fg.show_header {
                    ctx.set_layout_style(slot.header_node, group_header_layout(fg.show_header));
                    slot.show_header = fg.show_header;
                }
                if slot.title != group.title {
                    ctx.window.set_text_content(
                        slot.title_node,
                        TextContent::styled(group.title.clone(), group_title_style(&ctx.theme)),
                    );
                    ctx.window
                        .set_a11y_label(slot.frame_node, group.title.clone());
                    ctx.window
                        .set_a11y_label(slot.header_node, group.title.clone());
                    slot.title = group.title.clone();
                }
                if slot.meta != group.meta {
                    let content = TextContent::styled(
                        group.meta.clone(),
                        group_meta_style(&ctx.theme, m_col),
                    );
                    if slot.meta.len() == group.meta.len() {
                        ctx.window
                            .set_text_content_paint_only(slot.meta_node, content);
                    } else {
                        ctx.window.set_text_content(slot.meta_node, content);
                    }
                    slot.meta = group.meta.clone();
                    slot.meta_color = m_col;
                } else if slot.meta_color != m_col {
                    ctx.window.set_text_color(slot.meta_node, m_col);
                    slot.meta_color = m_col;
                }
            } else {
                let frame_node = ctx.mount_box(
                    self.groups_layer,
                    group_frame_layout(fg.rect),
                    VisualStyle::default()
                        .with_background(frame_bg)
                        .with_border(px(1.0), frame_border)
                        .with_radius(frame_radius),
                );
                ctx.set_a11y(
                    frame_node,
                    accesskit::Role::Group,
                    group.title.clone(),
                    None,
                );

                let header_node = ctx.mount_box(
                    frame_node,
                    group_header_layout(fg.show_header),
                    VisualStyle::default().with_radius(frame_radius),
                );
                ctx.set_cursor(
                    header_node,
                    if clickable {
                        Cursor::Pointer
                    } else {
                        Cursor::Default
                    },
                );
                ctx.set_focusable(header_node, FocusPolicy::None);
                ctx.set_a11y(
                    header_node,
                    if clickable {
                        accesskit::Role::Button
                    } else {
                        accesskit::Role::Group
                    },
                    group.title.clone(),
                    None,
                );
                if clickable {
                    let motion = ctx.theme.motion;
                    ctx.window.set_state_style(
                        header_node,
                        NodeStateStyle::default()
                            .with_rest(StateStyleTarget {
                                fill: Some(Color::TRANSPARENT),
                                ..Default::default()
                            })
                            .with_hover(StateStyleTarget {
                                fill: Some(p.hover_veil),
                                ..Default::default()
                            })
                            .with_pressed(StateStyleTarget {
                                fill: Some(p.active_veil),
                                ..Default::default()
                            })
                            .with_durations(motion.hover_duration_s, motion.press_duration_s),
                    );
                }

                let bound_group_index = Rc::new(Cell::new(Some(fg.group_index)));
                if let Some(cb) = &self.callbacks.on_group_click {
                    let (bi, cb) = (Rc::clone(&bound_group_index), Rc::clone(cb));
                    ctx.window
                        .on_event(header_node, EventPhase::Target, move |ev, _| {
                            if let RoutedEvent::Click {
                                button: PointerButton::Primary,
                                ..
                            } = ev.event
                                && let Some(g_idx) = bi.get()
                            {
                                (cb.borrow_mut())(g_idx);
                                return Propagation::Stop;
                            }
                            Propagation::Continue
                        });
                }

                let title_node = ctx.mount_text_styled(
                    header_node,
                    group.title.clone(),
                    group_title_style(&ctx.theme),
                    ls().flex_grow(1.0).flex_shrink(1.0).min_width(px(0.0)),
                );
                ctx.set_pointer_transparent(title_node);

                let meta_node = ctx.mount_text_styled(
                    header_node,
                    group.meta.clone(),
                    group_meta_style(&ctx.theme, m_col),
                    ls().flex_shrink(0.0),
                );
                ctx.set_pointer_transparent(meta_node);

                self.group_slots.push(TreemapGroupSlot {
                    frame_node,
                    header_node,
                    title_node,
                    meta_node,
                    bound_group_index,
                    hidden: false,
                    rect: fg.rect,
                    show_header: fg.show_header,
                    bg: frame_bg,
                    border_color: frame_border,
                    title: group.title.clone(),
                    meta: group.meta.clone(),
                    meta_color: m_col,
                });
            }
        }

        for slot in &mut self.group_slots[self.fitted_groups.len()..] {
            slot.bound_group_index.set(None);
            if !slot.hidden {
                ctx.set_layout_style(slot.frame_node, ls().display_none());
                slot.hidden = true;
            }
        }
    }

    fn sync_tile_slots(
        &mut self,
        ctx: &mut UiContext<'_>,
        items: &[TreemapItem],
        hovered: Option<usize>,
        resolver: &TreemapColorResolver,
    ) {
        self.hovered_index = hovered;
        self.visible_count = self.fitted.len();
        let a11y_active = ctx.window.is_a11y_active();
        let interactive = self.callbacks.on_click.is_some();

        for (slot_idx, &ft) in self.fitted.iter().enumerate() {
            let item = &items[ft.index];
            let hov = hovered == Some(ft.index);

            if slot_idx < self.slots.len() {
                let slot = &mut self.slots[slot_idx];
                slot.bound_index.set(Some(ft.index));
                let rect_unchanged = !slot.hidden && rect_close(slot.rect, ft.rect);
                let (bg, fg, border_w, border_color, radius) = if rect_unchanged
                    && slot.color == item.color
                    && slot.resolver == *resolver
                    && slot.hovered == hov
                    && slot.highlighted == item.highlighted
                    && slot.dimmed == item.dimmed
                    && slot.theme_config == ctx.theme.config
                {
                    (
                        slot.bg,
                        slot.fg,
                        slot.border_w,
                        slot.border_color,
                        slot.radius,
                    )
                } else {
                    let res = tile_visual_parts(
                        ctx.theme.as_ref(),
                        resolver,
                        item.color,
                        hov,
                        item.highlighted,
                        item.dimmed,
                        ft.rect,
                    );
                    slot.fg = res.1;
                    slot.color = item.color;
                    slot.resolver = *resolver;
                    slot.hovered = hov;
                    slot.highlighted = item.highlighted;
                    slot.dimmed = item.dimmed;
                    slot.theme_config = ctx.theme.config;
                    res
                };
                let sub_fg = fg.with_opacity(0.86);
                let det_fg = fg.with_opacity(0.76);
                if slot.hidden
                    || !rect_close(slot.rect, ft.rect)
                    || (tile_pad_x(slot.rect.size.width.0) - tile_pad_x(ft.rect.size.width.0)).abs()
                        > 1e-4
                {
                    ctx.set_layout_style(slot.tile_node, tile_layout(ft.rect));
                    slot.rect = ft.rect;
                    slot.hidden = false;
                }
                if slot.bg != bg
                    || (slot.border_w - border_w).abs() > 1e-4
                    || slot.border_color != border_color
                    || (slot.radius - radius).abs() > 1e-4
                {
                    ctx.set_visual_style(
                        slot.tile_node,
                        tile_visual(bg, border_w, border_color, radius),
                    );
                    slot.bg = bg;
                    slot.border_w = border_w;
                    slot.border_color = border_color;
                    slot.radius = radius;
                }

                let title_changed = slot.title != item.title;
                let sub_changed = slot.subtitle != item.subtitle;
                let det_changed = slot.detail != item.detail;
                if title_changed || ((sub_changed || det_changed || slot.a11y_dirty) && a11y_active)
                {
                    let a11y_label = format_tile_a11y(item);
                    if slot.a11y_label != a11y_label {
                        ctx.window
                            .set_a11y_label(slot.tile_node, a11y_label.clone());
                        slot.a11y_label = a11y_label;
                    }
                    slot.a11y_dirty = false;
                } else if sub_changed || det_changed {
                    slot.a11y_dirty = true;
                }

                match ft.title_font_size {
                    Some(t_fs) => {
                        let was_hidden = slot.title_fs.is_none();
                        if was_hidden {
                            ctx.set_layout_style(slot.title_node, ls());
                        }
                        let fs_changed =
                            slot.title_fs.is_none_or(|prev| (prev - t_fs).abs() > 1e-4);
                        if title_changed || fs_changed {
                            ctx.window.set_text_content(
                                slot.title_node,
                                TextContent::styled(item.title.clone(), make_title_style(t_fs, fg)),
                            );
                            slot.title = item.title.clone();
                            slot.title_fs = Some(t_fs);
                            slot.title_color = fg;
                        } else if slot.title_color != fg {
                            ctx.window.set_text_color(slot.title_node, fg);
                            slot.title_color = fg;
                        }
                    }
                    None => {
                        if slot.title_fs.is_some() {
                            ctx.set_layout_style(slot.title_node, ls().display_none());
                            slot.title_fs = None;
                        }
                    }
                }

                match ft.subtitle_font_size {
                    Some(sub_fs) => {
                        let was_hidden = slot.subtitle_fs.is_none();
                        if was_hidden {
                            ctx.set_layout_style(slot.subtitle_node, ls());
                        }
                        let fs_changed = slot
                            .subtitle_fs
                            .is_none_or(|prev| (prev - sub_fs).abs() > 1e-4);
                        if sub_changed || fs_changed {
                            let content = TextContent::styled(
                                item.subtitle.clone(),
                                make_subtitle_style(sub_fs, sub_fg),
                            );
                            if !was_hidden
                                && !fs_changed
                                && slot.subtitle.len() == item.subtitle.len()
                            {
                                ctx.window
                                    .set_text_content_paint_only(slot.subtitle_node, content);
                            } else {
                                ctx.window.set_text_content(slot.subtitle_node, content);
                            }
                            slot.subtitle = item.subtitle.clone();
                            slot.subtitle_fs = Some(sub_fs);
                            slot.subtitle_color = sub_fg;
                        } else if slot.subtitle_color != sub_fg {
                            ctx.window.set_text_color(slot.subtitle_node, sub_fg);
                            slot.subtitle_color = sub_fg;
                        }
                    }
                    None => {
                        if slot.subtitle_fs.is_some() {
                            ctx.set_layout_style(slot.subtitle_node, ls().display_none());
                            slot.subtitle_fs = None;
                        }
                    }
                }

                match ft.detail_font_size {
                    Some(det_fs) => {
                        let was_hidden = slot.detail_fs.is_none();
                        if was_hidden {
                            ctx.set_layout_style(slot.detail_node, ls());
                        }
                        let fs_changed = slot
                            .detail_fs
                            .is_none_or(|prev| (prev - det_fs).abs() > 1e-4);
                        if det_changed || fs_changed {
                            let content = TextContent::styled(
                                item.detail.clone(),
                                make_detail_style(det_fs, det_fg),
                            );
                            if !was_hidden && !fs_changed && slot.detail.len() == item.detail.len()
                            {
                                ctx.window
                                    .set_text_content_paint_only(slot.detail_node, content);
                            } else {
                                ctx.window.set_text_content(slot.detail_node, content);
                            }
                            slot.detail = item.detail.clone();
                            slot.detail_fs = Some(det_fs);
                            slot.detail_color = det_fg;
                        } else if slot.detail_color != det_fg {
                            ctx.window.set_text_color(slot.detail_node, det_fg);
                            slot.detail_color = det_fg;
                        }
                    }
                    None => {
                        if slot.detail_fs.is_some() {
                            ctx.set_layout_style(slot.detail_node, ls().display_none());
                            slot.detail_fs = None;
                        }
                    }
                }
            } else {
                let (bg, fg, border_w, border_color, radius) = tile_visual_parts(
                    ctx.theme.as_ref(),
                    resolver,
                    item.color,
                    hov,
                    item.highlighted,
                    item.dimmed,
                    ft.rect,
                );
                let sub_fg = fg.with_opacity(0.86);
                let det_fg = fg.with_opacity(0.76);
                let a11y_label = format_tile_a11y(item);
                let tile_node = ctx.mount_box(
                    self.tiles_layer,
                    tile_layout(ft.rect),
                    tile_visual(bg, border_w, border_color, radius),
                );
                ctx.set_cursor(
                    tile_node,
                    if interactive {
                        Cursor::Pointer
                    } else {
                        Cursor::Default
                    },
                );
                ctx.set_focusable(tile_node, FocusPolicy::None);
                ctx.set_a11y(tile_node, accesskit::Role::Button, a11y_label.clone(), None);
                let bound_index = Rc::new(Cell::new(Some(ft.index)));

                if self.callbacks.on_hover.is_some()
                    || self.callbacks.on_click.is_some()
                    || self.callbacks.on_context_menu.is_some()
                {
                    let bi = Rc::clone(&bound_index);
                    let on_hover = self.callbacks.on_hover.as_ref().map(Rc::clone);
                    let on_click = self.callbacks.on_click.as_ref().map(Rc::clone);
                    let on_ctx = self.callbacks.on_context_menu.as_ref().map(Rc::clone);
                    ctx.window
                        .on_event(tile_node, EventPhase::Target, move |ev, _| match ev.event {
                            RoutedEvent::PointerEnter { .. } => {
                                if let Some(cb) = &on_hover {
                                    (cb.borrow_mut())(bi.get());
                                }
                                Propagation::Continue
                            }
                            RoutedEvent::PointerLeave => {
                                if let Some(cb) = &on_hover {
                                    (cb.borrow_mut())(None);
                                }
                                Propagation::Continue
                            }
                            RoutedEvent::Click {
                                button: PointerButton::Primary,
                                ..
                            } => {
                                if let Some(cb) = &on_click
                                    && let Some(idx) = bi.get()
                                {
                                    (cb.borrow_mut())(idx);
                                    return Propagation::Stop;
                                }
                                Propagation::Continue
                            }
                            RoutedEvent::PointerDown {
                                button: PointerButton::Secondary,
                                position,
                                ..
                            } => {
                                if let Some(cb) = &on_ctx
                                    && let Some(idx) = bi.get()
                                {
                                    (cb.borrow_mut())(idx, position);
                                    return Propagation::Stop;
                                }
                                Propagation::Continue
                            }
                            _ => Propagation::Continue,
                        });
                }

                let title_node = if let Some(t_fs) = ft.title_font_size {
                    ctx.text_plain(tile_node, item.title.clone(), make_title_style(t_fs, fg))
                } else {
                    ctx.mount_text_styled(
                        tile_node,
                        item.title.clone(),
                        make_title_style(MIN_TITLE_FS, fg),
                        ls().display_none(),
                    )
                };
                ctx.set_pointer_transparent(title_node);

                let subtitle_node = if let Some(sub_fs) = ft.subtitle_font_size {
                    ctx.text_plain(
                        tile_node,
                        item.subtitle.clone(),
                        make_subtitle_style(sub_fs, sub_fg),
                    )
                } else {
                    ctx.mount_text_styled(
                        tile_node,
                        item.subtitle.clone(),
                        make_subtitle_style(MIN_SUBTITLE_FS, sub_fg),
                        ls().display_none(),
                    )
                };
                ctx.set_pointer_transparent(subtitle_node);

                let detail_node = if let Some(det_fs) = ft.detail_font_size {
                    ctx.text_plain(
                        tile_node,
                        item.detail.clone(),
                        make_detail_style(det_fs, det_fg),
                    )
                } else {
                    ctx.mount_text_styled(
                        tile_node,
                        item.detail.clone(),
                        make_detail_style(MIN_DETAIL_FS, det_fg),
                        ls().display_none(),
                    )
                };
                ctx.set_pointer_transparent(detail_node);

                self.slots.push(TreemapSlot {
                    tile_node,
                    title_node,
                    subtitle_node,
                    detail_node,
                    bound_index,
                    hidden: false,
                    rect: ft.rect,
                    bg,
                    fg,
                    border_w,
                    border_color,
                    radius,
                    color: item.color,
                    resolver: *resolver,
                    hovered: hov,
                    highlighted: item.highlighted,
                    dimmed: item.dimmed,
                    theme_config: ctx.theme.config,
                    title: item.title.clone(),
                    title_fs: ft.title_font_size,
                    title_color: fg,
                    subtitle: item.subtitle.clone(),
                    subtitle_fs: ft.subtitle_font_size,
                    subtitle_color: sub_fg,
                    detail: item.detail.clone(),
                    detail_fs: ft.detail_font_size,
                    detail_color: det_fg,
                    a11y_label,
                    a11y_dirty: false,
                });
            }
        }

        for slot in &mut self.slots[self.fitted.len()..] {
            slot.bound_index.set(None);
            if !slot.hidden {
                ctx.set_layout_style(slot.tile_node, ls().display_none());
                slot.hidden = true;
            }
        }
    }

    fn apply_slot_visual_in_place(
        window: &mut Window,
        theme: &Theme,
        resolver: &TreemapColorResolver,
        slot: &mut TreemapSlot,
        item: &TreemapItem,
        hov: bool,
    ) {
        if slot.color == item.color
            && slot.resolver == *resolver
            && slot.hovered == hov
            && slot.highlighted == item.highlighted
            && slot.dimmed == item.dimmed
            && slot.theme_config == theme.config
        {
            return;
        }
        let (bg, fg, border_w, border_color, radius) = tile_visual_parts(
            theme,
            resolver,
            item.color,
            hov,
            item.highlighted,
            item.dimmed,
            slot.rect,
        );
        slot.fg = fg;
        slot.color = item.color;
        slot.resolver = *resolver;
        slot.hovered = hov;
        slot.highlighted = item.highlighted;
        slot.dimmed = item.dimmed;
        slot.theme_config = theme.config;
        if slot.bg != bg
            || (slot.border_w - border_w).abs() > 1e-4
            || slot.border_color != border_color
            || (slot.radius - radius).abs() > 1e-4
        {
            let _ = window.set_visual_style(
                slot.tile_node,
                tile_visual(bg, border_w, border_color, radius),
            );
            slot.bg = bg;
            slot.border_w = border_w;
            slot.border_color = border_color;
            slot.radius = radius;
        }
        if slot.title_fs.is_some() && slot.title_color != fg {
            window.set_text_color(slot.title_node, fg);
            slot.title_color = fg;
        }
        let sub_fg = fg.with_opacity(0.86);
        if slot.subtitle_fs.is_some() && slot.subtitle_color != sub_fg {
            window.set_text_color(slot.subtitle_node, sub_fg);
            slot.subtitle_color = sub_fg;
        }
        let det_fg = fg.with_opacity(0.76);
        if slot.detail_fs.is_some() && slot.detail_color != det_fg {
            window.set_text_color(slot.detail_node, det_fg);
            slot.detail_color = det_fg;
        }
    }

    pub fn set_hovered(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        items: &[TreemapItem],
        next_hovered: Option<usize>,
    ) {
        let resolver = self.resolver_for_theme(theme);
        self.set_hovered_with_resolver(window, theme, items, next_hovered, &resolver);
    }

    pub fn set_hovered_with_resolver(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        items: &[TreemapItem],
        next_hovered: Option<usize>,
        resolver: &TreemapColorResolver,
    ) {
        if self.hovered_index == next_hovered {
            return;
        }
        let prev = self.hovered_index;
        self.hovered_index = next_hovered;
        for slot_idx in 0..self.visible_count {
            let idx = self.fitted[slot_idx].index;
            if Some(idx) != prev && Some(idx) != next_hovered {
                continue;
            }
            let Some(item) = items.get(idx) else {
                continue;
            };
            let hov = next_hovered == Some(idx);
            Self::apply_slot_visual_in_place(
                window,
                theme,
                resolver,
                &mut self.slots[slot_idx],
                item,
                hov,
            );
        }
    }

    pub fn sync_visual_states(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        items: &[TreemapItem],
        hovered: Option<usize>,
    ) {
        let resolver = self.resolver_for_theme(theme);
        self.sync_visual_states_with_resolver(window, theme, items, hovered, &resolver);
    }

    pub fn sync_visual_states_with_resolver(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        items: &[TreemapItem],
        hovered: Option<usize>,
        resolver: &TreemapColorResolver,
    ) {
        self.hovered_index = hovered;
        for slot_idx in 0..self.visible_count {
            let idx = self.fitted[slot_idx].index;
            let Some(item) = items.get(idx) else {
                continue;
            };
            let hov = hovered == Some(idx);
            Self::apply_slot_visual_in_place(
                window,
                theme,
                resolver,
                &mut self.slots[slot_idx],
                item,
                hov,
            );
        }
    }

    pub fn set_visible(&mut self, window: &mut Window, visible: bool) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        let style = if visible {
            ls().relative().fill().overflow_hidden()
        } else {
            ls().display_none()
        };
        let _ = window.set_layout_style(self.root, style);
    }
}

pub struct TreemapView<'a> {
    pub items: &'a [TreemapItem],
    pub size: LogicalSize,
    pub hovered: Option<usize>,
    pub resolver: Option<TreemapColorResolver>,
}

impl<'a> TreemapView<'a> {
    pub const fn new(items: &'a [TreemapItem], size: LogicalSize) -> Self {
        Self {
            items,
            size,
            hovered: None,
            resolver: None,
        }
    }

    pub const fn hovered(mut self, hovered: Option<usize>) -> Self {
        self.hovered = hovered;
        self
    }

    pub const fn resolver(mut self, resolver: TreemapColorResolver) -> Self {
        self.resolver = Some(resolver);
        self
    }

    pub fn mount(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_hover: Option<TreemapHoverCallback>,
    ) -> (NodeId, Vec<TreemapLayoutRect>) {
        let resolver = self
            .resolver
            .unwrap_or_else(|| TreemapColorResolver::default_for_theme(&ctx.theme));
        let mut scratch = Vec::new();
        let mut fitted = Vec::new();
        fit_treemap_top_k(
            self.items,
            LogicalRect::new(px(0.0), px(0.0), self.size.width, self.size.height),
            TREEMAP_GUTTER,
            self.items.len(),
            &mut scratch,
            &mut fitted,
        );
        let root = ctx.mount_box_plain(
            parent,
            ls().relative()
                .size(self.size.width, self.size.height)
                .overflow_hidden(),
        );
        ctx.set_a11y(root, accesskit::Role::Group, "treemap", None);
        for ft in &fitted {
            let item = &self.items[ft.index];
            let hov = self.hovered == Some(ft.index);
            let (bg, fg, border_w, border_color, radius) = tile_visual_parts(
                ctx.theme.as_ref(),
                &resolver,
                item.color,
                hov,
                item.highlighted,
                item.dimmed,
                ft.rect,
            );
            let tile = ctx.mount_box(
                root,
                tile_layout(ft.rect),
                tile_visual(bg, border_w, border_color, radius),
            );
            ctx.set_cursor(tile, Cursor::Default);
            ctx.set_a11y(tile, accesskit::Role::Button, format_tile_a11y(item), None);
            if let Some(cb) = &on_hover {
                let (idx, cb) = (ft.index, Rc::clone(cb));
                ctx.window.on_event(tile, EventPhase::Target, move |ev, _| {
                    match ev.event {
                        RoutedEvent::PointerEnter { .. } => (cb.borrow_mut())(Some(idx)),
                        RoutedEvent::PointerLeave => (cb.borrow_mut())(None),
                        _ => {}
                    }
                    Propagation::Continue
                });
            }
            if let Some(t_fs) = ft.title_font_size {
                let title_node =
                    ctx.text_plain(tile, item.title.clone(), make_title_style(t_fs, fg));
                ctx.set_pointer_transparent(title_node);
            }
            if let Some(sub_fs) = ft.subtitle_font_size {
                let sub_node = ctx.text_plain(
                    tile,
                    item.subtitle.clone(),
                    make_subtitle_style(sub_fs, fg.with_opacity(0.86)),
                );
                ctx.set_pointer_transparent(sub_node);
            }
            if let Some(det_fs) = ft.detail_font_size {
                let det_node = ctx.text_plain(
                    tile,
                    item.detail.clone(),
                    make_detail_style(det_fs, fg.with_opacity(0.76)),
                );
                ctx.set_pointer_transparent(det_node);
            }
        }
        let rects = fitted
            .into_iter()
            .map(|ft| TreemapLayoutRect {
                index: ft.index,
                rect: ft.rect,
            })
            .collect();
        (root, rects)
    }
}

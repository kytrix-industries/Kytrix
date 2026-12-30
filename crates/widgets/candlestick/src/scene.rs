use market_model::market::TimeFrame;
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{
    canvas::{
        ActiveBarGlow, ActiveBarGlowShape, BarInstance, CanvasContent, DiscInstance, PolylineLayer,
    },
    color::Color,
    math::{LogicalPoint, clamp_f32, px},
    theme::{Theme, relative_luminance},
};

use crate::{
    animator::LiveBarVisual,
    config::{
        CandlestickTabConfig, ChartStyle, INDICATOR_PALETTE_LEN, MAX_PANES, PaneId, PriceScaleMode,
    },
    indicators::IndicatorEngine,
    simd_kernels,
    store::{CandlePoint, CandleStore},
    time_axis::{format_axis_tick, format_hover_timestamp, timeframe_millis},
    viewport::{
        ChartViewport, DirtyPanes, LOD_THRESHOLD_STEP_PX, LodBar, PaneLayout, PaneSlotRect,
        VisibleRange, XProjection, YTransform, allocate_panes, build_lod_bars,
    },
};

pub const SUB_BADGE_HEIGHT: f32 = 16.0;
pub const SUB_BADGE_GAP: f32 = 2.0;
pub const SUB_BADGE_SLOT_H: f32 = SUB_BADGE_HEIGHT + SUB_BADGE_GAP;

const HOLLOW_STROKE_WIDTH: f32 = 1.25;
const OHLC_STROKE_WIDTH: f32 = 1.25;
const LINE_STROKE_WIDTH: f32 = 1.75;
const BEACON_CORE_RADIUS: f32 = 2.5;
const LOD_BAR_WIDTH: f32 = 1.6;

pub fn indicator_color(theme: &Theme, color_index: u8) -> Color {
    theme.palette.chart_series[usize::from(color_index) % INDICATOR_PALETTE_LEN]
}

pub fn contrast_fg_for_bg(theme: &Theme, bg: Color) -> Color {
    if relative_luminance(bg) > 0.36 {
        theme.palette.chart_contrast_ink
    } else {
        Color::WHITE
    }
}

#[derive(Clone, Debug, Default)]
pub struct SceneScratch {
    y_open: Vec<f32>,
    y_high: Vec<f32>,
    y_low: Vec<f32>,
    y_close: Vec<f32>,
    y_line: Vec<f32>,
    lod_bars: Vec<LodBar>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PaneYTick {
    pub y: f32,
    pub label: SmolStr,
}

#[derive(Clone, Debug, PartialEq)]
pub struct XTick {
    pub x: f32,
    pub label: SmolStr,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LastPriceMarker {
    pub y: f32,
    pub label: SmolStr,
    pub is_up: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SubplotBadgeCandidate {
    pub y_raw: f32,
    pub label: SmolStr,
    pub bg: Color,
    pub fg: Color,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PaneValueBadge {
    pub y_raw: f32,
    pub y_placed: f32,
    pub label: SmolStr,
    pub bg: Color,
    pub fg: Color,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LastLodPreTail {
    pub x_center: f32,
    pub open: f64,
    pub pre_high: Option<f64>,
    pub pre_low: Option<f64>,
    pub prev_x: Option<f32>,
    pub prev_close: Option<f64>,
    pub has_preceding_bar_in_bucket: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MainBaseCache {
    pub store_len: usize,
    pub last_idx: usize,
    pub chart_style: ChartStyle,
    pub price_scale: PriceScaleMode,
    pub percent_base: f64,
    pub base_domain: Option<(f64, f64)>,
    pub transform: YTransform,
    pub proj: XProjection,
    pub vis: VisibleRange,
    pub rect: PaneSlotRect,
    pub plot_w: f32,
    pub lod_active: bool,
    pub body_width: f32,
    pub is_historical_anchor: bool,
    pub last_lod_pre_tail: Option<LastLodPreTail>,
}

#[derive(Clone, Debug)]
pub struct MainLiveFastOutput {
    pub live_content: CanvasContent,
    pub last_price_marker: Option<LastPriceMarker>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LastLodVolPreTail {
    pub x_center: f32,
    pub open: f64,
    pub pre_volume: f64,
    pub has_preceding_bar_in_bucket: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SubBaseCache {
    pub pane: PaneId,
    pub store_len: usize,
    pub last_idx: usize,
    pub base_domain: (f64, f64),
    pub transform: YTransform,
    pub proj: XProjection,
    pub vis: VisibleRange,
    pub rect: PaneSlotRect,
    pub plot_w: f32,
    pub lod_active: bool,
    pub body_width: f32,
    pub stride: usize,
    pub series_mask: u8,
    pub is_historical_anchor: bool,
    pub last_lod_vol_pre_tail: Option<LastLodVolPreTail>,
}

#[derive(Clone, Debug)]
pub struct SubLiveFastOutput {
    pub live_content: CanvasContent,
    pub sub_value_badges: Vec<PaneValueBadge>,
}

#[derive(Clone, Debug)]
pub struct PaneSceneOutput {
    pub pane: PaneId,
    pub content: CanvasContent,
    pub live_content: Option<CanvasContent>,
    pub transform: YTransform,
    pub y_ticks: Vec<PaneYTick>,
    pub last_price_marker: Option<LastPriceMarker>,
    pub sub_value_badges: Vec<PaneValueBadge>,
    pub rendered_bars: usize,
}

#[derive(Clone, Debug)]
pub struct MultiPaneSceneOutput {
    pub layout: PaneLayout,
    pub pane_scenes: [Option<PaneSceneOutput>; MAX_PANES],
    pub main_base_cache: Option<MainBaseCache>,
    pub sub_base_caches: [Option<SubBaseCache>; MAX_PANES],
    pub x_ticks: Option<Vec<XTick>>,
    pub visible_start: usize,
    pub visible_end: usize,
    pub lod_active: bool,
    pub rendered_bars: usize,
    pub rebuilt_panes: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CrosshairOutput {
    pub hovered_slot: usize,
    pub hovered_pane: PaneId,
    pub snapped_bar_slot: i64,
    pub snapped_index: Option<usize>,
    pub snapped_x: f32,
    pub cursor_y_local: f32,
    pub y_label: SmolStr,
    pub x_label: SmolStr,
}

#[inline]
pub fn slot_timestamp(timestamps: &[i64], slot: i64, tf_ms: i64) -> Option<i64> {
    let len = timestamps.len();
    if len == 0 {
        return None;
    }
    if slot < 0 {
        Some(timestamps[0].saturating_add(slot.saturating_mul(tf_ms)))
    } else if (slot as usize) < len {
        Some(timestamps[slot as usize])
    } else {
        let delta = slot - (len as i64 - 1);
        Some(timestamps[len - 1].saturating_add(delta.saturating_mul(tf_ms)))
    }
}

pub fn resolve_subplot_badges(
    candidates: &[SubplotBadgeCandidate],
    pane_h: f32,
) -> Vec<PaneValueBadge> {
    if candidates.is_empty() || pane_h < SUB_BADGE_HEIGHT + 4.0 {
        return Vec::new();
    }
    let margin = 2.0f32;
    let usable = (pane_h - margin * 2.0).max(0.0);
    let max_fit = if usable >= SUB_BADGE_HEIGHT {
        ((usable + SUB_BADGE_GAP) / SUB_BADGE_SLOT_H).floor() as usize
    } else {
        0
    };
    if max_fit == 0 {
        return Vec::new();
    }

    let mut kept: Vec<&SubplotBadgeCandidate> = candidates
        .iter()
        .filter(|c| c.y_raw.is_finite() && c.y_raw >= 0.0 && c.y_raw <= pane_h)
        .take(max_fit)
        .collect();
    if kept.is_empty() {
        return Vec::new();
    }

    kept.sort_by(|a, b| a.y_raw.total_cmp(&b.y_raw));

    let half = SUB_BADGE_HEIGHT * 0.5;
    let min_center = margin + half;
    let max_center = (pane_h - margin - half).max(min_center);

    let n = kept.len();
    let mut placed: Vec<f32> = kept
        .iter()
        .map(|c| c.y_raw.clamp(min_center, max_center))
        .collect();

    for i in 1..n {
        let floor = placed[i - 1] + SUB_BADGE_SLOT_H;
        if placed[i] < floor {
            placed[i] = floor;
        }
    }
    if placed[n - 1] > max_center {
        placed[n - 1] = max_center;
    }
    for i in (0..(n - 1)).rev() {
        let ceil = placed[i + 1] - SUB_BADGE_SLOT_H;
        if placed[i] > ceil {
            placed[i] = ceil;
        }
    }

    kept.into_iter()
        .zip(placed)
        .map(|(c, y_placed)| PaneValueBadge {
            y_raw: c.y_raw,
            y_placed: y_placed.clamp(min_center, max_center),
            label: c.label.clone(),
            bg: c.bg,
            fg: c.fg,
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
pub fn build_chart_panes_scene(
    store: &mut CandleStore,
    indicators: &IndicatorEngine,
    config: &CandlestickTabConfig,
    viewport: &ChartViewport,
    plot_w: f32,
    stack_h: f32,
    price_decimals: usize,
    offset: UtcOffset,
    theme: &Theme,
    dirty: DirtyPanes,
    rebuild_x_ticks: bool,
    live_visual: Option<LiveBarVisual>,
    scratch: &mut SceneScratch,
) -> MultiPaneSceneOutput {
    let (active_arr, active_count) = config.active_panes();
    let layout = allocate_panes(stack_h, &active_arr[..active_count], config.pane_weights);
    let len = store.len();

    if len == 0 || plot_w <= 2.0 || stack_h <= 2.0 || layout.count == 0 {
        let mut pane_scenes: [Option<PaneSceneOutput>; MAX_PANES] = std::array::from_fn(|_| None);
        let mut rebuilt = 0usize;
        for (slot, rect) in layout.active_panes().iter().enumerate() {
            if !dirty.contains(rect.pane) {
                continue;
            }
            let mode = if rect.pane.is_main() {
                config.price_scale
            } else {
                PriceScaleMode::Linear
            };
            pane_scenes[slot] = Some(PaneSceneOutput {
                pane: rect.pane,
                content: CanvasContent::new(),
                live_content: rect.pane.is_main().then(CanvasContent::new),
                transform: YTransform::new(
                    mode,
                    0.0,
                    1.0,
                    1.0,
                    rect.draw_top,
                    rect.draw_height,
                    false,
                ),
                y_ticks: Vec::new(),
                last_price_marker: None,
                sub_value_badges: Vec::new(),
                rendered_bars: 0,
            });
            rebuilt += 1;
        }
        return MultiPaneSceneOutput {
            layout,
            pane_scenes,
            main_base_cache: None,
            sub_base_caches: [None; MAX_PANES],
            x_ticks: rebuild_x_ticks.then(Vec::new),
            visible_start: 0,
            visible_end: 0,
            lod_active: false,
            rendered_bars: 0,
            rebuilt_panes: rebuilt,
        };
    }

    let proj = viewport.x_projection(len, plot_w);
    let vis = viewport.visible_range(len, plot_w);
    let render_count = vis.render_end.saturating_sub(vis.render_start);
    let max_direct_bars = (plot_w as usize).max(600);
    let lod_active = viewport.step_px < LOD_THRESHOLD_STEP_PX || render_count > max_direct_bars;

    let need_lod = lod_active
        && layout
            .active_panes()
            .iter()
            .any(|r| dirty.contains(r.pane) && matches!(r.pane, PaneId::Main | PaneId::Vol));
    if need_lod {
        build_lod_bars(
            store,
            viewport,
            plot_w,
            vis.data_start,
            vis.data_end,
            &mut scratch.lod_bars,
        );
    }

    let mut pane_scenes: [Option<PaneSceneOutput>; MAX_PANES] = std::array::from_fn(|_| None);
    let mut main_base_cache = None;
    let mut sub_base_caches = [None; MAX_PANES];
    let mut rendered_bars = 0usize;
    let mut rebuilt_panes = 0usize;
    let is_historical_anchor = store.historical_anchor().is_some();

    for (slot, rect) in layout.active_panes().iter().enumerate() {
        if !dirty.contains(rect.pane) {
            continue;
        }
        let scene = match rect.pane {
            PaneId::Main => {
                let (scene, cache) = build_main_pane_scene(
                    store,
                    indicators,
                    config,
                    viewport,
                    proj,
                    vis,
                    rect,
                    plot_w,
                    lod_active,
                    price_decimals,
                    theme,
                    live_visual,
                    scratch,
                );
                main_base_cache = Some(cache);
                scene
            }
            PaneId::Vol => {
                let (scene, cache) = build_vol_pane_scene(
                    store,
                    viewport,
                    proj,
                    vis,
                    rect,
                    plot_w,
                    lod_active,
                    theme,
                    &scratch.lod_bars,
                );
                sub_base_caches[PaneId::Vol.index()] = cache;
                scene
            }
            PaneId::Macd => {
                let (scene, cache) = build_macd_pane_scene(
                    indicators,
                    config,
                    viewport,
                    proj,
                    vis,
                    rect,
                    len,
                    plot_w,
                    lod_active,
                    is_historical_anchor,
                    price_decimals,
                    theme,
                    &mut scratch.y_line,
                );
                sub_base_caches[PaneId::Macd.index()] = cache;
                scene
            }
            PaneId::Rsi => {
                let (scene, cache) = build_rsi_pane_scene(
                    indicators,
                    viewport,
                    proj,
                    vis,
                    rect,
                    len,
                    plot_w,
                    lod_active,
                    is_historical_anchor,
                    theme,
                    &mut scratch.y_line,
                );
                sub_base_caches[PaneId::Rsi.index()] = cache;
                scene
            }
            PaneId::Kdj => {
                let (scene, cache) = build_kdj_pane_scene(
                    indicators,
                    config,
                    viewport,
                    proj,
                    vis,
                    rect,
                    len,
                    plot_w,
                    lod_active,
                    is_historical_anchor,
                    theme,
                    &mut scratch.y_line,
                );
                sub_base_caches[PaneId::Kdj.index()] = cache;
                scene
            }
        };
        if rect.pane.is_main() {
            rendered_bars = scene.rendered_bars;
        }
        pane_scenes[slot] = Some(scene);
        rebuilt_panes += 1;
    }

    let x_ticks = rebuild_x_ticks.then(|| {
        build_x_ticks(
            store.timestamps(),
            proj,
            vis,
            viewport.step_px,
            plot_w,
            config.timeframe,
            offset,
        )
    });

    MultiPaneSceneOutput {
        layout,
        pane_scenes,
        main_base_cache,
        sub_base_caches,
        x_ticks,
        visible_start: vis.data_start,
        visible_end: vis.data_end,
        lod_active,
        rendered_bars,
        rebuilt_panes,
    }
}

#[allow(clippy::too_many_arguments)]
pub fn try_build_main_live_fast_path(
    cache: &MainBaseCache,
    store: &CandleStore,
    indicators: &IndicatorEngine,
    config: &CandlestickTabConfig,
    viewport: &ChartViewport,
    live_visual: LiveBarVisual,
    price_decimals: usize,
    theme: &Theme,
) -> Option<MainLiveFastOutput> {
    if cache.is_historical_anchor
        || store.historical_anchor().is_some()
        || store.is_empty()
        || store.len() != cache.store_len
        || cache.chart_style != config.chart_style
        || cache.price_scale != config.price_scale
    {
        return None;
    }

    if let Some((lo, hi)) = viewport.y_manual_for(PaneId::Main) {
        let manual_tr = YTransform::new(
            config.price_scale,
            lo,
            hi,
            cache.percent_base,
            cache.rect.draw_top,
            cache.rect.draw_height,
            false,
        );
        if !transforms_match(manual_tr, cache.transform) {
            return None;
        }
    } else {
        let next_tr = compute_auto_main_transform(
            cache.base_domain,
            cache.last_idx,
            cache.vis,
            cache.chart_style,
            cache.price_scale,
            cache.percent_base,
            &cache.rect,
            store.latest_point(),
            live_visual,
            indicators,
            config,
        );
        if !transforms_match(next_tr, cache.transform) {
            return None;
        }
    }

    let (live_content, last_price_marker) = build_main_live_content(
        store,
        indicators,
        config,
        &cache.transform,
        cache.proj,
        cache.vis,
        &cache.rect,
        cache.plot_w,
        cache.lod_active,
        cache.body_width,
        cache.last_lod_pre_tail,
        live_visual,
        price_decimals,
        theme,
    );

    Some(MainLiveFastOutput {
        live_content,
        last_price_marker,
    })
}

pub fn try_build_sub_live_fast_path(
    cache: &SubBaseCache,
    store: &CandleStore,
    indicators: &IndicatorEngine,
    config: &CandlestickTabConfig,
    viewport: &ChartViewport,
    price_decimals: usize,
    theme: &Theme,
) -> Option<SubLiveFastOutput> {
    if cache.is_historical_anchor
        || store.historical_anchor().is_some()
        || store.is_empty()
        || store.len() != cache.store_len
    {
        return None;
    }

    let last_idx = cache.last_idx;
    match cache.pane {
        PaneId::Main => None,
        PaneId::Vol => {
            if let Some((_, hi)) = viewport.y_manual_for(PaneId::Vol) {
                let manual_tr = YTransform::new(
                    PriceScaleMode::Linear,
                    0.0,
                    hi.max(1e-6),
                    1.0,
                    cache.rect.draw_top,
                    cache.rect.draw_height,
                    false,
                );
                if !transforms_match(manual_tr, cache.transform) {
                    return None;
                }
            } else {
                let live_vol = store
                    .volume()
                    .get(last_idx)
                    .copied()
                    .filter(|v| v.is_finite())
                    .unwrap_or(0.0);
                let tail_vol = if cache.lod_active {
                    cache
                        .last_lod_vol_pre_tail
                        .map_or(0.0, |pre| pre.pre_volume + live_vol)
                } else if last_idx >= cache.vis.data_start && last_idx < cache.vis.data_end {
                    live_vol
                } else {
                    0.0
                };
                let max_vol = cache.base_domain.1.max(tail_vol).max(1e-6);
                let next_tr = YTransform::new(
                    PriceScaleMode::Linear,
                    0.0,
                    max_vol * 1.08,
                    1.0,
                    cache.rect.draw_top,
                    cache.rect.draw_height,
                    false,
                );
                if !transforms_match(next_tr, cache.transform) {
                    return None;
                }
            }
            Some(build_vol_live_output(cache, store, theme))
        }
        PaneId::Macd => {
            let macd = indicators.macd.as_ref()?;
            let mask = macd_series_mask(config);
            if cache.series_mask != mask {
                return None;
            }
            if let Some((lo, hi)) = viewport.y_manual_for(PaneId::Macd) {
                let manual_tr = YTransform::new(
                    PriceScaleMode::Linear,
                    lo,
                    hi,
                    1.0,
                    cache.rect.draw_top,
                    cache.rect.draw_height,
                    false,
                );
                if !transforms_match(manual_tr, cache.transform) {
                    return None;
                }
            } else {
                let mut abs_max = cache.base_domain.1.max(1e-6);
                if last_idx >= cache.vis.data_start && last_idx < cache.vis.data_end {
                    if let Some(&v) = macd.hist.get(last_idx)
                        && v.is_finite()
                    {
                        abs_max = abs_max.max(v.abs());
                    }
                    if config.indicator.macd.dif
                        && let Some(&v) = macd.dif.get(last_idx)
                        && v.is_finite()
                    {
                        abs_max = abs_max.max(v.abs());
                    }
                    if config.indicator.macd.dea
                        && let Some(&v) = macd.dea.get(last_idx)
                        && v.is_finite()
                    {
                        abs_max = abs_max.max(v.abs());
                    }
                }
                let lim = abs_max * 1.12;
                let next_tr = YTransform::new(
                    PriceScaleMode::Linear,
                    -lim,
                    lim,
                    1.0,
                    cache.rect.draw_top,
                    cache.rect.draw_height,
                    false,
                );
                if !transforms_match(next_tr, cache.transform) {
                    return None;
                }
            }
            Some(build_macd_live_output(
                cache,
                macd,
                config,
                price_decimals,
                theme,
            ))
        }
        PaneId::Rsi => {
            if usize::from(cache.series_mask) != indicators.rsi.len() {
                return None;
            }
            let next_tr = if let Some((lo, hi)) = viewport.y_manual_for(PaneId::Rsi) {
                YTransform::new(
                    PriceScaleMode::Linear,
                    lo,
                    hi,
                    1.0,
                    cache.rect.draw_top,
                    cache.rect.draw_height,
                    false,
                )
            } else {
                YTransform::new(
                    PriceScaleMode::Linear,
                    0.0,
                    100.0,
                    1.0,
                    cache.rect.draw_top,
                    cache.rect.draw_height,
                    false,
                )
            };
            if !transforms_match(next_tr, cache.transform) {
                return None;
            }
            Some(build_rsi_live_output(cache, indicators, theme))
        }
        PaneId::Kdj => {
            let kdj = indicators.kdj.as_ref()?;
            let mask = kdj_series_mask(config);
            if cache.series_mask != mask {
                return None;
            }
            if let Some((lo, hi)) = viewport.y_manual_for(PaneId::Kdj) {
                let manual_tr = YTransform::new(
                    PriceScaleMode::Linear,
                    lo,
                    hi,
                    1.0,
                    cache.rect.draw_top,
                    cache.rect.draw_height,
                    false,
                );
                if !transforms_match(manual_tr, cache.transform) {
                    return None;
                }
            } else {
                let (mut lo, mut hi) = cache.base_domain;
                if config.indicator.kdj.j
                    && last_idx >= cache.vis.data_start
                    && last_idx < cache.vis.data_end
                    && let Some(&v) = kdj.j.get(last_idx)
                    && v.is_finite()
                {
                    lo = lo.min(v);
                    hi = hi.max(v);
                }
                let next_tr = YTransform::new(
                    PriceScaleMode::Linear,
                    lo,
                    hi,
                    1.0,
                    cache.rect.draw_top,
                    cache.rect.draw_height,
                    true,
                );
                if !transforms_match(next_tr, cache.transform) {
                    return None;
                }
            }
            Some(build_kdj_live_output(cache, kdj, config, theme))
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn evaluate_crosshair(
    hovered_slot: usize,
    hovered_pane: PaneId,
    hover_local: LogicalPoint,
    plot_w: f32,
    pane_h: f32,
    store: &CandleStore,
    viewport: &ChartViewport,
    transform: &YTransform,
    timeframe: TimeFrame,
    offset: UtcOffset,
    price_decimals: usize,
) -> Option<CrosshairOutput> {
    let len = store.len();
    if len == 0 || !plot_w.is_finite() || plot_w <= 1.0 || !pane_h.is_finite() || pane_h <= 1.0 {
        return None;
    }
    let lx = clamp_f32(hover_local.x.value(), 0.0, plot_w);
    let ly = clamp_f32(hover_local.y.value(), 0.0, pane_h);
    let proj = viewport.x_projection(len, plot_w);
    let snapped_bar_slot = proj.x_to_slot(lx);
    let snapped_index = (snapped_bar_slot >= 0 && (snapped_bar_slot as usize) < len)
        .then_some(snapped_bar_slot as usize);
    let snapped_x = clamp_f32(proj.slot_to_x(snapped_bar_slot), 0.0, plot_w);
    let ts = slot_timestamp(
        store.timestamps(),
        snapped_bar_slot,
        timeframe_millis(timeframe),
    )?;
    let x_label = format_hover_timestamp(ts, timeframe, offset);

    let domain_val = transform.y_to_domain(ly);
    let y_label = transform.format_pane_value(hovered_pane, domain_val, price_decimals);

    Some(CrosshairOutput {
        hovered_slot,
        hovered_pane,
        snapped_bar_slot,
        snapped_index,
        snapped_x,
        cursor_y_local: ly,
        y_label,
        x_label,
    })
}

fn push_nice_grid_and_ticks(
    content: &mut CanvasContent,
    transform: &YTransform,
    pane: PaneId,
    pane_h: f32,
    plot_w: f32,
    price_decimals: usize,
    grid_color: Color,
) -> Vec<PaneYTick> {
    let nice = transform.nice_ticks(pane, pane_h, price_decimals);
    let mut y_ticks = Vec::with_capacity(nice.len());
    for tick in nice {
        content.push_polyline(PolylineLayer::new(
            vec![
                LogicalPoint::new(px(0.0), px(tick.y)),
                LogicalPoint::new(px(plot_w), px(tick.y)),
            ],
            px(1.0),
            grid_color,
        ));
        y_ticks.push(PaneYTick {
            y: tick.y,
            label: tick.label,
        });
    }
    y_ticks
}

#[inline]
fn hollow_is_up(close: f64, open: f64, prev_close: Option<f64>) -> bool {
    match prev_close {
        Some(prev) => close >= prev,
        None => close >= open,
    }
}

#[inline]
fn transforms_match(a: YTransform, b: YTransform) -> bool {
    let eps_min = 1e-12 * b.domain_min.abs().max(1.0);
    let eps_max = 1e-12 * b.domain_max.abs().max(1.0);
    a.mode == b.mode
        && (a.domain_min - b.domain_min).abs() <= eps_min
        && (a.domain_max - b.domain_max).abs() <= eps_max
        && (a.draw_y - b.draw_y).abs() <= 1e-4
        && (a.draw_h - b.draw_h).abs() <= 1e-4
}

#[allow(clippy::too_many_arguments)]
fn compute_auto_main_transform(
    base_domain: Option<(f64, f64)>,
    last_idx: usize,
    vis: VisibleRange,
    style: ChartStyle,
    mode: PriceScaleMode,
    percent_base: f64,
    rect: &PaneSlotRect,
    target_point: Option<CandlePoint>,
    live_visual: LiveBarVisual,
    indicators: &IndicatorEngine,
    config: &CandlestickTabConfig,
) -> YTransform {
    let (mut dmin, mut dmax) = base_domain.unwrap_or((f64::INFINITY, f64::NEG_INFINITY));
    if last_idx >= vis.data_start && last_idx < vis.data_end {
        if style.uses_close_extrema() {
            extend_domain(
                &mut dmin,
                &mut dmax,
                live_visual.close,
                live_visual.close,
                mode,
            );
            if let Some(target) = target_point {
                extend_domain(&mut dmin, &mut dmax, target.close, target.close, mode);
            }
        } else {
            extend_domain(
                &mut dmin,
                &mut dmax,
                live_visual.low,
                live_visual.high,
                mode,
            );
            if let Some(target) = target_point {
                extend_domain(&mut dmin, &mut dmax, target.low, target.high, mode);
            }
        }
        if config.indicator.ma.enabled {
            for s in &indicators.ma {
                if let Some(&v) = s.values.get(last_idx)
                    && v.is_finite()
                {
                    extend_domain(&mut dmin, &mut dmax, v, v, mode);
                }
            }
        }
        if config.indicator.ema.enabled {
            for s in &indicators.ema {
                if let Some(&v) = s.values.get(last_idx)
                    && v.is_finite()
                {
                    extend_domain(&mut dmin, &mut dmax, v, v, mode);
                }
            }
        }
    }
    if !(dmin.is_finite() && dmax.is_finite() && dmin <= dmax) {
        (dmin, dmax) = (0.0, 1.0);
    }
    YTransform::new(
        mode,
        dmin,
        dmax,
        percent_base,
        rect.draw_top,
        rect.draw_height,
        true,
    )
}

#[allow(clippy::too_many_arguments)]
fn build_main_pane_scene(
    store: &mut CandleStore,
    indicators: &IndicatorEngine,
    config: &CandlestickTabConfig,
    viewport: &ChartViewport,
    proj: XProjection,
    vis: VisibleRange,
    rect: &PaneSlotRect,
    plot_w: f32,
    lod_active: bool,
    price_decimals: usize,
    theme: &Theme,
    live_visual_opt: Option<LiveBarVisual>,
    scratch: &mut SceneScratch,
) -> (PaneSceneOutput, MainBaseCache) {
    let mut content = CanvasContent::new();
    let len = store.len();
    let last_idx = len - 1;
    let is_historical_anchor = store.historical_anchor().is_some();
    let live_visual = live_visual_opt
        .unwrap_or_else(|| LiveBarVisual::settled(store.latest_point().expect("non-empty store")));

    let style = config.chart_style;
    let mode = config.price_scale;
    let data_start = vis.data_start;
    let data_end = vis.data_end;
    let render_start = vis.render_start;
    let render_end = vis.render_end;
    let percent_base = store
        .open()
        .get(data_start)
        .copied()
        .filter(|v| v.is_finite() && v.abs() > 1e-12)
        .unwrap_or(1.0);

    let base_data_end = if is_historical_anchor {
        data_end
    } else {
        data_end.min(last_idx)
    };

    let base_domain = if data_start < base_data_end {
        let mut domain = match (style.uses_close_extrema(), mode) {
            (true, PriceScaleMode::Linear | PriceScaleMode::Percent) => {
                store.range_close_extrema(data_start, base_data_end)
            }
            (true, PriceScaleMode::Log) => store.range_ln_close_extrema(data_start, base_data_end),
            (false, PriceScaleMode::Linear | PriceScaleMode::Percent) => {
                store.range_price_extrema(data_start, base_data_end)
            }
            (false, PriceScaleMode::Log) => store.range_ln_extrema(data_start, base_data_end),
        };
        let (mut dmin, mut dmax) = domain.unwrap_or((f64::INFINITY, f64::NEG_INFINITY));
        if config.indicator.ma.enabled {
            for s in &indicators.ma {
                if let Some((lo, hi)) =
                    simd_kernels::min_max_f64(&s.values[data_start..base_data_end])
                {
                    extend_domain(&mut dmin, &mut dmax, lo, hi, mode);
                }
            }
        }
        if config.indicator.ema.enabled {
            for s in &indicators.ema {
                if let Some((lo, hi)) =
                    simd_kernels::min_max_f64(&s.values[data_start..base_data_end])
                {
                    extend_domain(&mut dmin, &mut dmax, lo, hi, mode);
                }
            }
        }
        if dmin.is_finite() && dmax.is_finite() && dmin <= dmax {
            domain = Some((dmin, dmax));
        }
        domain
    } else {
        None
    };

    let transform = if let Some((lo, hi)) = viewport.y_manual_for(PaneId::Main) {
        YTransform::new(
            mode,
            lo,
            hi,
            percent_base,
            rect.draw_top,
            rect.draw_height,
            false,
        )
    } else if is_historical_anchor {
        let (dmin, dmax) = base_domain.unwrap_or((0.0, 1.0));
        YTransform::new(
            mode,
            dmin,
            dmax,
            percent_base,
            rect.draw_top,
            rect.draw_height,
            true,
        )
    } else {
        compute_auto_main_transform(
            base_domain,
            last_idx,
            vis,
            style,
            mode,
            percent_base,
            rect,
            store.latest_point(),
            live_visual,
            indicators,
            config,
        )
    };

    let p = theme.palette;
    let y_ticks = push_nice_grid_and_ticks(
        &mut content,
        &transform,
        PaneId::Main,
        rect.height,
        plot_w,
        price_decimals,
        p.grid_line,
    );

    let bw = viewport.body_width();
    let mut last_lod_pre_tail = None;
    let rendered_bars;

    if lod_active {
        let lod_len = scratch.lod_bars.len();
        rendered_bars = lod_len;
        let has_live_lod_bucket =
            !is_historical_anchor && lod_len > 0 && scratch.lod_bars[lod_len - 1].end_idx == len;
        let base_lod_end = if has_live_lod_bucket {
            lod_len - 1
        } else {
            lod_len
        };

        if has_live_lod_bucket {
            let last_lb = scratch.lod_bars[lod_len - 1];
            let has_pre = last_lb.start_idx < last_idx;
            let pre_high = has_pre
                .then(|| {
                    simd_kernels::min_max_f64(&store.high()[last_lb.start_idx..last_idx])
                        .map(|(_, hi)| hi)
                })
                .flatten();
            let pre_low = has_pre
                .then(|| {
                    simd_kernels::min_max_f64(&store.low()[last_lb.start_idx..last_idx])
                        .map(|(lo, _)| lo)
                })
                .flatten();
            let (prev_x, prev_close) = if lod_len >= 2 {
                let prev_lb = scratch.lod_bars[lod_len - 2];
                (Some(prev_lb.x_center), Some(prev_lb.agg.close))
            } else {
                (
                    None,
                    last_lb
                        .start_idx
                        .checked_sub(1)
                        .and_then(|pi| store.close().get(pi).copied()),
                )
            };
            last_lod_pre_tail = Some(LastLodPreTail {
                x_center: last_lb.x_center,
                open: last_lb.agg.open,
                pre_high,
                pre_low,
                prev_x,
                prev_close,
                has_preceding_bar_in_bucket: has_pre,
            });
        }

        push_lod_base_series(
            &mut content,
            style,
            &scratch.lod_bars[..base_lod_end],
            store.close(),
            &transform,
            theme,
            is_historical_anchor,
        );
    } else {
        let base_end = if is_historical_anchor {
            render_end
        } else {
            render_end.min(last_idx)
        };
        let base_count = base_end.saturating_sub(render_start);
        rendered_bars = render_end.saturating_sub(render_start);

        if base_count > 0 {
            if mode == PriceScaleMode::Log {
                store.ensure_ln_cache();
            }
            let scale_y = transform.scale_y();
            let draw_y = f64::from(transform.draw_y);
            let dmax = transform.domain_max;

            if style.uses_close_extrema() {
                let src_c = if mode == PriceScaleMode::Log {
                    &store.ln_close()[render_start..base_end]
                } else {
                    &store.close()[render_start..base_end]
                };
                scratch.y_close.resize(base_count, 0.0);
                simd_kernels::project_linear_y_to_f32(
                    src_c,
                    dmax,
                    scale_y,
                    draw_y,
                    &mut scratch.y_close,
                );
                push_direct_line_or_step(
                    &mut content,
                    style,
                    render_start,
                    proj,
                    &scratch.y_close[..base_count],
                    p.accent,
                    is_historical_anchor && base_end == len,
                );
            } else {
                let (src_o, src_h, src_l, src_c) = if mode == PriceScaleMode::Log {
                    (
                        &store.ln_open()[render_start..base_end],
                        &store.ln_high()[render_start..base_end],
                        &store.ln_low()[render_start..base_end],
                        &store.ln_close()[render_start..base_end],
                    )
                } else {
                    (
                        &store.open()[render_start..base_end],
                        &store.high()[render_start..base_end],
                        &store.low()[render_start..base_end],
                        &store.close()[render_start..base_end],
                    )
                };
                scratch.y_open.resize(base_count, 0.0);
                scratch.y_high.resize(base_count, 0.0);
                scratch.y_low.resize(base_count, 0.0);
                scratch.y_close.resize(base_count, 0.0);
                simd_kernels::project_linear_y_to_f32(
                    src_o,
                    dmax,
                    scale_y,
                    draw_y,
                    &mut scratch.y_open,
                );
                simd_kernels::project_linear_y_to_f32(
                    src_h,
                    dmax,
                    scale_y,
                    draw_y,
                    &mut scratch.y_high,
                );
                simd_kernels::project_linear_y_to_f32(
                    src_l,
                    dmax,
                    scale_y,
                    draw_y,
                    &mut scratch.y_low,
                );
                simd_kernels::project_linear_y_to_f32(
                    src_c,
                    dmax,
                    scale_y,
                    draw_y,
                    &mut scratch.y_close,
                );

                let open_raw = store.open();
                let close_raw = store.close();
                let mut bars = Vec::with_capacity(base_count);
                for local_i in 0..base_count {
                    let idx = render_start + local_i;
                    let x = proj.index_to_x(idx);
                    let bar = build_styled_bar(
                        style,
                        x,
                        bw,
                        scratch.y_open[local_i],
                        scratch.y_close[local_i],
                        scratch.y_high[local_i],
                        scratch.y_low[local_i],
                        open_raw[idx],
                        close_raw[idx],
                        idx.checked_sub(1).map(|pi| close_raw[pi]),
                        theme,
                    );
                    bars.push(bar);
                }
                content.push_bars(bars);
            }
        }
    }

    let overlay_end = if !is_historical_anchor && !lod_active {
        render_end.min(last_idx)
    } else {
        render_end
    };

    if config.indicator.ma.enabled {
        for series in &indicators.ma {
            push_main_line_series(
                &mut content,
                &series.values,
                render_start,
                overlay_end,
                plot_w,
                proj,
                &transform,
                indicator_color(theme, series.color_index),
                lod_active,
                &mut scratch.y_line,
            );
        }
    }
    if config.indicator.ema.enabled {
        for series in &indicators.ema {
            push_main_line_series(
                &mut content,
                &series.values,
                render_start,
                overlay_end,
                plot_w,
                proj,
                &transform,
                indicator_color(theme, series.color_index),
                lod_active,
                &mut scratch.y_line,
            );
        }
    }

    let (live_content, last_price_marker) = if is_historical_anchor {
        let marker = store.latest_point().map(|last| {
            let y_raw = transform.price_to_y(last.close);
            let y_clamped = y_raw.clamp(8.0, (rect.height - 8.0).max(8.0));
            let is_up = if style == ChartStyle::HollowCandles {
                hollow_is_up(
                    last.close,
                    last.open,
                    last_idx.checked_sub(1).map(|pi| store.close()[pi]),
                )
            } else {
                last.is_up()
            };
            if y_raw >= 0.0 && y_raw <= rect.height {
                content.push_polyline(
                    PolylineLayer::new(
                        vec![
                            LogicalPoint::new(px(0.0), px(y_raw)),
                            LogicalPoint::new(px(plot_w), px(y_raw)),
                        ],
                        px(1.0),
                        theme.market_color(is_up).with_opacity(0.65),
                    )
                    .with_dash(4.0, 4.0),
                );
            }
            LastPriceMarker {
                y: y_clamped,
                label: transform.format_price_label(last.close, price_decimals),
                is_up,
            }
        });
        (CanvasContent::new(), marker)
    } else {
        build_main_live_content(
            store,
            indicators,
            config,
            &transform,
            proj,
            vis,
            rect,
            plot_w,
            lod_active,
            bw,
            last_lod_pre_tail,
            live_visual,
            price_decimals,
            theme,
        )
    };

    let cache = MainBaseCache {
        store_len: len,
        last_idx,
        chart_style: style,
        price_scale: mode,
        percent_base,
        base_domain,
        transform,
        proj,
        vis,
        rect: *rect,
        plot_w,
        lod_active,
        body_width: bw,
        is_historical_anchor,
        last_lod_pre_tail,
    };

    (
        PaneSceneOutput {
            pane: PaneId::Main,
            content,
            live_content: Some(live_content),
            transform,
            y_ticks,
            last_price_marker,
            sub_value_badges: Vec::new(),
            rendered_bars,
        },
        cache,
    )
}

#[allow(clippy::too_many_arguments)]
fn build_styled_bar(
    style: ChartStyle,
    x: f32,
    bw: f32,
    y_open: f32,
    y_close: f32,
    y_high: f32,
    y_low: f32,
    open_raw: f64,
    close_raw: f64,
    prev_close_raw: Option<f64>,
    theme: &Theme,
) -> BarInstance {
    match style {
        ChartStyle::Candles => {
            let color = theme.market_color(close_raw >= open_raw);
            BarInstance::candle(x, bw, y_open, y_close, y_high, y_low, color)
        }
        ChartStyle::HollowCandles => {
            let color = theme.market_color(hollow_is_up(close_raw, open_raw, prev_close_raw));
            if close_raw >= open_raw {
                BarInstance::hollow_candle(
                    x,
                    bw,
                    y_open,
                    y_close,
                    y_high,
                    y_low,
                    HOLLOW_STROKE_WIDTH,
                    color,
                )
            } else {
                BarInstance::candle(x, bw, y_open, y_close, y_high, y_low, color)
            }
        }
        ChartStyle::Bars => {
            let color = theme.market_color(close_raw >= open_raw);
            BarInstance::ohlc_bar(
                x,
                bw,
                y_open,
                y_close,
                y_high,
                y_low,
                OHLC_STROKE_WIDTH,
                color,
            )
        }
        ChartStyle::Line | ChartStyle::StepLine => {
            let color = theme.market_color(close_raw >= open_raw);
            BarInstance::candle(x, bw, y_open, y_close, y_high, y_low, color)
        }
    }
}

fn push_direct_line_or_step(
    content: &mut CanvasContent,
    style: ChartStyle,
    render_start: usize,
    proj: XProjection,
    y_close: &[f32],
    color: Color,
    ends_at_last_bar_center: bool,
) {
    let count = y_close.len();
    if count == 0 {
        return;
    }
    match style {
        ChartStyle::Line => {
            if count < 2 {
                return;
            }
            let mut pts = Vec::with_capacity(count);
            for (local_i, &y) in y_close.iter().enumerate().take(count) {
                if y.is_finite() {
                    pts.push(LogicalPoint::new(
                        px(proj.index_to_x(render_start + local_i)),
                        px(y),
                    ));
                }
            }
            if pts.len() >= 2 {
                content.push_polyline(PolylineLayer::new(pts, px(LINE_STROKE_WIDTH), color));
            }
        }
        ChartStyle::StepLine => {
            let half_step = (proj.step_px * 0.5) as f32;
            let mut pts = Vec::with_capacity(count * 2);
            for (local_i, &y) in y_close.iter().enumerate().take(count) {
                if !y.is_finite() {
                    continue;
                }
                let xc = proj.index_to_x(render_start + local_i);
                let xl = xc - half_step;
                let xr = if ends_at_last_bar_center && local_i + 1 == count {
                    xc
                } else {
                    xc + half_step
                };
                pts.push(LogicalPoint::new(px(xl), px(y)));
                pts.push(LogicalPoint::new(px(xr), px(y)));
            }
            if pts.len() >= 2 {
                content.push_polyline(PolylineLayer::new(pts, px(LINE_STROKE_WIDTH), color));
            }
        }
        _ => {}
    }
}

fn push_lod_base_series(
    content: &mut CanvasContent,
    style: ChartStyle,
    lod_bars: &[LodBar],
    close_raw: &[f64],
    transform: &YTransform,
    theme: &Theme,
    ends_at_last_center: bool,
) {
    if lod_bars.is_empty() {
        return;
    }
    match style {
        ChartStyle::Line => {
            if lod_bars.len() < 2 {
                return;
            }
            let mut pts = Vec::with_capacity(lod_bars.len());
            for lb in lod_bars {
                let y = transform.price_to_y(lb.agg.close);
                if y.is_finite() {
                    pts.push(LogicalPoint::new(px(lb.x_center), px(y)));
                }
            }
            if pts.len() >= 2 {
                content.push_polyline(PolylineLayer::new(
                    pts,
                    px(LINE_STROKE_WIDTH),
                    theme.palette.accent,
                ));
            }
        }
        ChartStyle::StepLine => {
            let n = lod_bars.len();
            let mut pts = Vec::with_capacity(n * 2);
            for (i, lb) in lod_bars.iter().enumerate() {
                let y = transform.price_to_y(lb.agg.close);
                if !y.is_finite() {
                    continue;
                }
                let half_left = if i > 0 {
                    (lb.x_center - lod_bars[i - 1].x_center) * 0.5
                } else if n > 1 {
                    (lod_bars[1].x_center - lb.x_center) * 0.5
                } else {
                    1.0
                };
                let half_right = if i + 1 < n {
                    (lod_bars[i + 1].x_center - lb.x_center) * 0.5
                } else if ends_at_last_center {
                    0.0
                } else {
                    half_left
                };
                pts.push(LogicalPoint::new(px(lb.x_center - half_left), px(y)));
                pts.push(LogicalPoint::new(px(lb.x_center + half_right), px(y)));
            }
            if pts.len() >= 2 {
                content.push_polyline(PolylineLayer::new(
                    pts,
                    px(LINE_STROKE_WIDTH),
                    theme.palette.accent,
                ));
            }
        }
        ChartStyle::Candles | ChartStyle::HollowCandles | ChartStyle::Bars => {
            let mut bars = Vec::with_capacity(lod_bars.len());
            for (i, lb) in lod_bars.iter().enumerate() {
                let prev_close = if i > 0 {
                    Some(lod_bars[i - 1].agg.close)
                } else {
                    lb.start_idx
                        .checked_sub(1)
                        .and_then(|pi| close_raw.get(pi).copied())
                };
                let is_up = if style == ChartStyle::HollowCandles {
                    hollow_is_up(lb.agg.close, lb.agg.open, prev_close)
                } else {
                    lb.agg.close >= lb.agg.open
                };
                let color = theme.market_color(is_up);
                let oy = transform.price_to_y(lb.agg.open);
                let cy = transform.price_to_y(lb.agg.close);
                let hy = transform.price_to_y(lb.agg.high);
                let ly = transform.price_to_y(lb.agg.low);
                let bar = if style == ChartStyle::Bars {
                    BarInstance::ohlc_bar(lb.x_center, LOD_BAR_WIDTH, oy, cy, hy, ly, 1.0, color)
                } else {
                    BarInstance::candle(lb.x_center, LOD_BAR_WIDTH, oy, cy, hy, ly, color)
                };
                bars.push(bar);
            }
            content.push_bars(bars);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn build_main_live_content(
    store: &CandleStore,
    indicators: &IndicatorEngine,
    config: &CandlestickTabConfig,
    transform: &YTransform,
    proj: XProjection,
    vis: VisibleRange,
    rect: &PaneSlotRect,
    plot_w: f32,
    lod_active: bool,
    body_width: f32,
    last_lod_pre_tail: Option<LastLodPreTail>,
    live_visual: LiveBarVisual,
    price_decimals: usize,
    theme: &Theme,
) -> (CanvasContent, Option<LastPriceMarker>) {
    let mut live = CanvasContent::new();
    let len = store.len();
    if len == 0 {
        return (live, None);
    }
    let last_idx = len - 1;
    let style = config.chart_style;
    let p = theme.palette;
    let g = p.glow;

    let (
        eff_open,
        eff_high,
        eff_low,
        eff_close,
        live_x,
        live_bw,
        prev_close_for_color,
        live_visible,
    ) = if lod_active {
        if let Some(pre) = last_lod_pre_tail {
            let o = if pre.has_preceding_bar_in_bucket {
                pre.open
            } else {
                live_visual.open
            };
            let h = pre
                .pre_high
                .map_or(live_visual.high, |v| v.max(live_visual.high));
            let l = pre
                .pre_low
                .map_or(live_visual.low, |v| v.min(live_visual.low));
            (
                o,
                h,
                l,
                live_visual.close,
                pre.x_center,
                LOD_BAR_WIDTH,
                pre.prev_close,
                true,
            )
        } else {
            (
                live_visual.open,
                live_visual.high,
                live_visual.low,
                live_visual.close,
                proj.index_to_x(last_idx),
                LOD_BAR_WIDTH,
                last_idx.checked_sub(1).map(|pi| store.close()[pi]),
                false,
            )
        }
    } else {
        let visible = last_idx >= vis.render_start && last_idx < vis.render_end;
        (
            live_visual.open,
            live_visual.high,
            live_visual.low,
            live_visual.close,
            proj.index_to_x(last_idx),
            body_width,
            last_idx.checked_sub(1).map(|pi| store.close()[pi]),
            visible,
        )
    };

    let live_is_up = if style == ChartStyle::HollowCandles {
        hollow_is_up(eff_close, eff_open, prev_close_for_color)
    } else {
        eff_close >= eff_open
    };
    let bar_color = theme.market_color(live_is_up);
    let y_open = transform.price_to_y(eff_open);
    let y_close = transform.price_to_y(eff_close);
    let y_high = transform.price_to_y(eff_high);
    let y_low = transform.price_to_y(eff_low);

    let pulse = live_visual.glow_pulse.clamp(0.0, 1.0);
    let spread_mul = 1.0 + g.active_pulse_spread_boost * pulse;
    let alpha_mul = 1.0 + g.active_pulse_alpha_boost * pulse;

    let mut line_seg1_start = None;
    let mut line_seg2_start = None;
    if live_visible && style.uses_close_extrema() {
        let prev_pt = if lod_active {
            last_lod_pre_tail.and_then(|pre| {
                let px_prev = pre.prev_x?;
                let c_prev = pre.prev_close?;
                Some((px_prev, transform.price_to_y(c_prev)))
            })
        } else if last_idx > 0 {
            let px_prev = proj.index_to_x(last_idx - 1);
            let py_prev = transform.price_to_y(store.close()[last_idx - 1]);
            Some((px_prev, py_prev))
        } else {
            None
        };
        match style {
            ChartStyle::Line => {
                if let Some((px_prev, py_prev)) = prev_pt {
                    line_seg1_start = Some(LogicalPoint::new(px(px_prev), px(py_prev)));
                }
            }
            ChartStyle::StepLine => {
                let x_mid = if let Some((px_prev, _)) = prev_pt {
                    0.5 * (px_prev + live_x)
                } else {
                    live_x - (proj.step_px * 0.5) as f32
                };
                line_seg1_start = Some(LogicalPoint::new(px(x_mid), px(y_close)));
                if let Some((_, py_prev)) = prev_pt {
                    line_seg2_start = Some(LogicalPoint::new(px(x_mid), px(py_prev)));
                }
            }
            _ => {}
        }
    }

    if live_visible {
        let glow_opt = match style {
            ChartStyle::Candles => Some(ActiveBarGlow {
                shape: ActiveBarGlowShape::SolidCandle {
                    x_center: live_x,
                    body_width: live_bw,
                    open_y: y_open,
                    close_y: y_close,
                    wick_width: 1.0,
                    wick_top: y_high,
                    wick_bottom: y_low,
                },
                color: bar_color,
                inner_sigma: g.active_inner_sigma * spread_mul,
                outer_sigma: g.active_outer_sigma * spread_mul,
                inner_alpha: g.active_inner_alpha * alpha_mul,
                outer_alpha: g.active_outer_alpha * alpha_mul,
            }),
            ChartStyle::HollowCandles => {
                let shape = if !lod_active && eff_close >= eff_open {
                    ActiveBarGlowShape::HollowCandle {
                        x_center: live_x,
                        body_width: live_bw,
                        open_y: y_open,
                        close_y: y_close,
                        wick_width: 1.0,
                        wick_top: y_high,
                        wick_bottom: y_low,
                        stroke_width: HOLLOW_STROKE_WIDTH,
                    }
                } else {
                    ActiveBarGlowShape::SolidCandle {
                        x_center: live_x,
                        body_width: live_bw,
                        open_y: y_open,
                        close_y: y_close,
                        wick_width: 1.0,
                        wick_top: y_high,
                        wick_bottom: y_low,
                    }
                };
                Some(ActiveBarGlow {
                    shape,
                    color: bar_color,
                    inner_sigma: g.active_inner_sigma * spread_mul,
                    outer_sigma: g.active_outer_sigma * spread_mul,
                    inner_alpha: g.active_inner_alpha * alpha_mul,
                    outer_alpha: g.active_outer_alpha * alpha_mul,
                })
            }
            ChartStyle::Bars => Some(ActiveBarGlow {
                shape: ActiveBarGlowShape::OhlcBar {
                    x_center: live_x,
                    body_width: live_bw,
                    open_y: y_open,
                    close_y: y_close,
                    wick_top: y_high,
                    wick_bottom: y_low,
                    stroke_width: if lod_active { 1.0 } else { OHLC_STROKE_WIDTH },
                },
                color: bar_color,
                inner_sigma: g.active_inner_sigma * spread_mul,
                outer_sigma: g.active_outer_sigma * spread_mul,
                inner_alpha: g.active_inner_alpha * alpha_mul,
                outer_alpha: g.active_outer_alpha * alpha_mul,
            }),
            ChartStyle::Line | ChartStyle::StepLine => Some(ActiveBarGlow {
                shape: ActiveBarGlowShape::SegmentTip {
                    tip: LogicalPoint::new(px(live_x), px(y_close)),
                    tip_radius: BEACON_CORE_RADIUS,
                    stroke_width: LINE_STROKE_WIDTH,
                    seg1_start: line_seg1_start,
                    seg2_start: line_seg2_start,
                },
                color: p.accent,
                inner_sigma: g.active_tip_inner_sigma * spread_mul,
                outer_sigma: g.active_tip_outer_sigma * spread_mul,
                inner_alpha: g.active_tip_inner_alpha * alpha_mul,
                outer_alpha: g.active_tip_outer_alpha * alpha_mul,
            }),
        };
        if let Some(glow) = glow_opt {
            live.push_active_glow(glow);
        }
    }

    let y_close_in_pane = y_close.is_finite() && y_close >= 0.0 && y_close <= rect.height;
    if y_close_in_pane {
        live.push_polyline(
            PolylineLayer::new(
                vec![
                    LogicalPoint::new(px(0.0), px(y_close)),
                    LogicalPoint::new(px(plot_w), px(y_close)),
                ],
                px(1.0),
                bar_color.with_opacity(0.65),
            )
            .with_dash(4.0, 4.0),
        );
    }

    if live_visible {
        match style {
            ChartStyle::Candles => {
                live.push_bars(vec![BarInstance::candle(
                    live_x, live_bw, y_open, y_close, y_high, y_low, bar_color,
                )]);
            }
            ChartStyle::HollowCandles => {
                let bar = if !lod_active && eff_close >= eff_open {
                    BarInstance::hollow_candle(
                        live_x,
                        live_bw,
                        y_open,
                        y_close,
                        y_high,
                        y_low,
                        HOLLOW_STROKE_WIDTH,
                        bar_color,
                    )
                } else {
                    BarInstance::candle(live_x, live_bw, y_open, y_close, y_high, y_low, bar_color)
                };
                live.push_bars(vec![bar]);
            }
            ChartStyle::Bars => {
                live.push_bars(vec![BarInstance::ohlc_bar(
                    live_x,
                    live_bw,
                    y_open,
                    y_close,
                    y_high,
                    y_low,
                    if lod_active { 1.0 } else { OHLC_STROKE_WIDTH },
                    bar_color,
                )]);
            }
            ChartStyle::Line => {
                if let Some(prev_pt) = line_seg1_start {
                    live.push_polyline(PolylineLayer::new(
                        vec![prev_pt, LogicalPoint::new(px(live_x), px(y_close))],
                        px(LINE_STROKE_WIDTH),
                        p.accent,
                    ));
                }
            }
            ChartStyle::StepLine => {
                let tip = LogicalPoint::new(px(live_x), px(y_close));
                match (line_seg2_start, line_seg1_start) {
                    (Some(p2), Some(p1)) => {
                        live.push_polyline(PolylineLayer::new(
                            vec![p2, p1, tip],
                            px(LINE_STROKE_WIDTH),
                            p.accent,
                        ));
                    }
                    (None, Some(p1)) => {
                        live.push_polyline(PolylineLayer::new(
                            vec![p1, tip],
                            px(LINE_STROKE_WIDTH),
                            p.accent,
                        ));
                    }
                    _ => {}
                }
            }
        }

        if !lod_active && last_idx > 0 {
            let x_prev = proj.index_to_x(last_idx - 1);
            if config.indicator.ma.enabled {
                for series in &indicators.ma {
                    push_indicator_tail_segment(
                        &mut live,
                        &series.values,
                        last_idx,
                        x_prev,
                        live_x,
                        transform,
                        indicator_color(theme, series.color_index),
                    );
                }
            }
            if config.indicator.ema.enabled {
                for series in &indicators.ema {
                    push_indicator_tail_segment(
                        &mut live,
                        &series.values,
                        last_idx,
                        x_prev,
                        live_x,
                        transform,
                        indicator_color(theme, series.color_index),
                    );
                }
            }
        }

        if style.uses_close_extrema() && live_x >= 0.0 && live_x <= plot_w && y_close_in_pane {
            live.push_discs(vec![DiscInstance::new(
                LogicalPoint::new(px(live_x), px(y_close)),
                BEACON_CORE_RADIUS,
                p.accent,
            )]);
        }
    }

    let y_clamped = y_close.clamp(8.0, (rect.height - 8.0).max(8.0));
    let marker = LastPriceMarker {
        y: y_clamped,
        label: transform.format_price_label(live_visual.real_close, price_decimals),
        is_up: live_is_up,
    };

    (live, Some(marker))
}

fn push_indicator_tail_segment(
    content: &mut CanvasContent,
    values: &[f64],
    last_idx: usize,
    x_prev: f32,
    x_last: f32,
    transform: &YTransform,
    color: Color,
) {
    let (Some(&v0), Some(&v1)) = (values.get(last_idx - 1), values.get(last_idx)) else {
        return;
    };
    let valid0 = v0.is_finite() && (transform.mode != PriceScaleMode::Log || v0 > 0.0);
    let valid1 = v1.is_finite() && (transform.mode != PriceScaleMode::Log || v1 > 0.0);
    if valid0 && valid1 {
        let y0 = transform.price_to_y(v0);
        let y1 = transform.price_to_y(v1);
        content.push_polyline(PolylineLayer::new(
            vec![
                LogicalPoint::new(px(x_prev), px(y0)),
                LogicalPoint::new(px(x_last), px(y1)),
            ],
            px(1.25),
            color,
        ));
    }
}

#[inline]
const fn macd_series_mask(config: &CandlestickTabConfig) -> u8 {
    (config.indicator.macd.dif as u8) | ((config.indicator.macd.dea as u8) << 1)
}

#[inline]
const fn kdj_series_mask(config: &CandlestickTabConfig) -> u8 {
    (config.indicator.kdj.k as u8)
        | ((config.indicator.kdj.d as u8) << 1)
        | ((config.indicator.kdj.j as u8) << 2)
}

#[inline]
fn sub_base_last_index(render_start: usize, base_end: usize, stride: usize) -> Option<usize> {
    if base_end <= render_start {
        return None;
    }
    let s = stride.max(1);
    Some(render_start + ((base_end - 1 - render_start) / s) * s)
}

fn push_sub_tail_segment(
    content: &mut CanvasContent,
    values: &[f64],
    prev_idx: usize,
    last_idx: usize,
    proj: XProjection,
    transform: &YTransform,
    color: Color,
) {
    let (Some(&v0), Some(&v1)) = (values.get(prev_idx), values.get(last_idx)) else {
        return;
    };
    if v0.is_finite() && v1.is_finite() {
        let x0 = proj.index_to_x(prev_idx);
        let x1 = proj.index_to_x(last_idx);
        let y0 = transform.domain_to_y(v0);
        let y1 = transform.domain_to_y(v1);
        content.push_polyline(PolylineLayer::new(
            vec![
                LogicalPoint::new(px(x0), px(y0)),
                LogicalPoint::new(px(x1), px(y1)),
            ],
            px(1.2),
            color,
        ));
    }
}

fn build_vol_live_output(
    cache: &SubBaseCache,
    store: &CandleStore,
    theme: &Theme,
) -> SubLiveFastOutput {
    let mut live = CanvasContent::new();
    let tr = cache.transform;
    let base_y = tr.domain_to_y(0.0);
    let up_col = theme.market_color(true).with_opacity(0.45);
    let dn_col = theme.market_color(false).with_opacity(0.45);
    let last_idx = cache.last_idx;

    if cache.lod_active {
        if let Some(pre) = cache.last_lod_vol_pre_tail {
            let live_open = if pre.has_preceding_bar_in_bucket {
                pre.open
            } else {
                store.open()[last_idx]
            };
            let live_close = store.close()[last_idx];
            let live_vol = store.volume()[last_idx];
            let agg_vol = pre.pre_volume + if live_vol.is_finite() { live_vol } else { 0.0 };
            let col = if live_close >= live_open {
                up_col
            } else {
                dn_col
            };
            let top_y = tr.domain_to_y(agg_vol);
            live.push_bars(vec![BarInstance::volume_bar(
                pre.x_center,
                LOD_BAR_WIDTH,
                top_y,
                base_y,
                col,
            )]);
        }
    } else if last_idx >= cache.vis.render_start && last_idx < cache.vis.render_end {
        let x = cache.proj.index_to_x(last_idx);
        let col = if store.close()[last_idx] >= store.open()[last_idx] {
            up_col
        } else {
            dn_col
        };
        let top_y = tr.domain_to_y(store.volume()[last_idx]);
        live.push_bars(vec![BarInstance::volume_bar(
            x,
            cache.body_width,
            top_y,
            base_y,
            col,
        )]);
    }

    let mut candidates = Vec::with_capacity(1);
    if let Some(last) = store.latest_point()
        && last.volume.is_finite()
    {
        let bg = theme.market_color(last.is_up());
        candidates.push(SubplotBadgeCandidate {
            y_raw: tr.domain_to_y(last.volume),
            label: tr.format_pane_value(PaneId::Vol, last.volume, 2),
            bg,
            fg: contrast_fg_for_bg(theme, bg),
        });
    }
    let sub_value_badges = resolve_subplot_badges(&candidates, cache.rect.height);

    SubLiveFastOutput {
        live_content: live,
        sub_value_badges,
    }
}

fn build_macd_live_output(
    cache: &SubBaseCache,
    macd: &crate::indicators::MacdSeries,
    config: &CandlestickTabConfig,
    price_decimals: usize,
    theme: &Theme,
) -> SubLiveFastOutput {
    let mut live = CanvasContent::new();
    let tr = cache.transform;
    let last_idx = cache.last_idx;
    let visible = last_idx >= cache.vis.render_start && last_idx < cache.vis.render_end;

    if visible {
        let zero_y = tr.domain_to_y(0.0);
        let up_col = theme.market_color(true).with_opacity(0.55);
        let dn_col = theme.market_color(false).with_opacity(0.55);
        if let Some(&v) = macd.hist.get(last_idx)
            && v.is_finite()
        {
            let x = cache.proj.index_to_x(last_idx);
            let y = tr.domain_to_y(v);
            let col = if v >= 0.0 { up_col } else { dn_col };
            live.push_bars(vec![BarInstance::volume_bar(
                x,
                cache.body_width,
                y,
                zero_y,
                col,
            )]);
        }

        let base_end = cache.vis.render_end.min(last_idx);
        if let Some(prev_idx) = sub_base_last_index(cache.vis.render_start, base_end, cache.stride)
        {
            if config.indicator.macd.dif {
                push_sub_tail_segment(
                    &mut live,
                    &macd.dif,
                    prev_idx,
                    last_idx,
                    cache.proj,
                    &tr,
                    indicator_color(theme, 0),
                );
            }
            if config.indicator.macd.dea {
                push_sub_tail_segment(
                    &mut live,
                    &macd.dea,
                    prev_idx,
                    last_idx,
                    cache.proj,
                    &tr,
                    indicator_color(theme, 1),
                );
            }
        }
    }

    let mut candidates = Vec::with_capacity(3);
    if config.indicator.macd.dif
        && let Some(&v) = macd.dif.get(last_idx)
        && v.is_finite()
    {
        let bg = indicator_color(theme, 0);
        candidates.push(SubplotBadgeCandidate {
            y_raw: tr.domain_to_y(v),
            label: tr.format_pane_value(PaneId::Macd, v, price_decimals),
            bg,
            fg: contrast_fg_for_bg(theme, bg),
        });
    }
    if config.indicator.macd.dea
        && let Some(&v) = macd.dea.get(last_idx)
        && v.is_finite()
    {
        let bg = indicator_color(theme, 1);
        candidates.push(SubplotBadgeCandidate {
            y_raw: tr.domain_to_y(v),
            label: tr.format_pane_value(PaneId::Macd, v, price_decimals),
            bg,
            fg: contrast_fg_for_bg(theme, bg),
        });
    }
    if let Some(&v) = macd.hist.get(last_idx)
        && v.is_finite()
    {
        let bg = theme.market_color(v >= 0.0);
        candidates.push(SubplotBadgeCandidate {
            y_raw: tr.domain_to_y(v),
            label: tr.format_pane_value(PaneId::Macd, v, price_decimals),
            bg,
            fg: contrast_fg_for_bg(theme, bg),
        });
    }
    let sub_value_badges = resolve_subplot_badges(&candidates, cache.rect.height);

    SubLiveFastOutput {
        live_content: live,
        sub_value_badges,
    }
}

fn build_rsi_live_output(
    cache: &SubBaseCache,
    indicators: &IndicatorEngine,
    theme: &Theme,
) -> SubLiveFastOutput {
    let mut live = CanvasContent::new();
    let tr = cache.transform;
    let last_idx = cache.last_idx;
    let visible = last_idx >= cache.vis.render_start && last_idx < cache.vis.render_end;
    let prev_opt = if visible {
        let base_end = cache.vis.render_end.min(last_idx);
        sub_base_last_index(cache.vis.render_start, base_end, cache.stride)
    } else {
        None
    };

    let mut candidates = Vec::with_capacity(indicators.rsi.len());
    for series in &indicators.rsi {
        let color = indicator_color(theme, series.color_index);
        if let Some(prev_idx) = prev_opt {
            push_sub_tail_segment(
                &mut live,
                &series.values,
                prev_idx,
                last_idx,
                cache.proj,
                &tr,
                color,
            );
        }
        if let Some(&v) = series.values.get(last_idx)
            && v.is_finite()
        {
            candidates.push(SubplotBadgeCandidate {
                y_raw: tr.domain_to_y(v),
                label: tr.format_pane_value(PaneId::Rsi, v, 2),
                bg: color,
                fg: contrast_fg_for_bg(theme, color),
            });
        }
    }
    let sub_value_badges = resolve_subplot_badges(&candidates, cache.rect.height);

    SubLiveFastOutput {
        live_content: live,
        sub_value_badges,
    }
}

fn build_kdj_live_output(
    cache: &SubBaseCache,
    kdj: &crate::indicators::KdjSeries,
    config: &CandlestickTabConfig,
    theme: &Theme,
) -> SubLiveFastOutput {
    let mut live = CanvasContent::new();
    let tr = cache.transform;
    let last_idx = cache.last_idx;
    let visible = last_idx >= cache.vis.render_start && last_idx < cache.vis.render_end;
    let prev_opt = if visible {
        let base_end = cache.vis.render_end.min(last_idx);
        sub_base_last_index(cache.vis.render_start, base_end, cache.stride)
    } else {
        None
    };

    let mut candidates = Vec::with_capacity(3);
    if config.indicator.kdj.k {
        let color = indicator_color(theme, 0);
        if let Some(prev_idx) = prev_opt {
            push_sub_tail_segment(
                &mut live, &kdj.k, prev_idx, last_idx, cache.proj, &tr, color,
            );
        }
        if let Some(&v) = kdj.k.get(last_idx)
            && v.is_finite()
        {
            candidates.push(SubplotBadgeCandidate {
                y_raw: tr.domain_to_y(v),
                label: tr.format_pane_value(PaneId::Kdj, v, 2),
                bg: color,
                fg: contrast_fg_for_bg(theme, color),
            });
        }
    }
    if config.indicator.kdj.d {
        let color = indicator_color(theme, 1);
        if let Some(prev_idx) = prev_opt {
            push_sub_tail_segment(
                &mut live, &kdj.d, prev_idx, last_idx, cache.proj, &tr, color,
            );
        }
        if let Some(&v) = kdj.d.get(last_idx)
            && v.is_finite()
        {
            candidates.push(SubplotBadgeCandidate {
                y_raw: tr.domain_to_y(v),
                label: tr.format_pane_value(PaneId::Kdj, v, 2),
                bg: color,
                fg: contrast_fg_for_bg(theme, color),
            });
        }
    }
    if config.indicator.kdj.j {
        let color = indicator_color(theme, 2);
        if let Some(prev_idx) = prev_opt {
            push_sub_tail_segment(
                &mut live, &kdj.j, prev_idx, last_idx, cache.proj, &tr, color,
            );
        }
        if let Some(&v) = kdj.j.get(last_idx)
            && v.is_finite()
        {
            candidates.push(SubplotBadgeCandidate {
                y_raw: tr.domain_to_y(v),
                label: tr.format_pane_value(PaneId::Kdj, v, 2),
                bg: color,
                fg: contrast_fg_for_bg(theme, color),
            });
        }
    }
    let sub_value_badges = resolve_subplot_badges(&candidates, cache.rect.height);

    SubLiveFastOutput {
        live_content: live,
        sub_value_badges,
    }
}

#[allow(clippy::too_many_arguments)]
fn build_vol_pane_scene(
    store: &CandleStore,
    viewport: &ChartViewport,
    proj: XProjection,
    vis: VisibleRange,
    rect: &PaneSlotRect,
    plot_w: f32,
    lod_active: bool,
    theme: &Theme,
    lod_bars: &[LodBar],
) -> (PaneSceneOutput, Option<SubBaseCache>) {
    let mut content = CanvasContent::new();
    let len = store.len();
    let last_idx = len - 1;
    let is_historical_anchor = store.historical_anchor().is_some();
    let bw = viewport.body_width();

    let (base_max_vol, last_lod_vol_pre_tail) = if lod_active {
        let lod_len = lod_bars.len();
        let has_live_lod_bucket =
            !is_historical_anchor && lod_len > 0 && lod_bars[lod_len - 1].end_idx == len;
        let base_lod_end = if has_live_lod_bucket {
            lod_len - 1
        } else {
            lod_len
        };
        let bmax = lod_bars[..base_lod_end]
            .iter()
            .fold(0.0f64, |acc, b| acc.max(b.agg.volume));
        let pre_tail = if has_live_lod_bucket {
            let last_lb = lod_bars[lod_len - 1];
            let has_pre = last_lb.start_idx < last_idx;
            let mut pre_vol = 0.0f64;
            if has_pre {
                for &v in &store.volume()[last_lb.start_idx..last_idx] {
                    if v.is_finite() {
                        pre_vol += v;
                    }
                }
            }
            Some(LastLodVolPreTail {
                x_center: last_lb.x_center,
                open: last_lb.agg.open,
                pre_volume: pre_vol,
                has_preceding_bar_in_bucket: has_pre,
            })
        } else {
            None
        };
        (bmax, pre_tail)
    } else {
        let base_data_end = if is_historical_anchor {
            vis.data_end
        } else {
            vis.data_end.min(last_idx)
        };
        let bmax = if vis.data_start < base_data_end {
            store.range_max_volume(vis.data_start, base_data_end)
        } else {
            0.0
        };
        (bmax, None)
    };

    let tr = if let Some((_, hi)) = viewport.y_manual_for(PaneId::Vol) {
        YTransform::new(
            PriceScaleMode::Linear,
            0.0,
            hi.max(1e-6),
            1.0,
            rect.draw_top,
            rect.draw_height,
            false,
        )
    } else {
        let max_vol = if lod_active {
            lod_bars
                .iter()
                .fold(0.0f64, |acc, b| acc.max(b.agg.volume))
                .max(1e-6)
        } else {
            store
                .range_max_volume(vis.data_start, vis.data_end)
                .max(1e-6)
        };
        YTransform::new(
            PriceScaleMode::Linear,
            0.0,
            max_vol * 1.08,
            1.0,
            rect.draw_top,
            rect.draw_height,
            false,
        )
    };

    let y_ticks = push_nice_grid_and_ticks(
        &mut content,
        &tr,
        PaneId::Vol,
        rect.height,
        plot_w,
        2,
        theme.palette.grid_line,
    );

    let base_y = tr.domain_to_y(0.0);
    let up_col = theme.market_color(true).with_opacity(0.45);
    let dn_col = theme.market_color(false).with_opacity(0.45);
    let rendered_bars;

    if lod_active {
        let base_lod_end = if last_lod_vol_pre_tail.is_some() {
            lod_bars.len() - 1
        } else {
            lod_bars.len()
        };
        let mut bars = Vec::with_capacity(base_lod_end);
        for lb in &lod_bars[..base_lod_end] {
            let col = if lb.agg.close >= lb.agg.open {
                up_col
            } else {
                dn_col
            };
            let top_y = tr.domain_to_y(lb.agg.volume);
            bars.push(BarInstance::volume_bar(
                lb.x_center,
                LOD_BAR_WIDTH,
                top_y,
                base_y,
                col,
            ));
        }
        rendered_bars = lod_bars.len();
        content.push_bars(bars);
    } else {
        let base_end = if is_historical_anchor {
            vis.render_end
        } else {
            vis.render_end.min(last_idx)
        };
        let open = store.open();
        let close = store.close();
        let volume = store.volume();
        let mut bars = Vec::with_capacity(base_end.saturating_sub(vis.render_start));
        for idx in vis.render_start..base_end {
            let x = proj.index_to_x(idx);
            let col = if close[idx] >= open[idx] {
                up_col
            } else {
                dn_col
            };
            let top_y = tr.domain_to_y(volume[idx]);
            bars.push(BarInstance::volume_bar(x, bw, top_y, base_y, col));
        }
        rendered_bars = vis.render_end.saturating_sub(vis.render_start);
        content.push_bars(bars);
    }

    let cache = SubBaseCache {
        pane: PaneId::Vol,
        store_len: len,
        last_idx,
        base_domain: (0.0, base_max_vol),
        transform: tr,
        proj,
        vis,
        rect: *rect,
        plot_w,
        lod_active,
        body_width: bw,
        stride: 1,
        series_mask: 0,
        is_historical_anchor,
        last_lod_vol_pre_tail,
    };

    let (live_content, sub_value_badges) = if is_historical_anchor {
        let mut candidates = Vec::with_capacity(1);
        if let Some(last) = store.latest_point()
            && last.volume.is_finite()
        {
            let bg = theme.market_color(last.is_up());
            candidates.push(SubplotBadgeCandidate {
                y_raw: tr.domain_to_y(last.volume),
                label: tr.format_pane_value(PaneId::Vol, last.volume, 2),
                bg,
                fg: contrast_fg_for_bg(theme, bg),
            });
        }
        (
            Some(CanvasContent::new()),
            resolve_subplot_badges(&candidates, rect.height),
        )
    } else {
        let out = build_vol_live_output(&cache, store, theme);
        (Some(out.live_content), out.sub_value_badges)
    };

    (
        PaneSceneOutput {
            pane: PaneId::Vol,
            content,
            live_content,
            transform: tr,
            y_ticks,
            last_price_marker: None,
            sub_value_badges,
            rendered_bars,
        },
        (!is_historical_anchor).then_some(cache),
    )
}

#[allow(clippy::too_many_arguments)]
fn build_macd_pane_scene(
    indicators: &IndicatorEngine,
    config: &CandlestickTabConfig,
    viewport: &ChartViewport,
    proj: XProjection,
    vis: VisibleRange,
    rect: &PaneSlotRect,
    len: usize,
    plot_w: f32,
    lod_active: bool,
    is_historical_anchor: bool,
    price_decimals: usize,
    theme: &Theme,
    scratch_y: &mut Vec<f32>,
) -> (PaneSceneOutput, Option<SubBaseCache>) {
    let mut content = CanvasContent::new();
    let Some(macd) = &indicators.macd else {
        let tr = YTransform::new(
            PriceScaleMode::Linear,
            -1.0,
            1.0,
            1.0,
            rect.draw_top,
            rect.draw_height,
            false,
        );
        return (
            PaneSceneOutput {
                pane: PaneId::Macd,
                content,
                live_content: Some(CanvasContent::new()),
                transform: tr,
                y_ticks: Vec::new(),
                last_price_marker: None,
                sub_value_badges: Vec::new(),
                rendered_bars: 0,
            },
            None,
        );
    };

    let last_idx = len - 1;
    let data_start = vis.data_start;
    let data_end = vis.data_end;
    let base_data_end = if is_historical_anchor {
        data_end
    } else {
        data_end.min(last_idx)
    };
    let render_start = vis.render_start;
    let render_end = vis.render_end;

    let mut base_abs_max = 1e-6f64;
    if data_start < base_data_end {
        if let Some((lo, hi)) = simd_kernels::min_max_f64(&macd.hist[data_start..base_data_end]) {
            base_abs_max = base_abs_max.max(lo.abs()).max(hi.abs());
        }
        if config.indicator.macd.dif
            && let Some((lo, hi)) = simd_kernels::min_max_f64(&macd.dif[data_start..base_data_end])
        {
            base_abs_max = base_abs_max.max(lo.abs()).max(hi.abs());
        }
        if config.indicator.macd.dea
            && let Some((lo, hi)) = simd_kernels::min_max_f64(&macd.dea[data_start..base_data_end])
        {
            base_abs_max = base_abs_max.max(lo.abs()).max(hi.abs());
        }
    }

    let tr = if let Some((lo, hi)) = viewport.y_manual_for(PaneId::Macd) {
        YTransform::new(
            PriceScaleMode::Linear,
            lo,
            hi,
            1.0,
            rect.draw_top,
            rect.draw_height,
            false,
        )
    } else {
        let mut abs_max = base_abs_max;
        if !is_historical_anchor && last_idx >= data_start && last_idx < data_end {
            if let Some(&v) = macd.hist.get(last_idx)
                && v.is_finite()
            {
                abs_max = abs_max.max(v.abs());
            }
            if config.indicator.macd.dif
                && let Some(&v) = macd.dif.get(last_idx)
                && v.is_finite()
            {
                abs_max = abs_max.max(v.abs());
            }
            if config.indicator.macd.dea
                && let Some(&v) = macd.dea.get(last_idx)
                && v.is_finite()
            {
                abs_max = abs_max.max(v.abs());
            }
        }
        let lim = abs_max * 1.12;
        YTransform::new(
            PriceScaleMode::Linear,
            -lim,
            lim,
            1.0,
            rect.draw_top,
            rect.draw_height,
            false,
        )
    };

    let y_ticks = push_nice_grid_and_ticks(
        &mut content,
        &tr,
        PaneId::Macd,
        rect.height,
        plot_w,
        price_decimals,
        theme.palette.grid_line,
    );

    let zero_y = tr.domain_to_y(0.0);
    if zero_y >= -2.0 && zero_y <= rect.height + 2.0 {
        content.push_polyline(PolylineLayer::new(
            vec![
                LogicalPoint::new(px(0.0), px(zero_y)),
                LogicalPoint::new(px(plot_w), px(zero_y)),
            ],
            px(1.0),
            theme.palette.divider,
        ));
    }

    let up_col = theme.market_color(true).with_opacity(0.55);
    let dn_col = theme.market_color(false).with_opacity(0.55);
    let render_count = render_end.saturating_sub(render_start);
    let stride = if lod_active {
        (render_count / (plot_w as usize).max(200)).max(1)
    } else {
        1
    };
    let bw = if stride > 1 {
        1.5
    } else {
        (viewport.body_width() * 0.75).max(1.0)
    };
    let base_render_end = if is_historical_anchor {
        render_end
    } else {
        render_end.min(last_idx)
    };
    let mut bars = Vec::with_capacity(base_render_end.saturating_sub(render_start) / stride + 1);
    let mut idx = render_start;
    while idx < base_render_end {
        let v = macd.hist[idx];
        if v.is_finite() {
            let x = proj.index_to_x(idx);
            let y = tr.domain_to_y(v);
            let col = if v >= 0.0 { up_col } else { dn_col };
            bars.push(BarInstance::volume_bar(x, bw, y, zero_y, col));
        }
        idx += stride;
    }
    let rendered_bars = bars.len()
        + usize::from(!is_historical_anchor && last_idx >= render_start && last_idx < render_end);
    content.push_bars(bars);

    if config.indicator.macd.dif {
        push_sub_line_series(
            &mut content,
            &macd.dif,
            render_start,
            base_render_end,
            stride,
            proj,
            &tr,
            indicator_color(theme, 0),
            scratch_y,
        );
    }
    if config.indicator.macd.dea {
        push_sub_line_series(
            &mut content,
            &macd.dea,
            render_start,
            base_render_end,
            stride,
            proj,
            &tr,
            indicator_color(theme, 1),
            scratch_y,
        );
    }

    let cache = SubBaseCache {
        pane: PaneId::Macd,
        store_len: len,
        last_idx,
        base_domain: (-base_abs_max, base_abs_max),
        transform: tr,
        proj,
        vis,
        rect: *rect,
        plot_w,
        lod_active,
        body_width: bw,
        stride,
        series_mask: macd_series_mask(config),
        is_historical_anchor,
        last_lod_vol_pre_tail: None,
    };

    let (live_content, sub_value_badges) = if is_historical_anchor {
        let mut candidates = Vec::with_capacity(3);
        if config.indicator.macd.dif
            && let Some(&v) = macd.dif.get(last_idx)
            && v.is_finite()
        {
            let bg = indicator_color(theme, 0);
            candidates.push(SubplotBadgeCandidate {
                y_raw: tr.domain_to_y(v),
                label: tr.format_pane_value(PaneId::Macd, v, price_decimals),
                bg,
                fg: contrast_fg_for_bg(theme, bg),
            });
        }
        if config.indicator.macd.dea
            && let Some(&v) = macd.dea.get(last_idx)
            && v.is_finite()
        {
            let bg = indicator_color(theme, 1);
            candidates.push(SubplotBadgeCandidate {
                y_raw: tr.domain_to_y(v),
                label: tr.format_pane_value(PaneId::Macd, v, price_decimals),
                bg,
                fg: contrast_fg_for_bg(theme, bg),
            });
        }
        if let Some(&v) = macd.hist.get(last_idx)
            && v.is_finite()
        {
            let bg = theme.market_color(v >= 0.0);
            candidates.push(SubplotBadgeCandidate {
                y_raw: tr.domain_to_y(v),
                label: tr.format_pane_value(PaneId::Macd, v, price_decimals),
                bg,
                fg: contrast_fg_for_bg(theme, bg),
            });
        }
        (
            Some(CanvasContent::new()),
            resolve_subplot_badges(&candidates, rect.height),
        )
    } else {
        let out = build_macd_live_output(&cache, macd, config, price_decimals, theme);
        (Some(out.live_content), out.sub_value_badges)
    };

    (
        PaneSceneOutput {
            pane: PaneId::Macd,
            content,
            live_content,
            transform: tr,
            y_ticks,
            last_price_marker: None,
            sub_value_badges,
            rendered_bars,
        },
        (!is_historical_anchor).then_some(cache),
    )
}

#[allow(clippy::too_many_arguments)]
fn build_rsi_pane_scene(
    indicators: &IndicatorEngine,
    viewport: &ChartViewport,
    proj: XProjection,
    vis: VisibleRange,
    rect: &PaneSlotRect,
    len: usize,
    plot_w: f32,
    lod_active: bool,
    is_historical_anchor: bool,
    theme: &Theme,
    scratch_y: &mut Vec<f32>,
) -> (PaneSceneOutput, Option<SubBaseCache>) {
    let mut content = CanvasContent::new();
    let tr = if let Some((lo, hi)) = viewport.y_manual_for(PaneId::Rsi) {
        YTransform::new(
            PriceScaleMode::Linear,
            lo,
            hi,
            1.0,
            rect.draw_top,
            rect.draw_height,
            false,
        )
    } else {
        YTransform::new(
            PriceScaleMode::Linear,
            0.0,
            100.0,
            1.0,
            rect.draw_top,
            rect.draw_height,
            false,
        )
    };

    let y_ticks = push_nice_grid_and_ticks(
        &mut content,
        &tr,
        PaneId::Rsi,
        rect.height,
        plot_w,
        2,
        theme.palette.grid_line,
    );

    for level in [30.0, 70.0] {
        let y = tr.domain_to_y(level);
        if y >= -2.0 && y <= rect.height + 2.0 {
            content.push_polyline(
                PolylineLayer::new(
                    vec![
                        LogicalPoint::new(px(0.0), px(y)),
                        LogicalPoint::new(px(plot_w), px(y)),
                    ],
                    px(1.0),
                    theme.palette.divider,
                )
                .with_dash(3.0, 3.0),
            );
        }
    }

    let last_idx = len - 1;
    let render_count = vis.render_end.saturating_sub(vis.render_start);
    let stride = if lod_active {
        (render_count / (plot_w as usize).max(200)).max(1)
    } else {
        1
    };
    let base_render_end = if is_historical_anchor {
        vis.render_end
    } else {
        vis.render_end.min(last_idx)
    };

    for series in &indicators.rsi {
        let color = indicator_color(theme, series.color_index);
        push_sub_line_series(
            &mut content,
            &series.values,
            vis.render_start,
            base_render_end,
            stride,
            proj,
            &tr,
            color,
            scratch_y,
        );
    }

    let cache = SubBaseCache {
        pane: PaneId::Rsi,
        store_len: len,
        last_idx,
        base_domain: (0.0, 100.0),
        transform: tr,
        proj,
        vis,
        rect: *rect,
        plot_w,
        lod_active,
        body_width: 0.0,
        stride,
        series_mask: indicators.rsi.len().min(u8::MAX as usize) as u8,
        is_historical_anchor,
        last_lod_vol_pre_tail: None,
    };

    let (live_content, sub_value_badges) = if is_historical_anchor {
        let mut candidates = Vec::with_capacity(indicators.rsi.len());
        for series in &indicators.rsi {
            let color = indicator_color(theme, series.color_index);
            if let Some(&v) = series.values.get(last_idx)
                && v.is_finite()
            {
                candidates.push(SubplotBadgeCandidate {
                    y_raw: tr.domain_to_y(v),
                    label: tr.format_pane_value(PaneId::Rsi, v, 2),
                    bg: color,
                    fg: contrast_fg_for_bg(theme, color),
                });
            }
        }
        (
            Some(CanvasContent::new()),
            resolve_subplot_badges(&candidates, rect.height),
        )
    } else {
        let out = build_rsi_live_output(&cache, indicators, theme);
        (Some(out.live_content), out.sub_value_badges)
    };

    (
        PaneSceneOutput {
            pane: PaneId::Rsi,
            content,
            live_content,
            transform: tr,
            y_ticks,
            last_price_marker: None,
            sub_value_badges,
            rendered_bars: 0,
        },
        (!is_historical_anchor).then_some(cache),
    )
}

#[allow(clippy::too_many_arguments)]
fn build_kdj_pane_scene(
    indicators: &IndicatorEngine,
    config: &CandlestickTabConfig,
    viewport: &ChartViewport,
    proj: XProjection,
    vis: VisibleRange,
    rect: &PaneSlotRect,
    len: usize,
    plot_w: f32,
    lod_active: bool,
    is_historical_anchor: bool,
    theme: &Theme,
    scratch_y: &mut Vec<f32>,
) -> (PaneSceneOutput, Option<SubBaseCache>) {
    let mut content = CanvasContent::new();
    let Some(kdj) = &indicators.kdj else {
        let tr = YTransform::new(
            PriceScaleMode::Linear,
            0.0,
            100.0,
            1.0,
            rect.draw_top,
            rect.draw_height,
            false,
        );
        return (
            PaneSceneOutput {
                pane: PaneId::Kdj,
                content,
                live_content: Some(CanvasContent::new()),
                transform: tr,
                y_ticks: Vec::new(),
                last_price_marker: None,
                sub_value_badges: Vec::new(),
                rendered_bars: 0,
            },
            None,
        );
    };

    let last_idx = len - 1;
    let base_data_end = if is_historical_anchor {
        vis.data_end
    } else {
        vis.data_end.min(last_idx)
    };
    let mut base_lo = 0.0f64;
    let mut base_hi = 100.0f64;
    if config.indicator.kdj.j
        && vis.data_start < base_data_end
        && let Some((jlo, jhi)) = simd_kernels::min_max_f64(&kdj.j[vis.data_start..base_data_end])
    {
        base_lo = base_lo.min(jlo);
        base_hi = base_hi.max(jhi);
    }

    let tr = if let Some((lo, hi)) = viewport.y_manual_for(PaneId::Kdj) {
        YTransform::new(
            PriceScaleMode::Linear,
            lo,
            hi,
            1.0,
            rect.draw_top,
            rect.draw_height,
            false,
        )
    } else {
        let mut lo = base_lo;
        let mut hi = base_hi;
        if !is_historical_anchor
            && config.indicator.kdj.j
            && last_idx >= vis.data_start
            && last_idx < vis.data_end
            && let Some(&v) = kdj.j.get(last_idx)
            && v.is_finite()
        {
            lo = lo.min(v);
            hi = hi.max(v);
        }
        YTransform::new(
            PriceScaleMode::Linear,
            lo,
            hi,
            1.0,
            rect.draw_top,
            rect.draw_height,
            true,
        )
    };

    let y_ticks = push_nice_grid_and_ticks(
        &mut content,
        &tr,
        PaneId::Kdj,
        rect.height,
        plot_w,
        2,
        theme.palette.grid_line,
    );

    for level in [20.0, 80.0] {
        let y = tr.domain_to_y(level);
        if y >= -2.0 && y <= rect.height + 2.0 {
            content.push_polyline(
                PolylineLayer::new(
                    vec![
                        LogicalPoint::new(px(0.0), px(y)),
                        LogicalPoint::new(px(plot_w), px(y)),
                    ],
                    px(1.0),
                    theme.palette.divider,
                )
                .with_dash(3.0, 3.0),
            );
        }
    }

    let render_count = vis.render_end.saturating_sub(vis.render_start);
    let stride = if lod_active {
        (render_count / (plot_w as usize).max(200)).max(1)
    } else {
        1
    };
    let base_render_end = if is_historical_anchor {
        vis.render_end
    } else {
        vis.render_end.min(last_idx)
    };

    if config.indicator.kdj.k {
        let color = indicator_color(theme, 0);
        push_sub_line_series(
            &mut content,
            &kdj.k,
            vis.render_start,
            base_render_end,
            stride,
            proj,
            &tr,
            color,
            scratch_y,
        );
    }
    if config.indicator.kdj.d {
        let color = indicator_color(theme, 1);
        push_sub_line_series(
            &mut content,
            &kdj.d,
            vis.render_start,
            base_render_end,
            stride,
            proj,
            &tr,
            color,
            scratch_y,
        );
    }
    if config.indicator.kdj.j {
        let color = indicator_color(theme, 2);
        push_sub_line_series(
            &mut content,
            &kdj.j,
            vis.render_start,
            base_render_end,
            stride,
            proj,
            &tr,
            color,
            scratch_y,
        );
    }

    let cache = SubBaseCache {
        pane: PaneId::Kdj,
        store_len: len,
        last_idx,
        base_domain: (base_lo, base_hi),
        transform: tr,
        proj,
        vis,
        rect: *rect,
        plot_w,
        lod_active,
        body_width: 0.0,
        stride,
        series_mask: kdj_series_mask(config),
        is_historical_anchor,
        last_lod_vol_pre_tail: None,
    };

    let (live_content, sub_value_badges) = if is_historical_anchor {
        let mut candidates = Vec::with_capacity(3);
        if config.indicator.kdj.k
            && let Some(&v) = kdj.k.get(last_idx)
            && v.is_finite()
        {
            let color = indicator_color(theme, 0);
            candidates.push(SubplotBadgeCandidate {
                y_raw: tr.domain_to_y(v),
                label: tr.format_pane_value(PaneId::Kdj, v, 2),
                bg: color,
                fg: contrast_fg_for_bg(theme, color),
            });
        }
        if config.indicator.kdj.d
            && let Some(&v) = kdj.d.get(last_idx)
            && v.is_finite()
        {
            let color = indicator_color(theme, 1);
            candidates.push(SubplotBadgeCandidate {
                y_raw: tr.domain_to_y(v),
                label: tr.format_pane_value(PaneId::Kdj, v, 2),
                bg: color,
                fg: contrast_fg_for_bg(theme, color),
            });
        }
        if config.indicator.kdj.j
            && let Some(&v) = kdj.j.get(last_idx)
            && v.is_finite()
        {
            let color = indicator_color(theme, 2);
            candidates.push(SubplotBadgeCandidate {
                y_raw: tr.domain_to_y(v),
                label: tr.format_pane_value(PaneId::Kdj, v, 2),
                bg: color,
                fg: contrast_fg_for_bg(theme, color),
            });
        }
        (
            Some(CanvasContent::new()),
            resolve_subplot_badges(&candidates, rect.height),
        )
    } else {
        let out = build_kdj_live_output(&cache, kdj, config, theme);
        (Some(out.live_content), out.sub_value_badges)
    };

    (
        PaneSceneOutput {
            pane: PaneId::Kdj,
            content,
            live_content,
            transform: tr,
            y_ticks,
            last_price_marker: None,
            sub_value_badges,
            rendered_bars: 0,
        },
        (!is_historical_anchor).then_some(cache),
    )
}

fn extend_domain(dmin: &mut f64, dmax: &mut f64, lo: f64, hi: f64, mode: PriceScaleMode) {
    match mode {
        PriceScaleMode::Linear | PriceScaleMode::Percent => {
            *dmin = (*dmin).min(lo);
            *dmax = (*dmax).max(hi);
        }
        PriceScaleMode::Log => {
            if lo > 0.0 {
                *dmin = (*dmin).min(lo.ln());
            }
            if hi > 0.0 {
                *dmax = (*dmax).max(hi.ln());
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn push_main_line_series(
    content: &mut CanvasContent,
    values: &[f64],
    vis_start: usize,
    vis_end: usize,
    plot_w: f32,
    proj: XProjection,
    transform: &YTransform,
    color: Color,
    lod_active: bool,
    scratch_y: &mut Vec<f32>,
) {
    let vis_count = vis_end.saturating_sub(vis_start);
    if vis_count < 2 || values.len() < vis_end {
        return;
    }

    let stride = if lod_active {
        (vis_count / (plot_w as usize).max(200)).max(1)
    } else {
        1
    };

    if stride == 1 && transform.mode != PriceScaleMode::Log {
        scratch_y.resize(vis_count, f32::NAN);
        simd_kernels::project_linear_y_to_f32(
            &values[vis_start..vis_end],
            transform.domain_max,
            transform.scale_y(),
            f64::from(transform.draw_y),
            scratch_y,
        );
        let mut pts = Vec::with_capacity(vis_count);
        for (local_i, &y) in scratch_y.iter().enumerate().take(vis_count) {
            if y.is_finite() {
                let x = proj.index_to_x(vis_start + local_i);
                pts.push(LogicalPoint::new(px(x), px(y)));
            } else if pts.len() >= 2 {
                content.push_polyline(PolylineLayer::new(
                    std::mem::take(&mut pts),
                    px(1.25),
                    color,
                ));
            } else {
                pts.clear();
            }
        }
        if pts.len() >= 2 {
            content.push_polyline(PolylineLayer::new(pts, px(1.25), color));
        }
        return;
    }

    let mut pts = Vec::with_capacity(vis_count / stride + 2);
    let mut i = vis_start;
    while i < vis_end {
        let v = values[i];
        let valid = v.is_finite() && (transform.mode != PriceScaleMode::Log || v > 0.0);
        if valid {
            let x = proj.index_to_x(i);
            let y = transform.price_to_y(v);
            pts.push(LogicalPoint::new(px(x), px(y)));
        } else if pts.len() >= 2 {
            content.push_polyline(PolylineLayer::new(
                std::mem::take(&mut pts),
                px(1.25),
                color,
            ));
        } else {
            pts.clear();
        }
        i += stride;
    }
    if pts.len() >= 2 {
        content.push_polyline(PolylineLayer::new(pts, px(1.25), color));
    }
}

#[allow(clippy::too_many_arguments)]
fn push_sub_line_series(
    content: &mut CanvasContent,
    values: &[f64],
    vis_start: usize,
    vis_end: usize,
    stride: usize,
    proj: XProjection,
    transform: &YTransform,
    color: Color,
    scratch_y: &mut Vec<f32>,
) {
    let vis_count = vis_end.saturating_sub(vis_start);
    if vis_count < 2 || values.len() < vis_end {
        return;
    }
    let stride = stride.max(1);

    if stride == 1 {
        scratch_y.resize(vis_count, f32::NAN);
        simd_kernels::project_linear_y_to_f32(
            &values[vis_start..vis_end],
            transform.domain_max,
            transform.scale_y(),
            f64::from(transform.draw_y),
            scratch_y,
        );
        let mut pts = Vec::with_capacity(vis_count);
        for (local_i, &y) in scratch_y.iter().enumerate().take(vis_count) {
            if y.is_finite() {
                let x = proj.index_to_x(vis_start + local_i);
                pts.push(LogicalPoint::new(px(x), px(y)));
            } else if pts.len() >= 2 {
                content.push_polyline(PolylineLayer::new(std::mem::take(&mut pts), px(1.2), color));
            } else {
                pts.clear();
            }
        }
        if pts.len() >= 2 {
            content.push_polyline(PolylineLayer::new(pts, px(1.2), color));
        }
    } else {
        let mut pts = Vec::with_capacity(vis_count / stride + 2);
        let mut i = vis_start;
        while i < vis_end {
            let v = values[i];
            if v.is_finite() {
                let x = proj.index_to_x(i);
                let y = transform.domain_to_y(v);
                pts.push(LogicalPoint::new(px(x), px(y)));
            } else if pts.len() >= 2 {
                content.push_polyline(PolylineLayer::new(std::mem::take(&mut pts), px(1.2), color));
            } else {
                pts.clear();
            }
            i += stride;
        }
        if pts.len() >= 2 {
            content.push_polyline(PolylineLayer::new(pts, px(1.2), color));
        }
    }
}

fn build_x_ticks(
    timestamps: &[i64],
    proj: XProjection,
    vis: VisibleRange,
    step_px: f32,
    plot_w: f32,
    timeframe: TimeFrame,
    offset: UtcOffset,
) -> Vec<XTick> {
    if timestamps.is_empty() || vis.slot_start >= vis.slot_end || plot_w < 60.0 {
        return Vec::new();
    }
    let min_gap_px = 114.0f32;
    let bar_step = (min_gap_px / step_px.max(0.5)).ceil().max(1.0) as i64;
    let rem = vis.slot_start.rem_euclid(bar_step);
    let first_slot = if rem == 0 {
        vis.slot_start
    } else {
        vis.slot_start + (bar_step - rem)
    };
    let tf_ms = timeframe_millis(timeframe);
    let mut ticks = Vec::with_capacity(((plot_w / min_gap_px) as usize) + 2);
    let mut prev_day = None;
    let mut slot = first_slot;
    while slot < vis.slot_end {
        let x = proj.slot_to_x(slot);
        if x >= 52.0
            && x <= plot_w - 52.0
            && let Some(ts) = slot_timestamp(timestamps, slot, tf_ms)
        {
            let (label, day) = format_axis_tick(ts, timeframe, offset, prev_day);
            prev_day = day;
            ticks.push(XTick { x, label });
        }
        slot = slot.saturating_add(bar_step);
    }
    ticks
}

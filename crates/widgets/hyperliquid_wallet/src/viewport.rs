use ui::{
    controls::plot::scale::PlotRect,
    math::{clamp_f32, clamp_f64},
};

pub const SIDEBAR_WIDTH_PX: f32 = 216.0;
pub const SIDEBAR_BREAKPOINT_PX: f32 = 720.0;
pub const WIDE_BREAKPOINT_PX: f32 = 840.0;
pub const NARROW_BREAKPOINT_PX: f32 = 500.0;
pub const TOOLBAR_COMPACT_BREAKPOINT_PX: f32 = 540.0;
pub const TOOLBAR_ULTRA_NARROW_BREAKPOINT_PX: f32 = 480.0;
pub const HYSTERESIS_PX: f32 = 8.0;

pub const OVERVIEW_CARD_GAP_PX: f32 = 8.0;
pub const OVERVIEW_MIN_CARD_WIDTH_PX: f32 = 220.0;
pub const OVERVIEW_MAX_CARD_WIDTH_PX: f32 = 340.0;
pub const OVERVIEW_IDEAL_CARD_WIDTH_PX: f32 = 264.0;

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum WidthTier {
    Narrow,
    Medium,
    #[default]
    Wide,
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum ToolbarTier {
    #[default]
    Full,
    Compact,
    UltraNarrow,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewportLayout {
    pub pane_width: f32,
    pub sidebar_auto_visible: bool,
    pub sidebar_visible: bool,
    pub content_width: f32,
    pub width_tier: WidthTier,
    pub toolbar_tier: ToolbarTier,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ViewportState {
    initialized: bool,
    pub sidebar_auto_visible: bool,
    pub width_tier: WidthTier,
    pub toolbar_tier: ToolbarTier,
}

impl Default for ViewportState {
    fn default() -> Self {
        Self {
            initialized: false,
            sidebar_auto_visible: true,
            width_tier: WidthTier::Wide,
            toolbar_tier: ToolbarTier::Full,
        }
    }
}

impl ViewportState {
    pub fn update(&mut self, raw_pane_width: f32, user_collapsed: bool) -> ViewportLayout {
        let pane_width = if raw_pane_width.is_finite() && raw_pane_width > 0.0 {
            raw_pane_width
        } else {
            0.0
        };

        if !self.initialized {
            self.initialized = true;
            self.sidebar_auto_visible = pane_width >= SIDEBAR_BREAKPOINT_PX;
            let content_w =
                compute_content_width(pane_width, self.sidebar_auto_visible && !user_collapsed);
            self.width_tier = if content_w < NARROW_BREAKPOINT_PX {
                WidthTier::Narrow
            } else if content_w < WIDE_BREAKPOINT_PX {
                WidthTier::Medium
            } else {
                WidthTier::Wide
            };
            self.toolbar_tier = if content_w < TOOLBAR_ULTRA_NARROW_BREAKPOINT_PX {
                ToolbarTier::UltraNarrow
            } else if content_w < TOOLBAR_COMPACT_BREAKPOINT_PX {
                ToolbarTier::Compact
            } else {
                ToolbarTier::Full
            };
        } else {
            if self.sidebar_auto_visible {
                if pane_width < SIDEBAR_BREAKPOINT_PX - HYSTERESIS_PX {
                    self.sidebar_auto_visible = false;
                }
            } else if pane_width >= SIDEBAR_BREAKPOINT_PX + HYSTERESIS_PX {
                self.sidebar_auto_visible = true;
            }

            let content_w =
                compute_content_width(pane_width, self.sidebar_auto_visible && !user_collapsed);
            self.width_tier = update_width_tier(self.width_tier, content_w);
            self.toolbar_tier = update_toolbar_tier(self.toolbar_tier, content_w);
        }

        let sidebar_visible = self.sidebar_auto_visible && !user_collapsed;
        let content_width = compute_content_width(pane_width, sidebar_visible);

        ViewportLayout {
            pane_width,
            sidebar_auto_visible: self.sidebar_auto_visible,
            sidebar_visible,
            content_width,
            width_tier: self.width_tier,
            toolbar_tier: self.toolbar_tier,
        }
    }
}

fn compute_content_width(pane_width: f32, sidebar_visible: bool) -> f32 {
    if !pane_width.is_finite() || pane_width <= 0.0 {
        return 0.0;
    }
    if sidebar_visible {
        (pane_width - SIDEBAR_WIDTH_PX - 1.0).max(0.0)
    } else {
        pane_width
    }
}

fn update_width_tier(current: WidthTier, content_w: f32) -> WidthTier {
    match current {
        WidthTier::Wide => {
            if content_w < NARROW_BREAKPOINT_PX - HYSTERESIS_PX {
                WidthTier::Narrow
            } else if content_w < WIDE_BREAKPOINT_PX - HYSTERESIS_PX {
                WidthTier::Medium
            } else {
                WidthTier::Wide
            }
        }
        WidthTier::Medium => {
            if content_w < NARROW_BREAKPOINT_PX - HYSTERESIS_PX {
                WidthTier::Narrow
            } else if content_w >= WIDE_BREAKPOINT_PX + HYSTERESIS_PX {
                WidthTier::Wide
            } else {
                WidthTier::Medium
            }
        }
        WidthTier::Narrow => {
            if content_w >= WIDE_BREAKPOINT_PX + HYSTERESIS_PX {
                WidthTier::Wide
            } else if content_w >= NARROW_BREAKPOINT_PX + HYSTERESIS_PX {
                WidthTier::Medium
            } else {
                WidthTier::Narrow
            }
        }
    }
}

fn update_toolbar_tier(current: ToolbarTier, content_w: f32) -> ToolbarTier {
    match current {
        ToolbarTier::Full => {
            if content_w < TOOLBAR_ULTRA_NARROW_BREAKPOINT_PX - HYSTERESIS_PX {
                ToolbarTier::UltraNarrow
            } else if content_w < TOOLBAR_COMPACT_BREAKPOINT_PX - HYSTERESIS_PX {
                ToolbarTier::Compact
            } else {
                ToolbarTier::Full
            }
        }
        ToolbarTier::Compact => {
            if content_w < TOOLBAR_ULTRA_NARROW_BREAKPOINT_PX - HYSTERESIS_PX {
                ToolbarTier::UltraNarrow
            } else if content_w >= TOOLBAR_COMPACT_BREAKPOINT_PX + HYSTERESIS_PX {
                ToolbarTier::Full
            } else {
                ToolbarTier::Compact
            }
        }
        ToolbarTier::UltraNarrow => {
            if content_w >= TOOLBAR_COMPACT_BREAKPOINT_PX + HYSTERESIS_PX {
                ToolbarTier::Full
            } else if content_w >= TOOLBAR_ULTRA_NARROW_BREAKPOINT_PX + HYSTERESIS_PX {
                ToolbarTier::Compact
            } else {
                ToolbarTier::UltraNarrow
            }
        }
    }
}

pub fn solve_grid_columns(inner_w: f32, prev_cols: usize) -> (usize, f32) {
    let w = if inner_w.is_finite() && inner_w > 0.0 {
        inner_w.max(120.0)
    } else {
        320.0
    };
    let max_fit = ((w + OVERVIEW_CARD_GAP_PX) / (OVERVIEW_MIN_CARD_WIDTH_PX + OVERVIEW_CARD_GAP_PX))
        .floor()
        .max(1.0) as usize;
    let min_fit = ((w + OVERVIEW_CARD_GAP_PX) / (OVERVIEW_MAX_CARD_WIDTH_PX + OVERVIEW_CARD_GAP_PX))
        .ceil()
        .max(1.0) as usize;

    let cols = if min_fit <= max_fit {
        if prev_cols >= min_fit && prev_cols <= max_fit {
            prev_cols
        } else {
            let ideal = ((w + OVERVIEW_CARD_GAP_PX)
                / (OVERVIEW_IDEAL_CARD_WIDTH_PX + OVERVIEW_CARD_GAP_PX))
                .round()
                .max(1.0) as usize;
            ideal.clamp(min_fit, max_fit)
        }
    } else {
        max_fit
    };

    let cols = cols.max(1);
    let total_gap = OVERVIEW_CARD_GAP_PX * (cols.saturating_sub(1) as f32);
    let card_w = ((w - total_gap).max(1.0) / (cols as f32)).max(1.0);
    (cols, card_w)
}

pub fn make_plot_rect(
    canvas_w: f32,
    canvas_h: f32,
    pad_left: f32,
    pad_top: f32,
    pad_right: f32,
    pad_bottom: f32,
) -> Option<PlotRect> {
    if !(canvas_w.is_finite()
        && canvas_h.is_finite()
        && pad_left.is_finite()
        && pad_top.is_finite()
        && pad_right.is_finite()
        && pad_bottom.is_finite()
        && canvas_w > 0.0
        && canvas_h > 0.0)
    {
        return None;
    }
    let pl = pad_left.max(0.0);
    let pt = pad_top.max(0.0);
    let pr = pad_right.max(0.0);
    let pb = pad_bottom.max(0.0);
    let width = canvas_w - pl - pr;
    let height = canvas_h - pt - pb;
    if !(width.is_finite() && height.is_finite() && width > 1.0 && height > 1.0) {
        return None;
    }
    Some(PlotRect::new(pl, pt, width, height))
}

#[inline]
pub fn timestamp_to_plot_x(plot: PlotRect, ts_ms: i64, min_ts: i64, max_ts: i64) -> f32 {
    if !(plot.x.is_finite() && plot.width.is_finite() && plot.width > 0.0) {
        return 0.0;
    }
    let span = max_ts.saturating_sub(min_ts);
    if span <= 0 {
        return plot.x + plot.width * 0.5;
    }
    let t = clamp_f64(
        (ts_ms.saturating_sub(min_ts)) as f64 / span as f64,
        0.0,
        1.0,
    ) as f32;
    plot.x + t * plot.width
}

#[inline]
pub fn clamp_overlay_origin(origin: f32, span: f32, len: f32, lo: f32) -> f32 {
    if !(span.is_finite() && len.is_finite() && lo.is_finite()) {
        return 0.0;
    }
    let avail = (span - len.max(0.0)).max(0.0);
    let hi = (lo + avail).max(lo);
    clamp_f32(origin, lo, hi)
}

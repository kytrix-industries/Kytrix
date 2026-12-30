use ui::{
    controls::plot::scale::PlotRect,
    math::{clamp_f32, clamp_f64},
};

pub const LEFT_LIST_WIDTH_PX: f32 = 220.0;
pub const LEFT_LIST_HIDE_BREAKPOINT_PX: f32 = 760.0;
pub const MASTER_TABLE_NARROW_BREAKPOINT_PX: f32 = 560.0;
pub const MASTER_TABLE_WIDE_BREAKPOINT_PX: f32 = 760.0;
pub const MASTER_TOOLBAR_COMPACT_BREAKPOINT_PX: f32 = 520.0;
pub const WIDE_BREAKPOINT_PX: f32 = 840.0;
pub const NARROW_BREAKPOINT_PX: f32 = 500.0;
pub const DETAIL_TOOLBAR_COMPACT_BREAKPOINT_PX: f32 = 520.0;
pub const DETAIL_TOOLBAR_ULTRA_NARROW_BREAKPOINT_PX: f32 = 440.0;
pub const HYSTERESIS_PX: f32 = 8.0;

pub const MASTER_CARD_GAP_PX: f32 = 8.0;
pub const MASTER_MIN_CARD_WIDTH_PX: f32 = 228.0;
pub const MASTER_MAX_CARD_WIDTH_PX: f32 = 340.0;
pub const MASTER_IDEAL_CARD_WIDTH_PX: f32 = 264.0;
pub const MASTER_SINGLE_COL_MAX_INNER_W_PX: f32 = 463.0;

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
    pub detail_open: bool,
    pub left_list_visible: bool,
    pub master_toolbar_compact: bool,
    pub master_table_tier: WidthTier,
    pub content_width: f32,
    pub width_tier: WidthTier,
    pub toolbar_tier: ToolbarTier,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ViewportState {
    initialized: bool,
    pub left_list_wide: bool,
    pub master_toolbar_compact: bool,
    pub master_table_tier: WidthTier,
    pub width_tier: WidthTier,
    pub toolbar_tier: ToolbarTier,
}

impl Default for ViewportState {
    fn default() -> Self {
        Self {
            initialized: false,
            left_list_wide: true,
            master_toolbar_compact: false,
            master_table_tier: WidthTier::Wide,
            width_tier: WidthTier::Wide,
            toolbar_tier: ToolbarTier::Full,
        }
    }
}

impl ViewportState {
    pub fn update(&mut self, raw_pane_width: f32, detail_open: bool) -> ViewportLayout {
        let pane_width = if raw_pane_width.is_finite() && raw_pane_width > 0.0 {
            raw_pane_width
        } else {
            0.0
        };

        if !self.initialized {
            self.initialized = true;
            self.left_list_wide = pane_width >= LEFT_LIST_HIDE_BREAKPOINT_PX;
            self.master_toolbar_compact = pane_width < MASTER_TOOLBAR_COMPACT_BREAKPOINT_PX;
            self.master_table_tier = if pane_width < MASTER_TABLE_NARROW_BREAKPOINT_PX {
                WidthTier::Narrow
            } else if pane_width < MASTER_TABLE_WIDE_BREAKPOINT_PX {
                WidthTier::Medium
            } else {
                WidthTier::Wide
            };
            let content_w =
                compute_detail_content_width(pane_width, detail_open && self.left_list_wide);
            self.width_tier = if content_w < NARROW_BREAKPOINT_PX {
                WidthTier::Narrow
            } else if content_w < WIDE_BREAKPOINT_PX {
                WidthTier::Medium
            } else {
                WidthTier::Wide
            };
            self.toolbar_tier = if content_w < DETAIL_TOOLBAR_ULTRA_NARROW_BREAKPOINT_PX {
                ToolbarTier::UltraNarrow
            } else if content_w < DETAIL_TOOLBAR_COMPACT_BREAKPOINT_PX {
                ToolbarTier::Compact
            } else {
                ToolbarTier::Full
            };
        } else {
            if self.left_list_wide {
                if pane_width < LEFT_LIST_HIDE_BREAKPOINT_PX - HYSTERESIS_PX {
                    self.left_list_wide = false;
                }
            } else if pane_width >= LEFT_LIST_HIDE_BREAKPOINT_PX + HYSTERESIS_PX {
                self.left_list_wide = true;
            }

            if self.master_toolbar_compact {
                if pane_width >= MASTER_TOOLBAR_COMPACT_BREAKPOINT_PX + HYSTERESIS_PX {
                    self.master_toolbar_compact = false;
                }
            } else if pane_width < MASTER_TOOLBAR_COMPACT_BREAKPOINT_PX - HYSTERESIS_PX {
                self.master_toolbar_compact = true;
            }

            self.master_table_tier = update_three_tier(
                self.master_table_tier,
                pane_width,
                MASTER_TABLE_NARROW_BREAKPOINT_PX,
                MASTER_TABLE_WIDE_BREAKPOINT_PX,
            );

            let content_w =
                compute_detail_content_width(pane_width, detail_open && self.left_list_wide);
            self.width_tier = update_three_tier(
                self.width_tier,
                content_w,
                NARROW_BREAKPOINT_PX,
                WIDE_BREAKPOINT_PX,
            );
            self.toolbar_tier = update_toolbar_tier(self.toolbar_tier, content_w);
        }

        let left_list_visible = detail_open && self.left_list_wide;
        let content_width = compute_detail_content_width(pane_width, left_list_visible);

        ViewportLayout {
            pane_width,
            detail_open,
            left_list_visible,
            master_toolbar_compact: self.master_toolbar_compact,
            master_table_tier: self.master_table_tier,
            content_width,
            width_tier: self.width_tier,
            toolbar_tier: self.toolbar_tier,
        }
    }
}

fn compute_detail_content_width(pane_width: f32, left_list_visible: bool) -> f32 {
    if !pane_width.is_finite() || pane_width <= 0.0 {
        return 0.0;
    }
    if left_list_visible {
        (pane_width - LEFT_LIST_WIDTH_PX - 1.0).max(0.0)
    } else {
        pane_width
    }
}

fn update_three_tier(current: WidthTier, width: f32, narrow_bp: f32, wide_bp: f32) -> WidthTier {
    match current {
        WidthTier::Wide => {
            if width < narrow_bp - HYSTERESIS_PX {
                WidthTier::Narrow
            } else if width < wide_bp - HYSTERESIS_PX {
                WidthTier::Medium
            } else {
                WidthTier::Wide
            }
        }
        WidthTier::Medium => {
            if width < narrow_bp - HYSTERESIS_PX {
                WidthTier::Narrow
            } else if width >= wide_bp + HYSTERESIS_PX {
                WidthTier::Wide
            } else {
                WidthTier::Medium
            }
        }
        WidthTier::Narrow => {
            if width >= wide_bp + HYSTERESIS_PX {
                WidthTier::Wide
            } else if width >= narrow_bp + HYSTERESIS_PX {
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
            if content_w < DETAIL_TOOLBAR_ULTRA_NARROW_BREAKPOINT_PX - HYSTERESIS_PX {
                ToolbarTier::UltraNarrow
            } else if content_w < DETAIL_TOOLBAR_COMPACT_BREAKPOINT_PX - HYSTERESIS_PX {
                ToolbarTier::Compact
            } else {
                ToolbarTier::Full
            }
        }
        ToolbarTier::Compact => {
            if content_w < DETAIL_TOOLBAR_ULTRA_NARROW_BREAKPOINT_PX - HYSTERESIS_PX {
                ToolbarTier::UltraNarrow
            } else if content_w >= DETAIL_TOOLBAR_COMPACT_BREAKPOINT_PX + HYSTERESIS_PX {
                ToolbarTier::Full
            } else {
                ToolbarTier::Compact
            }
        }
        ToolbarTier::UltraNarrow => {
            if content_w >= DETAIL_TOOLBAR_COMPACT_BREAKPOINT_PX + HYSTERESIS_PX {
                ToolbarTier::Full
            } else if content_w >= DETAIL_TOOLBAR_ULTRA_NARROW_BREAKPOINT_PX + HYSTERESIS_PX {
                ToolbarTier::Compact
            } else {
                ToolbarTier::UltraNarrow
            }
        }
    }
}

pub fn solve_master_grid_columns(inner_w: f32, prev_cols: usize) -> (usize, f32) {
    let w = if inner_w.is_finite() && inner_w > 0.0 {
        inner_w.max(120.0)
    } else {
        320.0
    };
    if w <= MASTER_SINGLE_COL_MAX_INNER_W_PX {
        return (1, w);
    }

    let max_fit = ((w + MASTER_CARD_GAP_PX) / (MASTER_MIN_CARD_WIDTH_PX + MASTER_CARD_GAP_PX))
        .floor()
        .max(1.0) as usize;
    let min_fit = ((w + MASTER_CARD_GAP_PX) / (MASTER_MAX_CARD_WIDTH_PX + MASTER_CARD_GAP_PX))
        .ceil()
        .max(1.0) as usize;

    let cols = if min_fit <= max_fit {
        if prev_cols >= min_fit && prev_cols <= max_fit {
            prev_cols
        } else {
            let ideal = ((w + MASTER_CARD_GAP_PX)
                / (MASTER_IDEAL_CARD_WIDTH_PX + MASTER_CARD_GAP_PX))
                .round()
                .max(1.0) as usize;
            ideal.clamp(min_fit, max_fit)
        }
    } else {
        max_fit
    };

    let cols = cols.max(1);
    let total_gap = MASTER_CARD_GAP_PX * (cols.saturating_sub(1) as f32);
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

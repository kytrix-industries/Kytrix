use smol_str::SmolStr;

use crate::{
    controls::virtual_list::VisibleCols,
    math::{clamp_f32, px},
    style::LayoutStyle,
    text::shaper::TextAlign,
};

pub const MAX_TABLE_COL_SLOTS: usize = 64;
const MIN_COLUMN_WIDTH_PX: f32 = 16.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SortDirection {
    Asc,
    Desc,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SortCycle {
    #[default]
    ToggleDescAsc,
    TriStateWithReset,
}

impl SortCycle {
    pub const fn next(self, current: Option<SortDirection>) -> Option<SortDirection> {
        match (self, current) {
            (Self::ToggleDescAsc, None | Some(SortDirection::Asc)) => Some(SortDirection::Desc),
            (Self::ToggleDescAsc, Some(SortDirection::Desc)) => Some(SortDirection::Asc),
            (Self::TriStateWithReset, None) => Some(SortDirection::Desc),
            (Self::TriStateWithReset, Some(SortDirection::Desc)) => Some(SortDirection::Asc),
            (Self::TriStateWithReset, Some(SortDirection::Asc)) => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TableSortState {
    pub column_id: &'static str,
    pub direction: SortDirection,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ColumnAlign {
    #[default]
    Start,
    Center,
    End,
}

impl ColumnAlign {
    pub const fn to_text_align(self) -> TextAlign {
        match self {
            Self::Start => TextAlign::Start,
            Self::Center => TextAlign::Center,
            Self::End => TextAlign::End,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ColumnWidth {
    Fixed(f32),
    Flex(f32),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ColumnSpec {
    pub id: &'static str,
    pub label: SmolStr,
    pub width: ColumnWidth,
    pub align: ColumnAlign,
    pub sortable: bool,
    pub min_table_width: Option<f32>,
}

impl ColumnSpec {
    pub fn new(id: &'static str, label: impl Into<SmolStr>, width: ColumnWidth) -> Self {
        Self {
            id,
            label: label.into(),
            width,
            align: ColumnAlign::Start,
            sortable: false,
            min_table_width: None,
        }
    }

    pub fn fixed(id: &'static str, label: impl Into<SmolStr>, width_px: f32) -> Self {
        Self::new(id, label, ColumnWidth::Fixed(width_px))
    }

    pub fn flex(id: &'static str, label: impl Into<SmolStr>, weight: f32) -> Self {
        Self::new(id, label, ColumnWidth::Flex(weight))
    }

    pub const fn align(mut self, align: ColumnAlign) -> Self {
        self.align = align;
        self
    }

    pub const fn sortable(mut self, sortable: bool) -> Self {
        self.sortable = sortable;
        self
    }

    pub const fn min_table_width(mut self, min_w: f32) -> Self {
        self.min_table_width = Some(min_w);
        self
    }

    pub fn is_visible_at(&self, table_width: f32) -> bool {
        let Some(min_w) = self.min_table_width else {
            return true;
        };
        if !(min_w.is_finite() && min_w > 0.0) {
            return true;
        }
        table_width.is_finite() && table_width >= min_w
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TableBreakpoints {
    pub compact_below: Option<f32>,
    pub compact_row_height: Option<f32>,
}

impl TableBreakpoints {
    pub fn is_compact(&self, table_width: f32) -> bool {
        let Some(cutoff) = self.compact_below else {
            return false;
        };
        table_width.is_finite() && cutoff.is_finite() && cutoff > 0.0 && table_width < cutoff
    }

    pub fn row_height_for(&self, normal_row_height: f32, table_width: f32) -> f32 {
        if self.is_compact(table_width)
            && let Some(h) = self.compact_row_height
            && h.is_finite()
            && h > 0.0
        {
            return h;
        }
        if normal_row_height.is_finite() && normal_row_height > 0.0 {
            normal_row_height
        } else {
            28.0
        }
    }
}

pub fn sanitize_col_width(raw: f32) -> f32 {
    if raw.is_finite() && raw >= MIN_COLUMN_WIDTH_PX {
        raw
    } else {
        MIN_COLUMN_WIDTH_PX
    }
}

pub fn apply_column_layout(col: &ColumnSpec, base: LayoutStyle) -> LayoutStyle {
    let sized = match col.width {
        ColumnWidth::Fixed(w) => base.width(px(sanitize_col_width(w))).flex_shrink(0.0),
        ColumnWidth::Flex(weight) => {
            let w = if weight.is_finite() && weight > 0.0 {
                weight
            } else {
                1.0
            };
            base.flex_grow(w)
                .flex_basis(px(0.0))
                .flex_shrink(1.0)
                .min_width(px(0.0))
        }
    };
    match col.align {
        ColumnAlign::Start => sized,
        ColumnAlign::Center => sized.justify_center(),
        ColumnAlign::End => sized.justify_end(),
    }
}

pub fn compute_frozen_width(
    columns: &[ColumnSpec],
    frozen_leading_cols: usize,
    table_width: f32,
    padding_x: f32,
    col_gap: f32,
) -> f32 {
    let n = frozen_leading_cols.min(columns.len());
    if n == 0 {
        return 0.0;
    }
    let gap = if col_gap.is_finite() && col_gap > 0.0 {
        col_gap
    } else {
        0.0
    };
    let pad = if padding_x.is_finite() && padding_x > 0.0 {
        padding_x
    } else {
        0.0
    };
    let mut sum = 0.0_f32;
    let mut vis_count = 0usize;
    for col in &columns[..n] {
        if !col.is_visible_at(table_width) {
            continue;
        }
        let w = match col.width {
            ColumnWidth::Fixed(px_w) => sanitize_col_width(px_w),
            ColumnWidth::Flex(weight) => sanitize_col_width(weight * 80.0),
        };
        sum += w;
        vis_count += 1;
    }
    if vis_count == 0 {
        return 0.0;
    }
    sum + gap * vis_count.saturating_sub(1) as f32 + pad * 2.0
}

pub fn resolve_scrollable_col_widths(
    columns: &[ColumnSpec],
    frozen_leading_cols: usize,
    table_width: f32,
    out: &mut Vec<f32>,
) -> f32 {
    out.clear();
    let start = frozen_leading_cols.min(columns.len());
    let mut total = 0.0_f32;
    for col in &columns[start..] {
        if !col.is_visible_at(table_width) {
            out.push(0.0);
            continue;
        }
        let w = match col.width {
            ColumnWidth::Fixed(px_w) => sanitize_col_width(px_w),
            ColumnWidth::Flex(weight) => sanitize_col_width(weight * 96.0),
        };
        out.push(w);
        total += w;
    }
    total
}

pub fn resolve_horizontal_window(
    col_widths: &[f32],
    scroll_x: f32,
    viewport_w: f32,
    overscan: usize,
) -> (VisibleCols, f32) {
    if col_widths.is_empty() {
        return (VisibleCols::default(), 0.0);
    }
    let total_w: f32 = col_widths
        .iter()
        .copied()
        .filter(|w| w.is_finite() && *w > 0.0)
        .sum();
    let vp_w = if viewport_w.is_finite() && viewport_w > 0.0 {
        viewport_w
    } else {
        0.0
    };
    let max_scroll = (total_w - vp_w).max(0.0);
    let clean_scroll = if scroll_x.is_finite() { scroll_x } else { 0.0 };
    let clamped_scroll = clamp_f32(clean_scroll, 0.0, max_scroll);
    if vp_w <= 0.0 || total_w <= 0.0 {
        let count = col_widths.len().min(MAX_TABLE_COL_SLOTS);
        return (
            VisibleCols {
                start: 0,
                count,
                sub_x: 0.0,
            },
            total_w,
        );
    }

    let mut acc = 0.0_f32;
    let mut first = 0usize;
    let mut found_first = false;
    let mut first_offset = 0.0_f32;
    for (idx, &raw_w) in col_widths.iter().enumerate() {
        let w = if raw_w.is_finite() && raw_w > 0.0 {
            raw_w
        } else {
            0.0
        };
        if !found_first && acc + w > clamped_scroll {
            first = idx;
            first_offset = acc;
            found_first = true;
            break;
        }
        acc += w;
    }
    if !found_first {
        first = col_widths.len().saturating_sub(1);
        first_offset = (total_w - col_widths[first].max(0.0)).max(0.0);
    }

    let start = first.saturating_sub(overscan);
    let mut start_offset = first_offset;
    for &raw_w in &col_widths[start..first] {
        if raw_w.is_finite() && raw_w > 0.0 {
            start_offset -= raw_w;
        }
    }
    start_offset = start_offset.max(0.0);

    let view_end = clamped_scroll + vp_w;
    let mut cur = start_offset;
    let mut end = start;
    while end < col_widths.len() {
        let w = col_widths[end];
        if w.is_finite() && w > 0.0 {
            cur += w;
        }
        end += 1;
        if cur >= view_end {
            break;
        }
    }
    let final_end = end.saturating_add(overscan).min(col_widths.len());
    let count = final_end.saturating_sub(start).min(MAX_TABLE_COL_SLOTS);
    let sub_x = (clamped_scroll - start_offset).max(0.0);
    (
        VisibleCols {
            start,
            count,
            sub_x,
        },
        total_w,
    )
}

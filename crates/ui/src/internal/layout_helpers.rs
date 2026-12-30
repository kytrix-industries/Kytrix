use crate::{
    color::Color,
    math::{LogicalEdges, LogicalPx, px},
    style::{LayoutStyle, VisualStyle},
};

pub(crate) fn ls() -> LayoutStyle {
    LayoutStyle::default()
}

pub(crate) fn row_bar(h: LogicalPx, pad_x: LogicalPx, gap: f32) -> LayoutStyle {
    ls().row()
        .width_percent(1.0)
        .height(h)
        .padding(LogicalEdges::xy(pad_x, px(0.0)))
        .align_center()
        .gap(px(gap), px(0.0))
}

pub(crate) fn fill_col() -> LayoutStyle {
    ls().column()
        .fill()
        .min_size(px(0.0), px(0.0))
        .overflow_hidden()
}

pub(crate) fn row_c(gap: f32) -> LayoutStyle {
    ls().row().align_center().gap(px(gap), px(0.0))
}

pub(crate) fn row_w(gap: f32) -> LayoutStyle {
    ls().row().width_percent(1.0).gap(px(gap), px(0.0))
}

pub(crate) fn col_w(gap: f32) -> LayoutStyle {
    ls().column().width_percent(1.0).gap(px(0.0), px(gap))
}

pub(crate) fn col_g(gap: f32) -> LayoutStyle {
    ls().column().gap(px(0.0), px(gap))
}

pub(crate) fn bg_vis(bg: Color, r: LogicalPx) -> VisualStyle {
    VisualStyle::default().with_background(bg).with_radius(r)
}

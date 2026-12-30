use crate::{
    app::Window,
    canvas::{BarInstance, CanvasContent},
    color::Color,
    context::UiContext,
    internal::layout_helpers::ls,
    math::{LogicalPx, px},
    theme::IconSize,
    tree::NodeId,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StackedBarRow {
    pub left: Color,
    pub right: Color,
}

impl StackedBarRow {
    pub const fn new(left: Color, right: Color) -> Self {
        Self { left, right }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StackedBarSplit {
    #[default]
    Asymmetric,
    Equal,
}

const Y_RANGES: [(f32, f32); 4] = [(1.0, 3.0), (5.0, 7.0), (9.0, 11.0), (13.0, 15.0)];

fn build_canvas(rows: [StackedBarRow; 4], split: StackedBarSplit, size: f32) -> CanvasContent {
    let scale = if size.is_finite() && size > 0.0 {
        size / 16.0
    } else {
        1.0
    };
    let ((lx, lw), (rx, rw)) = match split {
        StackedBarSplit::Equal => ((4.0, 6.0), (12.0, 6.0)),
        StackedBarSplit::Asymmetric => ((3.5, 5.0), (11.5, 7.0)),
    };
    let mut bars = Vec::with_capacity(8);
    for (row, &(y0, y1)) in rows.iter().zip(Y_RANGES.iter()) {
        bars.push(BarInstance::volume_bar(
            lx * scale,
            lw * scale,
            y0 * scale,
            y1 * scale,
            row.left,
        ));
        bars.push(BarInstance::volume_bar(
            rx * scale,
            rw * scale,
            y0 * scale,
            y1 * scale,
            row.right,
        ));
    }
    let mut content = CanvasContent::new();
    content.push_bars(bars);
    content
}

#[derive(Clone, Copy, Debug)]
pub struct StackedBarGlyph {
    rows: [StackedBarRow; 4],
    split: StackedBarSplit,
    size: LogicalPx,
}

impl StackedBarGlyph {
    pub const fn new(rows: [StackedBarRow; 4]) -> Self {
        Self {
            rows,
            split: StackedBarSplit::Asymmetric,
            size: IconSize::Sm.px(),
        }
    }

    pub const fn split(mut self, split: StackedBarSplit) -> Self {
        self.split = split;
        self
    }

    pub const fn size(mut self, size: LogicalPx) -> Self {
        self.size = size;
        self
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> StackedBarGlyphHandle {
        let size = if self.size.0.is_finite() && self.size.0 > 0.0 {
            self.size.0
        } else {
            IconSize::Sm.px().0
        };
        let node = ctx.mount_canvas_internal(
            parent,
            build_canvas(self.rows, self.split, size),
            ls().size(px(size), px(size)).flex_shrink(0.0),
        );
        ctx.set_pointer_transparent(node);
        ctx.set_a11y_hidden(node, true);
        StackedBarGlyphHandle {
            node,
            rows: self.rows,
            split: self.split,
            size,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct StackedBarGlyphHandle {
    node: NodeId,
    rows: [StackedBarRow; 4],
    split: StackedBarSplit,
    size: f32,
}

impl StackedBarGlyphHandle {
    pub const fn node(&self) -> NodeId {
        self.node
    }

    pub const fn rows(&self) -> [StackedBarRow; 4] {
        self.rows
    }

    pub const fn split(&self) -> StackedBarSplit {
        self.split
    }

    pub fn set_rows(
        &mut self,
        window: &mut Window,
        rows: [StackedBarRow; 4],
        split: StackedBarSplit,
    ) -> bool {
        if !window.is_alive(self.node) {
            return false;
        }
        if self.rows == rows && self.split == split {
            return false;
        }
        self.rows = rows;
        self.split = split;
        window.set_canvas_internal(self.node, build_canvas(rows, split, self.size));
        true
    }
}

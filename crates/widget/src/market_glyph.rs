use ui::{
    app::Window,
    context::UiContext,
    controls::stacked_bar_glyph::{
        StackedBarGlyph, StackedBarGlyphHandle, StackedBarRow, StackedBarSplit,
    },
    theme::Theme,
    tree::NodeId,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarketModeGlyphKind {
    OrderBookBoth,
    StreamUnified,
    StreamSplit,
    UpOnly,
    DownOnly,
}

fn resolve_rows(
    kind: MarketModeGlyphKind,
    theme: &Theme,
    active: bool,
) -> ([StackedBarRow; 4], StackedBarSplit) {
    let alpha = if active { 1.0 } else { 0.65 };
    let up = theme.market_color(true).with_opacity(alpha);
    let down = theme.market_color(false).with_opacity(alpha);
    let neutral = if active {
        theme.palette.text_secondary
    } else {
        theme.palette.text_dim
    };
    let split = match kind {
        MarketModeGlyphKind::StreamSplit => StackedBarSplit::Equal,
        _ => StackedBarSplit::Asymmetric,
    };
    let rows = match kind {
        MarketModeGlyphKind::OrderBookBoth => [
            StackedBarRow::new(down, neutral),
            StackedBarRow::new(down, neutral),
            StackedBarRow::new(up, neutral),
            StackedBarRow::new(up, neutral),
        ],
        MarketModeGlyphKind::StreamUnified => [
            StackedBarRow::new(up, neutral),
            StackedBarRow::new(down, neutral),
            StackedBarRow::new(up, neutral),
            StackedBarRow::new(down, neutral),
        ],
        MarketModeGlyphKind::StreamSplit => [StackedBarRow::new(up, down); 4],
        MarketModeGlyphKind::UpOnly => [StackedBarRow::new(up, neutral); 4],
        MarketModeGlyphKind::DownOnly => [StackedBarRow::new(down, neutral); 4],
    };
    (rows, split)
}

#[derive(Clone, Copy, Debug)]
pub struct MarketModeGlyph {
    kind: MarketModeGlyphKind,
    active: bool,
}

impl MarketModeGlyph {
    pub const fn new(kind: MarketModeGlyphKind) -> Self {
        Self {
            kind,
            active: false,
        }
    }

    pub const fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> MarketModeGlyphHandle {
        let (rows, split) = resolve_rows(self.kind, &ctx.theme, self.active);
        let inner = StackedBarGlyph::new(rows).split(split).mount(ctx, parent);
        MarketModeGlyphHandle {
            inner,
            kind: self.kind,
            active: self.active,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct MarketModeGlyphHandle {
    inner: StackedBarGlyphHandle,
    kind: MarketModeGlyphKind,
    active: bool,
}

impl MarketModeGlyphHandle {
    pub const fn node(&self) -> NodeId {
        self.inner.node()
    }

    pub const fn kind(&self) -> MarketModeGlyphKind {
        self.kind
    }

    pub const fn active(&self) -> bool {
        self.active
    }

    pub fn sync(&mut self, window: &mut Window, theme: &Theme, active: bool) -> bool {
        let (rows, split) = resolve_rows(self.kind, theme, active);
        let changed = self.inner.set_rows(window, rows, split);
        self.active = active;
        changed
    }
}

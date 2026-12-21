use std::{cell::Cell, rc::Rc};

use kytrix_model::calendar::MarketSessionKind;
use smol_str::SmolStr;
use ui::{
    app::Window,
    color::Color,
    controls::feedback::BadgeTone,
    interaction::PopupId,
    kit::context::UiContext,
    math::{LogicalPoint, LogicalPx, LogicalRect, px},
    style::{Cursor, InheritValue, InheritedPatch, LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextOverflow, TextStyle, TextWrap},
    theme::{TextRole, Theme},
    tree::{FocusPolicy, NodeId},
};

use crate::{
    config::{CompareAxis, HeatmapSizing, MarketIndicesSortColumn, MarketIndicesView},
    engine::{DirectionFilter, StatusFilter},
    model::{MarketIndexDirection, MarketIndexTopic, ResolvedSessionState, SelectedMarketIndex},
};

pub const TOOLBAR_WIDE_BREAKPOINT_PX: f32 = 740.0;
pub const TOOLBAR_MEDIUM_BREAKPOINT_PX: f32 = 460.0;
pub const TABLE_FULL_BREAKPOINT_PX: f32 = 820.0;
pub const TABLE_STANDARD_BREAKPOINT_PX: f32 = 560.0;
pub const TABLE_COMPACT_BREAKPOINT_PX: f32 = 380.0;
pub const INSPECTOR_DOCK_BREAKPOINT_PX: f32 = 800.0;
pub const HOVER_DEBOUNCE_S: f64 = 0.18;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct MarketIndicesRenderCounters {
    pub toolbar_rebuilds: u64,
    pub slot_pool_rebuilds: u64,
    pub hover_card_rebuilds: u64,
    pub compare_base_rebuilds: u64,
    pub inspector_base_rebuilds: u64,
    pub heatmap_layout_rebuilds: u64,
    pub selector_pool_rebuilds: u64,
    pub slot_updates: u64,
}

thread_local! {
    static RENDER_COUNTERS: Cell<MarketIndicesRenderCounters> = const {
        Cell::new(MarketIndicesRenderCounters {
            toolbar_rebuilds: 0,
            slot_pool_rebuilds: 0,
            hover_card_rebuilds: 0,
            compare_base_rebuilds: 0,
            inspector_base_rebuilds: 0,
            heatmap_layout_rebuilds: 0,
            selector_pool_rebuilds: 0,
            slot_updates: 0,
        })
    };
}

pub fn reset_render_counters() {
    RENDER_COUNTERS.with(|c| c.set(MarketIndicesRenderCounters::default()));
}

pub fn render_counters() -> MarketIndicesRenderCounters {
    RENDER_COUNTERS.with(|c| c.get())
}

pub fn bump_toolbar_rebuild() {
    RENDER_COUNTERS.with(|c| {
        let mut s = c.get();
        s.toolbar_rebuilds = s.toolbar_rebuilds.wrapping_add(1);
        c.set(s);
    });
}

pub fn bump_slot_pool_rebuild() {
    RENDER_COUNTERS.with(|c| {
        let mut s = c.get();
        s.slot_pool_rebuilds = s.slot_pool_rebuilds.wrapping_add(1);
        c.set(s);
    });
}

pub fn bump_hover_card_rebuild() {
    RENDER_COUNTERS.with(|c| {
        let mut s = c.get();
        s.hover_card_rebuilds = s.hover_card_rebuilds.wrapping_add(1);
        c.set(s);
    });
}

pub fn bump_compare_base_rebuild() {
    RENDER_COUNTERS.with(|c| {
        let mut s = c.get();
        s.compare_base_rebuilds = s.compare_base_rebuilds.wrapping_add(1);
        c.set(s);
    });
}

pub fn bump_inspector_base_rebuild() {
    RENDER_COUNTERS.with(|c| {
        let mut s = c.get();
        s.inspector_base_rebuilds = s.inspector_base_rebuilds.wrapping_add(1);
        c.set(s);
    });
}

pub fn bump_heatmap_layout_rebuild() {
    RENDER_COUNTERS.with(|c| {
        let mut s = c.get();
        s.heatmap_layout_rebuilds = s.heatmap_layout_rebuilds.wrapping_add(1);
        c.set(s);
    });
}

pub fn bump_selector_pool_rebuild() {
    RENDER_COUNTERS.with(|c| {
        let mut s = c.get();
        s.selector_pool_rebuilds = s.selector_pool_rebuilds.wrapping_add(1);
        c.set(s);
    });
}

pub fn bump_slot_update() {
    RENDER_COUNTERS.with(|c| {
        let mut s = c.get();
        s.slot_updates = s.slot_updates.wrapping_add(1);
        c.set(s);
    });
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ToolbarWidthTier {
    Narrow,
    Medium,
    Wide,
}

impl ToolbarWidthTier {
    pub fn from_width(width: f32) -> Self {
        if width >= TOOLBAR_WIDE_BREAKPOINT_PX {
            Self::Wide
        } else if width >= TOOLBAR_MEDIUM_BREAKPOINT_PX {
            Self::Medium
        } else {
            Self::Narrow
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TableWidthTier {
    Minimal,
    Compact,
    Standard,
    Full,
}

impl TableWidthTier {
    pub fn from_width(width: f32) -> Self {
        if width >= TABLE_FULL_BREAKPOINT_PX {
            Self::Full
        } else if width >= TABLE_STANDARD_BREAKPOINT_PX {
            Self::Standard
        } else if width >= TABLE_COMPACT_BREAKPOINT_PX {
            Self::Compact
        } else {
            Self::Minimal
        }
    }

    pub const fn shows_change(self) -> bool {
        !matches!(self, Self::Minimal)
    }

    pub const fn shows_status(self) -> bool {
        !matches!(self, Self::Minimal)
    }

    pub const fn shows_sparkline(self) -> bool {
        matches!(self, Self::Standard | Self::Full)
    }

    pub const fn shows_range_bar(self) -> bool {
        matches!(self, Self::Full)
    }
}

#[derive(Clone, Debug)]
pub enum ViewAction {
    SwitchView(MarketIndicesView),
    OpenSelector,
    AddFeatured,
    TrimToQuota,
    InspectTopic(MarketIndexTopic),
    ToggleInspectorPane,
    CloseInspector,
    StepInspector(i32),
    TogglePin(MarketIndexTopic),
    ToggleCompare(MarketIndexTopic),
    RemoveTopic(MarketIndexTopic),
    CopyCode(MarketIndexTopic),
    CopySummary(MarketIndexTopic),
    ToggleGroupByCategory,
    ToggleCategoryCollapse(SmolStr),
    SetAllCollapsed(bool),
    SetSearch(SmolStr),
    SetCategoryFilter(Option<SmolStr>),
    SetStatusFilter(StatusFilter),
    SetDirectionFilter(DirectionFilter),
    ResetFilters,
    CycleSortColumn(MarketIndicesSortColumn),
    ResetManualSort,
    SetHeatmapSizing(HeatmapSizing),
    SetCompareAxis(CompareAxis),
    ReorderSelection {
        from_topic: MarketIndexTopic,
        to_topic: MarketIndexTopic,
    },
    ApplySelectorConfirm {
        selection: Vec<SelectedMarketIndex>,
        compare_topics: Vec<MarketIndexTopic>,
        pinned: Vec<MarketIndexTopic>,
    },
    SelectorQuotaReached,
    CloseSelector,
    HoverTargetChanged {
        topic: Option<MarketIndexTopic>,
        pos: LogicalPoint,
    },
    OpenContextMenu {
        topic: MarketIndexTopic,
        pos: LogicalPoint,
    },
    PopupDismissed(PopupId),
}

pub type ActionQueue = Rc<std::cell::RefCell<Vec<ViewAction>>>;

pub fn ls() -> LayoutStyle {
    LayoutStyle::default()
}

pub fn row_c(gap: f32) -> LayoutStyle {
    ls().row().align_center().gap(px(gap), px(0.0))
}

pub fn row_w(gap: f32) -> LayoutStyle {
    ls().row().width_percent(1.0).gap(px(gap), px(0.0))
}

pub fn col_w(gap: f32) -> LayoutStyle {
    ls().column().width_percent(1.0).gap(px(0.0), px(gap))
}

pub fn col_g(gap: f32) -> LayoutStyle {
    ls().column().gap(px(0.0), px(gap))
}

pub fn bg_vis(bg: Color, r: LogicalPx) -> VisualStyle {
    VisualStyle::default().with_background(bg).with_radius(r)
}

pub fn mount_box_plain(ui: &mut UiContext<'_>, parent: NodeId, layout: LayoutStyle) -> NodeId {
    ui.mount_box(parent, layout, VisualStyle::default())
}

pub fn box_bg(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    layout: LayoutStyle,
    bg: Color,
    radius: LogicalPx,
) -> NodeId {
    ui.mount_box(parent, layout, bg_vis(bg, radius))
}

pub fn mount_text_role(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    text: impl Into<SmolStr>,
    role: TextRole,
    color: Color,
) -> NodeId {
    let n = ui.mount_text(parent, text, role, color, ls());
    ui.window.set_pointer_transparent(n, true);
    n
}

pub fn mount_ellipsis(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    text: impl Into<SmolStr>,
    role: TextRole,
    color: Color,
) -> NodeId {
    let mut st = ui.theme.text_style(role, color);
    st.wrap = TextWrap::NoWrap;
    st.overflow = TextOverflow::Ellipsis;
    st.max_lines = Some(1);
    let n = ui.mount_text_styled(
        parent,
        text,
        st,
        ls().flex_grow(1.0).flex_shrink(1.0).min_width(px(0.0)),
    );
    ui.window.set_pointer_transparent(n, true);
    n
}

pub fn configure_interactive_node(
    ctx: &mut UiContext<'_>,
    node: NodeId,
    role: accesskit::Role,
    label: impl Into<SmolStr>,
    cursor: Cursor,
) {
    ctx.set_a11y(node, role, label, None);
    ctx.set_focusable(node, FocusPolicy::TabStop);
    let _ = ctx.window.merge_inherited_patch(
        node,
        InheritedPatch {
            cursor: InheritValue::Value(cursor),
            ..Default::default()
        },
    );
}

pub fn mount_tabular_text(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    text: impl Into<SmolStr>,
    role: TextRole,
    color: Color,
    align: TextAlign,
    layout: LayoutStyle,
) -> NodeId {
    let mut st: TextStyle = ui.theme.text_style(role, color).tabular();
    st.align = align;
    st.wrap = TextWrap::NoWrap;
    st.overflow = TextOverflow::Ellipsis;
    st.max_lines = Some(1);
    let n = ui.mount_text_styled(parent, text, st, layout);
    ui.window.set_pointer_transparent(n, true);
    n
}

pub fn direction_text_color(dir: MarketIndexDirection, theme: &Theme) -> Color {
    match dir {
        MarketIndexDirection::Up => theme.palette.market_up,
        MarketIndexDirection::Down => theme.palette.market_down,
        MarketIndexDirection::Flat => theme.palette.text_secondary,
    }
}

pub fn session_badge_tone(state: &ResolvedSessionState) -> BadgeTone {
    if state.override_kind.is_some() {
        return BadgeTone::Warning;
    }
    match state.session_kind {
        MarketSessionKind::Open => BadgeTone::Success,
        MarketSessionKind::Pre | MarketSessionKind::Lunch | MarketSessionKind::Overnight => {
            BadgeTone::Accent
        }
        MarketSessionKind::Post | MarketSessionKind::Closed => BadgeTone::Neutral,
    }
}

pub fn rects_close(a: LogicalRect, b: LogicalRect) -> bool {
    (a.origin.x.0 - b.origin.x.0).abs() <= 0.25
        && (a.origin.y.0 - b.origin.y.0).abs() <= 0.25
        && (a.size.width.0 - b.size.width.0).abs() <= 0.25
        && (a.size.height.0 - b.size.height.0).abs() <= 0.25
}

pub fn set_text_if_changed(
    window: &mut Window,
    node: NodeId,
    cache: &mut SmolStr,
    next: SmolStr,
) -> bool {
    if *cache == next {
        return false;
    }
    *cache = next.clone();
    window.set_text_paint_only(node, next);
    true
}

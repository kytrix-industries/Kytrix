use std::{cell::RefCell, rc::Rc};

use smol_str::SmolStr;
use ui::{interaction::PopupId, math::LogicalPoint, runtime::types::Dispatcher};

use crate::{
    config::{CompareAxis, HeatmapSizing, MarketIndicesView, SortColumn},
    engine::{DirectionFilter, SelectorRail, StatusFilter},
    model::{CategoryIdx, TopicIdx},
};

pub type ActionSink = Rc<RefCell<Vec<ViewAction>>>;

pub fn push_action(actions: &ActionSink, dispatcher: &Dispatcher, action: ViewAction) {
    actions.borrow_mut().push(action);
    dispatcher.wake();
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DragSurfaceKind {
    Grid,
    Table,
}

#[derive(Clone, Debug)]
pub enum ViewAction {
    SwitchView(MarketIndicesView),
    OpenSelector,
    SearchChanged(SmolStr),
    SetCategoryFilter(Option<SmolStr>),
    SetStatusFilter(StatusFilter),
    SetDirectionFilter(DirectionFilter),
    ResetFilters,
    SetGroupByCategory(bool),
    ToggleCollapseAll,
    SetHeatmapSizing(HeatmapSizing),
    SetCompareAxis(CompareAxis),
    ToggleOverflowPopover,
    OverflowPopoverDismissed,
    TrimToLimit,
    BodyResized(f32),
    ToggleCategoryCollapse(CategoryIdx),
    InspectTopic(TopicIdx),
    TogglePin(TopicIdx),
    ToggleCompare(TopicIdx),
    RemoveTopic(TopicIdx),
    CopyCode(TopicIdx),
    CopySummary(TopicIdx),
    ClickSort(SortColumn),
    ClickCompareSort(SortColumn),
    GridViewportResized,
    TableViewportResized,
    HeatmapViewportResized,
    ScrollGridPx(f32),
    ScrollTablePx(f32),
    ScrollMoversPx(f32),
    HoverTopic {
        topic: Option<TopicIdx>,
        point: Option<LogicalPoint>,
        enable_preview: bool,
    },
    HoverMove {
        topic: TopicIdx,
        point: LogicalPoint,
    },
    OpenContextMenu {
        topic: TopicIdx,
        pos: LogicalPoint,
    },
    BeginDrag {
        source: TopicIdx,
        target_kind: DragSurfaceKind,
        pointer_pos: LogicalPoint,
    },
    MoveDrag(LogicalPoint),
    EndDrag(LogicalPoint),
    CancelDrag,
    CloseInspector,
    InspectorHover(LogicalPoint),
    InspectorHoverLeave,
    InspectorModalDismissed(PopupId),
    InspectorPlotResized,
    CompareHover(LogicalPoint),
    CompareHoverLeave,
    ComparePlotResized,
    SelectorRail(SelectorRail),
    SelectorQuery(SmolStr),
    SelectorToggle(TopicIdx),
    SelectorMoveHighlight(isize),
    SelectorToggleHighlighted,
    SelectorSelectCategory,
    SelectorClearCategory,
    SelectorResetDefaults,
    SelectorClearAll,
    SelectorSearchAllCategories,
    SelectorScrollRailsPx(f32),
    SelectorScrollRowsPx(f32),
    SelectorConfirm,
    SelectorCancel,
}

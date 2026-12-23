use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use i18n::{locale::Locale, translate::Translate};
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{
    animation::{Easing, PropertyKind, RepeatMode, TransitionCurve},
    app::Window,
    chart::ChartContent,
    controls::scrollbar::{OverlayScrollbar, OverlayScrollbarHandle},
    event::PointerButton,
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
    },
    math::{LogicalEdges, LogicalPoint, clamp_f32, px},
    style::{Cursor, NodeStateStyle, VisualStyle},
    text::shaper::TextAlign,
    theme::{IconSize, MarketColorScheme, TextRole, Theme, blend_over},
    tree::NodeId,
};

use crate::{
    config::{MarketIndicesConfig, MarketIndicesSortColumn, SortDirection},
    engine::{MarketIndicesEngine, ProjectedRow, QuotaStatus, UniverseId},
    flash::{IndexFlashTracker, IndexSlotFlashAction},
    format::{
        format_clock_hhmmss, format_percent, format_price, format_session_badge,
        format_signed_change,
    },
    model::{MarketIndexDirection, MarketIndexQuote, MarketIndexTopic},
    scene::{SceneScratch, build_range_bar, build_sparkline},
    view::common::{
        ActionQueue, TableWidthTier, ViewAction, bg_vis, bump_slot_pool_rebuild, bump_slot_update,
        configure_interactive_node, direction_text_color, ls, mount_box_plain, mount_ellipsis,
        mount_tabular_text, row_c, set_text_if_changed,
    },
};

const TABLE_HEADER_POOL: usize = 24;
const TABLE_ROW_POOL: usize = 40;
const TABLE_COL_HEADER_H: f32 = 28.0;
const TABLE_ROW_H: f32 = 34.0;
const TABLE_CAT_H: f32 = 26.0;
const TABLE_SPARK_W: f32 = 72.0;
const TABLE_SPARK_H: f32 = 22.0;
const TABLE_RANGE_W: f32 = 64.0;
const TABLE_RANGE_H: f32 = 10.0;

#[derive(Clone, Debug)]
enum TableLayoutRow {
    CategoryHeader {
        code: SmolStr,
        label: SmolStr,
        collapsed: bool,
        y: f32,
    },
    Item {
        id: UniverseId,
        y: f32,
    },
}

#[derive(Clone, Debug)]
struct DragState {
    from_topic: MarketIndexTopic,
    start_y: f32,
    current_y: f32,
}

struct SortHeaderCol {
    col: MarketIndicesSortColumn,
    root: NodeId,
    label: NodeId,
    icon: NodeId,
    visible: bool,
    last_label: SmolStr,
    last_dir: Option<SortDirection>,
}

struct TableCatSlot {
    root: NodeId,
    chevron: NodeId,
    label: NodeId,
    bound_code: Rc<RefCell<Option<SmolStr>>>,
    taffy_y: f32,
    visible: bool,
    last_ty: f32,
    last_collapsed: bool,
    last_label: SmolStr,
}

struct TableRowSlot {
    root: NodeId,
    flash_overlay: NodeId,
    drag_handle: NodeId,
    pin_icon: NodeId,
    name_label: NodeId,
    code_label: NodeId,
    price_label: NodeId,
    change_label: NodeId,
    pct_label: NodeId,
    status_label: NodeId,
    hilo_label: NodeId,
    spark_node: NodeId,
    range_node: NodeId,
    updated_label: NodeId,
    bound_topic: Rc<RefCell<Option<MarketIndexTopic>>>,
    taffy_y: f32,
    visible: bool,
    last_ty: f32,
    last_tier: Option<TableWidthTier>,
    last_topic: Option<MarketIndexTopic>,
    last_version: u64,
    last_selected: bool,
    last_pinned: bool,
    last_overflow: bool,
    last_manual_sort: bool,
    last_dir: MarketIndexDirection,
    last_scheme: Option<MarketColorScheme>,
    last_name: SmolStr,
    last_code: SmolStr,
    last_price: SmolStr,
    last_change: SmolStr,
    last_pct: SmolStr,
    last_status: SmolStr,
    last_hilo: SmolStr,
    last_updated: SmolStr,
    last_spark_key: Option<(UniverseId, u64, MarketIndexDirection, MarketColorScheme)>,
    last_range_key: Option<(
        Option<u16>,
        Option<u16>,
        MarketIndexDirection,
        MarketColorScheme,
    )>,
}

pub struct TableViewDom {
    root: NodeId,
    header_bar: NodeId,
    sort_cols: Vec<SortHeaderCol>,
    hilo_hdr: NodeId,
    spark_hdr: NodeId,
    range_hdr: NodeId,
    last_hdr_tier: Option<TableWidthTier>,
    last_hilo_hdr_lbl: SmolStr,
    stage: NodeId,
    rows_layer: NodeId,
    scrollbar: OverlayScrollbarHandle,
    drop_indicator: NodeId,
    cat_slots: Vec<TableCatSlot>,
    row_slots: Vec<TableRowSlot>,
    layout_rows: Vec<TableLayoutRow>,
    slot_topics_prev: Vec<Option<SmolStr>>,
    slot_topics_curr: Vec<Option<SmolStr>>,
    flash_actions: Vec<IndexSlotFlashAction>,
    scroll_y: Rc<RefCell<f32>>,
    scroll_dirty: Rc<Cell<bool>>,
    drag_state: Rc<RefCell<Option<DragState>>>,
    total_height: f32,
    tier: TableWidthTier,
    last_stage_h: f32,
    last_rows_ty: f32,
    last_projection_ver: u64,
    last_sb_state: (f32, f32, f32),
    visible: bool,
}

impl TableViewDom {
    pub fn mount(ctx: &mut UiContext<'_>, parent: NodeId, actions: ActionQueue) -> Self {
        bump_slot_pool_rebuild();
        let p = ctx.theme.palette;
        let sp = ctx.theme.spacing;
        let root = mount_box_plain(
            ctx,
            parent,
            ls().column()
                .width_percent(1.0)
                .height_percent(1.0)
                .flex_grow(1.0)
                .min_height(px(0.0))
                .overflow_hidden(),
        );

        let header_bar = ctx.mount_box(
            root,
            row_c(sp.xs.0)
                .width_percent(1.0)
                .height(px(TABLE_COL_HEADER_H))
                .padding(LogicalEdges::xy(sp.sm, px(0.0)))
                .flex_shrink(0.0),
            VisualStyle::default()
                .with_background(p.section_card)
                .with_border(px(1.0), p.divider),
        );

        let drag_spacer = mount_box_plain(ctx, header_bar, ls().width(px(34.0)).flex_shrink(0.0));
        ctx.window.set_pointer_transparent(drag_spacer, true);

        let col_specs = [
            (
                MarketIndicesSortColumn::Name,
                "widget.market_indices.index",
                ls().flex_grow(1.0).min_width(px(90.0)),
                TextAlign::Start,
            ),
            (
                MarketIndicesSortColumn::Latest,
                "widget.market_indices.latest",
                ls().width(px(86.0)).flex_shrink(0.0),
                TextAlign::End,
            ),
            (
                MarketIndicesSortColumn::Change,
                "widget.market_indices.change",
                ls().width(px(76.0)).flex_shrink(0.0),
                TextAlign::End,
            ),
            (
                MarketIndicesSortColumn::ChangePercent,
                "widget.market_indices.change_percent",
                ls().width(px(74.0)).flex_shrink(0.0),
                TextAlign::End,
            ),
            (
                MarketIndicesSortColumn::Status,
                "widget.market_indices.sort.status",
                ls().width(px(74.0)).flex_shrink(0.0),
                TextAlign::Center,
            ),
        ];

        let mut sort_cols = Vec::with_capacity(6);
        for (col, _key, lay, align) in col_specs {
            let cell = ctx.mount_box(
                header_bar,
                row_c(2.0).height_percent(1.0),
                VisualStyle::default(),
            );
            let _ = ctx.window.set_layout_style(
                cell,
                lay.row()
                    .align_center()
                    .gap(px(2.0), px(0.0))
                    .height_percent(1.0),
            );
            configure_interactive_node(
                ctx,
                cell,
                accesskit::Role::Button,
                SmolStr::new_static(""),
                Cursor::Pointer,
            );
            let label = mount_tabular_text(
                ctx,
                cell,
                "",
                TextRole::Meta,
                p.text_muted,
                align,
                ls().flex_grow(1.0).min_width(px(0.0)),
            );
            let icon = Icon::new(IconName::SortDesc)
                .size(IconSize::Xs.px())
                .color(p.accent)
                .mount(ctx, cell);
            ctx.window.set_pointer_transparent(icon, true);
            ctx.window
                .set_motion_scalar(icon, PropertyKind::Opacity, 0.0);

            let q = Rc::clone(&actions);
            ctx.window.on_event(cell, EventPhase::Target, move |ev, _| {
                if matches!(
                    ev.event,
                    RoutedEvent::PointerUp {
                        button: PointerButton::Primary,
                        ..
                    }
                ) {
                    q.borrow_mut().push(ViewAction::CycleSortColumn(col));
                    return Propagation::Stop;
                }
                Propagation::Continue
            });

            sort_cols.push(SortHeaderCol {
                col,
                root: cell,
                label,
                icon,
                visible: true,
                last_label: SmolStr::new_static(""),
                last_dir: None,
            });
        }

        let hilo_hdr = mount_tabular_text(
            ctx,
            header_bar,
            "H / L",
            TextRole::Meta,
            p.text_muted,
            TextAlign::End,
            ls().width(px(110.0)).flex_shrink(0.0),
        );
        let spark_hdr = mount_tabular_text(
            ctx,
            header_bar,
            "",
            TextRole::Meta,
            p.text_muted,
            TextAlign::Center,
            ls().width(px(TABLE_SPARK_W)).flex_shrink(0.0),
        );
        let range_hdr = mount_tabular_text(
            ctx,
            header_bar,
            "",
            TextRole::Meta,
            p.text_muted,
            TextAlign::Center,
            ls().width(px(TABLE_RANGE_W)).flex_shrink(0.0),
        );

        let upd_cell = ctx.mount_box(
            header_bar,
            row_c(2.0)
                .width(px(68.0))
                .height_percent(1.0)
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        configure_interactive_node(
            ctx,
            upd_cell,
            accesskit::Role::Button,
            SmolStr::new_static(""),
            Cursor::Pointer,
        );
        let upd_lbl = mount_tabular_text(
            ctx,
            upd_cell,
            "",
            TextRole::Meta,
            p.text_muted,
            TextAlign::End,
            ls().flex_grow(1.0).min_width(px(0.0)),
        );
        let upd_ic = Icon::new(IconName::SortDesc)
            .size(IconSize::Xs.px())
            .color(p.accent)
            .mount(ctx, upd_cell);
        ctx.window.set_pointer_transparent(upd_ic, true);
        ctx.window
            .set_motion_scalar(upd_ic, PropertyKind::Opacity, 0.0);
        let q_upd = Rc::clone(&actions);
        ctx.window
            .on_event(upd_cell, EventPhase::Target, move |ev, _| {
                if matches!(
                    ev.event,
                    RoutedEvent::PointerUp {
                        button: PointerButton::Primary,
                        ..
                    }
                ) {
                    q_upd.borrow_mut().push(ViewAction::CycleSortColumn(
                        MarketIndicesSortColumn::UpdatedAt,
                    ));
                    return Propagation::Stop;
                }
                Propagation::Continue
            });
        sort_cols.push(SortHeaderCol {
            col: MarketIndicesSortColumn::UpdatedAt,
            root: upd_cell,
            label: upd_lbl,
            icon: upd_ic,
            visible: true,
            last_label: SmolStr::new_static(""),
            last_dir: None,
        });

        let stage = mount_box_plain(
            ctx,
            root,
            ls().relative()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_height(px(0.0))
                .overflow_hidden(),
        );

        let scroll_y = Rc::new(RefCell::new(0.0_f32));
        let rows_layer = mount_box_plain(
            ctx,
            stage,
            ls().absolute()
                .inset_xy(px(0.0), px(0.0))
                .width_percent(1.0)
                .height(px(2_400.0)),
        );
        ctx.window.set_pointer_transparent(rows_layer, true);

        let scroll_dirty = Rc::new(Cell::new(false));
        let scroll_sb = Rc::clone(&scroll_y);
        let dirty_sb = Rc::clone(&scroll_dirty);
        let scrollbar = OverlayScrollbar::vertical().mount(ctx, stage, move |next_y| {
            *scroll_sb.borrow_mut() = next_y.max(0.0);
            dirty_sb.set(true);
        });

        let drag_state: Rc<RefCell<Option<DragState>>> = Rc::new(RefCell::new(None));

        let drop_indicator = ctx.mount_box(
            stage,
            ls().absolute()
                .inset_xy(px(8.0), px(0.0))
                .width_percent(1.0)
                .height(px(2.0)),
            bg_vis(p.accent, ctx.theme.radius.pill),
        );
        ctx.window.set_pointer_transparent(drop_indicator, true);
        ctx.window
            .set_motion_scalar(drop_indicator, PropertyKind::Opacity, 0.0);

        for phase in [EventPhase::Target, EventPhase::Bubble] {
            let scroll_wh = Rc::clone(&scroll_y);
            let dirty_wh = Rc::clone(&scroll_dirty);
            ctx.window.on_event(stage, phase, move |ev, _| {
                if let RoutedEvent::Scroll { delta_y, .. } = ev.event {
                    let mut sy = scroll_wh.borrow_mut();
                    *sy = (*sy - delta_y * 36.0).max(0.0);
                    dirty_wh.set(true);
                    return Propagation::Stop;
                }
                Propagation::Continue
            });
        }

        let mut cat_slots = Vec::with_capacity(TABLE_HEADER_POOL);
        for slot_idx in 0..TABLE_HEADER_POOL {
            cat_slots.push(Self::mount_cat_slot(
                ctx,
                rows_layer,
                slot_idx,
                Rc::clone(&actions),
            ));
        }

        let mut row_slots = Vec::with_capacity(TABLE_ROW_POOL);
        for slot_idx in 0..TABLE_ROW_POOL {
            row_slots.push(Self::mount_row_slot(
                ctx,
                rows_layer,
                slot_idx,
                Rc::clone(&actions),
                Rc::clone(&drag_state),
                drop_indicator,
            ));
        }

        Self {
            root,
            header_bar,
            sort_cols,
            hilo_hdr,
            spark_hdr,
            range_hdr,
            last_hdr_tier: None,
            last_hilo_hdr_lbl: SmolStr::new_static(""),
            stage,
            rows_layer,
            scrollbar,
            drop_indicator,
            cat_slots,
            row_slots,
            layout_rows: Vec::with_capacity(280),
            slot_topics_prev: Vec::with_capacity(TABLE_ROW_POOL),
            slot_topics_curr: Vec::with_capacity(TABLE_ROW_POOL),
            flash_actions: Vec::with_capacity(TABLE_ROW_POOL),
            scroll_y,
            scroll_dirty,
            drag_state,
            total_height: 0.0,
            tier: TableWidthTier::Full,
            last_stage_h: 0.0,
            last_rows_ty: 0.0,
            last_projection_ver: u64::MAX,
            last_sb_state: (-1.0, -1.0, -1.0),
            visible: true,
        }
    }

    pub fn take_dirty(&self) -> bool {
        self.scroll_dirty.replace(false)
    }

    fn mount_cat_slot(
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        slot_idx: usize,
        actions: ActionQueue,
    ) -> TableCatSlot {
        let p = ctx.theme.palette;
        let sp = ctx.theme.spacing;
        let taffy_y = (slot_idx as f32) * TABLE_CAT_H;
        let root = ctx.mount_box(
            parent,
            row_c(sp.xs.0)
                .absolute()
                .inset_xy(px(0.0), px(taffy_y))
                .width_percent(1.0)
                .height(px(TABLE_CAT_H))
                .padding(LogicalEdges::xy(sp.sm, px(0.0))),
            VisualStyle::default()
                .with_background(p.section_card)
                .with_border(px(1.0), p.divider)
                .with_opacity(0.0),
        );
        configure_interactive_node(
            ctx,
            root,
            accesskit::Role::Button,
            SmolStr::new_static(""),
            Cursor::Pointer,
        );
        ctx.window.set_pointer_transparent(root, true);
        ctx.set_a11y_hidden(root, true);

        let chevron = Icon::new(IconName::ChevronDown)
            .size(IconSize::Xs.px())
            .color(p.text_muted)
            .mount(ctx, root);
        ctx.window.set_pointer_transparent(chevron, true);
        let label = mount_ellipsis(ctx, root, "", TextRole::SectionTitle, p.text_secondary);

        let bound_code: Rc<RefCell<Option<SmolStr>>> = Rc::new(RefCell::new(None));
        let bound_ref = Rc::clone(&bound_code);
        ctx.window.on_event(root, EventPhase::Target, move |ev, _| {
            if matches!(
                ev.event,
                RoutedEvent::PointerUp {
                    button: PointerButton::Primary,
                    ..
                }
            ) && let Some(code) = bound_ref.borrow().clone()
            {
                actions
                    .borrow_mut()
                    .push(ViewAction::ToggleCategoryCollapse(code));
                return Propagation::Stop;
            }
            Propagation::Continue
        });

        TableCatSlot {
            root,
            chevron,
            label,
            bound_code,
            taffy_y,
            visible: false,
            last_ty: f32::NAN,
            last_collapsed: false,
            last_label: SmolStr::new_static(""),
        }
    }

    fn mount_row_slot(
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        slot_idx: usize,
        actions: ActionQueue,
        drag_state: Rc<RefCell<Option<DragState>>>,
        drop_indicator: NodeId,
    ) -> TableRowSlot {
        let p = ctx.theme.palette;
        let sp = ctx.theme.spacing;
        let m = ctx.theme.motion;
        let taffy_y =
            (TABLE_HEADER_POOL as f32) * TABLE_CAT_H + 32.0 + (slot_idx as f32) * TABLE_ROW_H;
        let root = ctx.mount_box(
            parent,
            row_c(sp.xs.0)
                .absolute()
                .inset_xy(px(0.0), px(taffy_y))
                .width_percent(1.0)
                .height(px(TABLE_ROW_H))
                .padding(LogicalEdges::xy(sp.sm, px(0.0)))
                .overflow_hidden(),
            VisualStyle::default()
                .with_background(blend_over(p.canvas, p.canvas))
                .with_border(px(1.0), p.divider)
                .with_opacity(0.0),
        );
        configure_interactive_node(
            ctx,
            root,
            accesskit::Role::Row,
            SmolStr::new_static(""),
            Cursor::Pointer,
        );
        ctx.window.set_state_style(
            root,
            NodeStateStyle::default()
                .with_focus_ring(ctx.theme.focus_ring())
                .with_durations(m.hover_duration_s, m.press_duration_s),
        );
        ctx.window.set_pointer_transparent(root, true);
        ctx.set_a11y_hidden(root, true);

        let flash_overlay = ctx.mount_box(
            root,
            ls().absolute()
                .inset_xy(px(0.0), px(0.0))
                .width_percent(1.0)
                .height_percent(1.0),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(flash_overlay, true);
        ctx.window
            .set_motion_scalar(flash_overlay, PropertyKind::Opacity, 0.0);

        let lead_box = mount_box_plain(ctx, root, row_c(2.0).width(px(34.0)).flex_shrink(0.0));
        let drag_handle = ctx.mount_box(
            lead_box,
            row_c(0.0).size(px(16.0), px(20.0)).justify_center(),
            VisualStyle::default(),
        );
        configure_interactive_node(
            ctx,
            drag_handle,
            accesskit::Role::Button,
            SmolStr::new_static("Reorder"),
            Cursor::Grab,
        );
        let drag_ic = Icon::new(IconName::DotsSixVertical)
            .size(IconSize::Xs.px())
            .color(p.text_muted)
            .mount(ctx, drag_handle);
        ctx.window.set_pointer_transparent(drag_ic, true);

        let pin_icon = Icon::new(IconName::Pin)
            .size(IconSize::Xs.px())
            .color(p.accent)
            .mount(ctx, lead_box);
        ctx.window.set_pointer_transparent(pin_icon, true);
        ctx.window
            .set_motion_scalar(pin_icon, PropertyKind::Opacity, 0.0);

        let name_col = mount_box_plain(
            ctx,
            root,
            row_c(sp.xs.0)
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_width(px(90.0)),
        );
        ctx.window.set_pointer_transparent(name_col, true);
        let name_label = mount_ellipsis(ctx, name_col, "", TextRole::ControlLabel, p.text_primary);
        let code_label = mount_tabular_text(
            ctx,
            name_col,
            "",
            TextRole::Meta,
            p.text_muted,
            TextAlign::End,
            ls().flex_shrink(0.0),
        );

        let price_label = mount_tabular_text(
            ctx,
            root,
            "",
            TextRole::Numeric,
            p.text_primary,
            TextAlign::End,
            ls().width(px(86.0)).flex_shrink(0.0),
        );
        let change_label = mount_tabular_text(
            ctx,
            root,
            "",
            TextRole::Numeric,
            p.text_secondary,
            TextAlign::End,
            ls().width(px(76.0)).flex_shrink(0.0),
        );
        let pct_label = mount_tabular_text(
            ctx,
            root,
            "",
            TextRole::Numeric,
            p.text_secondary,
            TextAlign::End,
            ls().width(px(74.0)).flex_shrink(0.0),
        );
        let status_label = mount_tabular_text(
            ctx,
            root,
            "",
            TextRole::Meta,
            p.text_muted,
            TextAlign::Center,
            ls().width(px(74.0)).flex_shrink(0.0),
        );
        let hilo_label = mount_tabular_text(
            ctx,
            root,
            "",
            TextRole::Meta,
            p.text_muted,
            TextAlign::End,
            ls().width(px(110.0)).flex_shrink(0.0),
        );
        let spark_node = ctx.mount_chart(
            root,
            ChartContent::default(),
            ls().width(px(TABLE_SPARK_W))
                .height(px(TABLE_SPARK_H))
                .flex_shrink(0.0),
        );
        ctx.window.set_pointer_transparent(spark_node, true);

        let range_node = ctx.mount_chart(
            root,
            ChartContent::default(),
            ls().width(px(TABLE_RANGE_W))
                .height(px(TABLE_RANGE_H))
                .flex_shrink(0.0),
        );
        ctx.window.set_pointer_transparent(range_node, true);

        let updated_label = mount_tabular_text(
            ctx,
            root,
            "",
            TextRole::Meta,
            p.text_muted,
            TextAlign::End,
            ls().width(px(68.0)).flex_shrink(0.0),
        );

        let bound_topic: Rc<RefCell<Option<MarketIndexTopic>>> = Rc::new(RefCell::new(None));
        let bound_drag = Rc::clone(&bound_topic);
        let drag_st = Rc::clone(&drag_state);
        ctx.window
            .on_event(drag_handle, EventPhase::Target, move |ev, win| {
                match ev.event {
                    RoutedEvent::PointerDown {
                        button: PointerButton::Primary,
                        position,
                        ..
                    } => {
                        if let Some(topic) = bound_drag.borrow().clone() {
                            *drag_st.borrow_mut() = Some(DragState {
                                from_topic: topic,
                                start_y: position.y.0,
                                current_y: position.y.0,
                            });
                            win.set_motion_scalar(drop_indicator, PropertyKind::Opacity, 1.0);
                            return Propagation::Stop;
                        }
                        Propagation::Continue
                    }
                    _ => Propagation::Continue,
                }
            });

        let bound_row = Rc::clone(&bound_topic);
        let actions_row = Rc::clone(&actions);
        let drag_row = Rc::clone(&drag_state);
        ctx.window
            .on_event(root, EventPhase::Target, move |ev, win| match ev.event {
                RoutedEvent::PointerMove { position, .. } => {
                    if let Some(ref mut ds) = *drag_row.borrow_mut() {
                        ds.current_y = position.y.0;
                        if let Some(geom) = win.node_geometry(parent) {
                            let rel = (position.y.0 - geom.world_rect.origin.y.0).max(0.0);
                            win.set_motion_scalar(drop_indicator, PropertyKind::TranslateY, rel);
                        }
                    } else if let Some(topic) = bound_row.borrow().clone() {
                        actions_row
                            .borrow_mut()
                            .push(ViewAction::HoverTargetChanged {
                                topic: Some(topic),
                                pos: position,
                            });
                    }
                    Propagation::Continue
                }
                RoutedEvent::PointerEnter { position } => {
                    if let Some(topic) = bound_row.borrow().clone() {
                        actions_row
                            .borrow_mut()
                            .push(ViewAction::HoverTargetChanged {
                                topic: Some(topic),
                                pos: position,
                            });
                    }
                    Propagation::Continue
                }
                RoutedEvent::PointerLeave => {
                    actions_row
                        .borrow_mut()
                        .push(ViewAction::HoverTargetChanged {
                            topic: None,
                            pos: LogicalPoint::ZERO,
                        });
                    Propagation::Continue
                }
                RoutedEvent::PointerUp {
                    button: PointerButton::Primary,
                    ..
                } => {
                    let active_drag = drag_row.borrow_mut().take();
                    if let Some(ds) = active_drag {
                        win.set_motion_scalar(drop_indicator, PropertyKind::Opacity, 0.0);
                        if (ds.current_y - ds.start_y).abs() > 4.0
                            && let Some(target_topic) = bound_row.borrow().clone()
                            && target_topic != ds.from_topic
                        {
                            actions_row.borrow_mut().push(ViewAction::ReorderSelection {
                                from_topic: ds.from_topic,
                                to_topic: target_topic,
                            });
                            return Propagation::Stop;
                        }
                    }
                    if let Some(topic) = bound_row.borrow().clone() {
                        actions_row
                            .borrow_mut()
                            .push(ViewAction::InspectTopic(topic));
                        return Propagation::Stop;
                    }
                    Propagation::Continue
                }
                RoutedEvent::PointerUp {
                    button: PointerButton::Secondary,
                    position,
                    ..
                } => {
                    if let Some(topic) = bound_row.borrow().clone() {
                        actions_row.borrow_mut().push(ViewAction::OpenContextMenu {
                            topic,
                            pos: position,
                        });
                        return Propagation::Stop;
                    }
                    Propagation::Continue
                }
                _ => Propagation::Continue,
            });

        TableRowSlot {
            root,
            flash_overlay,
            drag_handle,
            pin_icon,
            name_label,
            code_label,
            price_label,
            change_label,
            pct_label,
            status_label,
            hilo_label,
            spark_node,
            range_node,
            updated_label,
            bound_topic,
            taffy_y,
            visible: false,
            last_ty: f32::NAN,
            last_tier: None,
            last_topic: None,
            last_version: 0,
            last_selected: false,
            last_pinned: false,
            last_overflow: false,
            last_manual_sort: true,
            last_dir: MarketIndexDirection::Flat,
            last_scheme: None,
            last_name: SmolStr::new_static(""),
            last_code: SmolStr::new_static(""),
            last_price: SmolStr::new_static(""),
            last_change: SmolStr::new_static(""),
            last_pct: SmolStr::new_static(""),
            last_status: SmolStr::new_static(""),
            last_hilo: SmolStr::new_static(""),
            last_updated: SmolStr::new_static(""),
            last_spark_key: None,
            last_range_key: None,
        }
    }

    pub fn set_visible(&mut self, window: &mut Window, visible: bool) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        if !visible {
            *self.drag_state.borrow_mut() = None;
            window.set_motion_scalar(self.drop_indicator, PropertyKind::Opacity, 0.0);
        }
        let _ = window.set_layout_style(
            self.root,
            if visible {
                ls().column()
                    .width_percent(1.0)
                    .height_percent(1.0)
                    .flex_grow(1.0)
                    .min_height(px(0.0))
                    .overflow_hidden()
            } else {
                ls().display_none()
            },
        );
    }

    pub fn sync(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        tr: &Translate,
        locale: Locale,
        engine: &MarketIndicesEngine,
        config: &MarketIndicesConfig,
        flash: &mut IndexFlashTracker,
        scratch: &mut SceneScratch,
        selected_topic: Option<&MarketIndexTopic>,
        offset: UtcOffset,
        force_styles: bool,
    ) {
        if !self.visible {
            return;
        }
        let geom = window.node_geometry(self.stage).map(|g| g.world_rect);
        let stage_w = geom.map_or(820.0, |r| r.size.width.0).max(200.0);
        let stage_h = geom.map_or(420.0, |r| r.size.height.0).max(80.0);
        let next_tier = TableWidthTier::from_width(stage_w);
        let tier_changed = next_tier != self.tier;
        self.tier = next_tier;

        let height_changed = (stage_h - self.last_stage_h).abs() > 0.5;
        self.last_stage_h = stage_h;

        self.sync_header_bar(window, theme, tr, config, tier_changed || force_styles);
        if tier_changed
            || force_styles
            || self
                .row_slots
                .first()
                .is_some_and(|s| s.last_tier != Some(next_tier))
        {
            for slot in &mut self.row_slots {
                if slot.last_tier != Some(next_tier) {
                    slot.last_tier = Some(next_tier);
                    apply_slot_tier_columns(window, slot, next_tier);
                }
            }
        }

        if self.last_projection_ver != engine.projection_version()
            || self.layout_rows.is_empty() && !engine.projected().is_empty()
        {
            self.last_projection_ver = engine.projection_version();
            self.rebuild_table_layout(engine, locale);
        }

        let max_scroll = (self.total_height - stage_h).max(0.0);
        let scroll_y = {
            let mut sy = self.scroll_y.borrow_mut();
            *sy = clamp_f32(*sy, 0.0, max_scroll);
            *sy
        };

        let sb_state = (stage_h, self.total_height, scroll_y);
        if force_styles
            || height_changed
            || (sb_state.0 - self.last_sb_state.0).abs() > 0.25
            || (sb_state.1 - self.last_sb_state.1).abs() > 0.25
            || (sb_state.2 - self.last_sb_state.2).abs() > 0.25
        {
            self.last_sb_state = sb_state;
            self.scrollbar
                .sync(window, stage_h, self.total_height, scroll_y);
        }
        if force_styles {
            self.scrollbar.sync_theme(window, theme);
        }

        let vis_top = (scroll_y - TABLE_ROW_H).max(0.0);
        let vis_bottom = scroll_y + stage_h + TABLE_ROW_H;
        let vis_origin_y = self
            .layout_rows
            .iter()
            .filter_map(|row| match row {
                TableLayoutRow::CategoryHeader { y, .. }
                    if *y + TABLE_CAT_H >= vis_top && *y <= vis_bottom =>
                {
                    Some(*y)
                }
                TableLayoutRow::Item { y, .. }
                    if *y + TABLE_ROW_H >= vis_top && *y <= vis_bottom =>
                {
                    Some(*y)
                }
                _ => None,
            })
            .fold(f32::INFINITY, f32::min);
        let vis_origin_y = if vis_origin_y.is_finite() {
            vis_origin_y
        } else {
            0.0
        };
        let next_rows_ty = -(scroll_y - vis_origin_y);
        if force_styles || (self.last_rows_ty - next_rows_ty).abs() > 0.05 {
            self.last_rows_ty = next_rows_ty;
            window.set_motion_scalar(self.rows_layer, PropertyKind::TranslateY, next_rows_ty);
        }

        let p = theme.palette;
        let scheme = theme.config.market_scheme;
        let manual_sort = config.sort.is_none();

        let mut c_cursor = 0usize;
        let mut r_cursor = 0usize;
        self.slot_topics_prev.clear();
        for s in &self.row_slots {
            self.slot_topics_prev
                .push(s.last_topic.as_ref().map(|t| t.as_smol_str().clone()));
        }
        self.slot_topics_curr.clear();

        let mut visible_item_indices: [Option<usize>; TABLE_ROW_POOL] = [None; TABLE_ROW_POOL];
        for (idx, row) in self.layout_rows.iter().enumerate() {
            match row {
                TableLayoutRow::CategoryHeader {
                    code,
                    label,
                    collapsed,
                    y,
                } => {
                    if *y + TABLE_CAT_H < vis_top || *y > vis_bottom {
                        continue;
                    }
                    if c_cursor >= self.cat_slots.len() {
                        continue;
                    }
                    let slot = &mut self.cat_slots[c_cursor];
                    c_cursor += 1;
                    let local_y = *y - vis_origin_y;
                    let next_ty = local_y - slot.taffy_y;
                    let became_visible = !slot.visible;
                    if became_visible {
                        slot.visible = true;
                        window.set_pointer_transparent(slot.root, false);
                        window.set_a11y_hidden(slot.root, false);
                    }
                    if became_visible || force_styles {
                        let _ = window.set_visual_style(
                            slot.root,
                            VisualStyle::default()
                                .with_background(p.section_card)
                                .with_border(px(1.0), p.divider)
                                .with_opacity(1.0),
                        );
                    }
                    if became_visible || (slot.last_ty - next_ty).abs() > 0.05 {
                        slot.last_ty = next_ty;
                        window.set_motion_scalar(slot.root, PropertyKind::TranslateY, next_ty);
                    }
                    *slot.bound_code.borrow_mut() = Some(code.clone());
                    if force_styles || slot.last_collapsed != *collapsed {
                        slot.last_collapsed = *collapsed;
                        let icon = if *collapsed {
                            IconName::ChevronRight
                        } else {
                            IconName::ChevronDown
                        };
                        Icon::new(icon)
                            .size(IconSize::Xs.px())
                            .color(p.text_muted)
                            .update_node(window, slot.chevron, p.text_muted);
                    }
                    if set_text_if_changed(window, slot.label, &mut slot.last_label, label.clone())
                    {
                        window.set_a11y_label(slot.root, label.clone());
                    }
                    if force_styles {
                        window.set_text_color(slot.label, p.text_secondary);
                    }
                }
                TableLayoutRow::Item { id, y } => {
                    if *y + TABLE_ROW_H < vis_top || *y > vis_bottom {
                        continue;
                    }
                    if r_cursor < TABLE_ROW_POOL {
                        visible_item_indices[r_cursor] = Some(idx);
                        self.slot_topics_curr
                            .push(Some(engine.topic(*id).as_smol_str().clone()));
                        r_cursor += 1;
                    }
                }
            }
        }

        for cslot in self.cat_slots.iter_mut().skip(c_cursor) {
            if cslot.visible {
                cslot.visible = false;
                cslot.last_ty = f32::NAN;
                *cslot.bound_code.borrow_mut() = None;
                let _ = window.set_visual_style(
                    cslot.root,
                    VisualStyle::default()
                        .with_background(p.section_card)
                        .with_border(px(1.0), p.divider)
                        .with_opacity(0.0),
                );
                window.set_pointer_transparent(cslot.root, true);
                window.set_a11y_hidden(cslot.root, true);
            }
        }

        let topic_refs: Vec<Option<&str>> =
            self.slot_topics_curr.iter().map(|o| o.as_deref()).collect();
        let now_s = window.clock_s();
        let reduce_motion = theme.config.reduce_motion || window.reduce_motion();
        flash.reconcile_slots(
            &topic_refs,
            &self.slot_topics_prev,
            now_s,
            reduce_motion,
            &mut self.flash_actions,
        );

        for (slot_idx, slot) in self.row_slots.iter_mut().enumerate() {
            let Some(item_idx) = visible_item_indices[slot_idx] else {
                if slot.visible {
                    slot.visible = false;
                    slot.last_ty = f32::NAN;
                    slot.last_topic = None;
                    *slot.bound_topic.borrow_mut() = None;
                    let _ = window.set_visual_style(
                        slot.root,
                        VisualStyle::default()
                            .with_background(p.canvas)
                            .with_border(px(1.0), p.divider)
                            .with_opacity(0.0),
                    );
                    window.set_motion_scalar(slot.flash_overlay, PropertyKind::Opacity, 0.0);
                    window.set_pointer_transparent(slot.root, true);
                    window.set_a11y_hidden(slot.root, true);
                }
                continue;
            };
            let TableLayoutRow::Item { id, y } = self.layout_rows[item_idx] else {
                continue;
            };
            let local_y = y - vis_origin_y;
            let next_ty = local_y - slot.taffy_y;
            let became_visible = !slot.visible;
            if became_visible {
                slot.visible = true;
                window.set_pointer_transparent(slot.root, false);
                window.set_a11y_hidden(slot.root, false);
            }
            if became_visible || (slot.last_ty - next_ty).abs() > 0.05 {
                slot.last_ty = next_ty;
                window.set_motion_scalar(slot.root, PropertyKind::TranslateY, next_ty);
            }

            let topic = engine.topic(id);
            let ver = engine.item_version(id);
            let topic_changed = slot.last_topic.as_ref() != Some(topic);
            let version_changed = slot.last_version != ver;
            let scheme_changed = slot.last_scheme != Some(scheme);

            let is_selected = selected_topic == Some(topic);
            let is_pinned = engine.is_pinned(id);
            let is_overflow = engine.quota_status(id) == QuotaStatus::QuotaOverflow;
            let ac = engine.asset_class(id);
            let dec = engine.price_decimals(id);
            let quote = engine.quote(id);
            let dir = quote.map_or(MarketIndexDirection::Flat, |q| q.direction(ac));

            if topic_changed {
                slot.last_topic = Some(topic.clone());
                *slot.bound_topic.borrow_mut() = Some(topic.clone());
            }

            if force_styles
                || became_visible
                || topic_changed
                || slot.last_selected != is_selected
                || slot.last_overflow != is_overflow
            {
                slot.last_selected = is_selected;
                slot.last_overflow = is_overflow;
                let bg = if is_selected {
                    blend_over(p.accent_soft, p.canvas)
                } else {
                    p.canvas
                };
                let vis = VisualStyle::default()
                    .with_background(bg)
                    .with_border(px(1.0), p.divider)
                    .with_opacity(if is_overflow { 0.68 } else { 1.0 });
                let _ = window.set_visual_style(slot.root, vis);
            }

            if force_styles || slot.last_manual_sort != manual_sort {
                slot.last_manual_sort = manual_sort;
                window.set_motion_scalar(
                    slot.drag_handle,
                    PropertyKind::Opacity,
                    if manual_sort { 0.85 } else { 0.35 },
                );
            }

            if force_styles || topic_changed || slot.last_pinned != is_pinned {
                slot.last_pinned = is_pinned;
                window.set_motion_scalar(
                    slot.pin_icon,
                    PropertyKind::Opacity,
                    if is_pinned { 1.0 } else { 0.0 },
                );
            }

            let name_txt = SmolStr::new(engine.name(id).get(locale));
            let code_txt = SmolStr::new(topic.code());
            if set_text_if_changed(
                window,
                slot.name_label,
                &mut slot.last_name,
                name_txt.clone(),
            ) {
                window.set_a11y_label(slot.root, name_txt);
                bump_slot_update();
            }
            if set_text_if_changed(window, slot.code_label, &mut slot.last_code, code_txt) {
                bump_slot_update();
            }

            if force_styles || topic_changed || version_changed || scheme_changed {
                slot.last_version = ver;
                slot.last_scheme = Some(scheme);

                let (price_txt, change_txt, pct_txt, hilo_txt, upd_txt) = if is_overflow {
                    (
                        tr.text("widget.market_indices.quota_overflow_badge"),
                        SmolStr::new_static("--"),
                        SmolStr::new_static("--"),
                        SmolStr::new_static("--"),
                        SmolStr::new_static("--"),
                    )
                } else if let Some(q) = quote {
                    let lo = format_price(q.low_price, ac, dec);
                    let hi = format_price(q.high_price, ac, dec);
                    (
                        format_price(q.last_price, ac, dec),
                        format_signed_change(q, ac, dec),
                        format_percent(q.change_percent()),
                        SmolStr::from(format!("{lo} / {hi}")),
                        format_clock_hhmmss(q.timestamp, offset),
                    )
                } else {
                    (
                        tr.text("widget.market_indices.loading_quote"),
                        SmolStr::new_static("--"),
                        SmolStr::new_static("--"),
                        SmolStr::new_static("--"),
                        SmolStr::new_static("--"),
                    )
                };

                if set_text_if_changed(window, slot.price_label, &mut slot.last_price, price_txt) {
                    bump_slot_update();
                }
                if set_text_if_changed(window, slot.change_label, &mut slot.last_change, change_txt)
                {
                    bump_slot_update();
                }
                if set_text_if_changed(window, slot.pct_label, &mut slot.last_pct, pct_txt) {
                    bump_slot_update();
                }
                set_text_if_changed(window, slot.hilo_label, &mut slot.last_hilo, hilo_txt);
                set_text_if_changed(window, slot.updated_label, &mut slot.last_updated, upd_txt);

                let sess_txt = format_session_badge(engine.session(id), tr);
                set_text_if_changed(window, slot.status_label, &mut slot.last_status, sess_txt);

                if force_styles || topic_changed || slot.last_dir != dir || scheme_changed {
                    slot.last_dir = dir;
                    let col = direction_text_color(dir, theme);
                    window.set_text_color(slot.change_label, col);
                    window.set_text_color(slot.pct_label, col);
                }

                if next_tier.shows_sparkline() {
                    let intraday = engine.intraday(id);
                    let spark_key = (id, intraday.version(), dir, scheme);
                    if force_styles || slot.last_spark_key != Some(spark_key) {
                        slot.last_spark_key = Some(spark_key);
                        let spark = build_sparkline(
                            scratch,
                            intraday,
                            quote,
                            ac,
                            TABLE_SPARK_W,
                            TABLE_SPARK_H,
                            theme,
                        );
                        window.set_chart(slot.spark_node, spark);
                    }
                }
                if next_tier.shows_range_bar() {
                    let range_key = (
                        quote
                            .and_then(MarketIndexQuote::range_position)
                            .map(|v| (v.clamp(0.0, 1.0) * 1000.0).round() as u16),
                        quote
                            .and_then(MarketIndexQuote::prev_close_range_position)
                            .map(|v| (v.clamp(0.0, 1.0) * 1000.0).round() as u16),
                        dir,
                        scheme,
                    );
                    if force_styles || slot.last_range_key != Some(range_key) {
                        slot.last_range_key = Some(range_key);
                        let rbar = build_range_bar(quote, ac, TABLE_RANGE_W, TABLE_RANGE_H, theme);
                        window.set_chart(slot.range_node, rbar);
                    }
                }
            } else if tier_changed {
                if next_tier.shows_sparkline() {
                    let intraday = engine.intraday(id);
                    let spark_key = (id, intraday.version(), dir, scheme);
                    if slot.last_spark_key != Some(spark_key) {
                        slot.last_spark_key = Some(spark_key);
                        let spark = build_sparkline(
                            scratch,
                            intraday,
                            quote,
                            ac,
                            TABLE_SPARK_W,
                            TABLE_SPARK_H,
                            theme,
                        );
                        window.set_chart(slot.spark_node, spark);
                    }
                }
                if next_tier.shows_range_bar() {
                    let range_key = (
                        quote
                            .and_then(MarketIndexQuote::range_position)
                            .map(|v| (v.clamp(0.0, 1.0) * 1000.0).round() as u16),
                        quote
                            .and_then(MarketIndexQuote::prev_close_range_position)
                            .map(|v| (v.clamp(0.0, 1.0) * 1000.0).round() as u16),
                        dir,
                        scheme,
                    );
                    if slot.last_range_key != Some(range_key) {
                        slot.last_range_key = Some(range_key);
                        let rbar = build_range_bar(quote, ac, TABLE_RANGE_W, TABLE_RANGE_H, theme);
                        window.set_chart(slot.range_node, rbar);
                    }
                }
            }

            if force_styles {
                window.set_text_color(slot.name_label, p.text_primary);
                window.set_text_color(slot.code_label, p.text_muted);
                window.set_text_color(slot.price_label, p.text_primary);
                window.set_text_color(slot.change_label, direction_text_color(dir, theme));
                window.set_text_color(slot.pct_label, direction_text_color(dir, theme));
                window.set_text_color(slot.status_label, p.text_muted);
                window.set_text_color(slot.hilo_label, p.text_muted);
                window.set_text_color(slot.updated_label, p.text_muted);
            }

            let flash_action = self
                .flash_actions
                .get(slot_idx)
                .copied()
                .unwrap_or(IndexSlotFlashAction::EnsureOff);
            apply_table_flash_action(window, theme, slot, flash_action, force_styles);
        }
    }

    fn sync_header_bar(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        tr: &Translate,
        config: &MarketIndicesConfig,
        force: bool,
    ) {
        let p = theme.palette;
        if force {
            let _ = window.set_visual_style(
                self.header_bar,
                VisualStyle::default()
                    .with_background(p.section_card)
                    .with_border(px(1.0), p.divider),
            );
        }

        let active_sort = config.sort;
        for col in &mut self.sort_cols {
            let should_show = match col.col {
                MarketIndicesSortColumn::Name
                | MarketIndicesSortColumn::Latest
                | MarketIndicesSortColumn::ChangePercent => true,
                MarketIndicesSortColumn::Change | MarketIndicesSortColumn::Status => {
                    self.tier != TableWidthTier::Minimal
                }
                MarketIndicesSortColumn::UpdatedAt => self.tier == TableWidthTier::Full,
            };
            if col.visible != should_show {
                col.visible = should_show;
                let base_lay = match col.col {
                    MarketIndicesSortColumn::Name => ls()
                        .row()
                        .align_center()
                        .gap(px(2.0), px(0.0))
                        .height_percent(1.0)
                        .flex_grow(1.0)
                        .min_width(px(90.0)),
                    MarketIndicesSortColumn::Latest => ls()
                        .row()
                        .align_center()
                        .gap(px(2.0), px(0.0))
                        .height_percent(1.0)
                        .width(px(86.0))
                        .flex_shrink(0.0),
                    MarketIndicesSortColumn::Change => ls()
                        .row()
                        .align_center()
                        .gap(px(2.0), px(0.0))
                        .height_percent(1.0)
                        .width(px(76.0))
                        .flex_shrink(0.0),
                    MarketIndicesSortColumn::ChangePercent => ls()
                        .row()
                        .align_center()
                        .gap(px(2.0), px(0.0))
                        .height_percent(1.0)
                        .width(px(74.0))
                        .flex_shrink(0.0),
                    MarketIndicesSortColumn::Status => ls()
                        .row()
                        .align_center()
                        .gap(px(2.0), px(0.0))
                        .height_percent(1.0)
                        .width(px(74.0))
                        .flex_shrink(0.0),
                    MarketIndicesSortColumn::UpdatedAt => ls()
                        .row()
                        .align_center()
                        .gap(px(2.0), px(0.0))
                        .height_percent(1.0)
                        .width(px(68.0))
                        .flex_shrink(0.0),
                };
                let _ = window.set_layout_style(
                    col.root,
                    if should_show {
                        base_lay
                    } else {
                        ls().display_none()
                    },
                );
            }
            let lbl = match col.col {
                MarketIndicesSortColumn::Name => tr.text("widget.market_indices.index"),
                MarketIndicesSortColumn::Latest => tr.text("widget.market_indices.latest"),
                MarketIndicesSortColumn::Change => tr.text("widget.market_indices.change"),
                MarketIndicesSortColumn::ChangePercent => {
                    tr.text("widget.market_indices.change_percent")
                }
                MarketIndicesSortColumn::Status => tr.text("widget.market_indices.sort.status"),
                MarketIndicesSortColumn::UpdatedAt => tr.text("widget.market_indices.updated_at"),
            };
            if set_text_if_changed(window, col.label, &mut col.last_label, lbl.clone()) {
                window.set_a11y_label(col.root, lbl);
            }
            let dir = active_sort
                .filter(|s| s.column == col.col)
                .map(|s| s.direction);
            if force || col.last_dir != dir {
                col.last_dir = dir;
                window.set_text_color(
                    col.label,
                    if dir.is_some() {
                        p.accent
                    } else {
                        p.text_muted
                    },
                );
                if let Some(d) = dir {
                    let ic = match d {
                        SortDirection::Asc => IconName::SortAsc,
                        SortDirection::Desc => IconName::SortDesc,
                    };
                    Icon::new(ic)
                        .size(IconSize::Xs.px())
                        .color(p.accent)
                        .update_node(window, col.icon, p.accent);
                    window.set_motion_scalar(col.icon, PropertyKind::Opacity, 1.0);
                } else {
                    window.set_motion_scalar(col.icon, PropertyKind::Opacity, 0.0);
                }
            }
        }

        let hilo_lbl = tr.text("widget.market_indices.high_low");
        set_text_if_changed(window, self.hilo_hdr, &mut self.last_hilo_hdr_lbl, hilo_lbl);
        if force {
            window.set_text_color(self.hilo_hdr, p.text_muted);
            window.set_text_color(self.spark_hdr, p.text_muted);
            window.set_text_color(self.range_hdr, p.text_muted);
        }
        if force || self.last_hdr_tier != Some(self.tier) {
            self.last_hdr_tier = Some(self.tier);
            let show_std = self.tier.shows_sparkline();
            let show_full = self.tier.shows_range_bar();
            let _ = window.set_layout_style(
                self.hilo_hdr,
                if show_std {
                    ls().width(px(110.0)).flex_shrink(0.0)
                } else {
                    ls().display_none()
                },
            );
            let _ = window.set_layout_style(
                self.spark_hdr,
                if show_std {
                    ls().width(px(TABLE_SPARK_W)).flex_shrink(0.0)
                } else {
                    ls().display_none()
                },
            );
            let _ = window.set_layout_style(
                self.range_hdr,
                if show_full {
                    ls().width(px(TABLE_RANGE_W)).flex_shrink(0.0)
                } else {
                    ls().display_none()
                },
            );
        }
    }

    fn rebuild_table_layout(&mut self, engine: &MarketIndicesEngine, locale: Locale) {
        self.layout_rows.clear();
        let mut y = 0.0_f32;
        for row in engine.projected() {
            match row {
                ProjectedRow::CategoryHeader {
                    code,
                    name,
                    count,
                    collapsed,
                } => {
                    let label = SmolStr::from(format!("{} ({count})", name.get(locale)));
                    self.layout_rows.push(TableLayoutRow::CategoryHeader {
                        code: code.clone(),
                        label,
                        collapsed: *collapsed,
                        y,
                    });
                    y += TABLE_CAT_H;
                }
                ProjectedRow::Item(id) => {
                    self.layout_rows.push(TableLayoutRow::Item { id: *id, y });
                    y += TABLE_ROW_H;
                }
            }
        }
        self.total_height = y;
    }

    pub fn tier(&self) -> TableWidthTier {
        self.tier
    }

    pub fn row_slot_count(&self) -> usize {
        self.row_slots.len()
    }

    pub fn visible_row_slot_nodes(&self) -> Vec<NodeId> {
        self.row_slots
            .iter()
            .filter(|s| s.visible)
            .map(|s| s.root)
            .collect()
    }

    pub fn row_slot_topic(&self, idx: usize) -> Option<&MarketIndexTopic> {
        self.row_slots.get(idx).and_then(|s| s.last_topic.as_ref())
    }

    pub fn row_slot_root(&self, idx: usize) -> Option<NodeId> {
        self.row_slots.get(idx).map(|s| s.root)
    }

    pub fn scroll_offset(&self) -> f32 {
        *self.scroll_y.borrow()
    }
}

fn apply_slot_tier_columns(window: &mut Window, slot: &TableRowSlot, tier: TableWidthTier) {
    let show_compact = tier.shows_change();
    let show_std = tier.shows_sparkline();
    let show_full = tier.shows_range_bar();

    let _ = window.set_layout_style(
        slot.change_label,
        if show_compact {
            ls().width(px(76.0)).flex_shrink(0.0)
        } else {
            ls().display_none()
        },
    );
    let _ = window.set_layout_style(
        slot.status_label,
        if show_compact {
            ls().width(px(74.0)).flex_shrink(0.0)
        } else {
            ls().display_none()
        },
    );
    let _ = window.set_layout_style(
        slot.hilo_label,
        if show_std {
            ls().width(px(110.0)).flex_shrink(0.0)
        } else {
            ls().display_none()
        },
    );
    let _ = window.set_layout_style(
        slot.spark_node,
        if show_std {
            ls().width(px(TABLE_SPARK_W))
                .height(px(TABLE_SPARK_H))
                .flex_shrink(0.0)
        } else {
            ls().display_none()
        },
    );
    let _ = window.set_layout_style(
        slot.range_node,
        if show_full {
            ls().width(px(TABLE_RANGE_W))
                .height(px(TABLE_RANGE_H))
                .flex_shrink(0.0)
        } else {
            ls().display_none()
        },
    );
    let _ = window.set_layout_style(
        slot.updated_label,
        if show_full {
            ls().width(px(68.0)).flex_shrink(0.0)
        } else {
            ls().display_none()
        },
    );
}

fn apply_table_flash_action(
    window: &mut Window,
    theme: &Theme,
    slot: &TableRowSlot,
    action: IndexSlotFlashAction,
    force_styles: bool,
) {
    let p = theme.palette;
    match action {
        IndexSlotFlashAction::TriggerFresh {
            direction,
            peak_opacity,
            duration_s,
        } => {
            let col = if direction == MarketIndexDirection::Up {
                p.market_up
            } else {
                p.market_down
            };
            let _ = window.set_visual_style(
                slot.flash_overlay,
                VisualStyle::default().with_background(col),
            );
            window.cancel_node_animations(slot.flash_overlay);
            window.animate_scalar(
                Some(slot.flash_overlay),
                PropertyKind::Opacity,
                peak_opacity,
                0.0,
                TransitionCurve::Timed {
                    duration_s,
                    easing: Easing::EaseOut,
                    repeat: RepeatMode::Once,
                },
                0.0,
            );
        }
        IndexSlotFlashAction::TransferRemaining {
            direction,
            from_opacity,
            remaining_s,
        } => {
            let col = if direction == MarketIndexDirection::Up {
                p.market_up
            } else {
                p.market_down
            };
            let _ = window.set_visual_style(
                slot.flash_overlay,
                VisualStyle::default().with_background(col),
            );
            window.cancel_node_animations(slot.flash_overlay);
            window.animate_scalar(
                Some(slot.flash_overlay),
                PropertyKind::Opacity,
                from_opacity,
                0.0,
                TransitionCurve::Timed {
                    duration_s: remaining_s,
                    easing: Easing::EaseOut,
                    repeat: RepeatMode::Once,
                },
                0.0,
            );
        }
        IndexSlotFlashAction::KeepRunning => {}
        IndexSlotFlashAction::EnsureOff => {
            if force_styles
                || window
                    .node_motion(slot.flash_overlay)
                    .opacity
                    .unwrap_or(0.0)
                    > 0.001
            {
                window.cancel_node_animations(slot.flash_overlay);
                window.set_motion_scalar(slot.flash_overlay, PropertyKind::Opacity, 0.0);
            }
        }
    }
}

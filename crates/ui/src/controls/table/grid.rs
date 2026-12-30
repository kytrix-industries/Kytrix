use std::{cell::RefCell, hash::Hash, marker::PhantomData, ops::Range, rc::Rc, sync::Arc};

use smol_str::SmolStr;

use crate::{
    animation::PropertyKind,
    app::Window,
    context::UiContext,
    controls::{
        scrollbar::{OverlayScrollbar, OverlayScrollbarHandle},
        surface::Separator,
        table::{
            header::{HeaderSortCallback, TableHeaderConfig, TableHeaderHandle},
            spec::{
                ColumnSpec, SortCycle, TableBreakpoints, TableSortState, compute_frozen_width,
                resolve_horizontal_window, resolve_scrollable_col_widths,
            },
        },
        virtual_list::{
            HoverOverlay, ListOverlayState, RowActivateCallback, RowClickCallback,
            RowContextMenuCallback, RowExtent, RowHoverCallback, RowHoverEvent,
            RowHoverMoveCallback, RowSlot, RowSyncOptions, ScrollOffsetCallback, StackDirection,
            VirtualList, VirtualListConfig, VirtualListHandle, VirtualListStats, VisibleCols,
        },
    },
    event::Modifiers,
    interaction::{EventPhase, Propagation, RoutedEvent},
    internal::layout_helpers::{bg_vis, fill_col, ls},
    math::{LogicalRect, clamp_f32, px},
    theme::Theme,
    tree::NodeId,
};

pub trait PinnedSummarySlot {
    type Summary<'a>;
    fn mount_summary(ctx: &mut UiContext<'_>, frozen_host: NodeId, scroll_host: NodeId) -> Self;
    fn bind_summary(
        &mut self,
        ctx: &mut UiContext<'_>,
        visible_cols: VisibleCols,
        cols_window_changed: bool,
        data: Self::Summary<'_>,
    );
    fn sync_theme(&mut self, window: &mut Window, theme: &Theme);
}

impl PinnedSummarySlot for () {
    type Summary<'a> = ();

    fn mount_summary(_: &mut UiContext<'_>, _: NodeId, _: NodeId) -> Self {}

    fn bind_summary(&mut self, _: &mut UiContext<'_>, _: VisibleCols, _: bool, _: ()) {}

    fn sync_theme(&mut self, _: &mut Window, _: &Theme) {}
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TableStats {
    pub list: VirtualListStats,
    pub col_pool_rebuilds: u64,
    pub responsive_tier_switches: u64,
}

pub struct TableConfig<K> {
    pub a11y_label: SmolStr,
    pub columns: Vec<ColumnSpec>,
    pub frozen_leading_cols: usize,
    pub horizontal_scroll: bool,
    pub row_height: f32,
    pub header_height: f32,
    pub show_header: bool,
    pub summary_height: Option<f32>,
    pub summary_collapse_below: Option<f32>,
    pub breakpoints: TableBreakpoints,
    pub overscan: usize,
    pub col_overscan: usize,
    pub separators: bool,
    pub hover_overlay: HoverOverlay,
    pub sort_cycle: SortCycle,
    pub sort: Option<TableSortState>,
    pub padding_x: f32,
    pub col_gap: f32,
    pub on_sort: Option<HeaderSortCallback>,
    pub on_click: Option<RowClickCallback<K>>,
    pub on_context_menu: Option<RowContextMenuCallback<K>>,
    pub on_hover: Option<RowHoverCallback<K>>,
    pub on_hover_move: Option<RowHoverMoveCallback<K>>,
    pub on_scroll: Option<ScrollOffsetCallback>,
    pub on_scroll_x: Option<ScrollOffsetCallback>,
    pub on_activate: Option<RowActivateCallback<K>>,
}

impl<K> TableConfig<K> {
    pub fn new(a11y_label: impl Into<SmolStr>, columns: Vec<ColumnSpec>) -> Self {
        Self {
            a11y_label: a11y_label.into(),
            columns,
            frozen_leading_cols: 0,
            horizontal_scroll: false,
            row_height: 28.0,
            header_height: 24.0,
            show_header: true,
            summary_height: None,
            summary_collapse_below: None,
            breakpoints: TableBreakpoints::default(),
            overscan: 2,
            col_overscan: 2,
            separators: false,
            hover_overlay: HoverOverlay::SingleRow,
            sort_cycle: SortCycle::ToggleDescAsc,
            sort: None,
            padding_x: 8.0,
            col_gap: 6.0,
            on_sort: None,
            on_click: None,
            on_context_menu: None,
            on_hover: None,
            on_hover_move: None,
            on_scroll: None,
            on_scroll_x: None,
            on_activate: None,
        }
    }

    pub const fn frozen_leading_cols(mut self, count: usize) -> Self {
        self.frozen_leading_cols = count;
        if count > 0 {
            self.horizontal_scroll = true;
        }
        self
    }

    pub const fn horizontal_scroll(mut self, enabled: bool) -> Self {
        self.horizontal_scroll = enabled;
        self
    }

    pub const fn row_height(mut self, height: f32) -> Self {
        self.row_height = height;
        self
    }

    pub const fn header_height(mut self, height: f32) -> Self {
        self.header_height = height;
        self
    }

    pub const fn show_header(mut self, show: bool) -> Self {
        self.show_header = show;
        self
    }

    pub const fn summary_height(mut self, height: f32) -> Self {
        self.summary_height = Some(height);
        self
    }

    pub const fn summary_collapse_below(mut self, height: f32) -> Self {
        self.summary_collapse_below = Some(height);
        self
    }

    pub const fn breakpoints(mut self, breakpoints: TableBreakpoints) -> Self {
        self.breakpoints = breakpoints;
        self
    }

    pub const fn overscan(mut self, overscan: usize) -> Self {
        self.overscan = overscan;
        self
    }

    pub const fn col_overscan(mut self, overscan: usize) -> Self {
        self.col_overscan = overscan;
        self
    }

    pub const fn separators(mut self, separators: bool) -> Self {
        self.separators = separators;
        self
    }

    pub const fn hover_overlay(mut self, hover_overlay: HoverOverlay) -> Self {
        self.hover_overlay = hover_overlay;
        self
    }

    pub const fn sort_cycle(mut self, cycle: SortCycle) -> Self {
        self.sort_cycle = cycle;
        self
    }

    pub const fn sort(mut self, sort: Option<TableSortState>) -> Self {
        self.sort = sort;
        self
    }

    pub const fn padding_x(mut self, padding_x: f32) -> Self {
        self.padding_x = padding_x;
        self
    }

    pub const fn col_gap(mut self, col_gap: f32) -> Self {
        self.col_gap = col_gap;
        self
    }

    pub fn on_sort(
        mut self,
        cb: impl FnMut(&'static str, Option<crate::controls::table::spec::SortDirection>) + 'static,
    ) -> Self {
        self.on_sort = Some(Rc::new(RefCell::new(cb)));
        self
    }

    pub fn on_click(
        mut self,
        cb: impl FnMut(&K, usize, crate::controls::virtual_list::RowClickKind) + 'static,
    ) -> Self {
        self.on_click = Some(Rc::new(RefCell::new(cb)));
        self
    }

    pub fn on_context_menu(
        mut self,
        cb: impl FnMut(&K, usize, crate::math::LogicalPoint) + 'static,
    ) -> Self {
        self.on_context_menu = Some(Rc::new(RefCell::new(cb)));
        self
    }

    pub fn on_hover(mut self, cb: impl FnMut(Option<RowHoverEvent<'_, K>>) + 'static) -> Self {
        self.on_hover = Some(Rc::new(RefCell::new(cb)));
        self
    }

    pub fn on_hover_move(mut self, cb: impl FnMut(RowHoverEvent<'_, K>) + 'static) -> Self {
        self.on_hover_move = Some(Rc::new(RefCell::new(cb)));
        self
    }

    pub fn on_scroll(mut self, cb: impl FnMut(f32) + 'static) -> Self {
        self.on_scroll = Some(Rc::new(RefCell::new(cb)));
        self
    }

    pub fn on_scroll_x(mut self, cb: impl FnMut(f32) + 'static) -> Self {
        self.on_scroll_x = Some(Rc::new(RefCell::new(cb)));
        self
    }

    pub fn on_activate(mut self, cb: impl FnMut(&K, usize) + 'static) -> Self {
        self.on_activate = Some(Rc::new(RefCell::new(cb)));
        self
    }
}

struct SummaryHostNodes<S> {
    row: NodeId,
    frozen_pane: NodeId,
    divider: Option<NodeId>,
    scroll_track: NodeId,
    sep: NodeId,
    height: f32,
    collapse_below: Option<f32>,
    collapsed: bool,
    last_frozen_w: f32,
    last_scroll_tx: f32,
    slot: S,
}

struct HorizontalScrollShared {
    scroll_x: f32,
    scroll_vp_w: f32,
    total_scroll_w: f32,
    col_overscan: usize,
    col_widths: Vec<f32>,
    visible_cols: VisibleCols,
    window_dirty: bool,
    header_track: Option<NodeId>,
    summary_track: Option<NodeId>,
    rows_layer: NodeId,
    h_scrollbar: Option<OverlayScrollbarHandle>,
    on_scroll_x: Option<ScrollOffsetCallback>,
}

impl HorizontalScrollShared {
    fn max_scroll_x(&self) -> f32 {
        (self.total_scroll_w - self.scroll_vp_w).max(0.0)
    }

    fn set_scroll_x(
        &mut self,
        window: &mut Window,
        next: f32,
    ) -> (bool, Option<(ScrollOffsetCallback, f32)>) {
        let clean = if next.is_finite() { next } else { 0.0 };
        let clamped = clamp_f32(clean, 0.0, self.max_scroll_x());
        if (self.scroll_x - clamped).abs() <= 0.01 {
            return (false, None);
        }
        self.scroll_x = clamped;
        let prev_start = self.visible_cols.start;
        let prev_count = self.visible_cols.count;
        let (vis, total) = resolve_horizontal_window(
            &self.col_widths,
            self.scroll_x,
            self.scroll_vp_w,
            self.col_overscan,
        );
        self.total_scroll_w = total;
        self.visible_cols = vis;
        if vis.start != prev_start || vis.count != prev_count {
            self.window_dirty = true;
        }
        let tx = -vis.sub_x;
        if let Some(ht) = self.header_track {
            window.set_motion_scalar(ht, PropertyKind::TranslateX, tx);
        }
        if let Some(st) = self.summary_track {
            window.set_motion_scalar(st, PropertyKind::TranslateX, tx);
        }
        window.set_motion_scalar(self.rows_layer, PropertyKind::TranslateX, tx);
        if let Some(sb) = &self.h_scrollbar {
            sb.sync(window, self.scroll_vp_w, self.total_scroll_w, self.scroll_x);
        }
        let cb = self.on_scroll_x.clone().map(|c| (c, self.scroll_x));
        (true, cb)
    }
}

pub struct Table<K, R, S: PinnedSummarySlot = ()> {
    _marker: PhantomData<(K, R, S)>,
}

impl<K: Eq + Hash + Clone + 'static, R: RowSlot + 'static, S: PinnedSummarySlot + 'static>
    Table<K, R, S>
{
    pub fn mount(
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        config: TableConfig<K>,
    ) -> TableHandle<K, R, S> {
        let p = ctx.theme.palette;
        let root = ctx.mount_box_plain(parent, fill_col().relative().overflow_hidden());
        ctx.set_a11y(
            root,
            accesskit::Role::Table,
            config.a11y_label.clone(),
            None,
        );

        let dual_pane = config.frozen_leading_cols > 0 || config.horizontal_scroll;
        let init_frozen_w = compute_frozen_width(
            &config.columns,
            config.frozen_leading_cols,
            f32::INFINITY,
            config.padding_x,
            config.col_gap,
        );

        let (header, header_sep) = if config.show_header {
            let hdr = TableHeaderHandle::mount(
                ctx,
                root,
                TableHeaderConfig {
                    columns: config.columns.clone(),
                    frozen_leading_cols: config.frozen_leading_cols,
                    height: config.header_height,
                    padding_x: config.padding_x,
                    col_gap: config.col_gap,
                    sort_cycle: config.sort_cycle,
                    sort: config.sort,
                    horizontal_virtualized: dual_pane,
                    on_sort: config.on_sort,
                },
            );
            let sep = Separator::horizontal().mount(ctx, root);
            (Some(hdr), Some(sep))
        } else {
            (None, None)
        };

        let summary = config.summary_height.map(|raw_h| {
            let sh = if raw_h.is_finite() && raw_h > 0.0 {
                raw_h
            } else {
                26.0
            };
            let row = ctx.mount_box_plain(
                root,
                ls().row()
                    .width_percent(1.0)
                    .height(px(sh))
                    .flex_shrink(0.0)
                    .overflow_hidden(),
            );
            let (frozen_pane, divider, scroll_track) = if dual_pane {
                let fp_lay = if init_frozen_w > 0.0 {
                    ls().row()
                        .width(px(init_frozen_w))
                        .height_percent(1.0)
                        .flex_shrink(0.0)
                        .overflow_hidden()
                } else {
                    ls().display_none()
                };
                let fp = ctx.mount_box_plain(row, fp_lay);
                let div_lay = if init_frozen_w > 0.0 {
                    ls().width(px(1.0)).height_percent(1.0).flex_shrink(0.0)
                } else {
                    ls().display_none()
                };
                let div = ctx.mount_box(row, div_lay, bg_vis(p.divider, px(0.0)));
                ctx.set_pointer_transparent(div);
                ctx.set_a11y_hidden(div, true);
                let sc_clip = ctx.mount_box_plain(
                    row,
                    ls().row()
                        .flex_grow(1.0)
                        .flex_basis(px(0.0))
                        .min_width(px(0.0))
                        .height_percent(1.0)
                        .relative()
                        .overflow_hidden(),
                );
                let track =
                    ctx.mount_box_plain(sc_clip, ls().row().height_percent(1.0).flex_shrink(0.0));
                ctx.window
                    .set_motion_scalar(track, PropertyKind::TranslateX, 0.0);
                (fp, Some(div), track)
            } else {
                let track = ctx.mount_box_plain(
                    row,
                    ls().row()
                        .width_percent(1.0)
                        .height_percent(1.0)
                        .overflow_hidden(),
                );
                (track, None, track)
            };
            let slot = S::mount_summary(ctx, frozen_pane, scroll_track);
            let sep = Separator::horizontal().mount(ctx, root);
            SummaryHostNodes {
                row,
                frozen_pane,
                divider,
                scroll_track,
                sep,
                height: sh,
                collapse_below: config.summary_collapse_below,
                collapsed: false,
                last_frozen_w: init_frozen_w,
                last_scroll_tx: 0.0,
                slot,
            }
        });

        let body_host = ctx.mount_box_plain(
            root,
            ls().column()
                .width_percent(1.0)
                .flex_grow(1.0)
                .flex_basis(px(0.0))
                .min_height(px(0.0))
                .relative()
                .overflow_hidden(),
        );

        let mut list_cfg = VirtualListConfig::<K>::new(config.a11y_label)
            .direction(StackDirection::TopDown)
            .extent(RowExtent::Uniform(config.row_height))
            .overscan(config.overscan)
            .separators(config.separators)
            .hover_overlay(config.hover_overlay);
        list_cfg.on_click = config.on_click;
        list_cfg.on_context_menu = config.on_context_menu;
        list_cfg.on_hover = config.on_hover;
        list_cfg.on_hover_move = config.on_hover_move;
        list_cfg.on_scroll = config.on_scroll;
        list_cfg.on_activate = config.on_activate;

        let list = VirtualList::<K, R>::mount_internal(
            ctx,
            body_host,
            list_cfg,
            dual_pane.then_some(init_frozen_w),
        );

        let mut col_widths = Vec::new();
        let total_scroll_w = resolve_scrollable_col_widths(
            &config.columns,
            config.frozen_leading_cols,
            f32::INFINITY,
            &mut col_widths,
        );
        let (init_vis_cols, _) =
            resolve_horizontal_window(&col_widths, 0.0, 0.0, config.col_overscan);

        let h_shared = Rc::new(RefCell::new(HorizontalScrollShared {
            scroll_x: 0.0,
            scroll_vp_w: 0.0,
            total_scroll_w,
            col_overscan: config.col_overscan,
            col_widths,
            visible_cols: init_vis_cols,
            window_dirty: false,
            header_track: header.as_ref().map(TableHeaderHandle::scroll_track),
            summary_track: summary.as_ref().map(|s| s.scroll_track),
            rows_layer: list.rows_layer(),
            h_scrollbar: None,
            on_scroll_x: config.on_scroll_x,
        }));

        if dual_pane {
            let hs_sb = Rc::clone(&h_shared);
            let h_sb = OverlayScrollbar::horizontal().mount(ctx, body_host, move |next_x| {
                let cb_opt = {
                    let mut st = hs_sb.borrow_mut();
                    let clean = if next_x.is_finite() { next_x } else { 0.0 };
                    let clamped = clamp_f32(clean, 0.0, st.max_scroll_x());
                    if (st.scroll_x - clamped).abs() > 0.01 {
                        st.scroll_x = clamped;
                        let (vis, total) = resolve_horizontal_window(
                            &st.col_widths,
                            st.scroll_x,
                            st.scroll_vp_w,
                            st.col_overscan,
                        );
                        st.total_scroll_w = total;
                        st.visible_cols = vis;
                        st.window_dirty = true;
                        st.on_scroll_x.clone().map(|c| (c, st.scroll_x))
                    } else {
                        None
                    }
                };
                if let Some((cb, x)) = cb_opt {
                    (cb.borrow_mut())(x);
                }
            });
            h_shared.borrow_mut().h_scrollbar = Some(h_sb);
        }

        for phase in [EventPhase::Target, EventPhase::Bubble] {
            let hs_ev = Rc::clone(&h_shared);
            ctx.window.on_event(root, phase, move |ev, win| {
                if let RoutedEvent::Scroll {
                    delta_x,
                    delta_y,
                    modifiers,
                    ..
                } = ev.event
                {
                    let dx = if modifiers.contains(Modifiers::SHIFT) && delta_y.abs() > 0.01 {
                        delta_y
                    } else if delta_x.abs() > 0.01 {
                        delta_x
                    } else {
                        0.0
                    };
                    if dx != 0.0 {
                        let (moved, cb_opt) = {
                            let mut st = hs_ev.borrow_mut();
                            let target = st.scroll_x + dx;
                            st.set_scroll_x(win, target)
                        };
                        if let Some((cb, next_x)) = cb_opt {
                            (cb.borrow_mut())(next_x);
                        }
                        if moved {
                            return Propagation::Stop;
                        }
                    }
                }
                Propagation::Continue
            });
        }

        TableHandle {
            root,
            header,
            header_sep,
            summary,
            list,
            columns: config.columns,
            frozen_leading_cols: config.frozen_leading_cols,
            dual_pane,
            normal_row_height: config.row_height,
            breakpoints: config.breakpoints,
            padding_x: config.padding_x,
            col_gap: config.col_gap,
            sort: config.sort,
            compact: false,
            cached_row_h: config.row_height,
            geom_dirty: true,
            last_table_w: -1.0,
            last_table_h: -1.0,
            viewport_hint: None,
            h_shared,
            col_pool_rebuilds: 0,
            responsive_tier_switches: 0,
        }
    }
}

pub struct TableHandle<K: Eq + Hash + Clone, R: RowSlot, S: PinnedSummarySlot = ()> {
    root: NodeId,
    header: Option<TableHeaderHandle>,
    header_sep: Option<NodeId>,
    summary: Option<SummaryHostNodes<S>>,
    list: VirtualListHandle<K, R>,
    columns: Vec<ColumnSpec>,
    frozen_leading_cols: usize,
    dual_pane: bool,
    normal_row_height: f32,
    breakpoints: TableBreakpoints,
    padding_x: f32,
    col_gap: f32,
    sort: Option<TableSortState>,
    compact: bool,
    cached_row_h: f32,
    geom_dirty: bool,
    last_table_w: f32,
    last_table_h: f32,
    viewport_hint: Option<(f32, f32)>,
    h_shared: Rc<RefCell<HorizontalScrollShared>>,
    col_pool_rebuilds: u64,
    responsive_tier_switches: u64,
}

impl<K: Eq + Hash + Clone + 'static, R: RowSlot, S: PinnedSummarySlot> TableHandle<K, R, S> {
    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub fn header_node(&self) -> Option<NodeId> {
        self.header.as_ref().map(TableHeaderHandle::root)
    }

    pub fn summary_node(&self) -> Option<NodeId> {
        self.summary.as_ref().map(|s| s.row)
    }

    pub const fn list_root(&self) -> NodeId {
        self.list.root()
    }

    pub const fn rows_layer(&self) -> NodeId {
        self.list.rows_layer()
    }

    pub fn is_summary_collapsed(&self) -> bool {
        self.summary.as_ref().is_some_and(|s| s.collapsed)
    }

    pub const fn is_compact(&self) -> bool {
        self.compact
    }

    pub fn scroll_x(&self) -> f32 {
        self.h_shared.borrow().scroll_x
    }

    pub fn max_scroll_x(&self) -> f32 {
        self.h_shared.borrow().max_scroll_x()
    }

    pub fn scroll_y(&self) -> f32 {
        self.list.scroll_y()
    }

    pub fn max_scroll_y(&self) -> f32 {
        self.list.max_scroll()
    }

    pub fn visible_cols(&self) -> VisibleCols {
        self.h_shared.borrow().visible_cols
    }

    pub fn is_vertical_scrollbar_visible(&self) -> bool {
        self.list.is_scrollbar_visible()
    }

    pub fn is_horizontal_scrollbar_visible(&self) -> bool {
        self.h_shared
            .borrow()
            .h_scrollbar
            .as_ref()
            .is_some_and(OverlayScrollbarHandle::is_visible)
    }

    pub fn viewport_rect(&self, window: &Window) -> LogicalRect {
        self.list.viewport_rect(window)
    }

    pub fn row_count(&self) -> usize {
        self.list.row_count()
    }

    pub fn visible_range(&self) -> Range<usize> {
        self.list.visible_range()
    }

    pub fn active_key(&self) -> Option<K> {
        self.list.active_key()
    }

    pub fn set_active_key(&mut self, window: &mut Window, key: Option<K>) {
        self.list.set_active_key(window, key);
    }

    pub fn set_overlay_state(&mut self, window: &mut Window, state: ListOverlayState) {
        self.list.set_overlay_state(window, state);
    }

    pub fn set_scroll_y(&mut self, window: &mut Window, y: f32) -> bool {
        self.list.set_scroll_y(window, y)
    }

    pub fn scroll_to_index(&mut self, window: &mut Window, index: usize) -> bool {
        self.list.scroll_to_index(window, index)
    }

    pub fn scroll_to_key(&mut self, window: &mut Window, key: &K) -> bool {
        self.list.scroll_to_key(window, key)
    }

    pub fn set_scroll_x(&mut self, window: &mut Window, x: f32) -> bool {
        let (moved, cb_opt) = self.h_shared.borrow_mut().set_scroll_x(window, x);
        if moved {
            let sub_x = self.h_shared.borrow().visible_cols.sub_x;
            self.list.set_rows_scroll_x(window, sub_x);
            if let Some(hdr) = &mut self.header {
                hdr.set_scroll_x_motion(window, sub_x);
            }
            if let Some(sum) = &mut self.summary {
                let tx = -sub_x;
                if (sum.last_scroll_tx - tx).abs() > 0.005 {
                    window.set_motion_scalar(sum.scroll_track, PropertyKind::TranslateX, tx);
                    sum.last_scroll_tx = tx;
                }
            }
        }
        if let Some((cb, next_x)) = cb_opt {
            (cb.borrow_mut())(next_x);
        }
        moved
    }

    pub fn scroll_x_by(&mut self, window: &mut Window, dx: f32) -> bool {
        if !dx.is_finite() {
            return false;
        }
        let target = self.scroll_x() + dx;
        self.set_scroll_x(window, target)
    }

    pub fn row_node_for_key(&self, key: &K) -> Option<NodeId> {
        self.list.row_node_for_key(key)
    }

    pub fn row_node_for_visible(&self, visible_index: usize) -> Option<NodeId> {
        self.list.row_node_for_visible(visible_index)
    }

    pub fn slot_for_key(&self, key: &K) -> Option<&R> {
        self.list.slot_for_key(key)
    }

    pub fn slot_for_key_mut(&mut self, key: &K) -> Option<&mut R> {
        self.list.slot_for_key_mut(key)
    }

    pub fn slot_for_visible(&self, visible_index: usize) -> Option<&R> {
        self.list.slot_for_visible(visible_index)
    }

    pub fn for_each_visible_slot_mut(&mut self, f: impl FnMut(usize, &mut R)) {
        self.list.for_each_visible_slot_mut(f);
    }

    pub fn for_each_slot_mut(&mut self, f: impl FnMut(&mut R)) {
        self.list.for_each_slot_mut(f);
    }

    pub fn prewarm_slots(&mut self, ctx: &mut UiContext<'_>, count: usize) {
        self.list.prewarm_slots(ctx, count, self.normal_row_height);
    }

    pub fn set_viewport_hint(&mut self, table_size: Option<(f32, f32)>, list_height: Option<f32>) {
        self.viewport_hint =
            table_size.filter(|(w, h)| w.is_finite() && *w > 0.5 && h.is_finite() && *h > 0.5);
        self.list.set_viewport_height_hint(list_height);
    }

    pub fn sync_scroll_motion_only(&mut self, window: &mut Window) -> bool {
        self.list.sync_scroll_motion_only(window, &[])
    }

    fn sync_geometry(&mut self, ctx: &mut UiContext<'_>) -> (f32, RowSyncOptions) {
        let (table_w, table_h) = if let Some(hint) = self.viewport_hint {
            hint
        } else {
            let rect = ctx.window.node_screen_rect(self.root);
            let w = if rect.size.width.0.is_finite() && rect.size.width.0 > 0.5 {
                rect.size.width.0
            } else {
                ctx.window.viewport().width.0
            };
            let h = if rect.size.height.0.is_finite() && rect.size.height.0 > 0.5 {
                rect.size.height.0
            } else {
                ctx.window.viewport().height.0
            };
            (w, h)
        };

        if !self.geom_dirty
            && (self.last_table_w - table_w).abs() <= 0.5
            && (self.last_table_h - table_h).abs() <= 0.5
        {
            let hs = self.h_shared.borrow();
            if !hs.window_dirty {
                return (
                    self.cached_row_h,
                    RowSyncOptions {
                        compact: self.compact,
                        visible_cols: hs.visible_cols,
                        cols_window_changed: false,
                    },
                );
            }
        }

        let next_compact = self.breakpoints.is_compact(table_w);
        if self.last_table_w > 0.0 && next_compact != self.compact {
            self.responsive_tier_switches = self.responsive_tier_switches.saturating_add(1);
        }
        self.compact = next_compact;
        let row_h = self
            .breakpoints
            .row_height_for(self.normal_row_height, table_w);
        self.cached_row_h = row_h;
        self.geom_dirty = false;

        let frozen_w = if self.dual_pane {
            compute_frozen_width(
                &self.columns,
                self.frozen_leading_cols,
                table_w,
                self.padding_x,
                self.col_gap,
            )
        } else {
            0.0
        };

        if let Some(sum) = &mut self.summary {
            let should_collapse = sum
                .collapse_below
                .is_some_and(|cut| table_h.is_finite() && table_h > 0.5 && table_h < cut);
            if sum.collapsed != should_collapse {
                sum.collapsed = should_collapse;
                let row_lay = if should_collapse {
                    ls().display_none()
                } else {
                    ls().row()
                        .width_percent(1.0)
                        .height(px(sum.height))
                        .flex_shrink(0.0)
                        .overflow_hidden()
                };
                let sep_lay = if should_collapse {
                    ls().display_none()
                } else {
                    ls().width_percent(1.0).height(px(1.0)).flex_shrink(0.0)
                };
                let _ = ctx.window.set_layout_style(sum.row, row_lay);
                let _ = ctx.window.set_layout_style(sum.sep, sep_lay);
            }
            if self.dual_pane && (sum.last_frozen_w - frozen_w).abs() > 0.1 {
                sum.last_frozen_w = frozen_w;
                let fp_lay = if frozen_w > 0.0 {
                    ls().row()
                        .width(px(frozen_w))
                        .height_percent(1.0)
                        .flex_shrink(0.0)
                        .overflow_hidden()
                } else {
                    ls().display_none()
                };
                let _ = ctx.window.set_layout_style(sum.frozen_pane, fp_lay);
                if let Some(div) = sum.divider {
                    let div_lay = if frozen_w > 0.0 {
                        ls().width(px(1.0)).height_percent(1.0).flex_shrink(0.0)
                    } else {
                        ls().display_none()
                    };
                    let _ = ctx.window.set_layout_style(div, div_lay);
                }
            }
        }

        if self.dual_pane {
            self.list.set_frozen_pane_width(ctx.window, frozen_w);
        }

        let scroll_vp_w = if self.dual_pane {
            let div_w = if frozen_w > 0.0 { 1.0 } else { 0.0 };
            (table_w - frozen_w - div_w).max(0.0)
        } else {
            table_w.max(0.0)
        };

        let (vis_cols, cols_window_changed) = {
            let mut hs = self.h_shared.borrow_mut();
            let prev_start = hs.visible_cols.start;
            let prev_count = hs.visible_cols.count;
            let mut widths = std::mem::take(&mut hs.col_widths);
            let total_w = resolve_scrollable_col_widths(
                &self.columns,
                self.frozen_leading_cols,
                table_w,
                &mut widths,
            );
            hs.col_widths = widths;
            hs.scroll_vp_w = scroll_vp_w;
            hs.total_scroll_w = total_w;
            hs.scroll_x = clamp_f32(hs.scroll_x, 0.0, hs.max_scroll_x());
            let (vis, _) = resolve_horizontal_window(
                &hs.col_widths,
                hs.scroll_x,
                hs.scroll_vp_w,
                hs.col_overscan,
            );
            hs.visible_cols = vis;
            let changed = hs.window_dirty
                || vis.start != prev_start
                || vis.count != prev_count
                || (self.last_table_w - table_w).abs() > 0.5;
            hs.window_dirty = false;
            if let Some(sb) = &hs.h_scrollbar {
                sb.sync(ctx.window, hs.scroll_vp_w, hs.total_scroll_w, hs.scroll_x);
            }
            (vis, changed)
        };

        if self.dual_pane {
            self.list.set_rows_scroll_x(ctx.window, vis_cols.sub_x);
        }

        if let Some(hdr) = &mut self.header
            && !ctx
                .window
                .tree()
                .layout_style(hdr.root())
                .is_some_and(|s| s.taffy.display == taffy::style::Display::None)
        {
            let hs = self.h_shared.borrow();
            let rebuilds = hdr.sync(
                ctx,
                &self.columns,
                &hs.col_widths,
                vis_cols,
                table_w,
                self.sort,
            );
            self.col_pool_rebuilds = self.col_pool_rebuilds.saturating_add(rebuilds);
        }

        self.last_table_w = table_w;
        self.last_table_h = table_h;
        (
            row_h,
            RowSyncOptions {
                compact: self.compact,
                visible_cols: vis_cols,
                cols_window_changed,
            },
        )
    }

    pub fn rebind_visible<'item>(
        &mut self,
        ctx: &mut UiContext<'_>,
        item_at: impl FnMut(usize) -> R::Item<'item>,
        user: &mut R::Context<'_>,
    ) {
        let opts = RowSyncOptions {
            compact: self.compact,
            visible_cols: self.h_shared.borrow().visible_cols,
            cols_window_changed: false,
        };
        self.list.rebind_visible_with_meta(ctx, opts, item_at, user);
    }

    pub fn sync_rows<'item>(
        &mut self,
        ctx: &mut UiContext<'_>,
        keys: &[K],
        item_at: impl FnMut(usize) -> R::Item<'item>,
        user: &mut R::Context<'_>,
    ) {
        let (row_h, opts) = self.sync_geometry(ctx);
        self.list
            .sync_uniform_with_meta(ctx, keys, row_h, opts, item_at, user);
    }

    pub fn sync_rows_variable<'item>(
        &mut self,
        ctx: &mut UiContext<'_>,
        keys: &[K],
        heights: &[f32],
        item_at: impl FnMut(usize) -> R::Item<'item>,
        user: &mut R::Context<'_>,
    ) {
        let (_, opts) = self.sync_geometry(ctx);
        self.list
            .sync_variable_with_meta(ctx, keys, heights, &[], opts, item_at, user);
    }

    pub fn sync_summary(&mut self, ctx: &mut UiContext<'_>, data: S::Summary<'_>) {
        let (_, opts) = self.sync_geometry(ctx);
        if let Some(sum) = &mut self.summary {
            if self.dual_pane {
                let tx = -opts.visible_cols.sub_x;
                if (sum.last_scroll_tx - tx).abs() > 0.005 {
                    ctx.window
                        .set_motion_scalar(sum.scroll_track, PropertyKind::TranslateX, tx);
                    sum.last_scroll_tx = tx;
                }
            }
            if !sum.collapsed {
                sum.slot
                    .bind_summary(ctx, opts.visible_cols, opts.cols_window_changed, data);
            }
        }
    }

    pub fn set_sort(&mut self, ctx: &mut UiContext<'_>, sort: Option<TableSortState>) {
        if self.sort == sort {
            return;
        }
        self.sort = sort;
        if let Some(hdr) = &mut self.header {
            let hs = self.h_shared.borrow();
            let table_w = if self.last_table_w > 0.0 {
                self.last_table_w
            } else {
                f32::INFINITY
            };
            let rebuilds = hdr.sync(
                ctx,
                &self.columns,
                &hs.col_widths,
                hs.visible_cols,
                table_w,
                self.sort,
            );
            self.col_pool_rebuilds = self.col_pool_rebuilds.saturating_add(rebuilds);
        }
    }

    pub fn set_columns(
        &mut self,
        ctx: &mut UiContext<'_>,
        columns: Vec<ColumnSpec>,
        frozen_leading_cols: usize,
    ) {
        self.columns = columns;
        self.frozen_leading_cols = frozen_leading_cols;
        if let Some(hdr) = &mut self.header {
            hdr.set_frozen_leading_cols(frozen_leading_cols);
        }
        self.h_shared.borrow_mut().window_dirty = true;
        self.geom_dirty = true;
        let _ = self.sync_geometry(ctx);
    }

    pub fn stats(&self) -> TableStats {
        TableStats {
            list: self.list.stats(),
            col_pool_rebuilds: self.col_pool_rebuilds,
            responsive_tier_switches: self.responsive_tier_switches,
        }
    }

    pub fn sync_theme(&mut self, window: &mut Window, theme: &Arc<Theme>) {
        if let Some(hdr) = &mut self.header {
            hdr.sync_theme(window, theme);
        }
        if let Some(sep) = self.header_sep
            && window.is_alive(sep)
        {
            let _ = window.set_visual_style(sep, bg_vis(theme.palette.divider, px(0.0)));
        }
        if let Some(sum) = &mut self.summary {
            if let Some(div) = sum.divider
                && window.is_alive(div)
            {
                let _ = window.set_visual_style(div, bg_vis(theme.palette.divider, px(0.0)));
            }
            if window.is_alive(sum.sep) {
                let _ = window.set_visual_style(sum.sep, bg_vis(theme.palette.divider, px(0.0)));
            }
            sum.slot.sync_theme(window, theme);
        }
        if let Some(sb) = &self.h_shared.borrow().h_scrollbar {
            sb.sync_theme(window, theme);
        }
        self.list.sync_theme(window, theme);
    }
}

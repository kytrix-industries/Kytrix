use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use smol_str::SmolStr;

use crate::{
    animation::PropertyKind,
    app::Window,
    context::UiContext,
    controls::{
        icon::{Icon, IconName},
        table::spec::{
            ColumnAlign, ColumnSpec, MAX_TABLE_COL_SLOTS, SortCycle, SortDirection, TableSortState,
            compute_frozen_width, sanitize_col_width,
        },
        text::{RetainedText, RetainedTextHandle, RetainedTextMode, RetainedTextUpdate},
        virtual_list::VisibleCols,
    },
    event::PointerButton,
    interaction::{EventPhase, Propagation, RoutedEvent},
    internal::layout_helpers::{bg_vis, ls, row_c},
    math::{LogicalEdges, px},
    style::{Cursor, LayoutStyle, NodeStateStyle, StateStyleTarget},
    text::shaper::{TextOverflow, TextWrap},
    theme::{IconSize, TextRole, Theme},
    tree::{FocusPolicy, NodeId},
};

pub type HeaderSortCallback = Rc<RefCell<dyn FnMut(&'static str, Option<SortDirection>)>>;

pub struct TableHeaderConfig {
    pub columns: Vec<ColumnSpec>,
    pub frozen_leading_cols: usize,
    pub height: f32,
    pub padding_x: f32,
    pub col_gap: f32,
    pub sort_cycle: SortCycle,
    pub sort: Option<TableSortState>,
    pub horizontal_virtualized: bool,
    pub on_sort: Option<HeaderSortCallback>,
}

struct HeaderCellSlot {
    root: NodeId,
    label: RetainedTextHandle,
    sort_icon: NodeId,
    bound_col: Rc<Cell<Option<(&'static str, bool)>>>,
    last_sort: Option<SortDirection>,
    last_visible: bool,
    last_width: f32,
    last_align: ColumnAlign,
    last_sortable: bool,
}

fn header_cell_layout(col: &ColumnSpec, fixed_width: Option<f32>) -> LayoutStyle {
    let base = row_c(2.0).height_percent(1.0).overflow_hidden();
    let dir_base = match col.align {
        ColumnAlign::Start => base,
        ColumnAlign::Center => base.justify_center(),
        ColumnAlign::End => base.row_reverse(),
    };
    if let Some(w) = fixed_width {
        dir_base.width(px(sanitize_col_width(w))).flex_shrink(0.0)
    } else {
        match col.width {
            crate::controls::table::spec::ColumnWidth::Fixed(w) => {
                dir_base.width(px(sanitize_col_width(w))).flex_shrink(0.0)
            }
            crate::controls::table::spec::ColumnWidth::Flex(weight) => {
                let w = if weight.is_finite() && weight > 0.0 {
                    weight
                } else {
                    1.0
                };
                dir_base
                    .flex_grow(w)
                    .flex_basis(px(0.0))
                    .flex_shrink(1.0)
                    .min_width(px(0.0))
            }
        }
    }
}

impl HeaderCellSlot {
    fn mount(
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        layout: LayoutStyle,
        align: ColumnAlign,
        sort_state: Rc<RefCell<HeaderSortShared>>,
    ) -> Self {
        let p = ctx.theme.palette;
        let root = ctx.mount_box_plain(parent, layout);
        ctx.set_focusable(root, FocusPolicy::None);
        ctx.set_a11y(root, accesskit::Role::ColumnHeader, "", None);

        let label = RetainedText::new(RetainedTextMode::FixedBox, TextRole::Meta, p.text_muted)
            .align(align.to_text_align())
            .wrap(TextWrap::NoWrap)
            .overflow(TextOverflow::Ellipsis)
            .max_lines(Some(1))
            .pointer_transparent(true)
            .layout(ls().flex_grow(1.0).flex_basis(px(0.0)).min_width(px(0.0)))
            .mount(ctx, root, "");

        let sort_icon = Icon::new(IconName::ChevronDown)
            .icon_size(IconSize::Xs)
            .color(p.accent)
            .mount(ctx, root);
        ctx.set_pointer_transparent(sort_icon);
        ctx.set_a11y_hidden(sort_icon, true);
        let _ = ctx.window.set_layout_style(sort_icon, ls().display_none());

        let bound_col: Rc<Cell<Option<(&'static str, bool)>>> = Rc::new(Cell::new(None));
        let bc = Rc::clone(&bound_col);
        ctx.window.on_event(root, EventPhase::Target, move |ev, _| {
            if let RoutedEvent::Click {
                button: PointerButton::Primary,
                ..
            } = ev.event
                && let Some((col_id, true)) = bc.get()
            {
                let cb_and_next = {
                    let mut st = sort_state.borrow_mut();
                    let cur = st
                        .sort
                        .filter(|s| s.column_id == col_id)
                        .map(|s| s.direction);
                    let next = st.cycle.next(cur);
                    st.sort = next.map(|direction| TableSortState {
                        column_id: col_id,
                        direction,
                    });
                    st.on_sort.clone().map(|cb| (cb, next))
                };
                if let Some((cb, next)) = cb_and_next {
                    (cb.borrow_mut())(col_id, next);
                }
                return Propagation::Stop;
            }
            Propagation::Continue
        });

        Self {
            root,
            label,
            sort_icon,
            bound_col,
            last_sort: None,
            last_visible: true,
            last_width: -1.0,
            last_align: align,
            last_sortable: false,
        }
    }

    fn sync_cell(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        col: &ColumnSpec,
        fixed_width: Option<f32>,
        visible: bool,
        active_sort: Option<SortDirection>,
    ) {
        if !visible {
            if self.last_visible {
                self.last_visible = false;
                let _ = window.set_layout_style(self.root, ls().display_none());
                window.set_a11y_hidden(self.root, true);
                self.bound_col.set(None);
            }
            return;
        }

        let target_w = fixed_width.map(sanitize_col_width).unwrap_or(-1.0);
        if !self.last_visible
            || (self.last_width - target_w).abs() > 0.1
            || self.last_align != col.align
        {
            self.last_visible = true;
            self.last_width = target_w;
            if self.last_align != col.align {
                self.last_align = col.align;
                let _ = self.label.set_align(window, col.align.to_text_align());
            }
            let lay = header_cell_layout(col, (target_w > 0.0).then_some(target_w));
            let _ = window.set_layout_style(self.root, lay);
            window.set_a11y_hidden(self.root, false);
        }

        self.bound_col.set(Some((col.id, col.sortable)));
        if self.last_sortable != col.sortable {
            self.last_sortable = col.sortable;
            let _ = window.merge_inherited_patch(
                self.root,
                crate::style::InheritedPatch {
                    cursor: crate::style::InheritValue::Value(if col.sortable {
                        Cursor::Pointer
                    } else {
                        Cursor::Default
                    }),
                    ..Default::default()
                },
            );
            let m = theme.motion;
            window.set_state_style(
                self.root,
                if col.sortable {
                    NodeStateStyle::default()
                        .with_rest(
                            StateStyleTarget::default().with_fill(crate::color::Color::TRANSPARENT),
                        )
                        .with_hover(StateStyleTarget::default().with_fill(theme.palette.hover_veil))
                        .with_pressed(
                            StateStyleTarget::default().with_fill(theme.palette.active_veil),
                        )
                        .with_durations(m.hover_duration_s, m.press_duration_s)
                } else {
                    NodeStateStyle::default()
                },
            );
        }

        if self.label.set_text(window, col.label.as_str()) != RetainedTextUpdate::Unchanged {
            window.set_a11y_label(self.root, col.label.clone());
        }

        if self.last_sort != active_sort {
            self.last_sort = active_sort;
            match active_sort {
                Some(dir) => {
                    let ic = match dir {
                        SortDirection::Asc => IconName::ChevronUp,
                        SortDirection::Desc => IconName::ChevronDown,
                    };
                    let _ = window.set_layout_style(
                        self.sort_icon,
                        ls().size(IconSize::Xs.px(), IconSize::Xs.px())
                            .flex_shrink(0.0),
                    );
                    Icon::new(ic)
                        .icon_size(IconSize::Xs)
                        .color(theme.palette.accent)
                        .update_node(window, self.sort_icon, theme.palette.accent);
                    self.label.set_color(window, theme.palette.text_primary);
                }
                None => {
                    let _ = window.set_layout_style(self.sort_icon, ls().display_none());
                    self.label.set_color(window, theme.palette.text_muted);
                }
            }
        }
    }

    fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        let fg = if self.last_sort.is_some() {
            theme.palette.text_primary
        } else {
            theme.palette.text_muted
        };
        self.label.sync_theme(window, theme, fg);
        if let Some(dir) = self.last_sort {
            let ic = match dir {
                SortDirection::Asc => IconName::ChevronUp,
                SortDirection::Desc => IconName::ChevronDown,
            };
            Icon::new(ic)
                .icon_size(IconSize::Xs)
                .color(theme.palette.accent)
                .update_node(window, self.sort_icon, theme.palette.accent);
        }
    }
}

struct HeaderSortShared {
    cycle: SortCycle,
    sort: Option<TableSortState>,
    on_sort: Option<HeaderSortCallback>,
}

pub struct TableHeaderHandle {
    root: NodeId,
    frozen_pane: Option<NodeId>,
    frozen_divider: Option<NodeId>,
    scroll_track: NodeId,
    frozen_cells: Vec<HeaderCellSlot>,
    scroll_cells: Vec<HeaderCellSlot>,
    sort_shared: Rc<RefCell<HeaderSortShared>>,
    frozen_leading_cols: usize,
    horizontal_virtualized: bool,
    padding_x: f32,
    col_gap: f32,
    last_frozen_w: f32,
    last_scroll_tx: f32,
}

impl TableHeaderHandle {
    pub fn mount(ctx: &mut UiContext<'_>, parent: NodeId, config: TableHeaderConfig) -> Self {
        let p = ctx.theme.palette;
        let h = if config.height.is_finite() && config.height > 0.0 {
            config.height
        } else {
            24.0
        };
        let pad_x = if config.padding_x.is_finite() && config.padding_x >= 0.0 {
            config.padding_x
        } else {
            8.0
        };
        let col_gap = if config.col_gap.is_finite() && config.col_gap >= 0.0 {
            config.col_gap
        } else {
            6.0
        };
        let root = ctx.mount_box_plain(
            parent,
            ls().row()
                .width_percent(1.0)
                .height(px(h))
                .flex_shrink(0.0)
                .overflow_hidden(),
        );
        ctx.set_a11y(
            root,
            accesskit::Role::Row,
            SmolStr::new_static("Header"),
            None,
        );

        let sort_shared = Rc::new(RefCell::new(HeaderSortShared {
            cycle: config.sort_cycle,
            sort: config.sort,
            on_sort: config.on_sort,
        }));

        let has_dual = config.frozen_leading_cols > 0 || config.horizontal_virtualized;
        let (frozen_pane, frozen_divider, scroll_track, last_frozen_w) = if has_dual {
            let fw = compute_frozen_width(
                &config.columns,
                config.frozen_leading_cols,
                f32::INFINITY,
                pad_x,
                col_gap,
            );
            let fp_lay = if fw > 0.0 {
                row_c(col_gap)
                    .width(px(fw))
                    .height_percent(1.0)
                    .padding(LogicalEdges::xy(px(pad_x), px(0.0)))
                    .flex_shrink(0.0)
                    .overflow_hidden()
            } else {
                ls().display_none()
            };
            let fp = ctx.mount_box_plain(root, fp_lay);
            let fd_lay = if fw > 0.0 {
                ls().width(px(1.0)).height_percent(1.0).flex_shrink(0.0)
            } else {
                ls().display_none()
            };
            let fd = ctx.mount_box(root, fd_lay, bg_vis(p.divider, px(0.0)));
            ctx.set_pointer_transparent(fd);
            ctx.set_a11y_hidden(fd, true);
            let sp_clip = ctx.mount_box_plain(
                root,
                ls().row()
                    .flex_grow(1.0)
                    .flex_basis(px(0.0))
                    .min_width(px(0.0))
                    .height_percent(1.0)
                    .relative()
                    .overflow_hidden(),
            );
            let track = ctx.mount_box_plain(
                sp_clip,
                row_c(col_gap)
                    .height_percent(1.0)
                    .padding(LogicalEdges::xy(px(pad_x), px(0.0)))
                    .flex_shrink(0.0),
            );
            ctx.window
                .set_motion_scalar(track, PropertyKind::TranslateX, 0.0);
            (Some(fp), Some(fd), track, fw)
        } else {
            let track = ctx.mount_box_plain(
                root,
                row_c(col_gap)
                    .width_percent(1.0)
                    .height_percent(1.0)
                    .padding(LogicalEdges::xy(px(pad_x), px(0.0)))
                    .overflow_hidden(),
            );
            (None, None, track, 0.0)
        };

        let mut handle = Self {
            root,
            frozen_pane,
            frozen_divider,
            scroll_track,
            frozen_cells: Vec::new(),
            scroll_cells: Vec::new(),
            sort_shared,
            frozen_leading_cols: config.frozen_leading_cols,
            horizontal_virtualized: config.horizontal_virtualized,
            padding_x: pad_x,
            col_gap,
            last_frozen_w,
            last_scroll_tx: 0.0,
        };
        let initial_vis = VisibleCols {
            start: 0,
            count: config
                .columns
                .len()
                .saturating_sub(config.frozen_leading_cols)
                .min(MAX_TABLE_COL_SLOTS),
            sub_x: 0.0,
        };
        let _ = handle.sync(
            ctx,
            &config.columns,
            &[],
            initial_vis,
            f32::INFINITY,
            config.sort,
        );
        handle
    }

    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn scroll_track(&self) -> NodeId {
        self.scroll_track
    }

    pub const fn frozen_pane(&self) -> Option<NodeId> {
        self.frozen_pane
    }

    pub fn set_scroll_x_motion(&mut self, window: &mut Window, sub_x: f32) {
        let tx = if sub_x.is_finite() { -sub_x } else { 0.0 };
        if (self.last_scroll_tx - tx).abs() > 0.005 {
            window.set_motion_scalar(self.scroll_track, PropertyKind::TranslateX, tx);
            self.last_scroll_tx = tx;
        }
    }

    pub fn sync(
        &mut self,
        ctx: &mut UiContext<'_>,
        columns: &[ColumnSpec],
        scroll_col_widths: &[f32],
        visible_cols: VisibleCols,
        table_width: f32,
        sort: Option<TableSortState>,
    ) -> u64 {
        self.sort_shared.borrow_mut().sort = sort;
        let mut rebuilds = 0u64;
        let frozen_n = self.frozen_leading_cols.min(columns.len());

        if let Some(fp) = self.frozen_pane {
            let fw =
                compute_frozen_width(columns, frozen_n, table_width, self.padding_x, self.col_gap);
            if (self.last_frozen_w - fw).abs() > 0.1 {
                self.last_frozen_w = fw;
                let fp_lay = if fw > 0.0 {
                    row_c(self.col_gap)
                        .width(px(fw))
                        .height_percent(1.0)
                        .padding(LogicalEdges::xy(px(self.padding_x), px(0.0)))
                        .flex_shrink(0.0)
                        .overflow_hidden()
                } else {
                    ls().display_none()
                };
                let _ = ctx.window.set_layout_style(fp, fp_lay);
                if let Some(fd) = self.frozen_divider {
                    let fd_lay = if fw > 0.0 {
                        ls().width(px(1.0)).height_percent(1.0).flex_shrink(0.0)
                    } else {
                        ls().display_none()
                    };
                    let _ = ctx.window.set_layout_style(fd, fd_lay);
                }
            }

            while self.frozen_cells.len() < frozen_n {
                let col = &columns[self.frozen_cells.len()];
                let cell = HeaderCellSlot::mount(
                    ctx,
                    fp,
                    header_cell_layout(col, None),
                    col.align,
                    Rc::clone(&self.sort_shared),
                );
                self.frozen_cells.push(cell);
                rebuilds = rebuilds.saturating_add(1);
            }
            for (idx, cell) in self.frozen_cells.iter_mut().enumerate() {
                if let Some(col) = columns.get(idx).filter(|_| idx < frozen_n) {
                    let vis = col.is_visible_at(table_width);
                    let active_sort = sort.filter(|s| s.column_id == col.id).map(|s| s.direction);
                    cell.sync_cell(ctx.window, &ctx.theme, col, None, vis, active_sort);
                } else {
                    let dummy = ColumnSpec::fixed("", "", 16.0);
                    cell.sync_cell(ctx.window, &ctx.theme, &dummy, None, false, None);
                }
            }
        }

        let scroll_cols = &columns[frozen_n..];
        let use_virtual = self.horizontal_virtualized && !scroll_col_widths.is_empty();
        let (win_start, win_count) = if use_virtual {
            let start = visible_cols.start.min(scroll_cols.len());
            let count = visible_cols
                .count
                .min(scroll_cols.len().saturating_sub(start))
                .min(MAX_TABLE_COL_SLOTS);
            (start, count)
        } else {
            (0, scroll_cols.len().min(MAX_TABLE_COL_SLOTS))
        };

        while self.scroll_cells.len() < win_count {
            let col = &scroll_cols[win_start + self.scroll_cells.len()];
            let cell = HeaderCellSlot::mount(
                ctx,
                self.scroll_track,
                header_cell_layout(col, None),
                col.align,
                Rc::clone(&self.sort_shared),
            );
            self.scroll_cells.push(cell);
            rebuilds = rebuilds.saturating_add(1);
        }

        for (slot_idx, cell) in self.scroll_cells.iter_mut().enumerate() {
            if slot_idx < win_count {
                let col_idx = win_start + slot_idx;
                let col = &scroll_cols[col_idx];
                let vis = col.is_visible_at(table_width);
                let fixed_w = if use_virtual {
                    scroll_col_widths.get(col_idx).copied().filter(|&w| w > 0.0)
                } else {
                    None
                };
                let active_sort = sort.filter(|s| s.column_id == col.id).map(|s| s.direction);
                cell.sync_cell(ctx.window, &ctx.theme, col, fixed_w, vis, active_sort);
            } else {
                let dummy = ColumnSpec::fixed("", "", 16.0);
                cell.sync_cell(ctx.window, &ctx.theme, &dummy, None, false, None);
            }
        }

        if self.horizontal_virtualized || self.frozen_leading_cols > 0 {
            self.set_scroll_x_motion(ctx.window, visible_cols.sub_x);
        }
        rebuilds
    }

    pub fn set_frozen_leading_cols(&mut self, frozen_leading_cols: usize) {
        self.frozen_leading_cols = frozen_leading_cols;
    }

    pub fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        if let Some(fd) = self.frozen_divider
            && window.is_alive(fd)
        {
            let _ = window.set_visual_style(fd, bg_vis(theme.palette.divider, px(0.0)));
        }
        for cell in &mut self.frozen_cells {
            cell.sync_theme(window, theme);
        }
        for cell in &mut self.scroll_cells {
            cell.sync_theme(window, theme);
        }
    }
}

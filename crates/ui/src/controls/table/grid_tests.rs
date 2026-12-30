use std::{cell::RefCell, rc::Rc, sync::Arc};

use smol_str::format_smolstr;

use crate::{
    app::Window,
    context::{UiContext, WindowBackdropRoot},
    controls::{
        table::{
            grid::{PinnedSummarySlot, Table, TableConfig},
            spec::{
                ColumnAlign, ColumnSpec, SortCycle, SortDirection, TableBreakpoints, TableSortState,
            },
            text_cells::{NumericCell, NumericCellHandle, TextCell, TextCellHandle},
        },
        virtual_list::{
            HoverOverlay, ListOverlayState, RowBindMeta, RowSlot, RowSlotHost, VisibleCols,
        },
    },
    event::{InputKind, Modifiers, PointerButton, ScrollDelta, ScrollPhase},
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    style::LayoutStyle,
    theme::{TextRole, Theme},
    tree::NodeId,
};

struct DualRowSlot {
    frozen_label: TextCellHandle,
    scroll_cells: Vec<NumericCellHandle>,
    scroll_host: NodeId,
    theme_syncs: usize,
}

impl RowSlot for DualRowSlot {
    type Item<'a> = (usize, usize);
    type Context<'a> = usize;

    fn mount_slot(ctx: &mut UiContext<'_>, host: RowSlotHost) -> Self {
        let p = ctx.theme.palette;
        let f_parent = host.frozen_node.unwrap_or(host.row_node);
        let frozen_label = TextCell::new(TextRole::Body, p.text_primary)
            .layout(LayoutStyle::default().width(px(80.0)).flex_shrink(0.0))
            .mount(ctx, f_parent, "");
        Self {
            frozen_label,
            scroll_cells: Vec::new(),
            scroll_host: host.row_node,
            theme_syncs: 0,
        }
    }

    fn bind_slot(
        &mut self,
        ctx: &mut UiContext<'_>,
        meta: &RowBindMeta,
        item: Self::Item<'_>,
        user: &mut Self::Context<'_>,
    ) {
        *user += 1;
        let _ = self
            .frozen_label
            .set_text(ctx.window, format_smolstr!("R{}", item.0).as_str());
        let needed = meta.visible_cols.count.max(1);
        while self.scroll_cells.len() < needed {
            let c = NumericCell::new(ctx.theme.palette.text_secondary)
                .layout(LayoutStyle::default().width(px(72.0)).flex_shrink(0.0))
                .mount(ctx, self.scroll_host, "");
            self.scroll_cells.push(c);
        }
        for (i, cell) in self
            .scroll_cells
            .iter_mut()
            .enumerate()
            .take(meta.visible_cols.count)
        {
            let col_idx = meta.visible_cols.start + i;
            let _ = cell.set_text(
                ctx.window,
                format_smolstr!("{}.{}", item.0, col_idx).as_str(),
            );
        }
    }

    fn deactivate_slot(&mut self, _window: &mut Window) {}

    fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        self.theme_syncs += 1;
        self.frozen_label
            .sync_theme(window, theme, theme.palette.text_primary);
        for c in &mut self.scroll_cells {
            c.sync_theme(window, theme, theme.palette.text_secondary);
        }
    }
}

struct DemoSummary {
    frozen_txt: TextCellHandle,
    scroll_txt: NumericCellHandle,
    binds: usize,
}

impl PinnedSummarySlot for DemoSummary {
    type Summary<'a> = (&'a str, &'a str);

    fn mount_summary(ctx: &mut UiContext<'_>, frozen_host: NodeId, scroll_host: NodeId) -> Self {
        let p = ctx.theme.palette;
        let frozen_txt = TextCell::new(TextRole::PanelTitle, p.text_primary)
            .layout(LayoutStyle::default().width(px(80.0)).flex_shrink(0.0))
            .mount(ctx, frozen_host, "Total");
        let scroll_txt = NumericCell::new(p.market_up)
            .layout(LayoutStyle::default().width(px(90.0)).flex_shrink(0.0))
            .mount(ctx, scroll_host, "0");
        Self {
            frozen_txt,
            scroll_txt,
            binds: 0,
        }
    }

    fn bind_summary(
        &mut self,
        ctx: &mut UiContext<'_>,
        _visible_cols: VisibleCols,
        _cols_window_changed: bool,
        data: Self::Summary<'_>,
    ) {
        self.binds += 1;
        let _ = self.frozen_txt.set_text(ctx.window, data.0);
        let _ = self.scroll_txt.set_text(ctx.window, data.1);
    }

    fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        self.frozen_txt
            .sync_theme(window, theme, theme.palette.text_primary);
        self.scroll_txt
            .sync_theme(window, theme, theme.palette.market_up);
    }
}

#[test]
fn dual_pane_table_frozen_scroll_summary_collapse_and_breakpoints() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "dual-table",
            LogicalSize::new(px(460.0), px(380.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();

    let mut cols = vec![
        ColumnSpec::fixed("date", "Date", 80.0).sortable(true),
        ColumnSpec::fixed("net", "Net", 72.0)
            .align(ColumnAlign::End)
            .sortable(true),
    ];
    for i in 0..10 {
        cols.push(
            ColumnSpec::fixed("etf", format_smolstr!("ETF{i}"), 72.0).align(ColumnAlign::End),
        );
    }

    let scroll_x_log = Rc::new(RefCell::new(Vec::<f32>::new()));
    let sxl = Rc::clone(&scroll_x_log);
    let mut table = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        let cfg = TableConfig::<u64>::new("Ledger", cols.clone())
            .frozen_leading_cols(1)
            .horizontal_scroll(true)
            .row_height(26.0)
            .header_height(24.0)
            .show_header(true)
            .summary_height(28.0)
            .summary_collapse_below(320.0)
            .breakpoints(TableBreakpoints {
                compact_below: Some(400.0),
                compact_row_height: Some(22.0),
            })
            .overscan(2)
            .col_overscan(1)
            .separators(true)
            .hover_overlay(HoverOverlay::SingleRow)
            .sort_cycle(SortCycle::ToggleDescAsc)
            .sort(Some(TableSortState {
                column_id: "date",
                direction: SortDirection::Desc,
            }))
            .padding_x(8.0)
            .col_gap(4.0)
            .on_sort(|_, _| {})
            .on_click(|_, _, _| {})
            .on_context_menu(|_, _, _| {})
            .on_hover(|_| {})
            .on_scroll(|_| {})
            .on_scroll_x(move |x| sxl.borrow_mut().push(x))
            .on_activate(|_, _| {});
        Table::<u64, DualRowSlot, DemoSummary>::mount(&mut ctx, root, cfg)
    };
    let _ = app.step_window(wid, 16.0).expect("init");

    let keys: Vec<u64> = (0..40).collect();
    let heights: Vec<f32> = (0..40)
        .map(|i| if i % 5 == 0 { 32.0 } else { 26.0 })
        .collect();
    let mut binds = 0usize;
    {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        table.sync_rows(&mut ctx, &keys, |i| (i, i), &mut binds);
        table.sync_summary(&mut ctx, ("All", "+420M"));
        assert!(!table.is_summary_collapsed());
        assert!(!table.is_compact());
        assert!(table.header_node().is_some());
        assert!(table.summary_node().is_some());
        assert!(ctx.window.is_alive(table.root()));
        assert!(ctx.window.is_alive(table.list_root()));
        assert!(ctx.window.is_alive(table.rows_layer()));
        assert!(table.max_scroll_x() > 0.0);
        assert!(table.max_scroll_y() > 0.0);
        assert_eq!(table.row_count(), 40);
        assert!(!table.visible_range().is_empty());
        assert!(table.is_vertical_scrollbar_visible());
        assert!(table.is_horizontal_scrollbar_visible());
        assert!(table.row_node_for_key(&0).is_some());
        assert!(table.row_node_for_visible(0).is_some());
        assert!(table.slot_for_key(&0).is_some());
        assert!(table.slot_for_key_mut(&0).is_some());
        assert!(table.slot_for_visible(0).is_some());
        let mut vis_count = 0usize;
        table.for_each_visible_slot_mut(|_, _| vis_count += 1);
        assert!(vis_count > 0);
        let mut all_count = 0usize;
        table.for_each_slot_mut(|_| all_count += 1);
        assert!(all_count >= vis_count);

        assert!(table.scroll_x_by(ctx.window, 24.0));
        assert!(!table.scroll_x_by(ctx.window, f32::NAN));
        assert!(table.scroll_x() > 0.0);
        assert!(table.visible_cols().count > 0);
        assert!(table.set_scroll_y(ctx.window, 12.0));
        assert!(table.sync_scroll_motion_only(ctx.window));
        assert!(table.scroll_to_index(ctx.window, 30));
        assert!(table.scroll_to_key(ctx.window, &0));
        table.set_active_key(ctx.window, Some(2));
        assert_eq!(table.active_key(), Some(2));
        let _ = table.viewport_rect(ctx.window);

        table.set_sort(
            &mut ctx,
            Some(TableSortState {
                column_id: "net",
                direction: SortDirection::Asc,
            }),
        );
        table.set_sort(
            &mut ctx,
            Some(TableSortState {
                column_id: "net",
                direction: SortDirection::Asc,
            }),
        );
        table.sync_rows_variable(&mut ctx, &keys, &heights, |i| (i, i), &mut binds);
        table.set_columns(&mut ctx, cols.clone(), 1);
        table.set_overlay_state(ctx.window, ListOverlayState::Loading);
        table.set_overlay_state(ctx.window, ListOverlayState::Ready);
        table.sync_theme(ctx.window, &theme);
    }
    let _ = app.step_window(wid, 16.0).expect("scrolled");

    app.inject_input(
        wid,
        InputKind::Scroll {
            position: LogicalPoint::new(px(200.0), px(200.0)),
            delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(30.0))),
            phase: ScrollPhase::Update,
            modifiers: Modifiers::SHIFT,
        },
    );
    app.inject_input(
        wid,
        InputKind::Scroll {
            position: LogicalPoint::new(px(200.0), px(200.0)),
            delta: ScrollDelta::Pixels(LogicalPoint::new(px(20.0), px(0.0))),
            phase: ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 16.0).expect("wheel-x");
    assert!(!scroll_x_log.borrow().is_empty());

    app.resize_window(
        wid,
        LogicalSize::new(px(360.0), px(260.0)),
        ScaleFactor::ONE,
    );
    let _ = app.step_window(wid, 16.0).expect("resized");
    {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        table.sync_rows(&mut ctx, &keys, |i| (i, i), &mut binds);
        table.sync_summary(&mut ctx, ("All", "+420M"));
        assert!(table.is_summary_collapsed());
        assert!(table.is_compact());
        assert!(table.stats().responsive_tier_switches >= 1);
    }

    app.resize_window(
        wid,
        LogicalSize::new(px(480.0), px(380.0)),
        ScaleFactor::ONE,
    );
    let _ = app.step_window(wid, 16.0).expect("restored");
    {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        table.set_columns(&mut ctx, cols.clone(), 0);
        table.set_columns(&mut ctx, cols.clone(), 2);
        table.sync_rows(&mut ctx, &keys, |i| (i, i), &mut binds);
        table.sync_summary(&mut ctx, ("All", "+420M"));
        assert!(!table.is_summary_collapsed());
        let _ = table.set_scroll_x(ctx.window, f32::NAN);
        let _ = table.set_scroll_x(ctx.window, 0.0);
        assert!(!table.set_scroll_x(ctx.window, 0.0));
    }
    let _ = app.step_window(wid, 16.0).expect("sync-sb");

    let body_r = app
        .window(wid)
        .expect("w")
        .node_screen_rect(table.list_root());
    let sb_y = body_r.origin.y.0 + body_r.size.height.0 - 4.0;
    let sb_x0 = body_r.origin.x.0 + 18.0;
    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(sb_x0), px(sb_y)),
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 16.0).expect("sb-hover");
    app.inject_input(
        wid,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(sb_x0), px(sb_y)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(sb_x0 + 90.0), px(sb_y)),
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        wid,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(sb_x0 + 90.0), px(sb_y)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 16.0).expect("sb-drag");
    assert!(table.scroll_x() > 0.0);
}

#[test]
fn unit_summary_and_headerless_1d_table() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "unit-table",
            LogicalSize::new(px(320.0), px(200.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let cols = vec![ColumnSpec::flex("a", "A", 1.0)];
    let mut table = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        let cfg = TableConfig::<u64>::new("Simple", cols)
            .show_header(false)
            .summary_height(20.0);
        Table::<u64, DualRowSlot, ()>::mount(&mut ctx, root, cfg)
    };
    let _ = app.step_window(wid, 16.0).expect("init");
    {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let mut binds = 0usize;
        table.sync_rows(&mut ctx, &[1, 2], |i| (i, i), &mut binds);
        let mounts_before = table.stats().list.slot_mounts;
        let binds_before = binds;
        table.rebind_visible(&mut ctx, |i| (i, i + 10), &mut binds);
        assert!(binds > binds_before);
        assert_eq!(table.stats().list.slot_mounts, mounts_before);
        table.sync_rows(&mut ctx, &[], |i| (i, i), &mut binds);
        let binds_empty = binds;
        table.rebind_visible(&mut ctx, |i| (i, i), &mut binds);
        assert_eq!(binds, binds_empty);
        table.sync_summary(&mut ctx, ());
        table.sync_theme(ctx.window, &theme);
        assert!(table.header_node().is_none());
    }
}

use std::{cell::RefCell, rc::Rc, sync::Arc};

use crate::{
    context::{UiContext, WindowBackdropRoot},
    controls::{
        table::{
            header::{TableHeaderConfig, TableHeaderHandle},
            spec::{ColumnAlign, ColumnSpec, SortCycle, SortDirection, TableSortState},
        },
        virtual_list::VisibleCols,
    },
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalSize, ScaleFactor, px},
    style::LayoutStyle,
    theme::Theme,
};

#[test]
fn table_header_1d_and_dual_pane_sort_cycle_and_theme() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "hdr-test",
            LogicalSize::new(px(520.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();

    let cols = vec![
        ColumnSpec::fixed("sym", "Symbol", 90.0).sortable(true),
        ColumnSpec::fixed("px", "Price", 80.0)
            .align(ColumnAlign::End)
            .sortable(true),
        ColumnSpec::flex("vol", "Volume", 1.0)
            .align(ColumnAlign::Center)
            .min_table_width(400.0),
    ];
    let sort_log: Rc<RefCell<Vec<(&'static str, Option<SortDirection>)>>> =
        Rc::new(RefCell::new(Vec::new()));
    let sl = Rc::clone(&sort_log);

    let (mut h_1d, mut h_2d) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        let h_1d = TableHeaderHandle::mount(
            &mut ctx,
            root,
            TableHeaderConfig {
                columns: cols.clone(),
                frozen_leading_cols: 0,
                height: 24.0,
                padding_x: 8.0,
                col_gap: 6.0,
                sort_cycle: SortCycle::TriStateWithReset,
                sort: Some(TableSortState {
                    column_id: "sym",
                    direction: SortDirection::Desc,
                }),
                horizontal_virtualized: false,
                on_sort: Some(Rc::new(RefCell::new(move |id, dir| {
                    sl.borrow_mut().push((id, dir));
                }))),
            },
        );
        let h_2d = TableHeaderHandle::mount(
            &mut ctx,
            root,
            TableHeaderConfig {
                columns: cols.clone(),
                frozen_leading_cols: 1,
                height: f32::NAN,
                padding_x: -1.0,
                col_gap: -1.0,
                sort_cycle: SortCycle::ToggleDescAsc,
                sort: None,
                horizontal_virtualized: true,
                on_sort: None,
            },
        );
        (h_1d, h_2d)
    };
    let _ = app.step_window(wid, 16.0).expect("layout");

    assert!(h_1d.frozen_pane().is_none());
    assert!(h_2d.frozen_pane().is_some());
    assert!(app.window(wid).expect("w").is_alive(h_1d.root()));
    assert!(app.window(wid).expect("w").is_alive(h_1d.scroll_track()));

    let first_hdr_cell = app.window(wid).expect("w").children(h_1d.scroll_track())[0];
    let r = app.window(wid).expect("w").node_screen_rect(first_hdr_cell);
    let cx = r.origin.x.0 + r.size.width.0 * 0.5;
    let cy = r.origin.y.0 + r.size.height.0 * 0.5;
    app.click(wid, cx, cy);
    app.click(wid, cx, cy);
    assert_eq!(
        *sort_log.borrow(),
        vec![("sym", Some(SortDirection::Asc)), ("sym", None)]
    );

    {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let _ = h_1d.sync(
            &mut ctx,
            &cols,
            &[],
            VisibleCols {
                start: 0,
                count: 3,
                sub_x: 0.0,
            },
            320.0,
            Some(TableSortState {
                column_id: "px",
                direction: SortDirection::Asc,
            }),
        );
        let _ = h_2d.sync(
            &mut ctx,
            &cols,
            &[80.0, 120.0],
            VisibleCols {
                start: 0,
                count: 2,
                sub_x: 18.0,
            },
            520.0,
            Some(TableSortState {
                column_id: "sym",
                direction: SortDirection::Desc,
            }),
        );
        h_2d.set_scroll_x_motion(ctx.window, f32::NAN);
        h_2d.set_frozen_leading_cols(0);
        let _ = h_2d.sync(
            &mut ctx,
            &cols[..1],
            &[90.0],
            VisibleCols {
                start: 0,
                count: 1,
                sub_x: 0.0,
            },
            520.0,
            None,
        );
        h_1d.sync_theme(ctx.window, &theme);
        h_2d.sync_theme(ctx.window, &theme);
    }
    let _ = app.step_window(wid, 16.0).expect("done");
}

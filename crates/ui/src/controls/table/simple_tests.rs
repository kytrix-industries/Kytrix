use std::sync::Arc;

use crate::{
    context::{UiContext, WindowBackdropRoot},
    controls::{
        feedback::BadgeTone,
        table::{
            grid::TableConfig,
            simple::{SimpleCell, SimpleTable},
            spec::{ColumnAlign, ColumnSpec, SortDirection, TableSortState},
        },
        virtual_list::ListOverlayState,
    },
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalSize, ScaleFactor, px},
    style::LayoutStyle,
    theme::Theme,
};

#[test]
fn simple_table_mounts_binds_sorts_and_switches_cell_kinds() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "simple-table",
            LogicalSize::new(px(460.0), px(220.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();

    let cols = vec![
        ColumnSpec::flex("name", "Name", 1.2).sortable(true),
        ColumnSpec::fixed("price", "Price", 90.0)
            .align(ColumnAlign::End)
            .sortable(true),
        ColumnSpec::fixed("status", "Status", 80.0)
            .align(ColumnAlign::Center)
            .min_table_width(380.0),
    ];

    let mut tbl = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        SimpleTable::<u64>::mount(
            &mut ctx,
            root,
            TableConfig::new("Demo", cols.clone())
                .padding_x(12.0)
                .col_gap(10.0),
        )
    };
    let _ = app.step_window(wid, 16.0).expect("init");

    let rows_a: Vec<Vec<SimpleCell>> = (0..20)
        .map(|i| {
            vec![
                if i % 2 == 0 {
                    SimpleCell::text(format!("Asset {i}"))
                } else {
                    SimpleCell::text_colored(format!("Asset {i}"), theme.palette.accent)
                },
                if i % 2 == 0 {
                    SimpleCell::numeric("100.25")
                } else {
                    SimpleCell::numeric_colored("99.5000", theme.palette.market_up, true)
                },
                SimpleCell::badge("LIVE", BadgeTone::Success),
            ]
        })
        .collect();
    let keys: Vec<u64> = (0..20).collect();

    {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        assert!(ctx.window.is_alive(tbl.root()));
        assert!(tbl.header_node().is_some());
        assert!(ctx.window.is_alive(tbl.list_root()));

        tbl.sync_rows(&mut ctx, &keys, |i| rows_a[i].as_slice());
        assert!(tbl.set_scroll_y(ctx.window, 40.0));
        assert!(tbl.scroll_y() > 0.0);
        tbl.set_sort(
            &mut ctx,
            Some(TableSortState {
                column_id: "price",
                direction: SortDirection::Desc,
            }),
        );
        let alt_rows: Vec<Vec<SimpleCell>> = (0..5)
            .map(|_| {
                vec![
                    SimpleCell::badge("ALT", BadgeTone::Warning),
                    SimpleCell::text("text-now"),
                    SimpleCell::numeric("1.0"),
                ]
            })
            .collect();
        tbl.sync_rows(&mut ctx, &keys[..5], |i| alt_rows[i].as_slice());
        tbl.set_columns(&mut ctx, cols[..2].to_vec());
        tbl.set_overlay_state(ctx.window, ListOverlayState::Loading);
        tbl.set_overlay_state(ctx.window, ListOverlayState::Ready);
        tbl.sync_theme(ctx.window, &theme);
        assert!(tbl.stats().list.slot_mounts > 0);
    }
    let _ = app.step_window(wid, 16.0).expect("after");

    app.resize_window(
        wid,
        LogicalSize::new(px(320.0), px(220.0)),
        ScaleFactor::ONE,
    );
    let _ = app.step_window(wid, 16.0).expect("narrow");
    {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        tbl.set_columns(&mut ctx, cols);
        tbl.sync_rows(&mut ctx, &keys[..4], |i| rows_a[i].as_slice());
        tbl.sync_rows(&mut ctx, &keys[..4], |i| &rows_a[i][..1]);
    }
    let _ = app.step_window(wid, 16.0).expect("narrow-sync");

    app.resize_window(
        wid,
        LogicalSize::new(px(460.0), px(220.0)),
        ScaleFactor::ONE,
    );
    let _ = app.step_window(wid, 16.0).expect("wide-again");
    {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        tbl.sync_rows(&mut ctx, &keys[..4], |i| rows_a[i].as_slice());
    }
}

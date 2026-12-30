use crate::{
    controls::table::spec::{
        ColumnAlign, ColumnSpec, ColumnWidth, MAX_TABLE_COL_SLOTS, SortCycle, SortDirection,
        TableBreakpoints, apply_column_layout, compute_frozen_width, resolve_horizontal_window,
        resolve_scrollable_col_widths, sanitize_col_width,
    },
    style::LayoutStyle,
    text::shaper::TextAlign,
};

#[test]
fn table_spec_sort_cycle_columns_breakpoints_and_horizontal_window() {
    assert_eq!(
        SortCycle::ToggleDescAsc.next(None),
        Some(SortDirection::Desc)
    );
    assert_eq!(
        SortCycle::ToggleDescAsc.next(Some(SortDirection::Desc)),
        Some(SortDirection::Asc)
    );
    assert_eq!(
        SortCycle::ToggleDescAsc.next(Some(SortDirection::Asc)),
        Some(SortDirection::Desc)
    );
    assert_eq!(
        SortCycle::TriStateWithReset.next(None),
        Some(SortDirection::Desc)
    );
    assert_eq!(
        SortCycle::TriStateWithReset.next(Some(SortDirection::Desc)),
        Some(SortDirection::Asc)
    );
    assert_eq!(
        SortCycle::TriStateWithReset.next(Some(SortDirection::Asc)),
        None
    );

    assert_eq!(ColumnAlign::Start.to_text_align(), TextAlign::Start);
    assert_eq!(ColumnAlign::Center.to_text_align(), TextAlign::Center);
    assert_eq!(ColumnAlign::End.to_text_align(), TextAlign::End);

    let cols = vec![
        ColumnSpec::fixed("date", "Date", 90.0)
            .align(ColumnAlign::Start)
            .sortable(true),
        ColumnSpec::fixed("total", "Total", 80.0).align(ColumnAlign::End),
        ColumnSpec::flex("flex", "Flex", 1.5)
            .align(ColumnAlign::Center)
            .min_table_width(500.0),
        ColumnSpec::new("bad", "Bad", ColumnWidth::Flex(f32::NAN)).min_table_width(f32::NAN),
    ];
    assert!(cols[0].is_visible_at(320.0));
    assert!(!cols[2].is_visible_at(400.0));
    assert!(cols[2].is_visible_at(600.0));
    assert!(cols[3].is_visible_at(100.0));
    let _ = apply_column_layout(&cols[0], LayoutStyle::default());
    let _ = apply_column_layout(&cols[1], LayoutStyle::default());
    let _ = apply_column_layout(&cols[2], LayoutStyle::default());
    let _ = apply_column_layout(&cols[3], LayoutStyle::default());
    assert_eq!(sanitize_col_width(f32::NAN), 16.0);
    assert_eq!(sanitize_col_width(4.0), 16.0);
    assert_eq!(sanitize_col_width(120.0), 120.0);

    let bp = TableBreakpoints {
        compact_below: Some(480.0),
        compact_row_height: Some(22.0),
    };
    assert!(bp.is_compact(400.0));
    assert!(!bp.is_compact(600.0));
    assert!(!TableBreakpoints::default().is_compact(200.0));
    assert_eq!(bp.row_height_for(28.0, 400.0), 22.0);
    assert_eq!(bp.row_height_for(28.0, 600.0), 28.0);
    assert_eq!(bp.row_height_for(f32::NAN, 600.0), 28.0);

    assert_eq!(compute_frozen_width(&cols, 0, 800.0, 8.0, 6.0), 0.0);
    let fw = compute_frozen_width(&cols, 2, 800.0, 8.0, 6.0);
    assert!((fw - (90.0 + 80.0 + 6.0 + 16.0)).abs() < 0.01);
    assert_eq!(compute_frozen_width(&cols[2..3], 1, 300.0, -1.0, -1.0), 0.0);
    assert!(compute_frozen_width(&cols[2..3], 1, 600.0, 0.0, 0.0) > 0.0);

    let mut widths = Vec::new();
    let total = resolve_scrollable_col_widths(&cols, 1, 400.0, &mut widths);
    assert_eq!(widths.len(), 3);
    assert_eq!(widths[1], 0.0);
    assert!(total > 0.0);

    let (empty_vis, empty_tot) = resolve_horizontal_window(&[], 0.0, 200.0, 1);
    assert_eq!(empty_vis.count, 0);
    assert_eq!(empty_tot, 0.0);

    let many = vec![60.0_f32; 80];
    let (z_vis, z_tot) = resolve_horizontal_window(&many, f32::NAN, 0.0, 2);
    assert_eq!(z_vis.count, MAX_TABLE_COL_SLOTS);
    assert_eq!(z_tot, 4800.0);

    let (mid_vis, _) = resolve_horizontal_window(&many, 620.0, 200.0, 1);
    assert!(mid_vis.start > 0);
    assert!(mid_vis.count > 0 && mid_vis.count <= MAX_TABLE_COL_SLOTS);
    assert!(mid_vis.sub_x >= 0.0);

    let (end_vis, _) = resolve_horizontal_window(&many, 10_000.0, 200.0, 1);
    assert!(end_vis.start + end_vis.count <= many.len());

    let (zero_col_vis, _) = resolve_horizontal_window(&[0.0, 0.0], 0.0, 100.0, 1);
    assert_eq!(zero_col_vis.count, 2);
}

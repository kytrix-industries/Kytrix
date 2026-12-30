use std::sync::Arc;

use smol_str::SmolStr;

use crate::{
    context::{UiContext, WindowBackdropRoot},
    controls::plot::{
        end_pills::{EndPillItem, EndPillsHandle, resolve_pill_positions},
        scale::PlotRect,
    },
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalSize, ScaleFactor, px},
    style::LayoutStyle,
    theme::Theme,
};

#[test]
fn resolve_pill_positions_separates_collisions_and_handles_tight_bounds() {
    let rect = PlotRect::new(0.0, 0.0, 60.0, 200.0);
    assert!(resolve_pill_positions(rect, &[], 18.0, 2.0).is_empty());

    let clustered = resolve_pill_positions(rect, &[100.0, 100.0, 100.0, 100.0], 18.0, 2.0);
    assert_eq!(clustered.len(), 4);
    for w in clustered.windows(2) {
        assert!(w[1] - w[0] >= 19.9);
    }
    assert!(clustered.iter().all(|&y| (9.0..=191.0).contains(&y)));

    let crowded = resolve_pill_positions(
        PlotRect::new(0.0, 0.0, 60.0, 50.0),
        &[10.0, 12.0, 14.0, 16.0, 18.0],
        18.0,
        2.0,
    );
    assert_eq!(crowded.len(), 5);
    assert!(
        crowded
            .iter()
            .all(|&y| y.is_finite() && (9.0..=41.0).contains(&y))
    );

    let edge = resolve_pill_positions(
        PlotRect::new(0.0, 10.0, 60.0, 0.0),
        &[f32::NAN, 500.0, -50.0],
        0.0,
        -1.0,
    );
    assert_eq!(edge.len(), 3);
    assert!(edge.iter().all(|y| y.is_finite()));
}

#[test]
fn end_pills_handle_syncs_positions_colors_hides_and_theme() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "end-pills",
            LogicalSize::new(px(120.0), px(220.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();

    let (axis_host, mut pills) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        let host = ctx.mount_box(
            root,
            LayoutStyle::default().size(px(64.0), px(200.0)).relative(),
            Default::default(),
        );
        let pills = EndPillsHandle::mount(&mut ctx, host, 4);
        (host, pills)
    };
    let _ = app.step_window(wid, 16.0).expect("init");
    assert_eq!(pills.visible_count(), 0);

    let rect = PlotRect::new(0.0, 0.0, 64.0, 200.0);
    let items = [
        EndPillItem {
            y_px: 100.0,
            label: SmolStr::new_static("52%"),
            color: theme.palette.chart_series[0],
        },
        EndPillItem {
            y_px: 101.0,
            label: SmolStr::new_static("48%"),
            color: theme.palette.window_backdrop,
        },
    ];
    {
        let w = app.window_mut(wid).expect("w");
        pills.sync(w, rect, &items);
    }
    let out = app.step_window(wid, 16.0).expect("sync");
    assert!(!out.did_layout);
    assert_eq!(pills.visible_count(), 2);

    {
        let w = app.window_mut(wid).expect("w");
        pills.sync(w, rect, &items[..1]);
    }
    assert_eq!(pills.visible_count(), 1);

    {
        let w = app.window_mut(wid).expect("w");
        pills.sync_theme(w, &theme);
        pills.hide_all(w);
        assert_eq!(pills.visible_count(), 0);
        w.remove_node(axis_host);
        pills.sync(w, rect, &items);
        pills.hide_all(w);
        pills.sync_theme(w, &theme);
    }
}

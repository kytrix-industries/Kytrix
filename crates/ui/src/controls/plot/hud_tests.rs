use std::sync::Arc;

use crate::{
    context::{UiContext, WindowBackdropRoot},
    controls::plot::{
        frame::{PlotFrame, PlotFrameConfig},
        hud::{PlotBucketReadout, PlotHudHandle, PlotPointerInput, PlotSnapDot},
    },
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalSize, ScaleFactor, px},
    style::LayoutStyle,
    theme::Theme,
};

#[test]
fn plot_hud_separates_intrabucket_motion_from_crossbucket_paint() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "plot-hud",
            LogicalSize::new(px(560.0), px(300.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();

    let (frame, mut hud) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        let frame = PlotFrame::mount(
            &mut ctx,
            root,
            PlotFrameConfig::new("HUD Plot")
                .left_axis_width(Some(50.0))
                .right_axis_width(Some(54.0))
                .x_axis_height(24.0),
        );
        let hud = PlotHudHandle::mount(
            &mut ctx,
            frame.plot_host(),
            frame.left_axis_node(),
            frame.right_axis_node(),
            frame.x_axis_node(),
            4,
        );
        (frame, hud)
    };
    let _ = app.step_window(wid, 16.0).expect("init");
    assert!(!hud.is_visible());

    let rect = frame.plot_rect(app.window(wid).expect("w"));
    let dots_a = [
        PlotSnapDot {
            x_px: 100.0,
            y_px: 60.0,
            color: theme.palette.chart_series[0],
        },
        PlotSnapDot {
            x_px: 100.0,
            y_px: 110.0,
            color: theme.palette.chart_series[1],
        },
    ];
    {
        let w = app.window_mut(wid).expect("w");
        hud.update_pointer_motion(
            w,
            PlotPointerInput {
                plot_rect: rect,
                x_px: 100.0,
                y_px: Some(80.0),
                dots: &dots_a,
                x_pill_x_px: Some(100.0),
                left_pill_y_px: Some(60.0),
                right_pill_y_px: Some(110.0),
            },
        );
        hud.update_bucket_text(
            w,
            PlotBucketReadout {
                x_label: Some("12:00"),
                left_label: Some("100.0"),
                left_bg: Some(theme.palette.accent),
                right_label: Some("52.4%"),
                right_bg: Some(theme.palette.market_up),
            },
        );
    }
    let first_bucket = app.step_window(wid, 16.0).expect("first bucket");
    assert!(!first_bucket.did_layout);
    assert!(hud.is_visible());

    let dots_intra = [
        PlotSnapDot {
            x_px: 104.0,
            y_px: 62.0,
            color: theme.palette.chart_series[0],
        },
        PlotSnapDot {
            x_px: 104.0,
            y_px: 112.0,
            color: theme.palette.chart_series[1],
        },
    ];
    {
        let w = app.window_mut(wid).expect("w");
        hud.update_pointer_motion(
            w,
            PlotPointerInput {
                plot_rect: rect,
                x_px: 104.0,
                y_px: Some(84.0),
                dots: &dots_intra,
                x_pill_x_px: Some(104.0),
                left_pill_y_px: Some(62.0),
                right_pill_y_px: Some(112.0),
            },
        );
    }
    let intra = app.step_window(wid, 16.0).expect("intra-bucket motion");
    assert!(!intra.did_layout);
    assert!(!intra.did_paint);
    assert!(intra.motion_only_update);

    {
        let w = app.window_mut(wid).expect("w");
        hud.update_bucket_text(
            w,
            PlotBucketReadout {
                x_label: Some("12:05"),
                left_label: Some("102.5"),
                left_bg: None,
                right_label: Some("54.1%"),
                right_bg: Some(theme.palette.market_down),
            },
        );
    }
    let cross = app.step_window(wid, 16.0).expect("cross-bucket text");
    assert!(!cross.did_layout);

    {
        let w = app.window_mut(wid).expect("w");
        hud.update_pointer_motion(
            w,
            PlotPointerInput {
                plot_rect: rect,
                x_px: 120.0,
                y_px: None,
                dots: &dots_intra[..1],
                x_pill_x_px: None,
                left_pill_y_px: None,
                right_pill_y_px: Some(90.0),
            },
        );
    }
    let partial = app.step_window(wid, 16.0).expect("partial");
    assert!(!partial.did_layout);
    assert!(!partial.did_paint);

    {
        let w = app.window_mut(wid).expect("w");
        hud.hide(w);
    }
    let hidden = app.step_window(wid, 16.0).expect("hide");
    assert!(!hidden.did_layout);
    assert!(!hidden.did_paint);
    assert!(!hud.is_visible());

    {
        let w = app.window_mut(wid).expect("w");
        hud.update_pointer_motion(
            w,
            PlotPointerInput {
                plot_rect: rect,
                x_px: f32::NAN,
                y_px: None,
                dots: &[],
                x_pill_x_px: None,
                left_pill_y_px: None,
                right_pill_y_px: None,
            },
        );
        hud.sync_theme(w, &theme);
        w.remove_node(frame.root());
        hud.update_bucket_text(w, PlotBucketReadout::default());
        hud.hide(w);
        hud.sync_theme(w, &theme);
    }
}

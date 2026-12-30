use std::sync::Arc;

use crate::{
    context::{UiContext, WindowBackdropRoot},
    controls::plot::ruler::PlotRulerHandle,
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalSize, ScaleFactor, px},
    style::LayoutStyle,
    theme::Theme,
};

#[test]
fn plot_ruler_updates_via_motion_rect_with_zero_layout() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "plot-ruler",
            LogicalSize::new(px(480.0), px(260.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();

    let (plot_host, mut ruler) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        let host = ctx.mount_box(
            root,
            LayoutStyle::default().size(px(400.0), px(200.0)).relative(),
            Default::default(),
        );
        let ruler = PlotRulerHandle::mount(&mut ctx, host);
        (host, ruler)
    };
    let _ = app.step_window(wid, 16.0).expect("init");
    assert!(!ruler.is_active());
    assert!(ruler.anchor().is_none());

    {
        let w = app.window_mut(wid).expect("w");
        ruler.update(w, 120.0, 105.0, "+5.0%");
        ruler.begin(w, f32::NAN, 100.0);
        assert!(!ruler.is_active());
        ruler.begin(w, 80.0, 100.0);
    }
    let b_out = app.step_window(wid, 16.0).expect("begin");
    assert!(!b_out.did_layout);
    assert!(ruler.is_active());
    assert_eq!(ruler.anchor(), Some((80.0, 100.0)));

    {
        let w = app.window_mut(wid).expect("w");
        ruler.update(w, 220.0, 112.0, "+12.0 (+12.0%)");
    }
    let u1 = app.step_window(wid, 16.0).expect("update up");
    assert!(!u1.did_layout);

    {
        let w = app.window_mut(wid).expect("w");
        ruler.update(w, 260.0, 112.0, "+12.0 (+12.0%)");
    }
    let u_same_text = app.step_window(wid, 16.0).expect("motion only drag");
    assert!(!u_same_text.did_layout);
    assert!(!u_same_text.did_paint);
    assert!(u_same_text.motion_only_update);

    {
        let w = app.window_mut(wid).expect("w");
        ruler.update(w, 40.0, 92.0, "-8.0 (-8.0%)");
        ruler.update(w, f32::NAN, 92.0, "bad");
    }
    let u2 = app.step_window(wid, 16.0).expect("update down");
    assert!(!u2.did_layout);

    {
        let w = app.window_mut(wid).expect("w");
        ruler.sync_theme(w, &theme);
        ruler.clear(w);
    }
    let cl = app.step_window(wid, 16.0).expect("clear");
    assert!(!cl.did_layout);
    assert!(!ruler.is_active());
    assert!(ruler.anchor().is_none());

    {
        let w = app.window_mut(wid).expect("w");
        w.remove_node(plot_host);
        ruler.begin(w, 20.0, 1.0);
        ruler.update(w, 40.0, 2.0, "x");
        ruler.clear(w);
        ruler.sync_theme(w, &theme);
    }
}

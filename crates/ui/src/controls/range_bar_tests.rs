use std::sync::Arc;

use crate::{
    canvas::{TessellatedCanvas, build_tessellated_canvas},
    context::{UiContext, WindowBackdropRoot},
    controls::range_bar::RangeBar,
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    style::LayoutStyle,
    theme::Theme,
};

#[test]
fn range_bar_is_micro_batchable_and_updates_without_churn() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "range-bar",
            LogicalSize::new(px(240.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let mut bar = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().row());
        let _span = RangeBar::new(0.6)
            .start(0.2)
            .end(0.8)
            .show_marker(false)
            .track_color(theme.palette.divider)
            .fill_color(theme.palette.accent)
            .marker_color(theme.palette.text_primary)
            .mount(&mut ctx, root);
        RangeBar::new(0.5)
            .width(px(64.0))
            .height(px(14.0))
            .track_height(px(3.0))
            .marker_radius(2.5)
            .mount(&mut ctx, root)
    };
    let _ = app.step_window(wid, 16.0).expect("init");

    {
        let w = app.window(wid).expect("w");
        let content = w.canvas_content(bar.node()).expect("canvas");
        let mut tess = TessellatedCanvas::default();
        build_tessellated_canvas(&mut tess, content, LogicalPoint::ZERO, ScaleFactor::ONE);
        assert!(tess.is_micro_batchable());
    }

    {
        let w = app.window_mut(wid).expect("w");
        assert!(bar.set_value(w, 0.75, theme.palette.market_up, theme.palette.text_primary));
        assert!(!bar.set_value(w, 0.75, theme.palette.market_up, theme.palette.text_primary));
        assert!(bar.set_span(
            w,
            0.1,
            0.9,
            Some(0.4),
            theme.palette.accent,
            theme.palette.text_primary
        ));
        assert!(bar.set_size(w, px(80.0), px(16.0)));
        assert!(!bar.set_size(w, px(80.0), px(16.0)));
        assert!(bar.set_size(w, px(f32::NAN), px(0.0)));
        bar.sync_theme(w, &theme);

        w.remove_node(bar.node());
        assert!(!bar.set_value(w, 0.2, theme.palette.accent, theme.palette.text_primary));
        assert!(!bar.set_size(w, px(40.0), px(12.0)));
        bar.sync_theme(w, &theme);
    }
}

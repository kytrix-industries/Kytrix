use std::sync::Arc;

use crate::{
    color::Color,
    context::{UiContext, WindowBackdropRoot},
    controls::row_flash::{RowFlashHandle, RowFlashSpec, RowFlashTarget},
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalSize, ScaleFactor, px},
    style::{LayoutStyle, VisualStyle},
    theme::Theme,
};

#[test]
fn row_flash_overlay_and_bound_fill_targets_trigger_and_reset() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "row-flash",
            LogicalSize::new(px(320.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let (mut overlay, mut bound) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        let host = ctx.mount_box(
            root,
            LayoutStyle::default().size(px(200.0), px(24.0)).relative(),
            VisualStyle::default(),
        );
        let overlay = RowFlashHandle::mount_overlay(&mut ctx, host, theme.palette.market_up);
        let fill = ctx.mount_box(
            host,
            LayoutStyle::default().size(px(100.0), px(24.0)),
            VisualStyle::default().with_background(theme.palette.market_down),
        );
        let bound = RowFlashHandle::bind_existing(fill);
        (overlay, bound)
    };
    assert!(matches!(overlay.target(), RowFlashTarget::OverlayNode(_)));
    assert!(matches!(bound.target(), RowFlashTarget::BoundFillNode(_)));
    let _ = app.step_window(wid, 16.0).expect("init");
    {
        let w = app.window(wid).expect("w");
        assert_eq!(
            w.visual_style(overlay.node()).expect("overlay vis").opacity,
            0.0
        );
        assert!(!w.motion().has_slot(overlay.node()));
    }

    {
        let w = app.window_mut(wid).expect("w");
        w.set_reduce_motion(false);
        overlay.trigger(w, Some(theme.palette.market_down), RowFlashSpec::default());
        bound.trigger(
            w,
            Some(Color::WHITE),
            RowFlashSpec {
                peak_opacity: 0.9,
                rest_opacity: 0.3,
                duration_s: 0.2,
            },
        );
    }
    let _ = app.step_window(wid, 16.0).expect("flash start");
    {
        let w = app.window_mut(wid).expect("w");
        assert!(w.node_motion(overlay.node()).opacity.unwrap_or(0.0) > 0.0);
        assert_eq!(
            w.visual_style(overlay.node()).expect("overlay vis").opacity,
            1.0
        );
        overlay.reset(w, 0.2);
        assert_eq!(w.node_motion(overlay.node()).opacity, Some(0.2));
        overlay.reset(w, 0.0);
        assert_eq!(
            w.visual_style(overlay.node()).expect("overlay vis").opacity,
            0.0
        );
        assert_eq!(w.node_motion(overlay.node()).opacity, None);
        w.set_reduce_motion(true);
        overlay.trigger(w, None, RowFlashSpec::default());
        assert_eq!(w.node_motion(overlay.node()).opacity, Some(0.0));
        bound.reset(w, 0.25);
        assert_eq!(w.node_motion(bound.node()).opacity, Some(0.25));
        w.remove_node(overlay.node());
        overlay.trigger(w, Some(Color::WHITE), RowFlashSpec::default());
        overlay.reset(w, 0.0);
    }
}

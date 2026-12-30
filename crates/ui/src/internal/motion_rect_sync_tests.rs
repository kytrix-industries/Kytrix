use std::{cell::Cell, rc::Rc, sync::Arc};

use crate::{
    context::{UiContext, WindowBackdropRoot},
    controls::scroll_area::ScrollArea,
    headless::{HeadlessApp, HeadlessBackend},
    internal::motion_rect_sync::{ancestor_scroll_nodes, bind_motion_rect_sync},
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    style::{LayoutStyle, VisualStyle},
    theme::Theme,
    tree::ScrollAxes,
};

#[test]
fn motion_rect_sync_fires_on_layout_and_ancestor_scroll() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "motion-rect-sync",
            LogicalSize::new(px(320.0), px(200.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let hits = Rc::new(Cell::new(0u32));
    let (vp, track) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        let sa = ScrollArea::new()
            .layout(LayoutStyle::default().size(px(200.0), px(80.0)))
            .axes(ScrollAxes::Vertical)
            .mount(&mut ctx, root);
        let vp = sa.viewport();
        let track = ctx.mount_box(
            vp,
            LayoutStyle::default().size(px(160.0), px(12.0)),
            VisualStyle::default(),
        );
        ctx.mount_box(
            vp,
            LayoutStyle::default()
                .size(px(160.0), px(260.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        assert_eq!(ancestor_scroll_nodes(ctx.window, track), vec![vp]);
        let h = Rc::clone(&hits);
        bind_motion_rect_sync(ctx.window, track, track, move |_| h.set(h.get() + 1));
        (vp, track)
    };
    let _ = app.step_window(wid, 16.0).expect("init");
    let after_layout = hits.get();
    assert!(after_layout >= 1);
    {
        let w = app.window_mut(wid).expect("w");
        assert!(w.set_scroll_offset(vp, LogicalPoint::new(px(0.0), px(24.0))));
    }
    let _ = app.step_window(wid, 16.0).expect("scroll");
    assert!(hits.get() > after_layout);
    assert!(app.window(wid).expect("w").is_alive(track));
}

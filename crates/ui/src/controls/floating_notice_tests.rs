use std::{cell::Cell, rc::Rc, sync::Arc};

use crate::{
    context::{UiContext, WindowBackdropRoot},
    controls::{
        floating_notice::{FloatingNotice, FloatingNoticeAnchor},
        icon::IconName,
    },
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalSize, ScaleFactor, px},
    style::LayoutStyle,
    theme::Theme,
};

#[test]
fn floating_notice_anchors_show_hide_click_and_theme_sync() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "floating-notice",
            LogicalSize::new(px(400.0), px(240.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let clicks = Rc::new(Cell::new(0u32));
    let mut top = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column().relative());
        let c = Rc::clone(&clicks);
        let top = FloatingNotice::new("3 new")
            .anchor(FloatingNoticeAnchor::TopCenter)
            .margin(px(8.0))
            .leading_icon(IconName::ArrowUp)
            .visible(false)
            .mount_with(&mut ctx, root, move || c.set(c.get() + 1));
        let _bc = FloatingNotice::new("Bottom")
            .anchor(FloatingNoticeAnchor::BottomCenter)
            .visible(true)
            .mount(&mut ctx, root);
        let _br = FloatingNotice::new("Latest")
            .anchor(FloatingNoticeAnchor::BottomRight)
            .mount(&mut ctx, root);
        let _tr = FloatingNotice::new("Alerts")
            .anchor(FloatingNoticeAnchor::TopRight)
            .mount(&mut ctx, root);
        top
    };
    let _ = app.step_window(wid, 16.0).expect("init");
    assert!(!top.is_visible());
    let _ = top.wrapper();

    {
        let w = app.window_mut(wid).expect("w");
        top.show(w, "5 new");
    }
    let _ = app.step_window(wid, 16.0).expect("shown");
    assert!(top.is_visible());

    let r = app
        .window(wid)
        .expect("w")
        .node_rect(top.root())
        .expect("r");
    app.click(wid, r.center().x.0, r.center().y.0);
    assert_eq!(clicks.get(), 1);

    {
        let w = app.window_mut(wid).expect("w");
        top.sync_theme(w, &theme);
        top.hide(w);
        assert!(!top.is_visible());
        assert!(!top.set_visible(w, false));
        w.remove_node(top.root());
        top.set_text(w, "dead");
        assert!(!top.set_visible(w, true));
        top.sync_theme(w, &theme);
    }
}

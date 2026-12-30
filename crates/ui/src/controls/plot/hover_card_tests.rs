use std::sync::Arc;

use crate::{
    context::{UiContext, WindowBackdropRoot},
    controls::{key_value::KeyValueRow, plot::hover_card::PlotHoverCardHandle},
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    style::LayoutStyle,
    theme::Theme,
};

#[test]
fn plot_hover_card_has_zero_blur_when_hidden_and_motion_only_follow() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "plot-hover-card",
            LogicalSize::new(px(520.0), px(320.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();

    let (owner, mut card) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        let owner = ctx.mount_box(
            root,
            LayoutStyle::default().size(px(400.0), px(240.0)),
            Default::default(),
        );
        let card = PlotHoverCardHandle::mount(&mut ctx, owner, px(210.0), 3);
        (owner, card)
    };
    let _ = app.step_window(wid, 16.0).expect("init hidden");
    assert!(!card.is_visible());
    assert_eq!(app.inspect_scene(wid).expect("snap").backdrop_blur_count, 0);
    let _ = card.root();

    let rows = [
        KeyValueRow::new("Yes", "62.5%").value_color(theme.palette.market_up),
        KeyValueRow::new("No", "37.5%").value_color(theme.palette.market_down),
    ];
    {
        let w = app.window_mut(wid).expect("w");
        card.present_titled(
            w,
            LogicalPoint::new(px(120.0), px(100.0)),
            "12:00 UTC",
            &rows,
            Some("Vol $1.2M"),
        );
    }
    let _ = app.step_window(wid, 16.0).expect("shown titled");
    assert!(card.is_visible());
    assert_eq!(app.inspect_scene(wid).expect("snap").backdrop_blur_count, 1);

    {
        let w = app.window_mut(wid).expect("w");
        card.present_titled(
            w,
            LogicalPoint::new(px(150.0), px(110.0)),
            "12:00 UTC",
            &rows,
            Some("Vol $1.2M"),
        );
    }
    let follow = app.step_window(wid, 16.0).expect("motion follow");
    assert!(!follow.did_layout);
    assert!(!follow.did_paint);
    assert!(follow.motion_only_update);

    {
        let w = app.window_mut(wid).expect("w");
        card.present(w, LogicalPoint::new(px(180.0), px(120.0)), &rows, None);
    }
    let _ = app.step_window(wid, 16.0).expect("untitled");
    assert!(card.is_visible());

    {
        let w = app.window_mut(wid).expect("w");
        card.hide(w);
    }
    let hidden = app.step_window(wid, 16.0).expect("hidden");
    assert!(!hidden.did_layout);
    assert!(!card.is_visible());
    assert_eq!(app.inspect_scene(wid).expect("snap").backdrop_blur_count, 0);

    {
        let w = app.window_mut(wid).expect("w");
        card.sync_theme(w, &theme);
        w.remove_node(owner);
        card.present(w, LogicalPoint::new(px(100.0), px(100.0)), &rows, None);
        assert!(!card.is_visible());
        card.unmount(w);
    }
}

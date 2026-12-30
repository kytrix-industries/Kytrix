use std::sync::Arc;

use crate::{
    context::{UiContext, WindowBackdropRoot},
    controls::{
        icon::IconName,
        surface::{EmptyState, GlassPanel, Separator, StatusBeacon},
    },
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalSize, ScaleFactor, px},
    style::LayoutStyle,
    theme::Theme,
};

#[test]
fn surface_controls_mount_and_update() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "surface-controls",
            LogicalSize::new(px(320.0), px(240.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let beacon = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        let gp = GlassPanel::default()
            .layout(LayoutStyle::default().column().fill())
            .mount(&mut ctx, root);
        let _sh = Separator::horizontal().margin(px(2.0)).mount(&mut ctx, gp);
        let _sv = Separator::vertical().margin(px(2.0)).mount(&mut ctx, gp);
        let beacon = StatusBeacon::new(theme.palette.success)
            .diameter(px(10.0))
            .radius(3.0)
            .glow_scale(0.8)
            .mount(&mut ctx, gp);
        let _empty = EmptyState::new("Empty")
            .description("No rows")
            .icon(Some(IconName::Empty))
            .mount(&mut ctx, gp);
        beacon
    };
    let _ = app.step_window(wid, 16.0).expect("init");
    {
        let w = app.window_mut(wid).expect("w");
        StatusBeacon::new(theme.palette.danger)
            .glow_scale(0.0)
            .update_node(w, &theme, beacon);
        w.remove_node(beacon);
        StatusBeacon::new(theme.palette.warning).update_node(w, &theme, beacon);
    }
}

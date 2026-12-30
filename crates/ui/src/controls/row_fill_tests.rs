use std::sync::Arc;

use crate::{
    context::{UiContext, WindowBackdropRoot},
    controls::row_fill::{RowFill, RowFillAnchor},
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalSize, ScaleFactor, px},
    style::{LayoutStyle, VisualStyle},
    theme::Theme,
};

#[test]
fn row_fill_leading_trailing_gradient_animation_and_hide() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "row-fill",
            LogicalSize::new(px(320.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let (mut leading, mut trailing) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        let host = ctx.mount_box(
            root,
            LayoutStyle::default().size(px(200.0), px(24.0)).relative(),
            VisualStyle::default(),
        );
        let leading = RowFill::new(theme.palette.market_up)
            .anchor(RowFillAnchor::Leading)
            .inset_y(px(1.0))
            .min_width(2.0)
            .spring_min_delta(4.0)
            .gradient(true)
            .gradient_opacities(Some((0.06, 0.34)))
            .radius(theme.radius.base)
            .mount(&mut ctx, host);
        let trailing = RowFill::new(theme.palette.market_down)
            .anchor(RowFillAnchor::Trailing)
            .gradient(false)
            .mount(&mut ctx, host);
        (leading, trailing)
    };
    let _ = app.step_window(wid, 16.0).expect("init");

    {
        let w = app.window_mut(wid).expect("w");
        w.set_reduce_motion(false);
        leading.set_inset_y(1.0);
        leading.set_inset_y(f32::NAN);
        leading.set_inset_y(1.0);
        leading.sync_geometry(w, [10.0, 20.0, 200.0, 24.0], 0.5, false);
        assert_eq!(leading.last_rect(), [10.0, 21.0, 100.0, 22.0]);
        leading.sync_geometry(w, [10.0, 20.0, 200.0, 24.0], 0.5, true);
        leading.sync_geometry(w, [10.0, 20.0, 200.0, 24.0], 0.8, true);
        assert_eq!(leading.last_rect(), [10.0, 21.0, 160.0, 22.0]);

        trailing.sync_geometry(w, [10.0, 20.0, 200.0, 24.0], 0.25, false);
        assert_eq!(trailing.last_rect(), [160.0, 21.0, 50.0, 22.0]);
        trailing.sync_geometry(w, [10.0, 20.0, 200.0, 24.0], 0.0, false);
        assert_eq!(trailing.last_rect(), [0.0; 4]);
        trailing.hide(w);

        leading.set_color(w, theme.palette.accent);
        leading.set_color(w, theme.palette.accent);
        trailing.set_color(w, theme.palette.info);

        w.remove_node(leading.node());
        leading.sync_geometry(w, [0.0, 0.0, 100.0, 20.0], 0.5, false);
        leading.hide(w);
        leading.set_color(w, theme.palette.danger);
    }
}

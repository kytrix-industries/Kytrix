use std::{cell::Cell, rc::Rc, sync::Arc};

use crate::{
    context::{UiContext, WindowBackdropRoot},
    controls::color_swatch::{ColorSwatch, ColorSwatchShape},
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalSize, ScaleFactor, px},
    style::LayoutStyle,
    theme::Theme,
};

#[test]
fn color_swatch_interactive_and_static_updates() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "swatch-test",
            LogicalSize::new(px(240.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let picked = Rc::new(Cell::new(0u32));
    let (mut sq, mut dot) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().row());
        let p = Rc::clone(&picked);
        let sq = ColorSwatch::new(theme.palette.accent)
            .size(px(18.0))
            .shape(ColorSwatchShape::Square)
            .selected(false)
            .a11y_label("Accent")
            .tooltip("Accent color")
            .mount_with(&mut ctx, root, move || p.set(p.get() + 1));
        let dot = ColorSwatch::new(theme.palette.success)
            .size(px(10.0))
            .shape(ColorSwatchShape::Dot)
            .selected(true)
            .mount(&mut ctx, root);
        (sq, dot)
    };
    let _ = app.step_window(wid, 16.0).expect("init");
    let r = app.window(wid).expect("w").node_rect(sq.root()).expect("r");
    app.click(wid, r.center().x.0, r.center().y.0);
    assert_eq!(picked.get(), 1);

    {
        let w = app.window_mut(wid).expect("w");
        assert_eq!(sq.color(), theme.palette.accent);
        assert!(!sq.selected());
        assert!(sq.set_color(w, theme.palette.danger, &theme));
        assert!(!sq.set_color(w, theme.palette.danger, &theme));
        assert!(sq.set_selected(w, true, &theme));
        assert!(!sq.set_selected(w, true, &theme));
        assert!(sq.set_disabled(w, true, &theme));
        assert!(!sq.set_disabled(w, true, &theme));
        assert!(sq.set_disabled(w, false, &theme));
        assert!(!dot.set_disabled(w, true, &theme));

        w.remove_node(sq.root());
        assert!(!sq.set_color(w, theme.palette.info, &theme));
        assert!(!sq.set_selected(w, false, &theme));
        sq.sync_theme(w, &theme);
    }
}

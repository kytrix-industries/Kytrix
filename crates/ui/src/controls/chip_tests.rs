use std::{cell::Cell, rc::Rc, sync::Arc};

use crate::{
    context::{UiContext, WindowBackdropRoot},
    controls::{chip::Chip, feedback::BadgeTone, icon::IconName},
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalSize, ScaleFactor, px},
    style::LayoutStyle,
    theme::Theme,
    tree::FocusPolicy,
};

#[test]
fn chip_toggle_remove_visibility_and_theme_sync() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "chip-test",
            LogicalSize::new(px(400.0), px(160.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let clicks = Rc::new(Cell::new(0u32));
    let removes = Rc::new(Cell::new(0u32));
    let (mut chip, passive) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().row());
        let c = Rc::clone(&clicks);
        let r = Rc::clone(&removes);
        let chip = Chip::new("BTC")
            .tone(BadgeTone::Neutral)
            .active(false)
            .leading_icon(IconName::Coin)
            .color_dot(theme.palette.accent)
            .removable(true)
            .remove_label("Remove BTC")
            .max_width(120.0)
            .tooltip("Filter BTC")
            .mount_removable(
                &mut ctx,
                root,
                Some(Box::new(move || c.set(c.get() + 1))),
                move || r.set(r.get() + 1),
            );
        let passive = Chip::new("Static")
            .tone(BadgeTone::Info)
            .disabled(true)
            .visible(false)
            .mount(&mut ctx, root);
        (chip, passive)
    };
    let _ = app.step_window(wid, 16.0).expect("init");
    assert!(!passive.is_visible());
    let rem_btn = chip.remove_button().expect("remove btn");
    assert_eq!(
        app.window(wid).expect("w").focus_policy(rem_btn),
        FocusPolicy::None
    );

    let cr = app
        .window(wid)
        .expect("w")
        .node_rect(chip.root())
        .expect("cr");
    let rr = app.window(wid).expect("w").node_rect(rem_btn).expect("rr");
    app.click(wid, cr.origin.x.0 + 4.0, cr.center().y.0);
    app.click(wid, rr.center().x.0, rr.center().y.0);
    assert_eq!(clicks.get(), 1);
    assert_eq!(removes.get(), 1);

    {
        let w = app.window_mut(wid).expect("w");
        let _ = (
            chip.label_node(),
            chip.tone(),
            chip.active(),
            chip.disabled(),
        );
        assert!(chip.set_active(w, true, &theme));
        assert!(!chip.set_active(w, true, &theme));
        assert!(chip.set_tone(w, BadgeTone::Success, &theme));
        assert!(!chip.set_tone(w, BadgeTone::Success, &theme));
        assert!(chip.set_label(w, "ETH"));
        chip.set_dot_color(w, theme.palette.danger, &theme);
        assert!(chip.set_visible(w, false, &theme));
        assert!(!chip.set_visible(w, false, &theme));
        assert!(chip.set_visible(w, true, &theme));
        assert!(chip.set_disabled(w, true, &theme));
        assert!(chip.set_disabled(w, false, &theme));

        w.remove_node(chip.root());
        assert!(!chip.set_label(w, "dead"));
        assert!(!chip.set_active(w, false, &theme));
        assert!(!chip.set_tone(w, BadgeTone::Danger, &theme));
        assert!(!chip.set_visible(w, false, &theme));
        assert!(!chip.set_disabled(w, true, &theme));
        chip.sync_theme(w, &theme);
    }
}

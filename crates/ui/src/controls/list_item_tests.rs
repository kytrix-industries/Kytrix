use std::{cell::Cell, rc::Rc, sync::Arc};

use crate::{
    context::{UiContext, WindowBackdropRoot},
    controls::{icon::IconName, list_item::ListItem},
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalEdges, LogicalSize, ScaleFactor, px},
    style::LayoutStyle,
    theme::{IconSize, TextRole, Theme},
};

#[test]
fn list_item_standard_and_custom_states_and_click() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "list-item-test",
            LogicalSize::new(px(360.0), px(240.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let clicks = Rc::new(Cell::new(0u32));
    let (mut item, mut custom) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        let c = Rc::clone(&clicks);
        let item = ListItem::new("General")
            .leading_icon(IconName::Settings)
            .trailing_icon(IconName::ChevronRight)
            .icon_size(IconSize::Xs)
            .meta("3")
            .height(px(28.0))
            .padding(LogicalEdges::xy(px(8.0), px(0.0)))
            .gap(px(6.0))
            .label_role(TextRole::ControlLabel)
            .tooltip("Settings")
            .mount_with(&mut ctx, root, move || c.set(c.get() + 1));

        let c2 = Rc::clone(&clicks);
        let (custom, inner) = ListItem::new("Custom").selected(true).mount_custom_with(
            &mut ctx,
            root,
            |c, row| c.text(row, "inner", TextRole::Body, c.theme.palette.text_primary),
            move || c2.set(c2.get() + 10),
        );
        assert!(ctx.window.is_alive(inner));
        let (_passive, _) =
            ListItem::new("Passive")
                .disabled(true)
                .mount_custom(&mut ctx, root, |_, _| ());
        (item, custom)
    };
    let _ = app.step_window(wid, 16.0).expect("init");
    assert!(item.label_node().is_some());
    assert!(item.leading_icon_node().is_some());
    assert!(custom.leading_icon_node().is_none());

    let r1 = app
        .window(wid)
        .expect("w")
        .node_rect(item.root())
        .expect("r1");
    let r2 = app
        .window(wid)
        .expect("w")
        .node_rect(custom.root())
        .expect("r2");
    app.click(wid, r1.center().x.0, r1.center().y.0);
    app.click(wid, r2.center().x.0, r2.center().y.0);
    assert_eq!(clicks.get(), 11);

    {
        let w = app.window_mut(wid).expect("w");
        assert!(item.set_selected(w, true, &theme));
        assert!(!item.set_selected(w, true, &theme));
        assert!(item.selected());
        assert!(item.set_label(w, "Appearance"));
        assert!(custom.set_label(w, "Custom2"));
        assert!(item.set_disabled(w, true, &theme));
        assert!(item.disabled());
        assert!(item.set_disabled(w, false, &theme));
        assert!(custom.set_selected(w, false, &theme));

        w.remove_node(item.root());
        assert!(!item.set_selected(w, false, &theme));
        assert!(!item.set_disabled(w, true, &theme));
        assert!(!item.set_label(w, "dead"));
        item.sync_theme(w, &theme);
    }
}

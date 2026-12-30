use std::{cell::Cell, rc::Rc, sync::Arc};

use crate::{
    context::{UiContext, WindowBackdropRoot},
    controls::{
        card::{ActionCard, SectionCard, StatCard},
        text::RetainedTextUpdate,
    },
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalEdges, LogicalSize, ScaleFactor, px},
    style::LayoutStyle,
    theme::{TextRole, Theme},
};

#[test]
fn section_action_and_stat_cards_lifecycle_and_interactions() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "cards-test",
            LogicalSize::new(px(400.0), px(300.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let clicks = Rc::new(Cell::new(0u32));
    let (mut action, mut stat, mut stat_plain) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        let sec = SectionCard::new()
            .title("Overview")
            .description("Summary")
            .padding(LogicalEdges::all(px(12.0)))
            .gap(px(8.0))
            .mount(&mut ctx, root);
        assert!(ctx.window.is_alive(sec));

        let c = Rc::clone(&clicks);
        let action = ActionCard::new("Account")
            .padding(LogicalEdges::all(px(8.0)))
            .gap(px(4.0))
            .selected(false)
            .disabled(false)
            .tooltip("Open account")
            .mount_with(&mut ctx, sec, move || c.set(c.get() + 1));
        let _passive = ActionCard::new("Passive")
            .layout(LayoutStyle::default().size(px(100.0), px(40.0)))
            .selected(true)
            .disabled(true)
            .mount(&mut ctx, sec);

        let stat = StatCard::new("Volume", "12,345")
            .subtitle("24h")
            .value_role(TextRole::DisplayKpi)
            .value_color(theme.palette.accent)
            .padding(LogicalEdges::all(px(8.0)))
            .mount(&mut ctx, sec);
        let stat_plain = StatCard::new("Status", "Active")
            .value_role(TextRole::ControlLabel)
            .layout(LayoutStyle::default().column())
            .mount(&mut ctx, sec);
        (action, stat, stat_plain)
    };
    let _ = app.step_window(wid, 16.0).expect("init");

    let r = app
        .window(wid)
        .expect("w")
        .node_rect(action.root())
        .expect("r");
    app.click(wid, r.center().x.0, r.center().y.0);
    assert_eq!(clicks.get(), 1);
    assert!(!action.selected());
    assert!(!action.disabled());

    {
        let w = app.window_mut(wid).expect("w");
        assert!(action.set_selected(w, true, &theme));
        assert!(!action.set_selected(w, true, &theme));
        assert!(action.selected());
        assert!(action.set_disabled(w, true, &theme));
        assert!(!action.set_disabled(w, true, &theme));
        assert!(action.disabled());
        assert!(action.set_disabled(w, false, &theme));

        let _ = (
            stat.root(),
            stat.label_node(),
            stat.value_node(),
            stat.subtitle_node(),
        );
        assert_eq!(stat.set_value(w, "98,765"), RetainedTextUpdate::PaintOnly);
        assert_eq!(
            stat.set_value_color(w, theme.palette.success),
            RetainedTextUpdate::PaintOnly
        );
        stat.set_subtitle(w, Some("updated"));
        stat.set_subtitle(w, None);
        stat.sync_theme(w, &theme, theme.palette.text_primary);
        stat_plain.set_subtitle(w, Some("ignored"));
        stat_plain.sync_theme(w, &theme, theme.palette.text_primary);

        w.remove_node(action.root());
        assert!(!action.set_selected(w, false, &theme));
        action.sync_theme(w, &theme);
        w.remove_node(stat.root());
        stat.set_subtitle(w, Some("dead"));
        stat.sync_theme(w, &theme, theme.palette.text_primary);
    }
}

use std::sync::Arc;

use smol_str::SmolStr;

use crate::{
    context::{UiContext, WindowBackdropRoot},
    controls::plot::hud_bar::{HudBarItem, PlotHudBarHandle},
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalSize, ScaleFactor, px},
    style::LayoutStyle,
    theme::Theme,
};

#[test]
fn plot_hud_bar_prioritizes_low_priority_number_items_as_width_shrinks() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "hud-bar",
            LogicalSize::new(px(480.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();

    let mut bar = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        PlotHudBarHandle::mount(&mut ctx, root, 4)
    };
    let _ = app.step_window(wid, 16.0).expect("init");
    assert_eq!(bar.visible_count(), 0);

    let items = [
        HudBarItem {
            label: SmolStr::new_static("O"),
            value: SmolStr::new_static("100.00"),
            color: theme.palette.text_primary,
            priority: 2,
        },
        HudBarItem {
            label: SmolStr::new_static("C"),
            value: SmolStr::new_static("104.50"),
            color: theme.palette.market_up,
            priority: 0,
        },
        HudBarItem {
            label: SmolStr::new_static("V"),
            value: SmolStr::new_static("12.4M"),
            color: theme.palette.text_secondary,
            priority: 1,
        },
    ];

    {
        let w = app.window_mut(wid).expect("w");
        bar.sync(w, 480.0, &items);
    }
    let _ = app.step_window(wid, 16.0).expect("wide");
    assert_eq!(bar.visible_count(), 3);

    {
        let w = app.window_mut(wid).expect("w");
        bar.sync(w, 95.0, &items);
    }
    let _ = app.step_window(wid, 16.0).expect("narrow");
    assert_eq!(bar.visible_count(), 1);

    let dom = app.dump_dom(wid);
    assert!(
        dom.iter()
            .any(|n| n.visible && n.text.as_deref() == Some("104.50"))
    );
    assert!(
        !dom.iter()
            .any(|n| n.visible && n.text.as_deref() == Some("100.00"))
    );

    {
        let w = app.window_mut(wid).expect("w");
        bar.sync(w, 0.0, &items);
        assert_eq!(bar.visible_count(), 0);
        bar.sync(w, f32::NAN, &items);
        assert_eq!(bar.visible_count(), 0);
        bar.sync_theme(w, &theme);
        w.remove_node(bar.root());
        bar.sync(w, 480.0, &items);
        bar.sync_theme(w, &theme);
    }
}

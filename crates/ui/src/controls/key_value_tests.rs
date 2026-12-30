use std::sync::Arc;

use crate::{
    context::{UiContext, WindowBackdropRoot},
    controls::key_value::{KeyValueList, KeyValueRow},
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalSize, ScaleFactor, px},
    style::LayoutStyle,
    theme::{TextRole, Theme},
};

#[test]
fn key_value_list_pools_grows_hides_and_syncs_footer() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "kv-test",
            LogicalSize::new(px(320.0), px(240.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let mut kv = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        KeyValueList::default()
            .initial_capacity(1)
            .row_gap(px(8.0))
            .label_role(TextRole::Meta)
            .value_role(TextRole::NumericCompact)
            .mount(&mut ctx, root)
    };
    let _ = app.step_window(wid, 16.0).expect("init");
    assert_eq!(kv.row_count(), 0);

    {
        let w = app.window_mut(wid).expect("w");
        let rows = [
            KeyValueRow::new("Open", "100.00").mono(true),
            KeyValueRow::new("Close", "104.50")
                .value_color(theme.palette.market_up)
                .divider_before(true),
        ];
        kv.sync(w, &theme, &rows, Some("Updated 1s ago"));
    }
    assert_eq!(kv.row_count(), 2);
    let _ = app.step_window(wid, 16.0).expect("two rows");

    let base_nodes = app.window(wid).expect("w").live_node_count();
    {
        let w = app.window_mut(wid).expect("w");
        let rows = [KeyValueRow::new("Open", "101.25")];
        kv.sync(w, &theme, &rows, None);
    }
    assert_eq!(kv.row_count(), 1);
    assert_eq!(app.window(wid).expect("w").live_node_count(), base_nodes);

    {
        let w = app.window_mut(wid).expect("w");
        kv.sync_theme(w, &theme);
        w.remove_node(kv.root());
        kv.sync(w, &theme, &[], None);
        kv.sync_theme(w, &theme);
    }
}

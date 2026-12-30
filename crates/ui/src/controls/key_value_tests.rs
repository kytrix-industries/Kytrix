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

#[test]
fn key_value_list_bounded_fixed_box_zero_layout_and_respects_mono_toggle() {
    use crate::{
        controls::plot::hover_card::PlotHoverCardHandle, math::LogicalPoint, style::FontFamilyRole,
    };

    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "kv-mono-overflow",
            LogicalSize::new(px(320.0), px(240.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let (root, mut kv, mut hc) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root =
            WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column().width(px(220.0)));
        let kv = KeyValueList::default()
            .initial_capacity(2)
            .label_role(TextRole::Meta)
            .value_role(TextRole::NumericCompact)
            .mount(&mut ctx, root);
        let hc = PlotHoverCardHandle::mount(&mut ctx, root, px(200.0), 4);
        (root, kv, hc)
    };
    let _ = app.step_window(wid, 16.0).expect("init");

    {
        let w = app.window_mut(wid).expect("w");
        kv.sync(
            w,
            &theme,
            &[
                KeyValueRow::new("Equity", "$1.2K").mono(true),
                KeyValueRow::new("Role", "Alpha").mono(false),
            ],
            None,
        );
    }
    let _ = app.step_window(wid, 16.0).expect("short");

    let (label0_r, val0_r, role_family) = {
        let w = app.window(wid).expect("w");
        let rows_host = w.children(kv.root())[0];
        let kids = w.children(rows_host);
        let row0_kids = w.children(kids[1]);
        let row1_kids = w.children(kids[3]);
        let lbl0 = w.node_screen_rect(row0_kids[0]);
        let val0 = w.node_screen_rect(row0_kids[1]);
        let val1_fam = w
            .text_content(row1_kids[1])
            .and_then(|c| c.style_override.as_ref().map(|s| s.family_role));
        (lbl0, val0, val1_fam)
    };
    assert_eq!(role_family, Some(FontFamilyRole::Sans));
    assert!(val0_r.size.width.0 > 80.0);
    assert!(label0_r.origin.x.0 + label0_r.size.width.0 <= val0_r.origin.x.0 + 0.5);

    {
        let w = app.window_mut(wid).expect("w");
        kv.sync(
            w,
            &theme,
            &[
                KeyValueRow::new("Equity", "$12,345,678.90").mono(true),
                KeyValueRow::new("Role", "Vault Leader").mono(false),
            ],
            None,
        );
    }
    let paint_step = app.step_window(wid, 16.0).expect("long same mono");
    assert!(!paint_step.did_layout);
    assert!(paint_step.did_paint);

    {
        let w = app.window_mut(wid).expect("w");
        kv.sync(
            w,
            &theme,
            &[
                KeyValueRow::new("Equity", "$12,345,678.90").mono(true),
                KeyValueRow::new("Role", "Vault Leader").mono(true),
            ],
            None,
        );
    }
    let _ = app.step_window(wid, 16.0).expect("switch mono");
    let switched_family = {
        let w = app.window(wid).expect("w");
        let rows_host = w.children(kv.root())[0];
        let kids = w.children(rows_host);
        let row1_kids = w.children(kids[3]);
        w.text_content(row1_kids[1])
            .and_then(|c| c.style_override.as_ref().map(|s| s.family_role))
    };
    assert_eq!(switched_family, Some(FontFamilyRole::Mono));

    {
        let w = app.window_mut(wid).expect("w");
        hc.present_titled(
            w,
            LogicalPoint::new(px(20.0), px(200.0)),
            "Desk 01",
            &[KeyValueRow::new("Equity", "$12,345,678.90")],
            Some("Updated"),
        );
    }
    let _ = app.step_window(wid, 16.0).expect("hc present");
    assert!(hc.is_visible());
    {
        let w = app.window_mut(wid).expect("w");
        hc.move_to(w, LogicalPoint::new(px(40.0), px(180.0)));
    }
    let move_step = app.step_window(wid, 16.0).expect("hc move");
    assert!(move_step.motion_only_update && !move_step.did_layout && !move_step.did_paint);
    {
        let w = app.window_mut(wid).expect("w");
        hc.hide(w);
        hc.move_to(w, LogicalPoint::new(px(50.0), px(180.0)));
        hc.present(
            w,
            LogicalPoint::new(px(30.0), px(210.0)),
            &[KeyValueRow::new("A", "1")],
            None,
        );
        w.remove_node(root);
        hc.move_to(w, LogicalPoint::new(px(60.0), px(180.0)));
        hc.unmount(w);
    }
}

use std::sync::Arc;

use i18n::{locale::Locale, translate::Translate};
use ui::{
    headless::{HeadlessApp, HeadlessBackend},
    kit::context::UiContext,
    math::{LogicalSize, ScaleFactor, px},
    style::{LayoutStyle, VisualStyle},
    theme::{Theme, ThemeConfig},
};
use widget::persistence::WorkspaceEntry;

use super::workspace_popover::{WorkspacePopover, WorkspacePopoverInput};

#[test]
fn workspace_popover_idle_open_sync_triggers_zero_redraws_and_tracks_anchor_moves() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let initial_viewport = LogicalSize::new(px(1024.0), px(720.0));
    let win_id = headless
        .create_window(
            "WorkspacePopover Guard Test",
            initial_viewport,
            ScaleFactor::ONE,
        )
        .expect("window");
    let theme = Arc::new(Theme::from_config(ThemeConfig::default()));
    let tr = Translate::new(i18n_locales::catalog::embedded(), Locale::En);

    let anchor = {
        let win = headless.window_mut(win_id).expect("win");
        let root = win.root();
        let _ = win.set_layout_style(root, LayoutStyle::default().row().justify_center().fill());
        let mut ctx = UiContext::new(win, Arc::clone(&theme));
        ctx.mount_box(
            root,
            LayoutStyle::default().size(px(120.0), px(28.0)),
            VisualStyle::default(),
        )
    };
    headless.step_window(win_id, 16.0).expect("initial layout");

    let entries = vec![
        WorkspaceEntry::new_empty("Desk 1"),
        WorkspaceEntry::new_empty("Desk 2"),
    ];
    let active_id = entries[0].id.clone();
    let mut popover = WorkspacePopover::mount();
    popover.open();

    {
        let win = headless.window_mut(win_id).expect("win");
        popover.sync(
            win,
            &theme,
            WorkspacePopoverInput {
                viewport: initial_viewport,
                anchor: Some(anchor),
                entries: &entries,
                active_id: Some(&active_id),
                tr: &tr,
            },
        );
    }

    for _ in 0..20 {
        {
            let win = headless.window_mut(win_id).expect("win");
            popover.sync(
                win,
                &theme,
                WorkspacePopoverInput {
                    viewport: initial_viewport,
                    anchor: Some(anchor),
                    entries: &entries,
                    active_id: Some(&active_id),
                    tr: &tr,
                },
            );
        }
        headless.step_window(win_id, 16.0).expect("settle");
    }

    let card = popover.active_card_node().expect("open card");
    let initial_card_x = headless
        .window(win_id)
        .expect("win")
        .node_geometry(card)
        .expect("card geom")
        .world_rect
        .origin
        .x
        .0;

    for _ in 0..10 {
        {
            let win = headless.window_mut(win_id).expect("win");
            popover.sync(
                win,
                &theme,
                WorkspacePopoverInput {
                    viewport: initial_viewport,
                    anchor: Some(anchor),
                    entries: &entries,
                    active_id: Some(&active_id),
                    tr: &tr,
                },
            );
        }
        let out = headless.step_window(win_id, 16.0).expect("steady tick");
        assert!(out.idle, "open steady workspace popover must stay idle");
        assert!(
            !out.did_paint,
            "open steady workspace popover must not repaint when anchor is unchanged"
        );
        assert!(
            !out.did_layout,
            "open steady workspace popover must not relayout when anchor is unchanged"
        );
    }

    let wider_viewport = LogicalSize::new(px(1400.0), px(720.0));
    {
        let win = headless.window_mut(win_id).expect("win");
        win.resize(wider_viewport, ScaleFactor::ONE);
    }
    headless.step_window(win_id, 16.0).expect("resize layout");
    {
        let win = headless.window_mut(win_id).expect("win");
        popover.sync(
            win,
            &theme,
            WorkspacePopoverInput {
                viewport: wider_viewport,
                anchor: Some(anchor),
                entries: &entries,
                active_id: Some(&active_id),
                tr: &tr,
            },
        );
    }
    let moved_out = headless.step_window(win_id, 16.0).expect("reposition");
    assert!(moved_out.did_paint);
    let moved_card_x = headless
        .window(win_id)
        .expect("win")
        .node_geometry(card)
        .expect("moved card geom")
        .world_rect
        .origin
        .x
        .0;
    assert!(
        (moved_card_x - initial_card_x).abs() > 100.0,
        "workspace popover must track moved anchor: initial={initial_card_x}, moved={moved_card_x}"
    );

    popover.close();
    {
        let win = headless.window_mut(win_id).expect("win");
        popover.sync(
            win,
            &theme,
            WorkspacePopoverInput {
                viewport: wider_viewport,
                anchor: Some(anchor),
                entries: &entries,
                active_id: Some(&active_id),
                tr: &tr,
            },
        );
    }
    for _ in 0..16 {
        headless.step_window(win_id, 16.0).expect("close settle");
    }
    assert!(popover.active_card_node().is_none());
}

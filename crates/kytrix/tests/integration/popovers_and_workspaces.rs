use std::{
    collections::BTreeMap,
    convert::Infallible,
    future::poll_fn,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Context, Poll},
    time::Duration,
};

use bytes::Bytes;
use data_core::{
    download::{ReleaseFormat, ReleaseManifest, ReleasePlatformAsset},
    time::UnixMillis,
    ws_metrics::{WsConnectionMetrics, WsConnectionState, WsMetricKind},
};
use http::{Request, Response, StatusCode};
use hyper::{
    body::{Body, Frame as HyperFrame, Incoming, SizeHint},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use jiff::Timestamp;
use kytrix::{
    app::{
        avatar::generate_gaze_avatar_svg,
        shell::{ShellHostCommand, WORKSPACE_INSET_X_PX},
    },
    chrome::{
        kytrix_popover::KYTRIX_POPOVER_WIDTH, statusbar::STATUSBAR_INSET_X_PX,
        titlebar::TITLEBAR_HEIGHT, workspace_popover::WORKSPACE_POPOVER_WIDTH,
    },
    settings::search::SettingsPageId,
    updater::controller::{UpdaterPhase, current_platform_key},
};
use kytrix_model::session::{
    AccountIdentity, AuthSessionState, LinkedIdentity, OAuthProvider, PlanCode,
};
use semver::Version;
use smol_str::SmolStr;
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use ui::{
    app::LocalLayer,
    controls::icon::IconName,
    event::{InputKind, KeyCode, Modifiers, PointerButton},
    headless::dump_dom_nodes,
    math::{LogicalPoint, px},
    resources::ParsedSvg,
    style::Cursor,
    theme::FLOATING_BACKDROP_BLUR_PX,
    tree::NodeId,
};
use url::Url;

use crate::harness::{
    ControllableAuthService, TestHarness, assert_color_close, build_loopback_avatar_store,
    encode_solid_png, find_node_by_a11y_label,
};

#[test]
fn workspace_popover_anchor_crud_escape_and_mutual_exclusion() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);

    assert!(!h.shell.workspace_popover().is_open());
    assert!(h.shell.workspace_popover().active_card_node().is_none());

    let trigger = h
        .shell
        .titlebar()
        .workspace_trigger_node()
        .expect("workspace trigger");
    let trigger_rect = h
        .headless
        .window(h.win_id)
        .expect("win")
        .node_geometry(trigger)
        .expect("trigger geom")
        .world_rect;

    h.click_node(trigger);
    h.step_ms(16.0);
    assert!(h.shell.workspace_popover().is_open());
    assert!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .has_active_animations(),
        "Opening workspace popover must launch enter animation"
    );
    h.step_ms(160.0);

    let card0 = h
        .shell
        .workspace_popover()
        .active_card_node()
        .expect("popover card");
    {
        let win = h.headless.window(h.win_id).expect("win");
        let card_rect = win.node_geometry(card0).expect("card geom").world_rect;
        assert!(
            (card_rect.origin.x.0 - trigger_rect.origin.x.0).abs() < 1.5,
            "workspace popover must align with top workspace pill: card={card_rect:?}, trigger={trigger_rect:?}"
        );
        assert!(
            card_rect.origin.y.0 >= trigger_rect.origin.y.0 + trigger_rect.size.height.0 + 3.0,
            "workspace popover must sit below trigger: {card_rect:?}, trigger={trigger_rect:?}"
        );
        assert!(
            (card_rect.size.width.0 - WORKSPACE_POPOVER_WIDTH).abs() < 1.0,
            "unexpected popover width: {card_rect:?}"
        );
        let mut stack = vec![card0];
        let mut saw_rename_pencil = false;
        while let Some(node) = stack.pop() {
            if win.a11y_label(node) == Some("Rename") {
                saw_rename_pencil = win.children(node).iter().any(|&ch| {
                    win.image_content(ch).is_some_and(|img| {
                        img.resource_id
                            == ui::controls::icon::IconName::PencilSimpleLine.resource_id()
                    })
                });
                break;
            }
            for ch in win.children(node) {
                stack.push(ch);
            }
        }
        assert!(
            saw_rename_pencil,
            "workspace popover rename button must use PencilSimpleLine icon"
        );
    }

    let texts = h.collect_subtree_texts(card0);
    for (_, text) in &texts {
        let lower = text.to_ascii_lowercase();
        assert!(
            !lower.contains("settings")
                && !lower.contains("sign in")
                && !lower.contains("account")
                && !lower.contains("pin"),
            "workspace popover must only contain workspace controls, found: {text}"
        );
    }

    h.shell.workspace_popover_mut().begin_add();
    h.step_ms(16.0);
    let text_node0 = h
        .shell
        .workspace_popover()
        .form_text_node()
        .expect("add input");
    assert_eq!(h.shell.workspace_popover().active_card_node(), Some(card0));

    h.step_ms(16.0);
    assert_eq!(h.shell.workspace_popover().active_card_node(), Some(card0));
    assert_eq!(
        h.shell.workspace_popover().form_text_node(),
        Some(text_node0)
    );

    h.key_down(KeyCode::Enter, Modifiers::default());
    h.step_ms(16.0);
    assert!(h.shell.workspace_popover().form_error().is_some());
    assert!(h.shell.workspace_popover().is_open());
    assert_eq!(h.shell.manager().entries().len(), 1);

    h.type_text("Workspace 1");
    h.key_down(KeyCode::Enter, Modifiers::default());
    h.step_ms(16.0);
    assert!(h.shell.workspace_popover().form_error().is_some());
    assert_eq!(h.shell.manager().entries().len(), 1);

    h.shell.workspace_popover_mut().begin_add();
    h.step_ms(16.0);
    h.type_text("Macro Desk");
    h.key_down(KeyCode::Enter, Modifiers::default());
    h.step_ms(16.0);
    assert_eq!(h.shell.manager().entries().len(), 2);
    let ws1_id = h.shell.manager().entries()[0].id.clone();
    let ws2_id = h.shell.manager().entries()[1].id.clone();
    assert_eq!(h.shell.manager().active_id(), &ws2_id);
    assert!(
        !h.shell.workspace_popover().is_open(),
        "Adding a workspace must auto-close the dropdown"
    );
    assert!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .has_active_animations(),
        "Closing workspace popover must run exit animation"
    );
    h.step_ms(160.0);

    h.shell
        .workspace_popover_mut()
        .begin_rename(ws2_id.clone(), "Macro Desk");
    h.step_ms(16.0);
    assert!(h.shell.workspace_popover().is_open());
    assert!(h.shell.workspace_popover().has_active_form());

    let primary = if cfg!(target_os = "macos") {
        Modifiers::META
    } else {
        Modifiers::CTRL
    };
    assert!(!h.key_down(KeyCode::Digit1, primary));
    assert_eq!(h.shell.manager().active_id(), &ws2_id);

    assert!(h.key_down(KeyCode::Escape, Modifiers::default()));
    h.step_ms(16.0);
    assert!(!h.shell.workspace_popover().has_active_form());
    assert!(
        h.shell.workspace_popover().is_open(),
        "First Escape with active form must only cancel the form"
    );

    h.shell
        .workspace_popover_mut()
        .begin_rename(ws2_id.clone(), "Macro Desk");
    h.step_ms(16.0);
    h.type_text(" Pro");
    h.key_down(KeyCode::Enter, Modifiers::default());
    h.step_ms(16.0);
    assert_eq!(
        h.shell.manager().entries()[1].name.as_str(),
        "Macro Desk Pro"
    );
    assert!(!h.shell.workspace_popover().has_active_form());
    assert!(
        h.shell.workspace_popover().is_open(),
        "Renaming a workspace must keep the dropdown open"
    );

    let card_for_switch = h
        .shell
        .workspace_popover()
        .active_card_node()
        .expect("card");
    let ws1_text_node = h
        .collect_subtree_texts(card_for_switch)
        .into_iter()
        .find(|(_, t)| t.as_str() == "Workspace 1")
        .map(|(n, _)| n)
        .expect("ws1 row text");
    h.click_node(ws1_text_node);
    h.step_ms(16.0);
    assert_eq!(h.shell.manager().active_id(), &ws1_id);
    assert!(
        !h.shell.workspace_popover().is_open(),
        "Switching workspace must auto-close the dropdown"
    );
    h.step_ms(160.0);

    h.shell.workspace_popover_mut().begin_delete_confirm(ws2_id);
    h.step_ms(16.0);
    let card_for_del = h
        .shell
        .workspace_popover()
        .active_card_node()
        .expect("card");
    let del_btn_node = h
        .collect_subtree_texts(card_for_del)
        .into_iter()
        .find(|(_, t)| t.as_str() == "Delete")
        .map(|(n, _)| n)
        .expect("delete confirm button");
    h.click_node(del_btn_node);
    h.step_ms(16.0);
    assert_eq!(h.shell.manager().entries().len(), 1);
    assert_eq!(h.shell.manager().active_id(), &ws1_id);
    assert!(!h.shell.workspace_popover().has_active_form());
    assert!(
        h.shell.workspace_popover().is_open(),
        "Deleting a workspace must keep the dropdown open"
    );

    h.shell.workspace_popover_mut().begin_delete_confirm(ws1_id);
    h.step_ms(16.0);
    assert!(!h.shell.workspace_popover().has_active_form());

    assert!(h.key_down(KeyCode::Escape, Modifiers::default()));
    h.step_ms(16.0);
    assert!(!h.shell.workspace_popover().is_open());
    h.step_ms(160.0);

    h.shell.workspace_popover_mut().open();
    h.step_ms(16.0);
    assert!(h.shell.workspace_popover().is_open());
    h.click_point(LogicalPoint::new(px(900.0), px(500.0)));
    h.step_ms(16.0);
    assert!(!h.shell.workspace_popover().is_open());
    h.step_ms(160.0);

    h.shell.workspace_popover_mut().open();
    h.step_ms(16.0);
    assert!(h.shell.workspace_popover().is_open());
    assert!(h.key_down(KeyCode::Comma, primary));
    h.step_ms(16.0);
    assert!(!h.shell.workspace_popover().is_open());
    assert!(h.shell.settings_modal().is_open());

    assert!(h.key_down(KeyCode::Escape, Modifiers::default()));
    h.step_ms(160.0);

    h.shell.workspace_popover_mut().open();
    h.step_ms(16.0);
    h.shell.statusbar_mut().toggle_sessions_popover();
    h.step_ms(16.0);
    assert!(!h.shell.workspace_popover().is_open());
    assert!(h.shell.statusbar().sessions_popover_open());
}

#[test]
fn shell_overlays_animate_enter_and_deferred_exit_cleanly() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);
    h.step_ms(16.0);

    h.shell
        .settings_modal_mut()
        .open(SettingsPageId::Appearance);
    h.step_ms(16.0);
    assert!(h.shell.settings_modal().is_open());
    assert!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .has_active_animations(),
        "Opening Settings modal must launch GPU enter animations"
    );
    h.step_ms(160.0);

    h.shell.settings_modal_mut().close();
    h.step_ms(30.0);
    assert!(!h.shell.settings_modal().is_open());
    assert!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .has_active_animations(),
        "Closing Settings modal must run 110ms exit animation before removal"
    );
    h.step_ms(140.0);

    h.shell.statusbar_mut().toggle_sessions_popover();
    h.step_ms(16.0);
    assert!(h.shell.statusbar().sessions_popover_open());
    assert!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .has_active_animations()
    );
    h.step_ms(160.0);

    h.shell.statusbar_mut().close_popovers();
    h.step_ms(30.0);
    assert!(!h.shell.statusbar().sessions_popover_open());
    h.step_ms(140.0);
}

#[test]
fn titlebar_and_popovers_survive_clock_ticks_ws_updates_and_cross_second_clicks() {
    let t0: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, t0);

    let ws_trigger0 = h
        .shell
        .titlebar()
        .workspace_trigger_node()
        .expect("workspace trigger");
    let drag_nodes0 = h.shell.titlebar().drag_nodes();
    assert_eq!(drag_nodes0.len(), 2);
    let kx_trigger0 = h.shell.titlebar().kytrix_trigger_node();
    let min_btn0 = h
        .shell
        .titlebar()
        .minimize_button_node()
        .expect("minimize button");
    let max_btn0 = h
        .shell
        .titlebar()
        .maximize_button_node()
        .expect("maximize button");
    let close_btn0 = h
        .shell
        .titlebar()
        .close_button_node()
        .expect("close button");
    let sb_left_children0: Vec<NodeId> = h
        .headless
        .window(h.win_id)
        .expect("win")
        .children(h.shell.statusbar().left_slot_node())
        .to_vec();
    let sb_left_items0 = h.shell.statusbar().left_slot_item_nodes();
    let sb_left_divs0 = h.shell.statusbar().left_slot_divider_nodes();
    assert_eq!(sb_left_items0.len(), 4);
    assert_eq!(sb_left_divs0.len(), 3);
    assert_eq!(sb_left_children0.len(), 7);

    let send_ws = |h: &TestHarness, rtt_ms: u32| {
        let updated_at = UnixMillis::new(1_784_125_800_000 + i64::from(rtt_ms) * 1000).expect("ts");
        let _ = h.market_ws_tx.send(Arc::from(vec![WsConnectionMetrics {
            id: SmolStr::new_static("binance:spot"),
            label: SmolStr::new_static("Binance"),
            short_label: SmolStr::new_static("BIN"),
            scope: SmolStr::new_static("spot"),
            kind: WsMetricKind::ActiveStream,
            state: WsConnectionState::Connected,
            rtt_ms: Some(rtt_ms),
            updated_at,
        }]));
        let _ = h.kytrix_ws_tx.send(Some(WsConnectionMetrics {
            id: SmolStr::new_static("kytrix:ws"),
            label: SmolStr::new_static("Kytrix"),
            short_label: SmolStr::new_static("KYX"),
            scope: SmolStr::new_static("api"),
            kind: WsMetricKind::ActiveStream,
            state: WsConnectionState::Connected,
            rtt_ms: Some(rtt_ms + 5),
            updated_at,
        }));
    };

    for (sec, rtt) in [(1, 18), (2, 24), (3, 30)] {
        let ts: Timestamp = format!("2026-07-15T14:30:0{sec}Z").parse().expect("ts");
        h.set_clock(ts);
        send_ws(&h, rtt);
        h.step_ms(16.0);
        assert_eq!(
            h.shell.titlebar().workspace_trigger_node(),
            Some(ws_trigger0)
        );
        assert_eq!(h.shell.titlebar().drag_nodes(), drag_nodes0);
        assert_eq!(h.shell.titlebar().kytrix_trigger_node(), kx_trigger0);
        assert_eq!(h.shell.titlebar().minimize_button_node(), Some(min_btn0));
        assert_eq!(h.shell.titlebar().maximize_button_node(), Some(max_btn0));
        assert_eq!(h.shell.titlebar().close_button_node(), Some(close_btn0));
        assert_eq!(h.shell.statusbar().left_slot_item_nodes(), sb_left_items0);
        assert_eq!(h.shell.statusbar().left_slot_divider_nodes(), sb_left_divs0);
        assert_eq!(
            h.headless
                .window(h.win_id)
                .expect("win")
                .children(h.shell.statusbar().left_slot_node()),
            sb_left_children0.as_slice()
        );
    }

    h.shell.statusbar_mut().toggle_sessions_popover();
    h.step_ms(16.0);
    assert!(h.shell.statusbar().sessions_popover_open());
    let sb_card0 = h
        .shell
        .statusbar()
        .active_card_node()
        .expect("sessions card");
    let utc_node0 = h
        .shell
        .statusbar()
        .sessions_utc_node()
        .expect("sessions utc");
    assert_eq!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .text_content(utc_node0)
            .expect("utc text")
            .text
            .as_str(),
        "UTC 14:30:03"
    );

    h.set_clock("2026-07-15T14:30:04Z".parse().expect("ts"));
    send_ws(&h, 33);
    h.step_ms(16.0);
    h.set_clock("2026-07-15T14:30:05Z".parse().expect("ts"));
    h.step_ms(16.0);
    assert_eq!(h.shell.statusbar().active_card_node(), Some(sb_card0));
    assert_eq!(h.shell.statusbar().sessions_utc_node(), Some(utc_node0));
    assert_eq!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .text_content(utc_node0)
            .expect("utc text")
            .text
            .as_str(),
        "UTC 14:30:05"
    );
    h.shell.statusbar_mut().close_popovers();
    h.step_ms(180.0);

    let ws_pt = h.node_center(ws_trigger0);
    h.move_pointer(ws_pt);
    h.pointer_down(ws_pt);
    h.set_clock("2026-07-15T14:30:06Z".parse().expect("ts"));
    send_ws(&h, 40);
    h.step_ms(16.0);
    h.pointer_up(ws_pt);
    h.step_ms(16.0);
    assert!(h.shell.workspace_popover().is_open());
    h.key_down(KeyCode::Escape, Modifiers::default());
    h.step_ms(180.0);
    assert!(!h.shell.workspace_popover().is_open());

    let conn_trigger = h.shell.statusbar().right_slot_node();
    let conn_pt = h.node_center(conn_trigger);
    h.move_pointer(conn_pt);
    h.pointer_down(conn_pt);
    h.set_clock("2026-07-15T14:30:07Z".parse().expect("ts"));
    send_ws(&h, 45);
    h.step_ms(16.0);
    h.pointer_up(conn_pt);
    h.step_ms(16.0);
    assert!(h.shell.statusbar().connection_popover_open());

    let conn_card0 = h
        .shell
        .statusbar()
        .active_card_node()
        .expect("connection center card");
    for sec in [8, 9] {
        let ts: Timestamp = format!("2026-07-15T14:30:0{sec}Z").parse().expect("ts");
        h.set_clock(ts);
        send_ws(&h, 50 + sec);
        h.step_ms(16.0);
        assert_eq!(h.shell.statusbar().active_card_node(), Some(conn_card0));
    }
    h.key_down(KeyCode::Escape, Modifiers::default());
    h.step_ms(180.0);
    assert!(!h.shell.statusbar().connection_popover_open());

    let kx_btn = h.shell.titlebar().kytrix_trigger_node();
    let kx_pt = h.node_center(kx_btn);
    h.move_pointer(kx_pt);
    h.step_ms(16.0);
    assert!(h.headless.window(h.win_id).expect("win").is_hovered(kx_btn));
    for sec in 10..15 {
        let ts: Timestamp = format!("2026-07-15T14:30:{sec}Z").parse().expect("ts");
        h.set_clock(ts);
        send_ws(&h, 60 + sec);
        h.step_ms(16.0);
        assert_eq!(h.shell.titlebar().kytrix_trigger_node(), kx_btn);
        assert!(h.headless.window(h.win_id).expect("win").is_hovered(kx_btn));
    }
}

#[test]
fn shell_sash_drag_keeps_resize_cursor_across_leave_and_key_events() {
    let mut h = TestHarness::build(false, None, "2026-06-15T12:00:00Z".parse().expect("ts"));
    h.step_ms(16.0);

    assert_eq!(WORKSPACE_INSET_X_PX, 4.0);
    assert_eq!(STATUSBAR_INSET_X_PX, 4.0);

    let first_pane = h.shell.manager().stage().pane_ids()[0].clone();
    let split_btn = h
        .shell
        .manager()
        .stage()
        .pane_chrome_nodes(&first_pane)
        .expect("chrome")
        .split_button;
    h.click_node(split_btn);
    h.step_ms(16.0);
    let pop1 = h
        .shell
        .manager()
        .stage()
        .active_popover_root()
        .expect("split menu 1");
    let horiz_item = h.headless.window(h.win_id).expect("win").children(pop1)[0];
    h.click_node(horiz_item);
    for _ in 0..40 {
        if !h.step_ms(16.6) {
            break;
        }
    }

    let split_btn_2 = h
        .shell
        .manager()
        .stage()
        .pane_chrome_nodes(&first_pane)
        .expect("chrome 2")
        .split_button;
    h.click_node(split_btn_2);
    h.step_ms(16.0);
    let pop2 = h
        .shell
        .manager()
        .stage()
        .active_popover_root()
        .expect("split menu 2");
    let vert_item = h.headless.window(h.win_id).expect("win").children(pop2)[2];
    h.click_node(vert_item);
    for _ in 0..40 {
        if !h.step_ms(16.6) {
            break;
        }
    }

    let splits = h.shell.manager().stage().tree().split_ids();
    assert_eq!(splits.len(), 2);

    for split_id in splits {
        let orientation = h
            .shell
            .manager()
            .stage()
            .tree()
            .orientation(split_id)
            .expect("orientation");
        let expected_cursor = match orientation {
            widget::persistence::SplitOrientation::Horizontal => Cursor::ResizeEw,
            widget::persistence::SplitOrientation::Vertical => Cursor::ResizeNs,
        };
        let sash = h
            .shell
            .manager()
            .stage()
            .sash_node(split_id)
            .expect("sash node");
        let center = h.node_center(sash);
        let before_ratio = h
            .shell
            .manager()
            .stage()
            .tree()
            .ratio(split_id)
            .expect("ratio");

        h.move_pointer(center);
        assert_eq!(h.shell.current_cursor(), expected_cursor);

        h.pointer_down(center);
        assert_eq!(h.shell.current_cursor(), expected_cursor);
        assert_eq!(
            h.headless.window(h.win_id).expect("win").pointer_capture(),
            Some(sash)
        );
        h.step_ms(16.0);

        let drag_pt = match orientation {
            widget::persistence::SplitOrientation::Horizontal => {
                LogicalPoint::new(px(center.x.0 - 110.0), px(center.y.0 + 35.0))
            }
            widget::persistence::SplitOrientation::Vertical => {
                LogicalPoint::new(px(center.x.0 + 35.0), px(center.y.0 - 110.0))
            }
        };
        h.move_pointer(drag_pt);
        assert_eq!(h.shell.current_cursor(), expected_cursor);

        {
            let (win, reactive) = h
                .headless
                .window_and_reactive_mut(h.win_id)
                .expect("window");
            let _ = h
                .shell
                .handle_input(win, reactive, &InputKind::PointerLeave);
        }
        assert_eq!(h.shell.current_cursor(), expected_cursor);

        h.key_down(KeyCode::ShiftLeft, Modifiers::SHIFT);
        assert_eq!(h.shell.current_cursor(), expected_cursor);

        h.step_ms(16.0);
        let after_ratio = h
            .shell
            .manager()
            .stage()
            .tree()
            .ratio(split_id)
            .expect("ratio");
        assert_ne!(after_ratio, before_ratio);

        let release_pt = h.node_center(h.shell.titlebar().drag_nodes()[0]);
        h.pointer_up(release_pt);
        assert_eq!(h.shell.current_cursor(), Cursor::Default);
        assert_eq!(
            h.headless.window(h.win_id).expect("win").pointer_capture(),
            None
        );
        h.step_ms(16.0);
    }
}

#[test]
fn overlays_first_open_multiframe_hitboxes_align_without_prior_click() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);

    let kx_trigger = h.shell.titlebar().kytrix_trigger_node();
    h.click_node(kx_trigger);
    h.step_ms(1.0);
    for _ in 0..12 {
        h.step_ms(16.0);
    }
    assert!(h.shell.kytrix_popover().is_open());
    let settings_btn = h
        .shell
        .kytrix_popover()
        .settings_button_node()
        .expect("kytrix popover settings button");
    h.click_node(settings_btn);
    h.step_ms(1.0);
    for _ in 0..12 {
        h.step_ms(16.0);
    }
    assert!(h.shell.settings_modal().is_open());

    let (close_btn, close_rect) = {
        let modal = h
            .shell
            .settings_modal()
            .active_modal_node()
            .expect("settings modal");
        let win = h.headless.window(h.win_id).expect("win");
        let btn = find_node_by_a11y_label(win, modal, "Close modal").expect("settings close btn");
        let rect = win.node_rect(btn).expect("close rect");
        (btn, rect)
    };
    let close_upper_right = LogicalPoint::new(
        px(close_rect.origin.x.0 + close_rect.size.width.0 - 2.0),
        px(close_rect.origin.y.0 + 2.0),
    );
    h.move_pointer(close_upper_right);
    assert!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .is_hovered(close_btn),
        "settings close button upper-right must hover immediately after enter animation settles"
    );
    assert_eq!(h.shell.current_cursor(), Cursor::Pointer);
    h.click_point(close_upper_right);
    h.step_ms(180.0);
    assert!(!h.shell.settings_modal().is_open());

    let ws_trigger = h
        .shell
        .titlebar()
        .workspace_trigger_node()
        .expect("workspace trigger");
    h.click_node(ws_trigger);
    h.step_ms(1.0);
    for _ in 0..12 {
        h.step_ms(16.0);
    }
    assert!(h.shell.workspace_popover().is_open());

    let (add_btn, add_rect) = {
        let card = h
            .shell
            .workspace_popover()
            .active_card_node()
            .expect("workspace card");
        let add_label = h
            .shell
            .host()
            .language
            .translate()
            .text("shell.workspace.add");
        let win = h.headless.window(h.win_id).expect("win");
        let btn =
            find_node_by_a11y_label(win, card, add_label.as_str()).expect("workspace add btn");
        let rect = win.node_rect(btn).expect("add rect");
        (btn, rect)
    };
    let add_bottom_right = LogicalPoint::new(
        px(add_rect.origin.x.0 + add_rect.size.width.0 - 2.0),
        px(add_rect.origin.y.0 + add_rect.size.height.0 - 2.0),
    );
    h.move_pointer(add_bottom_right);
    assert!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .is_hovered(add_btn),
        "workspace popover add button must hover accurately after enter animation settles"
    );
    assert_eq!(h.shell.current_cursor(), Cursor::Pointer);
    h.click_point(add_bottom_right);
    h.step_ms(16.0);
    assert!(h.shell.workspace_popover().has_active_form());
    h.key_down(KeyCode::Escape, Modifiers::default());
    h.step_ms(16.0);
    h.key_down(KeyCode::Escape, Modifiers::default());
    h.step_ms(180.0);
    assert!(!h.shell.workspace_popover().is_open());

    let conn_trigger = h.shell.statusbar().right_slot_node();
    h.click_node(conn_trigger);
    h.step_ms(1.0);
    for _ in 0..12 {
        h.step_ms(16.0);
    }
    assert!(h.shell.statusbar().connection_popover_open());

    let (connect_btn, connect_rect) = {
        let card = h
            .shell
            .statusbar()
            .active_card_node()
            .expect("connection center card");
        let connect_label = h
            .shell
            .host()
            .language
            .translate()
            .text("shell.connection_center.connect");
        let win = h.headless.window(h.win_id).expect("win");
        let card_rect = win.node_geometry(card).expect("conn card geom").world_rect;
        let trigger_rect = win
            .node_geometry(conn_trigger)
            .expect("conn trigger geom")
            .world_rect;
        let card_right = card_rect.origin.x.0 + card_rect.size.width.0;
        let trigger_right = trigger_rect.origin.x.0 + trigger_rect.size.width.0;
        assert!(
            (card_right - trigger_right).abs() <= 4.0,
            "connection center popover must end-align with right status slot: card_right={card_right}, trigger_right={trigger_right}"
        );
        let btn =
            find_node_by_a11y_label(win, card, connect_label.as_str()).expect("venue connect btn");
        let rect = win.node_rect(btn).expect("connect rect");
        (btn, rect)
    };
    let connect_bottom_right = LogicalPoint::new(
        px(connect_rect.origin.x.0 + connect_rect.size.width.0 - 2.0),
        px(connect_rect.origin.y.0 + connect_rect.size.height.0 - 2.0),
    );
    h.move_pointer(connect_bottom_right);
    assert!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .is_hovered(connect_btn),
        "connection center connect button must hover accurately after enter animation settles"
    );
    assert_eq!(h.shell.current_cursor(), Cursor::Pointer);
    h.key_down(KeyCode::Escape, Modifiers::default());
    h.step_ms(180.0);
    assert!(!h.shell.statusbar().connection_popover_open());

    h.shell.statusbar_mut().toggle_ws_popover();
    h.step_ms(1.0);
    for _ in 0..12 {
        h.step_ms(16.0);
    }
    assert!(h.shell.statusbar().ws_popover_open());
    let (ws_card, ws_rect) = {
        let card = h
            .shell
            .statusbar()
            .active_card_node()
            .expect("ws popover card");
        let win = h.headless.window(h.win_id).expect("win");
        let rect = win.node_rect(card).expect("ws card rect");
        (card, rect)
    };
    let ws_top_left = LogicalPoint::new(px(ws_rect.origin.x.0 + 4.0), px(ws_rect.origin.y.0 + 4.0));
    let ws_hit = h
        .headless
        .window(h.win_id)
        .expect("win")
        .hit_test(ws_top_left)
        .expect("ws top-left hit");
    assert!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .is_same_or_ancestor(ws_card, ws_hit),
        "status bar ws popover top-left edge must hit card accurately after enter animation settles"
    );
}

#[test]
fn shell_pane_drag_overhangs_titlebar_statusbar_and_handles_global_escape_and_blur() {
    let mut h = TestHarness::build(false, None, Timestamp::from_second(1_760_000_000).unwrap());
    let first_pane = h.shell.manager().stage().pane_ids()[0].clone();
    let split_btn = h
        .shell
        .manager()
        .stage()
        .pane_chrome_nodes(&first_pane)
        .expect("first pane chrome")
        .split_button;
    h.click_node(split_btn);
    h.step_ms(16.0);
    let pop = h
        .shell
        .manager()
        .stage()
        .active_popover_root()
        .expect("split dropdown");
    let keep_left_item = h.headless.window(h.win_id).expect("win").children(pop)[0];
    h.click_node(keep_left_item);
    for _ in 0..40 {
        if !h.step_ms(16.6) {
            break;
        }
    }
    let panes = h.shell.manager().stage().pane_ids();
    assert_eq!(panes.len(), 2);

    let left_pane = panes[0].clone();
    let left_nodes = h
        .shell
        .manager()
        .stage()
        .pane_chrome_nodes(&left_pane)
        .expect("left pane chrome");
    let (grab, middle_header) = {
        let win = h.headless.window(h.win_id).expect("win");
        let handle_rect = win.node_rect(left_nodes.drag_handle).expect("handle rect");
        let slot_rect = win.node_rect(left_nodes.header_slot).expect("slot rect");
        if let Some(max_btn) = h.shell.titlebar().maximize_button_node() {
            let max_icon = win.children(max_btn)[0];
            assert_eq!(
                win.image_content(max_icon).expect("tb max").resource_id,
                ui::controls::icon::IconName::Maximize.resource_id()
            );
        }
        (handle_rect.center(), slot_rect.center())
    };
    let ws_slot = h.shell.workspace_slot_node();
    let ws_z = |h: &TestHarness| -> i32 {
        dump_dom_nodes(h.headless.window(h.win_id).expect("win"))
            .into_iter()
            .find(|n| n.id == ws_slot)
            .map_or(0, |n| n.z_index)
    };
    assert_eq!(ws_z(&h), LocalLayer::Base as i32);

    h.move_pointer(middle_header);
    assert_ne!(h.shell.current_cursor(), Cursor::Grab);
    h.pointer_down(middle_header);
    h.step_ms(16.0);
    h.move_pointer(LogicalPoint::new(
        px(middle_header.x.0 + 120.0),
        px(middle_header.y.0 + 60.0),
    ));
    h.step_ms(16.0);
    assert!(!h.shell.manager().is_drag_visual_active());
    {
        let (win, reactive) = h.headless.window_and_reactive_mut(h.win_id).expect("win");
        let _ = h.shell.handle_input(
            win,
            reactive,
            &InputKind::PointerUp {
                position: middle_header,
                button: PointerButton::Primary,
                modifiers: Modifiers::default(),
            },
        );
    }
    h.step_ms(16.0);

    let titlebar_before = h.headless.readback(h.win_id).expect("before shot");

    h.move_pointer(grab);
    assert_eq!(h.shell.current_cursor(), Cursor::Grab);
    h.pointer_down(grab);
    assert_eq!(h.shell.current_cursor(), Cursor::Grabbing);
    h.step_ms(16.0);
    let over_titlebar = LogicalPoint::new(px(grab.x.0 + 180.0), px(10.0));
    h.move_pointer(over_titlebar);
    let anim_after_lift = h.step_ms(16.0);
    assert!(anim_after_lift);
    assert_eq!(ws_z(&h), LocalLayer::Overlay as i32);
    assert_eq!(h.shell.current_cursor(), Cursor::Grabbing);

    for _ in 0..20 {
        h.step_ms(16.6);
    }
    let titlebar_during = h.headless.readback(h.win_id).expect("during shot");
    let top_diff = titlebar_before
        .region_stats(
            (over_titlebar.x.0 as u32).saturating_sub(20),
            4,
            120,
            (TITLEBAR_HEIGHT as u32).saturating_sub(8),
            [0, 0, 0, 0],
            0,
        )
        .mean_rgba;
    let during_stats = titlebar_during
        .region_stats(
            (over_titlebar.x.0 as u32).saturating_sub(20),
            4,
            120,
            (TITLEBAR_HEIGHT as u32).saturating_sub(8),
            [0, 0, 0, 0],
            0,
        )
        .mean_rgba;
    let delta = (top_diff[0] - during_stats[0]).abs()
        + (top_diff[1] - during_stats[1]).abs()
        + (top_diff[2] - during_stats[2]).abs();
    assert!(
        delta > 3.0,
        "floating 1:1 pane dragged over titlebar must visibly paint above titlebar (delta={delta})"
    );

    assert!(h.key_down(KeyCode::Escape, Modifiers::default()));
    let mut settled = false;
    for _ in 0..40 {
        if !h.step_ms(16.6) {
            settled = true;
            break;
        }
    }
    assert!(settled);
    assert_eq!(ws_z(&h), LocalLayer::Base as i32);
    assert!(!h.shell.manager().is_drag_visual_active());

    h.pointer_down(grab);
    h.step_ms(16.0);
    h.move_pointer(LogicalPoint::new(px(grab.x.0 + 160.0), px(845.0)));
    h.step_ms(16.0);
    assert_eq!(ws_z(&h), LocalLayer::Overlay as i32);
    {
        let (win, reactive) = h.headless.window_and_reactive_mut(h.win_id).expect("win");
        let _ = h.shell.handle_input(
            win,
            reactive,
            &InputKind::WindowFocusChanged { focused: false },
        );
    }
    for _ in 0..40 {
        if !h.step_ms(16.6) {
            break;
        }
    }
    assert_eq!(ws_z(&h), LocalLayer::Base as i32);
    assert!(!h.shell.manager().is_drag_visual_active());
}

#[test]
fn shell_tick_frame_drives_pane_add_and_close_lifecycle_animations() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);
    h.step_ms(16.0);

    let first_pane = h.shell.manager().stage().pane_ids()[0].clone();
    let split_btn = h
        .shell
        .manager()
        .stage()
        .pane_chrome_nodes(&first_pane)
        .expect("chrome nodes")
        .split_button;
    h.click_node(split_btn);
    h.step_ms(16.0);
    let pop = h
        .shell
        .manager()
        .stage()
        .active_popover_root()
        .expect("split menu");
    let keep_left_item = h.headless.window(h.win_id).expect("win").children(pop)[0];
    h.click_node(keep_left_item);
    let animating_after_split = h.step_ms(16.0);
    assert!(animating_after_split);
    assert_eq!(h.shell.manager().stage().pane_count(), 2);

    let mut settled_split = false;
    for _ in 0..40 {
        if !h.step_ms(16.6) {
            settled_split = true;
            break;
        }
    }
    assert!(settled_split);
    assert!(!h.shell.manager().lifecycle_state().is_animating);

    let panes = h.shell.manager().stage().pane_ids();
    assert_eq!(panes.len(), 2);
    let second_pane = panes[1].clone();
    let close_btn = h
        .shell
        .manager()
        .stage()
        .pane_chrome_nodes(&second_pane)
        .expect("close btn")
        .close_button;
    h.click_node(close_btn);
    let animating_after_close = h.step_ms(16.0);
    assert!(animating_after_close);
    assert_eq!(h.shell.manager().stage().pane_count(), 1);
    assert_eq!(
        h.shell.manager().stage().pane_ids(),
        vec![first_pane.clone()]
    );

    let mut settled_close = false;
    for _ in 0..40 {
        if !h.step_ms(16.6) {
            settled_close = true;
            break;
        }
    }
    assert!(settled_close);
    assert!(!h.shell.manager().lifecycle_state().is_animating);
    assert_eq!(h.shell.manager().stage().pane_count(), 1);
    assert_eq!(h.shell.manager().stage().pane_ids(), vec![first_pane]);
}

#[test]
fn workspace_popover_12_workspaces_number_icons_and_alignment() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build_with_workspaces(false, None, fixed, Some(12));
    h.resize(1280.0, 900.0);

    let theme = h.shell.host().current_theme(h.headless.reactive());
    let trigger = h
        .shell
        .titlebar()
        .workspace_trigger_node()
        .expect("ws trigger");
    h.click_node(trigger);
    h.step_ms(16.0);
    h.step_ms(160.0);
    assert!(h.shell.workspace_popover().is_open());

    let card = h
        .shell
        .workspace_popover()
        .active_card_node()
        .expect("ws popover card");

    let expected_icons = [
        IconName::NumberSquareOneFill,
        IconName::NumberSquareTwoFill,
        IconName::NumberSquareThreeFill,
        IconName::NumberSquareFourFill,
        IconName::NumberSquareFiveFill,
        IconName::NumberSquareSixFill,
        IconName::NumberSquareSevenFill,
        IconName::NumberSquareEightFill,
        IconName::NumberSquareNineFill,
    ];

    let ws10_text_node = {
        let win = h.headless.window(h.win_id).expect("win");
        let mut name_xs = Vec::with_capacity(12);
        let mut ws10_node = None;
        for idx in 1..=12 {
            let label = format!("Workspace {idx}");
            let text_node = h
                .collect_subtree_texts(card)
                .into_iter()
                .find(|(_, t)| t.as_str() == label)
                .map(|(n, _)| n)
                .expect("workspace row text");
            if idx == 10 {
                ws10_node = Some(text_node);
            }
            let select_area = win.parent(text_node).expect("select_area");
            let children = win.children(select_area);
            assert_eq!(children.len(), 2);
            let leading = children[0];
            if idx <= 9 {
                let img = win.image_content(leading).expect("row icon");
                assert_eq!(img.resource_id, expected_icons[idx - 1].resource_id());
                let expected_color = if idx == 1 {
                    theme.palette.accent
                } else {
                    theme.palette.text_muted
                };
                assert_color_close(img.tint, expected_color);
            } else {
                assert!(win.image_content(leading).is_none());
                assert!(win.children(leading).is_empty());
                let spacer_r = win.node_geometry(leading).expect("spacer geom").world_rect;
                assert!((spacer_r.size.width.0 - 16.0).abs() <= 0.5);
                assert!((spacer_r.size.height.0 - 16.0).abs() <= 0.5);
            }
            let text_r = win.node_geometry(text_node).expect("text geom").world_rect;
            name_xs.push(text_r.origin.x.0);
        }

        let baseline_x = name_xs[0];
        for (i, &x) in name_xs.iter().enumerate() {
            assert!(
                (x - baseline_x).abs() <= 0.5,
                "row {} text_x={x} != row 0 text_x={baseline_x}",
                i + 1
            );
        }
        ws10_node.expect("ws10")
    };

    {
        let win = h.headless.window_mut(h.win_id).expect("win");
        if let Some(sv) = widget::headless::assertions::dom_nodes(win)
            .into_iter()
            .find(|n| n.a11y_role == Some(accesskit::Role::ScrollView))
            .map(|n| n.id)
        {
            let _ = win.set_scroll_offset(sv, LogicalPoint::new(px(0.0), px(200.0)));
        }
    }
    h.step_ms(16.0);
    let ws10_center = {
        let win = h.headless.window(h.win_id).expect("win");
        let r = win.node_screen_rect(ws10_text_node);
        LogicalPoint::new(
            px(r.origin.x.0 + r.size.width.0 * 0.5),
            px(r.origin.y.0 + r.size.height.0 * 0.5),
        )
    };
    h.click_point(ws10_center);
    h.step_ms(16.0);
    h.step_ms(160.0);
    assert!(!h.shell.workspace_popover().is_open());
    assert_eq!(
        h.shell.manager().active_id(),
        &h.shell.manager().entries()[9].id
    );

    let win = h.headless.window(h.win_id).expect("win");
    let trigger_icon = win.children(trigger)[0];
    assert_eq!(
        win.image_content(trigger_icon)
            .expect("trigger icon")
            .resource_id,
        IconName::BlueprintFill.resource_id()
    );
}

struct MockBytesBody(Option<Bytes>);

impl Body for MockBytesBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
    ) -> Poll<Option<Result<HyperFrame<Self::Data>, Self::Error>>> {
        match self.0.take() {
            Some(bytes) => Poll::Ready(Some(Ok(HyperFrame::data(bytes)))),
            None => Poll::Ready(None),
        }
    }

    fn is_end_stream(&self) -> bool {
        self.0.is_none()
    }

    fn size_hint(&self) -> SizeHint {
        let len = self.0.as_ref().map_or(0, Bytes::len) as u64;
        SizeHint::with_exact(len)
    }
}

struct MockAvatarServer {
    base_url: String,
    blue_hits: Arc<AtomicUsize>,
    green_hits: Arc<AtomicUsize>,
    svg_hits: Arc<AtomicUsize>,
    shutdown: CancellationToken,
}

impl MockAvatarServer {
    fn start(rt: &tokio::runtime::Handle) -> Self {
        let blue_png = encode_solid_png(32, 32, [40, 120, 220, 255]);
        let green_png = encode_solid_png(32, 32, [30, 200, 90, 255]);
        let blue_hits = Arc::new(AtomicUsize::new(0));
        let green_hits = Arc::new(AtomicUsize::new(0));
        let svg_hits = Arc::new(AtomicUsize::new(0));
        let shutdown = CancellationToken::new();

        let (addr_tx, addr_rx) = std::sync::mpsc::channel();
        let b_hits = Arc::clone(&blue_hits);
        let g_hits = Arc::clone(&green_hits);
        let s_hits = Arc::clone(&svg_hits);
        let task_cancel = shutdown.clone();
        let task_rt = rt.clone();
        rt.spawn(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
            let addr = listener.local_addr().expect("addr");
            let _ = addr_tx.send(addr);
            loop {
                let stream = tokio::select! {
                    biased;
                    _ = task_cancel.cancelled() => break,
                    res = listener.accept() => match res {
                        Ok((s, _)) => s,
                        Err(_) => break,
                    }
                };
                let b_hits = Arc::clone(&b_hits);
                let g_hits = Arc::clone(&g_hits);
                let s_hits = Arc::clone(&s_hits);
                let b_png = blue_png.clone();
                let g_png = green_png.clone();
                task_rt.spawn(async move {
                    let io = TokioIo::new(stream);
                    let _ = http1::Builder::new()
                        .serve_connection(
                            io,
                            service_fn(move |req: Request<Incoming>| {
                                let b_hits = Arc::clone(&b_hits);
                                let g_hits = Arc::clone(&g_hits);
                                let s_hits = Arc::clone(&s_hits);
                                let b_png = b_png.clone();
                                let g_png = g_png.clone();
                                async move {
                                    let path = req.uri().path().to_owned();
                                    let mut body = req.into_body();
                                    while let Some(Ok(_)) =
                                        poll_fn(|cx| Pin::new(&mut body).poll_frame(cx)).await
                                    {
                                    }
                                    let (status, payload) = match path.as_str() {
                                        "/avatar-blue.png" => {
                                            b_hits.fetch_add(1, Ordering::AcqRel);
                                            (StatusCode::OK, b_png)
                                        }
                                        "/avatar-green.png" => {
                                            g_hits.fetch_add(1, Ordering::AcqRel);
                                            (StatusCode::OK, g_png)
                                        }
                                        "/masquerade-vector" => {
                                            s_hits.fetch_add(1, Ordering::AcqRel);
                                            (
                                                StatusCode::OK,
                                                Bytes::from_static(
                                                    b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"16\" height=\"16\"><rect width=\"16\" height=\"16\"/></svg>",
                                                ),
                                            )
                                        }
                                        "/500.png" => {
                                            (StatusCode::INTERNAL_SERVER_ERROR, Bytes::new())
                                        }
                                        "/corrupt.png" => (
                                            StatusCode::OK,
                                            Bytes::from_static(b"not-a-valid-png-payload"),
                                        ),
                                        _ => (StatusCode::NOT_FOUND, Bytes::new()),
                                    };
                                    Ok::<_, Infallible>(
                                        Response::builder()
                                            .status(status)
                                            .body(MockBytesBody(
                                                (!payload.is_empty()).then_some(payload),
                                            ))
                                            .expect("resp"),
                                    )
                                }
                            }),
                        )
                        .await;
                });
            }
        });
        let addr = addr_rx.recv().expect("server addr");
        Self {
            base_url: format!("http://{addr}"),
            blue_hits,
            green_hits,
            svg_hits,
            shutdown,
        }
    }
}

impl Drop for MockAvatarServer {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

#[test]
fn kytrix_popover_signed_in_remote_avatar_disk_cache_fallbacks_badges_and_channels() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let cache_dir = TempDir::new().expect("avatar cache dir");
    let avatar_store = build_loopback_avatar_store(
        cache_dir.path().to_path_buf(),
        SmolStr::new_static("127.0.0.1"),
    );

    let mut h = TestHarness::build_with_avatar_store(None, fixed, avatar_store);
    let server = MockAvatarServer::start(h.rt.handle());
    let blue_url = format!("{}/avatar-blue.png", server.base_url);
    let green_url = format!("{}/avatar-green.png", server.base_url);

    let theme = h.shell.host().current_theme(h.headless.reactive());

    h.kytrix
        .set_session(AuthSessionState::SignedIn(AccountIdentity {
            user_id: SmolStr::new_static("user-kx-1"),
            display_name: SmolStr::new_static("Alice Trader"),
            plan: PlanCode::Free,
            identities: vec![
                LinkedIdentity {
                    provider: OAuthProvider::Google,
                    display_handle: Some(SmolStr::new_static("alice@gmail.com")),
                    avatar_url: Some(SmolStr::new(&blue_url)),
                },
                LinkedIdentity {
                    provider: OAuthProvider::X,
                    display_handle: Some(SmolStr::new_static("@alice_x")),
                    avatar_url: None,
                },
            ],
        }));
    h.step_ms(16.0);

    let kx_trigger = h.shell.titlebar().kytrix_trigger_node();
    h.click_node(kx_trigger);
    h.step_ms(16.0);
    h.step_ms(160.0);
    assert!(h.shell.kytrix_popover().is_open());

    let card = h
        .shell
        .kytrix_popover()
        .active_card_node()
        .expect("kytrix card");
    let avatar_node0 = h.shell.kytrix_popover().avatar_node().expect("avatar node");
    {
        let win = h.headless.window(h.win_id).expect("win");
        let card_rect = win.node_geometry(card).expect("card geom").world_rect;
        let trig_rect = win
            .node_geometry(kx_trigger)
            .expect("trigger geom")
            .world_rect;
        assert!((card_rect.size.width.0 - KYTRIX_POPOVER_WIDTH).abs() < 1.0);
        let card_right = card_rect.origin.x.0 + card_rect.size.width.0;
        let trig_right = trig_rect.origin.x.0 + trig_rect.size.width.0;
        assert!(
            (card_right - trig_right).abs() <= 4.0,
            "KytrixPopover must PopupAlign::End with trigger: card_right={card_right}, trig_right={trig_right}"
        );
        let card_vis = win.visual_style(card).expect("card vis");
        assert_eq!(card_vis.backdrop_blur.0, FLOATING_BACKDROP_BLUR_PX);
        assert_eq!(card_vis.background, theme.palette.glass_floating);

        let badge = h.shell.kytrix_popover().badge_node().expect("badge");
        assert_color_close(
            win.visual_style(badge).expect("badge vis").background,
            theme.palette.success_soft,
        );
        let badge_txt = win.children(badge)[0];
        assert_eq!(
            win.text_content(badge_txt).expect("badge").text.as_str(),
            "Free"
        );

        let ch_icon = h
            .shell
            .kytrix_popover()
            .channel_icon_node()
            .expect("channel icon");
        assert_eq!(
            win.image_content(ch_icon).expect("ch icon").resource_id,
            IconName::BrandGoogle.resource_id()
        );
        let ch_handle = h
            .shell
            .kytrix_popover()
            .channel_handle_node()
            .expect("channel handle");
        assert_eq!(
            win.text_content(ch_handle).expect("handle").text.as_str(),
            "alice@gmail.com"
        );
        let subtree_texts = h.collect_subtree_texts(card);
        assert!(!subtree_texts.iter().any(|(_, t)| t.as_str() == "@alice_x"));
    }

    h.wait_until(Duration::from_secs(3), |h| {
        let win = h.headless.window(h.win_id).expect("win");
        win.image_content(avatar_node0).is_some_and(|img| {
            img.image.width == 32
                && img.image.height == 32
                && img.image.pixels.first().copied() == Some(40)
        })
    });
    assert_eq!(h.shell.kytrix_popover().avatar_node(), Some(avatar_node0));
    assert_eq!(server.blue_hits.load(Ordering::Acquire), 1);

    h.kytrix
        .set_session(AuthSessionState::SignedIn(AccountIdentity {
            user_id: SmolStr::new_static("user-kx-1"),
            display_name: SmolStr::new_static("Alice Trader"),
            plan: PlanCode::Plus,
            identities: vec![LinkedIdentity {
                provider: OAuthProvider::GitHub,
                display_handle: Some(SmolStr::new_static("alice-gh")),
                avatar_url: Some(SmolStr::new(&green_url)),
            }],
        }));
    h.wait_until(Duration::from_secs(3), |h| {
        let win = h.headless.window(h.win_id).expect("win");
        win.image_content(avatar_node0).is_some_and(|img| {
            img.image.width == 32
                && img.image.height == 32
                && img.image.pixels.get(1).copied() == Some(200)
        })
    });
    assert_eq!(h.shell.kytrix_popover().avatar_node(), Some(avatar_node0));
    assert_eq!(server.green_hits.load(Ordering::Acquire), 1);

    {
        let win = h.headless.window(h.win_id).expect("win");
        let badge = h.shell.kytrix_popover().badge_node().expect("badge");
        assert_color_close(
            win.visual_style(badge).expect("plus bg").background,
            theme.palette.info_soft,
        );
    }

    for (provider, expected_icon, handle_str) in [
        (OAuthProvider::Google, IconName::BrandGoogle, "g@k.io"),
        (OAuthProvider::GitHub, IconName::BrandGitHub, "gh-user"),
        (
            OAuthProvider::Microsoft,
            IconName::BrandMicrosoft,
            "ms@k.io",
        ),
        (OAuthProvider::Telegram, IconName::BrandTelegram, "tg-user"),
        (OAuthProvider::Discord, IconName::BrandDiscord, "disc-user"),
        (OAuthProvider::X, IconName::BrandX, "@x_user"),
    ] {
        h.kytrix
            .set_session(AuthSessionState::SignedIn(AccountIdentity {
                user_id: SmolStr::new_static("user-kx-1"),
                display_name: SmolStr::new_static("Alice Pro"),
                plan: PlanCode::Pro,
                identities: vec![LinkedIdentity {
                    provider,
                    display_handle: Some(SmolStr::new(handle_str)),
                    avatar_url: Some(SmolStr::new(&green_url)),
                }],
            }));
        h.step_ms(16.0);
        let win = h.headless.window(h.win_id).expect("win");
        let ch_icon = h
            .shell
            .kytrix_popover()
            .channel_icon_node()
            .expect("ch icon");
        assert_eq!(
            win.image_content(ch_icon).expect("icon").resource_id,
            expected_icon.resource_id()
        );
        let ch_handle = h
            .shell
            .kytrix_popover()
            .channel_handle_node()
            .expect("ch handle");
        assert_eq!(
            win.text_content(ch_handle).expect("handle").text.as_str(),
            handle_str
        );
        let badge = h.shell.kytrix_popover().badge_node().expect("badge");
        assert_color_close(
            win.visual_style(badge).expect("pro bg").background,
            theme.palette.accent_soft,
        );
    }

    let expected_fallback = ParsedSvg::parse(generate_gaze_avatar_svg("Alice Fallback").as_bytes())
        .expect("parse fallback svg")
        .rasterize(56, 56)
        .expect("rasterize fallback");

    for bad_url in [
        Some(format!("{}/404.png", server.base_url)),
        Some(format!("{}/500.png", server.base_url)),
        Some(format!("{}/corrupt.png", server.base_url)),
        Some("https://evil.example/avatar.png".to_owned()),
        None,
    ] {
        h.kytrix
            .set_session(AuthSessionState::SignedIn(AccountIdentity {
                user_id: SmolStr::new_static("user-fallback"),
                display_name: SmolStr::new_static("Alice Fallback"),
                plan: PlanCode::Free,
                identities: vec![LinkedIdentity {
                    provider: OAuthProvider::Google,
                    display_handle: Some(SmolStr::new_static("fb@k.io")),
                    avatar_url: bad_url.as_deref().map(SmolStr::new),
                }],
            }));
        if let Some(ref url) = bad_url {
            h.wait_until(Duration::from_secs(3), |h| {
                h.shell.avatar_controller().has_failed_url(url)
            });
        } else {
            h.step_ms(16.0);
        }
        h.wait_until(Duration::from_secs(3), |h| {
            let win = h.headless.window(h.win_id).expect("win");
            win.image_content(avatar_node0).is_some_and(|img| {
                img.image.width == 56
                    && img.image.height == 56
                    && img.image.pixels == expected_fallback.pixels
            })
        });
        let win = h.headless.window(h.win_id).expect("win");
        let img = win
            .image_content(avatar_node0)
            .expect("fallback avatar image");
        assert_eq!(img.image.width, 56);
        assert_eq!(img.image.height, 56);
        assert_eq!(img.image.pixels, expected_fallback.pixels);
    }

    let card_section = h
        .shell
        .kytrix_popover()
        .card_node()
        .expect("kytrix card section");
    h.click_node(card_section);
    h.step_ms(16.0);
    assert!(!h.shell.kytrix_popover().is_open());
    assert!(h.shell.settings_modal().is_open());
    assert_eq!(
        h.shell.settings_modal().active_page(),
        SettingsPageId::Account
    );

    h.shell.shutdown();
    drop(h);

    let avatar_store_cached = build_loopback_avatar_store(
        cache_dir.path().to_path_buf(),
        SmolStr::new_static("127.0.0.1"),
    );
    let mut h_cached = TestHarness::build_with_avatar_store(None, fixed, avatar_store_cached);
    h_cached
        .kytrix
        .set_session(AuthSessionState::SignedIn(AccountIdentity {
            user_id: SmolStr::new_static("user-kx-1"),
            display_name: SmolStr::new_static("Alice Trader"),
            plan: PlanCode::Free,
            identities: vec![LinkedIdentity {
                provider: OAuthProvider::Google,
                display_handle: Some(SmolStr::new_static("alice@gmail.com")),
                avatar_url: Some(SmolStr::new(&blue_url)),
            }],
        }));
    h_cached.step_ms(16.0);
    h_cached.shell.kytrix_popover_mut().open();
    h_cached.step_ms(16.0);
    let cached_avatar_node = h_cached
        .shell
        .kytrix_popover()
        .avatar_node()
        .expect("cached avatar node");
    h_cached.wait_until(Duration::from_secs(3), |h| {
        let win = h.headless.window(h.win_id).expect("win");
        win.image_content(cached_avatar_node).is_some_and(|img| {
            img.image.width == 32 && img.image.pixels.first().copied() == Some(40)
        })
    });
    assert_eq!(server.blue_hits.load(Ordering::Acquire), 1);
}

#[test]
fn kytrix_popover_signed_out_login_flow_bottom_bar_and_mutual_exclusion() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let auth_svc = Arc::new(ControllableAuthService::new(AuthSessionState::SignedOut));
    let mut h = TestHarness::build_with_auth(
        fixed,
        Arc::clone(&auth_svc) as Arc<dyn kytrix_model::ports::KytrixAuthService>,
    );
    h.resize(1280.0, 800.0);

    let kx_trigger = h.shell.titlebar().kytrix_trigger_node();
    h.click_node(kx_trigger);
    h.step_ms(16.0);
    h.step_ms(160.0);
    assert!(h.shell.kytrix_popover().is_open());

    {
        let win = h.headless.window(h.win_id).expect("win");
        assert!(h.shell.kytrix_popover().version_text_node().is_some());
        assert!(h.shell.kytrix_popover().update_button_node().is_none());
        let ver_node = h
            .shell
            .kytrix_popover()
            .version_text_node()
            .expect("ver node");
        assert!(
            win.text_content(ver_node)
                .expect("ver text")
                .text
                .starts_with('v')
        );
        let settings_btn = h
            .shell
            .kytrix_popover()
            .settings_button_node()
            .expect("settings btn");
        assert_eq!(win.tooltip(settings_btn), Some("Settings"));
    }

    let sign_in_btn = h
        .shell
        .kytrix_popover()
        .sign_in_button_node()
        .expect("sign in btn");
    {
        let card = h.shell.kytrix_popover().active_card_node().expect("card");
        let sub = h
            .shell
            .host()
            .language
            .translate()
            .text("shell.settings.account_card_signed_out_sub");
        assert!(h.collect_subtree_texts(card).iter().any(|(_, t)| t == &sub));
    }
    h.click_node(sign_in_btn);
    h.step_ms(16.0);
    assert!(!h.shell.kytrix_popover().is_open());
    assert!(!h.shell.settings_modal().is_open());
    assert!(h.shell.auth_login().is_active());
    assert!(h.shell.has_blocking_overlay());
    assert!(h.shell.auth_login().waiting_modal_node().is_some());
    assert_eq!(auth_svc.start_calls(), 1);
    h.wait_until(Duration::from_secs(2), |h| {
        h.shell
            .drain_host_commands()
            .iter()
            .any(|cmd| matches!(cmd, ShellHostCommand::OpenUrl(_)))
    });

    assert!(h.key_down(KeyCode::Escape, Modifiers::default()));
    h.step_ms(16.0);
    h.step_ms(160.0);
    assert!(!h.shell.auth_login().is_active());
    assert!(!h.shell.has_blocking_overlay());
    assert_eq!(auth_svc.cancel_calls(), 1);

    h.shell.kytrix_popover_mut().open();
    h.step_ms(16.0);
    h.step_ms(160.0);
    let sign_in_btn2 = h
        .shell
        .kytrix_popover()
        .sign_in_button_node()
        .expect("sign in btn 2");
    h.click_node(sign_in_btn2);
    h.step_ms(16.0);
    h.step_ms(160.0);
    assert!(h.shell.auth_login().is_active());
    let cancel_btn = h
        .shell
        .auth_login()
        .cancel_button_node()
        .expect("cancel btn");
    h.click_node(cancel_btn);
    h.step_ms(16.0);
    h.step_ms(160.0);
    assert!(!h.shell.auth_login().is_active());
    assert_eq!(auth_svc.cancel_calls(), 2);

    h.shell.kytrix_popover_mut().open();
    h.step_ms(16.0);
    h.step_ms(160.0);
    let sign_in_btn3 = h
        .shell
        .kytrix_popover()
        .sign_in_button_node()
        .expect("sign in btn 3");
    h.click_node(sign_in_btn3);
    h.step_ms(16.0);
    assert!(h.shell.auth_login().is_active());
    auth_svc.complete_login(Ok(AccountIdentity {
        user_id: SmolStr::new_static("user-login-ok"),
        display_name: SmolStr::new_static("Logged In"),
        plan: PlanCode::Pro,
        identities: vec![LinkedIdentity {
            provider: OAuthProvider::GitHub,
            display_handle: Some(SmolStr::new_static("logged-gh")),
            avatar_url: None,
        }],
    }));
    h.wait_until(Duration::from_secs(2), |h| {
        !h.shell.auth_login().is_active()
    });
    assert_eq!(
        h.shell.host().account.current().as_deref(),
        Some("user-login-ok")
    );

    h.shell.workspace_popover_mut().open();
    h.step_ms(16.0);
    assert!(h.shell.workspace_popover().is_open());
    h.click_node(kx_trigger);
    h.step_ms(16.0);
    assert!(!h.shell.workspace_popover().is_open());
    h.step_ms(160.0);
    h.click_node(kx_trigger);
    h.step_ms(16.0);
    assert!(h.shell.kytrix_popover().is_open());
    assert!(!h.shell.workspace_popover().is_open());

    assert!(h.key_down(KeyCode::Escape, Modifiers::default()));
    h.step_ms(16.0);
    assert!(!h.shell.kytrix_popover().is_open());
    h.step_ms(160.0);

    h.shell.kytrix_popover_mut().open();
    h.step_ms(16.0);
    h.shell.statusbar_mut().toggle_sessions_popover();
    h.step_ms(16.0);
    assert!(!h.shell.kytrix_popover().is_open());
    assert!(h.shell.statusbar().sessions_popover_open());
    h.shell.statusbar_mut().close_popovers();
    h.step_ms(160.0);

    let mut platforms = BTreeMap::new();
    platforms.insert(
        SmolStr::new_static(current_platform_key()),
        ReleasePlatformAsset {
            url: Url::parse("https://releases.kytrix.xyz/kytrix-0.2.0-setup.exe").expect("url"),
            format: ReleaseFormat::Nsis,
            sha256: None,
        },
    );
    let manifest = ReleaseManifest {
        version: Version::new(0, 2, 0),
        notes: BTreeMap::new(),
        pub_date: None,
        platforms,
    };
    let mut h_upd = TestHarness::build(false, Some(manifest), fixed);
    h_upd.shell.services().updater.check_now();
    h_upd.wait_until(Duration::from_secs(3), |h| {
        matches!(
            h.shell.services().updater.phase(),
            UpdaterPhase::Available(_)
        )
    });
    h_upd.step_ms(16.0);
    let upd_theme = h_upd.shell.host().current_theme(h_upd.headless.reactive());

    h_upd.click_node(h_upd.shell.titlebar().kytrix_trigger_node());
    h_upd.step_ms(16.0);
    h_upd.step_ms(160.0);
    assert!(h_upd.shell.kytrix_popover().is_open());

    for (state, key) in [
        (AuthSessionState::Invalidated, "error.account.invalid_grant"),
        (
            AuthSessionState::RefreshOutcomeUnknown,
            "error.account.refresh_unknown",
        ),
    ] {
        h_upd.kytrix.set_session(state);
        h_upd.step_ms(16.0);
        let card = h_upd
            .shell
            .kytrix_popover()
            .active_card_node()
            .expect("card");
        let expected_sub = h_upd.shell.host().language.translate().text(key);
        assert!(
            h_upd
                .collect_subtree_texts(card)
                .iter()
                .any(|(_, t)| t == &expected_sub)
        );
    }

    assert!(h_upd.shell.kytrix_popover().version_text_node().is_none());
    let update_btn = h_upd
        .shell
        .kytrix_popover()
        .update_button_node()
        .expect("update button");
    {
        let win = h_upd.headless.window(h_upd.win_id).expect("win");
        assert_color_close(
            win.visual_style(update_btn)
                .expect("update btn vis")
                .background,
            upd_theme.palette.success_soft,
        );
    }
    h_upd.click_node(update_btn);
    h_upd.step_ms(16.0);
    assert!(!h_upd.shell.kytrix_popover().is_open());
    assert!(h_upd.shell.updater_dialog().is_open());
}

#[test]
fn kytrix_popover_primary_identity_split_from_secondary_avatar_and_svg_rejected() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let cache_dir = TempDir::new().expect("avatar cache dir");
    let avatar_store = build_loopback_avatar_store(
        cache_dir.path().to_path_buf(),
        SmolStr::new_static("127.0.0.1"),
    );
    let mut h = TestHarness::build_with_avatar_store(None, fixed, avatar_store);
    let server = MockAvatarServer::start(h.rt.handle());
    let blue_url = format!("{}/avatar-blue.png", server.base_url);
    let svg_url = format!("{}/masquerade-vector", server.base_url);

    h.kytrix
        .set_session(AuthSessionState::SignedIn(AccountIdentity {
            user_id: SmolStr::new_static("user-split"),
            display_name: SmolStr::new_static("Split Identity"),
            plan: PlanCode::Pro,
            identities: vec![
                LinkedIdentity {
                    provider: OAuthProvider::X,
                    display_handle: Some(SmolStr::new_static("@primary_no_avatar")),
                    avatar_url: None,
                },
                LinkedIdentity {
                    provider: OAuthProvider::Google,
                    display_handle: Some(SmolStr::new_static("secondary@gmail.com")),
                    avatar_url: Some(SmolStr::new(&blue_url)),
                },
            ],
        }));
    h.step_ms(16.0);

    h.click_node(h.shell.titlebar().kytrix_trigger_node());
    h.step_ms(16.0);
    h.step_ms(160.0);
    assert!(h.shell.kytrix_popover().is_open());

    let avatar_node = h.shell.kytrix_popover().avatar_node().expect("avatar node");
    h.wait_until(Duration::from_secs(3), |h| {
        let win = h.headless.window(h.win_id).expect("win");
        win.image_content(avatar_node).is_some_and(|img| {
            img.image.width == 32
                && img.image.height == 32
                && img.image.pixels.first().copied() == Some(40)
        })
    });
    {
        let card = h.shell.kytrix_popover().active_card_node().expect("card");
        let win = h.headless.window(h.win_id).expect("win");
        let ch_icon = h
            .shell
            .kytrix_popover()
            .channel_icon_node()
            .expect("ch icon");
        assert_eq!(
            win.image_content(ch_icon).expect("ch icon").resource_id,
            IconName::BrandX.resource_id()
        );
        let ch_handle = h
            .shell
            .kytrix_popover()
            .channel_handle_node()
            .expect("ch handle");
        assert_eq!(
            win.text_content(ch_handle).expect("handle").text.as_str(),
            "@primary_no_avatar"
        );
        assert!(
            !h.collect_subtree_texts(card)
                .iter()
                .any(|(_, t)| t.as_str() == "secondary@gmail.com")
        );
    }

    h.kytrix
        .set_session(AuthSessionState::SignedIn(AccountIdentity {
            user_id: SmolStr::new_static("user-svg"),
            display_name: SmolStr::new_static("Alice SvgGuard"),
            plan: PlanCode::Free,
            identities: vec![LinkedIdentity {
                provider: OAuthProvider::GitHub,
                display_handle: Some(SmolStr::new_static("alice-svg")),
                avatar_url: Some(SmolStr::new(&svg_url)),
            }],
        }));
    h.wait_until(Duration::from_secs(3), |h| {
        h.shell.avatar_controller().has_failed_url(&svg_url)
    });

    let expected_fallback = ParsedSvg::parse(generate_gaze_avatar_svg("Alice SvgGuard").as_bytes())
        .expect("parse fallback")
        .rasterize(56, 56)
        .expect("rasterize fallback");
    h.wait_until(Duration::from_secs(3), |h| {
        let win = h.headless.window(h.win_id).expect("win");
        win.image_content(avatar_node).is_some_and(|img| {
            img.image.width == 56
                && img.image.height == 56
                && img.image.pixels == expected_fallback.pixels
        })
    });
    {
        let win = h.headless.window(h.win_id).expect("win");
        let img = win.image_content(avatar_node).expect("fallback image");
        assert_eq!(img.image.width, 56);
        assert_eq!(img.image.height, 56);
        assert_eq!(img.image.pixels, expected_fallback.pixels);
    }

    for _ in 0..3 {
        h.shell.kytrix_popover_mut().close();
        h.step_ms(16.0);
        h.shell.kytrix_popover_mut().open();
        h.step_ms(16.0);
    }
    assert_eq!(server.svg_hits.load(Ordering::Acquire), 1);
}

#[test]
fn kytrix_popover_double_click_sign_in_spawns_single_login() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let auth_svc = Arc::new(ControllableAuthService::new(AuthSessionState::SignedOut));
    let mut h = TestHarness::build_with_auth(
        fixed,
        Arc::clone(&auth_svc) as Arc<dyn kytrix_model::ports::KytrixAuthService>,
    );
    h.resize(1280.0, 800.0);

    h.click_node(h.shell.titlebar().kytrix_trigger_node());
    h.step_ms(16.0);
    h.step_ms(160.0);
    assert!(h.shell.kytrix_popover().is_open());

    let sign_in_btn = h
        .shell
        .kytrix_popover()
        .sign_in_button_node()
        .expect("sign in btn");
    h.click_node(sign_in_btn);
    h.click_node(sign_in_btn);
    h.step_ms(16.0);

    assert!(!h.shell.kytrix_popover().is_open());
    assert!(!h.shell.settings_modal().is_open());
    assert!(h.shell.auth_login().is_active());
    assert!(h.shell.has_blocking_overlay());
    assert_eq!(auth_svc.start_calls(), 1);

    assert!(h.key_down(KeyCode::Escape, Modifiers::default()));
    h.step_ms(16.0);
    h.step_ms(160.0);
    assert!(!h.shell.auth_login().is_active());
    assert!(!h.shell.has_blocking_overlay());
    assert_eq!(auth_svc.cancel_calls(), 1);
}

#[test]
fn workspace_popover_mixed_long_cjk_emoji_ascii_names_preserve_text_x_alignment() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let names = [
        "🚀 超长工作区名称测试一二三四五六七八九十AlphaBetaGammaDelta",
        "Short",
        "📊 Macro & Rates Desk With Extended ASCII Description Beyond Width",
        "Desk 4",
        "⚡ 高频量化观察台与跨市场监控长标题测试",
        "WS6",
        "🔥 Crypto Perps & Options Portfolio Monitoring Workspace Long Name",
        "W8",
        "🌐 全球汇率与商品期货长名称第九号工作区",
        "📈 第十号超长工作区名称对齐验证LongWorkspaceTitleExceedingPopoverWidth",
        "Workspace Eleven Very Long Name With Emoji 💎🚀📊",
        "WS12",
    ];
    let entries: Vec<widget::persistence::WorkspaceEntry> = names
        .iter()
        .map(|name| widget::persistence::WorkspaceEntry {
            id: widget::persistence::WorkspaceId::generate(),
            name: SmolStr::new(*name),
            layout: widget::persistence::WorkspaceLayout::Pane {
                pane: widget::persistence::PaneSpec::empty(),
            },
        })
        .collect();
    let doc = widget::persistence::WorkspacesDocument {
        schema_version: widget::persistence::WORKSPACES_SCHEMA_VERSION,
        active: Some(entries[0].id.clone()),
        entries,
        widget_defaults: Default::default(),
    };
    let mut h = TestHarness::build_with_document(false, None, fixed, Some(doc));
    h.resize(1280.0, 900.0);

    let trigger = h
        .shell
        .titlebar()
        .workspace_trigger_node()
        .expect("ws trigger");
    h.click_node(trigger);
    h.step_ms(16.0);
    h.step_ms(160.0);
    assert!(h.shell.workspace_popover().is_open());

    let card = h
        .shell
        .workspace_popover()
        .active_card_node()
        .expect("ws popover card");
    let win = h.headless.window(h.win_id).expect("win");
    let mut name_xs = Vec::with_capacity(names.len());
    for (idx, name) in names.iter().enumerate() {
        let text_node = h
            .collect_subtree_texts(card)
            .into_iter()
            .find(|(_, t)| t.as_str() == *name)
            .map(|(n, _)| n)
            .expect("workspace row text");
        let select_area = win.parent(text_node).expect("select_area");
        let leading = win.children(select_area)[0];
        if idx < 9 {
            assert!(win.image_content(leading).is_some());
        } else {
            assert!(win.image_content(leading).is_none());
            let spacer_r = win.node_geometry(leading).expect("spacer").world_rect;
            assert!((spacer_r.size.width.0 - 16.0).abs() <= 0.5);
        }
        name_xs.push(
            win.node_geometry(text_node)
                .expect("text geom")
                .world_rect
                .origin
                .x
                .0,
        );
    }

    let baseline_x = name_xs[0];
    for (idx, &x) in name_xs.iter().enumerate() {
        assert!(
            (x - baseline_x).abs() <= 0.5,
            "mixed long row {idx} text_x={x} != row 0 text_x={baseline_x}"
        );
    }
}

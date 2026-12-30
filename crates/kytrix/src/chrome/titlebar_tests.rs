use std::sync::Arc;

use i18n::{locale::Locale, translate::Translate};
use smol_str::SmolStr;
use ui::{
    color::Color,
    controls::icon::IconName,
    event::{InputKind, KeyCode, KeyState, Modifiers, PointerButton},
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    style::LayoutStyle,
    theme::{SurfaceRole, Theme, ThemeConfig},
    tree::NodeId,
};

use super::titlebar::{
    TITLEBAR_CENTER_GAP_PX, TITLEBAR_COMMAND_INPUT_WIDTH, TITLEBAR_HEIGHT, TITLEBAR_INSET_X_PX,
    TITLEBAR_MACOS_MIN_INSET_X_PX, TITLEBAR_TRIGGER_HEIGHT, TITLEBAR_WIN_BTN_W,
    TITLEBAR_WORKSPACE_MAX_WIDTH, TitleBar, TitleBarAction, TitleBarState,
};
use crate::brand::BrandAsset;

fn subtree_nodes(win: &ui::app::Window, root: NodeId) -> Vec<NodeId> {
    let mut stack = vec![root];
    let mut out = Vec::new();
    while let Some(node) = stack.pop() {
        out.push(node);
        stack.extend(win.children(node));
    }
    out
}

fn rects_overlap_x(a: (f32, f32), b: (f32, f32)) -> bool {
    a.0 < b.1 - 0.1 && b.0 < a.1 - 0.1
}

fn click_node(headless: &mut HeadlessApp, win_id: ui::tree::WindowId, node: NodeId) {
    let rect = headless
        .window(win_id)
        .expect("win")
        .node_geometry(node)
        .expect("geom")
        .world_rect;
    let position = LogicalPoint::new(
        px(rect.origin.x.0 + rect.size.width.0 * 0.5),
        px(rect.origin.y.0 + rect.size.height.0 * 0.5),
    );
    let win = headless.window_mut(win_id).expect("win");
    let _ = win.handle_input(&InputKind::PointerMove {
        position,
        modifiers: Modifiers::default(),
    });
    let _ = win.handle_input(&InputKind::PointerDown {
        position,
        button: PointerButton::Primary,
        modifiers: Modifiers::default(),
    });
    let _ = win.handle_input(&InputKind::PointerUp {
        position,
        button: PointerButton::Primary,
        modifiers: Modifiers::default(),
    });
}

#[test]
fn titlebar_symmetric_side_wing_matrix_geometry_and_centering() {
    assert_eq!(TITLEBAR_HEIGHT, 36.0);
    assert_eq!(TITLEBAR_INSET_X_PX, 4.0);
    assert_eq!(TITLEBAR_TRIGGER_HEIGHT, 28.0);
    assert_eq!(TITLEBAR_WORKSPACE_MAX_WIDTH, 160.0);
    assert_eq!(TITLEBAR_COMMAND_INPUT_WIDTH, 360.0);
    assert_eq!(TITLEBAR_CENTER_GAP_PX, 4.0);

    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win_id = headless
        .create_window(
            "TitleBar Matrix Test",
            LogicalSize::new(px(1024.0), px(TITLEBAR_HEIGHT)),
            ScaleFactor::ONE,
        )
        .expect("headless window");
    let theme = Arc::new(Theme::from_config(ThemeConfig::default()));
    let i18n_store = i18n_locales::catalog::embedded();
    let tr_en = Translate::new(Arc::clone(&i18n_store), Locale::En);
    let tr_zh = Translate::new(i18n_store, Locale::ZhCn);

    let mut bar = {
        let win = headless.window_mut(win_id).expect("win");
        let root = win.root();
        let _ = win.set_layout_style(root, LayoutStyle::default().fill());
        TitleBar::mount(win, root, &theme)
    };

    let cases = [
        ("win_default", "Workspace 1", 0usize, false, None),
        (
            "win_long_ws",
            "Very Long Workspace Name For Layout Verification",
            1,
            false,
            None,
        ),
        ("win_update_dot", "W1", 9, true, None),
        (
            "macos_72",
            "Workspace 1",
            2,
            false,
            Some(TITLEBAR_MACOS_MIN_INSET_X_PX),
        ),
        (
            "macos_88_long_ws",
            "Very Long Workspace Name For Layout Verification",
            10,
            true,
            Some(88),
        ),
    ];

    for (width, scale_val) in [
        (800.0_f32, 1.0_f32),
        (1024.0, 1.25),
        (1280.0, 1.5),
        (1440.0, 2.0),
    ] {
        let scale = ScaleFactor::new(scale_val);
        {
            let win = headless.window_mut(win_id).expect("win");
            win.resize(LogicalSize::new(px(width), px(TITLEBAR_HEIGHT)), scale);
        }
        for tr in [&tr_en, &tr_zh] {
            for (label, ws_name, ws_idx, has_update, macos_inset) in cases {
                let is_macos = macos_inset.is_some();
                let state = TitleBarState {
                    active_workspace_name: SmolStr::new(ws_name),
                    active_workspace_index: ws_idx,
                    has_update_indicator: has_update,
                    is_maximized: false,
                    macos_traffic_light_inset: macos_inset,
                    workspaces_open: false,
                    kytrix_open: false,
                };
                {
                    let win = headless.window_mut(win_id).expect("win");
                    bar.sync(win, &theme, &state, tr);
                }
                headless.step_window(win_id, 16.0).expect("step");

                let win = headless.window(win_id).expect("win");
                let tol = 1.0 / scale.value() + 0.05;

                let root_rect = win.node_geometry(bar.root_node()).expect("root").world_rect;
                assert!(
                    (root_rect.size.height.0 - TITLEBAR_HEIGHT).abs() <= tol,
                    "{label}@{width}x{scale_val}: height={}",
                    root_rect.size.height.0
                );

                let cluster_rect = win
                    .node_geometry(bar.center_cluster_node())
                    .expect("cluster")
                    .world_rect;
                let cluster_center_x = cluster_rect.origin.x.0 + cluster_rect.size.width.0 * 0.5;
                assert!(
                    (cluster_center_x - width * 0.5).abs() <= 0.5,
                    "{label}@{width}x{scale_val}: cluster center={cluster_center_x}, expected={}",
                    width * 0.5
                );

                let ws_node = bar.workspace_trigger_node().expect("ws");
                let cmd_node = bar.command_input_node();
                let kx_node = bar.kytrix_trigger_node();

                let ws_rect = win.node_geometry(ws_node).expect("ws rect").world_rect;
                let cmd_rect = win.node_geometry(cmd_node).expect("cmd rect").world_rect;
                let kx_rect = win.node_geometry(kx_node).expect("kx rect").world_rect;

                for (name, r) in [("ws", ws_rect), ("cmd", cmd_rect), ("kx", kx_rect)] {
                    assert!(
                        (r.size.height.0 - TITLEBAR_TRIGGER_HEIGHT).abs() <= tol,
                        "{label}@{width}x{scale_val}: {name} height={} expected={TITLEBAR_TRIGGER_HEIGHT}",
                        r.size.height.0
                    );
                    let cy = r.origin.y.0 + r.size.height.0 * 0.5;
                    assert!(
                        (cy - TITLEBAR_HEIGHT * 0.5).abs() <= tol,
                        "{label}@{width}x{scale_val}: {name} center_y={cy}"
                    );
                }

                assert!(
                    ws_rect.size.width.0 <= TITLEBAR_WORKSPACE_MAX_WIDTH + tol,
                    "{label}@{width}x{scale_val}: ws width={} > max={TITLEBAR_WORKSPACE_MAX_WIDTH}",
                    ws_rect.size.width.0
                );
                assert!(
                    (cmd_rect.size.width.0 - TITLEBAR_COMMAND_INPUT_WIDTH).abs() <= tol,
                    "{label}@{width}x{scale_val}: cmd width={} expected={TITLEBAR_COMMAND_INPUT_WIDTH}",
                    cmd_rect.size.width.0
                );

                let gap_1 = cmd_rect.origin.x.0 - (ws_rect.origin.x.0 + ws_rect.size.width.0);
                let gap_2 = kx_rect.origin.x.0 - (cmd_rect.origin.x.0 + cmd_rect.size.width.0);
                assert!(
                    (gap_1 - TITLEBAR_CENTER_GAP_PX).abs() <= tol
                        && (gap_2 - TITLEBAR_CENTER_GAP_PX).abs() <= tol,
                    "{label}@{width}x{scale_val}: gaps=({gap_1}, {gap_2})"
                );

                assert_eq!(
                    win.visual_style(ws_node).expect("ws vis").background,
                    Color::TRANSPARENT
                );
                assert_eq!(
                    win.visual_style(kx_node).expect("kx vis").background,
                    Color::TRANSPARENT
                );
                let cmd_vis = win.visual_style(cmd_node).expect("cmd vis");
                let chrome_well = theme.surface_visual(SurfaceRole::ChromeWell);
                assert_eq!(cmd_vis.background, chrome_well.background);
                assert_eq!(cmd_vis.border.width, chrome_well.border.width);
                assert_eq!(cmd_vis.border.color, chrome_well.border.color);

                let kx_has_small_brand = subtree_nodes(win, kx_node).into_iter().any(|node| {
                    win.image_content(node)
                        .is_some_and(|img| img.resource_id == BrandAsset::SymbolSmall.resource_id())
                });
                assert!(
                    kx_has_small_brand,
                    "{label}@{width}x{scale_val}: kytrix trigger must render SymbolSmall"
                );

                if !is_macos {
                    for btn in [
                        bar.minimize_button_node().expect("min"),
                        bar.maximize_button_node().expect("max"),
                        bar.close_button_node().expect("close"),
                    ] {
                        let br = win.node_geometry(btn).expect("win btn").world_rect;
                        assert!(
                            (br.size.width.0 - TITLEBAR_WIN_BTN_W).abs() <= tol
                                && (br.size.height.0 - TITLEBAR_HEIGHT).abs() <= tol,
                            "{label}@{width}x{scale_val}: btn {br:?}"
                        );
                    }
                } else {
                    assert!(bar.minimize_button_node().is_none());
                    assert!(bar.maximize_button_node().is_none());
                    assert!(bar.close_button_node().is_none());
                    let expected_safe = f32::from(
                        macos_inset
                            .expect("inset")
                            .max(TITLEBAR_MACOS_MIN_INSET_X_PX),
                    );
                    assert!(
                        cluster_rect.origin.x.0 >= expected_safe - tol,
                        "{label}@{width}x{scale_val}: cluster_x={} < macOS safe={expected_safe}",
                        cluster_rect.origin.x.0
                    );
                }

                let drag_nodes = bar.drag_nodes();
                assert_eq!(drag_nodes.len(), 2);
                let content_children = win.children(bar.content_slot());
                assert_eq!(content_children.len(), 3);
                let cluster_span = (
                    cluster_rect.origin.x.0,
                    cluster_rect.origin.x.0 + cluster_rect.size.width.0,
                );
                for drag_node in drag_nodes {
                    let dr = win.node_geometry(drag_node).expect("drag").world_rect;
                    assert!(dr.size.width.0 > 0.0);
                    let drag_span = (dr.origin.x.0, dr.origin.x.0 + dr.size.width.0);
                    assert!(!rects_overlap_x(drag_span, cluster_span));
                }
            }
        }
    }
}

#[test]
fn titlebar_update_dot_toggle_has_zero_displacement() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win_id = headless
        .create_window(
            "TitleBar Dot Test",
            LogicalSize::new(px(1280.0), px(TITLEBAR_HEIGHT)),
            ScaleFactor::ONE,
        )
        .expect("window");
    let theme = Arc::new(Theme::from_config(ThemeConfig::default()));
    let tr = Translate::new(i18n_locales::catalog::embedded(), Locale::En);

    let mut bar = {
        let win = headless.window_mut(win_id).expect("win");
        let root = win.root();
        let _ = win.set_layout_style(root, LayoutStyle::default().fill());
        TitleBar::mount(win, root, &theme)
    };

    let mut state = TitleBarState {
        active_workspace_name: SmolStr::new_static("Workspace 1"),
        active_workspace_index: 0,
        has_update_indicator: false,
        is_maximized: false,
        macos_traffic_light_inset: None,
        workspaces_open: false,
        kytrix_open: false,
    };
    {
        let win = headless.window_mut(win_id).expect("win");
        bar.sync(win, &theme, &state, &tr);
    }
    headless.step_window(win_id, 16.0).expect("step off");

    let (cluster_off, ws_off, cmd_off, kx_off) = {
        let win = headless.window(win_id).expect("win");
        assert!(
            win.layout_style(bar.kytrix_update_dot_node())
                .expect("dot style")
                .is_display_none()
        );
        (
            win.node_geometry(bar.center_cluster_node())
                .expect("c")
                .world_rect,
            win.node_geometry(bar.workspace_trigger_node().expect("w"))
                .expect("w")
                .world_rect,
            win.node_geometry(bar.command_input_node())
                .expect("i")
                .world_rect,
            win.node_geometry(bar.kytrix_trigger_node())
                .expect("k")
                .world_rect,
        )
    };

    state.has_update_indicator = true;
    {
        let win = headless.window_mut(win_id).expect("win");
        bar.sync(win, &theme, &state, &tr);
    }
    headless.step_window(win_id, 16.0).expect("step on");

    let win = headless.window(win_id).expect("win");
    let dot_rect = win
        .node_geometry(bar.kytrix_update_dot_node())
        .expect("dot")
        .world_rect;
    assert!((dot_rect.size.width.0 - 6.0).abs() <= 0.1);
    assert!((dot_rect.size.height.0 - 6.0).abs() <= 0.1);
    assert_eq!(
        win.visual_style(bar.kytrix_update_dot_node())
            .expect("dot vis")
            .background,
        theme.palette.success
    );

    let cluster_on = win
        .node_geometry(bar.center_cluster_node())
        .expect("c")
        .world_rect;
    let ws_on = win
        .node_geometry(bar.workspace_trigger_node().expect("w"))
        .expect("w")
        .world_rect;
    let cmd_on = win
        .node_geometry(bar.command_input_node())
        .expect("i")
        .world_rect;
    let kx_on = win
        .node_geometry(bar.kytrix_trigger_node())
        .expect("k")
        .world_rect;
    assert_eq!(cluster_off, cluster_on);
    assert_eq!(ws_off, ws_on);
    assert_eq!(cmd_off, cmd_on);
    assert_eq!(kx_off, kx_on);
}

#[test]
fn titlebar_workspace_icons_1_to_12_and_open_colors() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win_id = headless
        .create_window(
            "TitleBar Icons Test",
            LogicalSize::new(px(1024.0), px(TITLEBAR_HEIGHT)),
            ScaleFactor::ONE,
        )
        .expect("window");
    let theme = Arc::new(Theme::from_config(ThemeConfig::default()));
    let tr = Translate::new(i18n_locales::catalog::embedded(), Locale::En);

    let mut bar = {
        let win = headless.window_mut(win_id).expect("win");
        let root = win.root();
        let _ = win.set_layout_style(root, LayoutStyle::default().fill());
        TitleBar::mount(win, root, &theme)
    };

    let expected = [
        IconName::NumberSquareOneFill,
        IconName::NumberSquareTwoFill,
        IconName::NumberSquareThreeFill,
        IconName::NumberSquareFourFill,
        IconName::NumberSquareFiveFill,
        IconName::NumberSquareSixFill,
        IconName::NumberSquareSevenFill,
        IconName::NumberSquareEightFill,
        IconName::NumberSquareNineFill,
        IconName::BlueprintFill,
        IconName::BlueprintFill,
        IconName::BlueprintFill,
    ];

    for (idx, icon) in expected.iter().enumerate() {
        let open = idx % 2 == 1;
        let state = TitleBarState {
            active_workspace_name: SmolStr::new(format!("WS {}", idx + 1)),
            active_workspace_index: idx,
            has_update_indicator: false,
            is_maximized: false,
            macos_traffic_light_inset: None,
            workspaces_open: open,
            kytrix_open: open,
        };
        {
            let win = headless.window_mut(win_id).expect("win");
            bar.sync(win, &theme, &state, &tr);
        }
        let win = headless.window(win_id).expect("win");
        let ws_node = bar.workspace_trigger_node().expect("ws");
        let ws_icon_node = win.children(ws_node)[0];
        let img = win.image_content(ws_icon_node).expect("ws icon");
        assert_eq!(img.resource_id, icon.resource_id());
        assert_eq!(
            img.tint,
            if open {
                theme.palette.accent
            } else {
                theme.palette.text_secondary
            }
        );
        let expected_bg = if open {
            theme.palette.accent_soft
        } else {
            Color::TRANSPARENT
        };
        assert_eq!(
            win.visual_style(ws_node).expect("ws vis").background,
            expected_bg
        );
        assert_eq!(
            win.visual_style(bar.kytrix_trigger_node())
                .expect("kx vis")
                .background,
            expected_bg
        );
    }
}

#[test]
fn titlebar_zero_node_churn_and_preserves_command_input_focus_and_text() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win_id = headless
        .create_window(
            "TitleBar Churn Test",
            LogicalSize::new(px(1280.0), px(TITLEBAR_HEIGHT)),
            ScaleFactor::ONE,
        )
        .expect("window");
    let theme = Arc::new(Theme::from_config(ThemeConfig::default()));
    let i18n_store = i18n_locales::catalog::embedded();
    let tr_en = Translate::new(Arc::clone(&i18n_store), Locale::En);
    let tr_zh = Translate::new(i18n_store, Locale::ZhCn);

    let mut bar = {
        let win = headless.window_mut(win_id).expect("win");
        let root = win.root();
        let _ = win.set_layout_style(root, LayoutStyle::default().fill());
        TitleBar::mount(win, root, &theme)
    };

    let mut state = TitleBarState {
        active_workspace_name: SmolStr::new_static("Workspace 1"),
        active_workspace_index: 0,
        has_update_indicator: false,
        is_maximized: false,
        macos_traffic_light_inset: None,
        workspaces_open: false,
        kytrix_open: false,
    };
    {
        let win = headless.window_mut(win_id).expect("win");
        bar.sync(win, &theme, &state, &tr_en);
    }
    headless.step_window(win_id, 16.0).expect("step");

    let baseline_nodes = {
        let win = headless.window_mut(win_id).expect("win");
        let text_node = bar.command_input_text_node();
        assert!(win.focus_node(text_node, false));
        win.set_editor_text(text_node, "btc-perp");
        subtree_nodes(win, bar.root_node())
    };

    let transitions = [
        (true, false, true, true, 1, Some(76), &tr_zh),
        (false, true, false, false, 9, None, &tr_en),
        (true, true, true, true, 4, Some(88), &tr_zh),
        (false, false, false, false, 0, None, &tr_en),
    ];

    for (ws_open, kx_open, upd, max, idx, macos, tr) in transitions {
        state.workspaces_open = ws_open;
        state.kytrix_open = kx_open;
        state.has_update_indicator = upd;
        state.is_maximized = max;
        state.active_workspace_index = idx;
        state.active_workspace_name = SmolStr::new(format!("WS {}", idx + 1));
        state.macos_traffic_light_inset = macos;

        let win = headless.window_mut(win_id).expect("win");
        bar.sync(win, &theme, &state, tr);
        assert_eq!(subtree_nodes(win, bar.root_node()), baseline_nodes);
        assert_eq!(win.focused_node(), Some(bar.command_input_text_node()));
        assert_eq!(
            win.editor_text(bar.command_input_text_node()).as_deref(),
            Some("btc-perp")
        );
    }
}

#[test]
fn titlebar_actions_command_input_and_narrow_drag_rect_filtering() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win_id = headless
        .create_window(
            "TitleBar Actions Test",
            LogicalSize::new(px(1024.0), px(TITLEBAR_HEIGHT)),
            ScaleFactor::ONE,
        )
        .expect("window");
    let theme = Arc::new(Theme::from_config(ThemeConfig::default()));
    let tr = Translate::new(i18n_locales::catalog::embedded(), Locale::En);

    let mut bar = {
        let win = headless.window_mut(win_id).expect("win");
        let root = win.root();
        let _ = win.set_layout_style(root, LayoutStyle::default().fill());
        TitleBar::mount(win, root, &theme)
    };

    let mut state = TitleBarState {
        active_workspace_name: SmolStr::new_static("Desk"),
        active_workspace_index: 0,
        has_update_indicator: true,
        is_maximized: false,
        macos_traffic_light_inset: None,
        workspaces_open: false,
        kytrix_open: false,
    };
    {
        let win = headless.window_mut(win_id).expect("win");
        bar.sync(win, &theme, &state, &tr);
        bar.sync(win, &theme, &state, &tr);
    }
    headless.step_window(win_id, 16.0).expect("step");

    let drag_rects = bar.compute_drag_rects(headless.window(win_id).expect("win"));
    assert_eq!(drag_rects.len(), 2);
    assert!(drag_rects.iter().all(|r| r[2] > 0 && r[3] > 0));

    let (ws_btn, kx_btn, min_btn, max_btn, close_btn) = {
        let win = headless.window(win_id).expect("win");
        let max_node = bar.maximize_button_node().expect("max");
        let max_icon = win.children(max_node)[0];
        assert_eq!(
            win.image_content(max_icon).expect("max icon").resource_id,
            IconName::Maximize.resource_id()
        );
        (
            bar.workspace_trigger_node().expect("ws"),
            bar.kytrix_trigger_node(),
            bar.minimize_button_node().expect("min"),
            max_node,
            bar.close_button_node().expect("close"),
        )
    };

    for node in [ws_btn, kx_btn, min_btn, max_btn, close_btn] {
        click_node(&mut headless, win_id, node);
    }
    assert_eq!(
        bar.drain_actions(),
        vec![
            TitleBarAction::ToggleWorkspaces,
            TitleBarAction::ToggleKytrixMenu,
            TitleBarAction::Minimize,
            TitleBarAction::ToggleMaximize,
            TitleBarAction::CloseWindow,
        ]
    );
    assert!(bar.drain_actions().is_empty());

    let cmd_center = headless
        .window(win_id)
        .expect("win")
        .node_geometry(bar.command_input_node())
        .expect("cmd geom")
        .world_rect
        .center();
    {
        let win = headless.window_mut(win_id).expect("win");
        let _ = win.handle_input(&InputKind::PointerMove {
            position: cmd_center,
            modifiers: Modifiers::default(),
        });
    }
    headless.step_window(win_id, 200.0).expect("cmd hover");
    {
        let win = headless.window(win_id).expect("win");
        let m = win.node_motion(bar.command_input_node());
        assert_eq!(m.fill, Some(theme.palette.chrome_well_hover));
        assert_eq!(
            m.border_color,
            Some(theme.surface_visual(SurfaceRole::ChromeWell).border.color)
        );
    }

    click_node(&mut headless, win_id, bar.command_input_node());
    headless.step_window(win_id, 200.0).expect("cmd focus");
    {
        let win = headless.window_mut(win_id).expect("win");
        assert_eq!(win.focused_node(), Some(bar.command_input_text_node()));
        let m = win.node_motion(bar.command_input_node());
        assert_eq!(m.fill, Some(theme.palette.chrome_well));
        assert_eq!(m.border_color, Some(theme.palette.accent));
        let _ = win.handle_input(&InputKind::Key {
            code: KeyCode::KeyA,
            state: KeyState::Down,
            modifiers: Modifiers::default(),
            text: Some(SmolStr::new_static("a")),
            repeat: false,
        });
        let _ = win.handle_input(&InputKind::Key {
            code: KeyCode::Enter,
            state: KeyState::Down,
            modifiers: Modifiers::default(),
            text: None,
            repeat: false,
        });
        assert_eq!(
            win.editor_text(bar.command_input_text_node()).as_deref(),
            Some("a")
        );
    }
    assert!(bar.drain_actions().is_empty());

    state.is_maximized = true;
    {
        let win = headless.window_mut(win_id).expect("win");
        bar.sync(win, &theme, &state, &tr);
        win.resize(
            LogicalSize::new(px(360.0), px(TITLEBAR_HEIGHT)),
            ScaleFactor::ONE,
        );
    }
    headless.step_window(win_id, 16.0).expect("step max");

    let win = headless.window(win_id).expect("win");
    let restored_icon = win.children(bar.maximize_button_node().expect("max"))[0];
    assert_eq!(
        win.image_content(restored_icon)
            .expect("restore icon")
            .resource_id,
        IconName::Restore.resource_id()
    );
    let narrow_drag_rects = bar.compute_drag_rects(win);
    assert!(narrow_drag_rects.iter().all(|r| r[2] > 0 && r[3] > 0));
}

#[test]
fn titlebar_narrow_widths_720_and_600_preserve_non_overlapping_controls_and_drag_rects() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win_id = headless
        .create_window(
            "TitleBar Narrow Matrix Test",
            LogicalSize::new(px(720.0), px(TITLEBAR_HEIGHT)),
            ScaleFactor::ONE,
        )
        .expect("window");
    let theme = Arc::new(Theme::from_config(ThemeConfig::default()));
    let tr = Translate::new(i18n_locales::catalog::embedded(), Locale::En);

    let mut bar = {
        let win = headless.window_mut(win_id).expect("win");
        let root = win.root();
        let _ = win.set_layout_style(root, LayoutStyle::default().fill());
        TitleBar::mount(win, root, &theme)
    };

    let long_names = [
        "VeryLongASCIIWorkspaceNameThatMustBeEllipsizedAt160Px",
        "超长中文工作区名称用于窄屏防重叠与省略号截断布局验证测试",
        "🚀🔥📈💎🌐 Ultra Long Mixed 工作区 Workspace Name Verification",
    ];
    let insets = [None, Some(72u16), Some(88u16)];

    for width in [720.0_f32, 600.0_f32] {
        {
            let win = headless.window_mut(win_id).expect("win");
            win.resize(
                LogicalSize::new(px(width), px(TITLEBAR_HEIGHT)),
                ScaleFactor::ONE,
            );
        }
        for macos_inset in insets {
            for ws_name in long_names {
                let state = TitleBarState {
                    active_workspace_name: SmolStr::new(ws_name),
                    active_workspace_index: 0,
                    has_update_indicator: true,
                    is_maximized: false,
                    macos_traffic_light_inset: macos_inset,
                    workspaces_open: false,
                    kytrix_open: false,
                };
                {
                    let win = headless.window_mut(win_id).expect("win");
                    bar.sync(win, &theme, &state, &tr);
                }
                headless.step_window(win_id, 16.0).expect("step");

                let win = headless.window(win_id).expect("win");
                let ws_rect = win
                    .node_geometry(bar.workspace_trigger_node().expect("ws"))
                    .expect("ws")
                    .world_rect;
                let cmd_rect = win
                    .node_geometry(bar.command_input_node())
                    .expect("cmd")
                    .world_rect;
                let kx_rect = win
                    .node_geometry(bar.kytrix_trigger_node())
                    .expect("kx")
                    .world_rect;

                assert!(
                    ws_rect.size.width.0 <= TITLEBAR_WORKSPACE_MAX_WIDTH + 0.5,
                    "w={width} inset={macos_inset:?} name={ws_name}: ws_w={}",
                    ws_rect.size.width.0
                );
                assert!(
                    cmd_rect.size.width.0 >= 160.0 - 0.5,
                    "w={width} inset={macos_inset:?} name={ws_name}: cmd_w={}",
                    cmd_rect.size.width.0
                );

                let ws_span = (
                    ws_rect.origin.x.0,
                    ws_rect.origin.x.0 + ws_rect.size.width.0,
                );
                let cmd_span = (
                    cmd_rect.origin.x.0,
                    cmd_rect.origin.x.0 + cmd_rect.size.width.0,
                );
                let kx_span = (
                    kx_rect.origin.x.0,
                    kx_rect.origin.x.0 + kx_rect.size.width.0,
                );

                assert!(!rects_overlap_x(ws_span, cmd_span));
                assert!(!rects_overlap_x(cmd_span, kx_span));
                assert!(!rects_overlap_x(ws_span, kx_span));

                if let Some(inset) = macos_inset {
                    let safe_end = f32::from(inset.max(TITLEBAR_MACOS_MIN_INSET_X_PX));
                    assert!(
                        !rects_overlap_x((0.0, safe_end), ws_span),
                        "w={width} inset={inset}: macos inset (0..{safe_end}) overlaps ws {ws_span:?}"
                    );
                } else {
                    let min_rect = win
                        .node_geometry(bar.minimize_button_node().expect("min"))
                        .expect("min")
                        .world_rect;
                    let win_controls_span = (min_rect.origin.x.0, width);
                    assert!(
                        !rects_overlap_x(kx_span, win_controls_span),
                        "w={width}: kytrix {kx_span:?} overlaps win_controls {win_controls_span:?}"
                    );
                }

                let drag_rects = bar.compute_drag_rects(win);
                assert!(
                    !drag_rects.is_empty() && drag_rects.iter().all(|r| r[2] > 0 && r[3] > 0),
                    "w={width} inset={macos_inset:?}: expected non-empty positive drag rects, got {drag_rects:?}"
                );
            }
        }
    }
}

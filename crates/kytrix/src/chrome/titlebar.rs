use std::{cell::RefCell, rc::Rc, sync::Arc};

use i18n::{locale::Locale, translate::Translate};
use smol_str::SmolStr;
use ui::{
    app::Window,
    color::Color,
    controls::input::{SearchInput, SearchInputHandle},
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        interactive::{attach_button_motion, wire_click_handler},
    },
    math::{LogicalEdges, px},
    style::{Cursor, LayoutStyle, NodeStateStyle, StateStyleTarget, VisualStyle},
    text::shaper::{TextOverflow, TextWrap},
    theme::{ControlSize, IconSize, TextRole, Theme, ThemeConfig},
    tree::{FocusPolicy, NodeId},
};

use crate::brand::mount_brand_symbol;

pub const TITLEBAR_HEIGHT: f32 = 36.0;
pub const TITLEBAR_INSET_X_PX: f32 = 4.0;
pub const TITLEBAR_MACOS_MIN_INSET_X_PX: u16 = 72;
pub const TITLEBAR_TRIGGER_HEIGHT: f32 = ControlSize::Sm.height().0;
pub const TITLEBAR_WORKSPACE_MAX_WIDTH: f32 = 160.0;
pub const TITLEBAR_COMMAND_INPUT_WIDTH: f32 = 360.0;
pub const TITLEBAR_CENTER_GAP_PX: f32 = 4.0;
pub(crate) const TITLEBAR_WIN_BTN_W: f32 = 38.0;
const TITLEBAR_MIN_DRAG_SPACER_W: f32 = 8.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TitleBarAction {
    ToggleWorkspaces,
    ToggleKytrixMenu,
    Minimize,
    ToggleMaximize,
    CloseWindow,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TitleBarState {
    pub active_workspace_name: SmolStr,
    pub active_workspace_index: usize,
    pub has_update_indicator: bool,
    pub is_maximized: bool,
    pub macos_traffic_light_inset: Option<u16>,
    pub workspaces_open: bool,
    pub kytrix_open: bool,
}

#[derive(Clone, PartialEq, Eq)]
struct TitleBarSignature {
    theme: ThemeConfig,
    locale: Locale,
    state: TitleBarState,
}

pub(crate) fn workspace_icon_for_index(idx: usize) -> IconName {
    match idx {
        0 => IconName::NumberSquareOneFill,
        1 => IconName::NumberSquareTwoFill,
        2 => IconName::NumberSquareThreeFill,
        3 => IconName::NumberSquareFourFill,
        4 => IconName::NumberSquareFiveFill,
        5 => IconName::NumberSquareSixFill,
        6 => IconName::NumberSquareSevenFill,
        7 => IconName::NumberSquareEightFill,
        8 => IconName::NumberSquareNineFill,
        _ => IconName::BlueprintFill,
    }
}

pub struct TitleBar {
    root: NodeId,
    #[cfg(test)]
    content_slot: NodeId,
    left_wing: NodeId,
    left_inset_spacer: NodeId,
    left_drag_spacer: NodeId,
    center_cluster: NodeId,
    workspace_trigger: NodeId,
    ws_icon: NodeId,
    ws_label: NodeId,
    ws_chevron: NodeId,
    command_input: SearchInputHandle,
    kytrix_trigger: NodeId,
    kytrix_update_dot: NodeId,
    kytrix_chevron: NodeId,
    right_wing: NodeId,
    right_drag_spacer: NodeId,
    win_controls: NodeId,
    right_inset_spacer: NodeId,
    minimize_button: NodeId,
    minimize_icon: NodeId,
    maximize_button: NodeId,
    maximize_icon: NodeId,
    close_button: NodeId,
    close_icon: NodeId,
    is_macos: bool,
    last_sig: Option<TitleBarSignature>,
    actions: Rc<RefCell<Vec<TitleBarAction>>>,
}

impl TitleBar {
    #[cfg(test)]
    pub(crate) fn content_slot(&self) -> NodeId {
        self.content_slot
    }

    pub fn mount(window: &mut Window, parent: NodeId, theme: &Arc<Theme>) -> Self {
        let mut ctx = UiContext::new(window, Arc::clone(theme));
        let p = theme.palette;
        let actions: Rc<RefCell<Vec<TitleBarAction>>> = Rc::new(RefCell::new(Vec::new()));

        let root = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .height(theme.chrome.titlebar)
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let content_slot = ctx.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(theme.chrome.titlebar)
                .align_center(),
            VisualStyle::default(),
        );

        let left_wing = ctx.mount_box(
            content_slot,
            left_wing_layout(TITLEBAR_INSET_X_PX),
            VisualStyle::default(),
        );
        let left_inset_spacer = ctx.mount_box(
            left_wing,
            inset_spacer_layout(Some(TITLEBAR_INSET_X_PX)),
            VisualStyle::default(),
        );
        let left_drag_spacer = ctx.mount_box(
            left_wing,
            LayoutStyle::default()
                .flex_grow(1.0)
                .height_percent(1.0)
                .min_width(px(TITLEBAR_MIN_DRAG_SPACER_W)),
            VisualStyle::default(),
        );

        let center_cluster = ctx.mount_box(
            content_slot,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(TITLEBAR_CENTER_GAP_PX), px(0.0))
                .flex_shrink(1.0)
                .min_width(px(0.0)),
            VisualStyle::default(),
        );

        let workspace_trigger = ctx.mount_box(
            center_cluster,
            LayoutStyle::default()
                .row()
                .height(ControlSize::Sm.height())
                .max_size(px(TITLEBAR_WORKSPACE_MAX_WIDTH), ControlSize::Sm.height())
                .padding(LogicalEdges::xy(theme.spacing.sm, px(0.0)))
                .align_center()
                .gap(theme.spacing.xs, px(0.0))
                .flex_shrink(0.0)
                .overflow_hidden(),
            ghost_trigger_visual(theme, false),
        );
        ctx.set_cursor(workspace_trigger, Cursor::Pointer);
        ctx.set_focusable(workspace_trigger, FocusPolicy::TabStop);
        attach_button_motion(&mut ctx, workspace_trigger, Color::TRANSPARENT, None, false);
        let q_ws = Rc::clone(&actions);
        wire_click_handler(&mut ctx, workspace_trigger, false, move || {
            q_ws.borrow_mut().push(TitleBarAction::ToggleWorkspaces);
        });

        let ws_icon = Icon::new(workspace_icon_for_index(0))
            .size(IconSize::Sm.px())
            .color(p.text_secondary)
            .mount(&mut ctx, workspace_trigger);
        ctx.window.set_pointer_transparent(ws_icon, true);
        let ws_label = ctx.mount_text_styled(
            workspace_trigger,
            SmolStr::new_static(""),
            workspace_label_style(theme),
            LayoutStyle::default().flex_shrink(1.0).min_width(px(0.0)),
        );
        ctx.window.set_pointer_transparent(ws_label, true);
        let ws_chevron = Icon::new(IconName::ChevronDown)
            .size(IconSize::Xs.px())
            .color(p.text_muted)
            .mount(&mut ctx, workspace_trigger);
        ctx.window.set_pointer_transparent(ws_chevron, true);

        let command_input = SearchInput::new("")
            .size(ControlSize::Sm)
            .width(px(TITLEBAR_COMMAND_INPUT_WIDTH))
            .chrome_well(true)
            .mount(&mut ctx, center_cluster);
        if let Some(cmd_layout) = ctx.window.layout_style(command_input.root()) {
            ctx.set_layout_style(
                command_input.root(),
                cmd_layout.flex_shrink(1.0).min_width(px(160.0)),
            );
        }

        let kytrix_trigger = ctx.mount_box(
            center_cluster,
            LayoutStyle::default()
                .row()
                .height(ControlSize::Sm.height())
                .padding(LogicalEdges::xy(theme.spacing.xs, px(0.0)))
                .align_center()
                .gap(theme.spacing.xs, px(0.0))
                .flex_shrink(0.0),
            ghost_trigger_visual(theme, false),
        );
        ctx.set_cursor(kytrix_trigger, Cursor::Pointer);
        ctx.set_focusable(kytrix_trigger, FocusPolicy::TabStop);
        attach_button_motion(&mut ctx, kytrix_trigger, Color::TRANSPARENT, None, false);
        let q_kx = Rc::clone(&actions);
        wire_click_handler(&mut ctx, kytrix_trigger, false, move || {
            q_kx.borrow_mut().push(TitleBarAction::ToggleKytrixMenu);
        });

        let kytrix_logo_box = ctx.mount_box(
            kytrix_trigger,
            LayoutStyle::default()
                .relative()
                .size(IconSize::Sm.px(), IconSize::Sm.px())
                .align_center()
                .justify_center()
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(kytrix_logo_box, true);
        let kytrix_logo = mount_brand_symbol(&mut ctx, kytrix_logo_box, IconSize::Sm.px());
        ctx.window.set_pointer_transparent(kytrix_logo, true);
        let kytrix_update_dot = ctx.mount_box(
            kytrix_logo_box,
            update_dot_layout(false),
            VisualStyle::default()
                .with_background(p.success)
                .with_radius(theme.radius.pill),
        );
        ctx.window.set_pointer_transparent(kytrix_update_dot, true);
        let kytrix_chevron = Icon::new(IconName::ChevronDown)
            .size(IconSize::Xs.px())
            .color(p.text_muted)
            .mount(&mut ctx, kytrix_trigger);
        ctx.window.set_pointer_transparent(kytrix_chevron, true);

        let right_wing = ctx.mount_box(
            content_slot,
            right_wing_layout(TITLEBAR_WIN_BTN_W * 3.0),
            VisualStyle::default(),
        );
        let right_drag_spacer = ctx.mount_box(
            right_wing,
            LayoutStyle::default()
                .flex_grow(1.0)
                .height_percent(1.0)
                .min_width(px(0.0)),
            VisualStyle::default(),
        );
        let win_controls = ctx.mount_box(
            right_wing,
            win_controls_layout(false),
            VisualStyle::default(),
        );
        let right_inset_spacer = ctx.mount_box(
            right_wing,
            inset_spacer_layout(None),
            VisualStyle::default(),
        );

        let q_min = Rc::clone(&actions);
        let (minimize_button, minimize_icon) = mount_window_control(
            &mut ctx,
            win_controls,
            p.text_secondary,
            p.text_primary,
            p.text_primary.with_opacity(0.72),
            IconName::Minimize,
            move || {
                q_min.borrow_mut().push(TitleBarAction::Minimize);
            },
        );

        let q_max = Rc::clone(&actions);
        let (maximize_button, maximize_icon) = mount_window_control(
            &mut ctx,
            win_controls,
            p.text_secondary,
            p.text_primary,
            p.text_primary.with_opacity(0.72),
            IconName::Maximize,
            move || {
                q_max.borrow_mut().push(TitleBarAction::ToggleMaximize);
            },
        );

        let q_close = Rc::clone(&actions);
        let (close_button, close_icon) = mount_window_control(
            &mut ctx,
            win_controls,
            p.text_secondary,
            p.danger,
            p.danger.with_opacity(0.75),
            IconName::Close,
            move || {
                q_close.borrow_mut().push(TitleBarAction::CloseWindow);
            },
        );

        Self {
            root,
            #[cfg(test)]
            content_slot,
            left_wing,
            left_inset_spacer,
            left_drag_spacer,
            center_cluster,
            workspace_trigger,
            ws_icon,
            ws_label,
            ws_chevron,
            command_input,
            kytrix_trigger,
            kytrix_update_dot,
            kytrix_chevron,
            right_wing,
            right_drag_spacer,
            win_controls,
            right_inset_spacer,
            minimize_button,
            minimize_icon,
            maximize_button,
            maximize_icon,
            close_button,
            close_icon,
            is_macos: false,
            last_sig: None,
            actions,
        }
    }

    pub fn sync(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        state: &TitleBarState,
        tr: &Translate,
    ) {
        let sig = TitleBarSignature {
            theme: theme.config,
            locale: tr.locale(),
            state: state.clone(),
        };
        if self.last_sig.as_ref() == Some(&sig) {
            return;
        }
        let prev = self.last_sig.replace(sig);

        let mut ctx = UiContext::new(window, Arc::clone(theme));
        let p = theme.palette;

        let theme_changed = prev.as_ref().is_none_or(|old| old.theme != theme.config);
        let locale_changed = prev.as_ref().is_none_or(|old| old.locale != tr.locale());
        let insets_changed = prev.as_ref().is_none_or(|old| {
            old.state.macos_traffic_light_inset != state.macos_traffic_light_inset
        });
        let is_macos = state.macos_traffic_light_inset.is_some();
        self.is_macos = is_macos;

        if theme_changed {
            ctx.set_visual_style(self.root, VisualStyle::default());
        }

        if insets_changed {
            let left_safe = state
                .macos_traffic_light_inset
                .map_or(TITLEBAR_INSET_X_PX, |inset| {
                    f32::from(inset.max(TITLEBAR_MACOS_MIN_INSET_X_PX))
                });
            let right_safe = if is_macos {
                TITLEBAR_INSET_X_PX
            } else {
                TITLEBAR_WIN_BTN_W * 3.0
            };
            ctx.set_layout_style(self.left_wing, left_wing_layout(left_safe));
            ctx.set_layout_style(self.left_inset_spacer, inset_spacer_layout(Some(left_safe)));
            ctx.set_layout_style(self.right_wing, right_wing_layout(right_safe));
            ctx.set_layout_style(self.win_controls, win_controls_layout(is_macos));
            ctx.set_layout_style(
                self.right_inset_spacer,
                inset_spacer_layout(is_macos.then_some(TITLEBAR_INSET_X_PX)),
            );
        }

        let ws_name_changed = prev
            .as_ref()
            .is_none_or(|old| old.state.active_workspace_name != state.active_workspace_name);
        let ws_changed = theme_changed
            || ws_name_changed
            || prev.as_ref().is_none_or(|old| {
                old.state.active_workspace_index != state.active_workspace_index
                    || old.state.workspaces_open != state.workspaces_open
            });
        if ws_changed {
            let ws_vis = ghost_trigger_visual(theme, state.workspaces_open);
            let rest_bg = ws_vis.background;
            ctx.set_visual_style(self.workspace_trigger, ws_vis);
            attach_button_motion(&mut ctx, self.workspace_trigger, rest_bg, None, false);

            let ws_icon_color = if state.workspaces_open {
                p.accent
            } else {
                p.text_secondary
            };
            Icon::new(workspace_icon_for_index(state.active_workspace_index))
                .size(IconSize::Sm.px())
                .color(ws_icon_color)
                .update_node(ctx.window, self.ws_icon, ws_icon_color);

            if ws_name_changed {
                let _ = ctx
                    .window
                    .set_text(self.ws_label, state.active_workspace_name.clone());
            }
            if theme_changed
                && let Some(mut content) = ctx.window.text_content(self.ws_label).cloned()
            {
                content.style_override = Some(workspace_label_style(theme));
                content.version = content.version.wrapping_add(1);
                ctx.window.set_text_content(self.ws_label, content);
            }

            let ws_chevron_icon = if state.workspaces_open {
                IconName::ChevronUp
            } else {
                IconName::ChevronDown
            };
            Icon::new(ws_chevron_icon)
                .size(IconSize::Xs.px())
                .color(p.text_muted)
                .update_node(ctx.window, self.ws_chevron, p.text_muted);
            ctx.window
                .set_a11y_expanded(self.workspace_trigger, Some(state.workspaces_open));
        }

        if locale_changed || theme_changed {
            self.command_input.set_placeholder(
                ctx.window,
                tr.text("shell.command_input.placeholder"),
                theme,
            );
        }
        if locale_changed {
            ctx.window
                .set_a11y_label(self.workspace_trigger, tr.text("shell.workspace.title"));
            ctx.window
                .set_a11y_label(self.kytrix_trigger, tr.text("shell.kytrix_menu.title"));
            ctx.window
                .set_a11y_label(self.minimize_button, tr.text("window.system.minimize"));
            ctx.window
                .set_a11y_label(self.close_button, tr.text("window.system.close"));
        }

        let kx_changed = theme_changed
            || prev.as_ref().is_none_or(|old| {
                old.state.kytrix_open != state.kytrix_open
                    || old.state.has_update_indicator != state.has_update_indicator
            });
        if kx_changed {
            let kx_vis = ghost_trigger_visual(theme, state.kytrix_open);
            let rest_bg = kx_vis.background;
            ctx.set_visual_style(self.kytrix_trigger, kx_vis);
            attach_button_motion(&mut ctx, self.kytrix_trigger, rest_bg, None, false);

            ctx.set_layout_style(
                self.kytrix_update_dot,
                update_dot_layout(state.has_update_indicator),
            );
            if theme_changed {
                ctx.set_visual_style(
                    self.kytrix_update_dot,
                    VisualStyle::default()
                        .with_background(p.success)
                        .with_radius(theme.radius.pill),
                );
            }

            let kx_chevron_icon = if state.kytrix_open {
                IconName::ChevronUp
            } else {
                IconName::ChevronDown
            };
            Icon::new(kx_chevron_icon)
                .size(IconSize::Xs.px())
                .color(p.text_muted)
                .update_node(ctx.window, self.kytrix_chevron, p.text_muted);
            ctx.window
                .set_a11y_expanded(self.kytrix_trigger, Some(state.kytrix_open));
        }

        let max_changed = theme_changed
            || locale_changed
            || prev
                .as_ref()
                .is_none_or(|old| old.state.is_maximized != state.is_maximized);
        if max_changed {
            let max_icon = if state.is_maximized {
                IconName::Restore
            } else {
                IconName::Maximize
            };
            Icon::new(max_icon)
                .size(IconSize::Xs.px())
                .color(p.text_secondary)
                .update_node(ctx.window, self.maximize_icon, p.text_secondary);
            let max_label = tr.text(if state.is_maximized {
                "window.system.restore"
            } else {
                "window.system.maximize"
            });
            ctx.window.set_a11y_label(self.maximize_button, max_label);
        }

        if theme_changed {
            apply_window_control_theme(
                &mut ctx,
                self.minimize_button,
                self.minimize_icon,
                p.text_secondary,
                p.text_primary,
                p.text_primary.with_opacity(0.72),
            );
            apply_window_control_theme(
                &mut ctx,
                self.maximize_button,
                self.maximize_icon,
                p.text_secondary,
                p.text_primary,
                p.text_primary.with_opacity(0.72),
            );
            apply_window_control_theme(
                &mut ctx,
                self.close_button,
                self.close_icon,
                p.text_secondary,
                p.danger,
                p.danger.with_opacity(0.75),
            );
        }

        ctx.window.mark_scene_dirty();
    }

    pub fn drain_actions(&self) -> Vec<TitleBarAction> {
        std::mem::take(&mut *self.actions.borrow_mut())
    }

    pub const fn root_node(&self) -> NodeId {
        self.root
    }

    pub const fn workspace_trigger_node(&self) -> Option<NodeId> {
        Some(self.workspace_trigger)
    }

    pub const fn command_input_node(&self) -> NodeId {
        self.command_input.root()
    }

    pub const fn command_input_text_node(&self) -> NodeId {
        self.command_input.text_node()
    }

    pub const fn kytrix_trigger_node(&self) -> NodeId {
        self.kytrix_trigger
    }

    pub const fn kytrix_update_dot_node(&self) -> NodeId {
        self.kytrix_update_dot
    }

    pub const fn center_cluster_node(&self) -> NodeId {
        self.center_cluster
    }

    pub fn minimize_button_node(&self) -> Option<NodeId> {
        (!self.is_macos).then_some(self.minimize_button)
    }

    pub fn maximize_button_node(&self) -> Option<NodeId> {
        (!self.is_macos).then_some(self.maximize_button)
    }

    pub fn close_button_node(&self) -> Option<NodeId> {
        (!self.is_macos).then_some(self.close_button)
    }

    pub fn drag_nodes(&self) -> Vec<NodeId> {
        vec![self.left_drag_spacer, self.right_drag_spacer]
    }

    pub fn compute_drag_rects(&self, window: &Window) -> Vec<[i32; 4]> {
        self.drag_nodes()
            .into_iter()
            .filter_map(|node| window.snapped_device_rect(node))
            .filter(|r| r[2] > 0 && r[3] > 0)
            .collect()
    }
}

fn left_wing_layout(left_safe: f32) -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .flex_grow(1.0)
        .flex_basis(px(0.0))
        .min_width(px(left_safe + TITLEBAR_MIN_DRAG_SPACER_W))
        .height_percent(1.0)
        .align_center()
}

fn right_wing_layout(right_safe: f32) -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .flex_grow(1.0)
        .flex_basis(px(0.0))
        .min_width(px(right_safe))
        .height_percent(1.0)
        .align_center()
}

fn inset_spacer_layout(width: Option<f32>) -> LayoutStyle {
    match width {
        Some(w) if w > 0.0 => LayoutStyle::default()
            .width(px(w))
            .height_percent(1.0)
            .flex_shrink(0.0),
        _ => LayoutStyle::default().display_none(),
    }
}

fn win_controls_layout(is_macos: bool) -> LayoutStyle {
    if is_macos {
        LayoutStyle::default().display_none()
    } else {
        LayoutStyle::default()
            .row()
            .align_center()
            .height(px(TITLEBAR_HEIGHT))
            .flex_shrink(0.0)
    }
}

fn update_dot_layout(visible: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .absolute()
        .inset_right_top(px(-2.0), px(-1.0))
        .size(px(6.0), px(6.0));
    if visible { base } else { base.display_none() }
}

fn ghost_trigger_visual(theme: &Theme, open: bool) -> VisualStyle {
    let base = VisualStyle::default().with_radius(theme.radius.base);
    if open {
        base.with_background(theme.palette.accent_soft)
    } else {
        base
    }
}

fn workspace_label_style(theme: &Theme) -> ui::text::shaper::TextStyle {
    theme
        .text_style(TextRole::ControlLabel, theme.palette.text_primary)
        .with_wrap(TextWrap::NoWrap)
        .with_overflow(TextOverflow::Ellipsis)
        .with_max_lines(Some(1))
}

fn mount_window_control(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    rest_color: Color,
    hover_color: Color,
    press_color: Color,
    icon: IconName,
    on_click: impl FnMut() + 'static,
) -> (NodeId, NodeId) {
    let btn = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .width(px(TITLEBAR_WIN_BTN_W))
            .height_percent(1.0)
            .align_center()
            .justify_center()
            .flex_shrink(0.0),
        VisualStyle::default(),
    );
    ctx.set_cursor(btn, Cursor::Pointer);
    ctx.set_focusable(btn, FocusPolicy::TabStop);
    wire_click_handler(ctx, btn, false, on_click);
    let icon_node = Icon::new(icon)
        .size(IconSize::Xs.px())
        .color(rest_color)
        .mount(ctx, btn);
    ctx.window.set_pointer_transparent(icon_node, true);
    apply_window_control_theme(ctx, btn, icon_node, rest_color, hover_color, press_color);
    (btn, icon_node)
}

fn apply_window_control_theme(
    ctx: &mut UiContext<'_>,
    btn: NodeId,
    icon_node: NodeId,
    rest_color: Color,
    hover_color: Color,
    press_color: Color,
) {
    let m = ctx.theme.motion;
    ctx.window.set_state_style(
        btn,
        NodeStateStyle::default()
            .with_focus_ring(ctx.theme.focus_ring())
            .with_durations(m.hover_duration_s, m.press_duration_s),
    );
    let icon_state = NodeStateStyle::default()
        .with_state_source(btn)
        .with_rest(StateStyleTarget {
            fill: Some(rest_color),
            ..Default::default()
        })
        .with_hover(StateStyleTarget {
            fill: Some(hover_color),
            ..Default::default()
        })
        .with_pressed(StateStyleTarget {
            fill: Some(press_color),
            ..Default::default()
        })
        .with_durations(m.hover_duration_s, m.press_duration_s);
    ctx.window.set_state_style(icon_node, icon_state);
}

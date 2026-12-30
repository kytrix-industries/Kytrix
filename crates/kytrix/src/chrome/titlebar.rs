use std::{cell::RefCell, rc::Rc, sync::Arc};

use i18n::{locale::Locale, translate::Translate};
use smol_str::SmolStr;
use ui::{
    app::Window,
    context::UiContext,
    controls::{
        button::{Button, ButtonHandle, ButtonStyle, ButtonTintColors, ButtonTone},
        icon::{Icon, IconName},
        input::{SearchInput, SearchInputHandle},
    },
    math::px,
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextOverflow, TextWrap},
    theme::{ControlSize, IconSize, TextRole, Theme, ThemeConfig},
    tree::NodeId,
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
    workspace_trigger: ButtonHandle,
    ws_icon: NodeId,
    ws_label: NodeId,
    ws_chevron: NodeId,
    command_input: SearchInputHandle,
    kytrix_trigger: ButtonHandle,
    kytrix_update_dot: NodeId,
    kytrix_chevron: NodeId,
    right_wing: NodeId,
    right_drag_spacer: NodeId,
    win_controls: NodeId,
    right_inset_spacer: NodeId,
    minimize_button: ButtonHandle,
    maximize_button: ButtonHandle,
    close_button: ButtonHandle,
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

        let q_ws = Rc::clone(&actions);
        let (workspace_trigger, (ws_icon, ws_label, ws_chevron)) = Button::new("")
            .size(ControlSize::Sm)
            .tone(ButtonTone::Ghost)
            .max_width_px(TITLEBAR_WORKSPACE_MAX_WIDTH)
            .padding_x_px(theme.spacing.sm.0)
            .mount_custom_with(
                &mut ctx,
                center_cluster,
                |c, slot| {
                    let ws_icon = Icon::new(workspace_icon_for_index(0))
                        .size(IconSize::Sm.px())
                        .color(p.text_secondary)
                        .mount(c, slot.root());
                    c.window.set_pointer_transparent(ws_icon, true);
                    let ws_label = c.mount_text_styled(
                        slot.root(),
                        SmolStr::new_static(""),
                        workspace_label_style(&c.theme),
                        LayoutStyle::default().flex_shrink(1.0).min_width(px(0.0)),
                    );
                    c.window.set_pointer_transparent(ws_label, true);
                    let ws_chevron = Icon::new(IconName::ChevronDown)
                        .size(IconSize::Xs.px())
                        .color(p.text_muted)
                        .mount(c, slot.root());
                    c.window.set_pointer_transparent(ws_chevron, true);
                    (ws_icon, ws_label, ws_chevron)
                },
                move |_| {
                    q_ws.borrow_mut().push(TitleBarAction::ToggleWorkspaces);
                },
            );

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

        let q_kx = Rc::clone(&actions);
        let (kytrix_trigger, (kytrix_update_dot, kytrix_chevron)) = Button::new("")
            .size(ControlSize::Sm)
            .tone(ButtonTone::Ghost)
            .padding_x_px(theme.spacing.xs.0)
            .mount_custom_with(
                &mut ctx,
                center_cluster,
                |c, slot| {
                    let kytrix_logo_box = c.mount_box(
                        slot.root(),
                        LayoutStyle::default()
                            .relative()
                            .size(IconSize::Sm.px(), IconSize::Sm.px())
                            .align_center()
                            .justify_center()
                            .flex_shrink(0.0),
                        VisualStyle::default(),
                    );
                    c.window.set_pointer_transparent(kytrix_logo_box, true);
                    let kytrix_logo = mount_brand_symbol(c, kytrix_logo_box, IconSize::Sm.px());
                    c.window.set_pointer_transparent(kytrix_logo, true);
                    let kytrix_update_dot = c.mount_box(
                        kytrix_logo_box,
                        update_dot_layout(false),
                        VisualStyle::default()
                            .with_background(p.success)
                            .with_radius(c.theme.radius.pill),
                    );
                    c.window.set_pointer_transparent(kytrix_update_dot, true);
                    let kytrix_chevron = Icon::new(IconName::ChevronDown)
                        .size(IconSize::Xs.px())
                        .color(p.text_muted)
                        .mount(c, slot.root());
                    c.window.set_pointer_transparent(kytrix_chevron, true);
                    (kytrix_update_dot, kytrix_chevron)
                },
                move |_| {
                    q_kx.borrow_mut().push(TitleBarAction::ToggleKytrixMenu);
                },
            );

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

        let neutral_win_tint = window_control_neutral_tint(theme);
        let close_win_tint = window_control_close_tint(theme);

        let q_min = Rc::clone(&actions);
        let minimize_button = Button::icon(IconName::Minimize, "")
            .size(ControlSize::Xs)
            .style(ButtonStyle::TintOnly)
            .tint_colors(neutral_win_tint)
            .width_px(TITLEBAR_WIN_BTN_W)
            .height_px(TITLEBAR_HEIGHT)
            .mount_with(&mut ctx, win_controls, move || {
                q_min.borrow_mut().push(TitleBarAction::Minimize);
            });

        let q_max = Rc::clone(&actions);
        let maximize_button = Button::icon(IconName::Maximize, "")
            .size(ControlSize::Xs)
            .style(ButtonStyle::TintOnly)
            .tint_colors(neutral_win_tint)
            .width_px(TITLEBAR_WIN_BTN_W)
            .height_px(TITLEBAR_HEIGHT)
            .mount_with(&mut ctx, win_controls, move || {
                q_max.borrow_mut().push(TitleBarAction::ToggleMaximize);
            });

        let q_close = Rc::clone(&actions);
        let close_button = Button::icon(IconName::Close, "")
            .size(ControlSize::Xs)
            .style(ButtonStyle::TintOnly)
            .tint_colors(close_win_tint)
            .width_px(TITLEBAR_WIN_BTN_W)
            .height_px(TITLEBAR_HEIGHT)
            .mount_with(&mut ctx, win_controls, move || {
                q_close.borrow_mut().push(TitleBarAction::CloseWindow);
            });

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
            maximize_button,
            close_button,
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
            self.workspace_trigger
                .set_active(ctx.window, state.workspaces_open, theme);
            if theme_changed {
                self.workspace_trigger.sync_theme(ctx.window, theme);
            }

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
                .set_a11y_expanded(self.workspace_trigger.root(), Some(state.workspaces_open));
        }

        if locale_changed || theme_changed {
            self.command_input.set_placeholder(
                ctx.window,
                tr.text("shell.command_input.placeholder"),
                theme,
            );
        }
        if locale_changed {
            ctx.window.set_a11y_label(
                self.workspace_trigger.root(),
                tr.text("shell.workspace.title"),
            );
            ctx.window.set_a11y_label(
                self.kytrix_trigger.root(),
                tr.text("shell.kytrix_menu.title"),
            );
            ctx.window.set_a11y_label(
                self.minimize_button.root(),
                tr.text("window.system.minimize"),
            );
            ctx.window
                .set_a11y_label(self.close_button.root(), tr.text("window.system.close"));
        }

        let kx_changed = theme_changed
            || prev.as_ref().is_none_or(|old| {
                old.state.kytrix_open != state.kytrix_open
                    || old.state.has_update_indicator != state.has_update_indicator
            });
        if kx_changed {
            self.kytrix_trigger
                .set_active(ctx.window, state.kytrix_open, theme);
            if theme_changed {
                self.kytrix_trigger.sync_theme(ctx.window, theme);
            }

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
                .set_a11y_expanded(self.kytrix_trigger.root(), Some(state.kytrix_open));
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
            self.maximize_button.set_icon(ctx.window, max_icon, theme);
            let max_label = tr.text(if state.is_maximized {
                "window.system.restore"
            } else {
                "window.system.maximize"
            });
            ctx.window
                .set_a11y_label(self.maximize_button.root(), max_label);
        }

        if theme_changed {
            let neutral_tint = window_control_neutral_tint(theme);
            let close_tint = window_control_close_tint(theme);
            self.minimize_button
                .set_tint_colors(ctx.window, Some(neutral_tint), theme);
            self.minimize_button.sync_theme(ctx.window, theme);
            self.maximize_button
                .set_tint_colors(ctx.window, Some(neutral_tint), theme);
            self.maximize_button.sync_theme(ctx.window, theme);
            self.close_button
                .set_tint_colors(ctx.window, Some(close_tint), theme);
            self.close_button.sync_theme(ctx.window, theme);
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
        Some(self.workspace_trigger.root())
    }

    pub const fn command_input_node(&self) -> NodeId {
        self.command_input.root()
    }

    pub const fn command_input_text_node(&self) -> NodeId {
        self.command_input.text_node()
    }

    pub const fn kytrix_trigger_node(&self) -> NodeId {
        self.kytrix_trigger.root()
    }

    pub const fn kytrix_update_dot_node(&self) -> NodeId {
        self.kytrix_update_dot
    }

    pub const fn center_cluster_node(&self) -> NodeId {
        self.center_cluster
    }

    pub fn minimize_button_node(&self) -> Option<NodeId> {
        (!self.is_macos).then_some(self.minimize_button.root())
    }

    pub fn maximize_button_node(&self) -> Option<NodeId> {
        (!self.is_macos).then_some(self.maximize_button.root())
    }

    pub fn close_button_node(&self) -> Option<NodeId> {
        (!self.is_macos).then_some(self.close_button.root())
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

fn workspace_label_style(theme: &Theme) -> ui::text::shaper::TextStyle {
    theme
        .text_style(TextRole::ControlLabel, theme.palette.text_primary)
        .with_wrap(TextWrap::NoWrap)
        .with_overflow(TextOverflow::Ellipsis)
        .with_max_lines(Some(1))
}

fn window_control_neutral_tint(theme: &Theme) -> ButtonTintColors {
    let p = theme.palette;
    ButtonTintColors {
        rest: p.text_secondary,
        hover: p.text_primary,
        pressed: p.text_primary.with_opacity(0.72),
    }
}

fn window_control_close_tint(theme: &Theme) -> ButtonTintColors {
    let p = theme.palette;
    ButtonTintColors {
        rest: p.text_secondary,
        hover: p.danger,
        pressed: p.danger.with_opacity(0.75),
    }
}

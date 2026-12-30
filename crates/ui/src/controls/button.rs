use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use smol_str::SmolStr;

use crate::{
    animation::{Easing, PropertyKind, RepeatMode, TransitionCurve},
    app::Window,
    color::Color,
    context::UiContext,
    controls::{
        feedback::Spinner,
        icon::{Icon, IconName},
    },
    interaction::{EventPhase, Propagation, RoutedEvent},
    internal::{
        interactive::{
            attach_button_motion, build_button_state_style, is_activate, wire_roving_keys,
        },
        layout_helpers::{bg_vis, ls, row_c},
        motion_rect_sync::ancestor_scroll_nodes,
    },
    math::{LogicalEdges, LogicalPx, px},
    style::{
        Cursor, InheritValue, InheritedPatch, LayoutStyle, NodeStateStyle, StateStyleTarget,
        VisualStyle,
    },
    text::shaper::same_tabular_width_shape,
    theme::{ControlSize, ControlSurfaceRole, Theme},
    tree::{FocusPolicy, NodeId},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ButtonTone {
    Primary,
    #[default]
    Default,
    Ghost,
    Buy,
    Sell,
    Success,
    Danger,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ButtonStyle {
    #[default]
    Surface,
    TintOnly,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ButtonTintColors {
    pub rest: Color,
    pub hover: Color,
    pub pressed: Color,
}

impl ButtonTintColors {
    pub fn neutral(theme: &Theme) -> Self {
        let p = theme.palette;
        Self {
            rest: p.text_secondary,
            hover: p.text_primary,
            pressed: p.text_primary.with_opacity(0.72),
        }
    }

    pub fn muted(theme: &Theme) -> Self {
        let p = theme.palette;
        Self {
            rest: p.text_muted,
            hover: p.text_primary,
            pressed: p.text_primary.with_opacity(0.72),
        }
    }

    pub fn accent(theme: &Theme) -> Self {
        let p = theme.palette;
        Self {
            rest: p.accent,
            hover: p.accent_hover,
            pressed: p.accent_press,
        }
    }

    pub fn danger(theme: &Theme) -> Self {
        let p = theme.palette;
        Self {
            rest: p.text_secondary,
            hover: p.danger,
            pressed: p.danger.with_opacity(0.75),
        }
    }

    pub fn buy(theme: &Theme) -> Self {
        Self::solid(theme.palette.market_up)
    }

    pub fn sell(theme: &Theme) -> Self {
        Self::solid(theme.palette.market_down)
    }

    pub fn success(theme: &Theme) -> Self {
        Self::solid(theme.palette.success)
    }

    pub fn solid(color: Color) -> Self {
        Self {
            rest: color,
            hover: color,
            pressed: color.with_opacity(0.75),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ButtonSlotCtx {
    root: NodeId,
}

impl ButtonSlotCtx {
    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub fn tint_state_style(&self, colors: ButtonTintColors, theme: &Theme) -> NodeStateStyle {
        button_tint_state_style(theme, self.root, colors)
    }
}

pub fn button_tint_state_style(
    theme: &Theme,
    source: NodeId,
    colors: ButtonTintColors,
) -> NodeStateStyle {
    let m = theme.motion;
    NodeStateStyle::default()
        .with_state_source(source)
        .with_rest(StateStyleTarget {
            fill: Some(colors.rest),
            ..Default::default()
        })
        .with_hover(StateStyleTarget {
            fill: Some(colors.hover),
            ..Default::default()
        })
        .with_pressed(StateStyleTarget {
            fill: Some(colors.pressed),
            ..Default::default()
        })
        .with_durations(m.hover_duration_s, m.press_duration_s)
}

fn resolve_tint_colors(
    theme: &Theme,
    tone: ButtonTone,
    active: bool,
    tint_colors: Option<ButtonTintColors>,
    icon_color: Option<Color>,
) -> ButtonTintColors {
    if let Some(c) = tint_colors {
        return c;
    }
    if let Some(c) = icon_color {
        return ButtonTintColors::solid(c);
    }
    if active {
        return ButtonTintColors::accent(theme);
    }
    match tone {
        ButtonTone::Primary => ButtonTintColors::accent(theme),
        ButtonTone::Danger => ButtonTintColors::danger(theme),
        ButtonTone::Buy => ButtonTintColors::buy(theme),
        ButtonTone::Sell => ButtonTintColors::sell(theme),
        ButtonTone::Success => ButtonTintColors::success(theme),
        ButtonTone::Default | ButtonTone::Ghost => ButtonTintColors::neutral(theme),
    }
}

fn resolve_visual(theme: &Theme, tone: ButtonTone, active: bool) -> (VisualStyle, Color) {
    let (p, r) = (&theme.palette, theme.radius.base);
    match tone {
        ButtonTone::Primary => (bg_vis(p.accent, r), p.on_accent),
        ButtonTone::Default | ButtonTone::Ghost if active => (bg_vis(p.accent_soft, r), p.accent),
        ButtonTone::Default => (
            theme.control_surface_visual(ControlSurfaceRole::Control),
            p.text_primary,
        ),
        ButtonTone::Ghost => (bg_vis(Color::TRANSPARENT, r), p.text_secondary),
        ButtonTone::Buy => (bg_vis(p.market_up_soft, r), p.market_up),
        ButtonTone::Sell => (bg_vis(p.market_down_soft, r), p.market_down),
        ButtonTone::Success => (bg_vis(p.success_soft, r), p.success),
        ButtonTone::Danger => (bg_vis(p.danger_soft, r), p.danger),
    }
}

fn button_root_layout(
    theme: &Theme,
    size: ControlSize,
    style: ButtonStyle,
    icon_only: bool,
    full_width: bool,
    overrides: Option<&ButtonOverrides>,
) -> LayoutStyle {
    let mut layout = if icon_only {
        Button::square_layout(size.height())
    } else {
        let pad_x = overrides
            .and_then(|o| o.padding_x_px)
            .map(px)
            .unwrap_or_else(|| match style {
                ButtonStyle::Surface => size.pad_x(),
                ButtonStyle::TintOnly => theme.spacing.xs,
            });
        let mut l = row_c(theme.spacing.xs.0)
            .height(size.height())
            .padding(LogicalEdges::xy(pad_x, px(0.0)))
            .justify_center();
        if full_width {
            l = l.width_percent(1.0);
        }
        l
    };
    if let Some(ov) = overrides {
        if let Some(w) = ov.width_px {
            layout = layout.width(px(w)).flex_shrink(0.0);
        }
        if let Some(h) = ov.height_px {
            layout = layout.height(px(h)).flex_shrink(0.0);
        }
        if let Some(mw) = ov.max_width_px {
            let mh = ov.height_px.unwrap_or(size.height().0);
            layout = layout.max_size(px(mw), px(mh)).overflow_hidden();
        }
    }
    layout
}

fn rest_border_of(vis: &VisualStyle) -> Option<Color> {
    (vis.border.width.0 > 0.0 && !vis.border.color.is_transparent()).then_some(vis.border.color)
}

fn button_text_style(
    theme: &Theme,
    size: ControlSize,
    tone: ButtonTone,
    fg: Color,
    tabular: bool,
) -> crate::text::shaper::TextStyle {
    let mut ts = theme.text_style(size.text_role(), fg);
    if matches!(
        tone,
        ButtonTone::Primary | ButtonTone::Buy | ButtonTone::Sell | ButtonTone::Success
    ) {
        ts.font_weight = 600;
    }
    if tabular {
        ts = ts.tabular();
    }
    ts
}

fn wire_stop_pointer_down(ctx: &mut UiContext<'_>, node: NodeId) {
    for phase in [EventPhase::Target, EventPhase::Bubble] {
        ctx.window.on_event(node, phase, move |ev, _| {
            if matches!(ev.event, RoutedEvent::PointerDown { .. }) {
                Propagation::Stop
            } else {
                Propagation::Continue
            }
        });
    }
}

fn wire_gated_click_window(
    ctx: &mut UiContext<'_>,
    node: NodeId,
    blocked: Rc<Cell<bool>>,
    on_click: Box<dyn FnMut(&mut Window)>,
) {
    let cb: Rc<RefCell<dyn FnMut(&mut Window)>> = Rc::new(RefCell::new(on_click));
    for phase in [EventPhase::Target, EventPhase::Bubble] {
        let cb = Rc::clone(&cb);
        let blocked = Rc::clone(&blocked);
        ctx.window.on_event(node, phase, move |ev, win| {
            if is_activate(&ev.event) {
                if blocked.get() {
                    return Propagation::Stop;
                }
                (cb.borrow_mut())(win);
                Propagation::Stop
            } else {
                Propagation::Continue
            }
        });
    }
}

fn wire_gated_click(
    ctx: &mut UiContext<'_>,
    node: NodeId,
    blocked: Rc<Cell<bool>>,
    on_click: Box<dyn FnMut()>,
) {
    let cb: Rc<RefCell<dyn FnMut()>> = Rc::new(RefCell::new(on_click));
    for phase in [EventPhase::Target, EventPhase::Bubble] {
        let cb = Rc::clone(&cb);
        let blocked = Rc::clone(&blocked);
        ctx.window.on_event(node, phase, move |ev, _| {
            if is_activate(&ev.event) {
                if blocked.get() {
                    return Propagation::Stop;
                }
                (cb.borrow_mut())();
                Propagation::Stop
            } else {
                Propagation::Continue
            }
        });
    }
}

fn apply_button_interactivity(
    window: &mut Window,
    theme: &Theme,
    node: NodeId,
    rest_bg: Color,
    rest_b: Option<Color>,
    vis: VisualStyle,
    disabled: bool,
    cursor: Cursor,
    update_policy: bool,
) {
    let vis = if disabled {
        vis.with_opacity(0.50)
    } else {
        vis
    };
    let _ = window.set_visual_style(node, vis);
    if update_policy {
        window.set_focus_policy(
            node,
            if disabled {
                FocusPolicy::None
            } else {
                FocusPolicy::TabStop
            },
        );
        let _ = window.merge_inherited_patch(
            node,
            InheritedPatch {
                cursor: InheritValue::Value(if disabled { Cursor::NotAllowed } else { cursor }),
                enabled: InheritValue::Value(!disabled),
                pointer_events: InheritValue::Value(!disabled),
                ..Default::default()
            },
        );
    }
    if disabled {
        window.set_state_style(node, NodeStateStyle::default());
    } else {
        window.set_state_style(node, build_button_state_style(theme, rest_bg, rest_b));
    }
}

fn apply_tint_only_root(
    window: &mut Window,
    theme: &Theme,
    node: NodeId,
    disabled: bool,
    update_policy: bool,
) {
    let mut vis = VisualStyle::default().with_radius(theme.radius.base);
    if disabled {
        vis = vis.with_opacity(0.50);
    }
    let _ = window.set_visual_style(node, vis);
    if update_policy {
        window.set_focus_policy(
            node,
            if disabled {
                FocusPolicy::None
            } else {
                FocusPolicy::TabStop
            },
        );
        let _ = window.merge_inherited_patch(
            node,
            InheritedPatch {
                cursor: InheritValue::Value(if disabled {
                    Cursor::NotAllowed
                } else {
                    Cursor::Pointer
                }),
                enabled: InheritValue::Value(!disabled),
                pointer_events: InheritValue::Value(!disabled),
                ..Default::default()
            },
        );
    }
    let m = theme.motion;
    window.set_state_style(
        node,
        if disabled {
            NodeStateStyle::default()
        } else {
            NodeStateStyle::default()
                .with_focus_ring(theme.focus_ring())
                .with_durations(m.hover_duration_s, m.press_duration_s)
        },
    );
}

fn mount_spinner_in_slot(
    window: &mut Window,
    theme: &Theme,
    slot: NodeId,
    size: LogicalPx,
    color: Color,
) {
    window.clear_children(slot);
    let mut ctx = UiContext::new(window, Arc::new(theme.clone()));
    let sp = Spinner::new(size).color(color).mount(&mut ctx, slot);
    ctx.set_pointer_transparent(sp);
}

fn clear_state_style_if_set(window: &mut Window, node: NodeId) {
    if window.state_style(node).is_some() {
        window.set_state_style(node, NodeStateStyle::default());
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
struct ButtonOverrides {
    icon_size: Option<LogicalPx>,
    icon_color: Option<Color>,
    tint_colors: Option<ButtonTintColors>,
    width_px: Option<f32>,
    height_px: Option<f32>,
    max_width_px: Option<f32>,
    padding_x_px: Option<f32>,
}

impl ButtonOverrides {
    fn from_parts(
        icon_size: Option<LogicalPx>,
        icon_color: Option<Color>,
        tint_colors: Option<ButtonTintColors>,
        width_px: Option<f32>,
        height_px: Option<f32>,
        max_width_px: Option<f32>,
        padding_x_px: Option<f32>,
    ) -> Option<Box<Self>> {
        if icon_size.is_none()
            && icon_color.is_none()
            && tint_colors.is_none()
            && width_px.is_none()
            && height_px.is_none()
            && max_width_px.is_none()
            && padding_x_px.is_none()
        {
            None
        } else {
            Some(Box::new(Self {
                icon_size,
                icon_color,
                tint_colors,
                width_px,
                height_px,
                max_width_px,
                padding_x_px,
            }))
        }
    }
}

#[derive(Clone, Debug)]
pub struct ButtonHandle {
    root: NodeId,
    label_node: Option<NodeId>,
    spinner_slot: Option<NodeId>,
    leading_icon_node: Option<NodeId>,
    trailing_icon_node: Option<NodeId>,
    blocked: Rc<Cell<bool>>,
    overrides: Option<Box<ButtonOverrides>>,
    leading_icon: Option<IconName>,
    trailing_icon: Option<IconName>,
    inline_label: Option<SmolStr>,
    size: ControlSize,
    tone: ButtonTone,
    style: ButtonStyle,
    icon_only: bool,
    dynamic_inline_label: bool,
    full_width: bool,
    active: bool,
    disabled: bool,
    loading: bool,
    allow_click_while_loading: bool,
    tabular: bool,
}

impl ButtonHandle {
    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn label_node(&self) -> Option<NodeId> {
        self.label_node
    }

    pub const fn icon_node(&self) -> Option<NodeId> {
        self.leading_icon_node
    }

    pub const fn trailing_icon_node(&self) -> Option<NodeId> {
        self.trailing_icon_node
    }

    pub const fn icon(&self) -> Option<IconName> {
        self.leading_icon
    }

    pub const fn tone(&self) -> ButtonTone {
        self.tone
    }

    pub const fn style(&self) -> ButtonStyle {
        self.style
    }

    pub const fn active(&self) -> bool {
        self.active
    }

    pub const fn disabled(&self) -> bool {
        self.disabled
    }

    pub const fn loading(&self) -> bool {
        self.loading
    }

    pub const fn is_icon_only(&self) -> bool {
        self.icon_only
    }

    fn root_layout(&self, theme: &Theme) -> LayoutStyle {
        let mut layout = button_root_layout(
            theme,
            self.size,
            self.style,
            self.icon_only,
            self.full_width,
            self.overrides.as_deref(),
        );
        if self.dynamic_inline_label && !self.full_width {
            layout = layout.flex_shrink(0.0);
        }
        layout
    }

    fn label_fg_color(&self, theme: &Theme) -> Color {
        match self.style {
            ButtonStyle::Surface => resolve_visual(theme, self.tone, self.active).1,
            ButtonStyle::TintOnly => {
                resolve_tint_colors(
                    theme,
                    self.tone,
                    self.active,
                    self.tint_colors(),
                    self.icon_color(),
                )
                .rest
            }
        }
    }

    fn icon_size(&self) -> Option<LogicalPx> {
        self.overrides.as_ref().and_then(|o| o.icon_size)
    }

    fn icon_color(&self) -> Option<Color> {
        self.overrides.as_ref().and_then(|o| o.icon_color)
    }

    fn tint_colors(&self) -> Option<ButtonTintColors> {
        self.overrides.as_ref().and_then(|o| o.tint_colors)
    }

    fn resolved_icon_px(&self) -> LogicalPx {
        self.icon_size()
            .unwrap_or_else(|| self.size.icon_size().px())
    }

    pub fn set_disabled(&mut self, window: &mut Window, disabled: bool, theme: &Theme) -> bool {
        if self.disabled == disabled || !window.is_alive(self.root) {
            return false;
        }
        self.disabled = disabled;
        self.sync_visuals_inner(window, theme, true, false);
        true
    }

    pub fn set_loading(&mut self, window: &mut Window, loading: bool, theme: &Theme) -> bool {
        if self.loading == loading || !window.is_alive(self.root) {
            return false;
        }
        self.loading = loading;
        if loading {
            match self.spinner_slot {
                Some(slot) => {
                    let _ =
                        window.set_layout_style(slot, ls().row().align_center().flex_shrink(0.0));
                }
                None => {
                    let slot = {
                        let mut ctx = UiContext::new(window, Arc::new(theme.clone()));
                        let s = ctx
                            .mount_box_plain(self.root, ls().row().align_center().flex_shrink(0.0));
                        ctx.set_pointer_transparent(s);
                        s
                    };
                    let idx = usize::from(self.leading_icon_node.is_some());
                    let _ = window.reorder_child(self.root, slot, idx);
                    self.spinner_slot = Some(slot);
                }
            }
        } else if let Some(slot) = self.spinner_slot {
            window.clear_children(slot);
            let _ = window.set_layout_style(slot, ls().display_none());
        }
        if let Some(ic_node) = self.leading_icon_node {
            let icon_sz = self.resolved_icon_px();
            let _ = window.set_layout_style(
                ic_node,
                if loading {
                    ls().size(icon_sz, icon_sz).flex_shrink(0.0).display_none()
                } else {
                    ls().size(icon_sz, icon_sz).flex_shrink(0.0)
                },
            );
        }
        self.sync_visuals(window, theme, true);
        true
    }

    pub fn set_label(&mut self, window: &mut Window, label: impl Into<SmolStr>) -> bool {
        if !window.is_alive(self.root) {
            return false;
        }
        let next = label.into();
        window.set_a11y_label(self.root, next.clone());
        match self.label_node {
            Some(lbl) => window.set_text(lbl, next),
            None => true,
        }
    }

    pub fn set_inline_label(
        &mut self,
        window: &mut Window,
        label: Option<SmolStr>,
        theme: &Theme,
    ) -> bool {
        if !self.dynamic_inline_label || !window.is_alive(self.root) {
            return false;
        }
        let next = label.filter(|s| !s.is_empty());
        if self.inline_label == next {
            return false;
        }
        let paint_only = self.tabular
            && matches!(
                (&self.inline_label, &next),
                (Some(prev), Some(curr)) if same_tabular_width_shape(prev, curr)
            );
        self.inline_label = next.clone();
        let now_icon_only = next.is_none();
        let was_icon_only = self.icon_only;
        self.icon_only = now_icon_only;
        if was_icon_only != now_icon_only {
            let _ = window.set_layout_style(self.root, self.root_layout(theme));
            if let Some(lbl) = self.label_node {
                let _ = window.set_layout_style(
                    lbl,
                    if now_icon_only {
                        ls().display_none()
                    } else {
                        ls().flex_shrink(0.0)
                    },
                );
            }
        }
        if let Some(lbl) = self.label_node {
            if let Some(txt) = next {
                if paint_only {
                    let _ = window.set_text_paint_only(lbl, txt);
                } else {
                    let _ = window.set_text(lbl, txt);
                }
            } else if let Some(mut c) = window.text_content(lbl).cloned() {
                c.text = SmolStr::new_static("");
                c.spans.clear();
                c.style_override = Some(button_text_style(
                    theme,
                    self.size,
                    self.tone,
                    self.label_fg_color(theme),
                    self.tabular,
                ));
                window.set_text_content_paint_only(lbl, c);
            }
        }
        true
    }

    pub fn sync_theme(&self, window: &mut Window, theme: &Theme) {
        if !window.is_alive(self.root) {
            return;
        }
        let _ = window.set_layout_style(self.root, self.root_layout(theme));
        self.sync_visuals(window, theme, true);
    }

    pub fn set_tone(&mut self, window: &mut Window, tone: ButtonTone, theme: &Theme) -> bool {
        if self.tone == tone || !window.is_alive(self.root) {
            return false;
        }
        self.tone = tone;
        if self.style == ButtonStyle::TintOnly {
            if self.tint_colors().is_none() && self.icon_color().is_none() {
                self.sync_tint_children(window, theme);
            }
        } else {
            self.sync_visuals(window, theme, false);
        }
        true
    }

    pub fn set_style(&mut self, window: &mut Window, style: ButtonStyle, theme: &Theme) -> bool {
        if self.style == style || !window.is_alive(self.root) {
            return false;
        }
        self.style = style;
        if !self.icon_only {
            let _ = window.set_layout_style(self.root, self.root_layout(theme));
        }
        self.sync_visuals(window, theme, false);
        true
    }

    pub fn set_tint_colors(
        &mut self,
        window: &mut Window,
        tint_colors: Option<ButtonTintColors>,
        theme: &Theme,
    ) -> bool {
        if self.tint_colors() == tint_colors || !window.is_alive(self.root) {
            return false;
        }
        match self.overrides.as_deref_mut() {
            Some(ov) => {
                ov.tint_colors = tint_colors;
                if ov.icon_size.is_none()
                    && ov.icon_color.is_none()
                    && ov.tint_colors.is_none()
                    && ov.width_px.is_none()
                    && ov.height_px.is_none()
                    && ov.max_width_px.is_none()
                    && ov.padding_x_px.is_none()
                {
                    self.overrides = None;
                }
            }
            None => {
                self.overrides = Some(Box::new(ButtonOverrides {
                    tint_colors,
                    ..Default::default()
                }));
            }
        }
        if self.style == ButtonStyle::TintOnly {
            self.sync_tint_children(window, theme);
        }
        true
    }

    pub fn set_active(&mut self, window: &mut Window, active: bool, theme: &Theme) -> bool {
        if self.active == active || !window.is_alive(self.root) {
            return false;
        }
        self.active = active;
        if self.style == ButtonStyle::TintOnly {
            if self.tint_colors().is_none() && self.icon_color().is_none() {
                self.sync_tint_children(window, theme);
            }
        } else {
            self.sync_visuals(window, theme, false);
        }
        true
    }

    pub fn set_icon(&mut self, window: &mut Window, icon: IconName, theme: &Theme) -> bool {
        if !window.is_alive(self.root) {
            return false;
        }
        let Some(node) = self.leading_icon_node else {
            return false;
        };
        if self.leading_icon == Some(icon) {
            return false;
        }
        self.leading_icon = Some(icon);
        let icon_sz = self.resolved_icon_px();
        let color = match self.style {
            ButtonStyle::Surface => self
                .icon_color()
                .unwrap_or_else(|| resolve_visual(theme, self.tone, self.active).1),
            ButtonStyle::TintOnly => {
                resolve_tint_colors(
                    theme,
                    self.tone,
                    self.active,
                    self.tint_colors(),
                    self.icon_color(),
                )
                .rest
            }
        };
        Icon::new(icon)
            .size(icon_sz)
            .color(color)
            .update_node(window, node, color);
        true
    }

    pub fn set_icon_active_disabled(
        &mut self,
        window: &mut Window,
        icon: IconName,
        active: bool,
        disabled: bool,
        theme: &Theme,
    ) -> bool {
        if !window.is_alive(self.root) {
            return false;
        }
        let icon_changed = self.leading_icon_node.is_some() && self.leading_icon != Some(icon);
        let active_changed = self.active != active;
        let disabled_changed = self.disabled != disabled;
        if !icon_changed && !active_changed && !disabled_changed {
            return false;
        }
        if icon_changed {
            self.leading_icon = Some(icon);
        }
        self.active = active;
        self.disabled = disabled;
        if disabled_changed {
            self.sync_visuals_inner(window, theme, true, icon_changed || active_changed);
        } else if active_changed {
            if self.style == ButtonStyle::TintOnly {
                if self.tint_colors().is_none() && self.icon_color().is_none() {
                    self.sync_tint_children_inner(window, theme, true);
                } else if icon_changed && let Some(node) = self.leading_icon_node {
                    let color = resolve_tint_colors(
                        theme,
                        self.tone,
                        self.active,
                        self.tint_colors(),
                        self.icon_color(),
                    )
                    .rest;
                    Icon::new(icon)
                        .size(self.resolved_icon_px())
                        .color(color)
                        .update_node(window, node, color);
                }
            } else {
                self.sync_visuals(window, theme, false);
            }
        } else if icon_changed && let Some(node) = self.leading_icon_node {
            let color = match self.style {
                ButtonStyle::Surface => self
                    .icon_color()
                    .unwrap_or_else(|| resolve_visual(theme, self.tone, self.active).1),
                ButtonStyle::TintOnly => {
                    resolve_tint_colors(
                        theme,
                        self.tone,
                        self.active,
                        self.tint_colors(),
                        self.icon_color(),
                    )
                    .rest
                }
            };
            Icon::new(icon)
                .size(self.resolved_icon_px())
                .color(color)
                .update_node(window, node, color);
        }
        true
    }

    fn sync_tint_children(&self, window: &mut Window, theme: &Theme) -> Color {
        self.sync_tint_children_inner(window, theme, true)
    }

    fn sync_tint_children_inner(
        &self,
        window: &mut Window,
        theme: &Theme,
        update_content: bool,
    ) -> Color {
        let is_blocked = self.disabled || (self.loading && !self.allow_click_while_loading);
        let icon_sz = self.resolved_icon_px();
        let colors = resolve_tint_colors(
            theme,
            self.tone,
            self.active,
            self.tint_colors(),
            self.icon_color(),
        );
        let fg_state = if is_blocked {
            NodeStateStyle::default().with_state_source(self.root)
        } else {
            button_tint_state_style(theme, self.root, colors)
        };
        if let Some(lbl) = self.label_node {
            if update_content && let Some(mut c) = window.text_content(lbl).cloned() {
                c.style_override = Some(button_text_style(
                    theme,
                    self.size,
                    self.tone,
                    colors.rest,
                    self.tabular,
                ));
                c.version = c.version.wrapping_add(1);
                window.set_text_content_paint_only(lbl, c);
            }
            window.set_state_style(lbl, fg_state.clone());
        }
        for (node, icon) in [
            self.leading_icon_node.zip(self.leading_icon),
            self.trailing_icon_node.zip(self.trailing_icon),
        ]
        .into_iter()
        .flatten()
        {
            if update_content {
                Icon::new(icon)
                    .size(icon_sz)
                    .color(colors.rest)
                    .update_node(window, node, colors.rest);
            }
            window.set_state_style(node, fg_state.clone());
        }
        if update_content
            && self.loading
            && let Some(slot) = self.spinner_slot
        {
            mount_spinner_in_slot(window, theme, slot, icon_sz, colors.rest);
        }
        colors.rest
    }

    fn sync_visuals(&self, window: &mut Window, theme: &Theme, update_policy: bool) {
        self.sync_visuals_inner(window, theme, update_policy, true);
    }

    fn sync_visuals_inner(
        &self,
        window: &mut Window,
        theme: &Theme,
        update_policy: bool,
        update_content: bool,
    ) {
        let is_blocked = self.disabled || (self.loading && !self.allow_click_while_loading);
        self.blocked.set(is_blocked);
        let icon_sz = self.resolved_icon_px();
        let spinner_color = match self.style {
            ButtonStyle::Surface => {
                let (vis, fg) = resolve_visual(theme, self.tone, self.active);
                let (rest_bg, rest_b) = (vis.background, rest_border_of(&vis));
                apply_button_interactivity(
                    window,
                    theme,
                    self.root,
                    rest_bg,
                    rest_b,
                    vis,
                    is_blocked,
                    Cursor::Pointer,
                    update_policy,
                );
                if update_content {
                    if let Some(lbl) = self.label_node {
                        clear_state_style_if_set(window, lbl);
                        if let Some(mut c) = window.text_content(lbl).cloned() {
                            c.style_override = Some(button_text_style(
                                theme,
                                self.size,
                                self.tone,
                                fg,
                                self.tabular,
                            ));
                            c.version = c.version.wrapping_add(1);
                            window.set_text_content_paint_only(lbl, c);
                        }
                    }
                    let lead_color = self.icon_color().unwrap_or(fg);
                    if let (Some(node), Some(icon)) = (self.leading_icon_node, self.leading_icon) {
                        clear_state_style_if_set(window, node);
                        Icon::new(icon)
                            .size(icon_sz)
                            .color(lead_color)
                            .update_node(window, node, lead_color);
                    }
                    if let (Some(node), Some(icon)) = (self.trailing_icon_node, self.trailing_icon)
                    {
                        clear_state_style_if_set(window, node);
                        Icon::new(icon)
                            .size(icon_sz)
                            .color(fg)
                            .update_node(window, node, fg);
                    }
                    if self.icon_only { lead_color } else { fg }
                } else {
                    fg
                }
            }
            ButtonStyle::TintOnly => {
                apply_tint_only_root(window, theme, self.root, is_blocked, update_policy);
                return {
                    let _ = self.sync_tint_children_inner(window, theme, update_content);
                };
            }
        };
        if update_content
            && self.loading
            && let Some(slot) = self.spinner_slot
        {
            mount_spinner_in_slot(window, theme, slot, icon_sz, spinner_color);
        }
    }
}

widget_struct! {
    #[derive(Default)]
    pub struct Button {
        tone: ButtonTone = ButtonTone::Default,
        style: ButtonStyle = ButtonStyle::Surface,
        size: ControlSize = ControlSize::Sm,
        leading_icon: Option<IconName> = None,
        trailing_icon: Option<IconName> = None,
        icon_only: bool = false,
        inline_label_slot: bool = false,
        inline_label_text: Option<SmolStr> = None,
        icon_size: Option<LogicalPx> = None,
        icon_color: Option<Color> = None,
        tint_colors: Option<ButtonTintColors> = None,
        width_px: Option<f32> = None,
        height_px: Option<f32> = None,
        max_width_px: Option<f32> = None,
        padding_x_px: Option<f32> = None,
        stop_pointer_down_propagation: bool = false,
        active: bool = false,
        disabled: bool = false,
        loading: bool = false,
        allow_click_while_loading: bool = false,
        full_width: bool = false,
        tabular: bool = false,
        tooltip: Option<SmolStr> = None,
    }
    new(label: impl Into<SmolStr> => label: SmolStr = label.into())
    setters {
        const tone: ButtonTone;
        const style: ButtonStyle;
        const size: ControlSize;
        const_some leading_icon: IconName;
        const_some trailing_icon: IconName;
        const_some icon_size: LogicalPx;
        const_some icon_color: Color;
        const_some tint_colors: ButtonTintColors;
        const_some width_px: f32;
        const_some height_px: f32;
        const_some max_width_px: f32;
        const_some padding_x_px: f32;
        const stop_pointer_down_propagation: bool;
        const active: bool;
        const disabled: bool;
        const loading: bool;
        const allow_click_while_loading: bool;
        const full_width: bool;
        const tabular: bool;
        into_some tooltip: SmolStr;
    }
}

impl Button {
    mount_opt!(box ButtonHandle, FnMut());

    pub fn icon(icon: IconName, a11y_label: impl Into<SmolStr>) -> Self {
        let mut btn = Self::new(a11y_label);
        btn.tone = ButtonTone::Ghost;
        btn.leading_icon = Some(icon);
        btn.icon_only = true;
        btn
    }

    pub fn inline_label(mut self, label: Option<SmolStr>) -> Self {
        self.inline_label_slot = true;
        self.inline_label_text = label.filter(|s| !s.is_empty());
        self
    }

    pub fn square_layout(dim: LogicalPx) -> LayoutStyle {
        row_c(0.0).size(dim, dim).justify_center().flex_shrink(0.0)
    }

    fn resolved_icon_px(&self) -> LogicalPx {
        self.icon_size.unwrap_or_else(|| self.size.icon_size().px())
    }

    fn build_overrides(&self) -> Option<Box<ButtonOverrides>> {
        ButtonOverrides::from_parts(
            self.icon_size,
            self.icon_color,
            self.tint_colors,
            self.width_px,
            self.height_px,
            self.max_width_px,
            self.padding_x_px,
        )
    }

    pub fn mount_custom<T>(
        self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        build: impl FnOnce(&mut UiContext<'_>, ButtonSlotCtx) -> T,
    ) -> (ButtonHandle, T) {
        self.mount_custom_inner(ctx, parent, build, None)
    }

    pub fn mount_custom_with<T>(
        self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        build: impl FnOnce(&mut UiContext<'_>, ButtonSlotCtx) -> T,
        on_click: impl FnMut(&mut Window) + 'static,
    ) -> (ButtonHandle, T) {
        self.mount_custom_inner(ctx, parent, build, Some(Box::new(on_click)))
    }

    fn mount_custom_inner<T>(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        build: impl FnOnce(&mut UiContext<'_>, ButtonSlotCtx) -> T,
        on_click: Option<Box<dyn FnMut(&mut Window)>>,
    ) -> (ButtonHandle, T) {
        let overrides = self.build_overrides();
        let layout = button_root_layout(
            &ctx.theme,
            self.size,
            self.style,
            self.icon_only,
            self.full_width,
            overrides.as_deref(),
        );
        let is_blocked = self.disabled || (self.loading && !self.allow_click_while_loading);
        let blocked = Rc::new(Cell::new(is_blocked));
        let node = match self.style {
            ButtonStyle::Surface => {
                let (mut vis, _) = resolve_visual(&ctx.theme, self.tone, self.active);
                let (rest_bg, rest_b) = (vis.background, rest_border_of(&vis));
                if is_blocked {
                    vis = vis.with_opacity(0.50);
                }
                let node = ctx.mount_box(parent, layout, vis);
                ctx.configure_interactive(
                    node,
                    accesskit::Role::Button,
                    self.label.clone(),
                    None,
                    is_blocked,
                    Cursor::Pointer,
                );
                attach_button_motion(ctx, node, rest_bg, rest_b, is_blocked);
                node
            }
            ButtonStyle::TintOnly => {
                let mut vis = VisualStyle::default().with_radius(ctx.theme.radius.base);
                if is_blocked {
                    vis = vis.with_opacity(0.50);
                }
                let node = ctx.mount_box(parent, layout, vis);
                ctx.configure_interactive(
                    node,
                    accesskit::Role::Button,
                    self.label.clone(),
                    None,
                    is_blocked,
                    Cursor::Pointer,
                );
                if !is_blocked {
                    let m = ctx.theme.motion;
                    ctx.window.set_state_style(
                        node,
                        NodeStateStyle::default()
                            .with_focus_ring(ctx.theme.focus_ring())
                            .with_durations(m.hover_duration_s, m.press_duration_s),
                    );
                }
                node
            }
        };
        if self.stop_pointer_down_propagation {
            wire_stop_pointer_down(ctx, node);
        }
        if let Some(cb) = on_click {
            wire_gated_click_window(ctx, node, Rc::clone(&blocked), cb);
        }
        if let Some(tip) = &self.tooltip {
            ctx.window.set_tooltip(node, Some(tip.clone()));
        }
        let custom_out = build(ctx, ButtonSlotCtx { root: node });
        let handle = ButtonHandle {
            root: node,
            label_node: None,
            spinner_slot: None,
            leading_icon_node: None,
            trailing_icon_node: None,
            blocked,
            overrides,
            leading_icon: None,
            trailing_icon: None,
            inline_label: None,
            size: self.size,
            tone: self.tone,
            style: self.style,
            icon_only: self.icon_only,
            dynamic_inline_label: false,
            full_width: self.full_width,
            active: self.active,
            disabled: self.disabled,
            loading: self.loading,
            allow_click_while_loading: self.allow_click_while_loading,
            tabular: self.tabular,
        };
        (handle, custom_out)
    }

    fn mount_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_click: Option<Box<dyn FnMut()>>,
    ) -> ButtonHandle {
        let effective_icon_only = self.icon_only && self.inline_label_text.is_none();
        let overrides = self.build_overrides();
        let mut layout = button_root_layout(
            &ctx.theme,
            self.size,
            self.style,
            effective_icon_only,
            self.full_width,
            overrides.as_deref(),
        );
        if self.inline_label_slot && !self.full_width {
            layout = layout.flex_shrink(0.0);
        }
        let is_blocked = self.disabled || (self.loading && !self.allow_click_while_loading);
        let blocked = Rc::new(Cell::new(is_blocked));
        let icon_sz = self.resolved_icon_px();
        let (node, fg, tint_colors_opt) = match self.style {
            ButtonStyle::Surface => {
                let (mut vis, fg) = resolve_visual(&ctx.theme, self.tone, self.active);
                let (rest_bg, rest_b) = (vis.background, rest_border_of(&vis));
                if is_blocked {
                    vis = vis.with_opacity(0.50);
                }
                let node = ctx.mount_box(parent, layout, vis);
                ctx.configure_interactive(
                    node,
                    accesskit::Role::Button,
                    self.label.clone(),
                    None,
                    is_blocked,
                    Cursor::Pointer,
                );
                attach_button_motion(ctx, node, rest_bg, rest_b, is_blocked);
                (node, fg, None)
            }
            ButtonStyle::TintOnly => {
                let mut vis = VisualStyle::default().with_radius(ctx.theme.radius.base);
                if is_blocked {
                    vis = vis.with_opacity(0.50);
                }
                let node = ctx.mount_box(parent, layout, vis);
                ctx.configure_interactive(
                    node,
                    accesskit::Role::Button,
                    self.label.clone(),
                    None,
                    is_blocked,
                    Cursor::Pointer,
                );
                if !is_blocked {
                    let m = ctx.theme.motion;
                    ctx.window.set_state_style(
                        node,
                        NodeStateStyle::default()
                            .with_focus_ring(ctx.theme.focus_ring())
                            .with_durations(m.hover_duration_s, m.press_duration_s),
                    );
                }
                let colors = resolve_tint_colors(
                    &ctx.theme,
                    self.tone,
                    self.active,
                    self.tint_colors,
                    self.icon_color,
                );
                (node, colors.rest, Some(colors))
            }
        };
        if self.stop_pointer_down_propagation {
            wire_stop_pointer_down(ctx, node);
        }
        if let Some(cb) = on_click {
            wire_gated_click(ctx, node, Rc::clone(&blocked), cb);
        }
        let fg_state = tint_colors_opt.map(|c| {
            if is_blocked {
                NodeStateStyle::default().with_state_source(node)
            } else {
                button_tint_state_style(&ctx.theme, node, c)
            }
        });
        let lead_color = match self.style {
            ButtonStyle::Surface => self.icon_color.unwrap_or(fg),
            ButtonStyle::TintOnly => fg,
        };
        let spinner_color = if effective_icon_only { lead_color } else { fg };
        let leading_icon_node = self.leading_icon.map(|ic| {
            let ic_node = ctx.icon(node, ic, icon_sz.0, lead_color);
            ctx.set_pointer_transparent(ic_node);
            if self.loading {
                ctx.set_layout_style(
                    ic_node,
                    ls().size(icon_sz, icon_sz).flex_shrink(0.0).display_none(),
                );
            }
            if let Some(ref st) = fg_state {
                ctx.window.set_state_style(ic_node, st.clone());
            }
            (ic_node, ic)
        });
        let spinner_slot = self.loading.then(|| {
            let slot = ctx.mount_box_plain(node, ls().row().align_center().flex_shrink(0.0));
            ctx.set_pointer_transparent(slot);
            let sp_node = Spinner::new(icon_sz).color(spinner_color).mount(ctx, slot);
            ctx.set_pointer_transparent(sp_node);
            slot
        });
        let dynamic_inline_label = self.icon_only && self.inline_label_slot;
        let label_node = if self.icon_only {
            dynamic_inline_label.then(|| {
                let lbl = ctx.mount_text_styled(
                    node,
                    self.inline_label_text.clone().unwrap_or_default(),
                    button_text_style(&ctx.theme, self.size, self.tone, fg, self.tabular),
                    if effective_icon_only {
                        ls().display_none()
                    } else {
                        ls().flex_shrink(0.0)
                    },
                );
                ctx.set_pointer_transparent(lbl);
                ctx.set_a11y_hidden(lbl, true);
                if let Some(ref st) = fg_state {
                    ctx.window.set_state_style(lbl, st.clone());
                }
                lbl
            })
        } else {
            let lbl = ctx.text_plain(
                node,
                self.label.clone(),
                button_text_style(&ctx.theme, self.size, self.tone, fg, self.tabular),
            );
            ctx.set_pointer_transparent(lbl);
            if let Some(ref st) = fg_state {
                ctx.window.set_state_style(lbl, st.clone());
            }
            Some(lbl)
        };
        let trailing_icon_node = self.trailing_icon.map(|ic| {
            let ic_node = ctx.icon(node, ic, icon_sz.0, fg);
            ctx.set_pointer_transparent(ic_node);
            if let Some(ref st) = fg_state {
                ctx.window.set_state_style(ic_node, st.clone());
            }
            (ic_node, ic)
        });
        if let Some(tip) = &self.tooltip {
            ctx.window.set_tooltip(node, Some(tip.clone()));
        }
        ButtonHandle {
            root: node,
            label_node,
            spinner_slot,
            leading_icon_node: leading_icon_node.map(|(n, _)| n),
            trailing_icon_node: trailing_icon_node.map(|(n, _)| n),
            blocked,
            overrides,
            leading_icon: self.leading_icon,
            trailing_icon: self.trailing_icon,
            inline_label: if dynamic_inline_label {
                self.inline_label_text.clone()
            } else {
                None
            },
            size: self.size,
            tone: self.tone,
            style: self.style,
            icon_only: effective_icon_only,
            dynamic_inline_label,
            full_width: self.full_width,
            active: self.active,
            disabled: self.disabled,
            loading: self.loading,
            allow_click_while_loading: self.allow_click_while_loading,
            tabular: self.tabular,
        }
    }
}

widget_struct! {
    #[derive(Clone, Debug)]
    pub struct SegmentedOption {
        icon: Option<IconName> = None,
        tooltip: Option<SmolStr> = None,
    }
    new(id: impl Into<SmolStr> => id: SmolStr = id.into(), label: impl Into<SmolStr> => label: SmolStr = label.into())
    setters {
        into_some tooltip: SmolStr;
    }
}

impl SegmentedOption {
    pub fn icon(id: impl Into<SmolStr>, icon: IconName, a11y_label: impl Into<SmolStr>) -> Self {
        let mut opt = Self::new(id, a11y_label);
        opt.icon = Some(icon);
        opt
    }
}

#[derive(Clone, Copy, Debug)]
enum SegmentSlot {
    Label(NodeId),
    Icon {
        node: NodeId,
        icon: IconName,
        size: LogicalPx,
    },
    Custom,
}

const fn segment_toggled(selected: bool) -> accesskit::Toggled {
    if selected {
        accesskit::Toggled::True
    } else {
        accesskit::Toggled::False
    }
}

const CAPSULE_ANIM_DURATION_S: f64 = 0.16;

fn segment_button_visual(theme: &Theme, selected: bool) -> (VisualStyle, Color) {
    let fg = if selected {
        theme.palette.text_primary
    } else {
        theme.palette.text_muted
    };
    (bg_vis(Color::TRANSPARENT, theme.radius.base), fg)
}

fn segment_capsule_visual(theme: &Theme, disabled: bool) -> VisualStyle {
    let vis = bg_vis(theme.palette.control_hover, theme.radius.base);
    if disabled {
        vis.with_opacity(0.50)
    } else {
        vis
    }
}

fn segment_square_layout(inner_h: LogicalPx) -> LayoutStyle {
    row_c(0.0)
        .width(inner_h)
        .height_percent(1.0)
        .justify_center()
        .flex_shrink(0.0)
}

fn sync_capsule_to_button(window: &mut Window, capsule: NodeId, target_btn: NodeId, animate: bool) {
    if !window.is_alive(capsule) || !window.is_alive(target_btn) {
        return;
    }
    let Some(tg) = window.node_geometry(target_btn) else {
        return;
    };
    let rect = window.node_screen_rect(target_btn);
    let (tx, ty, tw, th) = (
        rect.origin.x.0,
        rect.origin.y.0,
        tg.world_rect.size.width.0,
        tg.world_rect.size.height.0,
    );
    if tw <= 0.0 || th <= 0.0 {
        return;
    }
    let snap = window.node_motion(capsule);
    if animate
        && !window.reduce_motion()
        && let Some([cx, cy, cw, ch]) = snap.rect_override()
    {
        let curve = TransitionCurve::Timed {
            duration_s: CAPSULE_ANIM_DURATION_S,
            easing: Easing::EaseOut,
            repeat: RepeatMode::Once,
        };
        for (prop, from, to) in [
            (PropertyKind::RectX, cx, tx),
            (PropertyKind::RectY, cy, ty),
            (PropertyKind::RectW, cw, tw),
            (PropertyKind::RectH, ch, th),
        ] {
            if (from - to).abs() > 0.05 {
                window.animate_scalar(Some(capsule), prop, from, to, curve, 0.0);
            } else {
                window.set_motion_scalar(capsule, prop, to);
            }
        }
    } else {
        window.cancel_node_animations(capsule);
        window.set_motion_scalar(capsule, PropertyKind::RectX, tx);
        window.set_motion_scalar(capsule, PropertyKind::RectY, ty);
        window.set_motion_scalar(capsule, PropertyKind::RectW, tw);
        window.set_motion_scalar(capsule, PropertyKind::RectH, th);
    }
}

fn segment_text_style(
    theme: &Theme,
    size: ControlSize,
    fg: Color,
    tabular: bool,
) -> crate::text::shaper::TextStyle {
    let ts = theme.text_style(size.text_role(), fg);
    if tabular { ts.tabular() } else { ts }
}

fn mount_segment_shell(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    layout: LayoutStyle,
    opt: &SegmentedOption,
    selected: bool,
    disabled: &Rc<Cell<bool>>,
    on_click: Option<Box<dyn FnMut()>>,
) -> (NodeId, Color) {
    let is_dis = disabled.get();
    let (mut vis, fg) = segment_button_visual(&ctx.theme, selected);
    let (rest_bg, rest_b) = (vis.background, rest_border_of(&vis));
    if is_dis {
        vis = vis.with_opacity(0.50);
    }
    let node = ctx.mount_box(parent, layout, vis);
    ctx.configure_interactive(
        node,
        accesskit::Role::RadioButton,
        opt.label.clone(),
        None,
        is_dis,
        Cursor::Pointer,
    );
    ctx.set_a11y_toggled(node, Some(segment_toggled(selected)));
    if let Some(tip) = &opt.tooltip {
        ctx.window.set_tooltip(node, Some(tip.clone()));
    }
    attach_button_motion(ctx, node, rest_bg, rest_b, is_dis);
    if let Some(cb) = on_click {
        wire_gated_click(ctx, node, Rc::clone(disabled), cb);
    }
    (node, fg)
}

fn apply_segment_button(
    window: &mut Window,
    theme: &Theme,
    btn: NodeId,
    slot: SegmentSlot,
    size: ControlSize,
    selected: bool,
    disabled: bool,
    tabular: bool,
) {
    if !window.is_alive(btn) {
        return;
    }
    let (vis, fg) = segment_button_visual(theme, selected);
    window.set_a11y_toggled(btn, Some(segment_toggled(selected)));
    apply_button_interactivity(
        window,
        theme,
        btn,
        Color::TRANSPARENT,
        None,
        vis,
        disabled,
        Cursor::Pointer,
        true,
    );
    match slot {
        SegmentSlot::Label(label) => {
            if let Some(mut c) = window.text_content(label).cloned() {
                c.style_override = Some(segment_text_style(theme, size, fg, tabular));
                c.version = c.version.wrapping_add(1);
                window.set_text_content_paint_only(label, c);
            }
        }
        SegmentSlot::Icon {
            node,
            icon,
            size: icon_sz,
        } => {
            if window.is_alive(node) {
                Icon::new(icon)
                    .size(icon_sz)
                    .color(fg)
                    .update_node(window, node, fg);
            }
        }
        SegmentSlot::Custom => {}
    }
}

#[derive(Clone, Debug)]
pub struct SegmentedControlHandle {
    root: NodeId,
    capsule: NodeId,
    buttons: Vec<NodeId>,
    slots: Vec<SegmentSlot>,
    size: ControlSize,
    tabular: bool,
    selected: Rc<Cell<usize>>,
    disabled: Rc<Cell<bool>>,
}

impl SegmentedControlHandle {
    pub const fn root(&self) -> NodeId {
        self.root
    }
    pub fn buttons(&self) -> &[NodeId] {
        &self.buttons
    }
    pub fn selected(&self) -> usize {
        self.selected.get()
    }
    pub fn disabled(&self) -> bool {
        self.disabled.get()
    }

    pub fn set_selected(&mut self, window: &mut Window, selected: usize, theme: &Theme) -> bool {
        if self.buttons.is_empty() || !window.is_alive(self.root) {
            return false;
        }
        let next = selected.min(self.buttons.len() - 1);
        let prev = self.selected.get();
        if prev == next {
            return false;
        }
        self.selected.set(next);
        let dis = self.disabled.get();
        apply_segment_button(
            window,
            theme,
            self.buttons[prev],
            self.slots[prev],
            self.size,
            false,
            dis,
            self.tabular,
        );
        apply_segment_button(
            window,
            theme,
            self.buttons[next],
            self.slots[next],
            self.size,
            true,
            dis,
            self.tabular,
        );
        sync_capsule_to_button(
            window,
            self.capsule,
            self.buttons[next],
            !theme.config.reduce_motion,
        );
        true
    }

    pub fn set_disabled(&mut self, window: &mut Window, disabled: bool, theme: &Theme) -> bool {
        if self.disabled.get() == disabled || !window.is_alive(self.root) {
            return false;
        }
        self.disabled.set(disabled);
        let _ = window.set_visual_style(self.capsule, segment_capsule_visual(theme, disabled));
        let cur = self.selected.get();
        for (idx, (&btn, &slot)) in self.buttons.iter().zip(&self.slots).enumerate() {
            apply_segment_button(
                window,
                theme,
                btn,
                slot,
                self.size,
                idx == cur,
                disabled,
                self.tabular,
            );
        }
        true
    }

    pub fn set_labels(&mut self, window: &mut Window, labels: &[SmolStr]) -> bool {
        if !window.is_alive(self.root) {
            return false;
        }
        let mut changed = false;
        for ((&btn, &slot), lbl) in self.buttons.iter().zip(&self.slots).zip(labels.iter()) {
            if !window.is_alive(btn) {
                continue;
            }
            if window.a11y_label(btn) != Some(lbl.as_str()) {
                window.set_a11y_label(btn, lbl.clone());
                changed = true;
            }
            if let SegmentSlot::Label(node) = slot
                && window.set_text(node, lbl.clone())
            {
                changed = true;
            }
        }
        changed
    }

    pub fn sync_theme(&self, window: &mut Window, theme: &Theme) {
        if !window.is_alive(self.root) {
            return;
        }
        let _ = window.set_visual_style(
            self.root,
            theme.control_surface_visual(ControlSurfaceRole::InputWell),
        );
        let dis = self.disabled.get();
        let _ = window.set_visual_style(self.capsule, segment_capsule_visual(theme, dis));
        let cur = self.selected.get();
        for (idx, (&btn, &slot)) in self.buttons.iter().zip(&self.slots).enumerate() {
            apply_segment_button(
                window,
                theme,
                btn,
                slot,
                self.size,
                idx == cur,
                dis,
                self.tabular,
            );
        }
    }
}

widget_struct! {
    pub struct SegmentedControl {
        size: ControlSize = ControlSize::Xs,
        disabled: bool = false,
        tabular: bool = false,
        a11y_label: Option<SmolStr> = None,
    }
    new(options: Vec<SegmentedOption> => options: Vec<SegmentedOption> = options, selected: usize => selected: usize = selected)
    setters {
        const size: ControlSize;
        const disabled: bool;
        const tabular: bool;
        into_some a11y_label: SmolStr;
    }
}

impl SegmentedControl {
    mount_opt!(rc SegmentedControlHandle, FnMut(usize));

    pub fn mount_custom<T>(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        mut mount_content: impl FnMut(&mut UiContext<'_>, NodeId, usize, bool) -> T,
    ) -> (SegmentedControlHandle, Vec<T>) {
        self.mount_custom_boxed(ctx, parent, &mut mount_content, None)
    }

    pub fn mount_custom_with<T>(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        mut mount_content: impl FnMut(&mut UiContext<'_>, NodeId, usize, bool) -> T,
        on_select: impl FnMut(usize) + 'static,
    ) -> (SegmentedControlHandle, Vec<T>) {
        self.mount_custom_boxed(
            ctx,
            parent,
            &mut mount_content,
            Some(Rc::new(RefCell::new(on_select))),
        )
    }

    fn mount_track(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
    ) -> (NodeId, NodeId, usize, LogicalPx) {
        let sp = ctx.theme.spacing;
        let track = ctx.mount_control_surface(
            parent,
            ControlSurfaceRole::InputWell,
            row_c(sp.xxs.0)
                .height(self.size.height())
                .flex_shrink(0.0)
                .padding(LogicalEdges::all(sp.xxs))
                .relative()
                .overflow_hidden(),
        );
        ctx.set_a11y(
            track,
            accesskit::Role::RadioGroup,
            self.a11y_label
                .clone()
                .unwrap_or_else(|| SmolStr::new_static("segmented control")),
            None,
        );
        let inner_h = px((self.size.height().0 - sp.xxs.0 * 2.0).max(1.0));
        let cap_lay = if self.options.is_empty() {
            ls().absolute().display_none()
        } else {
            ls().absolute()
                .inset_xy(sp.xxs, sp.xxs)
                .size(px(0.0), inner_h)
        };
        let capsule = ctx.mount_box(
            track,
            cap_lay,
            segment_capsule_visual(&ctx.theme, self.disabled),
        );
        ctx.set_pointer_transparent(capsule);
        ctx.set_a11y_hidden(capsule, true);
        let sel_idx = if self.options.is_empty() {
            0
        } else {
            self.selected.min(self.options.len() - 1)
        };
        (track, capsule, sel_idx, inner_h)
    }

    #[allow(clippy::too_many_arguments)]
    fn finalize_handle(
        &self,
        ctx: &mut UiContext<'_>,
        track: NodeId,
        capsule: NodeId,
        buttons: Vec<NodeId>,
        slots: Vec<SegmentSlot>,
        sel_idx: usize,
        disabled: Rc<Cell<bool>>,
        shared: Option<Rc<RefCell<dyn FnMut(usize)>>>,
    ) -> SegmentedControlHandle {
        let selected = Rc::new(Cell::new(sel_idx));
        for (idx, &btn) in buttons.iter().enumerate() {
            let sel_obs = Rc::clone(&selected);
            ctx.window.on_layout_change(btn, move |_, win| {
                if sel_obs.get() == idx {
                    sync_capsule_to_button(win, capsule, btn, false);
                }
            });
        }
        if !buttons.is_empty() {
            for anc in ancestor_scroll_nodes(ctx.window, track) {
                let sel_sc = Rc::clone(&selected);
                let btns = buttons.clone();
                ctx.window
                    .on_scroll_change_owned(anc, track, move |_, win| {
                        let btn = btns[sel_sc.get()];
                        if !win.is_alive(track) || !win.is_alive(btn) {
                            return;
                        }
                        sync_capsule_to_button(win, capsule, btn, false);
                    });
            }
        }
        if let Some(cb) = shared {
            let dis = Rc::clone(&disabled);
            let gated: Rc<RefCell<dyn FnMut(usize)>> = Rc::new(RefCell::new(move |idx| {
                if !dis.get() {
                    (cb.borrow_mut())(idx);
                }
            }));
            wire_roving_keys(ctx, track, self.options.len(), Rc::clone(&selected), gated);
        }
        SegmentedControlHandle {
            root: track,
            capsule,
            buttons,
            slots,
            size: self.size,
            tabular: self.tabular,
            selected,
            disabled,
        }
    }

    fn mount_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        shared: Option<Rc<RefCell<dyn FnMut(usize)>>>,
    ) -> SegmentedControlHandle {
        let (track, capsule, sel_idx, inner_h) = self.mount_track(ctx, parent);
        let icon_sz = self.size.icon_size().px();
        let disabled = Rc::new(Cell::new(self.disabled));
        let mut buttons = Vec::with_capacity(self.options.len());
        let mut slots = Vec::with_capacity(self.options.len());
        for (idx, opt) in self.options.iter().enumerate() {
            let is_sel = idx == sel_idx;
            let cb = shared.as_ref().map(|cb| {
                let cb = Rc::clone(cb);
                Box::new(move || (cb.borrow_mut())(idx)) as Box<dyn FnMut()>
            });
            if let Some(icon) = opt.icon {
                let layout = segment_square_layout(inner_h);
                let (btn, fg) = mount_segment_shell(ctx, track, layout, opt, is_sel, &disabled, cb);
                let icon_node = ctx.icon(btn, icon, icon_sz.0, fg);
                ctx.set_pointer_transparent(icon_node);
                ctx.set_a11y_hidden(icon_node, true);
                buttons.push(btn);
                slots.push(SegmentSlot::Icon {
                    node: icon_node,
                    icon,
                    size: icon_sz,
                });
            } else {
                let layout = row_c(ctx.theme.spacing.xs.0)
                    .height_percent(1.0)
                    .padding(LogicalEdges::xy(self.size.pad_x(), px(0.0)))
                    .justify_center()
                    .flex_shrink(0.0);
                let (btn, fg) = mount_segment_shell(ctx, track, layout, opt, is_sel, &disabled, cb);
                let lbl = ctx.text_plain(
                    btn,
                    opt.label.clone(),
                    segment_text_style(&ctx.theme, self.size, fg, self.tabular),
                );
                ctx.set_pointer_transparent(lbl);
                buttons.push(btn);
                slots.push(SegmentSlot::Label(lbl));
            }
        }
        self.finalize_handle(
            ctx, track, capsule, buttons, slots, sel_idx, disabled, shared,
        )
    }

    fn mount_custom_boxed<T>(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        mount_content: &mut dyn FnMut(&mut UiContext<'_>, NodeId, usize, bool) -> T,
        shared: Option<Rc<RefCell<dyn FnMut(usize)>>>,
    ) -> (SegmentedControlHandle, Vec<T>) {
        let mut items = Vec::with_capacity(self.options.len());
        let handle = self.mount_custom_shell(
            ctx,
            parent,
            &mut |c, btn, idx, is_sel| items.push(mount_content(c, btn, idx, is_sel)),
            shared,
        );
        (handle, items)
    }

    fn mount_custom_shell(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        mount_content: &mut dyn FnMut(&mut UiContext<'_>, NodeId, usize, bool),
        shared: Option<Rc<RefCell<dyn FnMut(usize)>>>,
    ) -> SegmentedControlHandle {
        let (track, capsule, sel_idx, inner_h) = self.mount_track(ctx, parent);
        let disabled = Rc::new(Cell::new(self.disabled));
        let mut buttons = Vec::with_capacity(self.options.len());
        let mut slots = Vec::with_capacity(self.options.len());
        for (idx, opt) in self.options.iter().enumerate() {
            let is_sel = idx == sel_idx;
            let cb = shared.as_ref().map(|cb| {
                let cb = Rc::clone(cb);
                Box::new(move || (cb.borrow_mut())(idx)) as Box<dyn FnMut()>
            });
            let layout = segment_square_layout(inner_h);
            let (btn, _) = mount_segment_shell(ctx, track, layout, opt, is_sel, &disabled, cb);
            mount_content(ctx, btn, idx, is_sel);
            buttons.push(btn);
            slots.push(SegmentSlot::Custom);
        }
        self.finalize_handle(
            ctx, track, capsule, buttons, slots, sel_idx, disabled, shared,
        )
    }
}

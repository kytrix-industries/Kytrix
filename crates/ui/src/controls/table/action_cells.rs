use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use smol_str::SmolStr;

use crate::{
    animation::PropertyKind,
    app::Window,
    color::Color,
    context::UiContext,
    controls::{
        icon::{Icon, IconName},
        range_bar::{RangeBar, RangeBarHandle},
        sparkline::{Sparkline, SparklineData, SparklineHandle, SparklineStyle},
    },
    event::PointerButton,
    interaction::{EventPhase, Propagation, RoutedEvent},
    internal::layout_helpers::{bg_vis, ls},
    math::{LogicalPx, px},
    style::{Cursor, LayoutStyle, NodeStateStyle, StateStyleTarget, VisualStyle},
    theme::{IconSize, Theme},
    tree::{FocusPolicy, NodeId},
};

fn checkbox_box_visual(theme: &Theme, checked: bool, disabled: bool) -> VisualStyle {
    let p = theme.palette;
    let bg = if checked { p.accent } else { p.input_well };
    let mut vis = bg_vis(bg, theme.radius.base);
    if disabled {
        vis = vis.with_opacity(0.45);
    }
    vis
}

#[derive(Clone, Debug)]
pub struct CheckboxCell {
    checked: bool,
    disabled: bool,
    a11y_label: SmolStr,
    layout: LayoutStyle,
}

impl CheckboxCell {
    pub fn new(checked: bool, a11y_label: impl Into<SmolStr>) -> Self {
        Self {
            checked,
            disabled: false,
            a11y_label: a11y_label.into(),
            layout: ls()
                .row()
                .align_center()
                .justify_center()
                .size(px(24.0), px(24.0))
                .flex_shrink(0.0),
        }
    }

    pub const fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn layout(mut self, layout: LayoutStyle) -> Self {
        self.layout = layout;
        self
    }

    pub fn mount_with(
        self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_toggle: impl FnMut(bool) + 'static,
    ) -> CheckboxCellHandle {
        let p = ctx.theme.palette;
        let box_px = ctx.theme.control_geom.check_size_xs;
        let root = ctx.mount_box_plain(parent, self.layout);
        ctx.set_a11y(
            root,
            accesskit::Role::CheckBox,
            self.a11y_label,
            Some(SmolStr::new_static(if self.checked {
                "checked"
            } else {
                "unchecked"
            })),
        );
        ctx.set_focusable(root, FocusPolicy::None);
        ctx.set_cursor(
            root,
            if self.disabled {
                Cursor::NotAllowed
            } else {
                Cursor::Pointer
            },
        );

        let check_box = ctx.mount_box(
            root,
            ls().row()
                .align_center()
                .justify_center()
                .size(box_px, box_px)
                .flex_shrink(0.0),
            checkbox_box_visual(&ctx.theme, self.checked, self.disabled),
        );
        ctx.set_pointer_transparent(check_box);
        ctx.set_a11y_hidden(check_box, true);

        let check_icon = Icon::new(IconName::Check)
            .icon_size(IconSize::Xs)
            .color(p.on_accent)
            .mount(ctx, check_box);
        ctx.set_pointer_transparent(check_icon);
        ctx.set_a11y_hidden(check_icon, true);
        ctx.window.set_motion_scalar(
            check_icon,
            PropertyKind::Opacity,
            if self.checked { 1.0 } else { 0.0 },
        );

        let checked_cell = Rc::new(Cell::new(self.checked));
        let disabled_cell = Rc::new(Cell::new(self.disabled));
        let cb: Rc<RefCell<dyn FnMut(bool)>> = Rc::new(RefCell::new(on_toggle));
        let ch_ref = Rc::clone(&checked_cell);
        let dis_ref = Rc::clone(&disabled_cell);
        ctx.window
            .on_event(root, EventPhase::Target, move |ev, _| match ev.event {
                RoutedEvent::PointerDown {
                    button: PointerButton::Primary,
                    ..
                } => Propagation::Stop,
                RoutedEvent::Click {
                    button: PointerButton::Primary,
                    ..
                } => {
                    if !dis_ref.get() {
                        let next = !ch_ref.get();
                        (cb.borrow_mut())(next);
                    }
                    Propagation::Stop
                }
                _ => Propagation::Continue,
            });

        CheckboxCellHandle {
            root,
            check_box,
            check_icon,
            checked: checked_cell,
            disabled: disabled_cell,
        }
    }
}

#[derive(Clone, Debug)]
pub struct CheckboxCellHandle {
    root: NodeId,
    check_box: NodeId,
    check_icon: NodeId,
    checked: Rc<Cell<bool>>,
    disabled: Rc<Cell<bool>>,
}

impl CheckboxCellHandle {
    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub fn checked(&self) -> bool {
        self.checked.get()
    }

    pub fn disabled(&self) -> bool {
        self.disabled.get()
    }

    pub fn set_checked(&mut self, window: &mut Window, checked: bool, theme: &Theme) -> bool {
        if self.checked.get() == checked || !window.is_alive(self.root) {
            return false;
        }
        self.checked.set(checked);
        let dis = self.disabled.get();
        let _ = window.set_visual_style(self.check_box, checkbox_box_visual(theme, checked, dis));
        window.set_motion_scalar(
            self.check_icon,
            PropertyKind::Opacity,
            if checked { 1.0 } else { 0.0 },
        );
        window.set_a11y_value(
            self.root,
            Some(SmolStr::new_static(if checked {
                "checked"
            } else {
                "unchecked"
            })),
        );
        true
    }

    pub fn set_disabled(&mut self, window: &mut Window, disabled: bool, theme: &Theme) -> bool {
        if self.disabled.get() == disabled || !window.is_alive(self.root) {
            return false;
        }
        self.disabled.set(disabled);
        let _ = window.set_visual_style(
            self.check_box,
            checkbox_box_visual(theme, self.checked.get(), disabled),
        );
        window.set_focus_policy(self.root, FocusPolicy::None);
        true
    }

    pub fn sync_theme(&self, window: &mut Window, theme: &Theme) {
        if !window.is_alive(self.root) {
            return;
        }
        let _ = window.set_visual_style(
            self.check_box,
            checkbox_box_visual(theme, self.checked.get(), self.disabled.get()),
        );
        Icon::new(IconName::Check)
            .icon_size(IconSize::Xs)
            .color(theme.palette.on_accent)
            .update_node(window, self.check_icon, theme.palette.on_accent);
    }
}

fn action_icon_state_style(
    theme: &Theme,
    root: NodeId,
    rest: Color,
    hover: Color,
) -> NodeStateStyle {
    let m = theme.motion;
    NodeStateStyle::default()
        .with_state_source(root)
        .with_rest(StateStyleTarget::default().with_fill(rest))
        .with_hover(StateStyleTarget::default().with_fill(hover))
        .with_pressed(StateStyleTarget::default().with_fill(hover.with_opacity(0.75)))
        .with_durations(m.hover_duration_s, m.press_duration_s)
}

#[derive(Clone, Debug)]
pub struct IconActionCell {
    icon: IconName,
    icon_size: IconSize,
    a11y_label: SmolStr,
    tooltip: Option<SmolStr>,
    active: bool,
    size_px: LogicalPx,
}

impl IconActionCell {
    pub fn new(icon: IconName, a11y_label: impl Into<SmolStr>) -> Self {
        Self {
            icon,
            icon_size: IconSize::Xs,
            a11y_label: a11y_label.into(),
            tooltip: None,
            active: false,
            size_px: px(22.0),
        }
    }

    pub const fn icon_size(mut self, size: IconSize) -> Self {
        self.icon_size = size;
        self
    }

    pub fn tooltip(mut self, tip: impl Into<SmolStr>) -> Self {
        self.tooltip = Some(tip.into());
        self
    }

    pub const fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    pub const fn size(mut self, size: LogicalPx) -> Self {
        self.size_px = size;
        self
    }

    pub fn mount_with(
        self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_click: impl FnMut() + 'static,
    ) -> IconActionCellHandle {
        let p = ctx.theme.palette;
        let root = ctx.mount_box_plain(
            parent,
            ls().row()
                .align_center()
                .justify_center()
                .size(self.size_px, self.size_px)
                .flex_shrink(0.0),
        );
        ctx.set_a11y(root, accesskit::Role::Button, self.a11y_label, None);
        ctx.set_focusable(root, FocusPolicy::None);
        ctx.set_cursor(root, Cursor::Pointer);
        if let Some(tip) = self.tooltip {
            ctx.set_tooltip(root, tip);
        }

        let (rest_c, hover_c) = if self.active {
            (p.accent, p.accent_hover)
        } else {
            (p.text_muted, p.text_primary)
        };
        let icon_node = Icon::new(self.icon)
            .icon_size(self.icon_size)
            .color(rest_c)
            .mount(ctx, root);
        ctx.set_pointer_transparent(icon_node);
        ctx.set_a11y_hidden(icon_node, true);
        ctx.window.set_state_style(
            icon_node,
            action_icon_state_style(&ctx.theme, root, rest_c, hover_c),
        );

        let cb: Rc<RefCell<dyn FnMut()>> = Rc::new(RefCell::new(on_click));
        ctx.window
            .on_event(root, EventPhase::Target, move |ev, _| match ev.event {
                RoutedEvent::PointerDown {
                    button: PointerButton::Primary,
                    ..
                } => Propagation::Stop,
                RoutedEvent::Click {
                    button: PointerButton::Primary,
                    ..
                } => {
                    (cb.borrow_mut())();
                    Propagation::Stop
                }
                _ => Propagation::Continue,
            });

        IconActionCellHandle {
            root,
            icon_node,
            icon: self.icon,
            icon_size: self.icon_size,
            active: self.active,
            custom_color: None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct IconActionCellHandle {
    root: NodeId,
    icon_node: NodeId,
    icon: IconName,
    icon_size: IconSize,
    active: bool,
    custom_color: Option<Color>,
}

impl IconActionCellHandle {
    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn active(&self) -> bool {
        self.active
    }

    pub fn set_icon(&mut self, window: &mut Window, icon: IconName, theme: &Theme) -> bool {
        if self.icon == icon || !window.is_alive(self.icon_node) {
            return false;
        }
        self.icon = icon;
        self.apply_colors(window, theme);
        true
    }

    pub fn set_active(&mut self, window: &mut Window, active: bool, theme: &Theme) -> bool {
        if self.active == active || !window.is_alive(self.icon_node) {
            return false;
        }
        self.active = active;
        self.apply_colors(window, theme);
        true
    }

    pub fn set_color(&mut self, window: &mut Window, color: Option<Color>, theme: &Theme) -> bool {
        if self.custom_color == color || !window.is_alive(self.icon_node) {
            return false;
        }
        self.custom_color = color;
        self.apply_colors(window, theme);
        true
    }

    pub fn set_tooltip(&self, window: &mut Window, tip: Option<SmolStr>) {
        if window.is_alive(self.root) {
            window.set_tooltip(self.root, tip);
        }
    }

    pub fn sync_theme(&self, window: &mut Window, theme: &Theme) {
        if window.is_alive(self.icon_node) {
            self.apply_colors(window, theme);
        }
    }

    fn apply_colors(&self, window: &mut Window, theme: &Theme) {
        let p = theme.palette;
        let (rest_c, hover_c) = if let Some(c) = self.custom_color {
            (c, c)
        } else if self.active {
            (p.accent, p.accent_hover)
        } else {
            (p.text_muted, p.text_primary)
        };
        Icon::new(self.icon)
            .icon_size(self.icon_size)
            .color(rest_c)
            .update_node(window, self.icon_node, rest_c);
        window.set_state_style(
            self.icon_node,
            action_icon_state_style(theme, self.root, rest_c, hover_c),
        );
    }
}

#[derive(Clone, Debug)]
pub struct SparklineCell {
    width: LogicalPx,
    height: LogicalPx,
    style: SparklineStyle,
    layout: LayoutStyle,
}

impl SparklineCell {
    pub fn new(width: LogicalPx, height: LogicalPx, stroke_color: Color) -> Self {
        Self {
            width,
            height,
            style: SparklineStyle::line(stroke_color),
            layout: ls().row().align_center().justify_end().flex_shrink(0.0),
        }
    }

    pub const fn style(mut self, style: SparklineStyle) -> Self {
        self.style = style;
        self
    }

    pub fn layout(mut self, layout: LayoutStyle) -> Self {
        self.layout = layout;
        self
    }

    pub fn mount(
        self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        data: SparklineData<'_>,
    ) -> SparklineCellHandle {
        let host = ctx.mount_box_plain(parent, self.layout);
        ctx.set_pointer_transparent(host);
        ctx.set_focusable(host, FocusPolicy::None);
        let sparkline = Sparkline::new(self.width, self.height, self.style.stroke_color)
            .style(self.style)
            .mount(ctx, host, data);
        SparklineCellHandle { host, sparkline }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct SparklineCellHandle {
    host: NodeId,
    sparkline: SparklineHandle,
}

impl SparklineCellHandle {
    pub const fn root(&self) -> NodeId {
        self.host
    }

    pub const fn canvas_node(&self) -> NodeId {
        self.sparkline.node()
    }

    pub fn update(&mut self, window: &mut Window, data: SparklineData<'_>, style: SparklineStyle) {
        self.sparkline.update(window, data, style);
    }

    pub fn set_size(
        &mut self,
        window: &mut Window,
        width: LogicalPx,
        height: LogicalPx,
        data: SparklineData<'_>,
        style: SparklineStyle,
    ) -> bool {
        self.sparkline.set_size(window, width, height, data, style)
    }

    pub fn clear(&mut self, window: &mut Window) {
        self.sparkline.clear(window);
    }
}

#[derive(Clone, Debug)]
pub struct RangeBarCell {
    width: LogicalPx,
    height: LogicalPx,
    fill_color: Color,
    marker: bool,
    layout: LayoutStyle,
}

impl RangeBarCell {
    pub fn new(width: LogicalPx, height: LogicalPx, fill_color: Color) -> Self {
        Self {
            width,
            height,
            fill_color,
            marker: true,
            layout: ls().row().align_center().justify_center().flex_shrink(0.0),
        }
    }

    pub const fn marker(mut self, marker: bool) -> Self {
        self.marker = marker;
        self
    }

    pub fn layout(mut self, layout: LayoutStyle) -> Self {
        self.layout = layout;
        self
    }

    pub fn mount(
        self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        initial_value: f32,
    ) -> RangeBarCellHandle {
        let host = ctx.mount_box_plain(parent, self.layout);
        ctx.set_pointer_transparent(host);
        ctx.set_focusable(host, FocusPolicy::None);
        let bar = RangeBar::new(initial_value)
            .width(self.width)
            .height(self.height)
            .fill_color(self.fill_color)
            .show_marker(self.marker)
            .mount(ctx, host);
        RangeBarCellHandle { host, bar }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct RangeBarCellHandle {
    host: NodeId,
    bar: RangeBarHandle,
}

impl RangeBarCellHandle {
    pub const fn root(&self) -> NodeId {
        self.host
    }

    pub const fn canvas_node(&self) -> NodeId {
        self.bar.node()
    }

    pub fn set_value(
        &mut self,
        window: &mut Window,
        value: f32,
        fill_color: Color,
        marker_color: Color,
    ) -> bool {
        self.bar.set_value(window, value, fill_color, marker_color)
    }

    pub fn set_span(
        &mut self,
        window: &mut Window,
        start: f32,
        end: f32,
        marker: Option<f32>,
        fill_color: Color,
        marker_color: Color,
    ) -> bool {
        self.bar
            .set_span(window, start, end, marker, fill_color, marker_color)
    }

    pub fn set_size(&mut self, window: &mut Window, width: LogicalPx, height: LogicalPx) -> bool {
        self.bar.set_size(window, width, height)
    }

    pub fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        self.bar.sync_theme(window, theme);
    }
}

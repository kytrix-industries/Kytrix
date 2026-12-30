use std::{cell::Cell, rc::Rc};

use smol_str::SmolStr;

use crate::{
    app::Window,
    color::Color,
    context::UiContext,
    internal::{
        interactive::{apply_disabled_interactive_attrs, wire_gated_activate},
        layout_helpers::{bg_vis, row_c},
    },
    math::{LogicalPx, px},
    style::{Cursor, NodeStateStyle, VisualStyle},
    theme::Theme,
    tree::NodeId,
};

const DISABLED_OPACITY: f32 = 0.45;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ColorSwatchShape {
    #[default]
    Square,
    Dot,
}

fn swatch_radius(theme: &Theme, shape: ColorSwatchShape) -> LogicalPx {
    match shape {
        ColorSwatchShape::Square => theme.radius.base,
        ColorSwatchShape::Dot => theme.radius.pill,
    }
}

fn swatch_visual(
    theme: &Theme,
    color: Color,
    shape: ColorSwatchShape,
    selected: bool,
    disabled: bool,
) -> VisualStyle {
    let mut vis = bg_vis(color, swatch_radius(theme, shape));
    if selected {
        vis = vis.with_border(px(2.0), theme.palette.text_primary);
    }
    if disabled {
        vis = vis.with_opacity(DISABLED_OPACITY);
    }
    vis
}

#[derive(Clone, Debug)]
pub struct ColorSwatchHandle {
    root: NodeId,
    color: Color,
    shape: ColorSwatchShape,
    selected: bool,
    interactive: bool,
    disabled: Rc<Cell<bool>>,
}

impl ColorSwatchHandle {
    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn color(&self) -> Color {
        self.color
    }

    pub const fn selected(&self) -> bool {
        self.selected
    }

    pub fn set_color(&mut self, window: &mut Window, color: Color, theme: &Theme) -> bool {
        if self.color == color || !window.is_alive(self.root) {
            return false;
        }
        self.color = color;
        self.sync_theme(window, theme);
        true
    }

    pub fn set_selected(&mut self, window: &mut Window, selected: bool, theme: &Theme) -> bool {
        if self.selected == selected || !window.is_alive(self.root) {
            return false;
        }
        self.selected = selected;
        self.sync_theme(window, theme);
        true
    }

    pub fn set_disabled(&mut self, window: &mut Window, disabled: bool, theme: &Theme) -> bool {
        if !self.interactive || self.disabled.get() == disabled || !window.is_alive(self.root) {
            return false;
        }
        self.disabled.set(disabled);
        apply_disabled_interactive_attrs(window, self.root, disabled, Cursor::Pointer);
        self.sync_theme(window, theme);
        true
    }

    pub fn sync_theme(&self, window: &mut Window, theme: &Theme) {
        if !window.is_alive(self.root) {
            return;
        }
        let dis = self.disabled.get();
        let _ = window.set_visual_style(
            self.root,
            swatch_visual(theme, self.color, self.shape, self.selected, dis),
        );
        if self.interactive {
            window.set_a11y_selected(self.root, Some(self.selected));
            window.set_state_style(
                self.root,
                if dis {
                    NodeStateStyle::default()
                } else {
                    NodeStateStyle::default().with_focus_ring(theme.focus_ring())
                },
            );
        }
    }
}

widget_struct! {
    #[derive(Clone, Debug)]
    pub struct ColorSwatch {
        size: LogicalPx = px(16.0),
        shape: ColorSwatchShape = ColorSwatchShape::Square,
        selected: bool = false,
        disabled: bool = false,
        a11y_label: SmolStr = SmolStr::new_static("color swatch"),
        tooltip: Option<SmolStr> = None,
    }
    const new(color: Color => color: Color = color)
    setters {
        const size: LogicalPx;
        const shape: ColorSwatchShape;
        const selected: bool;
        const disabled: bool;
        into a11y_label: SmolStr;
        into_some tooltip: SmolStr;
    }
}

impl ColorSwatch {
    mount_opt!(box ColorSwatchHandle, FnMut());

    fn mount_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_select: Option<Box<dyn FnMut()>>,
    ) -> ColorSwatchHandle {
        let interactive = on_select.is_some();
        let vis = swatch_visual(
            &ctx.theme,
            self.color,
            self.shape,
            self.selected,
            self.disabled,
        );
        let root = ctx.mount_box(
            parent,
            row_c(0.0)
                .size(self.size, self.size)
                .justify_center()
                .flex_shrink(0.0),
            vis,
        );
        let disabled = Rc::new(Cell::new(self.disabled));
        if interactive {
            ctx.configure_interactive(
                root,
                accesskit::Role::RadioButton,
                self.a11y_label.clone(),
                None,
                self.disabled,
                Cursor::Pointer,
            );
            ctx.set_a11y_selected(root, Some(self.selected));
            if !self.disabled {
                ctx.set_focus_ring_only(root);
            }
            if let Some(cb) = on_select {
                wire_gated_activate(ctx, root, Rc::clone(&disabled), cb);
            }
        } else {
            ctx.set_pointer_transparent(root);
            ctx.set_a11y_hidden(root, true);
        }
        if let Some(tip) = &self.tooltip {
            ctx.set_tooltip(root, tip.clone());
        }
        ColorSwatchHandle {
            root,
            color: self.color,
            shape: self.shape,
            selected: self.selected,
            interactive,
            disabled,
        }
    }
}

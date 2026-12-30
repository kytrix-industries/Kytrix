use std::{cell::Cell, rc::Rc};

use smol_str::SmolStr;

use crate::{
    app::Window,
    color::Color,
    context::UiContext,
    controls::text::{RetainedText, RetainedTextHandle, RetainedTextMode, RetainedTextUpdate},
    internal::{
        interactive::{
            apply_disabled_interactive_attrs, build_surface_card_state_style, wire_gated_activate,
        },
        layout_helpers::{bg_vis, col_g, col_w, ls},
    },
    math::{LogicalEdges, LogicalPx},
    style::{Cursor, LayoutStyle, NodeStateStyle, VisualStyle},
    theme::{SurfaceRole, TextRole, Theme},
    tree::NodeId,
};

const DISABLED_OPACITY: f32 = 0.45;

widget_struct! {
    #[derive(Clone, Debug, Default)]
    pub struct SectionCard {
        title: Option<SmolStr> = None,
        description: Option<SmolStr> = None,
        padding: Option<LogicalEdges> = None,
        gap: Option<LogicalPx> = None,
    }
    new()
    setters {
        into_some title: SmolStr;
        into_some description: SmolStr;
        const_some padding: LogicalEdges;
        const_some gap: LogicalPx;
    }
}

impl SectionCard {
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        let (p, sp) = (ctx.theme.palette, ctx.theme.spacing);
        let pad = self.padding.unwrap_or_else(|| LogicalEdges::all(sp.md));
        let gap = self.gap.unwrap_or(sp.sm);
        let card = ctx.mount_surface(parent, SurfaceRole::SectionCard, col_w(gap.0).padding(pad));
        if self.title.is_some() || self.description.is_some() {
            let hdr = ctx.mount_box_plain(card, col_g(sp.xxs.0).width_percent(1.0));
            if let Some(t) = &self.title {
                ctx.text(hdr, t.clone(), TextRole::SectionTitle, p.text_primary);
            }
            if let Some(d) = &self.description {
                ctx.text(hdr, d.clone(), TextRole::Meta, p.text_muted);
            }
        }
        card
    }
}

fn action_card_visual(theme: &Theme, selected: bool, disabled: bool) -> VisualStyle {
    let mut vis = if selected {
        bg_vis(theme.palette.accent_soft, theme.radius.base)
    } else {
        theme.surface_visual(SurfaceRole::SectionCard)
    };
    if disabled {
        vis = vis.with_opacity(DISABLED_OPACITY);
    }
    vis
}

#[derive(Clone, Debug)]
pub struct ActionCardHandle {
    root: NodeId,
    selected: bool,
    disabled: Rc<Cell<bool>>,
}

impl ActionCardHandle {
    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn selected(&self) -> bool {
        self.selected
    }

    pub fn disabled(&self) -> bool {
        self.disabled.get()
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
        if self.disabled.get() == disabled || !window.is_alive(self.root) {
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
        window.set_a11y_selected(self.root, Some(self.selected));
        let _ = window.set_visual_style(self.root, action_card_visual(theme, self.selected, dis));
        window.set_state_style(
            self.root,
            if dis {
                NodeStateStyle::default()
            } else {
                build_surface_card_state_style(theme, self.selected)
            },
        );
    }
}

widget_struct! {
    #[derive(Clone, Debug)]
    pub struct ActionCard {
        padding: Option<LogicalEdges> = None,
        gap: Option<LogicalPx> = None,
        layout: Option<LayoutStyle> = None,
        selected: bool = false,
        disabled: bool = false,
        a11y_role: accesskit::Role = accesskit::Role::Button,
        tooltip: Option<SmolStr> = None,
    }
    new(a11y_label: impl Into<SmolStr> => a11y_label: SmolStr = a11y_label.into())
    setters {
        const_some padding: LogicalEdges;
        const_some gap: LogicalPx;
        const selected: bool;
        const disabled: bool;
        const a11y_role: accesskit::Role;
        into_some tooltip: SmolStr;
    }
}

impl ActionCard {
    mount_opt!(box ActionCardHandle, FnMut());

    pub fn layout(mut self, layout: LayoutStyle) -> Self {
        self.layout = Some(layout);
        self
    }

    fn mount_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_click: Option<Box<dyn FnMut()>>,
    ) -> ActionCardHandle {
        let sp = ctx.theme.spacing;
        let lay = self.layout.clone().unwrap_or_else(|| {
            let pad = self.padding.unwrap_or_else(|| LogicalEdges::all(sp.md));
            let gap = self.gap.unwrap_or(sp.sm);
            col_w(gap.0).padding(pad)
        });
        let vis = action_card_visual(&ctx.theme, self.selected, self.disabled);
        let root = ctx.mount_box(parent, lay, vis);
        ctx.configure_interactive(
            root,
            self.a11y_role,
            self.a11y_label.clone(),
            None,
            self.disabled,
            Cursor::Pointer,
        );
        ctx.set_a11y_selected(root, Some(self.selected));
        if !self.disabled {
            ctx.window.set_state_style(
                root,
                build_surface_card_state_style(&ctx.theme, self.selected),
            );
        }
        if let Some(tip) = &self.tooltip {
            ctx.set_tooltip(root, tip.clone());
        }
        let disabled = Rc::new(Cell::new(self.disabled));
        if let Some(cb) = on_click {
            wire_gated_activate(ctx, root, Rc::clone(&disabled), cb);
        }
        ActionCardHandle {
            root,
            selected: self.selected,
            disabled,
        }
    }
}

#[derive(Clone, Debug)]
pub struct StatCardHandle {
    root: NodeId,
    label_node: NodeId,
    value: RetainedTextHandle,
    subtitle_node: Option<NodeId>,
}

impl StatCardHandle {
    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn label_node(&self) -> NodeId {
        self.label_node
    }

    pub const fn value_node(&self) -> NodeId {
        self.value.node()
    }

    pub const fn subtitle_node(&self) -> Option<NodeId> {
        self.subtitle_node
    }

    pub fn set_value(&mut self, window: &mut Window, text: &str) -> RetainedTextUpdate {
        self.value.set_text(window, text)
    }

    pub fn set_value_color(&mut self, window: &mut Window, color: Color) -> RetainedTextUpdate {
        self.value.set_color(window, color)
    }

    pub fn set_subtitle(&mut self, window: &mut Window, subtitle: Option<&str>) {
        let Some(sub) = self.subtitle_node else {
            return;
        };
        if !window.is_alive(sub) {
            return;
        }
        match subtitle {
            Some(s) if !s.is_empty() => {
                let _ = window.set_layout_style(sub, ls());
                let _ = window.set_text(sub, s);
            }
            _ => {
                let _ = window.set_layout_style(sub, ls().display_none());
            }
        }
    }

    pub fn sync_theme(&mut self, window: &mut Window, theme: &Theme, value_color: Color) {
        if !window.is_alive(self.root) {
            return;
        }
        let p = theme.palette;
        let _ = window.set_visual_style(self.root, theme.surface_visual(SurfaceRole::SectionCard));
        window.set_text_color(self.label_node, p.text_muted);
        self.value.sync_theme(window, theme, value_color);
        if let Some(sub) = self.subtitle_node {
            window.set_text_color(sub, p.text_secondary);
        }
    }
}

widget_struct! {
    #[derive(Clone, Debug)]
    pub struct StatCard {
        subtitle: Option<SmolStr> = None,
        value_role: TextRole = TextRole::Numeric,
        value_color: Option<Color> = None,
        padding: Option<LogicalEdges> = None,
        layout: Option<LayoutStyle> = None,
    }
    new(
        label: impl Into<SmolStr> => label: SmolStr = label.into(),
        value: impl Into<SmolStr> => value: SmolStr = value.into(),
    )
    setters {
        into_some subtitle: SmolStr;
        const value_role: TextRole;
        const_some value_color: Color;
        const_some padding: LogicalEdges;
    }
}

impl StatCard {
    pub fn layout(mut self, layout: LayoutStyle) -> Self {
        self.layout = Some(layout);
        self
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> StatCardHandle {
        let (p, sp) = (ctx.theme.palette, ctx.theme.spacing);
        let lay = self.layout.clone().unwrap_or_else(|| {
            let pad = self.padding.unwrap_or_else(|| LogicalEdges::all(sp.sm));
            col_g(sp.xxs.0).padding(pad)
        });
        let root = ctx.mount_surface(parent, SurfaceRole::SectionCard, lay);
        let label_node = ctx.text(root, self.label.clone(), TextRole::Meta, p.text_muted);
        let val_col = self.value_color.unwrap_or(p.text_primary);
        let mode = match self.value_role {
            TextRole::DisplayKpi
            | TextRole::Numeric
            | TextRole::NumericCompact
            | TextRole::Code => RetainedTextMode::IntrinsicMono,
            _ => RetainedTextMode::IntrinsicTabularSans,
        };
        let value = RetainedText::new(mode, self.value_role, val_col)
            .tabular(true)
            .mount(ctx, root, self.value.as_str());
        let subtitle_node = self.subtitle.as_ref().map(|sub| {
            let lay_sub = if sub.is_empty() {
                ls().display_none()
            } else {
                ls()
            };
            ctx.mount_text(root, sub.clone(), TextRole::Meta, p.text_secondary, lay_sub)
        });
        StatCardHandle {
            root,
            label_node,
            value,
            subtitle_node,
        }
    }
}

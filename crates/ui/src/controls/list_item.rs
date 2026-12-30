use std::{cell::Cell, rc::Rc};

use smol_str::SmolStr;

use crate::{
    app::Window,
    color::Color,
    context::UiContext,
    controls::icon::{Icon, IconName},
    internal::{
        interactive::{
            apply_disabled_interactive_attrs, build_row_state_style, wire_gated_activate,
        },
        layout_helpers::{bg_vis, row_c},
    },
    math::{LogicalEdges, LogicalPx, px},
    style::{Cursor, LayoutStyle, NodeStateStyle, VisualStyle},
    text::shaper::{TextOverflow, TextWrap},
    theme::{IconSize, TextRole, Theme},
    tree::NodeId,
};

const DISABLED_OPACITY: f32 = 0.45;

fn list_item_bg(theme: &Theme, selected: bool) -> Color {
    if selected {
        theme.palette.accent_soft
    } else {
        Color::TRANSPARENT
    }
}

fn list_item_visual(theme: &Theme, selected: bool, disabled: bool) -> VisualStyle {
    let mut vis = bg_vis(list_item_bg(theme, selected), theme.radius.base);
    if disabled {
        vis = vis.with_opacity(DISABLED_OPACITY);
    }
    vis
}

fn list_item_fg(theme: &Theme, selected: bool) -> (Color, Color) {
    let p = theme.palette;
    if selected {
        (p.accent, p.accent)
    } else {
        (p.text_primary, p.text_secondary)
    }
}

#[derive(Clone, Debug)]
pub struct ListItemHandle {
    root: NodeId,
    label_node: Option<NodeId>,
    leading_icon_node: Option<(NodeId, IconName)>,
    trailing_icon_node: Option<(NodeId, IconName)>,
    meta_node: Option<NodeId>,
    icon_size: IconSize,
    selected: bool,
    disabled: Rc<Cell<bool>>,
}

impl ListItemHandle {
    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn label_node(&self) -> Option<NodeId> {
        self.label_node
    }

    pub const fn leading_icon_node(&self) -> Option<NodeId> {
        match self.leading_icon_node {
            Some((n, _)) => Some(n),
            None => None,
        }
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

    pub fn sync_theme(&self, window: &mut Window, theme: &Theme) {
        if !window.is_alive(self.root) {
            return;
        }
        let dis = self.disabled.get();
        let bg = list_item_bg(theme, self.selected);
        window.set_a11y_selected(self.root, Some(self.selected));
        let _ = window.set_visual_style(self.root, list_item_visual(theme, self.selected, dis));
        window.set_state_style(
            self.root,
            if dis {
                NodeStateStyle::default()
            } else {
                build_row_state_style(theme, bg)
            },
        );
        let (lbl_fg, icon_fg) = list_item_fg(theme, self.selected);
        if let Some(lbl) = self.label_node {
            window.set_text_color(lbl, lbl_fg);
        }
        if let Some((node, ic)) = self.leading_icon_node {
            Icon::new(ic)
                .icon_size(self.icon_size)
                .color(icon_fg)
                .update_node(window, node, icon_fg);
        }
        if let Some((node, ic)) = self.trailing_icon_node {
            Icon::new(ic)
                .icon_size(IconSize::Xs)
                .color(theme.palette.text_muted)
                .update_node(window, node, theme.palette.text_muted);
        }
        if let Some(meta) = self.meta_node {
            window.set_text_color(meta, theme.palette.text_muted);
        }
    }
}

widget_struct! {
    #[derive(Clone, Debug)]
    pub struct ListItem {
        leading_icon: Option<IconName> = None,
        trailing_icon: Option<IconName> = None,
        icon_size: IconSize = IconSize::Sm,
        meta: Option<SmolStr> = None,
        height: Option<LogicalPx> = None,
        padding: Option<LogicalEdges> = None,
        gap: Option<LogicalPx> = None,
        label_role: TextRole = TextRole::Body,
        selected: bool = false,
        disabled: bool = false,
        a11y_role: accesskit::Role = accesskit::Role::ListBoxOption,
        tooltip: Option<SmolStr> = None,
    }
    new(label: impl Into<SmolStr> => label: SmolStr = label.into())
    setters {
        const_some leading_icon: IconName;
        const_some trailing_icon: IconName;
        const icon_size: IconSize;
        into_some meta: SmolStr;
        const_some height: LogicalPx;
        const_some padding: LogicalEdges;
        const_some gap: LogicalPx;
        const label_role: TextRole;
        const selected: bool;
        const disabled: bool;
        const a11y_role: accesskit::Role;
        into_some tooltip: SmolStr;
    }
}

impl ListItem {
    mount_opt!(box ListItemHandle, FnMut());

    pub fn mount_custom<T>(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        build: impl FnOnce(&mut UiContext<'_>, NodeId) -> T,
    ) -> (ListItemHandle, T) {
        self.mount_custom_inner(ctx, parent, build, None)
    }

    pub fn mount_custom_with<T>(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        build: impl FnOnce(&mut UiContext<'_>, NodeId) -> T,
        on_click: impl FnMut() + 'static,
    ) -> (ListItemHandle, T) {
        self.mount_custom_inner(ctx, parent, build, Some(Box::new(on_click)))
    }

    fn mount_shell(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_click: Option<Box<dyn FnMut()>>,
    ) -> (NodeId, Rc<Cell<bool>>) {
        let sp = ctx.theme.spacing;
        let h = self.height.unwrap_or(ctx.theme.chrome.row_height);
        let pad = self
            .padding
            .unwrap_or_else(|| LogicalEdges::xy(sp.sm, px(0.0)));
        let gap = self.gap.unwrap_or(sp.sm);
        let lay = row_c(gap.0)
            .width_percent(1.0)
            .height(h)
            .padding(pad)
            .flex_shrink(0.0)
            .overflow_hidden();
        let bg = list_item_bg(&ctx.theme, self.selected);
        let vis = list_item_visual(&ctx.theme, self.selected, self.disabled);
        let root = ctx.mount_box(parent, lay, vis);
        ctx.configure_interactive(
            root,
            self.a11y_role,
            self.label.clone(),
            None,
            self.disabled,
            Cursor::Pointer,
        );
        ctx.set_a11y_selected(root, Some(self.selected));
        if !self.disabled {
            ctx.window
                .set_state_style(root, build_row_state_style(&ctx.theme, bg));
        }
        if let Some(tip) = &self.tooltip {
            ctx.set_tooltip(root, tip.clone());
        }
        let disabled = Rc::new(Cell::new(self.disabled));
        if let Some(cb) = on_click {
            wire_gated_activate(ctx, root, Rc::clone(&disabled), cb);
        }
        (root, disabled)
    }

    fn mount_custom_inner<T>(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        build: impl FnOnce(&mut UiContext<'_>, NodeId) -> T,
        on_click: Option<Box<dyn FnMut()>>,
    ) -> (ListItemHandle, T) {
        let (root, disabled) = self.mount_shell(ctx, parent, on_click);
        let out = build(ctx, root);
        let handle = ListItemHandle {
            root,
            label_node: None,
            leading_icon_node: None,
            trailing_icon_node: None,
            meta_node: None,
            icon_size: self.icon_size,
            selected: self.selected,
            disabled,
        };
        (handle, out)
    }

    fn mount_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_click: Option<Box<dyn FnMut()>>,
    ) -> ListItemHandle {
        let (root, disabled) = self.mount_shell(ctx, parent, on_click);
        let (lbl_fg, icon_fg) = list_item_fg(&ctx.theme, self.selected);
        let leading_icon_node = self.leading_icon.map(|ic| {
            let n = Icon::new(ic)
                .icon_size(self.icon_size)
                .color(icon_fg)
                .mount(ctx, root);
            ctx.set_pointer_transparent(n);
            (n, ic)
        });
        let mut ts = ctx.theme.text_style(self.label_role, lbl_fg);
        (ts.wrap, ts.overflow, ts.max_lines) = (TextWrap::NoWrap, TextOverflow::Ellipsis, Some(1));
        let label_node = ctx.mount_text_styled(
            root,
            self.label.clone(),
            ts,
            LayoutStyle::default()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_width(px(0.0)),
        );
        ctx.set_pointer_transparent(label_node);
        let meta_node = self.meta.as_ref().map(|m| {
            let mn = ctx.mount_text(
                root,
                m.clone(),
                TextRole::Meta,
                ctx.theme.palette.text_muted,
                LayoutStyle::default().flex_shrink(0.0),
            );
            ctx.set_pointer_transparent(mn);
            mn
        });
        let trailing_icon_node = self.trailing_icon.map(|ic| {
            let n = Icon::new(ic)
                .icon_size(IconSize::Xs)
                .color(ctx.theme.palette.text_muted)
                .mount(ctx, root);
            ctx.set_pointer_transparent(n);
            (n, ic)
        });
        ListItemHandle {
            root,
            label_node: Some(label_node),
            leading_icon_node,
            trailing_icon_node,
            meta_node,
            icon_size: self.icon_size,
            selected: self.selected,
            disabled,
        }
    }
}

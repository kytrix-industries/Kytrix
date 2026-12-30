use std::{cell::Cell, rc::Rc};

use smol_str::SmolStr;
use taffy::style::LengthPercentageAuto;

use crate::{
    animation::PropertyKind,
    app::{LocalLayer, Window},
    context::UiContext,
    controls::{
        icon::{Icon, IconName},
        text::{RetainedText, RetainedTextHandle, RetainedTextMode},
    },
    internal::{
        interactive::{build_button_state_style, wire_gated_activate},
        layout_helpers::{ls, row_c},
    },
    math::{LogicalEdges, LogicalPx, px},
    style::{Cursor, LayoutStyle},
    theme::{IconSize, OverlaySurfaceRole, TextRole, Theme},
    tree::{FocusPolicy, NodeId},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FloatingNoticeAnchor {
    #[default]
    TopCenter,
    BottomCenter,
    BottomRight,
    TopRight,
}

fn wrapper_layout(anchor: FloatingNoticeAnchor, margin: LogicalPx) -> LayoutStyle {
    let mut lay = ls().absolute().row();
    match anchor {
        FloatingNoticeAnchor::TopCenter => {
            lay = lay.width_percent(1.0).justify_center();
            lay.taffy.inset.left = LengthPercentageAuto::length(0.0);
            lay.taffy.inset.right = LengthPercentageAuto::length(0.0);
            lay.taffy.inset.top = LengthPercentageAuto::length(margin.0);
        }
        FloatingNoticeAnchor::BottomCenter => {
            lay = lay.width_percent(1.0).justify_center();
            lay.taffy.inset.left = LengthPercentageAuto::length(0.0);
            lay.taffy.inset.right = LengthPercentageAuto::length(0.0);
            lay.taffy.inset.bottom = LengthPercentageAuto::length(margin.0);
        }
        FloatingNoticeAnchor::BottomRight => {
            lay.taffy.inset.right = LengthPercentageAuto::length(margin.0);
            lay.taffy.inset.bottom = LengthPercentageAuto::length(margin.0);
        }
        FloatingNoticeAnchor::TopRight => {
            lay.taffy.inset.right = LengthPercentageAuto::length(margin.0);
            lay.taffy.inset.top = LengthPercentageAuto::length(margin.0);
        }
    }
    lay
}

#[derive(Clone, Debug)]
pub struct FloatingNoticeHandle {
    wrapper: NodeId,
    pill: NodeId,
    icon_node: Option<(NodeId, IconName)>,
    label: RetainedTextHandle,
    visible: bool,
    blocked: Rc<Cell<bool>>,
}

impl FloatingNoticeHandle {
    pub const fn wrapper(&self) -> NodeId {
        self.wrapper
    }

    pub const fn root(&self) -> NodeId {
        self.pill
    }

    pub const fn is_visible(&self) -> bool {
        self.visible
    }

    pub fn set_text(&mut self, window: &mut Window, text: &str) {
        if !window.is_alive(self.pill) {
            return;
        }
        let _ = self.label.set_text(window, text);
        window.set_a11y_label(self.pill, SmolStr::new(text));
    }

    pub fn set_visible(&mut self, window: &mut Window, visible: bool) -> bool {
        if self.visible == visible || !window.is_alive(self.pill) {
            return false;
        }
        self.visible = visible;
        self.blocked.set(!visible);
        window.set_pointer_transparent(self.pill, !visible);
        window.set_a11y_hidden(self.pill, !visible);
        window.set_focus_policy(
            self.pill,
            if visible {
                FocusPolicy::TabStop
            } else {
                FocusPolicy::None
            },
        );
        window.set_motion_scalar(
            self.pill,
            PropertyKind::Opacity,
            if visible { 1.0 } else { 0.0 },
        );
        true
    }

    pub fn show(&mut self, window: &mut Window, text: &str) {
        self.set_text(window, text);
        let _ = self.set_visible(window, true);
    }

    pub fn hide(&mut self, window: &mut Window) {
        let _ = self.set_visible(window, false);
    }

    pub fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        if !window.is_alive(self.pill) {
            return;
        }
        let p = theme.palette;
        let vis = theme.overlay_surface_visual(OverlaySurfaceRole::GlassFloating);
        let rest_bg = vis.background;
        let _ = window.set_visual_style(self.pill, vis);
        window.set_state_style(self.pill, build_button_state_style(theme, rest_bg, None));
        if let Some((ic_node, ic)) = self.icon_node {
            Icon::new(ic)
                .icon_size(IconSize::Xs)
                .color(p.accent)
                .update_node(window, ic_node, p.accent);
        }
        self.label.sync_theme(window, theme, p.text_primary);
    }
}

widget_struct! {
    #[derive(Clone, Debug)]
    pub struct FloatingNotice {
        anchor: FloatingNoticeAnchor = FloatingNoticeAnchor::TopCenter,
        margin: LogicalPx = px(8.0),
        leading_icon: Option<IconName> = None,
        visible: bool = false,
    }
    new(label: impl Into<SmolStr> => label: SmolStr = label.into())
    setters {
        const anchor: FloatingNoticeAnchor;
        const margin: LogicalPx;
        const_some leading_icon: IconName;
        const visible: bool;
    }
}

impl FloatingNotice {
    mount_opt!(box FloatingNoticeHandle, FnMut());

    fn mount_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_click: Option<Box<dyn FnMut()>>,
    ) -> FloatingNoticeHandle {
        let (p, sp) = (ctx.theme.palette, ctx.theme.spacing);
        let wrapper = ctx.mount_box_plain(parent, wrapper_layout(self.anchor, self.margin));
        ctx.set_local_layer(wrapper, LocalLayer::Hud);
        ctx.set_pointer_transparent(wrapper);

        let vis = ctx
            .theme
            .overlay_surface_visual(OverlaySurfaceRole::GlassFloating);
        let rest_bg = vis.background;
        let pill = ctx.mount_box(
            wrapper,
            row_c(sp.xs.0)
                .height(px(24.0))
                .padding(LogicalEdges::xy(sp.sm, px(0.0)))
                .flex_shrink(0.0),
            vis,
        );
        ctx.set_a11y(pill, accesskit::Role::Button, self.label.clone(), None);
        ctx.set_cursor(pill, Cursor::Pointer);
        ctx.set_focusable(
            pill,
            if self.visible {
                FocusPolicy::TabStop
            } else {
                FocusPolicy::None
            },
        );
        ctx.window.set_pointer_transparent(pill, !self.visible);
        ctx.set_a11y_hidden(pill, !self.visible);
        ctx.window
            .set_state_style(pill, build_button_state_style(&ctx.theme, rest_bg, None));
        ctx.window.set_motion_scalar(
            pill,
            PropertyKind::Opacity,
            if self.visible { 1.0 } else { 0.0 },
        );

        let blocked = Rc::new(Cell::new(!self.visible));
        if let Some(cb) = on_click {
            wire_gated_activate(ctx, pill, Rc::clone(&blocked), cb);
        }

        let icon_node = self.leading_icon.map(|ic| {
            let n = Icon::new(ic)
                .icon_size(IconSize::Xs)
                .color(p.accent)
                .mount(ctx, pill);
            ctx.set_pointer_transparent(n);
            (n, ic)
        });
        let label = RetainedText::new(
            RetainedTextMode::IntrinsicTabularSans,
            TextRole::CompactLabel,
            p.text_primary,
        )
        .tabular(true)
        .pointer_transparent(true)
        .mount(ctx, pill, self.label.as_str());

        FloatingNoticeHandle {
            wrapper,
            pill,
            icon_node,
            label,
            visible: self.visible,
            blocked,
        }
    }
}

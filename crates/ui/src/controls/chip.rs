use std::{cell::Cell, rc::Rc};

use smol_str::SmolStr;

use crate::{
    app::Window,
    color::Color,
    context::UiContext,
    controls::{
        feedback::{BadgeTone, badge_tone_colors},
        icon::{Icon, IconName},
    },
    interaction::{EventPhase, Propagation, RoutedEvent},
    internal::{
        interactive::{
            apply_disabled_interactive_attrs, build_button_state_style, wire_gated_activate,
        },
        layout_helpers::{bg_vis, ls, row_c},
    },
    math::{LogicalEdges, px},
    style::{Cursor, LayoutStyle, NodeStateStyle, VisualStyle},
    text::shaper::{TextOverflow, TextStyle, TextWrap},
    theme::{IconSize, TextRole, Theme},
    tree::{FocusPolicy, NodeId},
};

const CHIP_HEIGHT_PX: f32 = 20.0;
const DISABLED_OPACITY: f32 = 0.45;

fn chip_colors(theme: &Theme, tone: BadgeTone, active: bool) -> (Color, Color) {
    if active && tone == BadgeTone::Neutral {
        let p = theme.palette;
        (p.accent, p.accent_soft)
    } else {
        badge_tone_colors(theme, tone)
    }
}

fn chip_text_style(theme: &Theme, fg: Color, tabular: bool) -> TextStyle {
    let mut ts = theme
        .text_style(TextRole::CompactLabel, fg)
        .with_wrap(TextWrap::NoWrap)
        .with_overflow(TextOverflow::Ellipsis)
        .with_max_lines(Some(1));
    if tabular {
        ts = ts.tabular();
    }
    ts
}

fn chip_root_layout(theme: &Theme, visible: bool, max_width: Option<f32>) -> LayoutStyle {
    if !visible {
        return ls().display_none();
    }
    let mut lay = row_c(theme.spacing.xs.0)
        .height(px(CHIP_HEIGHT_PX))
        .padding(LogicalEdges::xy(px(6.0), px(0.0)))
        .flex_shrink(0.0)
        .overflow_hidden();
    if let Some(mw) = max_width {
        lay = lay.max_size(px(mw), px(CHIP_HEIGHT_PX));
    }
    lay
}

#[derive(Clone, Debug)]
pub struct ChipHandle {
    root: NodeId,
    label_node: NodeId,
    dot_node: Option<NodeId>,
    icon_node: Option<(NodeId, IconName)>,
    remove_btn: Option<NodeId>,
    remove_icon: Option<NodeId>,
    tone: BadgeTone,
    active: bool,
    visible: bool,
    tabular: bool,
    max_width: Option<f32>,
    disabled: Rc<Cell<bool>>,
}

impl ChipHandle {
    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn label_node(&self) -> NodeId {
        self.label_node
    }

    pub const fn remove_button(&self) -> Option<NodeId> {
        self.remove_btn
    }

    pub const fn tone(&self) -> BadgeTone {
        self.tone
    }

    pub const fn active(&self) -> bool {
        self.active
    }

    pub const fn is_visible(&self) -> bool {
        self.visible
    }

    pub fn disabled(&self) -> bool {
        self.disabled.get()
    }

    pub fn set_label(&mut self, window: &mut Window, label: impl Into<SmolStr>) -> bool {
        if !window.is_alive(self.root) {
            return false;
        }
        let next = label.into();
        window.set_a11y_label(self.root, next.clone());
        window.set_text(self.label_node, next)
    }

    pub fn set_active(&mut self, window: &mut Window, active: bool, theme: &Theme) -> bool {
        if self.active == active || !window.is_alive(self.root) {
            return false;
        }
        self.active = active;
        self.sync_theme(window, theme);
        true
    }

    pub fn set_tone(&mut self, window: &mut Window, tone: BadgeTone, theme: &Theme) -> bool {
        if self.tone == tone || !window.is_alive(self.root) {
            return false;
        }
        self.tone = tone;
        self.sync_theme(window, theme);
        true
    }

    pub fn set_dot_color(&mut self, window: &mut Window, color: Color, theme: &Theme) {
        if let Some(dot) = self.dot_node
            && window.is_alive(dot)
        {
            let _ = window.set_visual_style(dot, bg_vis(color, theme.radius.pill));
        }
    }

    pub fn set_visible(&mut self, window: &mut Window, visible: bool, theme: &Theme) -> bool {
        if self.visible == visible || !window.is_alive(self.root) {
            return false;
        }
        self.visible = visible;
        let _ =
            window.set_layout_style(self.root, chip_root_layout(theme, visible, self.max_width));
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
        let (fg, bg) = chip_colors(theme, self.tone, self.active);
        let mut vis = bg_vis(bg, theme.radius.base);
        if dis {
            vis = vis.with_opacity(DISABLED_OPACITY);
        }
        window.set_a11y_toggled(
            self.root,
            Some(if self.active {
                accesskit::Toggled::True
            } else {
                accesskit::Toggled::False
            }),
        );
        let _ = window.set_visual_style(self.root, vis);
        window.set_state_style(
            self.root,
            if dis {
                NodeStateStyle::default()
            } else {
                build_button_state_style(theme, bg, None)
            },
        );
        if let Some(mut c) = window.text_content(self.label_node).cloned() {
            c.style_override = Some(chip_text_style(theme, fg, self.tabular));
            c.version = c.version.wrapping_add(1);
            window.set_text_content_paint_only(self.label_node, c);
        }
        if let Some((node, ic)) = self.icon_node {
            Icon::new(ic)
                .icon_size(IconSize::Xs)
                .color(fg)
                .update_node(window, node, fg);
        }
        if let Some(rem_ic) = self.remove_icon {
            let ic_col = if self.active {
                fg
            } else {
                theme.palette.text_muted
            };
            Icon::new(IconName::Close)
                .icon_size(IconSize::Xs)
                .color(ic_col)
                .update_node(window, rem_ic, ic_col);
        }
    }
}

widget_struct! {
    #[derive(Clone, Debug)]
    pub struct Chip {
        tone: BadgeTone = BadgeTone::Neutral,
        active: bool = false,
        disabled: bool = false,
        visible: bool = true,
        leading_icon: Option<IconName> = None,
        color_dot: Option<Color> = None,
        removable: bool = false,
        remove_label: SmolStr = SmolStr::new_static("Remove"),
        tabular: bool = true,
        max_width: Option<f32> = None,
        tooltip: Option<SmolStr> = None,
    }
    new(label: impl Into<SmolStr> => label: SmolStr = label.into())
    setters {
        const tone: BadgeTone;
        const active: bool;
        const disabled: bool;
        const visible: bool;
        const_some leading_icon: IconName;
        const_some color_dot: Color;
        const removable: bool;
        into remove_label: SmolStr;
        const tabular: bool;
        const_some max_width: f32;
        into_some tooltip: SmolStr;
    }
}

impl Chip {
    mount_opt!(box ChipHandle, FnMut());

    pub fn mount_removable(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_click: Option<Box<dyn FnMut()>>,
        on_remove: impl FnMut() + 'static,
    ) -> ChipHandle {
        self.mount_inner(ctx, parent, on_click, Some(Box::new(on_remove)))
    }

    fn mount_boxed(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_click: Option<Box<dyn FnMut()>>,
    ) -> ChipHandle {
        self.mount_inner(ctx, parent, on_click, None)
    }

    fn mount_inner(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_click: Option<Box<dyn FnMut()>>,
        on_remove: Option<Box<dyn FnMut()>>,
    ) -> ChipHandle {
        let (fg, bg) = chip_colors(&ctx.theme, self.tone, self.active);
        let mut vis = bg_vis(bg, ctx.theme.radius.base);
        if self.disabled {
            vis = vis.with_opacity(DISABLED_OPACITY);
        }
        let lay = chip_root_layout(&ctx.theme, self.visible, self.max_width);
        let root = ctx.mount_box(parent, lay, vis);
        let clickable = on_click.is_some();
        if clickable {
            ctx.configure_interactive(
                root,
                accesskit::Role::Button,
                self.label.clone(),
                None,
                self.disabled,
                Cursor::Pointer,
            );
            ctx.set_a11y_toggled(
                root,
                Some(if self.active {
                    accesskit::Toggled::True
                } else {
                    accesskit::Toggled::False
                }),
            );
            if !self.disabled {
                ctx.window
                    .set_state_style(root, build_button_state_style(&ctx.theme, bg, None));
            }
        } else {
            ctx.set_a11y(root, accesskit::Role::Group, self.label.clone(), None);
        }
        if let Some(tip) = &self.tooltip {
            ctx.set_tooltip(root, tip.clone());
        }
        let disabled = Rc::new(Cell::new(self.disabled));
        if let Some(cb) = on_click {
            wire_gated_activate(ctx, root, Rc::clone(&disabled), cb);
        }

        let dot_node = self.color_dot.map(|c| {
            let dot = ctx.box_bg(
                root,
                ls().size(px(6.0), px(6.0)).flex_shrink(0.0),
                c,
                ctx.theme.radius.pill,
            );
            ctx.set_pointer_transparent(dot);
            dot
        });
        let icon_node = self.leading_icon.map(|ic| {
            let n = Icon::new(ic)
                .icon_size(IconSize::Xs)
                .color(fg)
                .mount(ctx, root);
            ctx.set_pointer_transparent(n);
            (n, ic)
        });
        let label_node = ctx.mount_text_styled(
            root,
            self.label.clone(),
            chip_text_style(&ctx.theme, fg, self.tabular),
            ls().flex_shrink(1.0).min_width(px(0.0)),
        );
        ctx.set_pointer_transparent(label_node);

        let has_remove = self.removable || on_remove.is_some();
        let (remove_btn, remove_icon) = if has_remove {
            let rem_btn = ctx.mount_box(
                root,
                row_c(0.0)
                    .size(px(14.0), px(14.0))
                    .justify_center()
                    .flex_shrink(0.0),
                VisualStyle::default().with_radius(ctx.theme.radius.base),
            );
            ctx.set_a11y(
                rem_btn,
                accesskit::Role::Button,
                self.remove_label.clone(),
                None,
            );
            ctx.set_focusable(rem_btn, FocusPolicy::None);
            ctx.set_cursor(rem_btn, Cursor::Pointer);
            if !self.disabled {
                ctx.window.set_state_style(
                    rem_btn,
                    build_button_state_style(&ctx.theme, Color::TRANSPARENT, None),
                );
            }
            ctx.window.on_event(rem_btn, EventPhase::Target, |ev, _| {
                if matches!(ev.event, RoutedEvent::PointerDown { .. }) {
                    Propagation::Stop
                } else {
                    Propagation::Continue
                }
            });
            if let Some(cb) = on_remove {
                wire_gated_activate(ctx, rem_btn, Rc::clone(&disabled), cb);
            }
            let ic_col = if self.active {
                fg
            } else {
                ctx.theme.palette.text_muted
            };
            let rem_ic = Icon::new(IconName::Close)
                .icon_size(IconSize::Xs)
                .color(ic_col)
                .mount(ctx, rem_btn);
            ctx.set_pointer_transparent(rem_ic);
            (Some(rem_btn), Some(rem_ic))
        } else {
            (None, None)
        };

        ChipHandle {
            root,
            label_node,
            dot_node,
            icon_node,
            remove_btn,
            remove_icon,
            tone: self.tone,
            active: self.active,
            visible: self.visible,
            tabular: self.tabular,
            max_width: self.max_width,
            disabled,
        }
    }
}

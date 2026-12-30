use smol_str::SmolStr;

use crate::{
    app::Window,
    color::Color,
    context::UiContext,
    controls::{
        feedback::{Badge, BadgeHandle, BadgeTone},
        icon::{Icon, IconName},
        text::{RetainedText, RetainedTextHandle, RetainedTextMode, RetainedTextUpdate},
    },
    internal::layout_helpers::{col_g, ls},
    math::px,
    style::LayoutStyle,
    text::shaper::{TextAlign, TextOverflow, TextWrap},
    theme::{IconSize, TextRole, Theme},
    tree::NodeId,
};

#[derive(Clone, Debug)]
pub struct TextCell {
    role: TextRole,
    color: Color,
    align: TextAlign,
    tabular: bool,
    layout: LayoutStyle,
}

impl TextCell {
    pub fn new(role: TextRole, color: Color) -> Self {
        Self {
            role,
            color,
            align: TextAlign::Start,
            tabular: false,
            layout: ls().flex_grow(1.0).flex_basis(px(0.0)).min_width(px(0.0)),
        }
    }

    pub const fn align(mut self, align: TextAlign) -> Self {
        self.align = align;
        self
    }

    pub const fn tabular(mut self, tabular: bool) -> Self {
        self.tabular = tabular;
        self
    }

    pub fn layout(mut self, layout: LayoutStyle) -> Self {
        self.layout = layout;
        self
    }

    pub fn mount(self, ctx: &mut UiContext<'_>, parent: NodeId, initial: &str) -> TextCellHandle {
        let text = RetainedText::new(RetainedTextMode::FixedBox, self.role, self.color)
            .align(self.align)
            .tabular(self.tabular)
            .wrap(TextWrap::NoWrap)
            .overflow(TextOverflow::Ellipsis)
            .max_lines(Some(1))
            .pointer_transparent(true)
            .layout(self.layout)
            .mount(ctx, parent, initial);
        TextCellHandle { text }
    }
}

#[derive(Clone, Debug)]
pub struct TextCellHandle {
    text: RetainedTextHandle,
}

impl TextCellHandle {
    pub const fn node(&self) -> NodeId {
        self.text.node()
    }

    pub fn set_text(&mut self, window: &mut Window, text: &str) -> RetainedTextUpdate {
        self.text.set_text(window, text)
    }

    pub fn set_color(&mut self, window: &mut Window, color: Color) -> RetainedTextUpdate {
        self.text.set_color(window, color)
    }

    pub fn set_text_and_color(
        &mut self,
        window: &mut Window,
        text: &str,
        color: Color,
    ) -> RetainedTextUpdate {
        self.text.set_text_and_color(window, text, color)
    }

    pub fn sync_theme(&mut self, window: &mut Window, theme: &Theme, color: Color) {
        self.text.sync_theme(window, theme, color);
    }
}

#[derive(Clone, Debug)]
pub struct NumericCell {
    role: TextRole,
    color: Color,
    align: TextAlign,
    layout: LayoutStyle,
}

impl NumericCell {
    pub fn new(color: Color) -> Self {
        Self {
            role: TextRole::NumericCompact,
            color,
            align: TextAlign::End,
            layout: ls().flex_grow(1.0).flex_basis(px(0.0)).min_width(px(0.0)),
        }
    }

    pub const fn role(mut self, role: TextRole) -> Self {
        self.role = role;
        self
    }

    pub const fn align(mut self, align: TextAlign) -> Self {
        self.align = align;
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
        initial: &str,
    ) -> NumericCellHandle {
        let text = RetainedText::new(RetainedTextMode::FixedBox, self.role, self.color)
            .align(self.align)
            .tabular(true)
            .wrap(TextWrap::NoWrap)
            .overflow(TextOverflow::Clip)
            .max_lines(Some(1))
            .pointer_transparent(true)
            .layout(self.layout)
            .mount(ctx, parent, initial);
        NumericCellHandle { text }
    }
}

#[derive(Clone, Debug)]
pub struct NumericCellHandle {
    text: RetainedTextHandle,
}

impl NumericCellHandle {
    pub const fn node(&self) -> NodeId {
        self.text.node()
    }

    pub fn set_text(&mut self, window: &mut Window, text: &str) -> RetainedTextUpdate {
        self.text.set_text(window, text)
    }

    pub fn set_dimmed_decimal(
        &mut self,
        window: &mut Window,
        text: &str,
        main_color: Color,
        dim_color: Color,
    ) -> RetainedTextUpdate {
        self.text
            .set_dimmed_decimal(window, text, main_color, dim_color)
    }

    pub fn set_color(&mut self, window: &mut Window, color: Color) -> RetainedTextUpdate {
        self.text.set_color(window, color)
    }

    pub fn set_text_and_color(
        &mut self,
        window: &mut Window,
        text: &str,
        color: Color,
    ) -> RetainedTextUpdate {
        self.text.set_text_and_color(window, text, color)
    }

    pub fn sync_theme(&mut self, window: &mut Window, theme: &Theme, color: Color) {
        self.text.sync_theme(window, theme, color);
    }
}

#[derive(Clone, Debug)]
pub struct BadgeCell {
    tone: BadgeTone,
    align: TextAlign,
    tabular: bool,
    truncate: bool,
    layout: LayoutStyle,
}

impl BadgeCell {
    pub fn new(tone: BadgeTone) -> Self {
        Self {
            tone,
            align: TextAlign::Start,
            tabular: true,
            truncate: true,
            layout: ls().row().align_center().flex_shrink(0.0).overflow_hidden(),
        }
    }

    pub const fn align(mut self, align: TextAlign) -> Self {
        self.align = align;
        self
    }

    pub const fn tabular(mut self, tabular: bool) -> Self {
        self.tabular = tabular;
        self
    }

    pub const fn truncate(mut self, truncate: bool) -> Self {
        self.truncate = truncate;
        self
    }

    pub fn layout(mut self, layout: LayoutStyle) -> Self {
        self.layout = layout;
        self
    }

    pub fn mount(self, ctx: &mut UiContext<'_>, parent: NodeId, initial: &str) -> BadgeCellHandle {
        let mut host_lay = self.layout.row().align_center().overflow_hidden();
        host_lay = match self.align {
            TextAlign::Start => host_lay,
            TextAlign::Center => host_lay.justify_center(),
            TextAlign::End => host_lay.justify_end(),
        };
        let host = ctx.mount_box_plain(parent, host_lay.clone());
        ctx.set_pointer_transparent(host);
        let badge = Badge::new(initial)
            .tone(self.tone)
            .tabular(self.tabular)
            .truncate(self.truncate)
            .mount(ctx, host);
        ctx.set_pointer_transparent(badge.root());
        BadgeCellHandle {
            host,
            badge,
            visible_layout: host_lay,
            visible: true,
            last_label: SmolStr::new(initial),
        }
    }
}

#[derive(Clone, Debug)]
pub struct BadgeCellHandle {
    host: NodeId,
    badge: BadgeHandle,
    visible_layout: LayoutStyle,
    visible: bool,
    last_label: SmolStr,
}

impl BadgeCellHandle {
    pub const fn root(&self) -> NodeId {
        self.host
    }

    pub const fn badge_node(&self) -> NodeId {
        self.badge.root()
    }

    pub fn set_content(
        &mut self,
        window: &mut Window,
        label: &str,
        tone: BadgeTone,
        theme: &Theme,
    ) {
        if self.last_label.as_str() != label {
            self.last_label = SmolStr::new(label);
        }
        self.badge
            .set_content(window, self.last_label.clone(), tone, theme);
    }

    pub fn set_visible(&mut self, window: &mut Window, visible: bool) -> bool {
        if self.visible == visible || !window.is_alive(self.host) {
            return false;
        }
        self.visible = visible;
        let lay = if visible {
            self.visible_layout.clone()
        } else {
            ls().display_none()
        };
        let _ = window.set_layout_style(self.host, lay);
        true
    }

    pub fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        let tone = self.badge.tone();
        self.badge
            .set_content(window, self.last_label.clone(), tone, theme);
    }
}

#[derive(Clone, Debug)]
pub struct CompoundLabelCell {
    leading_icon: Option<IconName>,
    icon_size: IconSize,
    icon_color: Option<Color>,
    primary_role: TextRole,
    primary_color: Option<Color>,
    secondary_role: TextRole,
    secondary_color: Option<Color>,
    show_secondary: bool,
    layout: LayoutStyle,
}

impl Default for CompoundLabelCell {
    fn default() -> Self {
        Self::new()
    }
}

impl CompoundLabelCell {
    pub fn new() -> Self {
        Self {
            leading_icon: None,
            icon_size: IconSize::Xs,
            icon_color: None,
            primary_role: TextRole::ControlLabel,
            primary_color: None,
            secondary_role: TextRole::Meta,
            secondary_color: None,
            show_secondary: true,
            layout: ls()
                .flex_grow(1.0)
                .flex_basis(px(0.0))
                .min_width(px(0.0))
                .overflow_hidden(),
        }
    }

    pub const fn leading_icon(mut self, icon: IconName) -> Self {
        self.leading_icon = Some(icon);
        self
    }

    pub const fn icon_size(mut self, size: IconSize) -> Self {
        self.icon_size = size;
        self
    }

    pub const fn icon_color(mut self, color: Color) -> Self {
        self.icon_color = Some(color);
        self
    }

    pub const fn primary_role(mut self, role: TextRole) -> Self {
        self.primary_role = role;
        self
    }

    pub const fn secondary_role(mut self, role: TextRole) -> Self {
        self.secondary_role = role;
        self
    }

    pub const fn show_secondary(mut self, show: bool) -> Self {
        self.show_secondary = show;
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
        primary: &str,
        secondary: &str,
    ) -> CompoundLabelCellHandle {
        let p = ctx.theme.palette;
        let sp = ctx.theme.spacing;
        let root = ctx.mount_box_plain(
            parent,
            self.layout
                .row()
                .align_center()
                .gap(sp.xs, px(0.0))
                .overflow_hidden(),
        );
        ctx.set_pointer_transparent(root);

        let icon_col = self.icon_color.unwrap_or(p.text_secondary);
        let icon = self.leading_icon.map(|ic| {
            let n = Icon::new(ic)
                .icon_size(self.icon_size)
                .color(icon_col)
                .mount(ctx, root);
            ctx.set_pointer_transparent(n);
            (n, ic, icon_col)
        });

        let text_col = ctx.mount_box_plain(
            root,
            col_g(0.0)
                .flex_grow(1.0)
                .flex_basis(px(0.0))
                .min_width(px(0.0))
                .overflow_hidden(),
        );
        ctx.set_pointer_transparent(text_col);

        let pri_col = self.primary_color.unwrap_or(p.text_primary);
        let primary_text =
            RetainedText::new(RetainedTextMode::FixedBox, self.primary_role, pri_col)
                .wrap(TextWrap::NoWrap)
                .overflow(TextOverflow::Ellipsis)
                .max_lines(Some(1))
                .pointer_transparent(true)
                .layout(ls().width_percent(1.0).min_width(px(0.0)))
                .mount(ctx, text_col, primary);

        let sec_col = self.secondary_color.unwrap_or(p.text_muted);
        let sec_visible_lay = ls().width_percent(1.0).min_width(px(0.0));
        let sec_init_lay = if self.show_secondary {
            sec_visible_lay.clone()
        } else {
            ls().display_none()
        };
        let secondary_text =
            RetainedText::new(RetainedTextMode::FixedBox, self.secondary_role, sec_col)
                .wrap(TextWrap::NoWrap)
                .overflow(TextOverflow::Ellipsis)
                .max_lines(Some(1))
                .pointer_transparent(true)
                .layout(sec_init_lay)
                .mount(ctx, text_col, secondary);

        CompoundLabelCellHandle {
            root,
            icon,
            icon_size: self.icon_size,
            primary: primary_text,
            secondary: secondary_text,
            secondary_visible_layout: sec_visible_lay,
            secondary_visible: self.show_secondary,
        }
    }
}

#[derive(Clone, Debug)]
pub struct CompoundLabelCellHandle {
    root: NodeId,
    icon: Option<(NodeId, IconName, Color)>,
    icon_size: IconSize,
    primary: RetainedTextHandle,
    secondary: RetainedTextHandle,
    secondary_visible_layout: LayoutStyle,
    secondary_visible: bool,
}

impl CompoundLabelCellHandle {
    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn primary_node(&self) -> NodeId {
        self.primary.node()
    }

    pub const fn secondary_node(&self) -> NodeId {
        self.secondary.node()
    }

    pub fn set_texts(
        &mut self,
        window: &mut Window,
        primary: &str,
        secondary: &str,
    ) -> (RetainedTextUpdate, RetainedTextUpdate) {
        let u1 = self.primary.set_text(window, primary);
        let u2 = self.secondary.set_text(window, secondary);
        (u1, u2)
    }

    pub fn set_primary_color(&mut self, window: &mut Window, color: Color) -> RetainedTextUpdate {
        self.primary.set_color(window, color)
    }

    pub fn set_secondary_color(&mut self, window: &mut Window, color: Color) -> RetainedTextUpdate {
        self.secondary.set_color(window, color)
    }

    pub fn set_secondary_visible(&mut self, window: &mut Window, visible: bool) -> bool {
        if self.secondary_visible == visible || !window.is_alive(self.secondary.node()) {
            return false;
        }
        self.secondary_visible = visible;
        let lay = if visible {
            self.secondary_visible_layout.clone()
        } else {
            ls().display_none()
        };
        let _ = window.set_layout_style(self.secondary.node(), lay);
        true
    }

    pub fn set_icon(&mut self, window: &mut Window, icon: IconName, color: Color) -> bool {
        let Some((node, cur_ic, cur_col)) = &mut self.icon else {
            return false;
        };
        if *cur_ic == icon && *cur_col == color {
            return false;
        }
        *cur_ic = icon;
        *cur_col = color;
        Icon::new(icon)
            .icon_size(self.icon_size)
            .color(color)
            .update_node(window, *node, color);
        true
    }

    pub fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        let p = theme.palette;
        self.primary.sync_theme(window, theme, p.text_primary);
        self.secondary.sync_theme(window, theme, p.text_muted);
        if let Some((node, ic, col)) = &mut self.icon {
            *col = p.text_secondary;
            Icon::new(*ic)
                .icon_size(self.icon_size)
                .color(p.text_secondary)
                .update_node(window, *node, p.text_secondary);
        }
    }
}

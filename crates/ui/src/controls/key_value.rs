use std::sync::Arc;

use crate::{
    app::Window,
    color::Color,
    context::UiContext,
    controls::text::{RetainedText, RetainedTextHandle, RetainedTextMode},
    internal::layout_helpers::{bg_vis, col_w, ls, row_w},
    math::{LogicalPx, px},
    text::shaper::{TextAlign, TextOverflow, TextWrap},
    theme::{TextRole, Theme},
    tree::NodeId,
};

#[derive(Clone, Copy, Debug)]
pub struct KeyValueRow<'a> {
    pub label: &'a str,
    pub value: &'a str,
    pub value_color: Option<Color>,
    pub divider_before: bool,
    pub mono: bool,
}

impl<'a> KeyValueRow<'a> {
    pub const fn new(label: &'a str, value: &'a str) -> Self {
        Self {
            label,
            value,
            value_color: None,
            divider_before: false,
            mono: true,
        }
    }

    pub const fn value_color(mut self, color: Color) -> Self {
        self.value_color = Some(color);
        self
    }

    pub const fn divider_before(mut self, divider_before: bool) -> Self {
        self.divider_before = divider_before;
        self
    }

    pub const fn mono(mut self, mono: bool) -> Self {
        self.mono = mono;
        self
    }
}

struct KvSlot {
    divider: NodeId,
    row: NodeId,
    label: RetainedTextHandle,
    value: RetainedTextHandle,
    visible: bool,
    divider_visible: bool,
    mono: bool,
}

const fn sans_value_role(role: TextRole) -> TextRole {
    match role {
        TextRole::Numeric | TextRole::Code => TextRole::Body,
        TextRole::NumericCompact => TextRole::Meta,
        other => other,
    }
}

pub struct KeyValueListHandle {
    root: NodeId,
    rows_host: NodeId,
    slots: Vec<KvSlot>,
    footer_divider: NodeId,
    footer: RetainedTextHandle,
    footer_visible: bool,
    label_role: TextRole,
    value_role: TextRole,
    row_gap: LogicalPx,
}

impl KeyValueListHandle {
    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub fn row_count(&self) -> usize {
        self.slots.iter().filter(|s| s.visible).count()
    }

    fn mount_slot(
        ctx: &mut UiContext<'_>,
        rows_host: NodeId,
        label_role: TextRole,
        value_role: TextRole,
        row_gap: LogicalPx,
    ) -> KvSlot {
        let p = ctx.theme.palette;
        let divider = ctx.mount_box(rows_host, ls().display_none(), bg_vis(p.divider, px(0.0)));
        ctx.set_pointer_transparent(divider);
        let row = ctx.mount_box_plain(
            rows_host,
            row_w(row_gap.0)
                .align_center()
                .justify_between()
                .flex_shrink(0.0),
        );
        ctx.set_pointer_transparent(row);
        let label = RetainedText::new(RetainedTextMode::FixedBox, label_role, p.text_muted)
            .wrap(TextWrap::NoWrap)
            .overflow(TextOverflow::Ellipsis)
            .max_lines(Some(1))
            .layout(
                ls().flex_grow(1.0)
                    .flex_shrink(1.0)
                    .flex_basis(px(0.0))
                    .min_width(px(0.0)),
            )
            .pointer_transparent(true)
            .mount(ctx, row, "");
        let value = RetainedText::new(RetainedTextMode::FixedBox, value_role, p.text_primary)
            .align(TextAlign::End)
            .wrap(TextWrap::NoWrap)
            .overflow(TextOverflow::Ellipsis)
            .max_lines(Some(1))
            .tabular(true)
            .layout(
                ls().flex_grow(1.25)
                    .flex_shrink(1.0)
                    .flex_basis(px(0.0))
                    .min_width(px(0.0)),
            )
            .pointer_transparent(true)
            .mount(ctx, row, "");
        KvSlot {
            divider,
            row,
            label,
            value,
            visible: true,
            divider_visible: false,
            mono: true,
        }
    }

    pub fn sync(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        rows: &[KeyValueRow<'_>],
        footer: Option<&str>,
    ) {
        if !window.is_alive(self.root) {
            return;
        }
        if rows.len() > self.slots.len() {
            let need = rows.len() - self.slots.len();
            let mut ctx = UiContext::new(window, Arc::new(theme.clone()));
            for _ in 0..need {
                let slot = Self::mount_slot(
                    &mut ctx,
                    self.rows_host,
                    self.label_role,
                    self.value_role,
                    self.row_gap,
                );
                self.slots.push(slot);
            }
        }
        let p = theme.palette;
        for (idx, slot) in self.slots.iter_mut().enumerate() {
            if let Some(item) = rows.get(idx) {
                if !slot.visible {
                    slot.visible = true;
                    let _ = window.set_layout_style(
                        slot.row,
                        row_w(self.row_gap.0)
                            .align_center()
                            .justify_between()
                            .flex_shrink(0.0),
                    );
                }
                let want_div = item.divider_before && idx > 0;
                if slot.divider_visible != want_div {
                    slot.divider_visible = want_div;
                    let lay = if want_div {
                        ls().width_percent(1.0).height(px(1.0)).flex_shrink(0.0)
                    } else {
                        ls().display_none()
                    };
                    let _ = window.set_layout_style(slot.divider, lay);
                }
                let _ = slot.label.set_text(window, item.label);
                let val_col = item.value_color.unwrap_or(p.text_primary);
                if slot.mono != item.mono {
                    slot.mono = item.mono;
                    let role = if item.mono {
                        self.value_role
                    } else {
                        sans_value_role(self.value_role)
                    };
                    slot.value
                        .set_mode_and_role(RetainedTextMode::FixedBox, role);
                    slot.value.sync_theme(window, theme, val_col);
                }
                let _ = slot.value.set_text_and_color(window, item.value, val_col);
            } else {
                if slot.visible {
                    slot.visible = false;
                    let _ = window.set_layout_style(slot.row, ls().display_none());
                }
                if slot.divider_visible {
                    slot.divider_visible = false;
                    let _ = window.set_layout_style(slot.divider, ls().display_none());
                }
            }
        }

        let next_footer = footer.filter(|s| !s.is_empty());
        let want_footer = next_footer.is_some();
        if self.footer_visible != want_footer {
            self.footer_visible = want_footer;
            let div_lay = if want_footer {
                ls().width_percent(1.0).height(px(1.0)).flex_shrink(0.0)
            } else {
                ls().display_none()
            };
            let foot_lay = if want_footer {
                ls().width_percent(1.0)
            } else {
                ls().display_none()
            };
            let _ = window.set_layout_style(self.footer_divider, div_lay);
            let _ = window.set_layout_style(self.footer.node(), foot_lay);
        }
        if let Some(txt) = next_footer {
            let _ = self.footer.set_text(window, txt);
        }
    }

    pub fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        if !window.is_alive(self.root) {
            return;
        }
        let p = theme.palette;
        for slot in &mut self.slots {
            let _ = window.set_visual_style(slot.divider, bg_vis(p.divider, px(0.0)));
            slot.label.sync_theme(window, theme, p.text_muted);
            slot.value.sync_theme(window, theme, p.text_primary);
        }
        let _ = window.set_visual_style(self.footer_divider, bg_vis(p.divider, px(0.0)));
        self.footer.sync_theme(window, theme, p.text_dim);
    }
}

widget_struct! {
    #[derive(Clone, Debug)]
    pub struct KeyValueList {
        initial_capacity: usize = 0,
        row_gap: Option<LogicalPx> = None,
        label_role: TextRole = TextRole::Meta,
        value_role: TextRole = TextRole::NumericCompact,
    }
    new()
    setters {
        const initial_capacity: usize;
        const_some row_gap: LogicalPx;
        const label_role: TextRole;
        const value_role: TextRole;
    }
}

impl Default for KeyValueList {
    fn default() -> Self {
        Self::new()
    }
}

impl KeyValueList {
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> KeyValueListHandle {
        let (p, sp) = (ctx.theme.palette, ctx.theme.spacing);
        let row_gap = self.row_gap.unwrap_or(sp.sm);
        let root = ctx.mount_box_plain(parent, col_w(sp.xs.0));
        let rows_host = ctx.mount_box_plain(root, col_w(sp.xs.0));
        let mut slots = Vec::with_capacity(self.initial_capacity);
        for _ in 0..self.initial_capacity {
            let mut slot = KeyValueListHandle::mount_slot(
                ctx,
                rows_host,
                self.label_role,
                self.value_role,
                row_gap,
            );
            slot.visible = false;
            ctx.set_layout_style(slot.row, ls().display_none());
            slots.push(slot);
        }
        let footer_divider = ctx.mount_box(root, ls().display_none(), bg_vis(p.divider, px(0.0)));
        ctx.set_pointer_transparent(footer_divider);
        let footer = RetainedText::new(RetainedTextMode::FixedBox, TextRole::Meta, p.text_dim)
            .wrap(TextWrap::Word)
            .layout(ls().display_none())
            .pointer_transparent(true)
            .mount(ctx, root, "");
        KeyValueListHandle {
            root,
            rows_host,
            slots,
            footer_divider,
            footer,
            footer_visible: false,
            label_role: self.label_role,
            value_role: self.value_role,
            row_gap,
        }
    }
}

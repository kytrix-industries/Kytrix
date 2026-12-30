use smol_str::SmolStr;

use crate::{
    app::Window,
    color::Color,
    context::UiContext,
    controls::text::{RetainedText, RetainedTextHandle, RetainedTextMode},
    internal::layout_helpers::{ls, row_c},
    math::{LogicalEdges, px},
    text::shaper::TextWrap,
    theme::{TextRole, Theme},
    tree::NodeId,
};

const HUD_BAR_HEIGHT_PX: f32 = 22.0;
const HUD_BAR_PAD_X_PX: f32 = 8.0;
const HUD_BAR_ITEM_GAP_PX: f32 = 12.0;

#[derive(Clone, Debug, PartialEq)]
pub struct HudBarItem {
    pub label: SmolStr,
    pub value: SmolStr,
    pub color: Color,
    pub priority: u8,
}

fn estimate_item_width(item: &HudBarItem) -> f32 {
    let label_w = item.label.chars().count() as f32 * 6.5;
    let value_w = item.value.chars().count() as f32 * 7.0;
    label_w + value_w + 10.0
}

struct HudBarSlot {
    root: NodeId,
    label: RetainedTextHandle,
    value: RetainedTextHandle,
    visible: bool,
    last_color: Color,
}

pub struct PlotHudBarHandle {
    root: NodeId,
    slots: Vec<HudBarSlot>,
    visible_count: usize,
    order_scratch: Vec<(usize, u8, f32)>,
    keep_scratch: Vec<bool>,
}

impl PlotHudBarHandle {
    pub fn mount(ctx: &mut UiContext<'_>, parent: NodeId, max_items: usize) -> Self {
        let p = ctx.theme.palette;
        let root = ctx.mount_box_plain(
            parent,
            row_c(HUD_BAR_ITEM_GAP_PX)
                .width_percent(1.0)
                .height(px(HUD_BAR_HEIGHT_PX))
                .padding(LogicalEdges::xy(px(HUD_BAR_PAD_X_PX), px(0.0)))
                .overflow_hidden()
                .flex_shrink(0.0),
        );
        ctx.set_pointer_transparent(root);
        let mut slots = Vec::with_capacity(max_items);
        for _ in 0..max_items {
            let slot_root = ctx.mount_box_plain(root, ls().display_none());
            ctx.set_pointer_transparent(slot_root);
            let label = RetainedText::new(
                RetainedTextMode::IntrinsicTabularSans,
                TextRole::Meta,
                p.text_muted,
            )
            .wrap(TextWrap::NoWrap)
            .layout(ls().flex_shrink(0.0))
            .pointer_transparent(true)
            .mount(ctx, slot_root, "");
            let value = RetainedText::new(
                RetainedTextMode::IntrinsicMono,
                TextRole::NumericCompact,
                p.text_primary,
            )
            .wrap(TextWrap::NoWrap)
            .tabular(true)
            .layout(ls().flex_shrink(0.0))
            .pointer_transparent(true)
            .mount(ctx, slot_root, "");
            slots.push(HudBarSlot {
                root: slot_root,
                label,
                value,
                visible: false,
                last_color: p.text_primary,
            });
        }
        Self {
            root,
            slots,
            visible_count: 0,
            order_scratch: Vec::with_capacity(max_items),
            keep_scratch: Vec::with_capacity(max_items),
        }
    }

    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn visible_count(&self) -> usize {
        self.visible_count
    }

    pub fn sync(&mut self, window: &mut Window, avail_w: f32, items: &[HudBarItem]) {
        if !window.is_alive(self.root) {
            return;
        }
        let count = items.len().min(self.slots.len());
        let budget = if avail_w.is_finite() && avail_w > HUD_BAR_PAD_X_PX * 2.0 {
            avail_w - HUD_BAR_PAD_X_PX * 2.0
        } else {
            0.0
        };
        self.order_scratch.clear();
        for (idx, item) in items[..count].iter().enumerate() {
            self.order_scratch
                .push((idx, item.priority, estimate_item_width(item)));
        }
        self.order_scratch
            .sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));

        self.keep_scratch.clear();
        self.keep_scratch.resize(count, false);
        let mut used = 0.0f32;
        let mut kept = 0usize;
        for &(idx, _, w) in &self.order_scratch {
            let need = if kept == 0 {
                w
            } else {
                w + HUD_BAR_ITEM_GAP_PX
            };
            if used + need <= budget {
                used += need;
                self.keep_scratch[idx] = true;
                kept += 1;
            }
        }

        let visible_lay = row_c(4.0).flex_shrink(0.0);
        for (idx, slot) in self.slots.iter_mut().enumerate() {
            let want = idx < count && self.keep_scratch[idx];
            if want {
                let item = &items[idx];
                if !slot.visible {
                    slot.visible = true;
                    let _ = window.set_layout_style(slot.root, visible_lay.clone());
                }
                let _ = slot.label.set_text(window, item.label.as_str());
                if slot.last_color != item.color {
                    slot.last_color = item.color;
                    let _ = slot.value.set_color(window, item.color);
                }
                let _ = slot.value.set_text(window, item.value.as_str());
            } else if slot.visible {
                slot.visible = false;
                let _ = window.set_layout_style(slot.root, ls().display_none());
            }
        }
        self.visible_count = kept;
    }

    pub fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        if !window.is_alive(self.root) {
            return;
        }
        let p = theme.palette;
        for slot in &mut self.slots {
            slot.label.sync_theme(window, theme, p.text_muted);
            slot.value.sync_theme(window, theme, slot.last_color);
        }
    }
}

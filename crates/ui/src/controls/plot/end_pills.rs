use smol_str::SmolStr;

use crate::{
    animation::PropertyKind,
    app::{LocalLayer, Window},
    color::Color,
    context::UiContext,
    controls::{
        plot::scale::PlotRect,
        text::{RetainedText, RetainedTextHandle, RetainedTextMode},
    },
    internal::layout_helpers::{bg_vis, ls},
    math::{LogicalEdges, LogicalPx, clamp_f32, fin_f32, px},
    text::shaper::{TextAlign, TextWrap},
    theme::{TextRole, Theme, wcag_contrast_ratio},
    tree::NodeId,
};

const END_PILL_HEIGHT_PX: f32 = 18.0;
const END_PILL_GAP_PX: f32 = 2.0;

#[derive(Clone, Debug, PartialEq)]
pub struct EndPillItem {
    pub y_px: f32,
    pub label: SmolStr,
    pub color: Color,
}

pub fn resolve_pill_positions(rect: PlotRect, ys: &[f32], pill_h: f32, gap: f32) -> Vec<f32> {
    if ys.is_empty() {
        return Vec::new();
    }
    let safe_h = if pill_h.is_finite() && pill_h > 0.0 {
        pill_h
    } else {
        END_PILL_HEIGHT_PX
    };
    let safe_gap = if gap.is_finite() && gap >= 0.0 {
        gap
    } else {
        END_PILL_GAP_PX
    };
    let top = fin_f32(rect.y, 0.0);
    let height = if rect.height.is_finite() && rect.height > 0.0 {
        rect.height
    } else {
        safe_h
    };
    let half = safe_h * 0.5;
    let lo = top + half;
    let hi = (top + (height - half).max(half)).max(lo);

    let mut order: Vec<(usize, f32)> = ys
        .iter()
        .enumerate()
        .map(|(i, &y)| (i, clamp_f32(fin_f32(y, lo), lo, hi)))
        .collect();
    order.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));

    let n = order.len();
    let min_sep = safe_h + safe_gap;
    let avail = (hi - lo).max(0.0);
    let sep = if n > 1 && min_sep * (n - 1) as f32 > avail {
        avail / (n - 1) as f32
    } else {
        min_sep
    };

    let mut pos: Vec<f32> = order.iter().map(|&(_, y)| y).collect();
    for _ in 0..8 {
        let mut moved = false;
        for i in 1..n {
            let need = pos[i - 1] + sep;
            if pos[i] < need - 1e-4 {
                let mid = (pos[i - 1] + pos[i]) * 0.5;
                pos[i - 1] = clamp_f32(mid - sep * 0.5, lo, hi);
                pos[i] = clamp_f32(mid + sep * 0.5, lo, hi);
                moved = true;
            }
        }
        if !moved {
            break;
        }
    }
    for i in 1..n {
        let floor = (pos[i - 1] + sep).min(hi);
        if pos[i] < floor {
            pos[i] = floor;
        }
    }
    for i in (0..n.saturating_sub(1)).rev() {
        let ceil = (pos[i + 1] - sep).max(lo);
        if pos[i] > ceil {
            pos[i] = ceil;
        }
    }

    let mut out = vec![lo; n];
    for (slot_idx, &(orig_idx, _)) in order.iter().enumerate() {
        out[orig_idx] = clamp_f32(pos[slot_idx], lo, hi);
    }
    out
}

fn pill_ink(bg: Color, dark_ink: Color, light_ink: Color) -> Color {
    if wcag_contrast_ratio(dark_ink, bg) >= wcag_contrast_ratio(light_ink, bg) {
        dark_ink
    } else {
        light_ink
    }
}

struct EndPillSlot {
    root: NodeId,
    text: RetainedTextHandle,
    visible: bool,
    last_y: f32,
    last_color: Option<Color>,
}

pub struct EndPillsHandle {
    axis_host: NodeId,
    slots: Vec<EndPillSlot>,
    radius: LogicalPx,
    dark_ink: Color,
    light_ink: Color,
    visible_count: usize,
    ys_scratch: Vec<f32>,
}

impl EndPillsHandle {
    pub fn mount(ctx: &mut UiContext<'_>, axis_host: NodeId, max_pills: usize) -> Self {
        let p = ctx.theme.palette;
        let radius = ctx.theme.radius.base;
        let mut slots = Vec::with_capacity(max_pills);
        for _ in 0..max_pills {
            let root = ctx.mount_box(
                axis_host,
                ls().row()
                    .absolute()
                    .inset_xy(px(0.0), px(0.0))
                    .width_percent(1.0)
                    .height(px(END_PILL_HEIGHT_PX))
                    .padding(LogicalEdges::xy(px(4.0), px(0.0)))
                    .align_center()
                    .overflow_hidden(),
                bg_vis(p.accent, radius),
            );
            ctx.set_local_layer(root, LocalLayer::Raised);
            ctx.set_pointer_transparent(root);
            ctx.set_a11y_hidden(root, true);
            ctx.window
                .set_motion_scalar(root, PropertyKind::Opacity, 0.0);
            ctx.window
                .set_motion_scalar(root, PropertyKind::TranslateY, 0.0);
            let text = RetainedText::new(
                RetainedTextMode::FixedBox,
                TextRole::NumericCompact,
                p.chart_contrast_ink,
            )
            .align(TextAlign::Start)
            .wrap(TextWrap::NoWrap)
            .font_weight(600)
            .tabular(true)
            .layout(ls().width_percent(1.0))
            .pointer_transparent(true)
            .a11y_hidden(true)
            .mount(ctx, root, "");
            slots.push(EndPillSlot {
                root,
                text,
                visible: false,
                last_y: f32::NAN,
                last_color: Some(p.accent),
            });
        }
        Self {
            axis_host,
            slots,
            radius,
            dark_ink: p.chart_contrast_ink,
            light_ink: p.text_primary,
            visible_count: 0,
            ys_scratch: Vec::with_capacity(max_pills),
        }
    }

    pub const fn visible_count(&self) -> usize {
        self.visible_count
    }

    pub fn sync(&mut self, window: &mut Window, rect: PlotRect, items: &[EndPillItem]) {
        if !window.is_alive(self.axis_host) {
            return;
        }
        let count = items.len().min(self.slots.len());
        self.ys_scratch.clear();
        self.ys_scratch
            .extend(items[..count].iter().map(|i| i.y_px));
        let resolved =
            resolve_pill_positions(rect, &self.ys_scratch, END_PILL_HEIGHT_PX, END_PILL_GAP_PX);

        for (idx, slot) in self.slots.iter_mut().enumerate() {
            if idx < count {
                let item = &items[idx];
                let top_y = resolved[idx] - END_PILL_HEIGHT_PX * 0.5;
                if slot.last_color != Some(item.color) {
                    slot.last_color = Some(item.color);
                    let _ = window.set_visual_style(slot.root, bg_vis(item.color, self.radius));
                    let ink = pill_ink(item.color, self.dark_ink, self.light_ink);
                    let _ = slot.text.set_color(window, ink);
                }
                let _ = slot.text.set_text(window, item.label.as_str());
                if !slot.visible || (slot.last_y - top_y).abs() > 0.05 {
                    slot.last_y = top_y;
                    window.set_motion_scalar(slot.root, PropertyKind::TranslateY, top_y);
                }
                if !slot.visible {
                    slot.visible = true;
                    window.set_motion_scalar(slot.root, PropertyKind::Opacity, 1.0);
                }
            } else if slot.visible {
                slot.visible = false;
                window.set_motion_scalar(slot.root, PropertyKind::Opacity, 0.0);
            }
        }
        self.visible_count = count;
    }

    pub fn hide_all(&mut self, window: &mut Window) {
        if !window.is_alive(self.axis_host) {
            self.visible_count = 0;
            return;
        }
        for slot in &mut self.slots {
            if slot.visible {
                slot.visible = false;
                window.set_motion_scalar(slot.root, PropertyKind::Opacity, 0.0);
            }
        }
        self.visible_count = 0;
    }

    pub fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        if !window.is_alive(self.axis_host) {
            return;
        }
        let p = theme.palette;
        self.radius = theme.radius.base;
        self.dark_ink = p.chart_contrast_ink;
        self.light_ink = p.text_primary;
        for slot in &mut self.slots {
            let bg = slot.last_color.unwrap_or(p.accent);
            let ink = pill_ink(bg, self.dark_ink, self.light_ink);
            let _ = window.set_visual_style(slot.root, bg_vis(bg, self.radius));
            slot.text.sync_theme(window, theme, ink);
        }
    }
}

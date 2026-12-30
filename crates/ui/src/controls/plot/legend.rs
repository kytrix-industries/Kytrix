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
    controls::text::{RetainedText, RetainedTextHandle, RetainedTextMode},
    event::{KeyCode, Modifiers, PointerButton},
    interaction::{EventPhase, Propagation, RoutedEvent},
    internal::{
        interactive::build_button_state_style,
        layout_helpers::{bg_vis, ls, row_c},
    },
    math::{LogicalEdges, LogicalPx, px},
    style::{Cursor, LayoutStyle},
    text::shaper::TextWrap,
    theme::{TextRole, Theme},
    tree::{FocusPolicy, NodeId, ScrollAxes},
};

const LEGEND_BAR_HEIGHT_PX: f32 = 24.0;
const LEGEND_CHIP_HEIGHT_PX: f32 = 20.0;
const HIDDEN_OPACITY: f32 = 0.42;

type ToggleCb = Rc<RefCell<Option<Box<dyn FnMut(&'static str)>>>>;
type HoverCb = Rc<RefCell<Option<Box<dyn FnMut(Option<&'static str>)>>>>;

#[derive(Clone, Debug, PartialEq)]
pub struct PlotLegendItem {
    pub id: &'static str,
    pub label: SmolStr,
    pub color: Color,
    pub dashed: bool,
    pub visible: bool,
}

fn chip_layout() -> LayoutStyle {
    row_c(5.0)
        .height(px(LEGEND_CHIP_HEIGHT_PX))
        .padding(LogicalEdges::xy(px(6.0), px(0.0)))
        .flex_shrink(0.0)
        .overflow_hidden()
}

fn swatch_layouts(dashed: bool) -> (LayoutStyle, LayoutStyle) {
    if dashed {
        (
            ls().size(px(4.0), px(2.0)).flex_shrink(0.0),
            ls().size(px(4.0), px(2.0)).flex_shrink(0.0),
        )
    } else {
        (
            ls().size(px(10.0), px(2.0)).flex_shrink(0.0),
            ls().display_none(),
        )
    }
}

struct LegendSlot {
    root: NodeId,
    swatch_a: NodeId,
    swatch_b: NodeId,
    label: RetainedTextHandle,
    bound_id: Rc<Cell<Option<&'static str>>>,
    mounted: bool,
    series_visible: bool,
    dashed: bool,
    last_color: Color,
}

pub struct PlotLegendHandle {
    root: NodeId,
    slots: Vec<LegendSlot>,
    pill_radius: LogicalPx,
    on_toggle: ToggleCb,
    on_solo: ToggleCb,
    on_hover: HoverCb,
    visible_count: usize,
}

impl PlotLegendHandle {
    pub fn mount(ctx: &mut UiContext<'_>, parent: NodeId, max_items: usize) -> Self {
        let p = ctx.theme.palette;
        let sp = ctx.theme.spacing;
        let pill_radius = ctx.theme.radius.pill;
        let root = ctx.mount_box_plain(
            parent,
            row_c(sp.xs.0)
                .width_percent(1.0)
                .height(px(LEGEND_BAR_HEIGHT_PX))
                .padding(LogicalEdges::xy(sp.sm, px(0.0)))
                .overflow_hidden()
                .flex_shrink(0.0),
        );
        ctx.enable_scroll(root, ScrollAxes::Horizontal);

        let on_toggle: ToggleCb = Rc::new(RefCell::new(None));
        let on_solo: ToggleCb = Rc::new(RefCell::new(None));
        let on_hover: HoverCb = Rc::new(RefCell::new(None));
        let mut slots = Vec::with_capacity(max_items);

        for _ in 0..max_items {
            let bound_id: Rc<Cell<Option<&'static str>>> = Rc::new(Cell::new(None));
            let chip = ctx.mount_box(
                root,
                ls().display_none(),
                bg_vis(p.control, ctx.theme.radius.base),
            );
            ctx.set_cursor(chip, Cursor::Pointer);
            ctx.set_focusable(chip, FocusPolicy::TabStop);
            ctx.set_a11y(chip, accesskit::Role::Button, "", None);
            ctx.window
                .set_state_style(chip, build_button_state_style(&ctx.theme, p.control, None));
            ctx.window
                .set_motion_scalar(chip, PropertyKind::Opacity, 1.0);

            let swatch_wrap = ctx.mount_box_plain(chip, row_c(2.0).flex_shrink(0.0));
            ctx.set_pointer_transparent(swatch_wrap);
            let (la, lb) = swatch_layouts(false);
            let swatch_a = ctx.mount_box(swatch_wrap, la, bg_vis(p.accent, pill_radius));
            let swatch_b = ctx.mount_box(swatch_wrap, lb, bg_vis(p.accent, pill_radius));
            ctx.set_pointer_transparent(swatch_a);
            ctx.set_pointer_transparent(swatch_b);

            let label = RetainedText::new(
                RetainedTextMode::IntrinsicTabularSans,
                TextRole::CompactLabel,
                p.text_secondary,
            )
            .wrap(TextWrap::NoWrap)
            .layout(ls().flex_shrink(0.0))
            .pointer_transparent(true)
            .mount(ctx, chip, "");

            let id_ev = Rc::clone(&bound_id);
            let tog_ev = Rc::clone(&on_toggle);
            let solo_ev = Rc::clone(&on_solo);
            let hov_ev = Rc::clone(&on_hover);
            ctx.window.on_event(chip, EventPhase::Target, move |ev, _| {
                match ev.event {
                    RoutedEvent::Click {
                        button: PointerButton::Primary,
                        modifiers,
                        click_count,
                        ..
                    } => {
                        if let Some(id) = id_ev.get() {
                            if modifiers.contains(Modifiers::ALT) || click_count >= 2 {
                                if let Some(cb) = solo_ev.borrow_mut().as_mut() {
                                    cb(id);
                                }
                            } else if let Some(cb) = tog_ev.borrow_mut().as_mut() {
                                cb(id);
                            }
                            return Propagation::Stop;
                        }
                    }
                    RoutedEvent::KeyDown {
                        key: KeyCode::Enter | KeyCode::Space,
                        repeat: false,
                        modifiers,
                        ..
                    } => {
                        if let Some(id) = id_ev.get() {
                            if modifiers.contains(Modifiers::ALT) {
                                if let Some(cb) = solo_ev.borrow_mut().as_mut() {
                                    cb(id);
                                }
                            } else if let Some(cb) = tog_ev.borrow_mut().as_mut() {
                                cb(id);
                            }
                            return Propagation::Stop;
                        }
                    }
                    RoutedEvent::PointerEnter { .. } => {
                        if let Some(id) = id_ev.get()
                            && let Some(cb) = hov_ev.borrow_mut().as_mut()
                        {
                            cb(Some(id));
                        }
                    }
                    RoutedEvent::PointerLeave => {
                        if id_ev.get().is_some()
                            && let Some(cb) = hov_ev.borrow_mut().as_mut()
                        {
                            cb(None);
                        }
                    }
                    _ => {}
                }
                Propagation::Continue
            });

            slots.push(LegendSlot {
                root: chip,
                swatch_a,
                swatch_b,
                label,
                bound_id,
                mounted: false,
                series_visible: true,
                dashed: false,
                last_color: p.accent,
            });
        }

        Self {
            root,
            slots,
            pill_radius,
            on_toggle,
            on_solo,
            on_hover,
            visible_count: 0,
        }
    }

    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn visible_count(&self) -> usize {
        self.visible_count
    }

    pub fn on_toggle(&mut self, cb: impl FnMut(&'static str) + 'static) {
        *self.on_toggle.borrow_mut() = Some(Box::new(cb));
    }

    pub fn on_solo(&mut self, cb: impl FnMut(&'static str) + 'static) {
        *self.on_solo.borrow_mut() = Some(Box::new(cb));
    }

    pub fn on_hover(&mut self, cb: impl FnMut(Option<&'static str>) + 'static) {
        *self.on_hover.borrow_mut() = Some(Box::new(cb));
    }

    pub fn sync(&mut self, window: &mut Window, items: &[PlotLegendItem]) {
        if !window.is_alive(self.root) {
            return;
        }
        let count = items.len().min(self.slots.len());
        for (idx, slot) in self.slots.iter_mut().enumerate() {
            if let Some(item) = items.get(idx) {
                slot.bound_id.set(Some(item.id));
                if !slot.mounted {
                    slot.mounted = true;
                    let _ = window.set_layout_style(slot.root, chip_layout());
                }
                if slot.series_visible != item.visible {
                    slot.series_visible = item.visible;
                    window.set_motion_scalar(
                        slot.root,
                        PropertyKind::Opacity,
                        if item.visible { 1.0 } else { HIDDEN_OPACITY },
                    );
                }
                window.set_a11y_toggled(
                    slot.root,
                    Some(if item.visible {
                        accesskit::Toggled::True
                    } else {
                        accesskit::Toggled::False
                    }),
                );
                if slot.dashed != item.dashed {
                    slot.dashed = item.dashed;
                    let (la, lb) = swatch_layouts(item.dashed);
                    let _ = window.set_layout_style(slot.swatch_a, la);
                    let _ = window.set_layout_style(slot.swatch_b, lb);
                }
                if slot.last_color != item.color {
                    slot.last_color = item.color;
                    let vis = bg_vis(item.color, self.pill_radius);
                    let _ = window.set_visual_style(slot.swatch_a, vis.clone());
                    let _ = window.set_visual_style(slot.swatch_b, vis);
                }
                let _ = slot.label.set_text(window, item.label.as_str());
                window.set_a11y_label(slot.root, item.label.clone());
            } else {
                slot.bound_id.set(None);
                if slot.mounted {
                    slot.mounted = false;
                    let _ = window.set_layout_style(slot.root, ls().display_none());
                }
            }
        }
        self.visible_count = count;
    }

    pub fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        if !window.is_alive(self.root) {
            return;
        }
        let p = theme.palette;
        self.pill_radius = theme.radius.pill;
        for slot in &mut self.slots {
            let _ = window.set_visual_style(slot.root, bg_vis(p.control, theme.radius.base));
            window.set_state_style(slot.root, build_button_state_style(theme, p.control, None));
            let svis = bg_vis(slot.last_color, self.pill_radius);
            let _ = window.set_visual_style(slot.swatch_a, svis.clone());
            let _ = window.set_visual_style(slot.swatch_b, svis);
            slot.label.sync_theme(window, theme, p.text_secondary);
        }
    }
}

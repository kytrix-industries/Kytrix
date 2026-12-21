use std::{cell::RefCell, rc::Rc};

use smol_str::SmolStr;
use ui::{
    app::Window,
    event::PointerButton,
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::context::UiContext,
    math::{LogicalEdges, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::{TextOverflow, TextWrap},
    theme::{TextRole, Theme},
    tree::{FocusPolicy, NodeId},
};

use crate::{
    config::{MAX_CHART_CURVES, OddsDisplayUnit},
    math::{format_odds, format_prob_delta},
    scene::curve_color,
    store::SeriesStore,
    view::actions::ViewAction,
};

pub const LEGEND_HEIGHT_PX: f32 = 24.0;

#[derive(Clone, Copy)]
pub struct LegendSyncParams<'a> {
    pub theme: &'a Theme,
    pub series: &'a SeriesStore,
    pub visible_indices: &'a [usize],
    pub odds_unit: OddsDisplayUnit,
    pub view_x_min: i64,
    pub view_x_max: i64,
    pub total_outcomes: usize,
    pub more_label: &'a str,
}

struct LegendSlot {
    root: NodeId,
    dot: NodeId,
    label: NodeId,
    value: NodeId,
    delta: NodeId,
    visible: bool,
}

pub struct LegendView {
    pub root: NodeId,
    slots: Vec<LegendSlot>,
    overflow_node: NodeId,
    overflow_visible: bool,
}

impl LegendView {
    pub fn mount(
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        actions: Rc<RefCell<Vec<ViewAction>>>,
    ) -> Self {
        let p = ctx.theme.palette;
        let root = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .min_width(px(0.0))
                .height(px(LEGEND_HEIGHT_PX))
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                .align_center()
                .gap(px(8.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let mut slots = Vec::with_capacity(MAX_CHART_CURVES);
        for slot_idx in 0..MAX_CHART_CURVES {
            let item = ctx.mount_box(
                root,
                LayoutStyle::default().display_none(),
                VisualStyle::default()
                    .with_background(p.control)
                    .with_radius(ctx.theme.radius.base),
            );
            ctx.window.set_focus_policy(item, FocusPolicy::TabStop);
            let act = Rc::clone(&actions);
            ctx.window
                .on_event(item, EventPhase::Target, move |ev, _win| match ev.event {
                    RoutedEvent::PointerEnter { .. } => {
                        act.borrow_mut()
                            .push(ViewAction::HoverOutcomeLegend(Some(slot_idx)));
                        Propagation::Continue
                    }
                    RoutedEvent::PointerLeave => {
                        act.borrow_mut().push(ViewAction::HoverOutcomeLegend(None));
                        Propagation::Continue
                    }
                    RoutedEvent::PointerDown {
                        button: PointerButton::Primary,
                        modifiers,
                        click_count,
                        ..
                    } => {
                        if click_count >= 2 || modifiers.primary_command() {
                            act.borrow_mut()
                                .push(ViewAction::SoloOutcomeLegend(slot_idx));
                        } else {
                            act.borrow_mut()
                                .push(ViewAction::ToggleOutcomeLegend(slot_idx));
                        }
                        Propagation::Stop
                    }
                    _ => Propagation::Continue,
                });
            ctx.set_cursor(item, Cursor::Pointer);

            let dot = ctx.mount_box(
                item,
                LayoutStyle::default()
                    .size(px(7.0), px(7.0))
                    .flex_shrink(0.0),
                VisualStyle::default()
                    .with_background(curve_color(&ctx.theme, slot_idx as u8))
                    .with_radius(ctx.theme.radius.pill),
            );
            ctx.window.set_pointer_transparent(dot, true);

            let mut lbl_style = ctx
                .theme
                .text_style(TextRole::CompactLabel, p.text_secondary);
            lbl_style.wrap = TextWrap::NoWrap;
            lbl_style.overflow = TextOverflow::Ellipsis;
            lbl_style.max_lines = Some(1);
            let label = ctx.mount_text_styled(
                item,
                SmolStr::new_static(""),
                lbl_style,
                LayoutStyle::default().max_size(px(140.0), px(22.0)),
            );
            ctx.window.set_pointer_transparent(label, true);

            let value = ctx.mount_text(
                item,
                SmolStr::new_static(""),
                TextRole::NumericCompact,
                p.text_primary,
                LayoutStyle::default().flex_shrink(0.0),
            );
            ctx.window.set_pointer_transparent(value, true);

            let delta = ctx.mount_text(
                item,
                SmolStr::new_static(""),
                TextRole::NumericCompact,
                p.text_muted,
                LayoutStyle::default().flex_shrink(0.0),
            );
            ctx.window.set_pointer_transparent(delta, true);

            slots.push(LegendSlot {
                root: item,
                dot,
                label,
                value,
                delta,
                visible: false,
            });
        }

        let overflow_node = ctx.mount_text(
            root,
            SmolStr::new_static(""),
            TextRole::CompactLabel,
            p.text_muted,
            LayoutStyle::default().display_none(),
        );

        Self {
            root,
            slots,
            overflow_node,
            overflow_visible: false,
        }
    }

    pub fn sync(&mut self, window: &mut Window, params: LegendSyncParams<'_>) {
        let LegendSyncParams {
            theme,
            series,
            visible_indices,
            odds_unit,
            view_x_min,
            view_x_max,
            total_outcomes,
            more_label,
        } = params;
        let count = visible_indices.len().min(MAX_CHART_CURVES);
        for (slot_idx, slot) in self.slots.iter_mut().enumerate() {
            if slot_idx < count
                && let Some(&curve_idx) = visible_indices.get(slot_idx)
                && let Some(curve) = series.curves.get(curve_idx)
            {
                if !slot.visible {
                    slot.visible = true;
                    let _ = window.set_layout_style(
                        slot.root,
                        LayoutStyle::default()
                            .row()
                            .height(px(20.0))
                            .padding(LogicalEdges::xy(px(6.0), px(0.0)))
                            .align_center()
                            .gap(px(5.0), px(0.0))
                            .flex_shrink(0.0),
                    );
                }
                let col = curve_color(theme, curve.color_idx);
                let _ = window.set_visual_style(
                    slot.dot,
                    VisualStyle::default()
                        .with_background(col)
                        .with_radius(theme.radius.pill),
                );
                window.set_text_paint_only(slot.label, curve.label.as_str());
                let val_str = curve
                    .last_prob
                    .map_or_else(|| SmolStr::new_static("—"), |p| format_odds(p, odds_unit));
                window.set_text_paint_only(slot.value, val_str);

                if let Some(d) = series.window_interval_change(curve_idx, view_x_min, view_x_max) {
                    let d_col = if d.abs() < 1e-4 {
                        theme.palette.text_muted
                    } else {
                        theme.market_color(d > 0.0)
                    };
                    window.set_text_color(slot.delta, d_col);
                    window.set_text_paint_only(slot.delta, format_prob_delta(d, odds_unit));
                } else {
                    window.set_text_paint_only(slot.delta, "");
                }
            } else if slot.visible {
                slot.visible = false;
                let _ = window.set_layout_style(slot.root, LayoutStyle::default().display_none());
            }
        }

        let show_overflow = total_outcomes > count && count >= MAX_CHART_CURVES;
        if show_overflow {
            if !self.overflow_visible {
                self.overflow_visible = true;
                let _ = window
                    .set_layout_style(self.overflow_node, LayoutStyle::default().flex_shrink(0.0));
            }
            window.set_text_paint_only(self.overflow_node, more_label);
        } else if self.overflow_visible {
            self.overflow_visible = false;
            let _ =
                window.set_layout_style(self.overflow_node, LayoutStyle::default().display_none());
        }
    }
}

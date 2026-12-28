use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use market_model::prediction::{
    PredictionEventDetail, PredictionMarket, PredictionMarketStatus, PredictionOracleStatus,
};
use rust_decimal::prelude::ToPrimitive as _;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    animation::PropertyKind,
    app::{LocalLayer, Window},
    color::Color,
    controls::{
        button::{Button, ButtonTone},
        feedback::{Badge, BadgeHandle, BadgeTone, BrandLoader},
        scrollbar::{OverlayScrollbar, OverlayScrollbarHandle},
        toggle::{CheckState, Checkbox, CheckboxHandle},
        virtual_list::KeyedSlotPool,
    },
    event::PointerButton,
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::{context::UiContext, icon::IconName, surface::EmptyState},
    math::{LogicalEdges, LogicalRect, clamp_f32, clamp_f64, px},
    runtime::types::Dispatcher,
    style::{Cursor, LayoutStyle, NodeStateStyle, StateStyleTarget, VisualStyle},
    text::shaper::{TextAlign, TextOverflow, TextStyle, TextWrap},
    theme::{ControlSize, SurfaceRole, TextRole, Theme},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::{
    config::{OddsUnit, OutcomeSortField, PredictionMarketTabConfig},
    math::{format_compact_usd, format_delta_pp, format_odds},
    quant::{compute_implied_apy, compute_overround, format_apy},
    store::{SeriesStore, TranslationCache, primary_leg_of_market},
    view::{
        actions::{ActionSink, ChartSurfaceId, ViewAction, push_action},
        text_sync::{
            FixedBoxText, MAX_VIRTUAL_POOL_SLOTS, compute_visible_pool_count, effective_row_height,
        },
    },
};

const OUTCOMES_ROW_H_PX: f32 = 30.0;
const OUTCOMES_HEADER_H_PX: f32 = 24.0;
const PROB_BAR_OPACITY: f32 = 0.16;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum OutcomesOverlayState {
    None,
    Loading,
    Empty,
    Error(SmolStr),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct OutcomeColumns {
    show_change: bool,
    show_vol: bool,
    show_spread_apy: bool,
}

impl OutcomeColumns {
    fn from_width(w: f32) -> Self {
        Self {
            show_change: w >= 300.0,
            show_vol: w >= 370.0,
            show_spread_apy: w >= 440.0,
        }
    }
}

struct OutcomeRowData {
    market_idx: u32,
    market_id: SmolStr,
    label: SmolStr,
    raw_prob: f64,
    eff_prob: f64,
    change_24h: Option<f64>,
    volume: Option<f64>,
    spread: Option<f64>,
    apy: Option<f64>,
    pinned: bool,
    color_slot: Option<u8>,
    focused: bool,
    status: PredictionMarketStatus,
    oracle_status: PredictionOracleStatus,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct OutcomeSlotCache {
    market_id: SmolStr,
    label: SmolStr,
    eff_prob_bits: u64,
    change_24h_bits: Option<u64>,
    volume_bits: Option<u64>,
    spread_bits: Option<u64>,
    apy_bits: Option<u64>,
    pinned: bool,
    color_slot: Option<u8>,
    status: PredictionMarketStatus,
    oracle_status: PredictionOracleStatus,
    odds_unit: OddsUnit,
    locale: i18n::locale::Locale,
}

struct OutcomeSlot {
    bar_node: NodeId,
    row_node: NodeId,
    checkbox: CheckboxHandle,
    dot_node: NodeId,
    name_cell: NodeId,
    name_text: FixedBoxText,
    status_badge: BadgeHandle,
    status_shown: bool,
    prob_text: FixedBoxText,
    change_text: FixedBoxText,
    vol_text: FixedBoxText,
    spread_text: FixedBoxText,
    bound_market_id: Rc<RefCell<SmolStr>>,
    active: bool,
    last_y: f32,
    last_focused: Option<bool>,
    last_dot_col: Option<Color>,
    last_bar_col: Option<Color>,
    cache: Option<OutcomeSlotCache>,
}

pub struct OutcomesView {
    root: NodeId,
    hdr_name: FixedBoxText,
    hdr_prob: FixedBoxText,
    hdr_change: FixedBoxText,
    hdr_vol: FixedBoxText,
    hdr_spread: FixedBoxText,
    list_slot: NodeId,
    bars_layer: NodeId,
    rows_layer: NodeId,
    empty_slot: NodeId,
    rendered_overlay: Option<OutcomesOverlayState>,
    slots: Vec<OutcomeSlot>,
    pool: KeyedSlotPool<u32>,
    scrollbar: OverlayScrollbarHandle,
    last_sb_state: (f32, f32, f32),
    scroll_y: f32,
    row_h_cell: Rc<Cell<f32>>,
    last_cols: OutcomeColumns,
    last_rect: LogicalRect,
    rows_scratch: Vec<OutcomeRowData>,
    actions: ActionSink,
    dispatcher: Dispatcher,
}

impl OutcomesView {
    pub(crate) fn mount(
        parent: NodeId,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        actions: ActionSink,
        dispatcher: Dispatcher,
    ) -> Self {
        let theme = ui.theme.clone();
        let p = theme.palette;

        let root = ui.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let hdr_row = ui.mount_box(root, outcomes_header_layout(), VisualStyle::default());
        ui.mount_box(hdr_row, pin_col_layout(), VisualStyle::default());
        let hdr_start = header_ts(&theme, TextAlign::Start);
        let hdr_end = header_ts(&theme, TextAlign::End);

        let name_lbl = lang.text("widget.prediction_market.outcomes_name");
        let prob_lbl = lang.text("widget.prediction_market.outcomes_prob");
        let chg_lbl = lang.text("widget.prediction_market.outcomes_change");
        let vol_lbl = lang.text("widget.prediction_market.outcomes_volume");
        let spr_lbl = lang.text("widget.prediction_market.outcomes.spread");

        let hdr_name_n = mount_sort_header(
            ui,
            hdr_row,
            name_lbl.clone(),
            hdr_start.clone(),
            name_col_layout(),
            OutcomeSortField::Label,
            &actions,
            &dispatcher,
        );
        let hdr_prob_n = mount_sort_header(
            ui,
            hdr_row,
            prob_lbl.clone(),
            hdr_end.clone(),
            prob_col_layout(),
            OutcomeSortField::Probability,
            &actions,
            &dispatcher,
        );
        let hdr_chg_n = mount_sort_header(
            ui,
            hdr_row,
            chg_lbl.clone(),
            hdr_end.clone(),
            change_col_layout(true),
            OutcomeSortField::Change24h,
            &actions,
            &dispatcher,
        );
        let hdr_vol_n = mount_sort_header(
            ui,
            hdr_row,
            vol_lbl.clone(),
            hdr_end.clone(),
            vol_col_layout(true),
            OutcomeSortField::Volume24h,
            &actions,
            &dispatcher,
        );
        let hdr_spr_n = mount_sort_header(
            ui,
            hdr_row,
            spr_lbl.clone(),
            hdr_end.clone(),
            spread_col_layout(true),
            OutcomeSortField::Spread,
            &actions,
            &dispatcher,
        );

        ui.mount_box(
            root,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(p.divider),
        );

        let list_slot = ui.mount_box(
            root,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let prev_rect = Rc::new(Cell::new([f32::NAN; 4]));
        let a_lay = Rc::clone(&actions);
        let d_lay = dispatcher.clone();
        ui.window.on_layout_change(list_slot, move |geom, _| {
            let x = geom.world_rect.origin.x.0;
            let y = geom.world_rect.origin.y.0;
            let w = geom.world_rect.size.width.0;
            let h = geom.world_rect.size.height.0;
            if x.is_finite()
                && y.is_finite()
                && w.is_finite()
                && h.is_finite()
                && w > 1.0
                && h > 1.0
            {
                let [px0, py0, pw, ph] = prev_rect.get();
                if !pw.is_finite()
                    || (x - px0).abs() > 0.25
                    || (y - py0).abs() > 0.25
                    || (w - pw).abs() > 0.25
                    || (h - ph).abs() > 0.25
                {
                    prev_rect.set([x, y, w, h]);
                    push_action(&a_lay, &d_lay, ViewAction::OutcomesListResized);
                }
            }
        });

        let a_sc_t = Rc::clone(&actions);
        let d_sc_t = dispatcher.clone();
        ui.window
            .on_event(list_slot, EventPhase::Target, move |ev, _| {
                if let RoutedEvent::Scroll { delta_y, .. } = ev.event
                    && delta_y.is_finite()
                    && delta_y != 0.0
                {
                    push_action(&a_sc_t, &d_sc_t, ViewAction::OutcomesScrollBy(delta_y));
                    return Propagation::Stop;
                }
                Propagation::Continue
            });
        let a_sc_b = Rc::clone(&actions);
        let d_sc_b = dispatcher.clone();
        ui.window
            .on_event(list_slot, EventPhase::Bubble, move |ev, _| {
                if let RoutedEvent::Scroll { delta_y, .. } = ev.event
                    && delta_y.is_finite()
                    && delta_y != 0.0
                {
                    push_action(&a_sc_b, &d_sc_b, ViewAction::OutcomesScrollBy(delta_y));
                    return Propagation::Stop;
                }
                Propagation::Continue
            });

        let bars_layer = ui.mount_box(
            list_slot,
            LayoutStyle::default()
                .absolute()
                .inset_all(px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ui.window.set_pointer_transparent(bars_layer, true);
        ui.set_a11y_hidden(bars_layer, true);

        let rows_layer = ui.mount_box(
            list_slot,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ui.window.set_pointer_transparent(rows_layer, true);

        let empty_slot = ui.mount_box(
            list_slot,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        ui.set_local_layer(empty_slot, LocalLayer::Hud);

        let eff_h = effective_row_height(OUTCOMES_ROW_H_PX, ui.window.scale().value());
        let row_h_cell = Rc::new(Cell::new(eff_h));
        let a_sb = Rc::clone(&actions);
        let d_sb = dispatcher.clone();
        let scrollbar = OverlayScrollbar::vertical().mount(ui, list_slot, move |next_off| {
            push_action(&a_sb, &d_sb, ViewAction::OutcomesSetScroll(next_off));
        });

        Self {
            root,
            hdr_name: FixedBoxText::new(hdr_name_n, name_lbl, &hdr_start),
            hdr_prob: FixedBoxText::new(hdr_prob_n, prob_lbl, &hdr_end),
            hdr_change: FixedBoxText::new(hdr_chg_n, chg_lbl, &hdr_end),
            hdr_vol: FixedBoxText::new(hdr_vol_n, vol_lbl, &hdr_end),
            hdr_spread: FixedBoxText::new(hdr_spr_n, spr_lbl, &hdr_end),
            list_slot,
            bars_layer,
            rows_layer,
            empty_slot,
            rendered_overlay: None,
            slots: Vec::new(),
            pool: KeyedSlotPool::with_capacity(0),
            scrollbar,
            last_sb_state: (f32::NAN, f32::NAN, f32::NAN),
            scroll_y: 0.0,
            row_h_cell,
            last_cols: OutcomeColumns {
                show_change: true,
                show_vol: true,
                show_spread_apy: true,
            },
            last_rect: LogicalRect::ZERO,
            rows_scratch: Vec::with_capacity(32),
            actions,
            dispatcher,
        }
    }

    fn ensure_slots(&mut self, ui: &mut UiContext<'_>, needed: usize) {
        let target = needed.min(MAX_VIRTUAL_POOL_SLOTS);
        if self.slots.len() >= target {
            return;
        }
        let theme = ui.theme.clone();
        let p = theme.palette;
        let cols = self.last_cols;
        let name_ts = outcome_name_ts(&theme);
        let prob_ts = outcome_num_ts(&theme, p.text_primary, true);
        let chg_ts = outcome_num_ts(&theme, p.text_secondary, false);
        let vol_ts = outcome_num_ts(&theme, p.text_muted, false);
        let spr_ts = outcome_num_ts(&theme, p.text_muted, false);
        let bar_vis =
            VisualStyle::default().with_background(p.accent.with_opacity(PROB_BAR_OPACITY));

        while self.slots.len() < target {
            let bound_market_id = Rc::new(RefCell::new(SmolStr::new_static("")));

            let bar_node = ui.mount_box(
                self.bars_layer,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(0.0), px(0.0))
                    .size(px(1.0), px(1.0)),
                bar_vis.clone(),
            );
            ui.window.set_pointer_transparent(bar_node, true);
            ui.set_a11y_hidden(bar_node, true);
            ui.window.set_motion_rect(bar_node, [0.0; 4]);
            ui.window
                .set_motion_scalar(bar_node, PropertyKind::Opacity, 0.0);

            let row_node = ui.mount_surface(
                self.rows_layer,
                SurfaceRole::FlatRow,
                outcomes_row_layout(OUTCOMES_ROW_H_PX),
            );
            ui.set_cursor(row_node, Cursor::Pointer);
            apply_outcome_row_style(ui.window, row_node, &theme, false);
            ui.window
                .set_motion_scalar(row_node, PropertyKind::Opacity, 0.0);
            ui.window.set_pointer_transparent(row_node, true);
            ui.set_a11y_hidden(row_node, true);

            let bid_row = Rc::clone(&bound_market_id);
            let a_row = Rc::clone(&self.actions);
            let d_row = self.dispatcher.clone();
            ui.window
                .on_event(row_node, EventPhase::Target, move |ev, _| {
                    if let RoutedEvent::PointerDown {
                        button: PointerButton::Primary,
                        ..
                    } = ev.event
                    {
                        let mid = bid_row.borrow().clone();
                        if !mid.is_empty() {
                            push_action(&a_row, &d_row, ViewAction::OpenDetailMarket(mid));
                        }
                        return Propagation::Stop;
                    }
                    Propagation::Continue
                });

            let pin_cell = ui.mount_box(row_node, pin_col_layout(), VisualStyle::default());
            ui.window
                .on_event(pin_cell, EventPhase::Target, move |ev, _| {
                    if matches!(
                        ev.event,
                        RoutedEvent::PointerDown {
                            button: PointerButton::Primary,
                            ..
                        }
                    ) {
                        Propagation::Stop
                    } else {
                        Propagation::Continue
                    }
                });
            let bid_cb = Rc::clone(&bound_market_id);
            let a_cb = Rc::clone(&self.actions);
            let d_cb = self.dispatcher.clone();
            let checkbox = Checkbox::new("", CheckState::Unchecked)
                .size(ControlSize::Xs)
                .mount_with(ui, pin_cell, move || {
                    let mid = bid_cb.borrow().clone();
                    if !mid.is_empty() {
                        push_action(&a_cb, &d_cb, ViewAction::OutcomesTogglePin(mid));
                    }
                });
            let dot_node = ui.mount_box(
                pin_cell,
                LayoutStyle::default()
                    .size(px(6.0), px(6.0))
                    .flex_shrink(0.0),
                VisualStyle::default()
                    .with_background(p.text_dim)
                    .with_radius(theme.radius.pill),
            );
            ui.window.set_pointer_transparent(dot_node, true);

            let name_cell = ui.mount_box(row_node, name_col_layout(), VisualStyle::default());
            ui.window.set_pointer_transparent(name_cell, true);
            let name_n = ui.mount_text_styled(
                name_cell,
                SmolStr::new_static(""),
                name_ts.clone(),
                LayoutStyle::default()
                    .flex_grow(1.0)
                    .flex_shrink(1.0)
                    .min_width(px(0.0))
                    .overflow_hidden(),
            );
            ui.window.set_pointer_transparent(name_n, true);
            let status_badge = Badge::new("").tone(BadgeTone::Neutral).mount(ui, name_cell);
            let _ = ui
                .window
                .set_layout_style(status_badge.root(), LayoutStyle::default().display_none());
            ui.window.set_pointer_transparent(status_badge.root(), true);

            let prob_n = ui.mount_text_styled(
                row_node,
                SmolStr::new_static(""),
                prob_ts.clone(),
                prob_col_layout(),
            );
            ui.window.set_pointer_transparent(prob_n, true);
            let chg_n = ui.mount_text_styled(
                row_node,
                SmolStr::new_static(""),
                chg_ts.clone(),
                change_col_layout(cols.show_change),
            );
            ui.window.set_pointer_transparent(chg_n, true);
            let vol_n = ui.mount_text_styled(
                row_node,
                SmolStr::new_static(""),
                vol_ts.clone(),
                vol_col_layout(cols.show_vol),
            );
            ui.window.set_pointer_transparent(vol_n, true);
            let spr_n = ui.mount_text_styled(
                row_node,
                SmolStr::new_static(""),
                spr_ts.clone(),
                spread_col_layout(cols.show_spread_apy),
            );
            ui.window.set_pointer_transparent(spr_n, true);

            self.slots.push(OutcomeSlot {
                bar_node,
                row_node,
                checkbox,
                dot_node,
                name_cell,
                name_text: FixedBoxText::new(name_n, SmolStr::new_static(""), &name_ts),
                status_badge,
                status_shown: false,
                prob_text: FixedBoxText::new(prob_n, SmolStr::new_static(""), &prob_ts),
                change_text: FixedBoxText::new(chg_n, SmolStr::new_static(""), &chg_ts),
                vol_text: FixedBoxText::new(vol_n, SmolStr::new_static(""), &vol_ts),
                spread_text: FixedBoxText::new(spr_n, SmolStr::new_static(""), &spr_ts),
                bound_market_id,
                active: false,
                last_y: f32::NAN,
                last_focused: Some(false),
                last_dot_col: None,
                last_bar_col: None,
                cache: None,
            });
        }
        self.pool.ensure_capacity(self.slots.len());
    }

    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn list_slot(&self) -> NodeId {
        self.list_slot
    }

    pub fn visible_row_nodes(&self) -> Vec<NodeId> {
        self.pool
            .bindings()
            .iter()
            .filter_map(|b| {
                let s = self.slots.get(b.slot)?;
                s.active.then_some(s.row_node)
            })
            .collect()
    }

    pub fn rect_changed(&self, window: &Window) -> bool {
        let r = window.node_screen_rect(self.list_slot);
        (r.origin.x.0 - self.last_rect.origin.x.0).abs() > 0.25
            || (r.origin.y.0 - self.last_rect.origin.y.0).abs() > 0.25
            || (r.size.width.0 - self.last_rect.size.width.0).abs() > 0.25
            || (r.size.height.0 - self.last_rect.size.height.0).abs() > 0.25
    }

    pub fn visible_headers(&self) -> Vec<NodeId> {
        let mut out = vec![self.hdr_name.node(), self.hdr_prob.node()];
        if self.last_cols.show_change {
            out.push(self.hdr_change.node());
        }
        if self.last_cols.show_vol {
            out.push(self.hdr_vol.node());
        }
        if self.last_cols.show_spread_apy {
            out.push(self.hdr_spread.node());
        }
        out
    }

    pub fn visible_row_cells(&self) -> Vec<Vec<NodeId>> {
        self.pool
            .bindings()
            .iter()
            .filter_map(|b| {
                let s = self.slots.get(b.slot)?;
                if !s.active {
                    return None;
                }
                let mut cells = vec![s.name_cell, s.prob_text.node()];
                if self.last_cols.show_change {
                    cells.push(s.change_text.node());
                }
                if self.last_cols.show_vol {
                    cells.push(s.vol_text.node());
                }
                if self.last_cols.show_spread_apy {
                    cells.push(s.spread_text.node());
                }
                Some(cells)
            })
            .collect()
    }

    pub fn first_bar_and_row(&self) -> Option<(NodeId, NodeId)> {
        let b = self.pool.bindings().first()?;
        let s = self.slots.get(b.slot)?;
        s.active.then_some((s.bar_node, s.row_node))
    }

    pub const fn scrollbar(&self) -> &OverlayScrollbarHandle {
        &self.scrollbar
    }

    pub fn scroll_by(&mut self, delta_y: f32, total_rows: usize, window: &Window) {
        let vp_h = window
            .node_screen_rect(self.list_slot)
            .size
            .height
            .0
            .max(0.0);
        let eff_h = self.row_h_cell.get().max(1.0);
        let max_y = (total_rows as f32 * eff_h - vp_h).max(0.0);
        self.scroll_y = clamp_f32(self.scroll_y + delta_y, 0.0, max_y);
    }

    pub fn set_scroll_y(&mut self, offset: f32, total_rows: usize, window: &Window) {
        let vp_h = window
            .node_screen_rect(self.list_slot)
            .size
            .height
            .0
            .max(0.0);
        let eff_h = self.row_h_cell.get().max(1.0);
        let max_y = (total_rows as f32 * eff_h - vp_h).max(0.0);
        self.scroll_y = clamp_f32(offset, 0.0, max_y);
    }

    pub fn apply_theme_or_locale(&mut self, ui: &mut UiContext<'_>, lang: &LanguageState) {
        let theme = ui.theme.clone();
        self.scrollbar.sync_theme(ui.window, &theme);
        self.hdr_name.invalidate_style();
        self.hdr_prob.invalidate_style();
        self.hdr_change.invalidate_style();
        self.hdr_vol.invalidate_style();
        self.hdr_spread.invalidate_style();
        self.hdr_name.sync_styled(
            ui.window,
            lang.text("widget.prediction_market.outcomes_name"),
            header_ts(&theme, TextAlign::Start),
        );
        self.hdr_prob.sync_styled(
            ui.window,
            lang.text("widget.prediction_market.outcomes_prob"),
            header_ts(&theme, TextAlign::End),
        );
        self.hdr_change.sync_styled(
            ui.window,
            lang.text("widget.prediction_market.outcomes_change"),
            header_ts(&theme, TextAlign::End),
        );
        self.hdr_vol.sync_styled(
            ui.window,
            lang.text("widget.prediction_market.outcomes_volume"),
            header_ts(&theme, TextAlign::End),
        );
        self.hdr_spread.sync_styled(
            ui.window,
            lang.text("widget.prediction_market.outcomes.spread"),
            header_ts(&theme, TextAlign::End),
        );
        for slot in &mut self.slots {
            slot.name_text.invalidate_style();
            slot.prob_text.invalidate_style();
            slot.change_text.invalidate_style();
            slot.vol_text.invalidate_style();
            slot.spread_text.invalidate_style();
            slot.last_focused = None;
            slot.last_dot_col = None;
            slot.last_bar_col = None;
            slot.cache = None;
        }
        if let Some(cur_ov) = self.rendered_overlay.take() {
            self.set_overlay_state(ui, lang, cur_ov);
        }
    }

    pub fn set_overlay_state(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        state: OutcomesOverlayState,
    ) {
        if self.rendered_overlay.as_ref() == Some(&state) {
            return;
        }
        self.rendered_overlay = Some(state.clone());
        ui.clear_children(self.empty_slot);
        match state {
            OutcomesOverlayState::None => {
                let _ = ui
                    .window
                    .set_layout_style(self.empty_slot, LayoutStyle::default().display_none());
            }
            OutcomesOverlayState::Loading => {
                self.clear_row_slots(ui.window);
                let _ = ui
                    .window
                    .set_layout_style(self.empty_slot, outcomes_overlay_slot_layout());
                BrandLoader::new(px(24.0)).mount(ui, self.empty_slot);
            }
            OutcomesOverlayState::Empty => {
                self.clear_row_slots(ui.window);
                let _ = ui
                    .window
                    .set_layout_style(self.empty_slot, outcomes_overlay_slot_layout());
                EmptyState::new(lang.text("widget.prediction_market.no_outcomes"))
                    .icon(Some(IconName::Empty))
                    .mount(ui, self.empty_slot);
            }
            OutcomesOverlayState::Error(err) => {
                self.clear_row_slots(ui.window);
                let _ = ui
                    .window
                    .set_layout_style(self.empty_slot, outcomes_overlay_slot_layout());
                let mut empty =
                    EmptyState::new(lang.text("widget.prediction_market.event_load_failed"))
                        .icon(Some(IconName::AlertTriangle));
                if !err.is_empty() {
                    empty = empty.description(err);
                }
                let box_n = empty.mount(ui, self.empty_slot);
                let a = Rc::clone(&self.actions);
                let d = self.dispatcher.clone();
                Button::new(lang.text("common.retry"))
                    .tone(ButtonTone::Default)
                    .size(ControlSize::Xs)
                    .mount_with(ui, box_n, move || {
                        push_action(&a, &d, ViewAction::ChartRetry(ChartSurfaceId::Main));
                    });
            }
        }
    }

    pub fn overlay_state(&self) -> Option<&OutcomesOverlayState> {
        self.rendered_overlay.as_ref()
    }

    pub fn suspend_loading(&mut self, window: &mut Window) {
        if matches!(self.rendered_overlay, Some(OutcomesOverlayState::Loading)) {
            self.rendered_overlay = None;
            window.clear_children(self.empty_slot);
            let _ = window.set_layout_style(self.empty_slot, LayoutStyle::default().display_none());
        }
    }

    pub fn sync_columns_for_width(&mut self, window: &mut Window, width_px: f32) {
        let cols = OutcomeColumns::from_width(if width_px.is_finite() && width_px > 1.0 {
            width_px
        } else {
            480.0
        });
        if cols != self.last_cols {
            self.last_cols = cols;
            self.apply_column_visibility(window, cols);
        }
    }

    pub fn sync(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        detail: Option<&PredictionEventDetail>,
        series: &SeriesStore,
        config: &PredictionMarketTabConfig,
        selected_detail_market_id: Option<&str>,
        translations: &TranslationCache,
        now_ms: i64,
    ) {
        let slot_rect = ui.window.node_screen_rect(self.list_slot);
        self.last_rect = slot_rect;
        self.sync_columns_for_width(ui.window, slot_rect.size.width.0);

        let Some(detail) = detail else {
            self.clear_row_slots(ui.window);
            if !matches!(
                self.rendered_overlay,
                Some(OutcomesOverlayState::Loading | OutcomesOverlayState::Error(_))
            ) {
                self.set_overlay_state(ui, lang, OutcomesOverlayState::Empty);
            }
            return;
        };
        if matches!(
            self.rendered_overlay,
            Some(OutcomesOverlayState::Loading | OutcomesOverlayState::Error(_))
        ) {
            return;
        }

        self.rows_scratch.clear();
        let active_group = config.active_group.as_deref();
        let locale = lang.current();

        let (raw_probs, is_binary) = if detail.markets.len() == 1 && active_group.is_none() {
            let m = &detail.markets[0];
            let lp: Vec<f64> = m
                .legs
                .iter()
                .filter_map(|l| l.probability.and_then(|d| d.to_f64()))
                .filter(|p| p.is_finite())
                .collect();
            (lp, m.legs.len() == 2)
        } else {
            let mut mp: Vec<f64> = Vec::with_capacity(detail.markets.len());
            for m in &detail.markets {
                if let Some(grp) = active_group
                    && m.group_key.as_str() != grp
                {
                    continue;
                }
                if let Some(p) = market_primary_prob(m) {
                    mp.push(p);
                }
            }
            (mp, false)
        };
        let overround = compute_overround(detail.mutually_exclusive, &raw_probs, is_binary);
        let vig_inv = if config.vig_normalized {
            overround
                .filter(|o| o.sum_prob.is_finite() && o.sum_prob > 1e-12)
                .map_or(1.0, |o| 1.0 / o.sum_prob)
        } else {
            1.0
        };

        for (idx, market) in detail.markets.iter().enumerate() {
            if let Some(grp) = active_group
                && market.group_key.as_str() != grp
            {
                continue;
            }
            let raw_prob = market_primary_prob(market).unwrap_or(0.0);
            let eff_prob = clamp_f64(raw_prob * vig_inv, 0.0, 1.0);
            let label = if config.ai_translate_enabled {
                let key = format_smolstr!("mkt:{}", market.market.market_id);
                translations
                    .get(locale, key.as_str())
                    .map(SmolStr::new)
                    .unwrap_or_else(|| market.label.clone())
            } else {
                market.label.clone()
            };
            let spread = match (
                market.best_bid.and_then(|d| d.to_f64()),
                market.best_ask.and_then(|d| d.to_f64()),
            ) {
                (Some(b), Some(a)) if b.is_finite() && a.is_finite() && a >= b => Some(a - b),
                _ => None,
            };
            let apy = market
                .end_time
                .or(detail.end_time)
                .and_then(|ts| compute_implied_apy(raw_prob, now_ms, ts.as_i64()))
                .map(|a| a.simple_annualized);
            let leg_ref = primary_leg_of_market(market);
            let color_slot = leg_ref.as_ref().and_then(|lr| series.color_slot(lr));
            let pinned = config
                .pinned_market_ids
                .iter()
                .any(|id| id == &market.market.market_id)
                || (config.pinned_market_ids.is_empty() && color_slot.is_some());
            let focused = selected_detail_market_id == Some(market.market.market_id.as_str());

            self.rows_scratch.push(OutcomeRowData {
                market_idx: idx as u32,
                market_id: market.market.market_id.clone(),
                label,
                raw_prob,
                eff_prob,
                change_24h: market
                    .change_24h
                    .and_then(|d| d.to_f64())
                    .filter(|v| v.is_finite()),
                volume: market
                    .volume_24h
                    .or(market.volume)
                    .and_then(|d| d.to_f64())
                    .filter(|v| v.is_finite()),
                spread,
                apy,
                pinned,
                color_slot,
                focused,
                status: market.status,
                oracle_status: market.oracle_status,
            });
        }

        let sort_field = config.outcomes_sort;
        let asc = config.outcomes_sort_asc;
        self.rows_scratch.sort_by(|a, b| {
            let ord = match sort_field {
                OutcomeSortField::Probability => b.eff_prob.total_cmp(&a.eff_prob),
                OutcomeSortField::Change24h => opt_f64_desc(a.change_24h, b.change_24h),
                OutcomeSortField::Volume24h | OutcomeSortField::VolumeTotal => {
                    opt_f64_desc(a.volume, b.volume)
                }
                OutcomeSortField::Liquidity => opt_f64_desc(a.volume, b.volume),
                OutcomeSortField::Spread => opt_f64_asc(a.spread, b.spread),
                OutcomeSortField::ImpliedApy => opt_f64_desc(a.apy, b.apy),
                OutcomeSortField::Label => a
                    .label
                    .to_ascii_lowercase()
                    .cmp(&b.label.to_ascii_lowercase()),
            };
            let directed = if asc { ord.reverse() } else { ord };
            directed.then_with(|| a.market_idx.cmp(&b.market_idx))
        });

        let total_rows = self.rows_scratch.len();
        if total_rows == 0 {
            self.set_overlay_state(ui, lang, OutcomesOverlayState::Empty);
            self.clear_row_slots(ui.window);
            return;
        }
        self.set_overlay_state(ui, lang, OutcomesOverlayState::None);

        let eff_h = effective_row_height(OUTCOMES_ROW_H_PX, ui.window.scale().value());
        self.row_h_cell.set(eff_h);
        let vp_h = slot_rect.size.height.0.max(0.0);
        let total_h = total_rows as f32 * eff_h;
        let max_scroll = (total_h - vp_h).max(0.0);
        self.scroll_y = clamp_f32(self.scroll_y, 0.0, max_scroll);

        let first_idx = ((self.scroll_y / eff_h).floor().max(0.0) as usize).min(total_rows);
        let vis_count = compute_visible_pool_count(vp_h, eff_h, 2, 16);
        let end_idx = (first_idx + vis_count).min(total_rows);
        self.ensure_slots(ui, total_rows.min(vis_count));

        let theme = ui.theme.clone();
        let window = &mut *ui.window;

        self.pool.reconcile(
            self.rows_scratch[first_idx..end_idx]
                .iter()
                .map(|r| r.market_idx),
        );

        for &vac in self.pool.vacated() {
            deactivate_outcome_slot(window, &mut self.slots[vac]);
        }

        let p = theme.palette;
        let has_rect = slot_rect.origin.x.0.is_finite()
            && slot_rect.origin.y.0.is_finite()
            && slot_rect.size.width.0.is_finite()
            && slot_rect.size.height.0.is_finite()
            && slot_rect.size.width.0 > 1.0
            && slot_rect.size.height.0 > 1.0;
        let name_ts = outcome_name_ts(&theme);
        let prob_ts = outcome_num_ts(&theme, p.text_primary, true);
        let vol_ts = outcome_num_ts(&theme, p.text_muted, false);
        let spr_ts = outcome_num_ts(&theme, p.text_muted, false);

        let bindings_len = self.pool.bindings().len();
        for bi in 0..bindings_len {
            let binding = self.pool.bindings()[bi];
            let row_idx = first_idx + binding.visible_index;
            let row = &self.rows_scratch[row_idx];
            let slot = &mut self.slots[binding.slot];
            let local_y = row_idx as f32 * eff_h - self.scroll_y;

            if !slot.active || (slot.last_y - local_y).abs() > 0.05 {
                window.set_motion_scalar(slot.row_node, PropertyKind::TranslateY, local_y);
                slot.last_y = local_y;
            }
            if !slot.active {
                slot.active = true;
                window.set_motion_scalar(slot.row_node, PropertyKind::Opacity, 1.0);
                window.set_pointer_transparent(slot.row_node, false);
                window.set_a11y_hidden(slot.row_node, false);
            }
            if slot.last_focused != Some(row.focused) {
                slot.last_focused = Some(row.focused);
                apply_outcome_row_style(window, slot.row_node, &theme, row.focused);
            }

            let next_cache = OutcomeSlotCache {
                market_id: row.market_id.clone(),
                label: row.label.clone(),
                eff_prob_bits: row.eff_prob.to_bits(),
                change_24h_bits: row.change_24h.map(f64::to_bits),
                volume_bits: row.volume.map(f64::to_bits),
                spread_bits: row.spread.map(f64::to_bits),
                apy_bits: row.apy.map(f64::to_bits),
                pinned: row.pinned,
                color_slot: row.color_slot,
                status: row.status,
                oracle_status: row.oracle_status,
                odds_unit: config.odds_unit,
                locale,
            };
            if slot.cache.as_ref() != Some(&next_cache) {
                slot.cache = Some(next_cache);
                {
                    let mut bm = slot.bound_market_id.borrow_mut();
                    if *bm != row.market_id {
                        *bm = row.market_id.clone();
                    }
                }

                slot.checkbox.set_state(
                    window,
                    if row.pinned {
                        CheckState::Checked
                    } else {
                        CheckState::Unchecked
                    },
                    &theme,
                );

                let dot_col = match row.color_slot {
                    Some(cs) => theme.series_color(usize::from(cs)),
                    None => p.text_dim.with_opacity(0.35),
                };
                if slot.last_dot_col != Some(dot_col) {
                    slot.last_dot_col = Some(dot_col);
                    let _ = window.set_visual_style(
                        slot.dot_node,
                        VisualStyle::default()
                            .with_background(dot_col)
                            .with_radius(theme.radius.pill),
                    );
                }

                slot.name_text
                    .sync_styled(window, row.label.clone(), name_ts.clone());

                let status_info = outcome_status_badge(row.status, row.oracle_status, lang);
                match status_info {
                    Some((txt, tone)) => {
                        slot.status_badge.set_content(window, txt, tone, &theme);
                        if !slot.status_shown {
                            slot.status_shown = true;
                            let _ = window.set_layout_style(
                                slot.status_badge.root(),
                                LayoutStyle::default()
                                    .row()
                                    .align_center()
                                    .height(px(18.0))
                                    .padding(LogicalEdges::xy(px(5.0), px(0.0)))
                                    .flex_shrink(0.0),
                            );
                        }
                    }
                    None => {
                        if slot.status_shown {
                            slot.status_shown = false;
                            let _ = window.set_layout_style(
                                slot.status_badge.root(),
                                LayoutStyle::default().display_none(),
                            );
                        }
                    }
                }

                slot.prob_text.sync_styled(
                    window,
                    format_odds(row.eff_prob, config.odds_unit),
                    prob_ts.clone(),
                );
                let (chg_txt, chg_col) = match row.change_24h {
                    Some(d) => (format_delta_pp(d), theme.market_color(d >= 0.0)),
                    None => (SmolStr::new_static("--"), p.text_dim),
                };
                slot.change_text.sync_styled(
                    window,
                    chg_txt,
                    outcome_num_ts(&theme, chg_col, false),
                );
                slot.vol_text.sync_styled(
                    window,
                    row.volume
                        .map_or_else(|| SmolStr::new_static("--"), format_compact_usd),
                    vol_ts.clone(),
                );
                let spr_or_apy = if let Some(sp) = row.spread {
                    format_odds(sp, OddsUnit::Percent)
                } else if let Some(a) = row.apy {
                    format_apy(a)
                } else {
                    SmolStr::new_static("--")
                };
                slot.spread_text
                    .sync_styled(window, spr_or_apy, spr_ts.clone());
            }

            if has_rect && row.raw_prob.is_finite() && row.raw_prob > 0.002 {
                let bar_w = clamp_f32(
                    slot_rect.size.width.0 * clamp_f64(row.eff_prob, 0.0, 1.0) as f32,
                    0.0,
                    slot_rect.size.width.0,
                );
                let bar_y = slot_rect.origin.y.0 + local_y + 1.0;
                let bar_h = (eff_h - 2.0).max(2.0);
                let bar_col = match row.color_slot {
                    Some(cs) => theme.series_color(usize::from(cs)),
                    None => p.accent,
                };
                if slot.last_bar_col != Some(bar_col) {
                    slot.last_bar_col = Some(bar_col);
                    let _ = window.set_visual_style(
                        slot.bar_node,
                        VisualStyle::default()
                            .with_background(bar_col.with_opacity(PROB_BAR_OPACITY)),
                    );
                }
                window.set_motion_rect(slot.bar_node, [slot_rect.origin.x.0, bar_y, bar_w, bar_h]);
                window.set_motion_scalar(slot.bar_node, PropertyKind::Opacity, 1.0);
            } else {
                window.set_motion_rect(slot.bar_node, [0.0; 4]);
                window.set_motion_scalar(slot.bar_node, PropertyKind::Opacity, 0.0);
            }
        }

        self.sync_scrollbar_cached(window, vp_h, total_h, self.scroll_y);
    }

    fn sync_scrollbar_cached(&mut self, window: &mut Window, vp: f32, content: f32, offset: f32) {
        if (self.last_sb_state.0 - vp).abs() <= 0.25
            && (self.last_sb_state.1 - content).abs() <= 0.25
            && (self.last_sb_state.2 - offset).abs() <= 0.25
        {
            return;
        }
        self.last_sb_state = (vp, content, offset);
        self.scrollbar.sync(window, vp, content, offset);
    }

    fn apply_column_visibility(&mut self, window: &mut Window, cols: OutcomeColumns) {
        let _ =
            window.set_layout_style(self.hdr_change.node(), change_col_layout(cols.show_change));
        let _ = window.set_layout_style(self.hdr_vol.node(), vol_col_layout(cols.show_vol));
        let _ = window.set_layout_style(
            self.hdr_spread.node(),
            spread_col_layout(cols.show_spread_apy),
        );
        for slot in &self.slots {
            let _ = window
                .set_layout_style(slot.change_text.node(), change_col_layout(cols.show_change));
            let _ = window.set_layout_style(slot.vol_text.node(), vol_col_layout(cols.show_vol));
            let _ = window.set_layout_style(
                slot.spread_text.node(),
                spread_col_layout(cols.show_spread_apy),
            );
        }
    }

    fn clear_row_slots(&mut self, window: &mut Window) {
        self.pool.clear();
        for slot in &mut self.slots {
            deactivate_outcome_slot(window, slot);
        }
        self.sync_scrollbar_cached(window, 0.0, 0.0, 0.0);
    }
}

fn outcomes_overlay_slot_layout() -> LayoutStyle {
    LayoutStyle::default()
        .absolute()
        .inset_all(px(0.0))
        .column()
        .align_center()
        .justify_center()
}

fn deactivate_outcome_slot(window: &mut Window, slot: &mut OutcomeSlot) {
    if !slot.active {
        return;
    }
    slot.active = false;
    slot.last_y = f32::NAN;
    window.set_motion_scalar(slot.row_node, PropertyKind::Opacity, 0.0);
    window.set_pointer_transparent(slot.row_node, true);
    window.set_a11y_hidden(slot.row_node, true);
    window.set_motion_rect(slot.bar_node, [0.0; 4]);
    window.set_motion_scalar(slot.bar_node, PropertyKind::Opacity, 0.0);
}

fn market_primary_prob(market: &PredictionMarket) -> Option<f64> {
    let leg_ref = primary_leg_of_market(market)?;
    market
        .legs
        .iter()
        .find(|l| l.leg == leg_ref)
        .and_then(|l| l.probability)
        .and_then(|d| d.to_f64())
        .filter(|p| p.is_finite())
        .map(|p| clamp_f64(p, 0.0, 1.0))
}

fn outcome_status_badge(
    status: PredictionMarketStatus,
    oracle: PredictionOracleStatus,
    lang: &LanguageState,
) -> Option<(SmolStr, BadgeTone)> {
    match oracle {
        PredictionOracleStatus::Disputed => Some((
            lang.text("widget.prediction_market.oracle.disputed"),
            BadgeTone::Danger,
        )),
        PredictionOracleStatus::Proposed => Some((
            lang.text("widget.prediction_market.oracle.proposed"),
            BadgeTone::Warning,
        )),
        PredictionOracleStatus::Resolved => Some((
            lang.text("widget.prediction_market.status_resolved"),
            BadgeTone::Neutral,
        )),
        PredictionOracleStatus::Active => match status {
            PredictionMarketStatus::Open => None,
            PredictionMarketStatus::Closed => Some((
                lang.text("widget.prediction_market.status_closed"),
                BadgeTone::Neutral,
            )),
            PredictionMarketStatus::Resolved => Some((
                lang.text("widget.prediction_market.status_resolved"),
                BadgeTone::Neutral,
            )),
        },
    }
}

fn mount_sort_header(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    label: SmolStr,
    style: TextStyle,
    layout: LayoutStyle,
    field: OutcomeSortField,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
) -> NodeId {
    let node = ui.mount_text_styled(parent, label, style, layout);
    ui.set_cursor(node, Cursor::Pointer);
    let a = Rc::clone(actions);
    let d = dispatcher.clone();
    ui.window.on_event(node, EventPhase::Target, move |ev, _| {
        if let RoutedEvent::PointerDown {
            button: PointerButton::Primary,
            ..
        } = ev.event
        {
            push_action(&a, &d, ViewAction::OutcomesSortBy(field));
            return Propagation::Stop;
        }
        Propagation::Continue
    });
    node
}

fn opt_f64_desc(a: Option<f64>, b: Option<f64>) -> std::cmp::Ordering {
    match (a, b) {
        (Some(va), Some(vb)) => vb.total_cmp(&va),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    }
}

fn opt_f64_asc(a: Option<f64>, b: Option<f64>) -> std::cmp::Ordering {
    match (a, b) {
        (Some(va), Some(vb)) => va.total_cmp(&vb),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    }
}

fn outcomes_header_layout() -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .height(px(OUTCOMES_HEADER_H_PX))
        .flex_shrink(0.0)
        .padding(LogicalEdges::xy(px(8.0), px(0.0)))
        .align_center()
        .gap(px(4.0), px(0.0))
        .overflow_hidden()
}

fn outcomes_row_layout(h: f32) -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .absolute()
        .inset_xy(px(0.0), px(0.0))
        .width_percent(1.0)
        .height(px(h))
        .padding(LogicalEdges::xy(px(8.0), px(0.0)))
        .align_center()
        .gap(px(4.0), px(0.0))
        .overflow_hidden()
}

fn pin_col_layout() -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .width(px(30.0))
        .align_center()
        .gap(px(4.0), px(0.0))
        .flex_shrink(0.0)
}

fn name_col_layout() -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .flex_grow(1.0)
        .flex_basis(px(0.0))
        .min_width(px(72.0))
        .align_center()
        .gap(px(4.0), px(0.0))
        .overflow_hidden()
}

fn prob_col_layout() -> LayoutStyle {
    LayoutStyle::default()
        .width(px(54.0))
        .flex_shrink(0.0)
        .overflow_hidden()
}

fn change_col_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .width(px(54.0))
        .flex_shrink(0.0)
        .overflow_hidden();
    if shown { base } else { base.display_none() }
}

fn vol_col_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .width(px(58.0))
        .flex_shrink(0.0)
        .overflow_hidden();
    if shown { base } else { base.display_none() }
}

fn spread_col_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .width(px(52.0))
        .flex_shrink(0.0)
        .overflow_hidden();
    if shown { base } else { base.display_none() }
}

fn apply_outcome_row_style(window: &mut Window, row_node: NodeId, theme: &Theme, focused: bool) {
    let p = theme.palette;
    let (rest_bg, hover_bg, press_bg) = if focused {
        (p.accent_soft, p.accent_soft_hover, p.accent_soft_press)
    } else {
        (Color::TRANSPARENT, p.hover_veil, p.active_veil)
    };
    let _ = window.set_visual_style(
        row_node,
        VisualStyle::default()
            .with_background(rest_bg)
            .with_radius(theme.radius.base),
    );
    window.set_state_style(
        row_node,
        NodeStateStyle::default()
            .with_rest(StateStyleTarget {
                fill: Some(rest_bg),
                ..Default::default()
            })
            .with_hover(StateStyleTarget {
                fill: Some(hover_bg),
                ..Default::default()
            })
            .with_pressed(StateStyleTarget {
                fill: Some(press_bg),
                ..Default::default()
            })
            .with_durations(theme.motion.hover_duration_s, theme.motion.press_duration_s),
    );
}

fn header_ts(theme: &Theme, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Meta, theme.palette.text_muted);
    ts.align = align;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

fn outcome_name_ts(theme: &Theme) -> TextStyle {
    let mut ts = theme.text_style(TextRole::CompactLabel, theme.palette.text_primary);
    ts.align = TextAlign::Start;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

fn outcome_num_ts(theme: &Theme, color: Color, bold: bool) -> TextStyle {
    let mut ts = theme.text_style(TextRole::NumericCompact, color);
    if bold {
        ts.font_weight = 600;
    }
    ts.align = TextAlign::End;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

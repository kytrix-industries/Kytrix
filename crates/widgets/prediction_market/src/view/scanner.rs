use std::{
    cell::{Cell, RefCell},
    hash::{Hash, Hasher},
    rc::Rc,
};

use ahash::AHasher;
use market_model::{
    error::VenueLoadState,
    prediction::{PredictionEventRef, PredictionEventsSort, PredictionOracleStatus},
    venue::VenueId,
};
use smol_str::{SmolStr, format_smolstr};
use ui::{
    animation::PropertyKind,
    app::{LocalLayer, Window},
    color::Color,
    controls::{
        button::{Button, ButtonTone},
        feedback::{Badge, BadgeHandle, BadgeTone, BrandLoader},
        scrollbar::{OverlayScrollbar, OverlayScrollbarHandle},
        virtual_list::KeyedSlotPool,
    },
    event::{Modifiers, PointerButton},
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        surface::EmptyState,
    },
    math::{LogicalEdges, LogicalRect, clamp_f32, px},
    runtime::types::Dispatcher,
    style::{Cursor, LayoutStyle, NodeStateStyle, StateStyleTarget, VisualStyle},
    text::shaper::{TextAlign, TextOverflow, TextStyle, TextWrap},
    theme::{ControlSize, IconSize, SurfaceRole, TextRole, Theme},
    tree::NodeId,
};
use widget::{
    pane::chrome::venue_brand_icon,
    services::{LanguageState, VenueStateTracker},
};

use crate::{
    config::{OddsUnit, PREDICTION_VENUES, ScannerFilterConfig},
    math::{format_compact_usd, format_countdown_localized, format_delta_pp, format_odds},
    quant::format_apy,
    store::{ScannerStore, TranslationCache, VenueScannerStatus},
    view::{
        actions::{ActionSink, ViewAction, push_action, record_scanner_mount},
        text_sync::{
            FixedBoxText, MAX_VIRTUAL_POOL_SLOTS, compute_visible_pool_count, effective_row_height,
        },
    },
};

const SCANNER_ROW_H_PX: f32 = 34.0;
const SCANNER_HEADER_H_PX: f32 = 24.0;
const DOUBLE_CLICK_S: f64 = 0.35;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ScannerColumns {
    show_change: bool,
    show_vol: bool,
    show_ends: bool,
    show_liq: bool,
    show_spread: bool,
    show_apy: bool,
}

impl ScannerColumns {
    fn from_width(w: f32) -> Self {
        Self {
            show_change: w >= 440.0,
            show_vol: w >= 540.0,
            show_ends: w >= 640.0,
            show_liq: w >= 720.0,
            show_spread: w >= 810.0,
            show_apy: w >= 900.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct VenueBannerSig {
    states: [(VenueId, u8, bool); 3],
    filter_venue: Option<VenueId>,
    locale: i18n::locale::Locale,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ScannerEmptyKind {
    None,
    Loading,
    AllDisconnected,
    AllFailed(SmolStr),
    NoMatches,
}

struct ScannerRowSlot {
    row_node: NodeId,
    event_cell: NodeId,
    venue_icon: NodeId,
    title_text: FixedBoxText,
    oracle_badge: BadgeHandle,
    oracle_shown: bool,
    prob_text: FixedBoxText,
    change_text: FixedBoxText,
    vol_text: FixedBoxText,
    ends_text: FixedBoxText,
    liq_text: FixedBoxText,
    spread_text: FixedBoxText,
    apy_text: FixedBoxText,
    bound_event: Rc<RefCell<Option<(PredictionEventRef, SmolStr)>>>,
    last_click_s: Rc<Cell<f64>>,
    active: bool,
    last_y: f32,
}

pub struct ScannerView {
    root: NodeId,
    cta_banner_slot: NodeId,
    last_banner_sig: Option<VenueBannerSig>,
    hdr_event: FixedBoxText,
    hdr_prob: FixedBoxText,
    hdr_change: FixedBoxText,
    hdr_vol: FixedBoxText,
    hdr_ends: FixedBoxText,
    hdr_liq: FixedBoxText,
    hdr_spread: FixedBoxText,
    hdr_apy: FixedBoxText,
    list_slot: NodeId,
    rows_layer: NodeId,
    empty_slot: NodeId,
    last_empty: Option<ScannerEmptyKind>,
    slots: Vec<ScannerRowSlot>,
    pool: KeyedSlotPool<u64>,
    scrollbar: OverlayScrollbarHandle,
    last_sb_state: (f32, f32, f32),
    scroll_y: f32,
    row_h_cell: Rc<Cell<f32>>,
    is_linked_follow: Rc<Cell<bool>>,
    last_cols: ScannerColumns,
    last_rect: LogicalRect,
    actions: ActionSink,
    dispatcher: Dispatcher,
}

impl ScannerView {
    pub(crate) fn mount(
        parent: NodeId,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        actions: ActionSink,
        dispatcher: Dispatcher,
    ) -> Self {
        record_scanner_mount();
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

        let cta_banner_slot = ui.mount_box(
            root,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );

        let hdr_row = ui.mount_box(root, scanner_header_layout(), VisualStyle::default());
        let h_start = header_ts(&theme, TextAlign::Start);
        let h_end = header_ts(&theme, TextAlign::End);

        let ev_lbl = lang.text("widget.prediction_market.scanner.col_market");
        let pr_lbl = lang.text("widget.prediction_market.outcomes_prob");
        let ch_lbl = lang.text("widget.prediction_market.scanner.change_24h");
        let vo_lbl = lang.text("widget.prediction_market.volume_24h");
        let en_lbl = lang.text("widget.prediction_market.scanner.sort_end_time");
        let lq_lbl = lang.text("widget.prediction_market.liquidity");
        let sp_lbl = lang.text("widget.prediction_market.scanner.spread");
        let ap_lbl = lang.text("widget.prediction_market.scanner.implied_apy");

        let he = ui.mount_text_styled(hdr_row, ev_lbl.clone(), h_start.clone(), event_col_layout());
        let hp = ui.mount_text_styled(hdr_row, pr_lbl.clone(), h_end.clone(), prob_col_layout());
        let hc = mount_sort_hdr(
            ui,
            hdr_row,
            ch_lbl.clone(),
            h_end.clone(),
            change_col_layout(true),
            PredictionEventsSort::Change24h,
            &actions,
            &dispatcher,
        );
        let hv = mount_sort_hdr(
            ui,
            hdr_row,
            vo_lbl.clone(),
            h_end.clone(),
            vol_col_layout(true),
            PredictionEventsSort::Volume24h,
            &actions,
            &dispatcher,
        );
        let hen = mount_sort_hdr(
            ui,
            hdr_row,
            en_lbl.clone(),
            h_end.clone(),
            ends_col_layout(true),
            PredictionEventsSort::EndTime,
            &actions,
            &dispatcher,
        );
        let hl = mount_sort_hdr(
            ui,
            hdr_row,
            lq_lbl.clone(),
            h_end.clone(),
            liq_col_layout(true),
            PredictionEventsSort::Liquidity,
            &actions,
            &dispatcher,
        );
        let hs = mount_sort_hdr(
            ui,
            hdr_row,
            sp_lbl.clone(),
            h_end.clone(),
            spread_col_layout(true),
            PredictionEventsSort::Spread,
            &actions,
            &dispatcher,
        );
        let ha = mount_sort_hdr(
            ui,
            hdr_row,
            ap_lbl.clone(),
            h_end.clone(),
            apy_col_layout(true),
            PredictionEventsSort::ImpliedApy,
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

        let prev_size = Rc::new(Cell::new((0.0f32, 0.0f32)));
        let a_lay = Rc::clone(&actions);
        let d_lay = dispatcher.clone();
        ui.window.on_layout_change(list_slot, move |geom, _| {
            let w = geom.world_rect.size.width.0;
            let h = geom.world_rect.size.height.0;
            if w.is_finite() && h.is_finite() && w > 1.0 && h > 1.0 {
                let (pw, ph) = prev_size.get();
                if (w - pw).abs() > 0.5 || (h - ph).abs() > 0.5 {
                    prev_size.set((w, h));
                    push_action(&a_lay, &d_lay, ViewAction::ScannerListResized);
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
                    push_action(&a_sc_t, &d_sc_t, ViewAction::ScannerScrollBy(delta_y));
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
                    push_action(&a_sc_b, &d_sc_b, ViewAction::ScannerScrollBy(delta_y));
                    return Propagation::Stop;
                }
                Propagation::Continue
            });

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

        let eff_h = effective_row_height(SCANNER_ROW_H_PX, ui.window.scale().value());
        let row_h_cell = Rc::new(Cell::new(eff_h));
        let a_sb = Rc::clone(&actions);
        let d_sb = dispatcher.clone();
        let scrollbar = OverlayScrollbar::vertical().mount(ui, list_slot, move |next_off| {
            push_action(&a_sb, &d_sb, ViewAction::ScannerSetScroll(next_off));
        });

        let is_linked_follow = Rc::new(Cell::new(false));

        Self {
            root,
            cta_banner_slot,
            last_banner_sig: None,
            hdr_event: FixedBoxText::new(he, ev_lbl, &h_start),
            hdr_prob: FixedBoxText::new(hp, pr_lbl, &h_end),
            hdr_change: FixedBoxText::new(hc, ch_lbl, &h_end),
            hdr_vol: FixedBoxText::new(hv, vo_lbl, &h_end),
            hdr_ends: FixedBoxText::new(hen, en_lbl, &h_end),
            hdr_liq: FixedBoxText::new(hl, lq_lbl, &h_end),
            hdr_spread: FixedBoxText::new(hs, sp_lbl, &h_end),
            hdr_apy: FixedBoxText::new(ha, ap_lbl, &h_end),
            list_slot,
            rows_layer,
            empty_slot,
            last_empty: None,
            slots: Vec::new(),
            pool: KeyedSlotPool::with_capacity(0),
            scrollbar,
            last_sb_state: (f32::NAN, f32::NAN, f32::NAN),
            scroll_y: 0.0,
            row_h_cell,
            is_linked_follow,
            last_cols: ScannerColumns {
                show_change: true,
                show_vol: true,
                show_ends: true,
                show_liq: true,
                show_spread: true,
                show_apy: true,
            },
            last_rect: LogicalRect::ZERO,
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
        let title_ts = title_ts(&theme);
        let prob_ts = num_ts(&theme, p.text_primary, true);
        let muted_ts = num_ts(&theme, p.text_secondary, false);

        while self.slots.len() < target {
            let bound_event: Rc<RefCell<Option<(PredictionEventRef, SmolStr)>>> =
                Rc::new(RefCell::new(None));
            let last_click_s = Rc::new(Cell::new(-10.0f64));

            let row_node = ui.mount_surface(
                self.rows_layer,
                SurfaceRole::FlatRow,
                scanner_row_layout(SCANNER_ROW_H_PX),
            );
            ui.set_cursor(row_node, Cursor::Pointer);
            ui.window.set_state_style(
                row_node,
                NodeStateStyle::default()
                    .with_rest(StateStyleTarget {
                        fill: Some(Color::TRANSPARENT),
                        ..Default::default()
                    })
                    .with_hover(StateStyleTarget {
                        fill: Some(p.hover_veil),
                        ..Default::default()
                    })
                    .with_pressed(StateStyleTarget {
                        fill: Some(p.active_veil),
                        ..Default::default()
                    })
                    .with_durations(theme.motion.hover_duration_s, theme.motion.press_duration_s),
            );
            ui.window
                .set_motion_scalar(row_node, PropertyKind::Opacity, 0.0);
            ui.window.set_pointer_transparent(row_node, true);
            ui.set_a11y_hidden(row_node, true);

            let be = Rc::clone(&bound_event);
            let lc = Rc::clone(&last_click_s);
            let linked = Rc::clone(&self.is_linked_follow);
            let a_row = Rc::clone(&self.actions);
            let d_row = self.dispatcher.clone();
            ui.window
                .on_event(row_node, EventPhase::Target, move |ev, win| {
                    match ev.event {
                        RoutedEvent::PointerDown {
                            button: PointerButton::Middle,
                            ..
                        } => {
                            if let Some((event, _)) = be.borrow().clone() {
                                push_action(
                                    &a_row,
                                    &d_row,
                                    ViewAction::ScannerOpenEvent {
                                        event,
                                        new_tab: true,
                                        force_local: false,
                                    },
                                );
                            }
                            Propagation::Stop
                        }
                        RoutedEvent::PointerDown {
                            button: PointerButton::Primary,
                            modifiers,
                            ..
                        } => {
                            if let Some((event, _)) = be.borrow().clone() {
                                if modifiers.contains(Modifiers::CTRL)
                                    || modifiers.contains(Modifiers::META)
                                {
                                    push_action(
                                        &a_row,
                                        &d_row,
                                        ViewAction::ScannerOpenEvent {
                                            event,
                                            new_tab: true,
                                            force_local: false,
                                        },
                                    );
                                } else {
                                    let now_s = win.clock_s();
                                    let prev_s = lc.replace(now_s);
                                    let is_dbl = now_s - prev_s <= DOUBLE_CLICK_S;
                                    if is_dbl {
                                        lc.set(-10.0);
                                    }
                                    let force_local = !linked.get() || is_dbl;
                                    push_action(
                                        &a_row,
                                        &d_row,
                                        ViewAction::ScannerOpenEvent {
                                            event,
                                            new_tab: false,
                                            force_local,
                                        },
                                    );
                                }
                            }
                            Propagation::Stop
                        }
                        _ => Propagation::Continue,
                    }
                });

            let event_cell = ui.mount_box(row_node, event_col_layout(), VisualStyle::default());
            ui.window.set_pointer_transparent(event_cell, true);
            let venue_icon = Icon::new(IconName::BrandPolymarket)
                .icon_size(IconSize::Xs)
                .color(p.text_secondary)
                .mount(ui, event_cell);
            ui.window.set_pointer_transparent(venue_icon, true);
            let title_n = ui.mount_text_styled(
                event_cell,
                SmolStr::new_static(""),
                title_ts.clone(),
                LayoutStyle::default()
                    .flex_grow(1.0)
                    .flex_shrink(1.0)
                    .min_width(px(0.0))
                    .overflow_hidden(),
            );
            ui.window.set_pointer_transparent(title_n, true);
            let oracle_badge = Badge::new("")
                .tone(BadgeTone::Warning)
                .mount(ui, event_cell);
            let _ = ui
                .window
                .set_layout_style(oracle_badge.root(), LayoutStyle::default().display_none());
            ui.window.set_pointer_transparent(oracle_badge.root(), true);

            let pn = ui.mount_text_styled(
                row_node,
                SmolStr::new_static(""),
                prob_ts.clone(),
                prob_col_layout(),
            );
            let cn = ui.mount_text_styled(
                row_node,
                SmolStr::new_static(""),
                muted_ts.clone(),
                change_col_layout(cols.show_change),
            );
            let vn = ui.mount_text_styled(
                row_node,
                SmolStr::new_static(""),
                muted_ts.clone(),
                vol_col_layout(cols.show_vol),
            );
            let en = ui.mount_text_styled(
                row_node,
                SmolStr::new_static(""),
                muted_ts.clone(),
                ends_col_layout(cols.show_ends),
            );
            let ln = ui.mount_text_styled(
                row_node,
                SmolStr::new_static(""),
                muted_ts.clone(),
                liq_col_layout(cols.show_liq),
            );
            let sn = ui.mount_text_styled(
                row_node,
                SmolStr::new_static(""),
                muted_ts.clone(),
                spread_col_layout(cols.show_spread),
            );
            let an = ui.mount_text_styled(
                row_node,
                SmolStr::new_static(""),
                muted_ts.clone(),
                apy_col_layout(cols.show_apy),
            );
            for cell_n in [pn, cn, vn, en, ln, sn, an] {
                ui.window.set_pointer_transparent(cell_n, true);
            }

            self.slots.push(ScannerRowSlot {
                row_node,
                event_cell,
                venue_icon,
                title_text: FixedBoxText::new(title_n, SmolStr::new_static(""), &title_ts),
                oracle_badge,
                oracle_shown: false,
                prob_text: FixedBoxText::new(pn, SmolStr::new_static(""), &prob_ts),
                change_text: FixedBoxText::new(cn, SmolStr::new_static(""), &muted_ts),
                vol_text: FixedBoxText::new(vn, SmolStr::new_static(""), &muted_ts),
                ends_text: FixedBoxText::new(en, SmolStr::new_static(""), &muted_ts),
                liq_text: FixedBoxText::new(ln, SmolStr::new_static(""), &muted_ts),
                spread_text: FixedBoxText::new(sn, SmolStr::new_static(""), &muted_ts),
                apy_text: FixedBoxText::new(an, SmolStr::new_static(""), &muted_ts),
                bound_event,
                last_click_s,
                active: false,
                last_y: f32::NAN,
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

    pub fn set_linked_follow(&self, linked: bool) {
        self.is_linked_follow.set(linked);
    }

    pub fn visible_headers(&self) -> Vec<NodeId> {
        let mut out = vec![self.hdr_event.node(), self.hdr_prob.node()];
        if self.last_cols.show_change {
            out.push(self.hdr_change.node());
        }
        if self.last_cols.show_vol {
            out.push(self.hdr_vol.node());
        }
        if self.last_cols.show_ends {
            out.push(self.hdr_ends.node());
        }
        if self.last_cols.show_liq {
            out.push(self.hdr_liq.node());
        }
        if self.last_cols.show_spread {
            out.push(self.hdr_spread.node());
        }
        if self.last_cols.show_apy {
            out.push(self.hdr_apy.node());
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
                let mut cells = vec![s.event_cell, s.prob_text.node()];
                if self.last_cols.show_change {
                    cells.push(s.change_text.node());
                }
                if self.last_cols.show_vol {
                    cells.push(s.vol_text.node());
                }
                if self.last_cols.show_ends {
                    cells.push(s.ends_text.node());
                }
                if self.last_cols.show_liq {
                    cells.push(s.liq_text.node());
                }
                if self.last_cols.show_spread {
                    cells.push(s.spread_text.node());
                }
                if self.last_cols.show_apy {
                    cells.push(s.apy_text.node());
                }
                Some(cells)
            })
            .collect()
    }

    pub fn first_visible_row(&self) -> Option<NodeId> {
        let b = self.pool.bindings().first()?;
        let s = self.slots.get(b.slot)?;
        s.active.then_some(s.row_node)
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

    pub fn visible_row_range(&self, window: &Window, total_rows: usize) -> std::ops::Range<usize> {
        if total_rows == 0 {
            return 0..0;
        }
        let eff_h = effective_row_height(SCANNER_ROW_H_PX, window.scale().value()).max(1.0);
        let vp_h = window
            .node_screen_rect(self.list_slot)
            .size
            .height
            .0
            .max(0.0);
        let total_h = total_rows as f32 * eff_h;
        let max_scroll = (total_h - vp_h).max(0.0);
        let clamped_scroll = clamp_f32(self.scroll_y, 0.0, max_scroll);
        let first_idx = ((clamped_scroll / eff_h).floor().max(0.0) as usize).min(total_rows);
        let vis_count = compute_visible_pool_count(vp_h, eff_h, 2, 16);
        let end_idx = (first_idx + vis_count).min(total_rows);
        first_idx..end_idx
    }

    pub fn suspend_loading(&mut self, window: &mut Window) {
        if matches!(self.last_empty, Some(ScannerEmptyKind::Loading)) {
            self.last_empty = None;
            window.clear_children(self.empty_slot);
            let _ = window.set_layout_style(self.empty_slot, LayoutStyle::default().display_none());
        }
    }

    pub fn apply_theme_or_locale(&mut self, ui: &mut UiContext<'_>, lang: &LanguageState) {
        let theme = ui.theme.clone();
        self.scrollbar.sync_theme(ui.window, &theme);
        self.last_banner_sig = None;
        if self.last_empty.take().is_some() {
            ui.window.clear_children(self.empty_slot);
            let _ = ui
                .window
                .set_layout_style(self.empty_slot, LayoutStyle::default().display_none());
        }
        let h_start = header_ts(&theme, TextAlign::Start);
        let h_end = header_ts(&theme, TextAlign::End);
        self.hdr_event.invalidate_style();
        self.hdr_prob.invalidate_style();
        self.hdr_change.invalidate_style();
        self.hdr_vol.invalidate_style();
        self.hdr_ends.invalidate_style();
        self.hdr_liq.invalidate_style();
        self.hdr_spread.invalidate_style();
        self.hdr_apy.invalidate_style();
        self.hdr_event.sync_styled(
            ui.window,
            lang.text("widget.prediction_market.scanner.col_market"),
            h_start,
        );
        self.hdr_prob.sync_styled(
            ui.window,
            lang.text("widget.prediction_market.outcomes_prob"),
            h_end.clone(),
        );
        self.hdr_change.sync_styled(
            ui.window,
            lang.text("widget.prediction_market.scanner.change_24h"),
            h_end.clone(),
        );
        self.hdr_vol.sync_styled(
            ui.window,
            lang.text("widget.prediction_market.volume_24h"),
            h_end.clone(),
        );
        self.hdr_ends.sync_styled(
            ui.window,
            lang.text("widget.prediction_market.scanner.sort_end_time"),
            h_end.clone(),
        );
        self.hdr_liq.sync_styled(
            ui.window,
            lang.text("widget.prediction_market.liquidity"),
            h_end.clone(),
        );
        self.hdr_spread.sync_styled(
            ui.window,
            lang.text("widget.prediction_market.scanner.spread"),
            h_end.clone(),
        );
        self.hdr_apy.sync_styled(
            ui.window,
            lang.text("widget.prediction_market.scanner.implied_apy"),
            h_end,
        );
        for s in &mut self.slots {
            s.title_text.invalidate_style();
            s.prob_text.invalidate_style();
            s.change_text.invalidate_style();
            s.vol_text.invalidate_style();
            s.ends_text.invalidate_style();
            s.liq_text.invalidate_style();
            s.spread_text.invalidate_style();
            s.apy_text.invalidate_style();
        }
    }

    pub fn sync(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        scanner: &ScannerStore,
        filter: &ScannerFilterConfig,
        venue_states: &VenueStateTracker,
        translations: &TranslationCache,
        now_ms: i64,
    ) {
        self.sync_venue_cta_banner(ui, lang, filter, venue_states);

        let slot_rect = ui.window.node_screen_rect(self.list_slot);
        self.last_rect = slot_rect;
        let cols = ScannerColumns::from_width(if slot_rect.size.width.0 > 1.0 {
            slot_rect.size.width.0
        } else {
            900.0
        });
        if cols != self.last_cols {
            self.last_cols = cols;
            self.apply_column_visibility(ui.window, cols);
        }

        let total_rows = scanner.visible_len();
        if total_rows == 0 {
            self.pool.clear();
            for s in &mut self.slots {
                deactivate_scanner_slot(ui.window, s);
            }
            self.sync_scrollbar_cached(ui.window, 0.0, 0.0, 0.0);
            let any_loading = PREDICTION_VENUES.iter().any(|&v| {
                filter.matches_venue(v)
                    && (matches!(scanner.venue_status(v), VenueScannerStatus::Loading)
                        || matches!(venue_states.venue_state(v), VenueLoadState::Loading))
            });
            let all_disc = PREDICTION_VENUES
                .iter()
                .filter(|&&v| filter.matches_venue(v))
                .all(|&v| !venue_states.is_loaded(v));
            let mut loaded_count = 0usize;
            let mut failed_count = 0usize;
            let mut first_err: Option<SmolStr> = None;
            for &v in &PREDICTION_VENUES {
                if !filter.matches_venue(v) || !venue_states.is_loaded(v) {
                    continue;
                }
                loaded_count += 1;
                if let VenueScannerStatus::Error(err) = scanner.venue_status(v) {
                    failed_count += 1;
                    if first_err.is_none() {
                        first_err = Some(err.clone());
                    }
                }
            }
            let has_in_scope_entries = scanner
                .entries()
                .iter()
                .any(|e| filter.matches_venue(e.card.event.route.venue));
            let all_failed_err =
                if loaded_count > 0 && failed_count == loaded_count && !has_in_scope_entries {
                    first_err
                } else {
                    None
                };
            let kind = if any_loading {
                ScannerEmptyKind::Loading
            } else if all_disc {
                ScannerEmptyKind::AllDisconnected
            } else if let Some(err) = all_failed_err {
                ScannerEmptyKind::AllFailed(err)
            } else {
                ScannerEmptyKind::NoMatches
            };
            self.sync_empty_state(ui, lang, kind, venue_states);
            return;
        }

        self.sync_empty_state(ui, lang, ScannerEmptyKind::None, venue_states);

        let eff_h = effective_row_height(SCANNER_ROW_H_PX, ui.window.scale().value());
        self.row_h_cell.set(eff_h);
        let vp_h = slot_rect.size.height.0.max(0.0);
        let total_h = total_rows as f32 * eff_h;
        let max_scroll = (total_h - vp_h).max(0.0);
        self.scroll_y = clamp_f32(self.scroll_y, 0.0, max_scroll);

        let first_idx = ((self.scroll_y / eff_h).floor().max(0.0) as usize).min(total_rows);
        let vis_count = compute_visible_pool_count(vp_h, eff_h, 2, 16);
        let end_idx = (first_idx + vis_count).min(total_rows);
        self.ensure_slots(ui, total_rows.min(vis_count));

        self.pool.reconcile((first_idx..end_idx).filter_map(|ri| {
            scanner
                .visible_entry(ri)
                .map(|e| hash_event_key(&e.card.event))
        }));

        for &vac in self.pool.vacated() {
            deactivate_scanner_slot(ui.window, &mut self.slots[vac]);
        }

        let theme = ui.theme.clone();
        let p = theme.palette;
        let locale = lang.current();
        let title_style = title_ts(&theme);
        let prob_style = num_ts(&theme, p.text_primary, true);
        let vol_style = num_ts(&theme, p.text_secondary, false);
        let muted_style = num_ts(&theme, p.text_muted, false);

        let bindings_len = self.pool.bindings().len();
        for bi in 0..bindings_len {
            let binding = self.pool.bindings()[bi];
            let row_idx = first_idx + binding.visible_index;
            let Some(entry) = scanner.visible_entry(row_idx) else {
                continue;
            };
            let card = &entry.card;
            let slot = &mut self.slots[binding.slot];
            let local_y = row_idx as f32 * eff_h - self.scroll_y;

            if !slot.active || (slot.last_y - local_y).abs() > 0.05 {
                ui.window
                    .set_motion_scalar(slot.row_node, PropertyKind::TranslateY, local_y);
                slot.last_y = local_y;
            }
            if !slot.active {
                slot.active = true;
                ui.window
                    .set_motion_scalar(slot.row_node, PropertyKind::Opacity, 1.0);
                ui.window.set_pointer_transparent(slot.row_node, false);
                ui.window.set_a11y_hidden(slot.row_node, false);
            }

            let title = if filter.ai_translate_enabled {
                let key = format_smolstr!("ev:{}", card.event.event_id);
                translations
                    .get(locale, key.as_str())
                    .map(SmolStr::new)
                    .unwrap_or_else(|| card.title.clone())
            } else {
                card.title.clone()
            };
            {
                let mut bound = slot.bound_event.borrow_mut();
                if bound.as_ref().is_none_or(|(ev, _)| ev != &card.event) {
                    *bound = Some((card.event.clone(), card.title.clone()));
                    slot.last_click_s.set(-10.0);
                }
            }

            Icon::new(venue_brand_icon(card.event.route.venue))
                .icon_size(IconSize::Xs)
                .color(p.text_secondary)
                .update_node(ui.window, slot.venue_icon, p.text_secondary);

            slot.title_text
                .sync_styled(ui.window, title, title_style.clone());

            let oracle_info = match card.oracle_status {
                PredictionOracleStatus::Disputed => Some((
                    lang.text("widget.prediction_market.oracle.disputed"),
                    BadgeTone::Danger,
                )),
                PredictionOracleStatus::Proposed => Some((
                    lang.text("widget.prediction_market.oracle.proposed"),
                    BadgeTone::Warning,
                )),
                PredictionOracleStatus::Resolved => Some((
                    lang.text("widget.prediction_market.oracle.resolved"),
                    BadgeTone::Neutral,
                )),
                PredictionOracleStatus::Active => None,
            };
            match oracle_info {
                Some((lbl, tone)) => {
                    slot.oracle_badge.set_content(ui.window, lbl, tone, &theme);
                    if !slot.oracle_shown {
                        slot.oracle_shown = true;
                        let _ = ui.window.set_layout_style(
                            slot.oracle_badge.root(),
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
                    if slot.oracle_shown {
                        slot.oracle_shown = false;
                        let _ = ui.window.set_layout_style(
                            slot.oracle_badge.root(),
                            LayoutStyle::default().display_none(),
                        );
                    }
                }
            }

            let prob_txt = entry.top_prob.map_or_else(
                || SmolStr::new_static("--"),
                |pr| format_odds(pr, OddsUnit::Percent),
            );
            slot.prob_text
                .sync_styled(ui.window, prob_txt, prob_style.clone());

            let raw_chg = card
                .change_24h
                .and_then(|d| rust_decimal::prelude::ToPrimitive::to_f64(&d))
                .filter(|v| v.is_finite());
            let (chg_txt, chg_col) = match raw_chg {
                Some(d) => (format_delta_pp(d), theme.market_color(d >= 0.0)),
                None => (SmolStr::new_static("--"), p.text_dim),
            };
            slot.change_text
                .sync_styled(ui.window, chg_txt, num_ts(&theme, chg_col, false));

            slot.vol_text.sync_styled(
                ui.window,
                format_compact_usd(entry.volume_24h_key),
                vol_style.clone(),
            );
            let ends_txt = match entry.end_time_ms {
                Some(end_ms) => format_countdown_localized(now_ms, end_ms, lang),
                None => SmolStr::new_static("--"),
            };
            slot.ends_text
                .sync_styled(ui.window, ends_txt, muted_style.clone());
            slot.liq_text.sync_styled(
                ui.window,
                format_compact_usd(entry.liquidity_key),
                muted_style.clone(),
            );
            let spr_txt = if entry.spread_key.is_finite() {
                format_odds(entry.spread_key, OddsUnit::Percent)
            } else {
                SmolStr::new_static("--")
            };
            slot.spread_text
                .sync_styled(ui.window, spr_txt, muted_style.clone());
            let apy_col = if entry.carry_eligible {
                p.accent
            } else {
                p.text_muted
            };
            slot.apy_text.sync_styled(
                ui.window,
                format_apy(entry.implied_apy_key),
                num_ts(&theme, apy_col, false),
            );
        }

        self.sync_scrollbar_cached(ui.window, vp_h, total_h, self.scroll_y);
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

    fn sync_venue_cta_banner(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        filter: &ScannerFilterConfig,
        venue_states: &VenueStateTracker,
    ) {
        let states = [
            venue_state_code(VenueId::Polymarket, venue_states),
            venue_state_code(VenueId::Kalshi, venue_states),
            venue_state_code(VenueId::Hyperliquid, venue_states),
        ];
        let sig = VenueBannerSig {
            states,
            filter_venue: filter.venue_filter,
            locale: lang.current(),
        };
        if self.last_banner_sig.as_ref() == Some(&sig) {
            return;
        }
        self.last_banner_sig = Some(sig);
        ui.clear_children(self.cta_banner_slot);

        let disconnected: Vec<(VenueId, bool)> = PREDICTION_VENUES
            .iter()
            .copied()
            .filter(|&v| filter.matches_venue(v) && !venue_states.is_loaded(v))
            .map(|v| (v, venue_states.needs_credentials(v)))
            .collect();

        let all_disc = PREDICTION_VENUES
            .iter()
            .filter(|&&v| filter.matches_venue(v))
            .all(|&v| !venue_states.is_loaded(v));

        if disconnected.is_empty() || all_disc {
            let _ = ui
                .window
                .set_layout_style(self.cta_banner_slot, LayoutStyle::default().display_none());
            return;
        }

        let sp = ui.theme.spacing;
        let p = ui.theme.palette;
        let _ = ui.window.set_layout_style(
            self.cta_banner_slot,
            LayoutStyle::default()
                .row()
                .wrap()
                .width_percent(1.0)
                .padding(LogicalEdges::xy(sp.sm, sp.xs))
                .align_center()
                .gap(sp.xs, sp.xs)
                .flex_shrink(0.0),
        );

        for (venue, needs_creds) in disconnected {
            let v_name = lang.text(venue.display_name_key());
            let is_loading = matches!(venue_states.venue_state(venue), VenueLoadState::Loading);
            if needs_creds && venue == VenueId::Kalshi {
                ui.mount_text(
                    self.cta_banner_slot,
                    lang.text("widget.prediction_market.scanner.kalshi_credentials_hint"),
                    TextRole::Meta,
                    p.text_muted,
                    LayoutStyle::default().flex_shrink(1.0),
                );
                let a = Rc::clone(&self.actions);
                let d = self.dispatcher.clone();
                Button::new(lang.text("widget.prediction_market.scanner.configure_credentials"))
                    .tone(ButtonTone::Primary)
                    .size(ControlSize::Xs)
                    .leading_icon(IconName::Lock)
                    .mount_with(ui, self.cta_banner_slot, move || {
                        push_action(&a, &d, ViewAction::ScannerConfigureCredentials(venue));
                    });
            } else {
                let lbl = if is_loading {
                    lang.translate()
                        .try_format(
                            "widget.prediction_market.scanner.connecting_venue",
                            &[("venue", &v_name)],
                        )
                        .unwrap_or(v_name)
                } else {
                    lang.translate()
                        .try_format(
                            "widget.prediction_market.scanner.connect_venue",
                            &[("venue", &v_name)],
                        )
                        .unwrap_or(v_name)
                };
                let a = Rc::clone(&self.actions);
                let d = self.dispatcher.clone();
                Button::new(lbl)
                    .tone(ButtonTone::Default)
                    .size(ControlSize::Xs)
                    .leading_icon(venue_brand_icon(venue))
                    .loading(is_loading)
                    .mount_with(ui, self.cta_banner_slot, move || {
                        if needs_creds {
                            push_action(&a, &d, ViewAction::ScannerConfigureCredentials(venue));
                        } else {
                            push_action(&a, &d, ViewAction::ScannerConnectVenue(venue));
                        }
                    });
            }
        }
    }

    fn sync_empty_state(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        kind: ScannerEmptyKind,
        venue_states: &VenueStateTracker,
    ) {
        if self.last_empty.as_ref() == Some(&kind) {
            return;
        }
        self.last_empty = Some(kind.clone());
        ui.clear_children(self.empty_slot);
        match kind {
            ScannerEmptyKind::None => {
                let _ = ui
                    .window
                    .set_layout_style(self.empty_slot, LayoutStyle::default().display_none());
            }
            ScannerEmptyKind::Loading => {
                let _ = ui.window.set_layout_style(
                    self.empty_slot,
                    LayoutStyle::default()
                        .absolute()
                        .inset_all(px(0.0))
                        .column()
                        .align_center()
                        .justify_center(),
                );
                BrandLoader::new(px(32.0)).mount(ui, self.empty_slot);
            }
            ScannerEmptyKind::AllFailed(err) => {
                let _ = ui.window.set_layout_style(
                    self.empty_slot,
                    LayoutStyle::default()
                        .absolute()
                        .inset_all(px(0.0))
                        .column()
                        .align_center()
                        .justify_center(),
                );
                let mut empty =
                    EmptyState::new(lang.text("widget.prediction_market.scanner.error"))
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
                        push_action(&a, &d, ViewAction::ScannerRefresh);
                    });
            }
            ScannerEmptyKind::AllDisconnected => {
                let _ = ui.window.set_layout_style(
                    self.empty_slot,
                    LayoutStyle::default()
                        .absolute()
                        .inset_all(px(0.0))
                        .column()
                        .align_center()
                        .justify_center(),
                );
                let box_n = EmptyState::new(
                    lang.text("widget.prediction_market.scanner.all_disconnected_title"),
                )
                .description(lang.text("widget.prediction_market.scanner.all_disconnected_hint"))
                .icon(Some(IconName::WifiSlash))
                .mount(ui, self.empty_slot);

                let row = ui.mount_box(
                    box_n,
                    LayoutStyle::default()
                        .row()
                        .wrap()
                        .align_center()
                        .justify_center()
                        .gap(ui.theme.spacing.xs, ui.theme.spacing.xs),
                    VisualStyle::default(),
                );
                for venue in PREDICTION_VENUES {
                    let v_name = lang.text(venue.display_name_key());
                    let needs_creds = venue_states.needs_credentials(venue);
                    let lbl = if needs_creds {
                        format_smolstr!(
                            "{v_name}: {}",
                            lang.text("widget.prediction_market.scanner.configure_credentials")
                        )
                    } else {
                        lang.translate()
                            .try_format(
                                "widget.prediction_market.scanner.connect_venue",
                                &[("venue", &v_name)],
                            )
                            .unwrap_or(v_name)
                    };
                    let a = Rc::clone(&self.actions);
                    let d = self.dispatcher.clone();
                    Button::new(lbl)
                        .tone(if venue == VenueId::Polymarket {
                            ButtonTone::Primary
                        } else {
                            ButtonTone::Default
                        })
                        .size(ControlSize::Xs)
                        .leading_icon(venue_brand_icon(venue))
                        .mount_with(ui, row, move || {
                            if needs_creds {
                                push_action(&a, &d, ViewAction::ScannerConfigureCredentials(venue));
                            } else {
                                push_action(&a, &d, ViewAction::ScannerConnectVenue(venue));
                            }
                        });
                }
            }
            ScannerEmptyKind::NoMatches => {
                let _ = ui.window.set_layout_style(
                    self.empty_slot,
                    LayoutStyle::default()
                        .absolute()
                        .inset_all(px(0.0))
                        .column()
                        .align_center()
                        .justify_center(),
                );
                EmptyState::new(lang.text("widget.prediction_market.scanner.empty"))
                    .icon(Some(IconName::Search))
                    .mount(ui, self.empty_slot);
            }
        }
    }

    fn apply_column_visibility(&mut self, window: &mut Window, cols: ScannerColumns) {
        let _ =
            window.set_layout_style(self.hdr_change.node(), change_col_layout(cols.show_change));
        let _ = window.set_layout_style(self.hdr_vol.node(), vol_col_layout(cols.show_vol));
        let _ = window.set_layout_style(self.hdr_ends.node(), ends_col_layout(cols.show_ends));
        let _ = window.set_layout_style(self.hdr_liq.node(), liq_col_layout(cols.show_liq));
        let _ =
            window.set_layout_style(self.hdr_spread.node(), spread_col_layout(cols.show_spread));
        let _ = window.set_layout_style(self.hdr_apy.node(), apy_col_layout(cols.show_apy));
        for s in &self.slots {
            let _ =
                window.set_layout_style(s.change_text.node(), change_col_layout(cols.show_change));
            let _ = window.set_layout_style(s.vol_text.node(), vol_col_layout(cols.show_vol));
            let _ = window.set_layout_style(s.ends_text.node(), ends_col_layout(cols.show_ends));
            let _ = window.set_layout_style(s.liq_text.node(), liq_col_layout(cols.show_liq));
            let _ =
                window.set_layout_style(s.spread_text.node(), spread_col_layout(cols.show_spread));
            let _ = window.set_layout_style(s.apy_text.node(), apy_col_layout(cols.show_apy));
        }
    }
}

fn deactivate_scanner_slot(window: &mut Window, slot: &mut ScannerRowSlot) {
    if !slot.active {
        return;
    }
    slot.active = false;
    slot.last_y = f32::NAN;
    *slot.bound_event.borrow_mut() = None;
    window.set_motion_scalar(slot.row_node, PropertyKind::Opacity, 0.0);
    window.set_pointer_transparent(slot.row_node, true);
    window.set_a11y_hidden(slot.row_node, true);
}

fn venue_state_code(v: VenueId, tracker: &VenueStateTracker) -> (VenueId, u8, bool) {
    let code = match tracker.venue_state(v) {
        VenueLoadState::Unloaded => 0,
        VenueLoadState::Loading => 1,
        VenueLoadState::Loaded => 2,
        VenueLoadState::Failed(_) => 3,
    };
    (v, code, tracker.needs_credentials(v))
}

fn hash_event_key(ev: &PredictionEventRef) -> u64 {
    let mut h = AHasher::default();
    ev.route.venue.hash(&mut h);
    ev.route.scope.as_str().hash(&mut h);
    ev.event_id.as_str().hash(&mut h);
    h.finish()
}

fn mount_sort_hdr(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    label: SmolStr,
    style: TextStyle,
    layout: LayoutStyle,
    sort: PredictionEventsSort,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
) -> NodeId {
    let n = ui.mount_text_styled(parent, label, style, layout);
    ui.set_cursor(n, Cursor::Pointer);
    let a = Rc::clone(actions);
    let d = dispatcher.clone();
    ui.window.on_event(n, EventPhase::Target, move |ev, _| {
        if let RoutedEvent::PointerDown {
            button: PointerButton::Primary,
            ..
        } = ev.event
        {
            push_action(&a, &d, ViewAction::ScannerSelectSort(sort));
            return Propagation::Stop;
        }
        Propagation::Continue
    });
    n
}

fn scanner_header_layout() -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .height(px(SCANNER_HEADER_H_PX))
        .flex_shrink(0.0)
        .padding(LogicalEdges::xy(px(8.0), px(0.0)))
        .align_center()
        .gap(px(6.0), px(0.0))
        .overflow_hidden()
}

fn scanner_row_layout(h: f32) -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .absolute()
        .inset_xy(px(0.0), px(0.0))
        .width_percent(1.0)
        .height(px(h))
        .padding(LogicalEdges::xy(px(8.0), px(0.0)))
        .align_center()
        .gap(px(6.0), px(0.0))
        .overflow_hidden()
}

fn event_col_layout() -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .flex_grow(1.0)
        .flex_basis(px(0.0))
        .min_width(px(100.0))
        .align_center()
        .gap(px(6.0), px(0.0))
        .overflow_hidden()
}

fn prob_col_layout() -> LayoutStyle {
    LayoutStyle::default()
        .width(px(56.0))
        .flex_shrink(0.0)
        .overflow_hidden()
}

fn change_col_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .width(px(56.0))
        .flex_shrink(0.0)
        .overflow_hidden();
    if shown { base } else { base.display_none() }
}

fn vol_col_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .width(px(66.0))
        .flex_shrink(0.0)
        .overflow_hidden();
    if shown { base } else { base.display_none() }
}

fn ends_col_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .width(px(80.0))
        .flex_shrink(0.0)
        .overflow_hidden();
    if shown { base } else { base.display_none() }
}

fn liq_col_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .width(px(64.0))
        .flex_shrink(0.0)
        .overflow_hidden();
    if shown { base } else { base.display_none() }
}

fn spread_col_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .width(px(56.0))
        .flex_shrink(0.0)
        .overflow_hidden();
    if shown { base } else { base.display_none() }
}

fn apy_col_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .width(px(56.0))
        .flex_shrink(0.0)
        .overflow_hidden();
    if shown { base } else { base.display_none() }
}

fn header_ts(theme: &Theme, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Meta, theme.palette.text_muted);
    ts.align = align;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

fn title_ts(theme: &Theme) -> TextStyle {
    let mut ts = theme.text_style(TextRole::ControlLabel, theme.palette.text_primary);
    ts.align = TextAlign::Start;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

fn num_ts(theme: &Theme, color: Color, bold: bool) -> TextStyle {
    let mut ts = theme.text_style(TextRole::NumericCompact, color);
    if bold {
        ts.font_weight = 600;
    }
    ts.align = TextAlign::End;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

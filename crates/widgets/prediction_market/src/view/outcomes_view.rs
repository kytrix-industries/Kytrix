use std::{cell::RefCell, rc::Rc, sync::Arc};

use market_model::prediction::PredictionMarketStatus;
use smol_str::SmolStr;
use ui::{
    app::Window,
    color::Color,
    controls::{
        button::{Button, ButtonHandle, ButtonStyle, ButtonTone},
        feedback::{Badge, BadgeHandle, BadgeTone},
        scrollbar::{OverlayScrollbar, OverlayScrollbarHandle},
        toggle::{CheckState, Checkbox, CheckboxHandle},
    },
    event::PointerButton,
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::{context::UiContext, icon::IconName},
    math::{LogicalEdges, LogicalRect, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::{TextOverflow, TextWrap},
    theme::{ControlSize, SurfaceRole, TextRole, Theme},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::{
    config::{OddsDisplayUnit, OutcomeSortField, OutcomeSortSpec},
    math::{format_compact_usdc, format_odds, format_prob_delta},
    scene::curve_color,
    store::{OutcomesIndex, SeriesStore, TranslationCache},
    view::actions::ViewAction,
};

pub const OUTCOME_ROW_POOL: usize = 40;
const OUTCOME_ROW_HEIGHT: f32 = 28.0;

#[derive(Clone, Copy)]
pub struct OutcomesSyncParams<'a> {
    pub theme: &'a Theme,
    pub lang: &'a LanguageState,
    pub outcomes: &'a OutcomesIndex,
    pub series: &'a SeriesStore,
    pub sort: OutcomeSortSpec,
    pub pinned_ids: &'a [SmolStr],
    pub focused_market_id: Option<&'a str>,
    pub odds_unit: OddsDisplayUnit,
    pub translation: &'a TranslationCache,
    pub ai_translated: bool,
    pub show_max_notice: bool,
}

#[derive(Clone, PartialEq, Eq)]
struct OutcomeRowCache {
    market_id: SmolStr,
    checked: bool,
    dot_color: Color,
    name: SmolStr,
    prob_bits: Option<u64>,
    change_bits: Option<u64>,
    vol_bits: Option<u64>,
    liq_bits: Option<u64>,
    status: PredictionMarketStatus,
    odds_unit: OddsDisplayUnit,
    locale_gen: u32,
}

struct OutcomeRowDom {
    root: NodeId,
    check: CheckboxHandle,
    dot: NodeId,
    name_node: NodeId,
    prob_node: NodeId,
    change_node: NodeId,
    vol_node: NodeId,
    liq_node: NodeId,
    status_badge: BadgeHandle,
    market_id_slot: Rc<RefCell<SmolStr>>,
    visible: bool,
    focused: bool,
    cache: Option<OutcomeRowCache>,
}

pub struct OutcomesView {
    pub root: NodeId,
    notice_badge: BadgeHandle,
    notice_visible: bool,
    sort_buttons: Vec<(OutcomeSortField, ButtonHandle)>,
    last_sort_field: Option<OutcomeSortField>,
    list_slot: NodeId,
    rows: Vec<OutcomeRowDom>,
    actions: Rc<RefCell<Vec<ViewAction>>>,
    scrollbar: OverlayScrollbarHandle,
    pub scroll_offset: usize,
    sorted_indices: Vec<usize>,
    last_sorted_key: Option<(u64, OutcomeSortSpec)>,
    last_visible_count: usize,
    last_sb_state: (f32, f32, f32),
    locale_gen: u32,
}

impl OutcomesView {
    pub fn mount(
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        lang: &LanguageState,
        actions: Rc<RefCell<Vec<ViewAction>>>,
    ) -> Self {
        let root = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let header = ctx.mount_surface(
            root,
            SurfaceRole::FlatRow,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(28.0))
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                .align_center()
                .justify_between()
                .gap(px(4.0), px(0.0)),
        );

        let sort_row = ctx.mount_box(
            header,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(4.0), px(0.0))
                .flex_grow(1.0),
            VisualStyle::default(),
        );

        let mut sort_buttons = Vec::with_capacity(5);
        for (field, key) in [
            (
                OutcomeSortField::Name,
                "widget.prediction_market.outcomes_name",
            ),
            (
                OutcomeSortField::Probability,
                "widget.prediction_market.outcomes_prob",
            ),
            (
                OutcomeSortField::Change24h,
                "widget.prediction_market.outcomes_change",
            ),
            (
                OutcomeSortField::Volume24h,
                "widget.prediction_market.outcomes_volume",
            ),
            (
                OutcomeSortField::Liquidity,
                "widget.prediction_market.outcomes_liquidity",
            ),
        ] {
            let act_s = Rc::clone(&actions);
            let btn = Button::new(lang.text(key))
                .size(ControlSize::Xs)
                .tone(ButtonTone::Ghost)
                .mount_with(ctx, sort_row, move || {
                    act_s.borrow_mut().push(ViewAction::SortOutcomes(field));
                });
            sort_buttons.push((field, btn));
        }

        let notice_badge =
            Badge::new(lang.text("widget.prediction_market.outcomes_max_curves_notice"))
                .tone(BadgeTone::Warning)
                .mount(ctx, header);
        let _ = ctx
            .window
            .set_layout_style(notice_badge.root(), LayoutStyle::default().display_none());

        let list_slot = ctx.mount_box(
            root,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden()
                .relative(),
            VisualStyle::default(),
        );

        let act_scroll = Rc::clone(&actions);
        let scrollbar = OverlayScrollbar::vertical().mount(ctx, list_slot, move |next_off| {
            let idx = (next_off / OUTCOME_ROW_HEIGHT).round().max(0.0) as usize;
            act_scroll
                .borrow_mut()
                .push(ViewAction::OutcomesScroll(idx));
        });

        Self {
            root,
            notice_badge,
            notice_visible: false,
            sort_buttons,
            last_sort_field: None,
            list_slot,
            rows: Vec::new(),
            actions,
            scrollbar,
            scroll_offset: 0,
            sorted_indices: Vec::with_capacity(64),
            last_sorted_key: None,
            last_visible_count: 0,
            last_sb_state: (f32::NAN, f32::NAN, f32::NAN),
            locale_gen: 0,
        }
    }

    fn ensure_rows_mounted(&mut self, window: &mut Window, theme: &Theme, lang: &LanguageState) {
        if self.rows.len() >= OUTCOME_ROW_POOL {
            return;
        }
        let mut ctx = UiContext::new(window, Arc::new(theme.clone()));
        let p = ctx.theme.palette;
        let open_text = lang.text("widget.prediction_market.status_open");
        let drill_text = lang.text("widget.prediction_market.outcomes_drilldown");
        while self.rows.len() < OUTCOME_ROW_POOL {
            let idx = self.rows.len();
            let market_id_slot = Rc::new(RefCell::new(SmolStr::new_static("")));
            let row = ctx.mount_box(
                self.list_slot,
                LayoutStyle::default().display_none(),
                VisualStyle::default(),
            );
            ctx.set_cursor(row, Cursor::Pointer);

            let id_for_check = Rc::clone(&market_id_slot);
            let act_check = Rc::clone(&self.actions);
            let check = Checkbox::new(SmolStr::new_static(""), CheckState::Unchecked)
                .size(ControlSize::Xs)
                .mount_with(&mut ctx, row, move || {
                    let id = id_for_check.borrow().clone();
                    if !id.is_empty() {
                        act_check
                            .borrow_mut()
                            .push(ViewAction::TogglePinOutcome(id));
                    }
                });

            let dot = ctx.mount_box(
                row,
                LayoutStyle::default()
                    .size(px(7.0), px(7.0))
                    .flex_shrink(0.0),
                VisualStyle::default()
                    .with_background(curve_color(&ctx.theme, (idx % 12) as u8))
                    .with_radius(ctx.theme.radius.pill),
            );
            ctx.window.set_pointer_transparent(dot, true);

            let mut name_st = ctx.theme.text_style(TextRole::Body, p.text_primary);
            name_st.wrap = TextWrap::NoWrap;
            name_st.overflow = TextOverflow::Ellipsis;
            name_st.max_lines = Some(1);
            let name_node = ctx.mount_text_styled(
                row,
                SmolStr::new_static(""),
                name_st,
                LayoutStyle::default()
                    .flex_grow(1.0)
                    .flex_shrink(1.0)
                    .min_width(px(0.0)),
            );
            ctx.window.set_pointer_transparent(name_node, true);

            let prob_node = ctx.mount_text(
                row,
                SmolStr::new_static(""),
                TextRole::NumericCompact,
                p.text_primary,
                LayoutStyle::default().width(px(58.0)).flex_shrink(0.0),
            );
            ctx.window.set_pointer_transparent(prob_node, true);

            let change_node = ctx.mount_text(
                row,
                SmolStr::new_static(""),
                TextRole::NumericCompact,
                p.text_secondary,
                LayoutStyle::default().width(px(58.0)).flex_shrink(0.0),
            );
            ctx.window.set_pointer_transparent(change_node, true);

            let vol_node = ctx.mount_text(
                row,
                SmolStr::new_static(""),
                TextRole::NumericCompact,
                p.text_secondary,
                LayoutStyle::default().width(px(64.0)).flex_shrink(0.0),
            );
            ctx.window.set_pointer_transparent(vol_node, true);

            let liq_node = ctx.mount_text(
                row,
                SmolStr::new_static(""),
                TextRole::NumericCompact,
                p.text_muted,
                LayoutStyle::default().width(px(64.0)).flex_shrink(0.0),
            );
            ctx.window.set_pointer_transparent(liq_node, true);

            let status_badge = Badge::new(open_text.clone())
                .tone(BadgeTone::Success)
                .mount(&mut ctx, row);
            ctx.window
                .set_pointer_transparent(status_badge.root(), true);

            let id_for_drill = Rc::clone(&market_id_slot);
            let act_drill = Rc::clone(&self.actions);
            let _drill_btn = Button::icon(IconName::ExternalLink, drill_text.clone())
                .size(ControlSize::Xs)
                .style(ButtonStyle::TintOnly)
                .tooltip(drill_text.clone())
                .mount_with(&mut ctx, row, move || {
                    let id = id_for_drill.borrow().clone();
                    if !id.is_empty() {
                        act_drill
                            .borrow_mut()
                            .push(ViewAction::DrillDownOutcome(id));
                    }
                });

            let id_for_row = Rc::clone(&market_id_slot);
            let act_row = Rc::clone(&self.actions);
            ctx.window
                .on_event(row, EventPhase::Target, move |ev, _win| {
                    if let RoutedEvent::PointerDown {
                        button: PointerButton::Primary,
                        click_count,
                        ..
                    } = ev.event
                    {
                        let id = id_for_row.borrow().clone();
                        if !id.is_empty() {
                            if click_count >= 2 {
                                act_row.borrow_mut().push(ViewAction::DrillDownOutcome(id));
                            } else {
                                act_row.borrow_mut().push(ViewAction::FocusOutcome(id));
                            }
                            return Propagation::Stop;
                        }
                    }
                    Propagation::Continue
                });

            self.rows.push(OutcomeRowDom {
                root: row,
                check,
                dot,
                name_node,
                prob_node,
                change_node,
                vol_node,
                liq_node,
                status_badge,
                market_id_slot,
                visible: false,
                focused: false,
                cache: None,
            });
        }
    }

    pub fn sync(&mut self, window: &mut Window, params: OutcomesSyncParams<'_>) {
        let OutcomesSyncParams {
            theme,
            lang,
            outcomes,
            series,
            sort,
            pinned_ids,
            focused_market_id,
            odds_unit,
            translation,
            ai_translated,
            show_max_notice,
        } = params;
        if show_max_notice != self.notice_visible {
            self.notice_visible = show_max_notice;
            let _ = window.set_layout_style(
                self.notice_badge.root(),
                if show_max_notice {
                    LayoutStyle::default().flex_shrink(0.0)
                } else {
                    LayoutStyle::default().display_none()
                },
            );
        }

        if self.last_sort_field != Some(sort.field) {
            self.last_sort_field = Some(sort.field);
            for (field, btn) in &mut self.sort_buttons {
                let _ = btn.set_active(window, *field == sort.field, theme);
            }
        }

        let sort_key = (outcomes.version, sort);
        if self.last_sorted_key != Some(sort_key) {
            self.last_sorted_key = Some(sort_key);
            outcomes.sorted_indices(sort, &mut self.sorted_indices);
        }

        let slot_rect = window
            .node_geometry(self.list_slot)
            .map_or(LogicalRect::ZERO, |g| g.local_rect);
        let visible_cap = if slot_rect.size.height.0 > 1.0 {
            ((slot_rect.size.height.0 / OUTCOME_ROW_HEIGHT).ceil() as usize + 1)
                .min(OUTCOME_ROW_POOL)
        } else {
            12.min(OUTCOME_ROW_POOL)
        };
        self.ensure_rows_mounted(window, theme, lang);

        let total = self.sorted_indices.len();
        let max_off = total.saturating_sub(visible_cap.max(1));
        if self.scroll_offset > max_off {
            self.scroll_offset = max_off;
        }
        let start = self.scroll_offset;
        let active_count = total.saturating_sub(start).min(visible_cap);
        let iter_limit = active_count
            .max(self.last_visible_count)
            .min(self.rows.len());

        for slot_idx in 0..iter_limit {
            let dom = &mut self.rows[slot_idx];
            if slot_idx < active_count
                && let Some(&row_idx) = self.sorted_indices.get(start + slot_idx)
                && let Some(row) = outcomes.rows.get(row_idx)
            {
                let is_focused = focused_market_id == Some(row.market_id.as_str());
                if !dom.visible || dom.focused != is_focused {
                    let was_visible = dom.visible;
                    dom.visible = true;
                    dom.focused = is_focused;
                    if !was_visible {
                        let _ = window.set_layout_style(
                            dom.root,
                            LayoutStyle::default()
                                .row()
                                .width_percent(1.0)
                                .height(px(OUTCOME_ROW_HEIGHT))
                                .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                                .align_center()
                                .gap(px(6.0), px(0.0)),
                        );
                    }
                    let bg = if is_focused {
                        theme.palette.accent_soft
                    } else {
                        theme.palette.canvas
                    };
                    let _ = window
                        .set_visual_style(dom.root, VisualStyle::default().with_background(bg));
                }

                let pin_pos = pinned_ids.iter().position(|id| id == &row.market_id);
                let checked = pin_pos.is_some();
                let color_idx = series
                    .color_idx_for_market(&row.market_id)
                    .or(pin_pos.map(|p| p as u8));
                let dot_color = match color_idx {
                    Some(c_idx) => curve_color(theme, c_idx),
                    None => theme.palette.text_dim,
                };
                let name =
                    if ai_translated && let Some(tr) = translation.outcomes.get(&row.market_id) {
                        SmolStr::new(tr.as_str())
                    } else {
                        row.label.clone()
                    };
                let vol_opt = row.volume_24h.or(row.volume_total);
                let next_cache = OutcomeRowCache {
                    market_id: row.market_id.clone(),
                    checked,
                    dot_color,
                    name,
                    prob_bits: row.prob.map(f64::to_bits),
                    change_bits: row.change_24h.map(f64::to_bits),
                    vol_bits: vol_opt.map(f64::to_bits),
                    liq_bits: row.liquidity.map(f64::to_bits),
                    status: row.status,
                    odds_unit,
                    locale_gen: self.locale_gen,
                };

                if dom.cache.as_ref() != Some(&next_cache) {
                    let prev = dom.cache.as_ref();
                    if prev.is_none_or(|c| c.market_id != next_cache.market_id) {
                        *dom.market_id_slot.borrow_mut() = row.market_id.clone();
                    }
                    if prev.is_none_or(|c| c.checked != next_cache.checked) {
                        let _ = dom.check.set_state(
                            window,
                            if checked {
                                CheckState::Checked
                            } else {
                                CheckState::Unchecked
                            },
                            theme,
                        );
                    }
                    if prev.is_none_or(|c| c.dot_color != next_cache.dot_color) {
                        let _ = window.set_visual_style(
                            dom.dot,
                            VisualStyle::default()
                                .with_background(dot_color)
                                .with_radius(theme.radius.pill),
                        );
                    }
                    if prev.is_none_or(|c| c.name != next_cache.name) {
                        window.set_text_paint_only(dom.name_node, next_cache.name.as_str());
                    }
                    if prev.is_none_or(|c| {
                        c.prob_bits != next_cache.prob_bits || c.odds_unit != next_cache.odds_unit
                    }) {
                        let prob_str = row.prob.map_or_else(
                            || SmolStr::new_static("—"),
                            |p| format_odds(p, odds_unit),
                        );
                        window.set_text_paint_only(dom.prob_node, prob_str);
                    }
                    if prev.is_none_or(|c| {
                        c.change_bits != next_cache.change_bits
                            || c.odds_unit != next_cache.odds_unit
                    }) {
                        let chg_str = row.change_24h.map_or_else(
                            || SmolStr::new_static("—"),
                            |d| format_prob_delta(d, odds_unit),
                        );
                        let chg_col = match row.change_24h {
                            Some(d) if d > 0.0001 => theme.palette.market_up,
                            Some(d) if d < -0.0001 => theme.palette.market_down,
                            _ => theme.palette.text_secondary,
                        };
                        window.set_text_color(dom.change_node, chg_col);
                        window.set_text_paint_only(dom.change_node, chg_str);
                    }
                    if prev.is_none_or(|c| c.vol_bits != next_cache.vol_bits) {
                        let vol_str =
                            vol_opt.map_or_else(|| SmolStr::new_static("—"), format_compact_usdc);
                        window.set_text_paint_only(dom.vol_node, vol_str);
                    }
                    if prev.is_none_or(|c| c.liq_bits != next_cache.liq_bits) {
                        let liq_str = row
                            .liquidity
                            .map_or_else(|| SmolStr::new_static("—"), format_compact_usdc);
                        window.set_text_paint_only(dom.liq_node, liq_str);
                    }
                    if prev.is_none_or(|c| {
                        c.status != next_cache.status || c.locale_gen != next_cache.locale_gen
                    }) {
                        let (st_lbl, st_tone) = match row.status {
                            PredictionMarketStatus::Open => (
                                lang.text("widget.prediction_market.status_open"),
                                BadgeTone::Success,
                            ),
                            PredictionMarketStatus::Closed => (
                                lang.text("widget.prediction_market.status_closed"),
                                BadgeTone::Warning,
                            ),
                            PredictionMarketStatus::Resolved => (
                                lang.text("widget.prediction_market.status_resolved"),
                                BadgeTone::Info,
                            ),
                        };
                        dom.status_badge.set_content(window, st_lbl, st_tone, theme);
                    }
                    dom.cache = Some(next_cache);
                }
            } else if dom.visible {
                dom.visible = false;
                dom.cache = None;
                let _ = window.set_layout_style(dom.root, LayoutStyle::default().display_none());
            }
        }
        self.last_visible_count = active_count;

        let vp_len = slot_rect.size.height.0.max(OUTCOME_ROW_HEIGHT);
        let content_len = (total as f32) * OUTCOME_ROW_HEIGHT;
        let off_px = (self.scroll_offset as f32) * OUTCOME_ROW_HEIGHT;
        let sb_state = (vp_len, content_len, off_px);
        if (self.last_sb_state.0 - sb_state.0).abs() > 0.25
            || (self.last_sb_state.1 - sb_state.1).abs() > 0.25
            || (self.last_sb_state.2 - sb_state.2).abs() > 0.25
            || self.last_sb_state.0.is_nan()
        {
            self.last_sb_state = sb_state;
            self.scrollbar.sync(window, vp_len, content_len, off_px);
        }
    }

    pub fn refresh_locale(&mut self, window: &mut Window, theme: &Theme, lang: &LanguageState) {
        self.locale_gen = self.locale_gen.wrapping_add(1);
        for (field, btn) in &mut self.sort_buttons {
            let key = match field {
                OutcomeSortField::Name => "widget.prediction_market.outcomes_name",
                OutcomeSortField::Probability => "widget.prediction_market.outcomes_prob",
                OutcomeSortField::Change24h => "widget.prediction_market.outcomes_change",
                OutcomeSortField::Volume24h | OutcomeSortField::VolumeTotal => {
                    "widget.prediction_market.outcomes_volume"
                }
                OutcomeSortField::Liquidity => "widget.prediction_market.outcomes_liquidity",
            };
            let _ = btn.set_label(window, lang.text(key));
        }
        self.notice_badge.set_content(
            window,
            lang.text("widget.prediction_market.outcomes_max_curves_notice"),
            BadgeTone::Warning,
            theme,
        );
    }
}

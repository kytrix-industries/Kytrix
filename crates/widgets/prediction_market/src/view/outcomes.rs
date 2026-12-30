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
    app::{LocalLayer, Window},
    color::Color,
    context::UiContext,
    controls::{
        button::{Button, ButtonTone},
        feedback::{BadgeTone, BrandLoader},
        icon::IconName,
        row_fill::{RowFill, RowFillAnchor, RowFillHandle},
        surface::EmptyState,
        table::{
            action_cells::{CheckboxCell, CheckboxCellHandle},
            grid::{Table, TableConfig, TableHandle},
            spec::{ColumnAlign, ColumnSpec, SortCycle, SortDirection, TableSortState},
            text_cells::{
                BadgeCell, BadgeCellHandle, NumericCell, NumericCellHandle, TextCell,
                TextCellHandle,
            },
        },
        text::{RetainedText, RetainedTextHandle, RetainedTextMode},
        virtual_list::{HoverOverlay, RowBindMeta, RowClickKind, RowSlot, RowSlotHost},
    },
    math::{LogicalEdges, LogicalRect, clamp_f64, px},
    runtime::types::Dispatcher,
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextOverflow, TextWrap},
    theme::{ControlSize, TextRole, Theme},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::{
    config::{OddsUnit, OutcomeSortField, PredictionMarketTabConfig},
    math::{format_compact_usd, format_delta_pp, format_odds},
    quant::{compute_implied_apy, compute_overround, format_apy},
    store::{SeriesStore, TranslationCache, primary_leg_of_market},
    view::actions::{ActionSink, ChartSurfaceId, ViewAction, push_action},
};

const OUTCOMES_ROW_H_PX: f32 = 30.0;
const OUTCOMES_HEADER_H_PX: f32 = 24.0;
const PROB_BAR_OPACITY: f32 = 0.16;
const COL_PIN_W_PX: f32 = 30.0;
const COL_PROB_W_PX: f32 = 54.0;
const COL_CHANGE_W_PX: f32 = 58.0;
const COL_VOL_W_PX: f32 = 58.0;
const COL_SPREAD_W_PX: f32 = 54.0;
const CHANGE_MIN_TABLE_W_PX: f32 = 300.0;
const VOL_MIN_TABLE_W_PX: f32 = 370.0;
const SPREAD_MIN_TABLE_W_PX: f32 = 440.0;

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
    const ALL: Self = Self {
        show_change: true,
        show_vol: true,
        show_spread_apy: true,
    };

    fn from_width(w: f32) -> Self {
        Self {
            show_change: w >= CHANGE_MIN_TABLE_W_PX,
            show_vol: w >= VOL_MIN_TABLE_W_PX,
            show_spread_apy: w >= SPREAD_MIN_TABLE_W_PX,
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

struct OutcomeBindCtx<'a> {
    lang: &'a LanguageState,
    locale: i18n::locale::Locale,
    odds_unit: OddsUnit,
    cols: OutcomeColumns,
    actions: &'a ActionSink,
    dispatcher: &'a Dispatcher,
}

type PinTarget = Rc<RefCell<Option<(ActionSink, Dispatcher, SmolStr)>>>;

struct OutcomeRowSlot {
    row_node: NodeId,
    prob_fill: RowFillHandle,
    checkbox: CheckboxCellHandle,
    dot_node: NodeId,
    name_text: TextCellHandle,
    status_badge: BadgeCellHandle,
    prob_text: RetainedTextHandle,
    change_text: NumericCellHandle,
    vol_text: NumericCellHandle,
    spread_text: NumericCellHandle,
    pin_target: PinTarget,
    last_focused: Option<bool>,
    last_dot_col: Option<Color>,
    applied_cols: OutcomeColumns,
    cache: Option<OutcomeSlotCache>,
}

impl OutcomeRowSlot {
    fn apply_columns(&mut self, window: &mut Window, cols: OutcomeColumns) {
        if self.applied_cols.show_change != cols.show_change {
            let _ = window
                .set_layout_style(self.change_text.node(), change_col_layout(cols.show_change));
        }
        if self.applied_cols.show_vol != cols.show_vol {
            let _ = window.set_layout_style(self.vol_text.node(), vol_col_layout(cols.show_vol));
        }
        if self.applied_cols.show_spread_apy != cols.show_spread_apy {
            let _ = window.set_layout_style(
                self.spread_text.node(),
                spread_col_layout(cols.show_spread_apy),
            );
        }
        self.applied_cols = cols;
    }
}

impl RowSlot for OutcomeRowSlot {
    type Item<'a> = &'a OutcomeRowData;
    type Context<'a> = OutcomeBindCtx<'a>;

    fn mount_slot(ctx: &mut UiContext<'_>, host: RowSlotHost) -> Self {
        let p = ctx.theme.palette;
        ctx.set_cursor(host.row_node, Cursor::Pointer);

        let prob_fill = RowFill::new(p.accent.with_opacity(PROB_BAR_OPACITY))
            .anchor(RowFillAnchor::Leading)
            .inset_y(px(1.0))
            .mount(ctx, host.backdrop_slot.fill_host);

        let inner = ctx.mount_box(
            host.row_node,
            outcomes_row_inner_layout(),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(inner, true);

        let pin_cell = ctx.mount_box(inner, pin_col_layout(), VisualStyle::default());
        ctx.window.set_pointer_transparent(pin_cell, true);

        let pin_target: PinTarget = Rc::new(RefCell::new(None));
        let pt_cb = Rc::clone(&pin_target);
        let checkbox = CheckboxCell::new(false, "Pin outcome")
            .layout(
                LayoutStyle::default()
                    .row()
                    .align_center()
                    .justify_center()
                    .size(px(18.0), px(18.0))
                    .flex_shrink(0.0),
            )
            .mount_with(ctx, pin_cell, move |_| {
                if let Some((a, d, mid)) = pt_cb.borrow().as_ref() {
                    push_action(a, d, ViewAction::OutcomesTogglePin(mid.clone()));
                }
            });

        let dot_node = ctx.mount_box(
            pin_cell,
            LayoutStyle::default()
                .size(px(6.0), px(6.0))
                .flex_shrink(0.0),
            VisualStyle::default()
                .with_background(p.text_dim)
                .with_radius(ctx.theme.radius.pill),
        );
        ctx.window.set_pointer_transparent(dot_node, true);

        let name_cell = ctx.mount_box(inner, name_col_layout(), VisualStyle::default());
        ctx.window.set_pointer_transparent(name_cell, true);

        let name_text = TextCell::new(TextRole::CompactLabel, p.text_primary)
            .align(TextAlign::Start)
            .layout(
                LayoutStyle::default()
                    .flex_grow(1.0)
                    .flex_shrink(1.0)
                    .min_width(px(0.0))
                    .overflow_hidden(),
            )
            .mount(ctx, name_cell, "");

        let mut status_badge = BadgeCell::new(BadgeTone::Neutral).mount(ctx, name_cell, "");
        status_badge.set_visible(ctx.window, false);

        let prob_text = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            p.text_primary,
        )
        .font_weight(600)
        .align(TextAlign::End)
        .tabular(true)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Clip)
        .max_lines(Some(1))
        .pointer_transparent(true)
        .layout(prob_col_layout())
        .mount(ctx, inner, "");

        let change_text = NumericCell::new(p.text_secondary)
            .layout(change_col_layout(true))
            .mount(ctx, inner, "");

        let vol_text = NumericCell::new(p.text_muted)
            .layout(vol_col_layout(true))
            .mount(ctx, inner, "");

        let spread_text = NumericCell::new(p.text_muted)
            .layout(spread_col_layout(true))
            .mount(ctx, inner, "");

        Self {
            row_node: host.row_node,
            prob_fill,
            checkbox,
            dot_node,
            name_text,
            status_badge,
            prob_text,
            change_text,
            vol_text,
            spread_text,
            pin_target,
            last_focused: Some(false),
            last_dot_col: None,
            applied_cols: OutcomeColumns::ALL,
            cache: None,
        }
    }

    fn bind_slot(
        &mut self,
        ctx: &mut UiContext<'_>,
        meta: &RowBindMeta,
        row: Self::Item<'_>,
        user: &mut Self::Context<'_>,
    ) {
        let theme = &ctx.theme;
        let p = theme.palette;

        if self.applied_cols != user.cols {
            self.apply_columns(ctx.window, user.cols);
        }

        if self.last_focused != Some(row.focused) {
            self.last_focused = Some(row.focused);
            let bg = if row.focused {
                p.accent_soft
            } else {
                Color::TRANSPARENT
            };
            let _ = ctx.window.set_visual_style(
                self.row_node,
                VisualStyle::default()
                    .with_background(bg)
                    .with_radius(theme.radius.base),
            );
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
            odds_unit: user.odds_unit,
            locale: user.locale,
        };
        if self.cache.as_ref() != Some(&next_cache) {
            self.cache = Some(next_cache);
            {
                let mut target = self.pin_target.borrow_mut();
                let needs_update = target
                    .as_ref()
                    .is_none_or(|(_, _, mid)| *mid != row.market_id);
                if needs_update {
                    *target = Some((
                        Rc::clone(user.actions),
                        user.dispatcher.clone(),
                        row.market_id.clone(),
                    ));
                }
            }

            self.checkbox.set_checked(ctx.window, row.pinned, theme);

            let dot_col = match row.color_slot {
                Some(cs) => theme.series_color(usize::from(cs)),
                None => p.text_dim.with_opacity(0.35),
            };
            if self.last_dot_col != Some(dot_col) {
                self.last_dot_col = Some(dot_col);
                let _ = ctx.window.set_visual_style(
                    self.dot_node,
                    VisualStyle::default()
                        .with_background(dot_col)
                        .with_radius(theme.radius.pill),
                );
            }

            self.name_text.set_text(ctx.window, row.label.as_str());

            match outcome_status_badge(row.status, row.oracle_status, user.lang) {
                Some((txt, tone)) => {
                    self.status_badge
                        .set_content(ctx.window, txt.as_str(), tone, theme);
                    self.status_badge.set_visible(ctx.window, true);
                }
                None => {
                    self.status_badge.set_visible(ctx.window, false);
                }
            }

            let prob_s = format_odds(row.eff_prob, user.odds_unit);
            self.prob_text.set_text(ctx.window, prob_s.as_str());

            let (chg_txt, chg_col) = match row.change_24h {
                Some(d) => (format_delta_pp(d), theme.market_color(d >= 0.0)),
                None => (SmolStr::new_static("--"), p.text_dim),
            };
            self.change_text.set_color(ctx.window, chg_col);
            self.change_text.set_text(ctx.window, chg_txt.as_str());

            let vol_txt = row
                .volume
                .map_or_else(|| SmolStr::new_static("--"), format_compact_usd);
            self.vol_text.set_text(ctx.window, vol_txt.as_str());

            let spr_or_apy = if let Some(sp) = row.spread {
                format_odds(sp, OddsUnit::Percent)
            } else if let Some(a) = row.apy {
                format_apy(a)
            } else {
                SmolStr::new_static("--")
            };
            self.spread_text.set_text(ctx.window, spr_or_apy.as_str());
        }

        if row.raw_prob.is_finite() && row.raw_prob > 0.002 {
            let bar_col = match row.color_slot {
                Some(cs) => theme.series_color(usize::from(cs)),
                None => p.accent,
            }
            .with_opacity(PROB_BAR_OPACITY);
            self.prob_fill.set_color(ctx.window, bar_col);
            let ratio = clamp_f64(row.eff_prob, 0.0, 1.0) as f32;
            self.prob_fill
                .sync_geometry(ctx.window, meta.row_rect, ratio, false);
        } else {
            self.prob_fill.hide(ctx.window);
        }
    }

    fn deactivate_slot(&mut self, window: &mut Window) {
        *self.pin_target.borrow_mut() = None;
        self.prob_fill.hide(window);
        self.cache = None;
    }

    fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        let p = theme.palette;
        self.checkbox.sync_theme(window, theme);
        self.name_text.sync_theme(window, theme, p.text_primary);
        self.status_badge.sync_theme(window, theme);
        self.prob_text.sync_theme(window, theme, p.text_primary);
        self.change_text.sync_theme(window, theme, p.text_secondary);
        self.vol_text.sync_theme(window, theme, p.text_muted);
        self.spread_text.sync_theme(window, theme, p.text_muted);
        self.last_focused = None;
        self.last_dot_col = None;
        self.cache = None;
    }
}

pub struct OutcomesView {
    root: NodeId,
    table: TableHandle<u32, OutcomeRowSlot>,
    empty_slot: NodeId,
    rendered_overlay: Option<OutcomesOverlayState>,
    last_cols: OutcomeColumns,
    last_rect: LogicalRect,
    keys_scratch: Vec<u32>,
    rows_scratch: Vec<OutcomeRowData>,
    row_market_ids: Rc<RefCell<Vec<SmolStr>>>,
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
        let root = ui.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let prev_rect = Rc::new(Cell::new([f32::NAN; 4]));
        let a_lay = Rc::clone(&actions);
        let d_lay = dispatcher.clone();
        ui.window.on_layout_change(root, move |geom, _| {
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

        let row_market_ids: Rc<RefCell<Vec<SmolStr>>> =
            Rc::new(RefCell::new(Vec::with_capacity(32)));

        let a_sort = Rc::clone(&actions);
        let d_sort = dispatcher.clone();
        let ids_click = Rc::clone(&row_market_ids);
        let a_click = Rc::clone(&actions);
        let d_click = dispatcher.clone();
        let ids_act = Rc::clone(&row_market_ids);
        let a_act = Rc::clone(&actions);
        let d_act = dispatcher.clone();
        let a_scroll = Rc::clone(&actions);
        let d_scroll = dispatcher.clone();

        let table = Table::<u32, OutcomeRowSlot>::mount(
            ui,
            root,
            TableConfig::<u32>::new(
                lang.text("widget.prediction_market.outcomes_tab"),
                build_outcome_columns(lang),
            )
            .row_height(OUTCOMES_ROW_H_PX)
            .header_height(OUTCOMES_HEADER_H_PX)
            .padding_x(8.0)
            .col_gap(4.0)
            .overscan(2)
            .hover_overlay(HoverOverlay::SingleRow)
            .sort_cycle(SortCycle::ToggleDescAsc)
            .sort(Some(TableSortState {
                column_id: "prob",
                direction: SortDirection::Desc,
            }))
            .on_sort(move |col_id, _| {
                if let Some(field) = column_id_to_sort_field(col_id) {
                    push_action(&a_sort, &d_sort, ViewAction::OutcomesSortBy(field));
                }
            })
            .on_click(move |_key, row_idx, kind| {
                if matches!(kind, RowClickKind::Primary | RowClickKind::DoubleClick)
                    && let Some(mid) = ids_click.borrow().get(row_idx).cloned()
                {
                    push_action(&a_click, &d_click, ViewAction::OpenDetailMarket(mid));
                }
            })
            .on_activate(move |_key, row_idx| {
                if let Some(mid) = ids_act.borrow().get(row_idx).cloned() {
                    push_action(&a_act, &d_act, ViewAction::OpenDetailMarket(mid));
                }
            })
            .on_scroll(move |next_off| {
                push_action(
                    &a_scroll,
                    &d_scroll,
                    ViewAction::OutcomesSetScroll(next_off),
                );
            }),
        );

        let empty_slot = ui.mount_box(
            table.list_root(),
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        ui.set_local_layer(empty_slot, LocalLayer::Hud);

        Self {
            root,
            table,
            empty_slot,
            rendered_overlay: None,
            last_cols: OutcomeColumns::ALL,
            last_rect: LogicalRect::ZERO,
            keys_scratch: Vec::with_capacity(32),
            rows_scratch: Vec::with_capacity(32),
            row_market_ids,
            actions,
            dispatcher,
        }
    }

    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn list_slot(&self) -> NodeId {
        self.table.list_root()
    }

    pub fn visible_row_nodes(&self) -> Vec<NodeId> {
        let len = self.table.visible_range().len();
        (0..len)
            .filter_map(|vi| self.table.row_node_for_visible(vi))
            .collect()
    }

    pub fn rect_changed(&self, window: &Window) -> bool {
        let r = window.node_screen_rect(self.table.list_root());
        (r.origin.x.0 - self.last_rect.origin.x.0).abs() > 0.25
            || (r.origin.y.0 - self.last_rect.origin.y.0).abs() > 0.25
            || (r.size.width.0 - self.last_rect.size.width.0).abs() > 0.25
            || (r.size.height.0 - self.last_rect.size.height.0).abs() > 0.25
    }

    pub fn first_bar_and_row(&self) -> Option<(NodeId, NodeId)> {
        let range = self.table.visible_range();
        if range.is_empty() {
            return None;
        }
        let first_idx = (self.table.scroll_y() / OUTCOMES_ROW_H_PX).floor().max(0.0) as usize;
        let vi = first_idx
            .saturating_sub(range.start)
            .min(range.len().saturating_sub(1));
        let slot = self.table.slot_for_visible(vi)?;
        let row = self.table.row_node_for_visible(vi)?;
        Some((slot.prob_fill.node(), row))
    }

    pub fn set_scroll_y(&mut self, offset: f32, window: &mut Window) {
        let _ = self.table.set_scroll_y(window, offset);
    }

    pub fn apply_theme_or_locale(&mut self, ui: &mut UiContext<'_>, lang: &LanguageState) {
        self.table.set_columns(ui, build_outcome_columns(lang), 0);
        self.table.sync_theme(ui.window, &ui.theme);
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
                self.clear_row_slots(ui, lang);
                let _ = ui
                    .window
                    .set_layout_style(self.empty_slot, outcomes_overlay_slot_layout());
                BrandLoader::new(px(24.0)).mount(ui, self.empty_slot);
            }
            OutcomesOverlayState::Empty => {
                self.clear_row_slots(ui, lang);
                let _ = ui
                    .window
                    .set_layout_style(self.empty_slot, outcomes_overlay_slot_layout());
                EmptyState::new(lang.text("widget.prediction_market.no_outcomes"))
                    .icon(Some(IconName::Empty))
                    .mount(ui, self.empty_slot);
            }
            OutcomesOverlayState::Error(err) => {
                self.clear_row_slots(ui, lang);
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
            self.table
                .for_each_slot_mut(|slot| slot.apply_columns(window, cols));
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
        let slot_rect = ui.window.node_screen_rect(self.table.list_root());
        self.last_rect = slot_rect;
        let table_w = ui.window.node_screen_rect(self.table.root()).size.width.0;
        let effective_w = if table_w.is_finite() && table_w > 1.0 {
            table_w
        } else {
            ui.window.viewport().width.0
        };
        self.sync_columns_for_width(ui.window, effective_w);
        self.table.set_sort(
            ui,
            sort_state_for(config.outcomes_sort, config.outcomes_sort_asc),
        );

        let Some(detail) = detail else {
            self.clear_row_slots(ui, lang);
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

        if self.rows_scratch.is_empty() {
            self.set_overlay_state(ui, lang, OutcomesOverlayState::Empty);
            self.clear_row_slots(ui, lang);
            return;
        }
        self.set_overlay_state(ui, lang, OutcomesOverlayState::None);

        self.keys_scratch.clear();
        {
            let mut ids = self.row_market_ids.borrow_mut();
            ids.clear();
            for row in &self.rows_scratch {
                self.keys_scratch.push(row.market_idx);
                ids.push(row.market_id.clone());
            }
        }

        let mut bind_ctx = OutcomeBindCtx {
            lang,
            locale,
            odds_unit: config.odds_unit,
            cols: self.last_cols,
            actions: &self.actions,
            dispatcher: &self.dispatcher,
        };
        let rows = &self.rows_scratch;
        self.table
            .sync_rows(ui, &self.keys_scratch, |i| &rows[i], &mut bind_ctx);
    }

    fn clear_row_slots(&mut self, ui: &mut UiContext<'_>, lang: &LanguageState) {
        self.row_market_ids.borrow_mut().clear();
        self.keys_scratch.clear();
        let mut bind_ctx = OutcomeBindCtx {
            lang,
            locale: lang.current(),
            odds_unit: OddsUnit::Percent,
            cols: self.last_cols,
            actions: &self.actions,
            dispatcher: &self.dispatcher,
        };
        let rows = &self.rows_scratch;
        self.table.sync_rows(ui, &[], |i| &rows[i], &mut bind_ctx);
    }
}

fn build_outcome_columns(lang: &LanguageState) -> Vec<ColumnSpec> {
    vec![
        ColumnSpec::fixed("pin", "", COL_PIN_W_PX),
        ColumnSpec::flex(
            "label",
            lang.text("widget.prediction_market.outcomes_name"),
            1.0,
        )
        .align(ColumnAlign::Start)
        .sortable(true),
        ColumnSpec::fixed(
            "prob",
            lang.text("widget.prediction_market.outcomes_prob"),
            COL_PROB_W_PX,
        )
        .align(ColumnAlign::End)
        .sortable(true),
        ColumnSpec::fixed(
            "change",
            lang.text("widget.prediction_market.outcomes_change"),
            COL_CHANGE_W_PX,
        )
        .align(ColumnAlign::End)
        .sortable(true)
        .min_table_width(CHANGE_MIN_TABLE_W_PX),
        ColumnSpec::fixed(
            "volume",
            lang.text("widget.prediction_market.outcomes_volume"),
            COL_VOL_W_PX,
        )
        .align(ColumnAlign::End)
        .sortable(true)
        .min_table_width(VOL_MIN_TABLE_W_PX),
        ColumnSpec::fixed(
            "spread",
            lang.text("widget.prediction_market.outcomes.spread"),
            COL_SPREAD_W_PX,
        )
        .align(ColumnAlign::End)
        .sortable(true)
        .min_table_width(SPREAD_MIN_TABLE_W_PX),
    ]
}

fn column_id_to_sort_field(col_id: &str) -> Option<OutcomeSortField> {
    match col_id {
        "label" => Some(OutcomeSortField::Label),
        "prob" => Some(OutcomeSortField::Probability),
        "change" => Some(OutcomeSortField::Change24h),
        "volume" => Some(OutcomeSortField::Volume24h),
        "spread" => Some(OutcomeSortField::Spread),
        _ => None,
    }
}

fn sort_state_for(field: OutcomeSortField, asc: bool) -> Option<TableSortState> {
    let column_id = match field {
        OutcomeSortField::Label => "label",
        OutcomeSortField::Probability => "prob",
        OutcomeSortField::Change24h => "change",
        OutcomeSortField::Volume24h
        | OutcomeSortField::VolumeTotal
        | OutcomeSortField::Liquidity => "volume",
        OutcomeSortField::Spread | OutcomeSortField::ImpliedApy => "spread",
    };
    Some(TableSortState {
        column_id,
        direction: if asc {
            SortDirection::Asc
        } else {
            SortDirection::Desc
        },
    })
}

fn outcomes_overlay_slot_layout() -> LayoutStyle {
    LayoutStyle::default()
        .absolute()
        .inset_all(px(0.0))
        .column()
        .align_center()
        .justify_center()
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

fn outcomes_row_inner_layout() -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .height_percent(1.0)
        .padding(LogicalEdges::xy(px(8.0), px(0.0)))
        .align_center()
        .gap(px(4.0), px(0.0))
        .overflow_hidden()
}

fn pin_col_layout() -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .width(px(COL_PIN_W_PX))
        .align_center()
        .gap(px(4.0), px(0.0))
        .flex_shrink(0.0)
}

fn name_col_layout() -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .flex_grow(1.0)
        .flex_basis(px(0.0))
        .min_width(px(0.0))
        .align_center()
        .gap(px(4.0), px(0.0))
        .overflow_hidden()
}

fn prob_col_layout() -> LayoutStyle {
    LayoutStyle::default()
        .width(px(COL_PROB_W_PX))
        .flex_shrink(0.0)
        .overflow_hidden()
}

fn change_col_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .width(px(COL_CHANGE_W_PX))
        .flex_shrink(0.0)
        .overflow_hidden();
    if shown { base } else { base.display_none() }
}

fn vol_col_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .width(px(COL_VOL_W_PX))
        .flex_shrink(0.0)
        .overflow_hidden();
    if shown { base } else { base.display_none() }
}

fn spread_col_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .width(px(COL_SPREAD_W_PX))
        .flex_shrink(0.0)
        .overflow_hidden();
    if shown { base } else { base.display_none() }
}

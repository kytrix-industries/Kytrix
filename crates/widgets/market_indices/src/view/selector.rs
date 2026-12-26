use std::{cell::Cell, rc::Rc};

use i18n::locale::Locale;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    animation::PropertyKind,
    app::Window,
    color::Color,
    controls::{
        button::{Button, ButtonHandle, ButtonTone},
        feedback::{Badge, BadgeHandle, BadgeTone},
        input::{SearchInput, SearchInputHandle},
        overlay::{ModalHandle, ModalPreset, ModalShell},
        scrollbar::{OverlayScrollbar, OverlayScrollbarHandle},
        toggle::{CheckState, Checkbox, CheckboxHandle},
    },
    event::{KeyCode, PointerButton},
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::{
        context::UiContext,
        icon::IconName,
        surface::{EmptyState, Separator},
    },
    math::{LogicalEdges, LogicalSize, clamp_f32, px},
    runtime::types::Dispatcher,
    style::{Cursor, LayoutStyle, NodeStateStyle, StateStyleTarget, VisualStyle},
    text::shaper::{TextAlign, TextContent, TextOverflow, TextStyle, TextWrap},
    theme::{ControlSize, SurfaceRole, TextRole, Theme},
    tree::{FocusPolicy, NodeId},
};
use widget::services::LanguageState;

use crate::{
    engine::{MarketIndicesEngine, SelectorDraft, SelectorRail},
    model::TopicIdx,
    view::{
        actions::{ActionSink, ViewAction, push_action},
        text_sync::set_text_shape_aware,
    },
};

const RAIL_ROW_H_PX: f32 = 28.0;
const ITEM_ROW_H_PX: f32 = 28.0;

struct RailSlotDom {
    root: NodeId,
    label_lbl: NodeId,
    count_lbl: NodeId,
    bound_rail: Rc<Cell<Option<SelectorRail>>>,
    hidden: bool,
    last_active: Option<bool>,
    last_label: SmolStr,
    last_count: SmolStr,
}

struct SelectorRowSlotDom {
    root: NodeId,
    checkbox: CheckboxHandle,
    name_lbl: NodeId,
    code_lbl: NodeId,
    featured_slot: NodeId,
    featured_badge: BadgeHandle,
    bound_topic: Rc<Cell<Option<TopicIdx>>>,
    hidden: bool,
    last_checked: Option<bool>,
    last_highlighted: Option<bool>,
    last_name: SmolStr,
    last_code: SmolStr,
    last_featured: Option<bool>,
}

pub struct SelectorModalDom {
    modal: ModalHandle,
    left_pane: NodeId,
    rail_viewport: NodeId,
    rail_rows_layer: NodeId,
    rail_scrollbar: OverlayScrollbarHandle,
    rail_slots: Vec<RailSlotDom>,
    search_input: SearchInputHandle,
    select_cat_btn: ButtonHandle,
    clear_cat_btn: ButtonHandle,
    rows_viewport: NodeId,
    rows_layer: NodeId,
    rows_scrollbar: OverlayScrollbarHandle,
    row_slots: Vec<SelectorRowSlotDom>,
    empty_wrap: NodeId,
    empty_title: NodeId,
    search_all_btn: ButtonHandle,
    count_lbl: NodeId,
    quota_warn_lbl: NodeId,
    clear_all_btn: ButtonHandle,
    rail_scroll_cell: Rc<Cell<f32>>,
    rail_max_scroll_cell: Rc<Cell<f32>>,
    rows_scroll_cell: Rc<Cell<f32>>,
    rows_max_scroll_cell: Rc<Cell<f32>>,
    total_rail_h: f32,
    total_rows_h: f32,
    last_rail_sub_y: f32,
    last_rows_sub_y: f32,
    rail_vp_size: LogicalSize,
    rows_vp_size: LogicalSize,
    last_modal_size: (f32, f32),
    pending_focus_search: bool,
    last_empty_vis: bool,
    last_search_all_vis: bool,
    last_empty_msg: SmolStr,
    last_count_txt: SmolStr,
    last_quota_warn_txt: SmolStr,
    actions: ActionSink,
    dispatcher: Dispatcher,
}

impl SelectorModalDom {
    pub fn open(
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        engine: &MarketIndicesEngine,
        draft: &SelectorDraft,
        animate_enter: bool,
        actions: &ActionSink,
        dispatcher: &Dispatcher,
    ) -> Self {
        let p = ctx.theme.palette;
        let sp = ctx.theme.spacing;
        let (modal_w, modal_h, left_w) = modal_bounds_for_viewport(ctx.window);

        let a_dis = Rc::clone(actions);
        let d_dis = dispatcher.clone();
        let modal = ModalShell::new(lang.text("widget.market_indices.selector.title"))
            .preset(ModalPreset::SplitPicker)
            .width(px(modal_w))
            .max_height(px(modal_h))
            .show_footer(true)
            .animate_enter(animate_enter)
            .mount(
                ctx,
                Some(Box::new(move |_, _| {
                    push_action(&a_dis, &d_dis, ViewAction::SelectorCancel);
                })),
            );

        let _ = ctx.window.set_layout_style(
            modal.panel(),
            LayoutStyle::default()
                .column()
                .size(px(modal_w), px(modal_h))
                .overflow_hidden(),
        );
        let _ = ctx.window.set_layout_style(
            modal.body(),
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
        );
        let footer = modal.footer().expect("selector modal has footer");
        let _ = ctx.window.set_layout_style(
            footer,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(ctx.theme.chrome.modal_footer)
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(sp.md, px(0.0)))
                .align_center()
                .justify_between()
                .gap(sp.sm, px(0.0)),
        );

        let a_kb = Rc::clone(actions);
        let d_kb = dispatcher.clone();
        ctx.window
            .on_event(modal.panel(), EventPhase::Capture, move |ev, _| {
                if let RoutedEvent::KeyDown { key, .. } = ev.event {
                    match key {
                        KeyCode::ArrowDown => {
                            push_action(&a_kb, &d_kb, ViewAction::SelectorMoveHighlight(1));
                            return Propagation::Stop;
                        }
                        KeyCode::ArrowUp => {
                            push_action(&a_kb, &d_kb, ViewAction::SelectorMoveHighlight(-1));
                            return Propagation::Stop;
                        }
                        KeyCode::PageDown => {
                            push_action(&a_kb, &d_kb, ViewAction::SelectorMoveHighlight(10));
                            return Propagation::Stop;
                        }
                        KeyCode::PageUp => {
                            push_action(&a_kb, &d_kb, ViewAction::SelectorMoveHighlight(-10));
                            return Propagation::Stop;
                        }
                        _ => {}
                    }
                }
                Propagation::Continue
            });

        let left_pane = ctx.mount_box(
            modal.body(),
            LayoutStyle::default()
                .column()
                .width(px(left_w))
                .height_percent(1.0)
                .flex_shrink(0.0)
                .padding(LogicalEdges::all(sp.sm))
                .gap(px(0.0), sp.xs)
                .overflow_hidden(),
            VisualStyle::default().with_background(p.section_card),
        );

        let rail_viewport = ctx.mount_box(
            left_pane,
            LayoutStyle::default()
                .relative()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let rail_rows_layer = ctx.mount_box(
            rail_viewport,
            LayoutStyle::default()
                .column()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .width_percent(1.0),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(rail_rows_layer, true);

        let rail_scroll_cell = Rc::new(Cell::new(draft.rail_scroll_px()));
        let rail_max_scroll_cell = Rc::new(Cell::new(0.0_f32));
        let a_rsb = Rc::clone(actions);
        let d_rsb = dispatcher.clone();
        let rail_scrollbar =
            OverlayScrollbar::vertical().mount(ctx, rail_viewport, move |next_px| {
                push_action(&a_rsb, &d_rsb, ViewAction::SelectorScrollRailsPx(next_px));
            });

        for phase in [EventPhase::Target, EventPhase::Bubble] {
            let a = Rc::clone(actions);
            let d = dispatcher.clone();
            let sp_c = Rc::clone(&rail_scroll_cell);
            let ms_c = Rc::clone(&rail_max_scroll_cell);
            ctx.window.on_event(rail_viewport, phase, move |ev, _| {
                if let RoutedEvent::Scroll { delta_y, .. } = ev.event
                    && delta_y.is_finite()
                    && delta_y.abs() > 0.01
                {
                    let next = clamp_f32(sp_c.get() + delta_y, 0.0, ms_c.get());
                    sp_c.set(next);
                    push_action(&a, &d, ViewAction::SelectorScrollRailsPx(next));
                    return Propagation::Stop;
                }
                Propagation::Continue
            });
        }

        Separator::vertical().mount(ctx, modal.body());

        let right_pane = ctx.mount_box(
            modal.body(),
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .height_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .padding(LogicalEdges::all(sp.sm))
                .gap(px(0.0), sp.xs)
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let ph = lang.text("widget.market_indices.selector.filter_placeholder");
        let a_sq = Rc::clone(actions);
        let d_sq = dispatcher.clone();
        let a_sub = Rc::clone(actions);
        let d_sub = dispatcher.clone();
        let search_input = SearchInput::new(draft.query())
            .placeholder(ph.clone())
            .size(ControlSize::Sm)
            .focused(true)
            .a11y_label(ph)
            .mount_with(
                ctx,
                right_pane,
                move |q| push_action(&a_sq, &d_sq, ViewAction::SelectorQuery(q)),
                move |_| push_action(&a_sub, &d_sub, ViewAction::SelectorToggleHighlighted),
            );

        let bulk_row = ctx.mount_box(
            right_pane,
            LayoutStyle::default()
                .row()
                .wrap()
                .width_percent(1.0)
                .align_center()
                .gap(sp.xs, sp.xs)
                .flex_shrink(0.0),
            VisualStyle::default(),
        );

        let a_sc = Rc::clone(actions);
        let d_sc = dispatcher.clone();
        let select_cat_btn =
            Button::new(lang.text("widget.market_indices.selector.select_category"))
                .tone(ButtonTone::Default)
                .size(ControlSize::Xs)
                .mount_with(ctx, bulk_row, move || {
                    push_action(&a_sc, &d_sc, ViewAction::SelectorSelectCategory);
                });

        let a_cc = Rc::clone(actions);
        let d_cc = dispatcher.clone();
        let clear_cat_btn = Button::new(lang.text("widget.market_indices.selector.clear_category"))
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .mount_with(ctx, bulk_row, move || {
                push_action(&a_cc, &d_cc, ViewAction::SelectorClearCategory);
            });

        let a_rd = Rc::clone(actions);
        let d_rd = dispatcher.clone();
        Button::new(lang.text("widget.market_indices.selector.reset_defaults"))
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Xs)
            .mount_with(ctx, bulk_row, move || {
                push_action(&a_rd, &d_rd, ViewAction::SelectorResetDefaults);
            });

        let rows_viewport = ctx.mount_box(
            right_pane,
            LayoutStyle::default()
                .relative()
                .width_percent(1.0)
                .flex_grow(1.0)
                .flex_basis(px(0.0))
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let rows_layer = ctx.mount_box(
            rows_viewport,
            LayoutStyle::default()
                .column()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .width_percent(1.0),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(rows_layer, true);

        let empty_wrap = ctx.mount_box(
            rows_viewport,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let empty_msg = lang.text("widget.market_indices.selector.empty_filtered");
        let empty_root = EmptyState::new(empty_msg.clone())
            .icon(Some(IconName::Search))
            .mount(ctx, empty_wrap);
        let empty_title = ctx
            .window
            .children(empty_root)
            .into_iter()
            .last()
            .expect("empty title node");
        let a_sa = Rc::clone(actions);
        let d_sa = dispatcher.clone();
        let search_all_btn =
            Button::new(lang.text("widget.market_indices.selector.search_all_categories"))
                .tone(ButtonTone::Default)
                .size(ControlSize::Xs)
                .mount_with(ctx, empty_wrap, move || {
                    push_action(&a_sa, &d_sa, ViewAction::SelectorSearchAllCategories);
                });

        let rows_scroll_cell = Rc::new(Cell::new(draft.rows_scroll_px()));
        let rows_max_scroll_cell = Rc::new(Cell::new(0.0_f32));
        let a_vsb = Rc::clone(actions);
        let d_vsb = dispatcher.clone();
        let rows_scrollbar =
            OverlayScrollbar::vertical().mount(ctx, rows_viewport, move |next_px| {
                push_action(&a_vsb, &d_vsb, ViewAction::SelectorScrollRowsPx(next_px));
            });

        for phase in [EventPhase::Target, EventPhase::Bubble] {
            let a = Rc::clone(actions);
            let d = dispatcher.clone();
            let sp_c = Rc::clone(&rows_scroll_cell);
            let ms_c = Rc::clone(&rows_max_scroll_cell);
            ctx.window.on_event(rows_viewport, phase, move |ev, _| {
                if let RoutedEvent::Scroll { delta_y, .. } = ev.event
                    && delta_y.is_finite()
                    && delta_y.abs() > 0.01
                {
                    let next = clamp_f32(sp_c.get() + delta_y, 0.0, ms_c.get());
                    sp_c.set(next);
                    push_action(&a, &d, ViewAction::SelectorScrollRowsPx(next));
                    return Propagation::Stop;
                }
                Propagation::Continue
            });
        }

        let footer_left = ctx.mount_box(
            footer,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .min_width(px(0.0))
                .align_center()
                .gap(sp.sm, px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let count_lbl = ctx.mount_text_styled(
            footer_left,
            SmolStr::new_static(""),
            single_line_style(
                &ctx.theme,
                TextRole::NumericCompact,
                p.text_secondary,
                TextAlign::Start,
            ),
            LayoutStyle::default().flex_shrink(0.0),
        );
        let quota_warn_lbl = ctx.mount_text_styled(
            footer_left,
            SmolStr::new_static(""),
            single_line_style(&ctx.theme, TextRole::Meta, p.warning, TextAlign::Start),
            LayoutStyle::default().display_none(),
        );

        let footer_right = ctx.mount_box(
            footer,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(sp.xs, px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let a_ca = Rc::clone(actions);
        let d_ca = dispatcher.clone();
        let clear_all_btn = Button::new(lang.text("widget.market_indices.selector.clear_all"))
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Sm)
            .mount_with(ctx, footer_right, move || {
                push_action(&a_ca, &d_ca, ViewAction::SelectorClearAll);
            });

        let a_cn = Rc::clone(actions);
        let d_cn = dispatcher.clone();
        Button::new(lang.text("widget.market_indices.selector.cancel"))
            .tone(ButtonTone::Default)
            .size(ControlSize::Sm)
            .mount_with(ctx, footer_right, move || {
                push_action(&a_cn, &d_cn, ViewAction::SelectorCancel);
            });

        let a_ok = Rc::clone(actions);
        let d_ok = dispatcher.clone();
        Button::new(lang.text("widget.market_indices.selector.confirm"))
            .tone(ButtonTone::Primary)
            .size(ControlSize::Sm)
            .mount_with(ctx, footer_right, move || {
                push_action(&a_ok, &d_ok, ViewAction::SelectorConfirm);
            });

        let search_node = search_input.text_node();
        let pending_focus_search = !ctx.window.focus_node(search_node, false);

        let mut dom = Self {
            modal,
            left_pane,
            rail_viewport,
            rail_rows_layer,
            rail_scrollbar,
            rail_slots: Vec::with_capacity(16),
            search_input,
            select_cat_btn,
            clear_cat_btn,
            rows_viewport,
            rows_layer,
            rows_scrollbar,
            row_slots: Vec::with_capacity(20),
            empty_wrap,
            empty_title,
            search_all_btn,
            count_lbl,
            quota_warn_lbl,
            clear_all_btn,
            rail_scroll_cell,
            rail_max_scroll_cell,
            rows_scroll_cell,
            rows_max_scroll_cell,
            total_rail_h: 0.0,
            total_rows_h: 0.0,
            last_rail_sub_y: 0.0,
            last_rows_sub_y: 0.0,
            rail_vp_size: LogicalSize::ZERO,
            rows_vp_size: LogicalSize::ZERO,
            last_modal_size: (modal_w, modal_h),
            pending_focus_search,
            last_empty_vis: false,
            last_search_all_vis: false,
            last_empty_msg: empty_msg,
            last_count_txt: SmolStr::new_static(""),
            last_quota_warn_txt: SmolStr::new_static(""),
            actions: Rc::clone(actions),
            dispatcher: dispatcher.clone(),
        };
        dom.sync(ctx, lang, engine, draft);
        dom
    }

    pub fn modal_panel_node(&self) -> NodeId {
        self.modal.panel()
    }

    pub fn modal_popup_id(&self) -> ui::interaction::PopupId {
        self.modal.id()
    }

    pub fn search_text_node(&self) -> NodeId {
        self.search_input.text_node()
    }

    pub fn rail_max_scroll_px(&self) -> f32 {
        (self.total_rail_h - self.rail_vp_size.height.0).max(0.0)
    }

    pub fn rows_max_scroll_px(&self) -> f32 {
        (self.total_rows_h - self.rows_vp_size.height.0).max(0.0)
    }

    pub fn ensure_highlighted_visible(&self, draft: &mut SelectorDraft) {
        let vp_h = self.rows_vp_size.height.0;
        if !(vp_h.is_finite() && vp_h > 1.0) {
            return;
        }
        let idx = draft.highlighted_idx();
        let top = idx as f32 * ITEM_ROW_H_PX;
        let bot = top + ITEM_ROW_H_PX;
        let cur = draft.rows_scroll_px();
        if top < cur {
            draft.set_rows_scroll_px(top);
        } else if bot > cur + vp_h {
            draft.set_rows_scroll_px((bot - vp_h).max(0.0));
        }
    }

    pub fn sync(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        engine: &MarketIndicesEngine,
        draft: &SelectorDraft,
    ) {
        if !ctx.window.is_alive(self.modal.panel()) {
            return;
        }
        if self.pending_focus_search && ctx.window.focus_node(self.search_input.text_node(), false)
        {
            self.pending_focus_search = false;
        }

        let (modal_w, modal_h, left_w) = modal_bounds_for_viewport(ctx.window);
        if (self.last_modal_size.0 - modal_w).abs() > 0.5
            || (self.last_modal_size.1 - modal_h).abs() > 0.5
        {
            self.last_modal_size = (modal_w, modal_h);
            let _ = ctx.window.set_layout_style(
                self.modal.panel(),
                LayoutStyle::default()
                    .column()
                    .size(px(modal_w), px(modal_h))
                    .overflow_hidden(),
            );
            let sp = ctx.theme.spacing;
            let _ = ctx.window.set_layout_style(
                self.left_pane,
                LayoutStyle::default()
                    .column()
                    .width(px(left_w))
                    .height_percent(1.0)
                    .flex_shrink(0.0)
                    .padding(LogicalEdges::all(sp.sm))
                    .gap(px(0.0), sp.xs)
                    .overflow_hidden(),
            );
        }

        if self.search_input.value(ctx.window).as_str() != draft.query() {
            self.search_input
                .set_value(ctx.window, draft.query(), false);
        }

        self.sync_rails(ctx, lang, engine, draft, left_w);
        self.sync_rows(ctx, lang, engine, draft);
        self.sync_footer(ctx.window, &ctx.theme, lang, engine, draft);
    }

    fn sync_rails(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        engine: &MarketIndicesEngine,
        draft: &SelectorDraft,
        left_w: f32,
    ) {
        let vp_rect = ctx.window.node_screen_rect(self.rail_viewport);
        let vp_w = if vp_rect.size.width.0 > 1.0 {
            vp_rect.size.width.0
        } else {
            (left_w - 16.0).max(80.0)
        };
        let vp_h = if vp_rect.size.height.0 > 1.0 {
            vp_rect.size.height.0
        } else {
            360.0
        };
        self.rail_vp_size = LogicalSize::new(px(vp_w), px(vp_h));

        let counts = draft.rail_counts();
        self.total_rail_h = counts.len() as f32 * RAIL_ROW_H_PX;
        let max_scroll = (self.total_rail_h - vp_h).max(0.0);
        let scroll_px = clamp_f32(draft.rail_scroll_px(), 0.0, max_scroll);
        self.rail_scroll_cell.set(scroll_px);
        self.rail_max_scroll_cell.set(max_scroll);

        let first = ((scroll_px / RAIL_ROW_H_PX).floor() as usize).min(counts.len());
        let visible_rows = (vp_h / RAIL_ROW_H_PX).ceil() as usize + 1;
        let last = (first + visible_rows).min(counts.len());
        let needed = last.saturating_sub(first);
        let sub_y = -(scroll_px - first as f32 * RAIL_ROW_H_PX);
        if (self.last_rail_sub_y - sub_y).abs() > 0.05 {
            self.last_rail_sub_y = sub_y;
            ctx.window
                .set_motion_scalar(self.rail_rows_layer, PropertyKind::TranslateY, sub_y);
        }

        while self.rail_slots.len() < needed {
            let slot = mount_rail_slot(ctx, self.rail_rows_layer, &self.actions, &self.dispatcher);
            self.rail_slots.push(slot);
        }

        let is_zh = lang.current() == Locale::ZhCn;
        for (slot_i, rc) in counts[first..last].iter().enumerate() {
            let label = match rc.rail {
                SelectorRail::All => lang.text("widget.market_indices.selector.virtual_all"),
                SelectorRail::Featured => {
                    lang.text("widget.market_indices.selector.virtual_featured")
                }
                SelectorRail::Selected => {
                    lang.text("widget.market_indices.selector.virtual_selected")
                }
                SelectorRail::Category(cat_idx) => engine
                    .category(cat_idx)
                    .map(|c| {
                        if is_zh && !c.name.zh.is_empty() {
                            c.name.zh.clone()
                        } else {
                            c.name.en.clone()
                        }
                    })
                    .unwrap_or_default(),
            };
            let count_txt = if rc.rail == SelectorRail::Selected {
                format_smolstr!("{}", rc.selected)
            } else {
                let sel_s = format_smolstr!("{}", rc.selected);
                let tot_s = format_smolstr!("{}", rc.total);
                lang.translate().format(
                    "widget.market_indices.selector.category_ratio",
                    &[("selected", &sel_s), ("total", &tot_s)],
                )
            };
            let active = draft.active_rail() == rc.rail;
            sync_rail_slot(
                ctx.window,
                &ctx.theme,
                &mut self.rail_slots[slot_i],
                rc.rail,
                label,
                count_txt,
                active,
            );
        }
        for slot in &mut self.rail_slots[needed..] {
            hide_rail_slot(ctx.window, slot);
        }
        self.rail_scrollbar
            .sync(ctx.window, vp_h, self.total_rail_h, scroll_px);
    }

    fn sync_rows(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        engine: &MarketIndicesEngine,
        draft: &SelectorDraft,
    ) {
        let vp_rect = ctx.window.node_screen_rect(self.rows_viewport);
        let vp_w = if vp_rect.size.width.0 > 1.0 {
            vp_rect.size.width.0
        } else {
            320.0
        };
        let vp_h = if vp_rect.size.height.0 > 1.0 {
            vp_rect.size.height.0
        } else {
            320.0
        };
        self.rows_vp_size = LogicalSize::new(px(vp_w), px(vp_h));

        let rows = draft.filtered_rows();
        self.total_rows_h = rows.len() as f32 * ITEM_ROW_H_PX;
        let max_scroll = (self.total_rows_h - vp_h).max(0.0);
        let scroll_px = clamp_f32(draft.rows_scroll_px(), 0.0, max_scroll);
        self.rows_scroll_cell.set(scroll_px);
        self.rows_max_scroll_cell.set(max_scroll);

        if rows.is_empty() {
            let msg = if draft.active_rail() == SelectorRail::Selected
                && draft.query().trim().is_empty()
            {
                lang.text("widget.market_indices.selector.empty_selected")
            } else if engine.topics().is_empty() {
                lang.text("widget.market_indices.selector.empty")
            } else {
                lang.text("widget.market_indices.selector.empty_filtered")
            };
            let show_search_all = !matches!(draft.active_rail(), SelectorRail::All)
                && !draft.query().trim().is_empty();
            if !self.last_empty_vis
                || self.last_empty_msg != msg
                || self.last_search_all_vis != show_search_all
            {
                self.last_empty_vis = true;
                self.last_empty_msg = msg.clone();
                self.last_search_all_vis = show_search_all;
                ctx.set_text(self.empty_title, msg);
                let _ = ctx.window.set_layout_style(
                    self.empty_wrap,
                    LayoutStyle::default()
                        .column()
                        .fill()
                        .align_center()
                        .justify_center()
                        .gap(px(0.0), ctx.theme.spacing.sm),
                );
                let _ = ctx.window.set_layout_style(
                    self.search_all_btn.root(),
                    if show_search_all {
                        LayoutStyle::default()
                            .row()
                            .height(ControlSize::Xs.height())
                            .padding(LogicalEdges::xy(ControlSize::Xs.pad_x(), px(0.0)))
                            .align_center()
                            .justify_center()
                            .gap(ctx.theme.spacing.xs, px(0.0))
                    } else {
                        LayoutStyle::default().display_none()
                    },
                );
            }
            for slot in &mut self.row_slots {
                hide_row_slot(ctx.window, slot);
            }
            self.rows_scrollbar
                .sync(ctx.window, vp_h, self.total_rows_h, scroll_px);
            return;
        } else if self.last_empty_vis {
            self.last_empty_vis = false;
            self.last_search_all_vis = false;
            let _ = ctx
                .window
                .set_layout_style(self.empty_wrap, LayoutStyle::default().display_none());
        }

        let first = ((scroll_px / ITEM_ROW_H_PX).floor() as usize).min(rows.len());
        let visible_rows = (vp_h / ITEM_ROW_H_PX).ceil() as usize + 1;
        let last = (first + visible_rows).min(rows.len());
        let needed = last.saturating_sub(first);
        let sub_y = -(scroll_px - first as f32 * ITEM_ROW_H_PX);
        if (self.last_rows_sub_y - sub_y).abs() > 0.05 {
            self.last_rows_sub_y = sub_y;
            ctx.window
                .set_motion_scalar(self.rows_layer, PropertyKind::TranslateY, sub_y);
        }

        while self.row_slots.len() < needed {
            let slot = mount_row_slot(ctx, self.rows_layer, &self.actions, &self.dispatcher);
            self.row_slots.push(slot);
        }

        let is_zh = lang.current() == Locale::ZhCn;
        let hi_idx = draft.highlighted_idx();
        let featured_txt = lang.text("widget.market_indices.selector.featured_badge");
        for (slot_i, &topic) in rows[first..last].iter().enumerate() {
            let row_idx = first + slot_i;
            let highlighted = row_idx == hi_idx;
            sync_row_slot(
                ctx.window,
                &ctx.theme,
                is_zh,
                engine,
                draft,
                &mut self.row_slots[slot_i],
                topic,
                highlighted,
                &featured_txt,
            );
        }
        for slot in &mut self.row_slots[needed..] {
            hide_row_slot(ctx.window, slot);
        }

        self.rows_scrollbar
            .sync(ctx.window, vp_h, self.total_rows_h, scroll_px);
    }

    fn sync_footer(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        engine: &MarketIndicesEngine,
        draft: &SelectorDraft,
    ) {
        let cur_s = format_smolstr!("{}", draft.selected_count());
        let lim_s = format_smolstr!("{}", engine.session_limit());
        let cnt_txt = lang.translate().format(
            "widget.market_indices.selector.selection_count",
            &[("current", &cur_s), ("limit", &lim_s)],
        );
        set_text_shape_aware(window, self.count_lbl, &mut self.last_count_txt, cnt_txt);

        if let Some(limit) = draft.quota_feedback() {
            let l_s = format_smolstr!("{limit}");
            let warn_txt = lang.translate().format(
                "widget.market_indices.selector.quota_reached",
                &[("limit", &l_s)],
            );
            let _ = window.set_layout_style(
                self.quota_warn_lbl,
                LayoutStyle::default().flex_shrink(1.0).min_width(px(0.0)),
            );
            set_text_shape_aware(
                window,
                self.quota_warn_lbl,
                &mut self.last_quota_warn_txt,
                warn_txt,
            );
        } else {
            let _ =
                window.set_layout_style(self.quota_warn_lbl, LayoutStyle::default().display_none());
        }

        let has_rows = !draft.filtered_rows().is_empty();
        self.select_cat_btn.set_disabled(window, !has_rows, theme);
        self.clear_cat_btn.set_disabled(window, !has_rows, theme);
        self.clear_all_btn
            .set_disabled(window, draft.selected_count() == 0, theme);
    }

    pub fn close_immediately(&self, window: &mut Window) {
        if window.is_alive(self.modal.panel()) {
            let _ = window.close_overlay_immediately(self.modal.id());
        }
    }
}

fn modal_bounds_for_viewport(window: &Window) -> (f32, f32, f32) {
    let vp = window.viewport();
    let vw = vp.width.0;
    let vh = vp.height.0;
    let modal_w = if vw >= 792.0 {
        clamp_f32(vw - 32.0, 760.0, 960.0)
    } else {
        clamp_f32(vw - 24.0, 280.0, 760.0)
    };
    let modal_h = clamp_f32(vh - 24.0, 176.0, 520.0);
    let left_w = if modal_w < 540.0 { 120.0 } else { 188.0 };
    (modal_w, modal_h, left_w)
}

fn mount_rail_slot(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
) -> RailSlotDom {
    let p = ctx.theme.palette;
    let sp = ctx.theme.spacing;
    let root = ctx.mount_box(
        parent,
        rail_row_layout(sp.sm),
        VisualStyle::default().with_radius(ctx.theme.radius.base),
    );
    ctx.set_cursor(root, Cursor::Pointer);
    ctx.set_focusable(root, FocusPolicy::TabStop);
    ctx.set_a11y(root, accesskit::Role::Button, "", None);

    let label_lbl = ctx.mount_text_styled(
        root,
        SmolStr::new_static(""),
        single_line_style(&ctx.theme, TextRole::Body, p.text_primary, TextAlign::Start),
        LayoutStyle::default()
            .flex_grow(1.0)
            .flex_shrink(1.0)
            .min_width(px(0.0)),
    );
    ctx.window.set_pointer_transparent(label_lbl, true);

    let count_lbl = ctx.mount_text_styled(
        root,
        SmolStr::new_static(""),
        single_line_style(
            &ctx.theme,
            TextRole::NumericCompact,
            p.text_muted,
            TextAlign::End,
        ),
        LayoutStyle::default().width(px(44.0)).flex_shrink(0.0),
    );
    ctx.window.set_pointer_transparent(count_lbl, true);

    let bound_rail: Rc<Cell<Option<SelectorRail>>> = Rc::new(Cell::new(None));
    let br = Rc::clone(&bound_rail);
    let a = Rc::clone(actions);
    let d = dispatcher.clone();
    ctx.window.on_event(root, EventPhase::Target, move |ev, _| {
        if matches!(
            ev.event,
            RoutedEvent::Click {
                button: PointerButton::Primary,
                ..
            } | RoutedEvent::KeyDown {
                key: KeyCode::Enter | KeyCode::Space,
                ..
            }
        ) && let Some(rail) = br.get()
        {
            push_action(&a, &d, ViewAction::SelectorRail(rail));
            return Propagation::Stop;
        }
        Propagation::Continue
    });

    RailSlotDom {
        root,
        label_lbl,
        count_lbl,
        bound_rail,
        hidden: false,
        last_active: None,
        last_label: SmolStr::new_static(""),
        last_count: SmolStr::new_static(""),
    }
}

fn sync_rail_slot(
    window: &mut Window,
    theme: &Theme,
    slot: &mut RailSlotDom,
    rail: SelectorRail,
    label: SmolStr,
    count_txt: SmolStr,
    active: bool,
) {
    let p = theme.palette;
    let sp = theme.spacing;
    slot.bound_rail.set(Some(rail));

    if slot.hidden {
        slot.hidden = false;
        let _ = window.set_layout_style(slot.root, rail_row_layout(sp.sm));
        window.set_a11y_hidden(slot.root, false);
    }

    if slot.last_active != Some(active) {
        slot.last_active = Some(active);
        let vis = if active {
            VisualStyle::default()
                .with_background(p.accent_soft)
                .with_radius(theme.radius.base)
        } else {
            VisualStyle::default().with_radius(theme.radius.base)
        };
        let _ = window.set_visual_style(slot.root, vis);
        window.set_state_style(slot.root, rail_state_style(theme, active));
        window.set_text_color(
            slot.label_lbl,
            if active { p.accent } else { p.text_primary },
        );
        window.set_a11y_selected(slot.root, Some(active));
    }

    if slot.last_label != label || slot.last_count != count_txt {
        slot.last_label = label.clone();
        slot.last_count = count_txt.clone();
        window.set_text_content_paint_only(
            slot.label_lbl,
            TextContent::styled(
                label.clone(),
                single_line_style(
                    theme,
                    TextRole::Body,
                    if active { p.accent } else { p.text_primary },
                    TextAlign::Start,
                ),
            ),
        );
        window.set_text_content_paint_only(
            slot.count_lbl,
            TextContent::styled(
                count_txt.clone(),
                single_line_style(
                    theme,
                    TextRole::NumericCompact,
                    p.text_muted,
                    TextAlign::End,
                ),
            ),
        );
        window.set_a11y_label(slot.root, format_smolstr!("{label} ({count_txt})"));
    }
}

fn hide_rail_slot(window: &mut Window, slot: &mut RailSlotDom) {
    slot.bound_rail.set(None);
    if !slot.hidden {
        slot.hidden = true;
        slot.last_label = SmolStr::new_static("");
        slot.last_count = SmolStr::new_static("");
        let _ = window.set_layout_style(slot.root, LayoutStyle::default().display_none());
        window.set_a11y_hidden(slot.root, true);
        window.set_text_paint_only(slot.label_lbl, "");
        window.set_text_paint_only(slot.count_lbl, "");
    }
}

fn mount_row_slot(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
) -> SelectorRowSlotDom {
    let p = ctx.theme.palette;
    let sp = ctx.theme.spacing;
    let root = ctx.mount_box(
        parent,
        item_row_layout(sp.sm),
        ctx.theme.surface_visual(SurfaceRole::FlatRow),
    );
    ctx.set_cursor(root, Cursor::Pointer);

    let bound_topic: Rc<Cell<Option<TopicIdx>>> = Rc::new(Cell::new(None));

    let bt_cb = Rc::clone(&bound_topic);
    let a_cb = Rc::clone(actions);
    let d_cb = dispatcher.clone();
    let checkbox = Checkbox::new("", CheckState::Unchecked)
        .size(ControlSize::Sm)
        .mount_with(ctx, root, move || {
            if let Some(topic) = bt_cb.get() {
                push_action(&a_cb, &d_cb, ViewAction::SelectorToggle(topic));
            }
        });

    let name_lbl = ctx.mount_text_styled(
        root,
        SmolStr::new_static(""),
        single_line_style(&ctx.theme, TextRole::Body, p.text_primary, TextAlign::Start),
        LayoutStyle::default()
            .flex_grow(1.0)
            .flex_shrink(1.0)
            .min_width(px(0.0)),
    );
    ctx.window.set_pointer_transparent(name_lbl, true);

    let code_lbl = ctx.mount_text_styled(
        root,
        SmolStr::new_static(""),
        single_line_style(
            &ctx.theme,
            TextRole::NumericCompact,
            p.text_muted,
            TextAlign::End,
        ),
        LayoutStyle::default().width(px(72.0)).flex_shrink(0.0),
    );
    ctx.window.set_pointer_transparent(code_lbl, true);

    let featured_slot = ctx.mount_box(
        root,
        LayoutStyle::default().display_none(),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(featured_slot, true);
    let featured_badge = Badge::new("")
        .tone(BadgeTone::Accent)
        .mount(ctx, featured_slot);
    ctx.window
        .set_pointer_transparent(featured_badge.root(), true);

    let bt_row = Rc::clone(&bound_topic);
    let a_row = Rc::clone(actions);
    let d_row = dispatcher.clone();
    ctx.window.on_event(root, EventPhase::Target, move |ev, _| {
        if matches!(
            ev.event,
            RoutedEvent::Click {
                button: PointerButton::Primary,
                ..
            }
        ) && let Some(topic) = bt_row.get()
        {
            push_action(&a_row, &d_row, ViewAction::SelectorToggle(topic));
            return Propagation::Stop;
        }
        Propagation::Continue
    });

    SelectorRowSlotDom {
        root,
        checkbox,
        name_lbl,
        code_lbl,
        featured_slot,
        featured_badge,
        bound_topic,
        hidden: false,
        last_checked: None,
        last_highlighted: None,
        last_name: SmolStr::new_static(""),
        last_code: SmolStr::new_static(""),
        last_featured: None,
    }
}

fn sync_row_slot(
    window: &mut Window,
    theme: &Theme,
    is_zh: bool,
    engine: &MarketIndicesEngine,
    draft: &SelectorDraft,
    slot: &mut SelectorRowSlotDom,
    topic: TopicIdx,
    highlighted: bool,
    featured_txt: &SmolStr,
) {
    let Some(rec) = engine.topic(topic) else {
        hide_row_slot(window, slot);
        return;
    };
    let p = theme.palette;
    let sp = theme.spacing;
    slot.bound_topic.set(Some(topic));

    if slot.hidden {
        slot.hidden = false;
        let _ = window.set_layout_style(slot.root, item_row_layout(sp.sm));
        window.set_a11y_hidden(slot.root, false);
    }

    let checked = draft.is_selected(rec.code.as_str());
    if slot.last_checked != Some(checked) {
        slot.last_checked = Some(checked);
        let state = if checked {
            CheckState::Checked
        } else {
            CheckState::Unchecked
        };
        slot.checkbox.set_state(window, state, theme);
    }

    if slot.last_highlighted != Some(highlighted) {
        slot.last_highlighted = Some(highlighted);
        let vis = if highlighted {
            VisualStyle::default()
                .with_background(p.accent_soft)
                .with_radius(theme.radius.base)
        } else {
            theme.surface_visual(SurfaceRole::FlatRow)
        };
        let _ = window.set_visual_style(slot.root, vis);
    }

    let name = SmolStr::new(rec.localized_name(is_zh));
    if slot.last_name != name || slot.last_code != rec.code {
        slot.last_name = name.clone();
        slot.last_code = rec.code.clone();
        window.set_text_content_paint_only(
            slot.name_lbl,
            TextContent::styled(
                name.clone(),
                single_line_style(theme, TextRole::Body, p.text_primary, TextAlign::Start),
            ),
        );
        window.set_text_content_paint_only(
            slot.code_lbl,
            TextContent::styled(
                rec.code.clone(),
                single_line_style(
                    theme,
                    TextRole::NumericCompact,
                    p.text_muted,
                    TextAlign::End,
                ),
            ),
        );
        window.set_a11y_label(
            slot.checkbox.root(),
            format_smolstr!("{name} ({})", rec.code),
        );
    }

    if slot.last_featured != Some(rec.featured) {
        slot.last_featured = Some(rec.featured);
        if rec.featured {
            let _ = window.set_layout_style(
                slot.featured_slot,
                LayoutStyle::default().row().align_center().flex_shrink(0.0),
            );
            slot.featured_badge
                .set_content(window, featured_txt.clone(), BadgeTone::Accent, theme);
        } else {
            let _ =
                window.set_layout_style(slot.featured_slot, LayoutStyle::default().display_none());
        }
    }
}

fn hide_row_slot(window: &mut Window, slot: &mut SelectorRowSlotDom) {
    slot.bound_topic.set(None);
    if !slot.hidden {
        slot.hidden = true;
        slot.last_name = SmolStr::new_static("");
        slot.last_code = SmolStr::new_static("");
        let _ = window.set_layout_style(slot.root, LayoutStyle::default().display_none());
        window.set_a11y_hidden(slot.root, true);
        window.set_text_paint_only(slot.name_lbl, "");
        window.set_text_paint_only(slot.code_lbl, "");
    }
}

fn rail_row_layout(pad_x: ui::math::LogicalPx) -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .height(px(RAIL_ROW_H_PX))
        .flex_shrink(0.0)
        .padding(LogicalEdges::xy(pad_x, px(0.0)))
        .align_center()
        .justify_between()
        .gap(px(4.0), px(0.0))
        .overflow_hidden()
}

fn rail_state_style(theme: &Theme, active: bool) -> NodeStateStyle {
    let p = theme.palette;
    let m = theme.motion;
    let (rest, hover, press) = if active {
        (p.accent_soft, p.accent_soft_hover, p.accent_soft_press)
    } else {
        (Color::TRANSPARENT, p.hover_veil, p.active_veil)
    };
    NodeStateStyle::default()
        .with_rest(StateStyleTarget::default().with_fill(rest))
        .with_hover(StateStyleTarget::default().with_fill(hover))
        .with_pressed(StateStyleTarget::default().with_fill(press))
        .with_focus_ring(theme.focus_ring())
        .with_durations(m.hover_duration_s, m.press_duration_s)
}

fn item_row_layout(pad_x: ui::math::LogicalPx) -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .height(px(ITEM_ROW_H_PX))
        .flex_shrink(0.0)
        .padding(LogicalEdges::xy(pad_x, px(0.0)))
        .align_center()
        .gap(px(8.0), px(0.0))
        .overflow_hidden()
}

fn single_line_style(theme: &Theme, role: TextRole, color: Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(role, color).tabular();
    ts.align = align;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

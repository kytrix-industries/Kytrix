use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use i18n::locale::Locale;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    app::Window,
    color::Color,
    context::UiContext,
    controls::{
        button::{Button, ButtonHandle, ButtonTone},
        feedback::{Badge, BadgeHandle, BadgeTone},
        icon::IconName,
        input::{SearchInput, SearchInputHandle},
        overlay::{ModalHandle, ModalPreset, ModalShell},
        surface::{EmptyState, Separator},
        text::{RetainedText, RetainedTextHandle, RetainedTextMode},
        toggle::{CheckState, Checkbox, CheckboxHandle},
        virtual_list::{
            HoverOverlay, RowBindMeta, RowClickKind, RowExtent, RowSlot, RowSlotHost, VirtualList,
            VirtualListConfig, VirtualListHandle,
        },
    },
    event::KeyCode,
    interaction::{EventPhase, Propagation, RoutedEvent},
    math::{LogicalEdges, clamp_f32, px},
    runtime::types::Dispatcher,
    style::{Cursor, LayoutStyle, NodeStateStyle, StateStyleTarget, VisualStyle},
    text::shaper::{TextAlign, TextContent, TextOverflow, TextStyle, TextWrap},
    theme::{ControlSize, TextRole, Theme},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::{
    engine::{MarketIndicesEngine, SelectorDraft, SelectorRail},
    model::{CategoryIdx, TopicIdx},
    view::actions::{ActionSink, ViewAction, push_action},
};

const RAIL_ROW_H_PX: f32 = 28.0;
const ITEM_ROW_H_PX: f32 = 28.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum RailKey {
    All,
    Featured,
    Selected,
    Category(CategoryIdx),
}

impl From<SelectorRail> for RailKey {
    fn from(value: SelectorRail) -> Self {
        match value {
            SelectorRail::All => Self::All,
            SelectorRail::Featured => Self::Featured,
            SelectorRail::Selected => Self::Selected,
            SelectorRail::Category(cat) => Self::Category(cat),
        }
    }
}

impl RailKey {
    const fn into_rail(self) -> SelectorRail {
        match self {
            Self::All => SelectorRail::All,
            Self::Featured => SelectorRail::Featured,
            Self::Selected => SelectorRail::Selected,
            Self::Category(cat) => SelectorRail::Category(cat),
        }
    }
}

struct RailRowItem {
    label: SmolStr,
    count_txt: SmolStr,
    active: bool,
}

struct RailRowSlot {
    row_node: NodeId,
    inner: NodeId,
    label_lbl: NodeId,
    count_lbl: NodeId,
    last_active: Option<bool>,
    last_label: SmolStr,
    last_count: SmolStr,
    last_row_index: Option<usize>,
}

impl RowSlot for RailRowSlot {
    type Item<'a> = RailRowItem;
    type Context<'a> = ();

    fn mount_slot(ctx: &mut UiContext<'_>, host: RowSlotHost) -> Self {
        let p = ctx.theme.palette;
        let sp = ctx.theme.spacing;
        ctx.set_a11y(host.row_node, accesskit::Role::Button, "", None);
        let inner = ctx.mount_box(
            host.row_node,
            LayoutStyle::default()
                .row()
                .fill()
                .padding(LogicalEdges::xy(sp.sm, px(0.0)))
                .align_center()
                .justify_between()
                .gap(sp.xs, px(0.0))
                .overflow_hidden(),
            VisualStyle::default().with_radius(ctx.theme.radius.base),
        );
        ctx.set_cursor(inner, Cursor::Pointer);
        ctx.window
            .set_state_style(inner, rail_state_style(&ctx.theme, false));

        let label_lbl = ctx.mount_text_styled(
            inner,
            SmolStr::new_static(""),
            single_line_style(&ctx.theme, TextRole::Body, p.text_primary, TextAlign::Start),
            LayoutStyle::default()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_width(px(0.0)),
        );
        ctx.window.set_pointer_transparent(label_lbl, true);

        let count_lbl = ctx.mount_text_styled(
            inner,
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

        Self {
            row_node: host.row_node,
            inner,
            label_lbl,
            count_lbl,
            last_active: None,
            last_label: SmolStr::new_static(""),
            last_count: SmolStr::new_static(""),
            last_row_index: None,
        }
    }

    fn bind_slot(
        &mut self,
        ctx: &mut UiContext<'_>,
        meta: &RowBindMeta,
        item: Self::Item<'_>,
        _user: &mut Self::Context<'_>,
    ) {
        let p = ctx.theme.palette;
        if self.last_active != Some(item.active) {
            self.last_active = Some(item.active);
            let vis = if item.active {
                VisualStyle::default()
                    .with_background(p.accent_soft)
                    .with_radius(ctx.theme.radius.base)
            } else {
                VisualStyle::default().with_radius(ctx.theme.radius.base)
            };
            let _ = ctx.window.set_visual_style(self.inner, vis);
            ctx.window
                .set_state_style(self.inner, rail_state_style(&ctx.theme, item.active));
            ctx.window.set_text_color(
                self.label_lbl,
                if item.active {
                    p.accent
                } else {
                    p.text_primary
                },
            );
            ctx.window
                .set_a11y_selected(self.row_node, Some(item.active));
        }

        let text_changed = self.last_label != item.label || self.last_count != item.count_txt;
        if text_changed {
            self.last_label = item.label.clone();
            self.last_count = item.count_txt.clone();
            ctx.window.set_text_content_paint_only(
                self.label_lbl,
                TextContent::styled(
                    item.label.clone(),
                    single_line_style(
                        &ctx.theme,
                        TextRole::Body,
                        if item.active {
                            p.accent
                        } else {
                            p.text_primary
                        },
                        TextAlign::Start,
                    ),
                ),
            );
            ctx.window.set_text_content_paint_only(
                self.count_lbl,
                TextContent::styled(
                    item.count_txt,
                    single_line_style(
                        &ctx.theme,
                        TextRole::NumericCompact,
                        p.text_muted,
                        TextAlign::End,
                    ),
                ),
            );
        }

        if text_changed || !meta.slot_reused || self.last_row_index != Some(meta.row_index) {
            self.last_row_index = Some(meta.row_index);
            ctx.window.set_a11y_label(
                self.row_node,
                format_smolstr!("{} ({})", self.last_label, self.last_count),
            );
        }
    }

    fn deactivate_slot(&mut self, _window: &mut Window) {
        self.last_row_index = None;
    }

    fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        let active = self.last_active.unwrap_or(false);
        let p = theme.palette;
        let vis = if active {
            VisualStyle::default()
                .with_background(p.accent_soft)
                .with_radius(theme.radius.base)
        } else {
            VisualStyle::default().with_radius(theme.radius.base)
        };
        let _ = window.set_visual_style(self.inner, vis);
        window.set_state_style(self.inner, rail_state_style(theme, active));
        window.set_text_color(
            self.label_lbl,
            if active { p.accent } else { p.text_primary },
        );
        window.set_text_color(self.count_lbl, p.text_muted);
    }
}

struct SelectorRowItem {
    topic: TopicIdx,
    highlighted: bool,
}

struct SelectorRowCtx<'a> {
    is_zh: bool,
    engine: &'a MarketIndicesEngine,
    draft: &'a SelectorDraft,
    featured_txt: SmolStr,
    actions: &'a ActionSink,
    dispatcher: &'a Dispatcher,
}

struct SelectorRowSlot {
    row_node: NodeId,
    inner: NodeId,
    checkbox: CheckboxHandle,
    name_lbl: NodeId,
    code_lbl: NodeId,
    featured_slot: NodeId,
    featured_badge: BadgeHandle,
    bound_topic: Rc<Cell<Option<TopicIdx>>>,
    action_ctx: Rc<RefCell<Option<(ActionSink, Dispatcher)>>>,
    last_checked: Option<bool>,
    last_highlighted: Option<bool>,
    last_name: SmolStr,
    last_code: SmolStr,
    last_featured: Option<bool>,
    last_featured_txt: SmolStr,
    last_row_index: Option<usize>,
}

impl RowSlot for SelectorRowSlot {
    type Item<'a> = SelectorRowItem;
    type Context<'a> = SelectorRowCtx<'a>;

    fn mount_slot(ctx: &mut UiContext<'_>, host: RowSlotHost) -> Self {
        let p = ctx.theme.palette;
        let sp = ctx.theme.spacing;
        let inner = ctx.mount_box(
            host.row_node,
            LayoutStyle::default()
                .row()
                .fill()
                .padding(LogicalEdges::xy(sp.sm, px(0.0)))
                .align_center()
                .gap(sp.sm, px(0.0))
                .overflow_hidden(),
            VisualStyle::default().with_radius(ctx.theme.radius.base),
        );
        ctx.set_cursor(inner, Cursor::Pointer);

        let bound_topic: Rc<Cell<Option<TopicIdx>>> = Rc::new(Cell::new(None));
        let action_ctx: Rc<RefCell<Option<(ActionSink, Dispatcher)>>> = Rc::new(RefCell::new(None));

        let bt_cb = Rc::clone(&bound_topic);
        let act_cb = Rc::clone(&action_ctx);
        let checkbox = Checkbox::new("", CheckState::Unchecked)
            .size(ControlSize::Sm)
            .mount_with(ctx, inner, move || {
                if let Some(topic) = bt_cb.get()
                    && let Some((actions, dispatcher)) = act_cb.borrow().as_ref()
                {
                    push_action(actions, dispatcher, ViewAction::SelectorToggle(topic));
                }
            });

        let name_lbl = ctx.mount_text_styled(
            inner,
            SmolStr::new_static(""),
            single_line_style(&ctx.theme, TextRole::Body, p.text_primary, TextAlign::Start),
            LayoutStyle::default()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_width(px(0.0)),
        );
        ctx.window.set_pointer_transparent(name_lbl, true);

        let code_lbl = ctx.mount_text_styled(
            inner,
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
            inner,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(featured_slot, true);
        let featured_badge = Badge::new("")
            .tone(BadgeTone::Accent)
            .mount(ctx, featured_slot);
        ctx.window
            .set_pointer_transparent(featured_badge.root(), true);

        Self {
            row_node: host.row_node,
            inner,
            checkbox,
            name_lbl,
            code_lbl,
            featured_slot,
            featured_badge,
            bound_topic,
            action_ctx,
            last_checked: None,
            last_highlighted: None,
            last_name: SmolStr::new_static(""),
            last_code: SmolStr::new_static(""),
            last_featured: None,
            last_featured_txt: SmolStr::new_static(""),
            last_row_index: None,
        }
    }

    fn bind_slot(
        &mut self,
        ctx: &mut UiContext<'_>,
        meta: &RowBindMeta,
        item: Self::Item<'_>,
        user: &mut Self::Context<'_>,
    ) {
        if self.action_ctx.borrow().is_none() {
            *self.action_ctx.borrow_mut() =
                Some((Rc::clone(user.actions), user.dispatcher.clone()));
        }
        let Some(rec) = user.engine.topic(item.topic) else {
            self.bound_topic.set(None);
            return;
        };
        let p = ctx.theme.palette;
        self.bound_topic.set(Some(item.topic));

        let checked = user.draft.is_selected(rec.code.as_str());
        if self.last_checked != Some(checked) {
            self.last_checked = Some(checked);
            let state = if checked {
                CheckState::Checked
            } else {
                CheckState::Unchecked
            };
            self.checkbox.set_state(ctx.window, state, &ctx.theme);
        }

        if self.last_highlighted != Some(item.highlighted) {
            self.last_highlighted = Some(item.highlighted);
            let vis = if item.highlighted {
                VisualStyle::default()
                    .with_background(p.accent_soft)
                    .with_radius(ctx.theme.radius.base)
            } else {
                VisualStyle::default().with_radius(ctx.theme.radius.base)
            };
            let _ = ctx.window.set_visual_style(self.inner, vis);
        }

        let name = SmolStr::new(rec.localized_name(user.is_zh));
        let text_changed = self.last_name != name || self.last_code != rec.code;
        if text_changed {
            self.last_name = name.clone();
            self.last_code = rec.code.clone();
            ctx.window.set_text_content_paint_only(
                self.name_lbl,
                TextContent::styled(
                    name.clone(),
                    single_line_style(&ctx.theme, TextRole::Body, p.text_primary, TextAlign::Start),
                ),
            );
            ctx.window.set_text_content_paint_only(
                self.code_lbl,
                TextContent::styled(
                    rec.code.clone(),
                    single_line_style(
                        &ctx.theme,
                        TextRole::NumericCompact,
                        p.text_muted,
                        TextAlign::End,
                    ),
                ),
            );
            let a11y_lbl = format_smolstr!("{name} ({})", rec.code);
            ctx.window
                .set_a11y_label(self.checkbox.root(), a11y_lbl.clone());
            ctx.window.set_a11y_label(self.row_node, a11y_lbl);
            self.last_row_index = Some(meta.row_index);
        } else if !meta.slot_reused || self.last_row_index != Some(meta.row_index) {
            self.last_row_index = Some(meta.row_index);
            ctx.window.set_a11y_label(
                self.row_node,
                format_smolstr!("{} ({})", self.last_name, self.last_code),
            );
        }

        if self.last_featured != Some(rec.featured)
            || (rec.featured && self.last_featured_txt != user.featured_txt)
        {
            self.last_featured = Some(rec.featured);
            if rec.featured {
                self.last_featured_txt = user.featured_txt.clone();
                let _ = ctx.window.set_layout_style(
                    self.featured_slot,
                    LayoutStyle::default().row().align_center().flex_shrink(0.0),
                );
                self.featured_badge.set_content(
                    ctx.window,
                    user.featured_txt.clone(),
                    BadgeTone::Accent,
                    &ctx.theme,
                );
            } else {
                let _ = ctx
                    .window
                    .set_layout_style(self.featured_slot, LayoutStyle::default().display_none());
            }
        }
    }

    fn deactivate_slot(&mut self, _window: &mut Window) {
        self.bound_topic.set(None);
        self.last_row_index = None;
    }

    fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        let p = theme.palette;
        let highlighted = self.last_highlighted.unwrap_or(false);
        let vis = if highlighted {
            VisualStyle::default()
                .with_background(p.accent_soft)
                .with_radius(theme.radius.base)
        } else {
            VisualStyle::default().with_radius(theme.radius.base)
        };
        let _ = window.set_visual_style(self.inner, vis);
        window.set_text_color(self.name_lbl, p.text_primary);
        window.set_text_color(self.code_lbl, p.text_muted);
    }
}

pub struct SelectorModalDom {
    modal: ModalHandle,
    left_pane: NodeId,
    rail_list: VirtualListHandle<RailKey, RailRowSlot>,
    rail_keys_scratch: Vec<RailKey>,
    search_input: SearchInputHandle,
    select_cat_btn: ButtonHandle,
    clear_cat_btn: ButtonHandle,
    rows_list: VirtualListHandle<TopicIdx, SelectorRowSlot>,
    empty_wrap: NodeId,
    empty_title: NodeId,
    search_all_btn: ButtonHandle,
    count_lbl: RetainedTextHandle,
    quota_warn_lbl: RetainedTextHandle,
    clear_all_btn: ButtonHandle,
    rail_scroll_cell: Rc<Cell<f32>>,
    rows_scroll_cell: Rc<Cell<f32>>,
    last_modal_size: (f32, f32),
    pending_focus_search: bool,
    last_empty_vis: bool,
    last_search_all_vis: bool,
    last_empty_msg: SmolStr,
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

        let rail_host = ctx.mount_box(
            left_pane,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let rail_scroll_cell = Rc::new(Cell::new(draft.rail_scroll_px()));
        let a_rs = Rc::clone(actions);
        let d_rs = dispatcher.clone();
        let sc_rs = Rc::clone(&rail_scroll_cell);
        let a_rc = Rc::clone(actions);
        let d_rc = dispatcher.clone();
        let a_ra = Rc::clone(actions);
        let d_ra = dispatcher.clone();
        let rail_cfg = VirtualListConfig::<RailKey>::new("Categories")
            .extent(RowExtent::Uniform(RAIL_ROW_H_PX))
            .overscan(2)
            .on_scroll(move |next_px| {
                sc_rs.set(next_px);
                push_action(&a_rs, &d_rs, ViewAction::SelectorScrollRailsPx(next_px));
            })
            .on_click(move |key, _, kind| {
                if matches!(kind, RowClickKind::Primary | RowClickKind::DoubleClick) {
                    push_action(&a_rc, &d_rc, ViewAction::SelectorRail(key.into_rail()));
                }
            })
            .on_activate(move |key, _| {
                push_action(&a_ra, &d_ra, ViewAction::SelectorRail(key.into_rail()));
            });
        let rail_list = VirtualList::<RailKey, RailRowSlot>::mount(ctx, rail_host, rail_cfg);
        {
            let last_h = Cell::new(0.0_f32);
            let sc_l = Rc::clone(&rail_scroll_cell);
            let a_l = Rc::clone(actions);
            let d_l = dispatcher.clone();
            ctx.window
                .on_layout_change(rail_list.root(), move |geom, _| {
                    let h = geom.local_rect.size.height.0;
                    if h.is_finite() && h > 1.0 && (h - last_h.get()).abs() > 0.5 {
                        last_h.set(h);
                        push_action(&a_l, &d_l, ViewAction::SelectorScrollRailsPx(sc_l.get()));
                    }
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

        let rows_host = ctx.mount_box(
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

        let rows_scroll_cell = Rc::new(Cell::new(draft.rows_scroll_px()));
        let a_vs = Rc::clone(actions);
        let d_vs = dispatcher.clone();
        let sc_vs = Rc::clone(&rows_scroll_cell);
        let a_vc = Rc::clone(actions);
        let d_vc = dispatcher.clone();
        let a_va = Rc::clone(actions);
        let d_va = dispatcher.clone();
        let rows_cfg = VirtualListConfig::<TopicIdx>::new("Indices")
            .extent(RowExtent::Uniform(ITEM_ROW_H_PX))
            .overscan(2)
            .hover_overlay(HoverOverlay::SingleRow)
            .on_scroll(move |next_px| {
                sc_vs.set(next_px);
                push_action(&a_vs, &d_vs, ViewAction::SelectorScrollRowsPx(next_px));
            })
            .on_click(move |topic, _, kind| {
                if matches!(kind, RowClickKind::Primary | RowClickKind::DoubleClick) {
                    push_action(&a_vc, &d_vc, ViewAction::SelectorToggle(*topic));
                }
            })
            .on_activate(move |topic, _| {
                push_action(&a_va, &d_va, ViewAction::SelectorToggle(*topic));
            });
        let rows_list = VirtualList::<TopicIdx, SelectorRowSlot>::mount(ctx, rows_host, rows_cfg);
        {
            let last_h = Cell::new(0.0_f32);
            let sc_l = Rc::clone(&rows_scroll_cell);
            let a_l = Rc::clone(actions);
            let d_l = dispatcher.clone();
            ctx.window
                .on_layout_change(rows_list.root(), move |geom, _| {
                    let h = geom.local_rect.size.height.0;
                    if h.is_finite() && h > 1.0 && (h - last_h.get()).abs() > 0.5 {
                        last_h.set(h);
                        push_action(&a_l, &d_l, ViewAction::SelectorScrollRowsPx(sc_l.get()));
                    }
                });
        }

        let empty_wrap = ctx.mount_box(
            rows_host,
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
        let count_lbl = RetainedText::new(
            RetainedTextMode::IntrinsicTabularSans,
            TextRole::NumericCompact,
            p.text_secondary,
        )
        .tabular(true)
        .align(TextAlign::Start)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Ellipsis)
        .max_lines(Some(1))
        .layout(LayoutStyle::default().flex_shrink(0.0))
        .mount(ctx, footer_left, "");
        let quota_warn_lbl = RetainedText::new(
            RetainedTextMode::IntrinsicTabularSans,
            TextRole::Meta,
            p.warning,
        )
        .tabular(true)
        .align(TextAlign::Start)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Ellipsis)
        .max_lines(Some(1))
        .layout(LayoutStyle::default().display_none())
        .mount(ctx, footer_left, "");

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
            rail_list,
            rail_keys_scratch: Vec::with_capacity(16),
            search_input,
            select_cat_btn,
            clear_cat_btn,
            rows_list,
            empty_wrap,
            empty_title,
            search_all_btn,
            count_lbl,
            quota_warn_lbl,
            clear_all_btn,
            rail_scroll_cell,
            rows_scroll_cell,
            last_modal_size: (modal_w, modal_h),
            pending_focus_search,
            last_empty_vis: false,
            last_search_all_vis: false,
            last_empty_msg: empty_msg,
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
        self.rail_list.max_scroll()
    }

    pub fn rows_max_scroll_px(&self) -> f32 {
        self.rows_list.max_scroll()
    }

    pub fn ensure_highlighted_visible(&self, draft: &mut SelectorDraft) {
        let vp_h = self.rows_list.viewport_height();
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

        self.sync_rails(ctx, lang, engine, draft);
        self.sync_rows(ctx, lang, engine, draft);
        self.sync_footer(ctx.window, &ctx.theme, lang, engine, draft);
    }

    fn sync_rails(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        engine: &MarketIndicesEngine,
        draft: &SelectorDraft,
    ) {
        let counts = draft.rail_counts();
        self.rail_keys_scratch.clear();
        self.rail_keys_scratch
            .extend(counts.iter().map(|rc| RailKey::from(rc.rail)));

        if (self.rail_list.scroll_y() - draft.rail_scroll_px()).abs() > 0.01 {
            self.rail_list
                .set_scroll_y(ctx.window, draft.rail_scroll_px());
        }

        let is_zh = lang.current() == Locale::ZhCn;
        let active_rail = draft.active_rail();
        let mut unit = ();
        self.rail_list.sync_uniform(
            ctx,
            &self.rail_keys_scratch,
            |idx| {
                let rc = &counts[idx];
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
                RailRowItem {
                    label,
                    count_txt,
                    active: active_rail == rc.rail,
                }
            },
            &mut unit,
        );
        self.rail_scroll_cell.set(self.rail_list.scroll_y());
    }

    fn sync_rows(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        engine: &MarketIndicesEngine,
        draft: &SelectorDraft,
    ) {
        let rows = draft.filtered_rows();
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
                        .absolute()
                        .inset_all(px(0.0))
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
            let mut row_ctx = SelectorRowCtx {
                is_zh: lang.current() == Locale::ZhCn,
                engine,
                draft,
                featured_txt: SmolStr::new_static(""),
                actions: &self.actions,
                dispatcher: &self.dispatcher,
            };
            self.rows_list.sync_uniform(
                ctx,
                &[],
                |_| SelectorRowItem {
                    topic: TopicIdx(0),
                    highlighted: false,
                },
                &mut row_ctx,
            );
            self.rows_scroll_cell.set(0.0);
            return;
        } else if self.last_empty_vis {
            self.last_empty_vis = false;
            self.last_search_all_vis = false;
            let _ = ctx
                .window
                .set_layout_style(self.empty_wrap, LayoutStyle::default().display_none());
        }

        if (self.rows_list.scroll_y() - draft.rows_scroll_px()).abs() > 0.01 {
            self.rows_list
                .set_scroll_y(ctx.window, draft.rows_scroll_px());
        }

        let hi_idx = draft.highlighted_idx();
        let mut row_ctx = SelectorRowCtx {
            is_zh: lang.current() == Locale::ZhCn,
            engine,
            draft,
            featured_txt: lang.text("widget.market_indices.selector.featured_badge"),
            actions: &self.actions,
            dispatcher: &self.dispatcher,
        };
        self.rows_list.sync_uniform(
            ctx,
            rows,
            |idx| SelectorRowItem {
                topic: rows[idx],
                highlighted: idx == hi_idx,
            },
            &mut row_ctx,
        );
        self.rows_scroll_cell.set(self.rows_list.scroll_y());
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
        let _ = self.count_lbl.set_text(window, cnt_txt.as_str());

        if let Some(limit) = draft.quota_feedback() {
            let l_s = format_smolstr!("{limit}");
            let warn_txt = lang.translate().format(
                "widget.market_indices.selector.quota_reached",
                &[("limit", &l_s)],
            );
            let _ = window.set_layout_style(
                self.quota_warn_lbl.node(),
                LayoutStyle::default().flex_shrink(1.0).min_width(px(0.0)),
            );
            let _ = self.quota_warn_lbl.set_text(window, warn_txt.as_str());
        } else {
            let _ = window.set_layout_style(
                self.quota_warn_lbl.node(),
                LayoutStyle::default().display_none(),
            );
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

fn single_line_style(theme: &Theme, role: TextRole, color: Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(role, color).tabular();
    ts.align = align;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

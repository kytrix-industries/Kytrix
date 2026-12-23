use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use ahash::AHashSet;
use i18n::{locale::Locale, t, translate::Translate};
use smol_str::{SmolStr, format_smolstr};
use ui::{
    animation::PropertyKind,
    app::Window,
    controls::{
        button::{Button, ButtonHandle, ButtonTone},
        feedback::{Badge, BadgeHandle, BadgeTone},
        input::{SearchInput, SearchInputHandle},
        overlay::{ModalHandle, ModalPreset, ModalShell},
        scrollbar::{OverlayScrollbar, OverlayScrollbarHandle},
    },
    event::PointerButton,
    interaction::{EventPhase, PopupId, Propagation, RoutedEvent},
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        surface::Separator,
    },
    math::{LogicalEdges, LogicalPoint, clamp_f32, px},
    style::{Cursor, TransformStyle, VisualStyle},
    text::shaper::TextAlign,
    theme::{ControlSize, IconSize, TextRole, Theme, blend_over},
    tree::NodeId,
};

use crate::{
    config::MarketIndicesConfig,
    engine::{SelectorScope, filter_catalog_indices_into},
    model::{MAX_SELECTED_INDICES, MarketIndexTopic, MarketIndicesCatalog, SelectedMarketIndex},
    view::common::{
        ActionQueue, ViewAction, bg_vis, bump_selector_pool_rebuild, col_w,
        configure_interactive_node, ls, mount_box_plain, mount_ellipsis, mount_tabular_text,
        mount_text_role, row_c, row_w, set_text_if_changed,
    },
};

const MODAL_W: f32 = 860.0;
const MODAL_MAX_H: f32 = 580.0;
const RAIL_W: f32 = 216.0;
const RAIL_POOL: usize = 32;
const RAIL_ROW_H: f32 = 30.0;
const LIST_POOL: usize = 28;
const LIST_ROW_H: f32 = 34.0;

#[derive(Clone, Debug, Eq, PartialEq)]
enum OwnedScope {
    All,
    Featured,
    Selected,
    Category(SmolStr),
}

struct RailSlot {
    root: NodeId,
    label: NodeId,
    count_label: NodeId,
    bound_scope: Rc<RefCell<Option<OwnedScope>>>,
    visible: bool,
    last_active: bool,
    last_label: SmolStr,
    last_count: SmolStr,
}

struct SelectorRowSlot {
    root: NodeId,
    check_box: NodeId,
    check_icon: NodeId,
    name_label: NodeId,
    code_label: NodeId,
    cat_label: NodeId,
    featured_box: NodeId,
    featured_lbl: NodeId,
    bound_catalog_idx: Rc<RefCell<Option<usize>>>,
    visible: bool,
    last_checked: bool,
    last_featured: bool,
    last_name: SmolStr,
    last_code: SmolStr,
    last_cat: SmolStr,
    last_featured_txt: SmolStr,
}

struct DraftState {
    scope: OwnedScope,
    query: SmolStr,
    limit: usize,
    selected_order: Vec<SelectedMarketIndex>,
    selected_set: AHashSet<MarketIndexTopic>,
    selected_count_by_cat: Vec<usize>,
    counts_catalog_rev: Option<u64>,
    compare_topics: Vec<MarketIndexTopic>,
    pinned: Vec<MarketIndexTopic>,
    rail_scroll_y: f32,
    list_scroll_y: f32,
    filtered_indices: Vec<usize>,
    dirty: bool,
}

impl DraftState {
    fn rebuild_category_counts(&mut self, catalog: Option<&MarketIndicesCatalog>) {
        let Some(cat) = catalog else {
            self.selected_count_by_cat.clear();
            self.counts_catalog_rev = None;
            return;
        };
        self.selected_count_by_cat.clear();
        self.selected_count_by_cat.resize(cat.categories.len(), 0);
        for topic in &self.selected_set {
            if let Some(idx) = cat.index_of(topic)
                && let Some(cidx) = cat.category_idx_for_index(idx)
            {
                self.selected_count_by_cat[cidx] += 1;
            }
        }
        self.counts_catalog_rev = Some(cat.revision);
    }
}

pub struct SelectorModalDom {
    modal: Option<ModalHandle>,
    draft: Rc<RefCell<DraftState>>,
    shared_catalog: Rc<RefCell<Option<MarketIndicesCatalog>>>,
    shared_actions: Rc<RefCell<Option<ActionQueue>>>,
    search_input: Option<SearchInputHandle>,
    quota_badge: Option<BadgeHandle>,
    select_cat_btn: Option<ButtonHandle>,
    clear_cat_btn: Option<ButtonHandle>,
    clear_all_btn: Option<ButtonHandle>,
    confirm_btn: Option<ButtonHandle>,
    cancel_btn: Option<ButtonHandle>,
    footer_status_label: Option<NodeId>,
    empty_label: Option<NodeId>,
    rail_stage: Option<NodeId>,
    rail_rows_layer: Option<NodeId>,
    rail_scrollbar: Option<OverlayScrollbarHandle>,
    rail_slots: Vec<RailSlot>,
    list_stage: Option<NodeId>,
    list_rows_layer: Option<NodeId>,
    list_scrollbar: Option<OverlayScrollbarHandle>,
    list_slots: Vec<SelectorRowSlot>,
    rail_scroll_dirty: Rc<Cell<bool>>,
    list_scroll_dirty: Rc<Cell<bool>>,
    last_rail_ty: f32,
    last_list_ty: f32,
    last_rail_sb: (f32, f32, f32),
    last_list_sb: (f32, f32, f32),
    last_quota_txt: SmolStr,
    last_footer_txt: SmolStr,
    last_empty_txt: SmolStr,
    empty_visible: bool,
    last_catalog_rev: Option<u64>,
    last_catalog_loading: bool,
    last_catalog_failed: bool,
    last_session_limit: Option<u32>,
    last_query: SmolStr,
    last_scope: OwnedScope,
    sync_count: u64,
}

impl SelectorModalDom {
    pub fn new() -> Self {
        Self {
            modal: None,
            draft: Rc::new(RefCell::new(DraftState {
                scope: OwnedScope::All,
                query: SmolStr::new_static(""),
                limit: MAX_SELECTED_INDICES,
                selected_order: Vec::new(),
                selected_set: AHashSet::new(),
                selected_count_by_cat: Vec::new(),
                counts_catalog_rev: None,
                compare_topics: Vec::new(),
                pinned: Vec::new(),
                rail_scroll_y: 0.0,
                list_scroll_y: 0.0,
                filtered_indices: Vec::with_capacity(256),
                dirty: true,
            })),
            shared_catalog: Rc::new(RefCell::new(None)),
            shared_actions: Rc::new(RefCell::new(None)),
            search_input: None,
            quota_badge: None,
            select_cat_btn: None,
            clear_cat_btn: None,
            clear_all_btn: None,
            confirm_btn: None,
            cancel_btn: None,
            footer_status_label: None,
            empty_label: None,
            rail_stage: None,
            rail_rows_layer: None,
            rail_scrollbar: None,
            rail_slots: Vec::new(),
            list_stage: None,
            list_rows_layer: None,
            list_scrollbar: None,
            list_slots: Vec::new(),
            rail_scroll_dirty: Rc::new(Cell::new(false)),
            list_scroll_dirty: Rc::new(Cell::new(false)),
            last_rail_ty: 0.0,
            last_list_ty: 0.0,
            last_rail_sb: (-1.0, -1.0, -1.0),
            last_list_sb: (-1.0, -1.0, -1.0),
            last_quota_txt: SmolStr::new_static(""),
            last_footer_txt: SmolStr::new_static(""),
            last_empty_txt: SmolStr::new_static(""),
            empty_visible: false,
            last_catalog_rev: None,
            last_catalog_loading: false,
            last_catalog_failed: false,
            last_session_limit: None,
            last_query: SmolStr::new_static(""),
            last_scope: OwnedScope::All,
            sync_count: 0,
        }
    }

    pub fn has_dirty(&self) -> bool {
        self.is_open()
            && (self.draft.borrow().dirty
                || self.rail_scroll_dirty.get()
                || self.list_scroll_dirty.get())
    }

    pub const fn sync_count(&self) -> u64 {
        self.sync_count
    }

    pub fn category_selected_count(&self, cat_idx: usize) -> usize {
        self.draft
            .borrow()
            .selected_count_by_cat
            .get(cat_idx)
            .copied()
            .unwrap_or(0)
    }

    pub fn is_open(&self) -> bool {
        self.modal.is_some()
    }

    pub fn modal_id(&self) -> Option<PopupId> {
        self.modal.as_ref().map(|m| m.id())
    }

    pub fn open(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        tr: &Translate,
        config: &MarketIndicesConfig,
        catalog: Option<&MarketIndicesCatalog>,
        session_limit: Option<u32>,
        actions: &ActionQueue,
    ) {
        if self.modal.is_some() {
            return;
        }
        bump_selector_pool_rebuild();
        *self.shared_catalog.borrow_mut() = catalog.cloned();
        *self.shared_actions.borrow_mut() = Some(Rc::clone(actions));
        let eff_limit = session_limit.map_or(MAX_SELECTED_INDICES, |l| {
            (l as usize).min(MAX_SELECTED_INDICES)
        });

        {
            let mut d = self.draft.borrow_mut();
            d.scope = OwnedScope::All;
            d.query = SmolStr::new_static("");
            d.limit = eff_limit;
            d.selected_order = config.selection().to_vec();
            d.selected_set.clear();
            for item in config.selection() {
                d.selected_set.insert(item.topic.clone());
            }
            d.rebuild_category_counts(catalog);
            d.compare_topics = config.compare_topics.clone();
            d.pinned = config.pinned.clone();
            d.rail_scroll_y = 0.0;
            d.list_scroll_y = 0.0;
            d.filtered_indices.clear();
            d.dirty = true;
        }
        self.rail_scroll_dirty.set(false);
        self.list_scroll_dirty.set(false);

        let mut ctx = UiContext::new(window, std::sync::Arc::new(theme.clone()));
        let p = ctx.theme.palette;
        let sp = ctx.theme.spacing;

        let q_dis = Rc::clone(actions);
        let mh = ModalShell::new(tr.text("widget.market_indices.selector.title"))
            .preset(ModalPreset::SplitPicker)
            .width(px(MODAL_W))
            .max_height(px(MODAL_MAX_H))
            .show_footer(true)
            .dismissible(true)
            .animate_enter(false)
            .mount(
                &mut ctx,
                Some(Box::new(move |pid, _| {
                    q_dis.borrow_mut().push(ViewAction::PopupDismissed(pid));
                })),
            );

        let body_split = mount_box_plain(
            &mut ctx,
            mh.body(),
            row_w(sp.sm.0)
                .height(px(420.0))
                .flex_grow(1.0)
                .min_height(px(260.0))
                .overflow_hidden(),
        );

        let rail_stage = ctx.mount_box(
            body_split,
            ls().relative()
                .width(px(RAIL_W))
                .height_percent(1.0)
                .flex_shrink(0.0)
                .overflow_hidden(),
            bg_vis(p.section_card, ctx.theme.radius.base).with_border(px(1.0), p.divider),
        );

        let rail_rows_layer = mount_box_plain(
            &mut ctx,
            rail_stage,
            ls().absolute()
                .inset_xy(px(0.0), px(0.0))
                .width_percent(1.0)
                .height(px(1_400.0)),
        );
        ctx.window.set_pointer_transparent(rail_rows_layer, true);

        let draft_rail_sb = Rc::clone(&self.draft);
        let dirty_rail_sb = Rc::clone(&self.rail_scroll_dirty);
        let rail_scrollbar = OverlayScrollbar::vertical().mount(&mut ctx, rail_stage, move |ny| {
            draft_rail_sb.borrow_mut().rail_scroll_y = ny.max(0.0);
            dirty_rail_sb.set(true);
        });
        for phase in [EventPhase::Target, EventPhase::Bubble] {
            let draft_rail_wh = Rc::clone(&self.draft);
            let dirty_rail_wh = Rc::clone(&self.rail_scroll_dirty);
            ctx.window.on_event(rail_stage, phase, move |ev, _| {
                if let RoutedEvent::Scroll { delta_y, .. } = ev.event {
                    let mut d = draft_rail_wh.borrow_mut();
                    d.rail_scroll_y = (d.rail_scroll_y - delta_y * 30.0).max(0.0);
                    dirty_rail_wh.set(true);
                    return Propagation::Stop;
                }
                Propagation::Continue
            });
        }

        let mut rail_slots = Vec::with_capacity(RAIL_POOL);
        for slot_idx in 0..RAIL_POOL {
            rail_slots.push(Self::mount_rail_slot(
                &mut ctx,
                rail_rows_layer,
                slot_idx,
                Rc::clone(&self.draft),
            ));
        }

        let right_col = mount_box_plain(
            &mut ctx,
            body_split,
            col_w(sp.xs.0)
                .flex_grow(1.0)
                .height_percent(1.0)
                .min_width(px(0.0))
                .overflow_hidden(),
        );

        let top_bar = mount_box_plain(
            &mut ctx,
            right_col,
            row_w(sp.xs.0).align_center().flex_shrink(0.0),
        );
        let draft_search = Rc::clone(&self.draft);
        let draft_submit = Rc::clone(&self.draft);
        let search_input = SearchInput::new("")
            .placeholder(tr.text("widget.market_indices.selector.filter_placeholder"))
            .size(ControlSize::Xs)
            .a11y_label(tr.text("widget.market_indices.selector.filter_placeholder"))
            .mount_with(
                &mut ctx,
                top_bar,
                move |q| {
                    let mut d = draft_search.borrow_mut();
                    d.query = q;
                    d.list_scroll_y = 0.0;
                    d.dirty = true;
                },
                move |q| {
                    let mut d = draft_submit.borrow_mut();
                    d.query = q;
                    d.list_scroll_y = 0.0;
                    d.dirty = true;
                },
            );
        let _ = ctx.window.set_layout_style(
            search_input.root(),
            ls().flex_grow(1.0).min_width(px(140.0)),
        );
        let quota_badge = Badge::new("")
            .tone(BadgeTone::Neutral)
            .mount(&mut ctx, top_bar);

        let batch_row = mount_box_plain(
            &mut ctx,
            right_col,
            row_w(sp.xs.0).align_center().flex_shrink(0.0),
        );
        let cat_rc_1 = Rc::clone(&self.shared_catalog);
        let act_sel_cat = Rc::clone(&self.shared_actions);
        let draft_sel_cat = Rc::clone(&self.draft);
        let select_cat_btn = Button::new(tr.text("widget.market_indices.selector.select_category"))
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .mount_with(&mut ctx, batch_row, move || {
                let mut d = draft_sel_cat.borrow_mut();
                let cat = match &d.scope {
                    OwnedScope::Category(cat) => cat.clone(),
                    _ => return,
                };
                if let Some(ref c) = *cat_rc_1.borrow()
                    && let Some(cat_idx) = c.category_index_of(cat.as_str())
                {
                    let mut capped = false;
                    let mut added = 0usize;
                    for &idx in c.category_indices(cat_idx) {
                        let Some(desc) = c.indices.get(idx) else {
                            continue;
                        };
                        if !d.selected_set.contains(&desc.index.topic) {
                            if d.selected_order.len() < d.limit {
                                d.selected_set.insert(desc.index.topic.clone());
                                d.selected_order.push(desc.index.clone());
                                added += 1;
                            } else {
                                capped = true;
                            }
                        }
                    }
                    if added > 0
                        && let Some(cnt) = d.selected_count_by_cat.get_mut(cat_idx)
                    {
                        *cnt = cnt.saturating_add(added);
                    }
                    if capped && let Some(ref q) = *act_sel_cat.borrow() {
                        q.borrow_mut().push(ViewAction::SelectorQuotaReached);
                    }
                    d.dirty = true;
                }
            });

        let cat_rc_2 = Rc::clone(&self.shared_catalog);
        let draft_clr_cat = Rc::clone(&self.draft);
        let clear_cat_btn = Button::new(tr.text("widget.market_indices.selector.clear_category"))
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .mount_with(&mut ctx, batch_row, move || {
                let cat = match &draft_clr_cat.borrow().scope {
                    OwnedScope::Category(cat) => cat.clone(),
                    _ => return,
                };
                if let Some(ref c) = *cat_rc_2.borrow()
                    && let Some(cat_idx) = c.category_index_of(cat.as_str())
                {
                    let to_remove: AHashSet<MarketIndexTopic> = c
                        .category_indices(cat_idx)
                        .iter()
                        .filter_map(|&idx| c.indices.get(idx).map(|d| d.index.topic.clone()))
                        .collect();
                    let mut d = draft_clr_cat.borrow_mut();
                    d.selected_order
                        .retain(|item| !to_remove.contains(&item.topic));
                    d.selected_set.retain(|t| !to_remove.contains(t));
                    d.compare_topics.retain(|t| !to_remove.contains(t));
                    d.pinned.retain(|t| !to_remove.contains(t));
                    if let Some(cnt) = d.selected_count_by_cat.get_mut(cat_idx) {
                        *cnt = 0;
                    }
                    d.dirty = true;
                }
            });

        let draft_clr_all = Rc::clone(&self.draft);
        let clear_all_btn = Button::new(tr.text("widget.market_indices.selector.clear_all"))
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Xs)
            .mount_with(&mut ctx, batch_row, move || {
                let mut d = draft_clr_all.borrow_mut();
                d.selected_order.clear();
                d.selected_set.clear();
                d.selected_count_by_cat.fill(0);
                d.compare_topics.clear();
                d.pinned.clear();
                d.dirty = true;
            });

        let _ = Separator::horizontal().mount(&mut ctx, right_col);

        let list_stage = mount_box_plain(
            &mut ctx,
            right_col,
            ls().relative()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_height(px(120.0))
                .overflow_hidden(),
        );
        let list_rows_layer = mount_box_plain(
            &mut ctx,
            list_stage,
            ls().absolute()
                .inset_xy(px(0.0), px(0.0))
                .width_percent(1.0)
                .height(px(1_400.0)),
        );
        ctx.window.set_pointer_transparent(list_rows_layer, true);

        let draft_list_sb = Rc::clone(&self.draft);
        let dirty_list_sb = Rc::clone(&self.list_scroll_dirty);
        let list_scrollbar = OverlayScrollbar::vertical().mount(&mut ctx, list_stage, move |ny| {
            draft_list_sb.borrow_mut().list_scroll_y = ny.max(0.0);
            dirty_list_sb.set(true);
        });
        for phase in [EventPhase::Target, EventPhase::Bubble] {
            let draft_list_wh = Rc::clone(&self.draft);
            let dirty_list_wh = Rc::clone(&self.list_scroll_dirty);
            ctx.window.on_event(list_stage, phase, move |ev, _| {
                if let RoutedEvent::Scroll { delta_y, .. } = ev.event {
                    let mut d = draft_list_wh.borrow_mut();
                    d.list_scroll_y = (d.list_scroll_y - delta_y * 36.0).max(0.0);
                    dirty_list_wh.set(true);
                    return Propagation::Stop;
                }
                Propagation::Continue
            });
        }

        let empty_label = mount_text_role(&mut ctx, list_stage, "", TextRole::Meta, p.text_muted);
        let _ = ctx
            .window
            .set_layout_style(empty_label, ls().display_none());

        let mut list_slots = Vec::with_capacity(LIST_POOL);
        for slot_idx in 0..LIST_POOL {
            list_slots.push(Self::mount_list_slot(
                &mut ctx,
                list_rows_layer,
                slot_idx,
                Rc::clone(&self.draft),
                Rc::clone(&self.shared_catalog),
                Rc::clone(&self.shared_actions),
            ));
        }

        let footer = mh.footer().expect("split picker footer");
        let footer_status_label = mount_tabular_text(
            &mut ctx,
            footer,
            "",
            TextRole::Meta,
            p.text_secondary,
            TextAlign::Start,
            ls().flex_grow(1.0).min_width(px(0.0)),
        );
        let q_cancel = Rc::clone(actions);
        let cancel_btn = Button::new(tr.text("widget.market_indices.selector.cancel"))
            .tone(ButtonTone::Default)
            .size(ControlSize::Sm)
            .mount_with(&mut ctx, footer, move || {
                q_cancel.borrow_mut().push(ViewAction::CloseSelector);
            });
        let q_confirm = Rc::clone(actions);
        let draft_confirm = Rc::clone(&self.draft);
        let confirm_btn = Button::new(tr.text("widget.market_indices.selector.confirm"))
            .tone(ButtonTone::Primary)
            .size(ControlSize::Sm)
            .mount_with(&mut ctx, footer, move || {
                let d = draft_confirm.borrow();
                if d.selected_order.is_empty() {
                    return;
                }
                q_confirm
                    .borrow_mut()
                    .push(ViewAction::ApplySelectorConfirm {
                        selection: d.selected_order.clone(),
                        compare_topics: d.compare_topics.clone(),
                        pinned: d.pinned.clone(),
                    });
            });

        self.modal = Some(mh);
        self.search_input = Some(search_input);
        self.quota_badge = Some(quota_badge);
        self.select_cat_btn = Some(select_cat_btn);
        self.clear_cat_btn = Some(clear_cat_btn);
        self.clear_all_btn = Some(clear_all_btn);
        self.confirm_btn = Some(confirm_btn);
        self.cancel_btn = Some(cancel_btn);
        self.footer_status_label = Some(footer_status_label);
        self.empty_label = Some(empty_label);
        self.rail_stage = Some(rail_stage);
        self.rail_rows_layer = Some(rail_rows_layer);
        self.rail_scrollbar = Some(rail_scrollbar);
        self.rail_slots = rail_slots;
        self.list_stage = Some(list_stage);
        self.list_rows_layer = Some(list_rows_layer);
        self.list_scrollbar = Some(list_scrollbar);
        self.list_slots = list_slots;
        self.last_rail_ty = 0.0;
        self.last_list_ty = 0.0;
        self.last_rail_sb = (-1.0, -1.0, -1.0);
        self.last_list_sb = (-1.0, -1.0, -1.0);
        self.last_quota_txt = SmolStr::new_static("");
        self.last_footer_txt = SmolStr::new_static("");
        self.last_empty_txt = SmolStr::new_static("");
        self.empty_visible = false;
        self.last_catalog_rev = None;
    }

    fn mount_rail_slot(
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        slot_idx: usize,
        draft: Rc<RefCell<DraftState>>,
    ) -> RailSlot {
        let p = ctx.theme.palette;
        let sp = ctx.theme.spacing;
        let slot_y = 4.0 + (slot_idx as f32) * RAIL_ROW_H;
        let root = ctx.mount_box(
            parent,
            row_c(sp.xs.0)
                .absolute()
                .inset_xy(px(4.0), px(slot_y))
                .width(px(RAIL_W - 10.0))
                .height(px(RAIL_ROW_H))
                .padding(LogicalEdges::xy(sp.xs, px(0.0))),
            bg_vis(ui::color::Color::TRANSPARENT, ctx.theme.radius.base),
        );
        configure_interactive_node(
            ctx,
            root,
            accesskit::Role::Button,
            SmolStr::new_static(""),
            Cursor::Pointer,
        );
        ctx.window
            .set_motion_scalar(root, PropertyKind::Opacity, 0.0);
        ctx.window.set_pointer_transparent(root, true);
        ctx.set_a11y_hidden(root, true);

        let label = mount_ellipsis(ctx, root, "", TextRole::ControlLabel, p.text_primary);
        let count_label = mount_tabular_text(
            ctx,
            root,
            "",
            TextRole::Meta,
            p.text_muted,
            TextAlign::End,
            ls().flex_shrink(0.0),
        );
        let bound_scope: Rc<RefCell<Option<OwnedScope>>> = Rc::new(RefCell::new(None));
        let bound_ref = Rc::clone(&bound_scope);
        ctx.window.on_event(root, EventPhase::Target, move |ev, _| {
            if matches!(
                ev.event,
                RoutedEvent::PointerUp {
                    button: PointerButton::Primary,
                    ..
                }
            ) && let Some(sc) = bound_ref.borrow().clone()
            {
                let mut d = draft.borrow_mut();
                d.scope = sc;
                d.list_scroll_y = 0.0;
                d.dirty = true;
                return Propagation::Stop;
            }
            Propagation::Continue
        });

        RailSlot {
            root,
            label,
            count_label,
            bound_scope,
            visible: false,
            last_active: false,
            last_label: SmolStr::new_static(""),
            last_count: SmolStr::new_static(""),
        }
    }

    fn mount_list_slot(
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        slot_idx: usize,
        draft: Rc<RefCell<DraftState>>,
        catalog: Rc<RefCell<Option<MarketIndicesCatalog>>>,
        actions: Rc<RefCell<Option<ActionQueue>>>,
    ) -> SelectorRowSlot {
        let p = ctx.theme.palette;
        let sp = ctx.theme.spacing;
        let slot_y = (slot_idx as f32) * LIST_ROW_H;
        let root = ctx.mount_box(
            parent,
            row_c(sp.xs.0)
                .absolute()
                .inset_xy(px(0.0), px(slot_y))
                .width_percent(1.0)
                .height(px(LIST_ROW_H))
                .padding(LogicalEdges::xy(sp.sm, px(0.0))),
            VisualStyle::default().with_border(px(1.0), p.divider),
        );
        configure_interactive_node(
            ctx,
            root,
            accesskit::Role::ListBoxOption,
            SmolStr::new_static(""),
            Cursor::Pointer,
        );
        ctx.window
            .set_motion_scalar(root, PropertyKind::Opacity, 0.0);
        ctx.window.set_pointer_transparent(root, true);
        ctx.set_a11y_hidden(root, true);

        let check_box = ctx.mount_box(
            root,
            row_c(0.0)
                .size(px(16.0), px(16.0))
                .justify_center()
                .flex_shrink(0.0),
            bg_vis(p.control, ctx.theme.radius.base).with_border(px(1.0), p.divider),
        );
        ctx.window.set_pointer_transparent(check_box, true);
        let check_icon = Icon::new(IconName::Check)
            .size(IconSize::Xs.px())
            .color(p.text_primary)
            .mount(ctx, check_box);
        ctx.window.set_pointer_transparent(check_icon, true);
        ctx.window
            .set_motion_scalar(check_icon, PropertyKind::Opacity, 0.0);

        let code_label = mount_tabular_text(
            ctx,
            root,
            "",
            TextRole::ControlLabel,
            p.text_primary,
            TextAlign::Start,
            ls().width(px(84.0)).flex_shrink(0.0),
        );
        let name_label = mount_ellipsis(ctx, root, "", TextRole::ControlLabel, p.text_primary);
        let cat_label = mount_tabular_text(
            ctx,
            root,
            "",
            TextRole::Meta,
            p.text_muted,
            TextAlign::End,
            ls().width(px(96.0)).flex_shrink(0.0),
        );
        let featured_box = ctx.mount_box(
            root,
            row_c(0.0)
                .width(px(64.0))
                .height(px(18.0))
                .padding(LogicalEdges::xy(px(6.0), px(0.0)))
                .justify_center()
                .flex_shrink(0.0),
            bg_vis(p.accent_soft, ctx.theme.radius.base).with_opacity(0.0),
        );
        ctx.window.set_pointer_transparent(featured_box, true);
        let featured_lbl = mount_tabular_text(
            ctx,
            featured_box,
            "",
            TextRole::CompactLabel,
            p.accent,
            TextAlign::Center,
            ls().width_percent(1.0),
        );

        let bound_catalog_idx: Rc<RefCell<Option<usize>>> = Rc::new(RefCell::new(None));
        let bound_ref = Rc::clone(&bound_catalog_idx);
        ctx.window.on_event(root, EventPhase::Target, move |ev, _| {
            if matches!(
                ev.event,
                RoutedEvent::PointerUp {
                    button: PointerButton::Primary,
                    ..
                }
            ) && let Some(cidx) = *bound_ref.borrow()
                && let Some(ref cat) = *catalog.borrow()
                && let Some(desc) = cat.indices.get(cidx)
            {
                let mut d = draft.borrow_mut();
                let topic = &desc.index.topic;
                let cat_idx = cat.category_idx_for_index(cidx);
                if d.selected_set.contains(topic) {
                    d.selected_set.remove(topic);
                    d.selected_order.retain(|i| &i.topic != topic);
                    d.compare_topics.retain(|t| t != topic);
                    d.pinned.retain(|t| t != topic);
                    if let Some(ci) = cat_idx
                        && let Some(cnt) = d.selected_count_by_cat.get_mut(ci)
                    {
                        *cnt = cnt.saturating_sub(1);
                    }
                } else if d.selected_order.len() < d.limit {
                    d.selected_set.insert(topic.clone());
                    d.selected_order.push(desc.index.clone());
                    if let Some(ci) = cat_idx
                        && let Some(cnt) = d.selected_count_by_cat.get_mut(ci)
                    {
                        *cnt = cnt.saturating_add(1);
                    }
                } else if let Some(ref q) = *actions.borrow() {
                    q.borrow_mut().push(ViewAction::SelectorQuotaReached);
                }
                d.dirty = true;
                return Propagation::Stop;
            }
            Propagation::Continue
        });

        SelectorRowSlot {
            root,
            check_box,
            check_icon,
            name_label,
            code_label,
            cat_label,
            featured_box,
            featured_lbl,
            bound_catalog_idx,
            visible: false,
            last_checked: false,
            last_featured: false,
            last_name: SmolStr::new_static(""),
            last_code: SmolStr::new_static(""),
            last_cat: SmolStr::new_static(""),
            last_featured_txt: SmolStr::new_static(""),
        }
    }

    pub fn sync(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        tr: &Translate,
        locale: Locale,
        catalog: Option<&MarketIndicesCatalog>,
        catalog_loading: bool,
        catalog_failed: bool,
        session_limit: Option<u32>,
        force_styles: bool,
    ) {
        if self.modal.is_none() {
            return;
        }
        self.sync_count = self.sync_count.wrapping_add(1);
        let rail_scrolled = self.rail_scroll_dirty.replace(false);
        let list_scrolled = self.list_scroll_dirty.replace(false);
        let p = theme.palette;
        let eff_limit = session_limit.map_or(MAX_SELECTED_INDICES, |l| {
            (l as usize).min(MAX_SELECTED_INDICES)
        });
        let cat_rev = catalog.map(|c| c.revision);
        let catalog_changed = self.last_catalog_rev != cat_rev
            || self.last_catalog_loading != catalog_loading
            || self.last_catalog_failed != catalog_failed
            || self.last_session_limit != session_limit;
        self.last_catalog_loading = catalog_loading;
        self.last_catalog_failed = catalog_failed;
        self.last_session_limit = session_limit;

        {
            let mut d = self.draft.borrow_mut();
            d.limit = eff_limit;
            if d.counts_catalog_rev != cat_rev {
                d.rebuild_category_counts(catalog);
            }
        }
        let limit_val = session_limit.unwrap_or(MAX_SELECTED_INDICES as u32);
        let featured_lbl = tr.text("widget.market_indices.selector.featured_badge");

        let (scope_snapshot, query_snapshot, sel_count, rail_scroll, list_scroll, dirty) = {
            let d = self.draft.borrow();
            (
                d.scope.clone(),
                d.query.clone(),
                d.selected_order.len(),
                d.rail_scroll_y,
                d.list_scroll_y,
                d.dirty,
            )
        };

        if self.last_catalog_rev != cat_rev
            || (catalog.is_some() && self.shared_catalog.borrow().is_none())
        {
            *self.shared_catalog.borrow_mut() = catalog.cloned();
        }
        let need_filter = dirty
            || self.last_catalog_rev != cat_rev
            || self.last_query != query_snapshot
            || self.last_scope != scope_snapshot;

        let scroll_only =
            (rail_scrolled || list_scrolled) && !need_filter && !catalog_changed && !force_styles;

        if !scroll_only {
            let quota_txt = if sel_count >= MAX_SELECTED_INDICES {
                tr.text("widget.market_indices.selector.quota_full")
            } else {
                format_smolstr!("{sel_count} / {limit_val}")
            };
            let quota_tone = if sel_count >= eff_limit {
                BadgeTone::Warning
            } else {
                BadgeTone::Neutral
            };
            if force_styles || self.last_quota_txt != quota_txt {
                self.last_quota_txt = quota_txt.clone();
                if let Some(ref mut qb) = self.quota_badge {
                    qb.set_content(window, quota_txt, quota_tone, theme);
                }
            }

            let footer_txt = if sel_count == 0 {
                tr.text("widget.market_indices.select_at_least_one")
            } else {
                t!(
                    tr,
                    "widget.market_indices.selector.selection_count",
                    current = sel_count,
                    limit = limit_val
                )
            };
            if let Some(fnid) = self.footer_status_label {
                set_text_if_changed(window, fnid, &mut self.last_footer_txt, footer_txt);
                if force_styles {
                    window.set_text_color(fnid, p.text_secondary);
                }
            }

            let in_cat_scope = matches!(scope_snapshot, OwnedScope::Category(_));
            if let Some(ref mut btn) = self.select_cat_btn {
                let _ = btn.set_disabled(window, !in_cat_scope || catalog.is_none(), theme);
            }
            if let Some(ref mut btn) = self.clear_cat_btn {
                let _ = btn.set_disabled(window, !in_cat_scope || catalog.is_none(), theme);
            }
            if let Some(ref mut btn) = self.clear_all_btn {
                let _ = btn.set_disabled(window, sel_count == 0, theme);
            }
            if let Some(ref mut btn) = self.confirm_btn {
                let _ = btn.set_disabled(window, sel_count == 0, theme);
            }
        }

        if need_filter {
            self.last_catalog_rev = cat_rev;
            self.last_query = query_snapshot;
            self.last_scope = scope_snapshot;
            let mut d = self.draft.borrow_mut();
            d.dirty = false;
            if let Some(cat) = catalog {
                let scope_copy = d.scope.clone();
                let effective_scope =
                    if !d.query.trim().is_empty() && !matches!(scope_copy, OwnedScope::Selected) {
                        SelectorScope::All
                    } else {
                        match &scope_copy {
                            OwnedScope::All => SelectorScope::All,
                            OwnedScope::Featured => SelectorScope::Featured,
                            OwnedScope::Selected => SelectorScope::Selected,
                            OwnedScope::Category(code) => SelectorScope::Category(code.as_str()),
                        }
                    };
                let set_snap = d.selected_set.clone();
                let q_snap = d.query.clone();
                filter_catalog_indices_into(
                    cat,
                    effective_scope,
                    q_snap.as_str(),
                    &set_snap,
                    &mut d.filtered_indices,
                );
            } else {
                d.filtered_indices.clear();
            }
        }

        if !scroll_only || rail_scrolled {
            self.sync_rail(
                window,
                theme,
                tr,
                locale,
                catalog,
                rail_scroll,
                force_styles,
            );
        }
        if !scroll_only || list_scrolled {
            self.sync_list(
                window,
                theme,
                tr,
                locale,
                catalog,
                catalog_loading,
                catalog_failed,
                list_scroll,
                featured_lbl,
                force_styles,
            );
        }
    }

    fn sync_rail(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        tr: &Translate,
        locale: Locale,
        catalog: Option<&MarketIndicesCatalog>,
        rail_scroll: f32,
        force_styles: bool,
    ) {
        let Some(rail_stage) = self.rail_stage else {
            return;
        };
        let stage_h = window
            .node_geometry(rail_stage)
            .map_or(380.0, |g| g.world_rect.size.height.0)
            .max(60.0);

        let cat_count = catalog.map_or(0, |c| c.categories.len());
        let total_entries = 3 + cat_count;
        let all_count = catalog.map_or(0, |c| c.indices.len());
        let feat_count = catalog.map_or(0, MarketIndicesCatalog::featured_count);

        let total_h = (total_entries as f32) * RAIL_ROW_H + 8.0;
        let max_scroll = (total_h - stage_h).max(0.0);
        let sy = clamp_f32(rail_scroll, 0.0, max_scroll);
        if (sy - rail_scroll).abs() > 0.2 {
            self.draft.borrow_mut().rail_scroll_y = sy;
        }

        if let Some(ref mut sb) = self.rail_scrollbar {
            let state = (stage_h, total_h, sy);
            if force_styles
                || (state.0 - self.last_rail_sb.0).abs() > 0.25
                || (state.1 - self.last_rail_sb.1).abs() > 0.25
                || (state.2 - self.last_rail_sb.2).abs() > 0.25
            {
                self.last_rail_sb = state;
                sb.sync(window, stage_h, total_h, sy);
            }
            if force_styles {
                sb.sync_theme(window, theme);
            }
        }

        let p = theme.palette;
        let first_idx = ((sy / RAIL_ROW_H).floor() as usize).min(total_entries);
        let frac = sy - (first_idx as f32) * RAIL_ROW_H;
        let next_ty = -frac;
        if let Some(layer) = self.rail_rows_layer
            && (force_styles || (self.last_rail_ty - next_ty).abs() > 0.05)
        {
            self.last_rail_ty = next_ty;
            let _ = window.set_visual_style(
                layer,
                VisualStyle::default().with_transform(TransformStyle {
                    translate: LogicalPoint::new(px(0.0), px(next_ty)),
                    ..TransformStyle::default()
                }),
            );
        }

        let d = self.draft.borrow();
        let sel_count = d.selected_order.len();
        let active_scope = &d.scope;

        let mut s_cursor = 0usize;
        for entry_idx in first_idx..total_entries {
            if (s_cursor as f32) * RAIL_ROW_H - frac > stage_h + RAIL_ROW_H
                || s_cursor >= self.rail_slots.len()
            {
                break;
            }
            let (sc, lbl, cnt) = match entry_idx {
                0 => (
                    OwnedScope::All,
                    tr.text("widget.market_indices.selector.virtual_all"),
                    all_count,
                ),
                1 => (
                    OwnedScope::Featured,
                    tr.text("widget.market_indices.selector.virtual_featured"),
                    feat_count,
                ),
                2 => (
                    OwnedScope::Selected,
                    tr.text("widget.market_indices.selector.virtual_selected"),
                    sel_count,
                ),
                n => {
                    let cat_idx = n - 3;
                    let Some(cat) = catalog else {
                        break;
                    };
                    let c = &cat.categories[cat_idx];
                    let cnt = d.selected_count_by_cat.get(cat_idx).copied().unwrap_or(0);
                    (
                        OwnedScope::Category(c.code.clone()),
                        SmolStr::new(c.name.get(locale)),
                        cnt,
                    )
                }
            };
            let slot = &mut self.rail_slots[s_cursor];
            s_cursor += 1;
            if !slot.visible {
                slot.visible = true;
                window.set_motion_scalar(slot.root, PropertyKind::Opacity, 1.0);
                window.set_pointer_transparent(slot.root, false);
                window.set_a11y_hidden(slot.root, false);
            }
            let is_active = sc == *active_scope;
            *slot.bound_scope.borrow_mut() = Some(sc);
            if force_styles || slot.last_active != is_active {
                slot.last_active = is_active;
                let bg = if is_active {
                    p.accent_soft
                } else {
                    ui::color::Color::TRANSPARENT
                };
                let _ = window.set_visual_style(slot.root, bg_vis(bg, theme.radius.base));
                window.set_text_color(
                    slot.label,
                    if is_active { p.accent } else { p.text_primary },
                );
            }
            if set_text_if_changed(window, slot.label, &mut slot.last_label, lbl.clone()) {
                window.set_a11y_label(slot.root, lbl);
            }
            let cnt_txt = format_smolstr!("{cnt}");
            set_text_if_changed(window, slot.count_label, &mut slot.last_count, cnt_txt);
        }
        drop(d);

        for slot in self.rail_slots.iter_mut().skip(s_cursor) {
            if slot.visible {
                slot.visible = false;
                *slot.bound_scope.borrow_mut() = None;
                window.set_motion_scalar(slot.root, PropertyKind::Opacity, 0.0);
                window.set_pointer_transparent(slot.root, true);
                window.set_a11y_hidden(slot.root, true);
            }
        }
    }

    fn sync_list(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        tr: &Translate,
        locale: Locale,
        catalog: Option<&MarketIndicesCatalog>,
        catalog_loading: bool,
        catalog_failed: bool,
        list_scroll: f32,
        featured_lbl: SmolStr,
        force_styles: bool,
    ) {
        let Some(list_stage) = self.list_stage else {
            return;
        };
        let stage_h = window
            .node_geometry(list_stage)
            .map_or(340.0, |g| g.world_rect.size.height.0)
            .max(60.0);

        let d = self.draft.borrow();
        let count = d.filtered_indices.len();
        let total_h = (count as f32) * LIST_ROW_H;
        let max_scroll = (total_h - stage_h).max(0.0);
        let sy = clamp_f32(list_scroll, 0.0, max_scroll);

        let show_empty = (catalog_loading && catalog.is_none())
            || (catalog_failed && catalog.is_none())
            || count == 0;
        if let Some(empty_nid) = self.empty_label {
            if self.empty_visible != show_empty {
                self.empty_visible = show_empty;
                let _ = window.set_layout_style(
                    empty_nid,
                    if show_empty {
                        ls().absolute().inset_xy(px(16.0), px(40.0))
                    } else {
                        ls().display_none()
                    },
                );
            }
            let empty_txt = if catalog_loading && catalog.is_none() {
                tr.text("widget.market_indices.selector.loading")
            } else if catalog_failed && catalog.is_none() {
                tr.text("widget.market_indices.selector.load_failed")
            } else if count == 0 {
                if !d.query.trim().is_empty() {
                    tr.text("widget.market_indices.selector.empty_filtered")
                } else if matches!(d.scope, OwnedScope::Selected) {
                    tr.text("widget.market_indices.selector.empty_selected")
                } else {
                    tr.text("widget.market_indices.selector.empty")
                }
            } else {
                SmolStr::new_static("")
            };
            set_text_if_changed(window, empty_nid, &mut self.last_empty_txt, empty_txt);
        }

        if let Some(ref mut sb) = self.list_scrollbar {
            let state = (stage_h, total_h, sy);
            if force_styles
                || (state.0 - self.last_list_sb.0).abs() > 0.25
                || (state.1 - self.last_list_sb.1).abs() > 0.25
                || (state.2 - self.last_list_sb.2).abs() > 0.25
            {
                self.last_list_sb = state;
                sb.sync(window, stage_h, total_h, sy);
            }
            if force_styles {
                sb.sync_theme(window, theme);
            }
        }

        let p = theme.palette;
        let first_idx = ((sy / LIST_ROW_H).floor() as usize).min(count);
        let frac = sy - (first_idx as f32) * LIST_ROW_H;
        let next_ty = -frac;
        if let Some(layer) = self.list_rows_layer
            && (force_styles || (self.last_list_ty - next_ty).abs() > 0.05)
        {
            self.last_list_ty = next_ty;
            let _ = window.set_visual_style(
                layer,
                VisualStyle::default().with_transform(TransformStyle {
                    translate: LogicalPoint::new(px(0.0), px(next_ty)),
                    ..TransformStyle::default()
                }),
            );
        }

        let mut s_cursor = 0usize;

        if let Some(cat) = catalog {
            for pos_idx in first_idx..count {
                if (s_cursor as f32) * LIST_ROW_H - frac > stage_h + LIST_ROW_H
                    || s_cursor >= self.list_slots.len()
                {
                    break;
                }
                let cat_idx = d.filtered_indices[pos_idx];
                let Some(desc) = cat.indices.get(cat_idx) else {
                    continue;
                };
                let slot = &mut self.list_slots[s_cursor];
                s_cursor += 1;
                if !slot.visible {
                    slot.visible = true;
                    window.set_motion_scalar(slot.root, PropertyKind::Opacity, 1.0);
                    window.set_pointer_transparent(slot.root, false);
                    window.set_a11y_hidden(slot.root, false);
                }
                *slot.bound_catalog_idx.borrow_mut() = Some(cat_idx);

                let checked = d.selected_set.contains(&desc.index.topic);
                if force_styles || slot.last_checked != checked {
                    slot.last_checked = checked;
                    let (bg, border) = if checked {
                        (p.accent, p.accent)
                    } else {
                        (p.control, p.divider)
                    };
                    let _ = window.set_visual_style(
                        slot.check_box,
                        bg_vis(bg, theme.radius.base).with_border(px(1.0), border),
                    );
                    window.set_motion_scalar(
                        slot.check_icon,
                        PropertyKind::Opacity,
                        if checked { 1.0 } else { 0.0 },
                    );
                    if force_styles {
                        Icon::new(IconName::Check)
                            .size(IconSize::Xs.px())
                            .color(p.text_primary)
                            .update_node(window, slot.check_icon, p.text_primary);
                    }
                    let row_bg = if checked {
                        blend_over(p.accent_soft, p.canvas)
                    } else {
                        ui::color::Color::TRANSPARENT
                    };
                    let _ = window.set_visual_style(
                        slot.root,
                        VisualStyle::default()
                            .with_background(row_bg)
                            .with_border(px(1.0), p.divider),
                    );
                }

                let code_txt = SmolStr::new(desc.index.topic.code());
                let name_txt = SmolStr::new(desc.index.name.get(locale));
                let cat_txt = SmolStr::new(
                    cat.category_idx_for_index(cat_idx)
                        .and_then(|ci| cat.category_name_by_index(ci, locale))
                        .unwrap_or(desc.category.as_str()),
                );
                set_text_if_changed(window, slot.code_label, &mut slot.last_code, code_txt);
                if set_text_if_changed(
                    window,
                    slot.name_label,
                    &mut slot.last_name,
                    name_txt.clone(),
                ) {
                    window.set_a11y_label(slot.root, name_txt);
                }
                set_text_if_changed(window, slot.cat_label, &mut slot.last_cat, cat_txt);

                if force_styles || slot.last_featured != desc.featured {
                    slot.last_featured = desc.featured;
                    let _ =
                        window.set_visual_style(
                            slot.featured_box,
                            bg_vis(p.accent_soft, theme.radius.base)
                                .with_opacity(if desc.featured { 1.0 } else { 0.0 }),
                        );
                }
                if desc.featured {
                    set_text_if_changed(
                        window,
                        slot.featured_lbl,
                        &mut slot.last_featured_txt,
                        featured_lbl.clone(),
                    );
                    if force_styles {
                        window.set_text_color(slot.featured_lbl, p.accent);
                    }
                }
            }
        }
        drop(d);
        if (sy - list_scroll).abs() > 0.2 {
            self.draft.borrow_mut().list_scroll_y = sy;
        }

        for slot in self.list_slots.iter_mut().skip(s_cursor) {
            if slot.visible {
                slot.visible = false;
                *slot.bound_catalog_idx.borrow_mut() = None;
                window.set_motion_scalar(slot.root, PropertyKind::Opacity, 0.0);
                window.set_pointer_transparent(slot.root, true);
                window.set_a11y_hidden(slot.root, true);
            }
        }
    }

    pub fn set_query_for_test(&mut self, query: &str) {
        let mut d = self.draft.borrow_mut();
        d.query = SmolStr::new(query);
        d.list_scroll_y = 0.0;
        d.dirty = true;
    }

    pub fn set_scroll_for_test(&mut self, list_scroll_y: f32) {
        self.draft.borrow_mut().list_scroll_y = list_scroll_y.max(0.0);
        self.list_scroll_dirty.set(true);
    }

    pub fn list_slot_count(&self) -> usize {
        self.list_slots.len()
    }

    pub fn filtered_count(&self) -> usize {
        self.draft.borrow().filtered_indices.len()
    }

    pub fn visible_list_topics(&self, catalog: &MarketIndicesCatalog) -> Vec<MarketIndexTopic> {
        let mut out = Vec::new();
        for slot in &self.list_slots {
            if slot.visible
                && let Some(idx) = *slot.bound_catalog_idx.borrow()
                && let Some(desc) = catalog.indices.get(idx)
            {
                out.push(desc.index.topic.clone());
            }
        }
        out
    }

    pub fn close(&mut self, window: &mut Window) {
        if let Some(mh) = self.modal.take() {
            window.close_overlay_immediately(mh.id());
        }
        self.search_input = None;
        self.quota_badge = None;
        self.select_cat_btn = None;
        self.clear_cat_btn = None;
        self.clear_all_btn = None;
        self.confirm_btn = None;
        self.cancel_btn = None;
        self.footer_status_label = None;
        self.empty_label = None;
        self.rail_stage = None;
        self.rail_rows_layer = None;
        self.rail_scrollbar = None;
        self.rail_slots.clear();
        self.list_stage = None;
        self.list_rows_layer = None;
        self.list_scrollbar = None;
        self.list_slots.clear();
    }
}

impl Default for SelectorModalDom {
    fn default() -> Self {
        Self::new()
    }
}

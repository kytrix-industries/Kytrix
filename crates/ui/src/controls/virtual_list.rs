use std::{cell::RefCell, hash::Hash, ops::Range, rc::Rc, sync::Arc};

use ahash::{AHashMap, AHashSet};
use smol_str::{SmolStr, format_smolstr};
use taffy::style::LengthPercentageAuto;

use crate::{
    animation::PropertyKind,
    app::Window,
    controls::scrollbar::{OverlayScrollbar, OverlayScrollbarHandle},
    kit::{
        context::{UiContext, fill_col, ls},
        interactive::wire_scroll_bubble,
        surface::EmptyState,
    },
    math::{LogicalPx, clamp_f32, px},
    style::{LayoutStyle, VisualStyle},
    theme::Theme,
    tree::{NodeId, VirtualListState},
};

pub type ScrollCallback = Rc<RefCell<dyn FnMut(f32)>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlotBinding<K> {
    pub slot: usize,
    pub key: K,
    pub visible_index: usize,
    pub reused: bool,
}

#[derive(Clone, Debug)]
pub struct KeyedSlotPool<K: Eq + Hash + Copy> {
    slot_keys: Vec<Option<K>>,
    key_to_slot: AHashMap<K, usize>,
    slot_retained: Vec<bool>,
    evicted_occupied: Vec<usize>,
    idle_empty: Vec<usize>,
    pending_new: Vec<(usize, K)>,
    seen_new: AHashSet<K>,
    bindings: Vec<SlotBinding<K>>,
    vacated: Vec<usize>,
}

impl<K: Eq + Hash + Copy> KeyedSlotPool<K> {
    pub fn with_capacity(cap: usize) -> Self {
        Self {
            slot_keys: vec![None; cap],
            key_to_slot: AHashMap::with_capacity(cap),
            slot_retained: vec![false; cap],
            evicted_occupied: Vec::with_capacity(cap),
            idle_empty: Vec::with_capacity(cap),
            pending_new: Vec::with_capacity(cap),
            seen_new: AHashSet::with_capacity(cap),
            bindings: Vec::with_capacity(cap),
            vacated: Vec::with_capacity(cap),
        }
    }

    pub fn capacity(&self) -> usize {
        self.slot_keys.len()
    }

    pub fn len(&self) -> usize {
        self.key_to_slot.len()
    }

    pub fn is_empty(&self) -> bool {
        self.key_to_slot.is_empty()
    }

    pub fn ensure_capacity(&mut self, min_cap: usize) {
        if min_cap <= self.slot_keys.len() {
            return;
        }
        self.slot_keys.resize(min_cap, None);
        self.slot_retained.resize(min_cap, false);
    }

    pub fn slot_of(&self, key: K) -> Option<usize> {
        self.key_to_slot.get(&key).copied()
    }

    pub fn key_of(&self, slot: usize) -> Option<K> {
        self.slot_keys.get(slot).copied().flatten()
    }

    pub fn bindings(&self) -> &[SlotBinding<K>] {
        &self.bindings
    }

    pub fn vacated(&self) -> &[usize] {
        &self.vacated
    }

    pub fn clear(&mut self) {
        self.bindings.clear();
        self.vacated.clear();
        for (slot, slot_key) in self.slot_keys.iter_mut().enumerate() {
            if let Some(old) = slot_key.take() {
                self.key_to_slot.remove(&old);
                self.vacated.push(slot);
            }
        }
    }

    pub fn reconcile(&mut self, visible_keys: impl IntoIterator<Item = K>) {
        let cap = self.slot_keys.len();
        self.slot_retained.fill(false);
        self.bindings.clear();
        self.vacated.clear();
        self.evicted_occupied.clear();
        self.idle_empty.clear();
        self.pending_new.clear();
        self.seen_new.clear();
        if cap == 0 {
            return;
        }

        for key in visible_keys {
            if self.bindings.len() >= cap {
                break;
            }
            if let Some(&slot) = self.key_to_slot.get(&key) {
                if !self.slot_retained[slot] {
                    self.slot_retained[slot] = true;
                    let visible_index = self.bindings.len();
                    self.bindings.push(SlotBinding {
                        slot,
                        key,
                        visible_index,
                        reused: true,
                    });
                }
            } else if self.seen_new.insert(key) {
                let visible_index = self.bindings.len();
                self.bindings.push(SlotBinding {
                    slot: usize::MAX,
                    key,
                    visible_index,
                    reused: false,
                });
                self.pending_new.push((visible_index, key));
            }
        }

        for slot in 0..cap {
            if !self.slot_retained[slot] {
                if let Some(old_key) = self.slot_keys[slot].take() {
                    self.key_to_slot.remove(&old_key);
                    self.evicted_occupied.push(slot);
                } else {
                    self.idle_empty.push(slot);
                }
            }
        }

        let mut ev_idx = 0usize;
        let mut idle_idx = 0usize;
        for &(bind_idx, key) in &self.pending_new {
            let slot = if ev_idx < self.evicted_occupied.len() {
                let s = self.evicted_occupied[ev_idx];
                ev_idx += 1;
                s
            } else {
                let s = self.idle_empty[idle_idx];
                idle_idx += 1;
                s
            };
            self.slot_keys[slot] = Some(key);
            self.key_to_slot.insert(key, slot);
            self.bindings[bind_idx].slot = slot;
        }

        self.vacated
            .extend_from_slice(&self.evicted_occupied[ev_idx..]);
    }
}

pub struct VirtualListModel {
    pub list: VirtualListState,
    pub scroll_y: LogicalPx,
    pub viewport_height: LogicalPx,
    pub keep_on_newest: bool,
}

impl VirtualListModel {
    pub fn uniform(row_count: usize, row_height: LogicalPx, viewport_height: LogicalPx) -> Self {
        Self {
            list: VirtualListState::uniform(row_count, row_height, 2),
            scroll_y: LogicalPx::ZERO,
            viewport_height,
            keep_on_newest: false,
        }
    }
    pub fn scroll_by(&mut self, delta_y: f32) -> bool {
        let dy = if delta_y.is_finite() { delta_y } else { 0.0 };
        let max_y = (self.list.total_height().0 - self.viewport_height.0).max(0.0);
        let next = clamp_f32(self.scroll_y.0 + dy, 0.0, max_y);
        let changed = (next - self.scroll_y.0).abs() > 0.25;
        self.scroll_y = px(next);
        changed
    }
    pub fn visible_range(&self) -> Range<usize> {
        self.list
            .compute_visible_range(self.scroll_y, self.viewport_height)
    }
}

widget_struct! {
    pub struct VirtualList {
        separators: bool = true,
        empty_title: Option<SmolStr> = None,
    }
    new(a11y_label: impl Into<SmolStr> => a11y_label: SmolStr = a11y_label.into())
    setters {
        const separators: bool;
        into_some empty_title: SmolStr;
    }
}

impl Default for VirtualList {
    fn default() -> Self {
        Self::new("list")
    }
}

fn pooled_row_layout(top_px: f32, row_h: LogicalPx) -> LayoutStyle {
    let mut lay = ls().column().absolute().height(row_h).overflow_hidden();
    lay.taffy.inset.left = LengthPercentageAuto::length(0.0);
    lay.taffy.inset.right = LengthPercentageAuto::length(0.0);
    lay.taffy.inset.top = LengthPercentageAuto::length(top_px);
    lay
}

struct VirtualListSlot {
    row: NodeId,
    separator: Option<NodeId>,
    content: NodeId,
    visible: bool,
    sep_visible: bool,
    row_h: f32,
    last_y: f32,
}

struct VirtualListPoolState {
    pool: KeyedSlotPool<usize>,
    slots: Vec<VirtualListSlot>,
    empty_node: Option<(NodeId, LayoutStyle)>,
    empty_visible: bool,
}

impl VirtualListPoolState {
    fn new() -> Self {
        Self {
            pool: KeyedSlotPool::with_capacity(0),
            slots: Vec::new(),
            empty_node: None,
            empty_visible: false,
        }
    }

    fn hide_slot(window: &mut Window, slot: &mut VirtualListSlot) {
        if !slot.visible {
            return;
        }
        let _ = window.set_visual_style(slot.row, VisualStyle::default().with_opacity(0.0));
        window.set_pointer_transparent(slot.row, true);
        window.set_a11y_hidden(slot.row, true);
        slot.visible = false;
    }

    fn ensure_slots(
        &mut self,
        ctx: &mut UiContext<'_>,
        rows_slot: NodeId,
        separators: bool,
        needed: usize,
        row_h: f32,
    ) {
        self.pool.ensure_capacity(needed);
        if self.slots.len() >= needed {
            return;
        }
        let hidden_vis = Arc::new(VisualStyle::default().with_opacity(0.0));
        let content_lay = Rc::new(
            ls().column()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_height(px(0.0)),
        );
        let def_vis = VisualStyle::default_arc();
        let sep_lay = Rc::new(ls().width_percent(1.0).height(px(1.0)).flex_shrink(0.0));
        let sep_vis = Arc::new(
            VisualStyle::default()
                .with_background(ctx.theme.palette.divider)
                .with_opacity(0.0),
        );
        self.slots.reserve(needed - self.slots.len());
        while self.slots.len() < needed {
            let base_top = self.slots.len() as f32 * row_h;
            let row = ctx.mount_box_rc(
                rows_slot,
                Rc::new(pooled_row_layout(base_top, px(row_h))),
                Arc::clone(&hidden_vis),
            );
            ctx.set_a11y(
                row,
                accesskit::Role::ListItem,
                SmolStr::new_static(""),
                None,
            );
            ctx.window.set_pointer_transparent(row, true);
            ctx.window.set_a11y_hidden(row, true);
            ctx.window
                .set_motion_scalar(row, PropertyKind::TranslateY, 0.0);
            let separator = separators.then(|| {
                let sep = ctx.mount_box_rc(row, Rc::clone(&sep_lay), Arc::clone(&sep_vis));
                ctx.window.set_pointer_transparent(sep, true);
                ctx.window.set_a11y_hidden(sep, true);
                sep
            });
            let content = ctx.mount_box_rc(row, Rc::clone(&content_lay), Arc::clone(&def_vis));
            self.slots.push(VirtualListSlot {
                row,
                separator,
                content,
                visible: false,
                sep_visible: false,
                row_h,
                last_y: 0.0,
            });
        }
    }
}

#[derive(Clone)]
pub struct VirtualListHandle {
    root: NodeId,
    rows_slot: NodeId,
    scrollbar: OverlayScrollbarHandle,
    separators: bool,
    empty_title: Option<SmolStr>,
    state: Rc<RefCell<VirtualListPoolState>>,
}

impl VirtualListHandle {
    pub fn root(&self) -> NodeId {
        self.root
    }

    pub fn scrollbar(&self) -> &OverlayScrollbarHandle {
        &self.scrollbar
    }

    pub fn invalidate_rows(&self) {
        self.state.borrow_mut().pool.clear();
    }

    pub fn sync_rows<F: FnMut(&mut UiContext<'_>, NodeId, usize)>(
        &self,
        ctx: &mut UiContext<'_>,
        model: &VirtualListModel,
        mut render_row: F,
    ) -> (Range<usize>, Vec<NodeId>) {
        self.sync_rows_pooled_dyn(ctx, model, &mut |ctx, content, row_idx, reused| {
            if !reused {
                ctx.window.clear_children(content);
                render_row(ctx, content, row_idx);
            }
        })
    }

    pub fn sync_rows_pooled<F: FnMut(&mut UiContext<'_>, NodeId, usize, bool)>(
        &self,
        ctx: &mut UiContext<'_>,
        model: &VirtualListModel,
        mut update_row: F,
    ) -> (Range<usize>, Vec<NodeId>) {
        self.sync_rows_pooled_dyn(ctx, model, &mut update_row)
    }

    fn sync_rows_pooled_dyn(
        &self,
        ctx: &mut UiContext<'_>,
        model: &VirtualListModel,
        update_row: &mut dyn FnMut(&mut UiContext<'_>, NodeId, usize, bool),
    ) -> (Range<usize>, Vec<NodeId>) {
        let range = model.visible_range();
        let row_h = model.list.item_height.0.max(1.0);
        let scroll_y = if model.scroll_y.0.is_finite() {
            model.scroll_y.0.max(0.0)
        } else {
            0.0
        };
        let mut st = self.state.borrow_mut();
        let mut mounted = Vec::new();
        if range.is_empty() {
            st.pool.clear();
            for slot in &mut st.slots {
                VirtualListPoolState::hide_slot(ctx.window, slot);
            }
            if let Some(title) = &self.empty_title {
                if let Some((en, ref lay)) = st.empty_node {
                    if !st.empty_visible {
                        ctx.set_layout_style(en, lay.clone());
                        st.empty_visible = true;
                    }
                } else {
                    let en = EmptyState::new(title.clone()).mount(ctx, self.rows_slot);
                    let lay = ctx.window.layout_style(en).expect("empty state layout");
                    st.empty_node = Some((en, lay));
                    st.empty_visible = true;
                }
            }
        } else {
            if let Some((en, _)) = st.empty_node
                && st.empty_visible
            {
                ctx.set_layout_style(en, ls().display_none());
                st.empty_visible = false;
            }
            st.ensure_slots(ctx, self.rows_slot, self.separators, range.len(), row_h);
            st.pool.reconcile(range.clone());
            let st_ref = &mut *st;
            for &vac in st_ref.pool.vacated() {
                VirtualListPoolState::hide_slot(ctx.window, &mut st_ref.slots[vac]);
            }
            let a11y_active = ctx.window.is_a11y_active();
            let divider_color = ctx.theme.palette.divider;
            mounted.reserve(st_ref.pool.bindings().len());
            for &binding in st_ref.pool.bindings() {
                let slot = &mut st_ref.slots[binding.slot];
                let row_idx = binding.key;
                let base_top = binding.slot as f32 * row_h;
                if (slot.row_h - row_h).abs() > 0.01 {
                    ctx.set_layout_style(slot.row, pooled_row_layout(base_top, px(row_h)));
                    slot.row_h = row_h;
                }
                let y = row_idx as f32 * row_h - scroll_y - base_top;
                if !slot.visible || (slot.last_y - y).abs() > 0.01 {
                    ctx.window
                        .set_motion_scalar(slot.row, PropertyKind::TranslateY, y);
                    slot.last_y = y;
                }
                if !slot.visible {
                    ctx.set_visual_style(slot.row, VisualStyle::default());
                    ctx.window.set_pointer_transparent(slot.row, false);
                    ctx.window.set_a11y_hidden(slot.row, false);
                    slot.visible = true;
                }
                if let Some(sep) = slot.separator {
                    let show_sep = row_idx > 0;
                    if slot.sep_visible != show_sep {
                        ctx.set_visual_style(
                            sep,
                            VisualStyle::default()
                                .with_background(divider_color)
                                .with_opacity(if show_sep { 1.0 } else { 0.0 }),
                        );
                        slot.sep_visible = show_sep;
                    }
                }
                if !binding.reused && a11y_active {
                    ctx.window
                        .set_a11y_label(slot.row, format_smolstr!("item {row_idx}"));
                }
                update_row(ctx, slot.content, row_idx, binding.reused);
                mounted.push(slot.row);
            }
        }
        drop(st);
        self.scrollbar.sync(
            ctx.window,
            model.viewport_height.0,
            model.list.total_height().0,
            scroll_y,
        );
        (range, mounted)
    }

    pub fn sync_theme(&self, window: &mut Window, theme: &Theme) {
        self.scrollbar.sync_theme(window, theme);
        let st = self.state.borrow();
        let divider = theme.palette.divider;
        for slot in &st.slots {
            if let Some(sep) = slot.separator
                && window.is_alive(sep)
            {
                let _ = window.set_visual_style(
                    sep,
                    VisualStyle::default()
                        .with_background(divider)
                        .with_opacity(if slot.sep_visible { 1.0 } else { 0.0 }),
                );
            }
        }
    }
}

impl VirtualList {
    pub fn mount(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_scroll: Option<ScrollCallback>,
        on_scroll_to: Option<ScrollCallback>,
    ) -> VirtualListHandle {
        let root = ctx.mount_box_plain(parent, fill_col().relative().overflow_hidden());
        ctx.set_a11y(root, accesskit::Role::List, self.a11y_label.clone(), None);
        if let Some(cb) = on_scroll {
            wire_scroll_bubble(ctx, root, cb);
        }
        let rows_slot = ctx.mount_box_plain(root, fill_col().relative().overflow_hidden());
        ctx.set_pointer_transparent(rows_slot);
        let scrollbar = OverlayScrollbar::vertical().mount(ctx, root, move |next_off| {
            if let Some(cb) = &on_scroll_to {
                (cb.borrow_mut())(next_off);
            }
        });
        VirtualListHandle {
            root,
            rows_slot,
            scrollbar,
            separators: self.separators,
            empty_title: self.empty_title.clone(),
            state: Rc::new(RefCell::new(VirtualListPoolState::new())),
        }
    }
}

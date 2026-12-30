use std::{cell::RefCell, hash::Hash, marker::PhantomData, ops::Range, rc::Rc, sync::Arc};

use ahash::{AHashMap, AHashSet};
use smol_str::{SmolStr, format_smolstr};
use taffy::style::LengthPercentageAuto;

use crate::{
    animation::PropertyKind,
    app::{LocalLayer, Window},
    color::Color,
    context::UiContext,
    controls::{
        feedback::BrandLoader,
        scrollbar::{OverlayScrollbar, OverlayScrollbarHandle},
        surface::EmptyState,
        text::{RetainedText, RetainedTextHandle, RetainedTextMode},
    },
    event::{KeyCode, PointerButton},
    interaction::{EventPhase, Propagation, RoutedEvent},
    internal::layout_helpers::{bg_vis, fill_col, ls, row_c},
    math::{
        LogicalEdges, LogicalPoint, LogicalRect, clamp_f32, px, scale_logical_length,
        snap_hairline_px,
    },
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextOverflow, TextWrap},
    theme::{TextRole, Theme},
    tree::{FocusPolicy, NodeId},
};

const PARK_OFFSCREEN_Y: f32 = -10_000.0;
const MIN_ROW_HEIGHT_PX: f32 = 1.0;
const MAX_VIRTUAL_ROW_SLOTS: usize = 256;
const HOVER_ROW_VEIL_OPACITY: f32 = 0.036;
const HOVER_RANGE_VEIL_OPACITY: f32 = 0.018;
const HOVER_EDGE_LINE_OPACITY: f32 = 0.42;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SlotBinding<K> {
    pub slot: usize,
    pub key: K,
    pub visible_index: usize,
    pub reused: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct KeyedSlotPool<K: Eq + Hash + Clone> {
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

impl<K: Eq + Hash + Clone> KeyedSlotPool<K> {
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

    #[cfg(test)]
    pub fn capacity(&self) -> usize {
        self.slot_keys.len()
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.key_to_slot.len()
    }

    #[cfg(test)]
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

    pub fn slot_of(&self, key: &K) -> Option<usize> {
        self.key_to_slot.get(key).copied()
    }

    #[cfg(test)]
    pub fn key_of(&self, slot: usize) -> Option<&K> {
        self.slot_keys.get(slot).and_then(Option::as_ref)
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

    #[cfg(test)]
    pub fn reconcile(&mut self, visible_keys: impl IntoIterator<Item = K>) {
        self.reconcile_with_affinity(visible_keys, |_, _| false);
    }

    pub fn mark_all_reused_if_matching(&mut self, visible_keys: &[K]) -> bool {
        if self.bindings.len() != visible_keys.len() {
            return false;
        }
        if !self
            .bindings
            .iter()
            .zip(visible_keys)
            .all(|(b, k)| &b.key == k)
        {
            return false;
        }
        for b in &mut self.bindings {
            b.reused = true;
        }
        self.vacated.clear();
        true
    }

    pub fn reconcile_with_affinity(
        &mut self,
        visible_keys: impl IntoIterator<Item = K>,
        mut slot_matches: impl FnMut(usize, usize) -> bool,
    ) {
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
            } else if self.seen_new.insert(key.clone()) {
                let visible_index = self.bindings.len();
                self.bindings.push(SlotBinding {
                    slot: usize::MAX,
                    key: key.clone(),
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

        for (bind_idx, key) in self.pending_new.drain(..) {
            let slot = if let Some(pos) = self
                .evicted_occupied
                .iter()
                .position(|&s| slot_matches(s, bind_idx))
            {
                self.evicted_occupied.remove(pos)
            } else if let Some(pos) = self
                .idle_empty
                .iter()
                .position(|&s| slot_matches(s, bind_idx))
            {
                self.idle_empty.remove(pos)
            } else if !self.evicted_occupied.is_empty() {
                self.evicted_occupied.remove(0)
            } else {
                self.idle_empty.remove(0)
            };
            self.slot_keys[slot] = Some(key.clone());
            self.key_to_slot.insert(key, slot);
            self.bindings[bind_idx].slot = slot;
        }

        self.vacated.extend_from_slice(&self.evicted_occupied);
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StackDirection {
    #[default]
    TopDown,
    BottomUp,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RowExtent {
    Uniform(f32),
    Variable,
}

impl Default for RowExtent {
    fn default() -> Self {
        Self::Uniform(28.0)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HoverOverlay {
    #[default]
    None,
    SingleRow,
    CumulativeFromEdge,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ListOverlayState {
    #[default]
    Ready,
    Loading,
    Empty {
        title: SmolStr,
        detail: SmolStr,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BackdropSlotNodes {
    pub fill_host: NodeId,
    pub flash_host: NodeId,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StickyGroupSpan {
    pub start_row: usize,
    pub label: SmolStr,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VirtualListStats {
    pub slot_mounts: u64,
    pub slot_reuses: u64,
    pub slot_evictions: u64,
    pub clamped_non_finite_heights: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct VisibleCols {
    pub start: usize,
    pub count: usize,
    pub sub_x: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct RowSyncOptions {
    pub compact: bool,
    pub visible_cols: VisibleCols,
    pub cols_window_changed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowSlotHost {
    pub row_node: NodeId,
    pub frozen_node: Option<NodeId>,
    pub backdrop_slot: BackdropSlotNodes,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RowBindMeta {
    pub row_index: usize,
    pub selected: bool,
    pub active: bool,
    pub compact: bool,
    pub slot_reused: bool,
    pub row_rect: [f32; 4],
    pub visible_cols: VisibleCols,
    pub cols_window_changed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowClickKind {
    Primary,
    DoubleClick,
    CtrlPrimary,
    Middle,
}

pub trait RowSlot {
    type Item<'a>;
    type Context<'a>;
    fn mount_slot(ctx: &mut UiContext<'_>, host: RowSlotHost) -> Self;
    fn bind_slot(
        &mut self,
        ctx: &mut UiContext<'_>,
        meta: &RowBindMeta,
        item: Self::Item<'_>,
        user: &mut Self::Context<'_>,
    );
    fn deactivate_slot(&mut self, window: &mut Window);
    fn sync_theme(&mut self, window: &mut Window, theme: &Theme);
}

#[derive(Clone, Copy, Debug)]
pub struct RowHoverEvent<'a, K> {
    pub key: &'a K,
    pub row_index: usize,
    pub row_rect: LogicalRect,
    pub cursor: LogicalPoint,
}

pub type RowClickCallback<K> = Rc<RefCell<dyn FnMut(&K, usize, RowClickKind)>>;
pub type RowContextMenuCallback<K> = Rc<RefCell<dyn FnMut(&K, usize, LogicalPoint)>>;
pub type RowHoverCallback<K> = Rc<RefCell<dyn FnMut(Option<RowHoverEvent<'_, K>>)>>;
pub type RowHoverMoveCallback<K> = Rc<RefCell<dyn FnMut(RowHoverEvent<'_, K>)>>;
pub type RowActivateCallback<K> = Rc<RefCell<dyn FnMut(&K, usize)>>;
pub type ScrollOffsetCallback = Rc<RefCell<dyn FnMut(f32)>>;

pub struct VirtualListConfig<K> {
    pub a11y_label: SmolStr,
    pub direction: StackDirection,
    pub extent: RowExtent,
    pub overscan: usize,
    pub separators: bool,
    pub hover_overlay: HoverOverlay,
    pub sticky_header_height: f32,
    pub on_click: Option<RowClickCallback<K>>,
    pub on_context_menu: Option<RowContextMenuCallback<K>>,
    pub on_hover: Option<RowHoverCallback<K>>,
    pub on_hover_move: Option<RowHoverMoveCallback<K>>,
    pub on_scroll: Option<ScrollOffsetCallback>,
    pub on_activate: Option<RowActivateCallback<K>>,
}

impl<K> VirtualListConfig<K> {
    pub fn new(a11y_label: impl Into<SmolStr>) -> Self {
        Self {
            a11y_label: a11y_label.into(),
            direction: StackDirection::TopDown,
            extent: RowExtent::Uniform(28.0),
            overscan: 2,
            separators: false,
            hover_overlay: HoverOverlay::None,
            sticky_header_height: 0.0,
            on_click: None,
            on_context_menu: None,
            on_hover: None,
            on_hover_move: None,
            on_scroll: None,
            on_activate: None,
        }
    }

    pub const fn direction(mut self, direction: StackDirection) -> Self {
        self.direction = direction;
        self
    }

    pub const fn extent(mut self, extent: RowExtent) -> Self {
        self.extent = extent;
        self
    }

    pub const fn overscan(mut self, overscan: usize) -> Self {
        self.overscan = overscan;
        self
    }

    pub const fn separators(mut self, separators: bool) -> Self {
        self.separators = separators;
        self
    }

    pub const fn hover_overlay(mut self, hover_overlay: HoverOverlay) -> Self {
        self.hover_overlay = hover_overlay;
        self
    }

    pub const fn sticky_header_height(mut self, height: f32) -> Self {
        self.sticky_header_height = height;
        self
    }

    pub fn on_click(mut self, cb: impl FnMut(&K, usize, RowClickKind) + 'static) -> Self {
        self.on_click = Some(Rc::new(RefCell::new(cb)));
        self
    }

    pub fn on_context_menu(mut self, cb: impl FnMut(&K, usize, LogicalPoint) + 'static) -> Self {
        self.on_context_menu = Some(Rc::new(RefCell::new(cb)));
        self
    }

    pub fn on_hover(mut self, cb: impl FnMut(Option<RowHoverEvent<'_, K>>) + 'static) -> Self {
        self.on_hover = Some(Rc::new(RefCell::new(cb)));
        self
    }

    pub fn on_hover_move(mut self, cb: impl FnMut(RowHoverEvent<'_, K>) + 'static) -> Self {
        self.on_hover_move = Some(Rc::new(RefCell::new(cb)));
        self
    }

    pub fn on_scroll(mut self, cb: impl FnMut(f32) + 'static) -> Self {
        self.on_scroll = Some(Rc::new(RefCell::new(cb)));
        self
    }

    pub fn on_activate(mut self, cb: impl FnMut(&K, usize) + 'static) -> Self {
        self.on_activate = Some(Rc::new(RefCell::new(cb)));
        self
    }
}

#[inline]
fn sanitize_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

#[inline]
fn snap_row_height(h: f32, scale: f32) -> (f32, bool) {
    if !(h.is_finite() && h > 0.0) {
        return (MIN_ROW_HEIGHT_PX, true);
    }
    let s = sanitize_scale(scale);
    let snapped = scale_logical_length(h.max(MIN_ROW_HEIGHT_PX), s).max(1.0) / s;
    (snapped, false)
}

#[derive(Clone, Debug)]
pub struct VirtualListCore {
    direction: StackDirection,
    extent: RowExtent,
    overscan: usize,
    scroll_y: f32,
    viewport_height: f32,
    scale: f32,
    row_count: usize,
    uniform_eff_h: f32,
    raw_heights: Vec<f32>,
    prefix_sums: Vec<f32>,
    total_height: f32,
    clamped_non_finite_heights: u64,
}

impl VirtualListCore {
    pub fn new(direction: StackDirection, extent: RowExtent, overscan: usize) -> Self {
        let (eff_h, _) = match extent {
            RowExtent::Uniform(h) => snap_row_height(h, 1.0),
            RowExtent::Variable => (28.0, false),
        };
        Self {
            direction,
            extent,
            overscan,
            scroll_y: 0.0,
            viewport_height: 0.0,
            scale: 1.0,
            row_count: 0,
            uniform_eff_h: eff_h,
            raw_heights: Vec::new(),
            prefix_sums: Vec::new(),
            total_height: 0.0,
            clamped_non_finite_heights: 0,
        }
    }

    pub const fn direction(&self) -> StackDirection {
        self.direction
    }

    pub const fn extent(&self) -> RowExtent {
        self.extent
    }

    pub const fn overscan(&self) -> usize {
        self.overscan
    }

    pub fn set_overscan(&mut self, overscan: usize) {
        self.overscan = overscan;
    }

    pub const fn scroll_y(&self) -> f32 {
        self.scroll_y
    }

    pub const fn viewport_height(&self) -> f32 {
        self.viewport_height
    }

    pub const fn row_count(&self) -> usize {
        self.row_count
    }

    pub const fn total_height(&self) -> f32 {
        self.total_height
    }

    pub const fn effective_uniform_height(&self) -> f32 {
        self.uniform_eff_h
    }

    pub const fn clamped_non_finite_heights(&self) -> u64 {
        self.clamped_non_finite_heights
    }

    pub fn max_scroll(&self) -> f32 {
        let span = self.total_height - self.viewport_height;
        if span.is_finite() && span > 0.0 {
            span
        } else {
            0.0
        }
    }

    pub fn set_viewport_height(&mut self, height: f32) -> bool {
        let next = if height.is_finite() && height > 0.0 {
            height
        } else {
            0.0
        };
        let changed = (self.viewport_height - next).abs() > 0.05;
        self.viewport_height = next;
        self.scroll_y = clamp_f32(self.scroll_y, 0.0, self.max_scroll());
        changed
    }

    pub fn set_uniform(&mut self, row_count: usize, logical_row_h: f32, scale: f32) {
        self.scale = sanitize_scale(scale);
        let (eff_h, clamped) = snap_row_height(logical_row_h, self.scale);
        if clamped {
            self.clamped_non_finite_heights = self.clamped_non_finite_heights.saturating_add(1);
        }
        self.extent = RowExtent::Uniform(logical_row_h);
        self.uniform_eff_h = eff_h;
        self.row_count = row_count;
        self.raw_heights.clear();
        self.prefix_sums.clear();
        let total = row_count as f32 * eff_h;
        self.total_height = if total.is_finite() && total > 0.0 {
            total
        } else {
            0.0
        };
        self.scroll_y = clamp_f32(self.scroll_y, 0.0, self.max_scroll());
    }

    pub fn set_variable(&mut self, heights: &[f32], scale: f32) {
        let next_scale = sanitize_scale(scale);
        if self.extent == RowExtent::Variable
            && (self.scale - next_scale).abs() <= 1e-5
            && self.raw_heights.len() == heights.len()
            && self
                .raw_heights
                .iter()
                .zip(heights)
                .all(|(&a, &b)| a.to_bits() == b.to_bits())
        {
            self.scroll_y = clamp_f32(self.scroll_y, 0.0, self.max_scroll());
            return;
        }
        self.scale = next_scale;
        self.extent = RowExtent::Variable;
        self.row_count = heights.len();
        self.raw_heights.clear();
        self.raw_heights.extend_from_slice(heights);
        self.prefix_sums.clear();
        self.prefix_sums.reserve(heights.len().saturating_add(1));
        self.prefix_sums.push(0.0);
        let mut acc = 0.0f32;
        if (self.scale - 1.0).abs() <= 1e-6 {
            for &raw in heights {
                let h = if raw.is_finite() && raw > 0.0 {
                    raw.max(MIN_ROW_HEIGHT_PX).round().max(1.0)
                } else {
                    self.clamped_non_finite_heights =
                        self.clamped_non_finite_heights.saturating_add(1);
                    MIN_ROW_HEIGHT_PX
                };
                let next = acc + h;
                acc = if next.is_finite() && next >= acc {
                    next
                } else {
                    acc
                };
                self.prefix_sums.push(acc);
            }
        } else {
            let s = self.scale;
            let inv_s = 1.0 / s;
            for &raw in heights {
                let h = if raw.is_finite() && raw > 0.0 {
                    scale_logical_length(raw.max(MIN_ROW_HEIGHT_PX), s).max(1.0) * inv_s
                } else {
                    self.clamped_non_finite_heights =
                        self.clamped_non_finite_heights.saturating_add(1);
                    MIN_ROW_HEIGHT_PX
                };
                let next = acc + h;
                acc = if next.is_finite() && next >= acc {
                    next
                } else {
                    acc
                };
                self.prefix_sums.push(acc);
            }
        }
        self.total_height = acc;
        self.scroll_y = clamp_f32(self.scroll_y, 0.0, self.max_scroll());
    }

    pub fn set_scroll_y(&mut self, offset: f32) -> bool {
        let clean = if offset.is_finite() { offset } else { 0.0 };
        let next = clamp_f32(clean, 0.0, self.max_scroll());
        let changed = (next - self.scroll_y).abs() > 0.01;
        self.scroll_y = next;
        changed
    }

    pub fn scroll_by(&mut self, delta_y: f32) -> bool {
        if !delta_y.is_finite() {
            return false;
        }
        let signed = match self.direction {
            StackDirection::TopDown => delta_y,
            StackDirection::BottomUp => -delta_y,
        };
        self.set_scroll_y(self.scroll_y + signed)
    }

    pub fn row_span(&self, index: usize) -> Option<(f32, f32)> {
        if index >= self.row_count {
            return None;
        }
        match self.extent {
            RowExtent::Uniform(_) => {
                let h = self.uniform_eff_h;
                Some((index as f32 * h, h))
            }
            RowExtent::Variable => {
                let top = *self.prefix_sums.get(index)?;
                let bot = *self.prefix_sums.get(index + 1)?;
                Some((top, (bot - top).max(MIN_ROW_HEIGHT_PX)))
            }
        }
    }

    pub fn row_viewport_y(&self, index: usize) -> Option<(f32, f32)> {
        let (offset, h) = self.row_span(index)?;
        let y = match self.direction {
            StackDirection::TopDown => offset - self.scroll_y,
            StackDirection::BottomUp => self.viewport_height - (offset + h - self.scroll_y),
        };
        Some((y, h))
    }

    pub fn visible_range(&self) -> Range<usize> {
        if self.row_count == 0 || !(self.viewport_height.is_finite() && self.viewport_height > 0.0)
        {
            return 0..0;
        }
        let view_start = self.scroll_y;
        let view_end = view_start + self.viewport_height;
        match self.extent {
            RowExtent::Uniform(_) => {
                let h = self.uniform_eff_h.max(MIN_ROW_HEIGHT_PX);
                let first = (view_start / h).floor().max(0.0) as usize;
                let last = (view_end / h).ceil().max(0.0) as usize;
                let start = first.saturating_sub(self.overscan).min(self.row_count);
                let end = last.saturating_add(self.overscan).min(self.row_count);
                start..end
            }
            RowExtent::Variable => {
                let p = &self.prefix_sums;
                if p.len() <= 1 {
                    return 0..0;
                }
                let first = p.partition_point(|&v| v <= view_start).saturating_sub(1);
                let last = p
                    .partition_point(|&v| v < view_end)
                    .min(self.row_count)
                    .max(first.saturating_add(1).min(self.row_count));
                let start = first.saturating_sub(self.overscan).min(self.row_count);
                let end = last.saturating_add(self.overscan).min(self.row_count);
                start..end
            }
        }
    }

    pub fn index_at_viewport_y(&self, local_y: f32) -> Option<usize> {
        if self.row_count == 0
            || !local_y.is_finite()
            || local_y < 0.0
            || local_y > self.viewport_height
        {
            return None;
        }
        let content_y = match self.direction {
            StackDirection::TopDown => self.scroll_y + local_y,
            StackDirection::BottomUp => self.scroll_y + (self.viewport_height - local_y),
        };
        if !(content_y.is_finite() && content_y >= 0.0 && content_y < self.total_height) {
            return None;
        }
        match self.extent {
            RowExtent::Uniform(_) => {
                let idx = (content_y / self.uniform_eff_h.max(MIN_ROW_HEIGHT_PX)).floor() as usize;
                (idx < self.row_count).then_some(idx)
            }
            RowExtent::Variable => {
                let p = &self.prefix_sums;
                let pos = p.partition_point(|&v| v <= content_y);
                let idx = pos.saturating_sub(1);
                (idx < self.row_count).then_some(idx)
            }
        }
    }

    pub fn scroll_offset_to_reveal(&self, index: usize) -> Option<f32> {
        let (top, h) = self.row_span(index)?;
        let bottom = top + h;
        if top < self.scroll_y {
            Some(clamp_f32(top, 0.0, self.max_scroll()))
        } else if bottom > self.scroll_y + self.viewport_height {
            Some(clamp_f32(
                (bottom - self.viewport_height).max(0.0),
                0.0,
                self.max_scroll(),
            ))
        } else {
            None
        }
    }

    pub(crate) fn sticky_header_index(
        &self,
        groups: &[StickyGroupSpan],
        header_h: f32,
    ) -> Option<(usize, f32)> {
        if groups.is_empty()
            || self.row_count == 0
            || self.direction != StackDirection::TopDown
            || !(header_h.is_finite() && header_h > 0.0)
        {
            return None;
        }
        let scroll = self.scroll_y;
        let idx = groups.partition_point(|g| {
            self.row_span(g.start_row)
                .is_some_and(|(top, _)| top <= scroll)
        });
        let cur_idx = idx.checked_sub(1)?;
        let mut push_y = 0.0f32;
        if let Some(next_g) = groups.get(cur_idx + 1)
            && let Some((next_vp_y, _)) = self.row_viewport_y(next_g.start_row)
            && next_vp_y < header_h
        {
            push_y = (next_vp_y - header_h).min(0.0);
        }
        Some((cur_idx, push_y))
    }

    pub fn sticky_header_state<'a>(
        &self,
        groups: &'a [StickyGroupSpan],
        header_h: f32,
    ) -> Option<(&'a SmolStr, f32)> {
        let (cur_idx, push_y) = self.sticky_header_index(groups, header_h)?;
        Some((&groups[cur_idx].label, push_y))
    }
}

fn rows_layer_layout() -> LayoutStyle {
    ls().column().width_percent(1.0).height(px(0.0)).relative()
}

fn slot_box_layout(top_px: f32, row_h: f32) -> LayoutStyle {
    let mut lay = ls().row().absolute().height(px(row_h));
    lay.taffy.inset.left = LengthPercentageAuto::length(0.0);
    lay.taffy.inset.right = LengthPercentageAuto::length(0.0);
    lay.taffy.inset.top = LengthPercentageAuto::length(top_px);
    lay
}

struct HoverOverlayNodes {
    range_veil: Option<NodeId>,
    row_veil: NodeId,
    edge_line: Option<NodeId>,
    visible: bool,
    last_index: Option<usize>,
}

impl HoverOverlayNodes {
    fn mount(
        ctx: &mut UiContext<'_>,
        hover_layer: NodeId,
        mode: HoverOverlay,
        color: Color,
    ) -> Self {
        let base_lay = ls()
            .absolute()
            .inset_xy(px(0.0), px(0.0))
            .size(px(1.0), px(1.0));
        let cumulative = mode == HoverOverlay::CumulativeFromEdge;
        let range_veil = cumulative.then(|| {
            let n = ctx.mount_box(
                hover_layer,
                base_lay.clone(),
                VisualStyle::default()
                    .with_background(Color::WHITE.with_opacity(HOVER_RANGE_VEIL_OPACITY)),
            );
            ctx.set_pointer_transparent(n);
            ctx.set_a11y_hidden(n, true);
            ctx.window.set_motion_rect(n, [0.0; 4]);
            ctx.window.set_motion_scalar(n, PropertyKind::Opacity, 0.0);
            n
        });
        let row_veil = ctx.mount_box(
            hover_layer,
            base_lay.clone(),
            VisualStyle::default()
                .with_background(Color::WHITE.with_opacity(HOVER_ROW_VEIL_OPACITY)),
        );
        ctx.set_pointer_transparent(row_veil);
        ctx.set_a11y_hidden(row_veil, true);
        ctx.window.set_motion_rect(row_veil, [0.0; 4]);
        ctx.window
            .set_motion_scalar(row_veil, PropertyKind::Opacity, 0.0);
        let edge_line = cumulative.then(|| {
            let n = ctx.mount_box(
                hover_layer,
                base_lay,
                VisualStyle::default().with_background(color.with_opacity(HOVER_EDGE_LINE_OPACITY)),
            );
            ctx.set_pointer_transparent(n);
            ctx.set_a11y_hidden(n, true);
            ctx.window.set_motion_rect(n, [0.0; 4]);
            ctx.window.set_motion_scalar(n, PropertyKind::Opacity, 0.0);
            n
        });
        Self {
            range_veil,
            row_veil,
            edge_line,
            visible: false,
            last_index: None,
        }
    }

    fn set_color(&self, window: &mut Window, color: Color) {
        if let Some(edge) = self.edge_line {
            let _ = window.set_visual_style(
                edge,
                VisualStyle::default().with_background(color.with_opacity(HOVER_EDGE_LINE_OPACITY)),
            );
        }
    }

    fn hide(&mut self, window: &mut Window) {
        if !self.visible {
            return;
        }
        window.set_motion_scalar(self.row_veil, PropertyKind::Opacity, 0.0);
        window.set_motion_rect(self.row_veil, [0.0; 4]);
        if let Some(n) = self.range_veil {
            window.set_motion_scalar(n, PropertyKind::Opacity, 0.0);
            window.set_motion_rect(n, [0.0; 4]);
        }
        if let Some(n) = self.edge_line {
            window.set_motion_scalar(n, PropertyKind::Opacity, 0.0);
            window.set_motion_rect(n, [0.0; 4]);
        }
        self.visible = false;
        self.last_index = None;
    }

    fn sync(
        &mut self,
        window: &mut Window,
        mode: HoverOverlay,
        vp_rect: LogicalRect,
        core: &VirtualListCore,
        index: Option<usize>,
        row_emphasis: f32,
    ) {
        let (HoverOverlay::SingleRow | HoverOverlay::CumulativeFromEdge) = mode else {
            self.hide(window);
            return;
        };
        let Some(row_idx) = index else {
            self.hide(window);
            return;
        };
        let Some((vp_y, h)) = core.row_viewport_y(row_idx) else {
            self.hide(window);
            return;
        };
        let rx = vp_rect.origin.x.0;
        let ry = vp_rect.origin.y.0;
        let rw = vp_rect.size.width.0.max(0.0);
        let rh = vp_rect.size.height.0.max(0.0);
        let row_y = ry + vp_y;
        let emphasis = clamp_f32(row_emphasis, 0.0, 1.0);
        window.set_motion_rect(self.row_veil, [rx, row_y, rw, h]);
        window.set_motion_scalar(self.row_veil, PropertyKind::Opacity, emphasis);

        if mode == HoverOverlay::CumulativeFromEdge
            && let (Some(range_veil), Some(edge_line)) = (self.range_veil, self.edge_line)
        {
            let dpr = window.scale().value().max(1.0);
            let hairline = snap_hairline_px(1.0, dpr) / dpr;
            let (range_y, range_h, line_y) = match core.direction() {
                StackDirection::TopDown => {
                    let top = ry;
                    let bot = clamp_f32(row_y + h, ry, ry + rh);
                    (top, (bot - top).max(0.0), (row_y + h - hairline).max(ry))
                }
                StackDirection::BottomUp => {
                    let top = clamp_f32(row_y, ry, ry + rh);
                    let bot = ry + rh;
                    (top, (bot - top).max(0.0), row_y)
                }
            };
            window.set_motion_rect(range_veil, [rx, range_y, rw, range_h]);
            window.set_motion_scalar(range_veil, PropertyKind::Opacity, 1.0);
            window.set_motion_rect(edge_line, [rx, line_y, rw, hairline]);
            window.set_motion_scalar(edge_line, PropertyKind::Opacity, 1.0);
        }
        self.visible = true;
        self.last_index = Some(row_idx);
    }
}

struct StickyHeaderNodes {
    host: NodeId,
    label: RetainedTextHandle,
    visible: bool,
    last_y: f32,
}

impl StickyHeaderNodes {
    fn mount(ctx: &mut UiContext<'_>, layer: NodeId, height: f32) -> Self {
        let p = ctx.theme.palette;
        let sp = ctx.theme.spacing;
        let h = if height.is_finite() && height > 0.0 {
            height
        } else {
            24.0
        };
        let mut lay = row_c(sp.xs.0)
            .absolute()
            .height(px(h))
            .padding(LogicalEdges::xy(sp.sm, px(0.0)));
        lay.taffy.inset.left = LengthPercentageAuto::length(0.0);
        lay.taffy.inset.right = LengthPercentageAuto::length(0.0);
        lay.taffy.inset.top = LengthPercentageAuto::length(0.0);
        let host = ctx.mount_box(layer, lay, bg_vis(p.glass_panel, px(0.0)));
        ctx.set_local_layer(host, LocalLayer::Raised);
        ctx.set_pointer_transparent(host);
        ctx.set_a11y_hidden(host, true);
        ctx.window
            .set_motion_scalar(host, PropertyKind::Opacity, 0.0);
        ctx.window
            .set_motion_scalar(host, PropertyKind::TranslateY, PARK_OFFSCREEN_Y);
        let label = RetainedText::new(RetainedTextMode::FixedBox, TextRole::Meta, p.text_muted)
            .wrap(TextWrap::NoWrap)
            .overflow(TextOverflow::Ellipsis)
            .max_lines(Some(1))
            .pointer_transparent(true)
            .a11y_hidden(true)
            .layout(ls().flex_grow(1.0).min_width(px(0.0)))
            .mount(ctx, host, "");
        Self {
            host,
            label,
            visible: false,
            last_y: PARK_OFFSCREEN_Y,
        }
    }

    fn sync(&mut self, window: &mut Window, state: Option<(&SmolStr, f32)>) {
        match state {
            Some((text, y)) => {
                self.label.set_text(window, text.as_str());
                if !self.visible {
                    window.set_motion_scalar(self.host, PropertyKind::Opacity, 1.0);
                    self.visible = true;
                }
                if (self.last_y - y).abs() > 0.01 {
                    window.set_motion_scalar(self.host, PropertyKind::TranslateY, y);
                    self.last_y = y;
                }
            }
            None => {
                if self.visible {
                    window.set_motion_scalar(self.host, PropertyKind::Opacity, 0.0);
                    window.set_motion_scalar(self.host, PropertyKind::TranslateY, PARK_OFFSCREEN_Y);
                    self.visible = false;
                    self.last_y = PARK_OFFSCREEN_Y;
                }
            }
        }
    }

    fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        let p = theme.palette;
        let _ = window.set_visual_style(self.host, bg_vis(p.glass_panel, px(0.0)));
        self.label.sync_theme(window, theme, p.text_muted);
    }
}

struct MountedSlot<R> {
    row_node: NodeId,
    frozen_node: Option<NodeId>,
    separator: Option<NodeId>,
    slot: R,
    active: bool,
    sep_visible: bool,
    base_top: f32,
    row_h: f32,
    last_ty: f32,
    last_row_index: Option<usize>,
}

struct VirtualListShared<K> {
    root: NodeId,
    core: VirtualListCore,
    keys: Vec<K>,
    active_key: Option<K>,
    hovered_index: Option<usize>,
    last_hover_cursor: Option<LogicalPoint>,
    sticky_bottom: f32,
    hover_overlay: HoverOverlay,
    hover_nodes: Option<HoverOverlayNodes>,
    scrollbar: OverlayScrollbarHandle,
    on_click: Option<RowClickCallback<K>>,
    on_context_menu: Option<RowContextMenuCallback<K>>,
    on_hover: Option<RowHoverCallback<K>>,
    on_hover_move: Option<RowHoverMoveCallback<K>>,
    on_scroll: Option<ScrollOffsetCallback>,
    on_activate: Option<RowActivateCallback<K>>,
}

impl<K: Eq + Hash + Clone> VirtualListShared<K> {
    fn sync_scrollbar(&self, window: &mut Window) {
        self.scrollbar.sync(
            window,
            self.core.viewport_height(),
            self.core.total_height(),
            self.core.scroll_y(),
        );
    }

    fn row_screen_rect(&self, window: &Window, index: usize) -> Option<LogicalRect> {
        let (vp_y, h) = self.core.row_viewport_y(index)?;
        let r = window.node_screen_rect(self.root);
        Some(LogicalRect::new(
            r.origin.x,
            px(r.origin.y.0 + vp_y),
            r.size.width,
            px(h),
        ))
    }

    fn active_index(&self) -> Option<usize> {
        let ak = self.active_key.as_ref()?;
        self.keys.iter().position(|k| k == ak)
    }

    fn move_active_by(&mut self, window: &mut Window, delta: isize) -> bool {
        if self.keys.is_empty() {
            return false;
        }
        let visual_delta = match self.core.direction() {
            StackDirection::TopDown => delta,
            StackDirection::BottomUp => -delta,
        };
        let last = self.keys.len() - 1;
        let next_idx = match self.active_index() {
            Some(cur) => {
                if visual_delta >= 0 {
                    cur.saturating_add(visual_delta as usize).min(last)
                } else {
                    cur.saturating_sub(visual_delta.unsigned_abs())
                }
            }
            None => {
                if visual_delta >= 0 {
                    0
                } else {
                    last
                }
            }
        };
        self.active_key = Some(self.keys[next_idx].clone());
        if let Some(target_scroll) = self.core.scroll_offset_to_reveal(next_idx)
            && self.core.set_scroll_y(target_scroll)
        {
            self.sync_scrollbar(window);
            if let Some(cb) = &self.on_scroll {
                (cb.borrow_mut())(self.core.scroll_y());
            }
        }
        true
    }
}

pub struct VirtualList<K, R> {
    _marker: PhantomData<(K, R)>,
}

impl<K: Eq + Hash + Clone + 'static, R: RowSlot + 'static> VirtualList<K, R> {
    pub fn mount(
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        config: VirtualListConfig<K>,
    ) -> VirtualListHandle<K, R> {
        Self::mount_internal(ctx, parent, config, None)
    }

    pub(crate) fn mount_internal(
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        config: VirtualListConfig<K>,
        frozen_pane_width: Option<f32>,
    ) -> VirtualListHandle<K, R> {
        let p = ctx.theme.palette;
        let root = ctx.mount_box_plain(parent, fill_col().relative().overflow_hidden());
        ctx.set_a11y(root, accesskit::Role::List, config.a11y_label.clone(), None);
        ctx.set_focusable(root, FocusPolicy::TabStop);

        let fills_layer = ctx.mount_box_plain(root, ls().absolute().inset_all(px(0.0)));
        ctx.set_pointer_transparent(fills_layer);
        ctx.set_a11y_hidden(fills_layer, true);

        let hover_nodes = (config.hover_overlay != HoverOverlay::None).then(|| {
            let hover_layer = ctx.mount_box_plain(root, ls().absolute().inset_all(px(0.0)));
            ctx.set_pointer_transparent(hover_layer);
            ctx.set_a11y_hidden(hover_layer, true);
            HoverOverlayNodes::mount(ctx, hover_layer, config.hover_overlay, p.accent)
        });

        let has_sticky =
            config.sticky_header_height.is_finite() && config.sticky_header_height > 0.0;
        let sticky_clip_host = has_sticky.then(|| {
            let clip_host = ctx.mount_box_plain(root, fill_col().relative());
            ctx.set_pointer_transparent(clip_host);
            ctx.window
                .set_motion_scalar(clip_host, PropertyKind::TranslateY, 0.0);
            clip_host
        });
        let content_parent = sticky_clip_host.unwrap_or(root);

        let (frozen_clip, frozen_divider, frozen_rows_layer, rows_parent, last_frozen_w) =
            if let Some(raw_w) = frozen_pane_width {
                let fw = if raw_w.is_finite() && raw_w > 0.0 {
                    raw_w
                } else {
                    0.0
                };
                let panes_row = ctx.mount_box_plain(
                    content_parent,
                    ls().row().fill().relative().overflow_hidden(),
                );
                ctx.set_pointer_transparent(panes_row);
                let fc_lay = if fw > 0.0 {
                    ls().column()
                        .width(px(fw))
                        .height_percent(1.0)
                        .flex_shrink(0.0)
                        .relative()
                        .overflow_hidden()
                } else {
                    ls().display_none()
                };
                let fc = ctx.mount_box_plain(panes_row, fc_lay);
                ctx.set_pointer_transparent(fc);
                let frl = ctx.mount_box_plain(fc, rows_layer_layout());
                ctx.set_pointer_transparent(frl);
                ctx.window
                    .set_motion_scalar(frl, PropertyKind::TranslateY, 0.0);
                let fd_lay = if fw > 0.0 {
                    ls().width(px(1.0)).height_percent(1.0).flex_shrink(0.0)
                } else {
                    ls().display_none()
                };
                let fd = ctx.mount_box(panes_row, fd_lay, bg_vis(p.divider, px(0.0)));
                ctx.set_pointer_transparent(fd);
                ctx.set_a11y_hidden(fd, true);
                let sc = ctx.mount_box_plain(
                    panes_row,
                    ls().column()
                        .flex_grow(1.0)
                        .flex_basis(px(0.0))
                        .min_width(px(0.0))
                        .height_percent(1.0)
                        .relative()
                        .overflow_hidden(),
                );
                ctx.set_pointer_transparent(sc);
                (Some(fc), Some(fd), Some(frl), sc, fw)
            } else {
                (None, None, None, content_parent, 0.0)
            };

        let rows_layer = ctx.mount_box_plain(rows_parent, rows_layer_layout());
        ctx.set_pointer_transparent(rows_layer);
        ctx.window
            .set_motion_scalar(rows_layer, PropertyKind::TranslateY, 0.0);
        if frozen_pane_width.is_some() {
            ctx.window
                .set_motion_scalar(rows_layer, PropertyKind::TranslateX, 0.0);
        }

        let sticky_header = has_sticky.then(|| {
            let sticky_layer = ctx.mount_box_plain(root, ls().absolute().inset_all(px(0.0)));
            ctx.set_pointer_transparent(sticky_layer);
            ctx.set_a11y_hidden(sticky_layer, true);
            StickyHeaderNodes::mount(ctx, sticky_layer, config.sticky_header_height)
        });

        let overlay_layer =
            ctx.mount_box_plain(root, ls().absolute().inset_all(px(0.0)).display_none());
        ctx.set_local_layer(overlay_layer, LocalLayer::Overlay);

        let shared_slot: Rc<RefCell<Option<Rc<RefCell<VirtualListShared<K>>>>>> =
            Rc::new(RefCell::new(None));
        let sb_ref = Rc::clone(&shared_slot);
        let scrollbar = OverlayScrollbar::vertical()
            .reversed(config.direction == StackDirection::BottomUp)
            .mount(ctx, root, move |next_off| {
                let maybe = sb_ref.borrow().clone();
                if let Some(shared) = maybe {
                    let cb_opt = {
                        let mut st = shared.borrow_mut();
                        if st.core.set_scroll_y(next_off) {
                            st.on_scroll.clone().map(|cb| (cb, st.core.scroll_y()))
                        } else {
                            None
                        }
                    };
                    if let Some((cb, y)) = cb_opt {
                        (cb.borrow_mut())(y);
                    }
                }
            });

        let core = VirtualListCore::new(config.direction, config.extent, config.overscan);
        let shared = Rc::new(RefCell::new(VirtualListShared {
            root,
            core,
            keys: Vec::new(),
            active_key: None,
            hovered_index: None,
            last_hover_cursor: None,
            sticky_bottom: 0.0,
            hover_overlay: config.hover_overlay,
            hover_nodes,
            scrollbar,
            on_click: config.on_click,
            on_context_menu: config.on_context_menu,
            on_hover: config.on_hover,
            on_hover_move: config.on_hover_move,
            on_scroll: config.on_scroll,
            on_activate: config.on_activate,
        }));
        *shared_slot.borrow_mut() = Some(Rc::clone(&shared));

        let sh_lay = Rc::clone(&shared);
        ctx.window.on_layout_change(root, move |geom, win| {
            let mut st = sh_lay.borrow_mut();
            st.last_hover_cursor = None;
            let vp_h = geom.local_rect.size.height.0;
            if st.core.set_viewport_height(vp_h) {
                st.sync_scrollbar(win);
            }
        });

        for phase in [EventPhase::Target, EventPhase::Bubble] {
            let sh_ev = Rc::clone(&shared);
            ctx.window.on_event(root, phase, move |ev, win| {
                handle_viewport_event(&sh_ev, ev, win)
            });
        }

        VirtualListHandle {
            root,
            fills_layer,
            rows_layer,
            frozen_clip,
            frozen_divider,
            frozen_rows_layer,
            last_frozen_w,
            last_rows_tx: 0.0,
            sticky_clip_host,
            sticky_header,
            sticky_header_height: config.sticky_header_height,
            last_sticky_clip_y: 0.0,
            baked_scroll_y: 0.0,
            last_rows_ty: 0.0,
            last_frozen_ty: 0.0,
            rendered_range: 0..0,
            rendered_start_y: 0.0,
            rendered_end_y: 0.0,
            rendered_vp_h: 0.0,
            viewport_height_hint: None,
            overlay_layer,
            overlay_state: ListOverlayState::Ready,
            separators: config.separators,
            shared,
            pool: KeyedSlotPool::with_capacity(0),
            slots: Vec::new(),
            vis_keys_scratch: Vec::new(),
            stats: VirtualListStats::default(),
            last_theme: Arc::clone(&ctx.theme),
        }
    }
}

fn handle_viewport_event<K: Eq + Hash + Clone + 'static>(
    shared: &Rc<RefCell<VirtualListShared<K>>>,
    ev: &crate::interaction::DispatchedEvent,
    win: &mut Window,
) -> Propagation {
    match ev.event {
        RoutedEvent::Scroll {
            delta_y, modifiers, ..
        } => {
            if modifiers.contains(crate::event::Modifiers::SHIFT) {
                return Propagation::Continue;
            }
            let (scrolled, cb_opt) = {
                let mut st = shared.borrow_mut();
                if st.core.scroll_by(delta_y) {
                    st.last_hover_cursor = None;
                    st.sync_scrollbar(win);
                    (
                        true,
                        st.on_scroll.clone().map(|cb| (cb, st.core.scroll_y())),
                    )
                } else {
                    (false, None)
                }
            };
            if let Some((cb, y)) = cb_opt {
                (cb.borrow_mut())(y);
            }
            if scrolled {
                Propagation::Stop
            } else {
                Propagation::Continue
            }
        }
        RoutedEvent::PointerMove { position, .. } => {
            enum HoverNotify<K> {
                Change(
                    RowHoverCallback<K>,
                    Option<(K, usize, LogicalRect, LogicalPoint)>,
                ),
                Move(RowHoverMoveCallback<K>, K, usize, LogicalRect, LogicalPoint),
            }
            let notify = {
                let mut guard = shared.borrow_mut();
                let st = &mut *guard;
                if st.hover_overlay == HoverOverlay::None
                    && st.on_hover.is_none()
                    && st.on_hover_move.is_none()
                {
                    return Propagation::Continue;
                }
                let next_idx = if !position.is_finite()
                    || st.scrollbar.in_hover_zone(ev.current_rect, position)
                {
                    None
                } else {
                    let local_y = position.y.0 - ev.current_rect.origin.y.0;
                    if st.sticky_bottom > 0.0 && local_y < st.sticky_bottom {
                        None
                    } else {
                        st.core.index_at_viewport_y(local_y)
                    }
                };
                if st.hovered_index != next_idx {
                    st.hovered_index = next_idx;
                    st.last_hover_cursor = next_idx.map(|_| position);
                    let mode = st.hover_overlay;
                    if let Some(nodes) = &mut st.hover_nodes {
                        nodes.sync(win, mode, ev.current_rect, &st.core, next_idx, 1.0);
                    }
                    st.on_hover.clone().map(|cb| {
                        let payload = next_idx.and_then(|idx| {
                            let key = st.keys.get(idx)?.clone();
                            let rect = st.row_screen_rect(win, idx)?;
                            Some((key, idx, rect, position))
                        });
                        HoverNotify::Change(cb, payload)
                    })
                } else if let Some(idx) = next_idx
                    && st.on_hover_move.is_some()
                    && st.last_hover_cursor.is_none_or(|prev| {
                        (prev.x.0 - position.x.0).abs() > 0.01
                            || (prev.y.0 - position.y.0).abs() > 0.01
                    })
                {
                    st.last_hover_cursor = Some(position);
                    st.on_hover_move.clone().and_then(|cb| {
                        let key = st.keys.get(idx)?.clone();
                        let rect = st.row_screen_rect(win, idx)?;
                        Some(HoverNotify::Move(cb, key, idx, rect, position))
                    })
                } else {
                    None
                }
            };
            match notify {
                Some(HoverNotify::Change(cb, Some((key, row_index, row_rect, cursor)))) => {
                    (cb.borrow_mut())(Some(RowHoverEvent {
                        key: &key,
                        row_index,
                        row_rect,
                        cursor,
                    }));
                }
                Some(HoverNotify::Change(cb, None)) => {
                    (cb.borrow_mut())(None);
                }
                Some(HoverNotify::Move(cb, key, row_index, row_rect, cursor)) => {
                    (cb.borrow_mut())(RowHoverEvent {
                        key: &key,
                        row_index,
                        row_rect,
                        cursor,
                    });
                }
                None => {}
            }
            Propagation::Continue
        }
        RoutedEvent::PointerLeave | RoutedEvent::PointerCancel => {
            let hover_notify = {
                let mut st = shared.borrow_mut();
                st.last_hover_cursor = None;
                if st.hovered_index.take().is_some() {
                    if let Some(nodes) = &mut st.hover_nodes {
                        nodes.hide(win);
                    }
                    st.on_hover.clone()
                } else {
                    None
                }
            };
            if let Some(cb) = hover_notify {
                (cb.borrow_mut())(None);
            }
            Propagation::Continue
        }
        RoutedEvent::PointerDown {
            position,
            button: button @ (PointerButton::Middle | PointerButton::Secondary),
            ..
        } => {
            let local_y = position.y.0 - ev.current_rect.origin.y.0;
            enum DownDispatch<K> {
                Middle(RowClickCallback<K>, K, usize),
                Context(RowContextMenuCallback<K>, K, usize, LogicalPoint),
            }
            let action = {
                let st = shared.borrow();
                let idx = if st.sticky_bottom > 0.0 && local_y < st.sticky_bottom {
                    None
                } else {
                    st.core.index_at_viewport_y(local_y)
                };
                let key = idx.and_then(|i| st.keys.get(i).cloned());
                match (idx, key, button) {
                    (Some(i), Some(k), PointerButton::Middle) => {
                        st.on_click.clone().map(|cb| DownDispatch::Middle(cb, k, i))
                    }
                    (Some(i), Some(k), PointerButton::Secondary) => st
                        .on_context_menu
                        .clone()
                        .map(|cb| DownDispatch::Context(cb, k, i, position)),
                    _ => None,
                }
            };
            match action {
                Some(DownDispatch::Middle(cb, k, i)) => {
                    (cb.borrow_mut())(&k, i, RowClickKind::Middle);
                    Propagation::Stop
                }
                Some(DownDispatch::Context(cb, k, i, pos)) => {
                    (cb.borrow_mut())(&k, i, pos);
                    Propagation::Stop
                }
                None => Propagation::Continue,
            }
        }
        RoutedEvent::Click {
            position,
            button: PointerButton::Primary,
            modifiers,
            click_count,
        } => {
            let local_y = position.y.0 - ev.current_rect.origin.y.0;
            let action = {
                let mut st = shared.borrow_mut();
                st.last_hover_cursor = None;
                let idx = if st.sticky_bottom > 0.0 && local_y < st.sticky_bottom {
                    None
                } else {
                    st.core.index_at_viewport_y(local_y)
                };
                let key = idx.and_then(|i| st.keys.get(i).cloned());
                match (idx, key) {
                    (Some(i), Some(k)) => {
                        st.active_key = Some(k.clone());
                        let kind = if click_count >= 2 {
                            RowClickKind::DoubleClick
                        } else if modifiers.primary_command() {
                            RowClickKind::CtrlPrimary
                        } else {
                            RowClickKind::Primary
                        };
                        st.on_click.clone().map(|cb| (cb, k, i, kind))
                    }
                    _ => None,
                }
            };
            if let Some((cb, k, i, kind)) = action {
                (cb.borrow_mut())(&k, i, kind);
                Propagation::Stop
            } else {
                Propagation::Continue
            }
        }
        RoutedEvent::KeyDown { key, .. } => match key {
            KeyCode::ArrowDown => {
                if shared.borrow_mut().move_active_by(win, 1) {
                    Propagation::Stop
                } else {
                    Propagation::Continue
                }
            }
            KeyCode::ArrowUp => {
                if shared.borrow_mut().move_active_by(win, -1) {
                    Propagation::Stop
                } else {
                    Propagation::Continue
                }
            }
            KeyCode::PageDown | KeyCode::PageUp => {
                let page_rows = {
                    let st = shared.borrow();
                    let h = st.core.effective_uniform_height().max(MIN_ROW_HEIGHT_PX);
                    ((st.core.viewport_height() / h).floor().max(1.0)) as isize
                };
                let delta = if key == KeyCode::PageDown {
                    page_rows
                } else {
                    -page_rows
                };
                if shared.borrow_mut().move_active_by(win, delta) {
                    Propagation::Stop
                } else {
                    Propagation::Continue
                }
            }
            KeyCode::Home | KeyCode::End => {
                let changed = {
                    let mut st = shared.borrow_mut();
                    if st.keys.is_empty() {
                        false
                    } else {
                        let target = if key == KeyCode::Home {
                            0
                        } else {
                            st.keys.len() - 1
                        };
                        st.active_key = Some(st.keys[target].clone());
                        if let Some(off) = st.core.scroll_offset_to_reveal(target)
                            && st.core.set_scroll_y(off)
                        {
                            st.sync_scrollbar(win);
                            if let Some(cb) = &st.on_scroll {
                                (cb.borrow_mut())(st.core.scroll_y());
                            }
                        }
                        true
                    }
                };
                if changed {
                    Propagation::Stop
                } else {
                    Propagation::Continue
                }
            }
            KeyCode::Enter | KeyCode::Space => {
                let act = {
                    let st = shared.borrow();
                    st.active_index().and_then(|i| {
                        let k = st.keys.get(i)?.clone();
                        st.on_activate.clone().map(|cb| (cb, k, i))
                    })
                };
                if let Some((cb, k, i)) = act {
                    (cb.borrow_mut())(&k, i);
                    Propagation::Stop
                } else {
                    Propagation::Continue
                }
            }
            _ => Propagation::Continue,
        },
        _ => Propagation::Continue,
    }
}

pub struct VirtualListHandle<K: Eq + Hash + Clone, R: RowSlot> {
    root: NodeId,
    fills_layer: NodeId,
    rows_layer: NodeId,
    frozen_clip: Option<NodeId>,
    frozen_divider: Option<NodeId>,
    frozen_rows_layer: Option<NodeId>,
    last_frozen_w: f32,
    last_rows_tx: f32,
    sticky_clip_host: Option<NodeId>,
    sticky_header: Option<StickyHeaderNodes>,
    sticky_header_height: f32,
    last_sticky_clip_y: f32,
    baked_scroll_y: f32,
    last_rows_ty: f32,
    last_frozen_ty: f32,
    rendered_range: Range<usize>,
    rendered_start_y: f32,
    rendered_end_y: f32,
    rendered_vp_h: f32,
    viewport_height_hint: Option<f32>,
    overlay_layer: NodeId,
    overlay_state: ListOverlayState,
    separators: bool,
    shared: Rc<RefCell<VirtualListShared<K>>>,
    pool: KeyedSlotPool<K>,
    slots: Vec<MountedSlot<R>>,
    vis_keys_scratch: Vec<K>,
    stats: VirtualListStats,
    last_theme: Arc<Theme>,
}

impl<K: Eq + Hash + Clone + 'static, R: RowSlot> VirtualListHandle<K, R> {
    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn rows_layer(&self) -> NodeId {
        self.rows_layer
    }

    pub fn sticky_header_node(&self) -> NodeId {
        self.sticky_header.as_ref().map_or(self.root, |s| s.host)
    }

    pub const fn sticky_clip_host(&self) -> Option<NodeId> {
        self.sticky_clip_host
    }

    pub fn prewarm_slots(&mut self, ctx: &mut UiContext<'_>, count: usize, row_h: f32) {
        let scale = ctx.window.scale().value();
        let (eff_h, _) = snap_row_height(row_h, scale);
        self.ensure_slots(ctx, count.min(MAX_VIRTUAL_ROW_SLOTS), eff_h);
    }

    pub fn set_viewport_height_hint(&mut self, height: Option<f32>) {
        self.viewport_height_hint = height.filter(|h| h.is_finite() && *h > 0.5);
    }

    pub(crate) fn set_frozen_pane_width(&mut self, window: &mut Window, width: f32) {
        let fw = if width.is_finite() && width > 0.0 {
            width
        } else {
            0.0
        };
        if (self.last_frozen_w - fw).abs() <= 0.1 {
            return;
        }
        self.last_frozen_w = fw;
        if let Some(fc) = self.frozen_clip {
            let lay = if fw > 0.0 {
                ls().column()
                    .width(px(fw))
                    .height_percent(1.0)
                    .flex_shrink(0.0)
                    .relative()
                    .overflow_hidden()
            } else {
                ls().display_none()
            };
            let _ = window.set_layout_style(fc, lay);
        }
        if let Some(fd) = self.frozen_divider {
            let lay = if fw > 0.0 {
                ls().width(px(1.0)).height_percent(1.0).flex_shrink(0.0)
            } else {
                ls().display_none()
            };
            let _ = window.set_layout_style(fd, lay);
        }
    }

    pub(crate) fn set_rows_scroll_x(&mut self, window: &mut Window, sub_x: f32) {
        let tx = if sub_x.is_finite() { -sub_x } else { 0.0 };
        if (self.last_rows_tx - tx).abs() > 0.005 {
            window.set_motion_scalar(self.rows_layer, PropertyKind::TranslateX, tx);
            self.last_rows_tx = tx;
        }
    }

    fn sync_container_motion(
        &mut self,
        window: &mut Window,
        scroll_y: f32,
        direction: StackDirection,
        clip_y: f32,
    ) {
        let clean_clip = if self.sticky_header.is_some() && clip_y.is_finite() && clip_y > 0.0 {
            clip_y
        } else {
            0.0
        };
        if (self.last_sticky_clip_y - clean_clip).abs() > 0.005 {
            self.shared.borrow_mut().sticky_bottom = clean_clip;
            if let Some(clip_host) = self.sticky_clip_host {
                window.set_motion_scalar(clip_host, PropertyKind::TranslateY, clean_clip);
            }
            self.last_sticky_clip_y = clean_clip;
        }
        let delta = match direction {
            StackDirection::TopDown => -(scroll_y - self.baked_scroll_y),
            StackDirection::BottomUp => scroll_y - self.baked_scroll_y,
        };
        let rows_ty = if self.sticky_clip_host.is_some() {
            delta - self.last_sticky_clip_y
        } else {
            delta
        };
        if (self.last_rows_ty - rows_ty).abs() > 0.005 {
            window.set_motion_scalar(self.rows_layer, PropertyKind::TranslateY, rows_ty);
            self.last_rows_ty = rows_ty;
        }
        if let Some(layer) = self.frozen_rows_layer
            && (self.last_frozen_ty - rows_ty).abs() > 0.005
        {
            window.set_motion_scalar(layer, PropertyKind::TranslateY, rows_ty);
            self.last_frozen_ty = rows_ty;
        }
    }

    fn sync_sticky_clip(&mut self, window: &mut Window, clip_y: f32) {
        let (scroll_y, dir) = {
            let st = self.shared.borrow();
            (st.core.scroll_y(), st.core.direction())
        };
        self.sync_container_motion(window, scroll_y, dir, clip_y);
    }

    pub fn viewport_rect(&self, window: &Window) -> LogicalRect {
        window.node_screen_rect(self.root)
    }

    pub fn scroll_y(&self) -> f32 {
        self.shared.borrow().core.scroll_y()
    }

    pub const fn baked_scroll_y(&self) -> f32 {
        self.baked_scroll_y
    }

    pub fn viewport_height(&self) -> f32 {
        self.shared.borrow().core.viewport_height()
    }

    pub fn max_scroll(&self) -> f32 {
        self.shared.borrow().core.max_scroll()
    }

    pub fn row_count(&self) -> usize {
        self.shared.borrow().core.row_count()
    }

    pub fn hovered_index(&self) -> Option<usize> {
        self.shared.borrow().hovered_index
    }

    pub fn total_height(&self) -> f32 {
        self.shared.borrow().core.total_height()
    }

    pub fn effective_row_height(&self) -> f32 {
        self.shared.borrow().core.effective_uniform_height()
    }

    pub fn visible_range(&self) -> Range<usize> {
        self.shared.borrow().core.visible_range()
    }

    pub fn active_key(&self) -> Option<K> {
        self.shared.borrow().active_key.clone()
    }

    pub fn set_active_key(&mut self, _window: &mut Window, key: Option<K>) {
        self.shared.borrow_mut().active_key = key;
    }

    pub fn set_hover_color(&mut self, window: &mut Window, color: Color) {
        if let Some(nodes) = &self.shared.borrow().hover_nodes {
            nodes.set_color(window, color);
        }
    }

    pub fn set_hover_index(
        &mut self,
        window: &mut Window,
        index: Option<usize>,
        row_emphasis: f32,
    ) {
        let vp_rect = window.node_screen_rect(self.root);
        let mut guard = self.shared.borrow_mut();
        let st = &mut *guard;
        st.hovered_index = index;
        if index.is_none() {
            st.last_hover_cursor = None;
        }
        let mode = st.hover_overlay;
        if let Some(nodes) = &mut st.hover_nodes {
            nodes.sync(window, mode, vp_rect, &st.core, index, row_emphasis);
        }
    }

    pub fn hover_overlay_nodes(&self) -> (NodeId, NodeId, NodeId) {
        let st = self.shared.borrow();
        st.hover_nodes
            .as_ref()
            .map_or((self.root, self.root, self.root), |n| {
                (
                    n.range_veil.unwrap_or(self.root),
                    n.row_veil,
                    n.edge_line.unwrap_or(self.root),
                )
            })
    }

    pub fn set_overscan(&mut self, overscan: usize) {
        self.shared.borrow_mut().core.set_overscan(overscan);
    }

    pub fn set_row_extent(&mut self, extent: RowExtent, scale: f32) {
        let mut st = self.shared.borrow_mut();
        let count = st.core.row_count();
        match extent {
            RowExtent::Uniform(h) => st.core.set_uniform(count, h, scale),
            RowExtent::Variable => {
                if !matches!(st.core.extent(), RowExtent::Variable) {
                    st.core.set_variable(&[], scale);
                }
            }
        }
    }

    pub fn slot_for_visible(&self, visible_index: usize) -> Option<&R> {
        let b = self.pool.bindings().get(visible_index)?;
        self.slots.get(b.slot).map(|s| &s.slot)
    }

    pub fn row_node_for_visible(&self, visible_index: usize) -> Option<NodeId> {
        let b = self.pool.bindings().get(visible_index)?;
        self.slots.get(b.slot).map(|s| s.row_node)
    }

    pub fn row_node_for_key(&self, key: &K) -> Option<NodeId> {
        let idx = self.pool.slot_of(key)?;
        self.slots.get(idx).map(|s| s.row_node)
    }

    pub fn clear_content(&mut self, window: &mut Window) {
        self.pool.clear();
        for slot in &mut self.slots {
            Self::park_slot(window, slot);
        }
        self.rendered_range = 0..0;
        self.rendered_start_y = 0.0;
        self.rendered_end_y = 0.0;
        self.rendered_vp_h = 0.0;
        self.baked_scroll_y = 0.0;
        if let Some(sh) = &mut self.sticky_header {
            sh.sync(window, None);
        }
        {
            let mut st = self.shared.borrow_mut();
            st.keys.clear();
            let h = st.core.effective_uniform_height();
            st.core.set_uniform(0, h, window.scale().value());
            st.hovered_index = None;
            st.last_hover_cursor = None;
            if let Some(nodes) = &mut st.hover_nodes {
                nodes.hide(window);
            }
            st.sync_scrollbar(window);
        }
        self.sync_sticky_clip(window, 0.0);
    }

    pub fn for_each_visible_slot_mut(&mut self, mut f: impl FnMut(usize, &mut R)) {
        let range_start = self.rendered_range.start;
        for b in self.pool.bindings() {
            if let Some(mounted) = self.slots.get_mut(b.slot) {
                f(range_start + b.visible_index, &mut mounted.slot);
            }
        }
    }

    pub fn for_each_slot_mut(&mut self, mut f: impl FnMut(&mut R)) {
        for mounted in &mut self.slots {
            f(&mut mounted.slot);
        }
    }

    pub fn sync_scroll_motion_only(
        &mut self,
        window: &mut Window,
        groups: &[StickyGroupSpan],
    ) -> bool {
        if self.rendered_range.is_empty() {
            return false;
        }
        let measured_h = window.node_screen_rect(self.root).size.height.0;
        if measured_h.is_finite()
            && measured_h > 0.5
            && (measured_h - self.rendered_vp_h).abs() > 0.5
        {
            return false;
        }
        let (scroll_y, dir, sticky_state) = {
            let st = self.shared.borrow();
            let sy = st.core.scroll_y();
            let vh = st.core.viewport_height();
            let rc = st.core.row_count();
            if (self.rendered_range.start > 0 && sy < self.rendered_start_y)
                || (self.rendered_range.end < rc && sy + vh > self.rendered_end_y)
            {
                return false;
            }
            let sticky = if groups.is_empty() || self.sticky_header.is_none() {
                None
            } else {
                st.core
                    .sticky_header_index(groups, self.sticky_header_height)
            };
            (sy, st.core.direction(), sticky)
        };
        let clip_y = match sticky_state {
            Some((g_idx, y)) => {
                if let Some(sh) = &mut self.sticky_header {
                    sh.sync(window, Some((&groups[g_idx].label, y)));
                }
                (self.sticky_header_height + y).max(0.0)
            }
            None => {
                if let Some(sh) = &mut self.sticky_header {
                    sh.sync(window, None);
                }
                0.0
            }
        };
        self.sync_container_motion(window, scroll_y, dir, clip_y);
        let mut guard = self.shared.borrow_mut();
        let st = &mut *guard;
        if let Some(h_idx) = st.hovered_index
            && let Some(nodes) = &mut st.hover_nodes
        {
            let vp_rect = window.node_screen_rect(self.root);
            let mode = st.hover_overlay;
            nodes.sync(window, mode, vp_rect, &st.core, Some(h_idx), 1.0);
        }
        st.sync_scrollbar(window);
        true
    }

    pub fn sync_scroll<'item>(
        &mut self,
        ctx: &mut UiContext<'_>,
        groups: &[StickyGroupSpan],
        item_at: impl FnMut(usize) -> R::Item<'item>,
        user: &mut R::Context<'_>,
    ) -> bool {
        if self.sync_scroll_motion_only(ctx.window, groups) {
            return false;
        }
        self.last_theme = Arc::clone(&ctx.theme);
        let measured_h = ctx.window.node_screen_rect(self.root).size.height.0;
        let sticky_state = {
            let mut st = self.shared.borrow_mut();
            if measured_h.is_finite() && measured_h > 0.5 {
                st.core.set_viewport_height(measured_h);
            }
            if groups.is_empty() || self.sticky_header.is_none() {
                None
            } else {
                st.core
                    .sticky_header_index(groups, self.sticky_header_height)
            }
        };
        match sticky_state {
            Some((g_idx, y)) => {
                if let Some(sh) = &mut self.sticky_header {
                    sh.sync(ctx.window, Some((&groups[g_idx].label, y)));
                }
                let clip_y = (self.sticky_header_height + y).max(0.0);
                self.sync_sticky_clip(ctx.window, clip_y);
            }
            None => {
                if let Some(sh) = &mut self.sticky_header {
                    sh.sync(ctx.window, None);
                }
                self.sync_sticky_clip(ctx.window, 0.0);
            }
        }
        self.reconcile_slots_cached_keys(ctx, RowSyncOptions::default(), true, item_at, user);
        true
    }

    pub fn set_scroll_y(&mut self, window: &mut Window, y: f32) -> bool {
        let mut st = self.shared.borrow_mut();
        let changed = st.core.set_scroll_y(y);
        st.sync_scrollbar(window);
        changed
    }

    pub fn scroll_by(&mut self, window: &mut Window, dy: f32) -> bool {
        let mut st = self.shared.borrow_mut();
        let changed = st.core.scroll_by(dy);
        st.sync_scrollbar(window);
        changed
    }

    pub fn scroll_to_index(&mut self, window: &mut Window, index: usize) -> bool {
        let mut st = self.shared.borrow_mut();
        let Some(off) = st.core.scroll_offset_to_reveal(index) else {
            return false;
        };
        let changed = st.core.set_scroll_y(off);
        st.sync_scrollbar(window);
        changed
    }

    pub fn scroll_to_key(&mut self, window: &mut Window, key: &K) -> bool {
        let idx = self.shared.borrow().keys.iter().position(|k| k == key);
        match idx {
            Some(i) => self.scroll_to_index(window, i),
            None => false,
        }
    }

    pub fn row_screen_rect(&self, window: &Window, index: usize) -> Option<LogicalRect> {
        self.shared.borrow().row_screen_rect(window, index)
    }

    pub fn slot_for_key(&self, key: &K) -> Option<&R> {
        let idx = self.pool.slot_of(key)?;
        self.slots.get(idx).map(|s| &s.slot)
    }

    pub fn slot_for_key_mut(&mut self, key: &K) -> Option<&mut R> {
        let idx = self.pool.slot_of(key)?;
        self.slots.get_mut(idx).map(|s| &mut s.slot)
    }

    pub fn stats(&self) -> VirtualListStats {
        let mut s = self.stats;
        s.clamped_non_finite_heights = self.shared.borrow().core.clamped_non_finite_heights();
        s
    }

    pub fn is_scrollbar_visible(&self) -> bool {
        self.shared.borrow().scrollbar.is_visible()
    }

    pub fn set_overlay_state(&mut self, window: &mut Window, state: ListOverlayState) {
        if self.overlay_state == state || !window.is_alive(self.overlay_layer) {
            return;
        }
        self.overlay_state = state.clone();
        window.clear_children(self.overlay_layer);
        match state {
            ListOverlayState::Ready => {
                let _ = window.set_layout_style(
                    self.overlay_layer,
                    ls().absolute().inset_all(px(0.0)).display_none(),
                );
            }
            ListOverlayState::Loading => {
                let _ = window.set_layout_style(
                    self.overlay_layer,
                    ls().absolute()
                        .inset_all(px(0.0))
                        .row()
                        .align_center()
                        .justify_center(),
                );
                let mut ctx = UiContext::new(window, Arc::clone(&self.last_theme));
                BrandLoader::new(px(28.0)).mount(&mut ctx, self.overlay_layer);
            }
            ListOverlayState::Empty { title, detail } => {
                let _ = window.set_layout_style(
                    self.overlay_layer,
                    ls().absolute()
                        .inset_all(px(0.0))
                        .column()
                        .align_center()
                        .justify_center(),
                );
                let mut ctx = UiContext::new(window, Arc::clone(&self.last_theme));
                let mut empty = EmptyState::new(title);
                if !detail.is_empty() {
                    empty = empty.description(detail);
                }
                empty.mount(&mut ctx, self.overlay_layer);
            }
        }
    }

    pub fn sync_uniform<'item>(
        &mut self,
        ctx: &mut UiContext<'_>,
        keys: &[K],
        item_at: impl FnMut(usize) -> R::Item<'item>,
        user: &mut R::Context<'_>,
    ) {
        let row_h = match self.shared.borrow().core.extent() {
            RowExtent::Uniform(h) => h,
            RowExtent::Variable => self.shared.borrow().core.effective_uniform_height(),
        };
        self.sync_uniform_with_meta(ctx, keys, row_h, RowSyncOptions::default(), item_at, user);
    }

    pub(crate) fn sync_uniform_with_meta<'item>(
        &mut self,
        ctx: &mut UiContext<'_>,
        keys: &[K],
        row_h: f32,
        opts: RowSyncOptions,
        item_at: impl FnMut(usize) -> R::Item<'item>,
        user: &mut R::Context<'_>,
    ) {
        self.last_theme = Arc::clone(&ctx.theme);
        let scale = ctx.window.scale().value();
        let vp_h = if let Some(hint) = self.viewport_height_hint {
            hint
        } else {
            let measured_h = ctx.window.node_screen_rect(self.root).size.height.0;
            if measured_h.is_finite() && measured_h > 0.5 {
                measured_h
            } else {
                let fallback = ctx.window.viewport().height.0;
                if fallback.is_finite() && fallback > 0.5 {
                    fallback.min(360.0)
                } else {
                    0.0
                }
            }
        };
        {
            let mut st = self.shared.borrow_mut();
            if vp_h > 0.0 {
                st.core.set_viewport_height(vp_h);
            }
            st.core.set_uniform(keys.len(), row_h, scale);
            if st.keys.as_slice() != keys {
                st.keys.clear();
                st.keys.extend_from_slice(keys);
            }
        }
        if let Some(sh) = &mut self.sticky_header {
            sh.sync(ctx.window, None);
            self.sync_sticky_clip(ctx.window, 0.0);
        }
        self.reconcile_slots(ctx, keys, opts, false, item_at, user);
    }

    pub fn rebind_visible<'item>(
        &mut self,
        ctx: &mut UiContext<'_>,
        item_at: impl FnMut(usize) -> R::Item<'item>,
        user: &mut R::Context<'_>,
    ) {
        self.rebind_visible_with_meta(ctx, RowSyncOptions::default(), item_at, user);
    }

    pub(crate) fn rebind_visible_with_meta<'item>(
        &mut self,
        ctx: &mut UiContext<'_>,
        opts: RowSyncOptions,
        mut item_at: impl FnMut(usize) -> R::Item<'item>,
        user: &mut R::Context<'_>,
    ) {
        if self.rendered_range.is_empty() || self.pool.bindings().is_empty() {
            return;
        }
        self.last_theme = Arc::clone(&ctx.theme);
        let vp_rect = ctx.window.node_screen_rect(self.root);
        let vp_w = vp_rect.size.width.0.max(0.0);
        let st = self.shared.borrow();
        let active_key = &st.active_key;
        let is_uniform = matches!(st.core.extent(), RowExtent::Uniform(_));
        let eff_h = st.core.effective_uniform_height();
        let scroll_y = st.core.scroll_y();
        let vp_h = st.core.viewport_height();
        let direction = st.core.direction();
        let range_start = self.rendered_range.start;

        for binding in self.pool.bindings() {
            let row_index = range_start + binding.visible_index;
            let mounted = &mut self.slots[binding.slot];
            let (row_offset, row_h) = if is_uniform {
                (row_index as f32 * eff_h, eff_h)
            } else {
                st.core.row_span(row_index).unwrap_or((0.0, eff_h))
            };
            let vp_y = match direction {
                StackDirection::TopDown => row_offset - scroll_y,
                StackDirection::BottomUp => vp_h - (row_offset + row_h - scroll_y),
            };
            let is_active = active_key.as_ref() == Some(&binding.key);
            let meta = RowBindMeta {
                row_index,
                selected: is_active,
                active: is_active,
                compact: opts.compact,
                slot_reused: true,
                row_rect: [vp_rect.origin.x.0, vp_rect.origin.y.0 + vp_y, vp_w, row_h],
                visible_cols: opts.visible_cols,
                cols_window_changed: opts.cols_window_changed,
            };
            let item = item_at(row_index);
            mounted.slot.bind_slot(ctx, &meta, item, user);
        }
    }

    pub fn sync_variable<'item>(
        &mut self,
        ctx: &mut UiContext<'_>,
        keys: &[K],
        heights: &[f32],
        groups: &[StickyGroupSpan],
        item_at: impl FnMut(usize) -> R::Item<'item>,
        user: &mut R::Context<'_>,
    ) {
        self.sync_variable_with_meta(
            ctx,
            keys,
            heights,
            groups,
            RowSyncOptions::default(),
            item_at,
            user,
        );
    }

    pub(crate) fn sync_variable_with_meta<'item>(
        &mut self,
        ctx: &mut UiContext<'_>,
        keys: &[K],
        heights: &[f32],
        groups: &[StickyGroupSpan],
        opts: RowSyncOptions,
        item_at: impl FnMut(usize) -> R::Item<'item>,
        user: &mut R::Context<'_>,
    ) {
        self.last_theme = Arc::clone(&ctx.theme);
        let scale = ctx.window.scale().value();
        let vp_h = if let Some(hint) = self.viewport_height_hint {
            hint
        } else {
            let measured_h = ctx.window.node_screen_rect(self.root).size.height.0;
            if measured_h.is_finite() && measured_h > 0.5 {
                measured_h
            } else {
                let fallback = ctx.window.viewport().height.0;
                if fallback.is_finite() && fallback > 0.5 {
                    fallback.min(360.0)
                } else {
                    0.0
                }
            }
        };
        let len = keys.len().min(heights.len());
        let sticky_state = {
            let mut st = self.shared.borrow_mut();
            if vp_h > 0.0 {
                st.core.set_viewport_height(vp_h);
            }
            st.core.set_variable(&heights[..len], scale);
            if st.keys.as_slice() != &keys[..len] {
                st.keys.clear();
                st.keys.extend_from_slice(&keys[..len]);
            }
            if groups.is_empty() || self.sticky_header.is_none() {
                None
            } else {
                st.core
                    .sticky_header_index(groups, self.sticky_header_height)
            }
        };
        if let Some(sh) = &mut self.sticky_header {
            match sticky_state {
                Some((g_idx, y)) => {
                    sh.sync(ctx.window, Some((&groups[g_idx].label, y)));
                    let clip_y = (self.sticky_header_height + y).max(0.0);
                    self.sync_sticky_clip(ctx.window, clip_y);
                }
                None => {
                    sh.sync(ctx.window, None);
                    self.sync_sticky_clip(ctx.window, 0.0);
                }
            }
        }
        self.reconcile_slots(ctx, &keys[..len], opts, false, item_at, user);
    }

    fn reconcile_slots_cached_keys<'item>(
        &mut self,
        ctx: &mut UiContext<'_>,
        opts: RowSyncOptions,
        skip_reused_bind: bool,
        item_at: impl FnMut(usize) -> R::Item<'item>,
        user: &mut R::Context<'_>,
    ) {
        let range = self.shared.borrow().core.visible_range();
        self.vis_keys_scratch.clear();
        if !range.is_empty() {
            let st = self.shared.borrow();
            let end = range.end.min(st.keys.len());
            if range.start < end {
                self.vis_keys_scratch
                    .extend_from_slice(&st.keys[range.start..end]);
            }
        }
        let vis_keys = std::mem::take(&mut self.vis_keys_scratch);
        self.reconcile_visible_keys(ctx, range, &vis_keys, opts, skip_reused_bind, item_at, user);
        self.vis_keys_scratch = vis_keys;
    }

    fn reconcile_slots<'item>(
        &mut self,
        ctx: &mut UiContext<'_>,
        keys: &[K],
        opts: RowSyncOptions,
        skip_reused_bind: bool,
        item_at: impl FnMut(usize) -> R::Item<'item>,
        user: &mut R::Context<'_>,
    ) {
        let range = self.shared.borrow().core.visible_range();
        let slice = if range.start < range.end && range.end <= keys.len() {
            &keys[range.clone()]
        } else {
            &[]
        };
        self.reconcile_visible_keys(ctx, range, slice, opts, skip_reused_bind, item_at, user);
    }

    fn reconcile_visible_keys<'item>(
        &mut self,
        ctx: &mut UiContext<'_>,
        range: Range<usize>,
        visible_keys: &[K],
        opts: RowSyncOptions,
        skip_reused_bind: bool,
        mut item_at: impl FnMut(usize) -> R::Item<'item>,
        user: &mut R::Context<'_>,
    ) {
        let (active_key, eff_h, scroll_y, vp_h, row_count, direction) = {
            let st = self.shared.borrow();
            (
                st.active_key.clone(),
                st.core.effective_uniform_height(),
                st.core.scroll_y(),
                st.core.viewport_height(),
                st.core.row_count(),
                st.core.direction(),
            )
        };
        if range.is_empty() || visible_keys.is_empty() {
            self.pool.clear();
            for &vac in self.pool.vacated() {
                Self::park_slot(ctx.window, &mut self.slots[vac]);
                self.stats.slot_evictions = self.stats.slot_evictions.saturating_add(1);
            }
            self.rendered_range = 0..0;
            self.rendered_start_y = 0.0;
            self.rendered_end_y = 0.0;
            self.rendered_vp_h = vp_h;
            let mut st = self.shared.borrow_mut();
            if st.hovered_index.take().is_some()
                && let Some(nodes) = &mut st.hover_nodes
            {
                nodes.hide(ctx.window);
            }
            st.sync_scrollbar(ctx.window);
            return;
        }

        let rebased_scroll = self.rendered_range.is_empty()
            || (scroll_y - self.baked_scroll_y).abs() > 8192.0
            || (direction == StackDirection::BottomUp && (self.rendered_vp_h - vp_h).abs() > 0.05);
        if rebased_scroll {
            self.baked_scroll_y = scroll_y;
        }
        let baked_scroll = self.baked_scroll_y;

        let needed = {
            let st = self.shared.borrow();
            let steady = match st.core.extent() {
                RowExtent::Uniform(_) => {
                    let h = st.core.effective_uniform_height().max(MIN_ROW_HEIGHT_PX);
                    let vis = if vp_h.is_finite() && vp_h > 0.0 {
                        (vp_h / h).ceil() as usize + 1
                    } else {
                        0
                    };
                    vis.saturating_add(st.core.overscan().saturating_mul(2))
                        .min(row_count)
                }
                RowExtent::Variable => 0,
            };
            visible_keys.len().max(steady).min(MAX_VIRTUAL_ROW_SLOTS)
        };
        self.ensure_slots(ctx, needed, eff_h);
        if !self.pool.mark_all_reused_if_matching(visible_keys) {
            let st = self.shared.borrow();
            let slots = &self.slots;
            let range_start = range.start;
            self.pool
                .reconcile_with_affinity(visible_keys.iter().cloned(), |slot, vis_idx| {
                    let row_index = range_start + vis_idx;
                    let target_h = st.core.row_span(row_index).map_or(eff_h, |(_, h)| h);
                    slots
                        .get(slot)
                        .is_some_and(|m| (m.row_h - target_h).abs() <= 0.01)
                });
        }

        for &vac in self.pool.vacated() {
            Self::park_slot(ctx.window, &mut self.slots[vac]);
            self.stats.slot_evictions = self.stats.slot_evictions.saturating_add(1);
        }

        let is_uniform = matches!(self.shared.borrow().core.extent(), RowExtent::Uniform(_));
        let divider_color = ctx.theme.palette.divider;
        let a11y_active = ctx.window.is_a11y_active();
        let vp_rect = ctx.window.node_screen_rect(self.root);
        let bindings = self.pool.bindings();
        let shared_guard = (!is_uniform).then(|| self.shared.borrow());

        for binding in bindings {
            let row_index = range.start + binding.visible_index;
            let mounted = &mut self.slots[binding.slot];
            if binding.reused {
                self.stats.slot_reuses = self.stats.slot_reuses.saturating_add(1);
                if skip_reused_bind
                    && !rebased_scroll
                    && mounted.active
                    && mounted.last_row_index == Some(row_index)
                {
                    continue;
                }
            }
            let (row_offset, row_h) = if is_uniform {
                (row_index as f32 * eff_h, eff_h)
            } else {
                shared_guard
                    .as_ref()
                    .and_then(|st| st.core.row_span(row_index))
                    .unwrap_or((0.0, eff_h))
            };
            let vp_y_at_baked = match direction {
                StackDirection::TopDown => row_offset - baked_scroll,
                StackDirection::BottomUp => vp_h - (row_offset + row_h - baked_scroll),
            };
            let vp_y = match direction {
                StackDirection::TopDown => row_offset - scroll_y,
                StackDirection::BottomUp => vp_h - (row_offset + row_h - scroll_y),
            };
            if (mounted.row_h - row_h).abs() > 0.01 {
                let lay = slot_box_layout(mounted.base_top, row_h);
                ctx.set_layout_style(mounted.row_node, lay.clone());
                if let Some(fn_node) = mounted.frozen_node {
                    ctx.set_layout_style(fn_node, lay);
                }
                mounted.row_h = row_h;
            }
            let ty = vp_y_at_baked - mounted.base_top;
            if !mounted.active || (mounted.last_ty - ty).abs() > 0.01 {
                ctx.window
                    .set_motion_scalar(mounted.row_node, PropertyKind::TranslateY, ty);
                if let Some(fn_node) = mounted.frozen_node {
                    ctx.window
                        .set_motion_scalar(fn_node, PropertyKind::TranslateY, ty);
                }
                mounted.last_ty = ty;
            }
            if !mounted.active {
                let _ = ctx
                    .window
                    .set_node_opacity_paint_only(mounted.row_node, 1.0);
                ctx.window.set_pointer_transparent(mounted.row_node, false);
                ctx.window.set_a11y_hidden(mounted.row_node, false);
                if let Some(fn_node) = mounted.frozen_node {
                    let _ = ctx.window.set_node_opacity_paint_only(fn_node, 1.0);
                    ctx.window.set_pointer_transparent(fn_node, false);
                    ctx.window.set_a11y_hidden(fn_node, false);
                }
                mounted.active = true;
            }
            if let Some(sep) = mounted.separator {
                let show_sep = row_index > 0;
                if mounted.sep_visible != show_sep {
                    ctx.set_visual_style(
                        sep,
                        VisualStyle::default()
                            .with_background(divider_color)
                            .with_opacity(if show_sep { 1.0 } else { 0.0 }),
                    );
                    mounted.sep_visible = show_sep;
                }
            }
            if (!binding.reused || mounted.last_row_index != Some(row_index)) && a11y_active {
                ctx.window
                    .set_a11y_label(mounted.row_node, format_smolstr!("item {row_index}"));
            }
            mounted.last_row_index = Some(row_index);
            if skip_reused_bind && binding.reused {
                continue;
            }
            let is_active = active_key.as_ref() == Some(&binding.key);
            let meta = RowBindMeta {
                row_index,
                selected: is_active,
                active: is_active,
                compact: opts.compact,
                slot_reused: binding.reused,
                row_rect: [
                    vp_rect.origin.x.0,
                    vp_rect.origin.y.0 + vp_y,
                    vp_rect.size.width.0.max(0.0),
                    row_h,
                ],
                visible_cols: opts.visible_cols,
                cols_window_changed: opts.cols_window_changed,
            };
            let item = item_at(row_index);
            mounted.slot.bind_slot(ctx, &meta, item, user);
        }
        drop(shared_guard);

        let (r_start_y, r_end_y) = {
            let st = self.shared.borrow();
            let sy = if range.start == 0 {
                0.0
            } else {
                st.core.row_span(range.start).map_or(0.0, |(o, _)| o)
            };
            let ey = if range.end >= row_count {
                f32::MAX
            } else {
                st.core
                    .row_span(range.end - 1)
                    .map_or(f32::MAX, |(o, h)| o + h)
            };
            (sy, ey)
        };
        self.rendered_range = range;
        self.rendered_start_y = r_start_y;
        self.rendered_end_y = r_end_y;
        self.rendered_vp_h = vp_h;
        self.sync_container_motion(ctx.window, scroll_y, direction, self.last_sticky_clip_y);

        let mut guard = self.shared.borrow_mut();
        let st = &mut *guard;
        if let Some(h_idx) = st.hovered_index {
            if h_idx >= st.core.row_count() {
                st.hovered_index = None;
                if let Some(nodes) = &mut st.hover_nodes {
                    nodes.hide(ctx.window);
                }
            } else if let Some(nodes) = &mut st.hover_nodes {
                let mode = st.hover_overlay;
                nodes.sync(ctx.window, mode, vp_rect, &st.core, Some(h_idx), 1.0);
            }
        }
        st.sync_scrollbar(ctx.window);
    }

    fn ensure_slots(&mut self, ctx: &mut UiContext<'_>, needed: usize, row_h: f32) {
        self.pool.ensure_capacity(needed);
        if self.slots.len() >= needed {
            return;
        }
        let parked_vis = Arc::new(VisualStyle::default().with_opacity(0.0));
        let divider_color = ctx.theme.palette.divider;
        let mut sep_lay = ls().absolute().height(px(1.0));
        sep_lay.taffy.inset.left = LengthPercentageAuto::length(0.0);
        sep_lay.taffy.inset.right = LengthPercentageAuto::length(0.0);
        sep_lay.taffy.inset.top = LengthPercentageAuto::length(0.0);
        let sep_lay = Rc::new(sep_lay);
        let sep_vis = Arc::new(
            VisualStyle::default()
                .with_background(divider_color)
                .with_opacity(0.0),
        );
        self.slots.reserve(needed - self.slots.len());
        while self.slots.len() < needed {
            let base_top = self.slots.len() as f32 * row_h;
            let lay = Rc::new(slot_box_layout(base_top, row_h));
            let row_node =
                ctx.mount_box_rc(self.rows_layer, Rc::clone(&lay), Arc::clone(&parked_vis));
            ctx.set_a11y(
                row_node,
                accesskit::Role::ListItem,
                SmolStr::new_static(""),
                None,
            );
            ctx.set_focusable(row_node, FocusPolicy::None);
            ctx.window.set_pointer_transparent(row_node, true);
            ctx.window.set_a11y_hidden(row_node, true);
            ctx.window
                .set_motion_scalar(row_node, PropertyKind::TranslateY, PARK_OFFSCREEN_Y);

            let frozen_node = self.frozen_rows_layer.map(|layer| {
                let fn_node = ctx.mount_box_rc(layer, Rc::clone(&lay), Arc::clone(&parked_vis));
                ctx.set_focusable(fn_node, FocusPolicy::None);
                ctx.window.set_pointer_transparent(fn_node, true);
                ctx.window.set_a11y_hidden(fn_node, true);
                ctx.window
                    .set_motion_scalar(fn_node, PropertyKind::TranslateY, PARK_OFFSCREEN_Y);
                fn_node
            });

            let separator = self.separators.then(|| {
                let sep = ctx.mount_box_rc(row_node, Rc::clone(&sep_lay), Arc::clone(&sep_vis));
                ctx.set_pointer_transparent(sep);
                ctx.set_a11y_hidden(sep, true);
                sep
            });

            let host = RowSlotHost {
                row_node,
                frozen_node,
                backdrop_slot: BackdropSlotNodes {
                    fill_host: self.fills_layer,
                    flash_host: row_node,
                },
            };
            let slot = R::mount_slot(ctx, host);
            self.stats.slot_mounts = self.stats.slot_mounts.saturating_add(1);
            self.slots.push(MountedSlot {
                row_node,
                frozen_node,
                separator,
                slot,
                active: false,
                sep_visible: false,
                base_top,
                row_h,
                last_ty: PARK_OFFSCREEN_Y,
                last_row_index: None,
            });
        }
    }

    fn park_slot(window: &mut Window, mounted: &mut MountedSlot<R>) {
        if !mounted.active {
            return;
        }
        mounted.slot.deactivate_slot(window);
        let _ = window.set_node_opacity_paint_only(mounted.row_node, 0.0);
        window.set_motion_scalar(mounted.row_node, PropertyKind::TranslateY, PARK_OFFSCREEN_Y);
        window.set_pointer_transparent(mounted.row_node, true);
        window.set_a11y_hidden(mounted.row_node, true);
        if let Some(fn_node) = mounted.frozen_node {
            let _ = window.set_node_opacity_paint_only(fn_node, 0.0);
            window.set_motion_scalar(fn_node, PropertyKind::TranslateY, PARK_OFFSCREEN_Y);
            window.set_pointer_transparent(fn_node, true);
            window.set_a11y_hidden(fn_node, true);
        }
        mounted.active = false;
        mounted.last_ty = PARK_OFFSCREEN_Y;
        mounted.last_row_index = None;
    }

    pub fn sync_theme(&mut self, window: &mut Window, theme: &Arc<Theme>) {
        self.last_theme = Arc::clone(theme);
        {
            let st = self.shared.borrow();
            st.scrollbar.sync_theme(window, theme);
            if let Some(nodes) = &st.hover_nodes {
                nodes.set_color(window, theme.palette.accent);
            }
        }
        if let Some(sh) = &mut self.sticky_header {
            sh.sync_theme(window, theme);
        }
        let divider = theme.palette.divider;
        if let Some(fd) = self.frozen_divider
            && window.is_alive(fd)
        {
            let _ = window.set_visual_style(fd, bg_vis(divider, px(0.0)));
        }
        for mounted in &mut self.slots {
            if let Some(sep) = mounted.separator
                && window.is_alive(sep)
            {
                let _ = window.set_visual_style(
                    sep,
                    VisualStyle::default()
                        .with_background(divider)
                        .with_opacity(if mounted.sep_visible { 1.0 } else { 0.0 }),
                );
            }
            mounted.slot.sync_theme(window, theme);
        }
    }
}

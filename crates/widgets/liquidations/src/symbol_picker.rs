use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use ahash::AHashMap;
use i18n::{t, translate::Translate};
use nucleo::{
    Config as MatcherConfig, Matcher, Utf32Str,
    pattern::{CaseMatching, Normalization, Pattern},
};
use smol_str::SmolStr;
use ui::{
    animation::PropertyKind,
    app::{LocalLayer, Window},
    color::Color,
    context::UiContext,
    controls::{
        button::{Button, ButtonHandle, ButtonTone},
        feedback::{Badge, BadgeHandle, BadgeTone},
        icon::{Icon, IconName},
        input::{SearchInput, SearchInputHandle},
        overlay::{ModalHandle, ModalPreset, ModalShell},
        surface::{EmptyState, Separator},
        text::{RetainedText, RetainedTextHandle, RetainedTextMode},
        virtual_list::{
            HoverOverlay, RowBindMeta, RowClickKind, RowExtent, RowSlot, RowSlotHost,
            StackDirection, VirtualList, VirtualListConfig, VirtualListHandle,
        },
    },
    event::KeyCode,
    interaction::{EventPhase, Propagation, RoutedEvent},
    math::{LogicalEdges, clamp_f32, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::{TextOverflow, TextWrap},
    theme::{ControlSize, IconSize, TextRole, Theme},
    tree::NodeId,
};
use widget::services::LanguageState;

const MODAL_WIDTH_PX: f32 = 760.0;
const MODAL_MIN_HEIGHT_PX: f32 = 300.0;
const MODAL_MAX_HEIGHT_PX: f32 = 520.0;
const MODAL_VIEWPORT_MARGIN_PX: f32 = 24.0;
const ROW_GAP_PX: f32 = 2.0;
const POOL_OVERSCAN: usize = 1;
const MAX_POOL_SLOTS: usize = 24;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SymbolPickerSide {
    Selected,
    Available,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SymbolPickerEntry {
    pub symbol: SmolStr,
    pub available: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SymbolPickerAction {
    Confirm,
    Cancel,
    Dismissed,
}

pub struct SymbolPickerModel {
    entries: Vec<SymbolPickerEntry>,
    available_count: usize,
    in_selected: Vec<bool>,
    online_selected_count: usize,
    selected_rev: Vec<usize>,
    left_query: SmolStr,
    right_query: SmolStr,
    left_visible: Vec<usize>,
    right_visible: Vec<usize>,
    left_scores: Vec<u32>,
    right_scores: Vec<u32>,
    left_highlighted: Option<usize>,
    right_highlighted: Option<usize>,
    matcher: Matcher,
    utf32_buf: Vec<char>,
    scored_scratch: Vec<(u32, usize)>,
}

impl SymbolPickerModel {
    pub fn new(available_sorted: Vec<SmolStr>, initial_selected: &[SmolStr]) -> Self {
        let mut model = Self {
            entries: Vec::new(),
            available_count: 0,
            in_selected: Vec::new(),
            online_selected_count: 0,
            selected_rev: Vec::new(),
            left_query: SmolStr::new_static(""),
            right_query: SmolStr::new_static(""),
            left_visible: Vec::new(),
            right_visible: Vec::new(),
            left_scores: Vec::new(),
            right_scores: Vec::new(),
            left_highlighted: None,
            right_highlighted: None,
            matcher: Matcher::new(MatcherConfig::DEFAULT),
            utf32_buf: Vec::with_capacity(64),
            scored_scratch: Vec::new(),
        };
        model.reset_catalog(available_sorted, initial_selected);
        model.rebuild_left_visible();
        model.rebuild_right_visible();
        model
    }

    pub fn available_count(&self) -> usize {
        self.available_count
    }

    pub fn entry(&self, id: usize) -> Option<&SymbolPickerEntry> {
        self.entries.get(id)
    }

    pub fn query(&self, side: SymbolPickerSide) -> &str {
        match side {
            SymbolPickerSide::Selected => self.left_query.as_str(),
            SymbolPickerSide::Available => self.right_query.as_str(),
        }
    }

    pub fn visible_ids(&self, side: SymbolPickerSide) -> &[usize] {
        match side {
            SymbolPickerSide::Selected => &self.left_visible,
            SymbolPickerSide::Available => &self.right_visible,
        }
    }

    pub fn highlighted(&self, side: SymbolPickerSide) -> Option<usize> {
        match side {
            SymbolPickerSide::Selected => self.left_highlighted,
            SymbolPickerSide::Available => self.right_highlighted,
        }
    }

    pub fn total_selected_count(&self) -> usize {
        self.selected_rev.len()
    }

    #[cfg(test)]
    pub(crate) fn selected_rev(&self) -> &[usize] {
        &self.selected_rev
    }

    pub fn total_available_count(&self) -> usize {
        self.available_count
            .saturating_sub(self.online_selected_count)
    }

    pub fn can_add_right_matches(&self) -> bool {
        !self.right_query.trim().is_empty() && !self.right_visible.is_empty()
    }

    pub fn draft_selected(&self) -> Vec<SmolStr> {
        self.selected_rev
            .iter()
            .rev()
            .map(|&id| self.entries[id].symbol.clone())
            .collect()
    }

    pub fn set_query(&mut self, side: SymbolPickerSide, query: &str) -> bool {
        match side {
            SymbolPickerSide::Selected => {
                if self.left_query == query {
                    return false;
                }
                self.left_query = SmolStr::new(query);
                self.left_highlighted = None;
                self.rebuild_left_visible();
                true
            }
            SymbolPickerSide::Available => {
                if self.right_query == query {
                    return false;
                }
                self.right_query = SmolStr::new(query);
                self.right_highlighted = None;
                self.rebuild_right_visible();
                true
            }
        }
    }

    pub fn add_right_visible(&mut self, vis_idx: usize) -> bool {
        if vis_idx >= self.right_visible.len() {
            return false;
        }
        let id = self.right_visible.remove(vis_idx);
        if !self.right_scores.is_empty() {
            self.right_scores.remove(vis_idx);
        }
        self.in_selected[id] = true;
        self.online_selected_count += 1;
        self.selected_rev.push(id);

        let trimmed = self.left_query.trim();
        if trimmed.is_empty() {
            self.left_visible.insert(0, id);
        } else {
            let pat = Pattern::parse(trimmed, CaseMatching::Ignore, Normalization::Smart);
            let hay = Utf32Str::new(self.entries[id].symbol.as_str(), &mut self.utf32_buf);
            if let Some(score) = pat.score(hay, &mut self.matcher) {
                let pos = self.left_scores.partition_point(|&s| s > score);
                self.left_visible.insert(pos, id);
                self.left_scores.insert(pos, score);
            }
        }

        self.left_highlighted = None;
        self.right_highlighted = None;
        true
    }

    pub fn remove_left_visible(&mut self, vis_idx: usize) -> bool {
        if vis_idx >= self.left_visible.len() {
            return false;
        }
        let id = self.left_visible.remove(vis_idx);
        if !self.left_scores.is_empty() {
            self.left_scores.remove(vis_idx);
        }
        if let Some(pos) = self.selected_rev.iter().rposition(|&x| x == id) {
            self.selected_rev.remove(pos);
        }
        self.in_selected[id] = false;

        if id < self.available_count {
            self.online_selected_count -= 1;
            let trimmed = self.right_query.trim();
            if trimmed.is_empty() {
                let pos = self.right_visible.partition_point(|&x| x < id);
                self.right_visible.insert(pos, id);
            } else {
                let pat = Pattern::parse(trimmed, CaseMatching::Ignore, Normalization::Smart);
                let hay = Utf32Str::new(self.entries[id].symbol.as_str(), &mut self.utf32_buf);
                if let Some(score) = pat.score(hay, &mut self.matcher) {
                    let mut lo = 0usize;
                    let mut hi = self.right_visible.len();
                    while lo < hi {
                        let mid = lo + (hi - lo) / 2;
                        let mid_score = self.right_scores[mid];
                        let mid_id = self.right_visible[mid];
                        if mid_score > score || (mid_score == score && mid_id < id) {
                            lo = mid + 1;
                        } else {
                            hi = mid;
                        }
                    }
                    self.right_visible.insert(lo, id);
                    self.right_scores.insert(lo, score);
                }
            }
        }

        self.left_highlighted = None;
        self.right_highlighted = None;
        true
    }

    pub fn add_all_right_matches(&mut self) -> bool {
        if !self.can_add_right_matches() {
            return false;
        }
        for &id in self.right_visible.iter().rev() {
            self.in_selected[id] = true;
            self.online_selected_count += 1;
            self.selected_rev.push(id);
        }
        self.right_visible.clear();
        self.right_scores.clear();
        self.rebuild_left_visible();
        self.left_highlighted = None;
        self.right_highlighted = None;
        true
    }

    pub fn clear_selected(&mut self) -> bool {
        if self.selected_rev.is_empty() {
            return false;
        }
        for &id in &self.selected_rev {
            self.in_selected[id] = false;
        }
        self.selected_rev.clear();
        self.online_selected_count = 0;
        self.left_visible.clear();
        self.left_scores.clear();
        self.rebuild_right_visible();
        self.left_highlighted = None;
        self.right_highlighted = None;
        true
    }

    pub fn move_highlight(&mut self, side: SymbolPickerSide, delta: isize) -> Option<usize> {
        let len = self.visible_ids(side).len();
        let target = match side {
            SymbolPickerSide::Selected => &mut self.left_highlighted,
            SymbolPickerSide::Available => &mut self.right_highlighted,
        };
        if len == 0 {
            *target = None;
            return None;
        }
        let next = match *target {
            None => {
                if delta > 0 {
                    Some(0)
                } else if delta < 0 {
                    Some(len - 1)
                } else {
                    None
                }
            }
            Some(cur) => {
                let cur = cur.min(len - 1);
                let step = delta.rem_euclid(len as isize) as usize;
                Some((cur + step) % len)
            }
        };
        *target = next;
        next
    }

    pub fn activate_highlighted(&mut self, side: SymbolPickerSide) -> bool {
        match self.highlighted(side) {
            None => false,
            Some(idx) => match side {
                SymbolPickerSide::Selected => self.remove_left_visible(idx),
                SymbolPickerSide::Available => self.add_right_visible(idx),
            },
        }
    }

    pub fn reconcile_available(&mut self, mut next_available_sorted: Vec<SmolStr>) -> bool {
        normalize_available(&mut next_available_sorted);
        let unchanged = next_available_sorted.len() == self.available_count
            && next_available_sorted
                .iter()
                .zip(&self.entries[..self.available_count])
                .all(|(next_sym, entry)| next_sym == &entry.symbol);
        if unchanged {
            return false;
        }
        let selected_snapshot = self.draft_selected();
        self.reset_catalog(next_available_sorted, &selected_snapshot);
        self.rebuild_left_visible();
        self.rebuild_right_visible();
        self.left_highlighted = None;
        self.right_highlighted = None;
        true
    }

    fn reset_catalog(&mut self, mut available_sorted: Vec<SmolStr>, initial_selected: &[SmolStr]) {
        normalize_available(&mut available_sorted);
        self.entries.clear();
        self.available_count = available_sorted.len();
        for symbol in available_sorted {
            self.entries.push(SymbolPickerEntry {
                symbol,
                available: true,
            });
        }
        self.in_selected.clear();
        self.in_selected.resize(self.available_count, false);
        self.online_selected_count = 0;
        self.selected_rev.clear();

        let mut offline_ids: AHashMap<SmolStr, usize> = AHashMap::new();
        let mut selected_order = Vec::with_capacity(initial_selected.len());
        for raw in initial_selected {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(id) = self.entries[..self.available_count]
                .binary_search_by(|e| e.symbol.as_str().cmp(trimmed))
            {
                if !self.in_selected[id] {
                    self.in_selected[id] = true;
                    self.online_selected_count += 1;
                    selected_order.push(id);
                }
            } else {
                let sym = if trimmed.len() == raw.len() {
                    raw.clone()
                } else {
                    SmolStr::new(trimmed)
                };
                if !offline_ids.contains_key(&sym) {
                    let id = self.entries.len();
                    offline_ids.insert(sym.clone(), id);
                    self.entries.push(SymbolPickerEntry {
                        symbol: sym,
                        available: false,
                    });
                    self.in_selected.push(true);
                    selected_order.push(id);
                }
            }
        }
        self.selected_rev.extend(selected_order.into_iter().rev());
    }

    fn rebuild_left_visible(&mut self) {
        self.left_visible.clear();
        self.left_scores.clear();
        let trimmed = self.left_query.trim();
        if trimmed.is_empty() {
            self.left_visible
                .extend(self.selected_rev.iter().rev().copied());
            return;
        }
        let pat = Pattern::parse(trimmed, CaseMatching::Ignore, Normalization::Smart);
        self.scored_scratch.clear();
        for (rank, &id) in self.selected_rev.iter().rev().enumerate() {
            let hay = Utf32Str::new(self.entries[id].symbol.as_str(), &mut self.utf32_buf);
            if let Some(score) = pat.score(hay, &mut self.matcher) {
                self.scored_scratch.push((score, rank));
            }
        }
        self.scored_scratch
            .sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        let total_sel = self.selected_rev.len();
        self.left_visible.reserve(self.scored_scratch.len());
        self.left_scores.reserve(self.scored_scratch.len());
        for &(score, rank) in &self.scored_scratch {
            let id = self.selected_rev[total_sel - 1 - rank];
            self.left_visible.push(id);
            self.left_scores.push(score);
        }
    }

    fn rebuild_right_visible(&mut self) {
        self.right_visible.clear();
        self.right_scores.clear();
        let trimmed = self.right_query.trim();
        if trimmed.is_empty() {
            for id in 0..self.available_count {
                if !self.in_selected[id] {
                    self.right_visible.push(id);
                }
            }
            return;
        }
        let pat = Pattern::parse(trimmed, CaseMatching::Ignore, Normalization::Smart);
        self.scored_scratch.clear();
        for id in 0..self.available_count {
            if self.in_selected[id] {
                continue;
            }
            let hay = Utf32Str::new(self.entries[id].symbol.as_str(), &mut self.utf32_buf);
            if let Some(score) = pat.score(hay, &mut self.matcher) {
                self.scored_scratch.push((score, id));
            }
        }
        self.scored_scratch
            .sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        self.right_visible.reserve(self.scored_scratch.len());
        self.right_scores.reserve(self.scored_scratch.len());
        for &(score, id) in &self.scored_scratch {
            self.right_visible.push(id);
            self.right_scores.push(score);
        }
    }
}

fn normalize_available(symbols: &mut Vec<SmolStr>) {
    symbols.retain_mut(|sym| {
        let trimmed = sym.trim();
        if trimmed.is_empty() {
            return false;
        }
        if trimmed.len() != sym.len() {
            *sym = SmolStr::new(trimmed);
        }
        true
    });
    symbols.sort_unstable();
    symbols.dedup();
}

struct PickerRowItem<'a> {
    symbol: &'a str,
    offline: bool,
    highlighted: bool,
}

struct PickerRowContext<'a> {
    theme: &'a Theme,
    offline_label: &'a str,
}

struct PickerRowSlot<const IS_SELECTED: bool> {
    row_node: NodeId,
    inner_row: NodeId,
    label: RetainedTextHandle,
    offline_badge: Option<(BadgeHandle, LayoutStyle)>,
    trailing_icon: NodeId,
    last_symbol: SmolStr,
    last_highlighted: bool,
    last_offline: bool,
    last_offline_label: SmolStr,
}

impl<const IS_SELECTED: bool> RowSlot for PickerRowSlot<IS_SELECTED> {
    type Item<'a> = Option<PickerRowItem<'a>>;
    type Context<'a> = PickerRowContext<'a>;

    fn mount_slot(ctx: &mut UiContext<'_>, host: RowSlotHost) -> Self {
        let p = ctx.theme.palette;
        let sp = ctx.theme.spacing;
        let row_h = ctx.theme.chrome.row_height.0;

        ctx.set_a11y(
            host.row_node,
            accesskit::Role::ListBoxOption,
            SmolStr::new_static(""),
            None,
        );
        ctx.set_cursor(host.row_node, Cursor::Pointer);

        let inner_row = ctx.mount_box(
            host.row_node,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(row_h))
                .padding(LogicalEdges::xy(sp.sm, px(0.0)))
                .align_center()
                .gap(px(6.0), px(0.0)),
            VisualStyle::default()
                .with_background(Color::TRANSPARENT)
                .with_radius(ctx.theme.radius.base),
        );
        ctx.window.set_pointer_transparent(inner_row, true);
        ctx.set_a11y_hidden(inner_row, true);

        let label = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::ControlLabel,
            p.text_primary,
        )
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Ellipsis)
        .max_lines(Some(1))
        .pointer_transparent(true)
        .layout(
            LayoutStyle::default()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_width(px(0.0)),
        )
        .mount(ctx, inner_row, " ");

        let offline_badge = None;

        let icon_name = if IS_SELECTED {
            IconName::Close
        } else {
            IconName::Plus
        };
        let trailing_icon = Icon::new(icon_name)
            .icon_size(IconSize::Xs)
            .color(p.text_muted)
            .mount(ctx, inner_row);
        ctx.window.set_pointer_transparent(trailing_icon, true);
        ctx.set_a11y_hidden(trailing_icon, true);

        Self {
            row_node: host.row_node,
            inner_row,
            label,
            offline_badge,
            trailing_icon,
            last_symbol: SmolStr::new_static(""),
            last_highlighted: false,
            last_offline: false,
            last_offline_label: SmolStr::new_static(""),
        }
    }

    fn bind_slot(
        &mut self,
        ctx: &mut UiContext<'_>,
        meta: &RowBindMeta,
        item: Self::Item<'_>,
        user: &mut Self::Context<'_>,
    ) {
        let Some(item) = item else {
            return;
        };

        if !meta.slot_reused || self.last_symbol.as_str() != item.symbol {
            self.last_symbol = SmolStr::new(item.symbol);
            ctx.window
                .set_a11y_label(self.row_node, self.last_symbol.clone());
            let _ = self.label.set_text(ctx.window, item.symbol);
        }

        if IS_SELECTED {
            if item.offline {
                if self.offline_badge.is_none() {
                    let badge = Badge::new(user.offline_label)
                        .tone(BadgeTone::Warning)
                        .mount(ctx, self.inner_row);
                    let badge_lay = ctx
                        .window
                        .layout_style(badge.root())
                        .expect("offline badge layout");
                    ctx.window.set_pointer_transparent(badge.root(), true);
                    ctx.set_a11y_hidden(badge.root(), true);
                    self.last_offline_label = SmolStr::new(user.offline_label);
                    self.last_offline = true;
                    self.offline_badge = Some((badge, badge_lay));
                } else if let Some((badge, badge_lay)) = &mut self.offline_badge {
                    if self.last_offline_label.as_str() != user.offline_label {
                        self.last_offline_label = SmolStr::new(user.offline_label);
                        badge.set_content(
                            ctx.window,
                            self.last_offline_label.clone(),
                            BadgeTone::Warning,
                            user.theme,
                        );
                    }
                    if !self.last_offline {
                        self.last_offline = true;
                        let _ = ctx.window.set_layout_style(badge.root(), badge_lay.clone());
                    }
                }
            } else if self.last_offline
                && let Some((badge, _)) = &self.offline_badge
            {
                self.last_offline = false;
                let _ = ctx
                    .window
                    .set_layout_style(badge.root(), LayoutStyle::default().display_none());
            }
        }

        if self.last_highlighted != item.highlighted {
            self.last_highlighted = item.highlighted;
            let bg = if item.highlighted {
                user.theme.palette.accent_soft
            } else {
                Color::TRANSPARENT
            };
            let _ = ctx.window.set_visual_style(
                self.inner_row,
                VisualStyle::default()
                    .with_background(bg)
                    .with_radius(user.theme.radius.base),
            );
        }
    }

    fn deactivate_slot(&mut self, window: &mut Window) {
        if self.last_highlighted {
            self.last_highlighted = false;
            let _ = window.set_visual_style(
                self.inner_row,
                VisualStyle::default().with_background(Color::TRANSPARENT),
            );
        }
        if let Some((badge, _)) = &self.offline_badge
            && self.last_offline
        {
            self.last_offline = false;
            let _ = window.set_layout_style(badge.root(), LayoutStyle::default().display_none());
        }
        self.last_symbol = SmolStr::new_static("");
    }

    fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        let p = theme.palette;
        self.label.sync_theme(window, theme, p.text_primary);
        let icon_name = if IS_SELECTED {
            IconName::Close
        } else {
            IconName::Plus
        };
        Icon::new(icon_name)
            .icon_size(IconSize::Xs)
            .color(p.text_muted)
            .update_node(window, self.trailing_icon, p.text_muted);
        if let Some((badge, _)) = &mut self.offline_badge {
            badge.set_content(
                window,
                self.last_offline_label.clone(),
                BadgeTone::Warning,
                theme,
            );
        }
        let bg = if self.last_highlighted {
            p.accent_soft
        } else {
            Color::TRANSPARENT
        };
        let _ = window.set_visual_style(
            self.inner_row,
            VisualStyle::default()
                .with_background(bg)
                .with_radius(theme.radius.base),
        );
    }
}

struct VirtualSymbolPane<const IS_SELECTED: bool> {
    header_title: NodeId,
    header_action_btn: ButtonHandle,
    header_action_layout: LayoutStyle,
    header_action_visible: bool,
    last_header_count: usize,
    search: SearchInputHandle,
    list: VirtualListHandle<usize, PickerRowSlot<IS_SELECTED>>,
    empty_wrap: NodeId,
    empty_visible: bool,
    max_slots: usize,
}

struct PickerModalInner {
    model: SymbolPickerModel,
    left: VirtualSymbolPane<true>,
    right: VirtualSymbolPane<false>,
    left_query_dirty: bool,
    right_query_dirty: bool,
    left_scroll_dirty: bool,
    right_scroll_dirty: bool,
    panes_dirty: bool,
    theme: Arc<Theme>,
    tr: Translate,
    offline_label: SmolStr,
    closed: bool,
    actions: Vec<SymbolPickerAction>,
}

pub struct SymbolPickerModal {
    modal: ModalHandle,
    inner: Rc<RefCell<PickerModalInner>>,
    left_search_node: NodeId,
    right_search_node: NodeId,
    left_items_col: NodeId,
    right_items_col: NodeId,
    left_viewport: NodeId,
    right_viewport: NodeId,
    clear_btn_node: NodeId,
    add_matches_btn_node: NodeId,
    cancel_btn_node: NodeId,
    confirm_btn_node: NodeId,
}

impl SymbolPickerModal {
    pub fn mount(
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        available_sorted: Vec<SmolStr>,
        initial_selected: &[SmolStr],
    ) -> Self {
        let model = SymbolPickerModel::new(available_sorted, initial_selected);
        let vp_size = ctx.window.viewport();
        let modal_h = if vp_size.height.0.is_finite() && vp_size.height.0 > 0.0 {
            clamp_f32(
                vp_size.height.0 - MODAL_VIEWPORT_MARGIN_PX,
                MODAL_MIN_HEIGHT_PX,
                MODAL_MAX_HEIGHT_PX,
            )
        } else {
            MODAL_MAX_HEIGHT_PX
        };
        let sp = ctx.theme.spacing;
        let ch = ctx.theme.chrome;
        let body_h = (modal_h - ch.modal_header.0 - ch.modal_footer.0 - 2.0).max(160.0);
        let list_h = (body_h
            - sp.md.0 * 2.0
            - ControlSize::Xs.height().0
            - sp.sm.0
            - ControlSize::Sm.height().0
            - sp.sm.0)
            .max(120.0);

        let inner_cell: Rc<Cell<Option<Rc<RefCell<PickerModalInner>>>>> = Rc::new(Cell::new(None));
        let dismiss_cell = Rc::clone(&inner_cell);
        let modal = ModalShell::new(lang.text("widget.liquidations.symbol_picker_title"))
            .preset(ModalPreset::SplitPicker)
            .width(px(MODAL_WIDTH_PX))
            .max_height(px(modal_h))
            .dismissible(true)
            .show_close_button(true)
            .show_footer(true)
            .mount(
                ctx,
                Some(Box::new(move |_, _| {
                    if let Some(rc) = dismiss_cell.take() {
                        let mut guard = rc.borrow_mut();
                        if !guard.closed {
                            guard.closed = true;
                            guard.actions.push(SymbolPickerAction::Dismissed);
                        }
                    }
                })),
            );

        let _ = ctx.window.set_layout_style(
            modal.panel(),
            LayoutStyle::default()
                .column()
                .size(px(MODAL_WIDTH_PX), px(modal_h))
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

        let body = modal.body();
        let footer = modal.footer().expect("symbol picker footer");

        let shared_slot: Rc<RefCell<Option<Rc<RefCell<PickerModalInner>>>>> =
            Rc::new(RefCell::new(None));

        let left_pane = mount_pane::<true>(
            ctx,
            body,
            lang,
            model.total_selected_count(),
            list_h,
            false,
            Rc::clone(&shared_slot),
        );
        Separator::vertical().mount(ctx, body);
        let right_pane = mount_pane::<false>(
            ctx,
            body,
            lang,
            model.total_available_count(),
            list_h,
            true,
            Rc::clone(&shared_slot),
        );

        let cancel_flag = Rc::new(Cell::new(false));
        let cf = Rc::clone(&cancel_flag);
        let cancel_btn = Button::new(lang.text("widget.liquidations.symbol_picker_cancel"))
            .tone(ButtonTone::Default)
            .size(ControlSize::Sm)
            .mount_with(ctx, footer, move || {
                cf.set(true);
            });

        let confirm_flag = Rc::new(Cell::new(false));
        let kf = Rc::clone(&confirm_flag);
        let confirm_btn = Button::new(lang.text("widget.liquidations.symbol_picker_confirm"))
            .tone(ButtonTone::Primary)
            .size(ControlSize::Sm)
            .mount_with(ctx, footer, move || {
                kf.set(true);
            });

        let left_search_node = left_pane.search.text_node();
        let right_search_node = right_pane.search.text_node();
        let left_search_clear = left_pane.search.clear_button();
        let right_search_clear = right_pane.search.clear_button();
        let left_items_col = left_pane.list.rows_layer();
        let right_items_col = right_pane.list.rows_layer();
        let left_viewport = left_pane.list.root();
        let right_viewport = right_pane.list.root();
        let clear_btn_node = left_pane.header_action_btn.root();
        let add_matches_btn_node = right_pane.header_action_btn.root();
        let cancel_btn_node = cancel_btn.root();
        let confirm_btn_node = confirm_btn.root();

        let inner = Rc::new(RefCell::new(PickerModalInner {
            model,
            left: left_pane,
            right: right_pane,
            left_query_dirty: false,
            right_query_dirty: false,
            left_scroll_dirty: false,
            right_scroll_dirty: false,
            panes_dirty: false,
            theme: Arc::clone(&ctx.theme),
            tr: lang.translate().clone(),
            offline_label: lang.text("widget.liquidations.symbol_offline"),
            closed: false,
            actions: Vec::with_capacity(4),
        }));
        inner_cell.set(Some(Rc::clone(&inner)));
        *shared_slot.borrow_mut() = Some(Rc::clone(&inner));

        wire_pane_interactions(
            ctx,
            &inner,
            SymbolPickerSide::Selected,
            left_viewport,
            left_search_node,
            left_search_clear,
        );
        wire_pane_interactions(
            ctx,
            &inner,
            SymbolPickerSide::Available,
            right_viewport,
            right_search_node,
            right_search_clear,
        );

        let inner_panel = Rc::clone(&inner);
        ctx.window
            .on_event(modal.panel(), EventPhase::Bubble, move |_, win| {
                sync_pending_inner(&inner_panel, win);
                Propagation::Continue
            });

        let pid = modal.id();
        let inner_cancel = Rc::clone(&inner);
        ctx.window
            .on_event(cancel_btn_node, EventPhase::Target, move |_, win| {
                if cancel_flag.replace(false) {
                    {
                        let mut guard = inner_cancel.borrow_mut();
                        if !guard.closed {
                            guard.closed = true;
                            guard.actions.push(SymbolPickerAction::Cancel);
                        }
                    }
                    win.dismiss_overlay(pid);
                }
                Propagation::Continue
            });

        let inner_confirm = Rc::clone(&inner);
        ctx.window
            .on_event(confirm_btn_node, EventPhase::Target, move |_, win| {
                if confirm_flag.replace(false) {
                    {
                        let mut guard = inner_confirm.borrow_mut();
                        if !guard.closed {
                            guard.closed = true;
                            guard.actions.push(SymbolPickerAction::Confirm);
                        }
                    }
                    win.dismiss_overlay(pid);
                }
                Propagation::Continue
            });

        sync_both_panes(&inner, ctx.window);

        Self {
            modal,
            inner,
            left_search_node,
            right_search_node,
            left_items_col,
            right_items_col,
            left_viewport,
            right_viewport,
            clear_btn_node,
            add_matches_btn_node,
            cancel_btn_node,
            confirm_btn_node,
        }
    }

    pub const fn modal_root(&self) -> NodeId {
        self.modal.panel()
    }

    pub const fn left_search_node(&self) -> NodeId {
        self.left_search_node
    }

    pub const fn right_search_node(&self) -> NodeId {
        self.right_search_node
    }

    pub const fn left_items_col(&self) -> NodeId {
        self.left_items_col
    }

    pub const fn right_items_col(&self) -> NodeId {
        self.right_items_col
    }

    pub const fn left_viewport(&self) -> NodeId {
        self.left_viewport
    }

    pub const fn right_viewport(&self) -> NodeId {
        self.right_viewport
    }

    pub const fn clear_btn_node(&self) -> NodeId {
        self.clear_btn_node
    }

    pub const fn add_matches_btn_node(&self) -> NodeId {
        self.add_matches_btn_node
    }

    pub const fn cancel_btn_node(&self) -> NodeId {
        self.cancel_btn_node
    }

    pub const fn confirm_btn_node(&self) -> NodeId {
        self.confirm_btn_node
    }

    pub fn left_highlighted(&self) -> Option<usize> {
        self.inner
            .borrow()
            .model
            .highlighted(SymbolPickerSide::Selected)
    }

    pub fn right_highlighted(&self) -> Option<usize> {
        self.inner
            .borrow()
            .model
            .highlighted(SymbolPickerSide::Available)
    }

    pub fn left_count(&self) -> usize {
        self.inner
            .borrow()
            .model
            .visible_ids(SymbolPickerSide::Selected)
            .len()
    }

    pub fn right_count(&self) -> usize {
        self.inner
            .borrow()
            .model
            .visible_ids(SymbolPickerSide::Available)
            .len()
    }

    pub fn total_selected_count(&self) -> usize {
        self.inner.borrow().model.total_selected_count()
    }

    pub fn total_available_count(&self) -> usize {
        self.inner.borrow().model.total_available_count()
    }

    pub fn draft_selected(&self) -> Vec<SmolStr> {
        self.inner.borrow().model.draft_selected()
    }

    pub fn sync_pending(&mut self, window: &mut Window) {
        sync_pending_inner(&self.inner, window);
    }

    pub fn take_actions(&mut self) -> Vec<SymbolPickerAction> {
        std::mem::take(&mut self.inner.borrow_mut().actions)
    }

    pub fn reconcile_available(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        next_available_sorted: Vec<SmolStr>,
    ) -> bool {
        sync_pending_inner(&self.inner, window);
        let changed = {
            let mut guard = self.inner.borrow_mut();
            guard.theme = Arc::new(theme.clone());
            guard.tr = lang.translate().clone();
            guard.offline_label = lang.text("widget.liquidations.symbol_offline");
            guard.model.reconcile_available(next_available_sorted)
        };
        if changed {
            sync_both_panes(&self.inner, window);
        }
        changed
    }

    pub fn dismiss(&mut self, window: &mut Window) -> bool {
        self.modal.dismiss(window)
    }

    pub fn close_immediately(&mut self, window: &mut Window) {
        self.inner.borrow_mut().closed = true;
        let _ = window.close_overlay_immediately(self.modal.id());
    }
}

fn mount_pane<const IS_SELECTED: bool>(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    lang: &LanguageState,
    initial_count: usize,
    list_h: f32,
    focus_search: bool,
    shared_slot: Rc<RefCell<Option<Rc<RefCell<PickerModalInner>>>>>,
) -> VirtualSymbolPane<IS_SELECTED> {
    let p = ctx.theme.palette;
    let sp = ctx.theme.spacing;
    let pane = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .column()
            .flex_grow(1.0)
            .flex_basis(px(0.0))
            .height_percent(1.0)
            .min_size(px(0.0), px(0.0))
            .padding(LogicalEdges::all(sp.md))
            .gap(px(0.0), sp.sm)
            .overflow_hidden(),
        VisualStyle::default(),
    );

    let header_row = ctx.mount_box(
        pane,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .height(ControlSize::Xs.height())
            .align_center()
            .justify_between()
            .gap(sp.xs, px(0.0))
            .flex_shrink(0.0),
        VisualStyle::default(),
    );
    let title_text = if IS_SELECTED {
        t!(
            lang.translate(),
            "widget.liquidations.symbol_picker_selected",
            count = initial_count
        )
    } else {
        t!(
            lang.translate(),
            "widget.liquidations.symbol_picker_available",
            count = initial_count
        )
    };
    let mut title_style = ctx
        .theme
        .text_style(TextRole::SectionTitle, p.text_primary)
        .tabular();
    (
        title_style.wrap,
        title_style.overflow,
        title_style.max_lines,
    ) = (TextWrap::NoWrap, TextOverflow::Ellipsis, Some(1));
    let header_title = ctx.mount_text_styled(
        header_row,
        title_text.clone(),
        title_style,
        LayoutStyle::default()
            .flex_grow(1.0)
            .flex_shrink(1.0)
            .min_width(px(0.0))
            .overflow_hidden(),
    );

    let action_label = if IS_SELECTED {
        lang.text("widget.liquidations.symbol_picker_clear")
    } else {
        lang.text("widget.liquidations.symbol_picker_add_matches")
    };
    let hdr_slot = Rc::clone(&shared_slot);
    let header_action_btn = Button::new(action_label)
        .tone(ButtonTone::Ghost)
        .size(ControlSize::Xs)
        .mount_with(ctx, header_row, move || {
            let maybe = hdr_slot.borrow().clone();
            if let Some(rc) = maybe {
                let mut guard = rc.borrow_mut();
                let changed = if IS_SELECTED {
                    guard.model.clear_selected()
                } else {
                    guard.model.add_all_right_matches()
                };
                if changed {
                    guard.panes_dirty = true;
                }
            }
        });
    let header_action_layout = ctx
        .window
        .layout_style(header_action_btn.root())
        .expect("header action button layout");
    let header_action_visible = IS_SELECTED && initial_count > 0;
    if !header_action_visible {
        ctx.set_layout_style(
            header_action_btn.root(),
            LayoutStyle::default().display_none(),
        );
    }

    let placeholder = if IS_SELECTED {
        lang.text("widget.liquidations.symbol_picker_search_selected")
    } else {
        lang.text("widget.liquidations.symbol_picker_search_available")
    };
    let search = SearchInput::new("")
        .placeholder(placeholder.clone())
        .size(ControlSize::Sm)
        .focused(focus_search)
        .a11y_label(placeholder)
        .mount(ctx, pane);

    let list_host = ctx.mount_box(
        pane,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .flex_grow(1.0)
            .min_size(px(0.0), px(0.0))
            .relative()
            .overflow_hidden(),
        VisualStyle::default(),
    );

    let row_h = ctx.theme.chrome.row_height.0;
    let stride = row_h + ROW_GAP_PX;
    let max_slots =
        ((list_h / stride).ceil().max(1.0) as usize + 1 + 2 * POOL_OVERSCAN).min(MAX_POOL_SLOTS);

    let click_slot = Rc::clone(&shared_slot);
    let scroll_slot = shared_slot;
    let mut list = VirtualList::<usize, PickerRowSlot<IS_SELECTED>>::mount(
        ctx,
        list_host,
        VirtualListConfig::new(title_text)
            .direction(StackDirection::TopDown)
            .extent(RowExtent::Uniform(stride))
            .overscan(POOL_OVERSCAN)
            .hover_overlay(HoverOverlay::SingleRow)
            .on_click(move |_key, vis_idx, kind| {
                if !matches!(kind, RowClickKind::Primary | RowClickKind::DoubleClick) {
                    return;
                }
                let maybe = click_slot.borrow().clone();
                if let Some(rc) = maybe {
                    let mut guard = rc.borrow_mut();
                    let changed = if IS_SELECTED {
                        guard.model.remove_left_visible(vis_idx)
                    } else {
                        guard.model.add_right_visible(vis_idx)
                    };
                    if changed {
                        guard.panes_dirty = true;
                    }
                }
            })
            .on_scroll(move |_| {
                let maybe = scroll_slot.borrow().clone();
                if let Some(rc) = maybe {
                    let mut guard = rc.borrow_mut();
                    if IS_SELECTED {
                        guard.left_scroll_dirty = true;
                    } else {
                        guard.right_scroll_dirty = true;
                    }
                }
            }),
    );

    let empty_wrap = ctx.mount_box(
        list_host,
        LayoutStyle::default()
            .absolute()
            .inset_all(px(0.0))
            .column()
            .align_center()
            .justify_center()
            .overflow_hidden(),
        VisualStyle::default(),
    );
    ctx.set_local_layer(empty_wrap, LocalLayer::Overlay);
    ctx.window.set_pointer_transparent(empty_wrap, true);
    ctx.set_a11y_hidden(empty_wrap, true);
    ctx.window
        .set_motion_scalar(empty_wrap, PropertyKind::Opacity, 0.0);

    let empty_title = if IS_SELECTED {
        lang.text("widget.liquidations.symbol_picker_empty_selected")
    } else {
        lang.text("widget.liquidations.symbol_picker_empty_available")
    };
    let empty_icon = if IS_SELECTED {
        IconName::Info
    } else {
        IconName::Search
    };
    let empty_node = EmptyState::new(empty_title)
        .icon(Some(empty_icon))
        .mount(ctx, empty_wrap);
    ctx.window.set_pointer_transparent(empty_node, true);

    list.prewarm_slots(ctx, max_slots, stride);

    VirtualSymbolPane {
        header_title,
        header_action_btn,
        header_action_layout,
        header_action_visible,
        last_header_count: initial_count,
        search,
        list,
        empty_wrap,
        empty_visible: false,
        max_slots,
    }
}

fn wire_pane_interactions(
    ctx: &mut UiContext<'_>,
    inner: &Rc<RefCell<PickerModalInner>>,
    side: SymbolPickerSide,
    vp: NodeId,
    search_text_node: NodeId,
    search_clear_btn: NodeId,
) {
    let inner_lay = Rc::clone(inner);
    let last_vp_h = Cell::new(-1.0_f32);
    ctx.window.on_layout_change(vp, move |geom, win| {
        let next_h = geom.local_rect.size.height.0;
        if (last_vp_h.get() - next_h).abs() > 0.5 {
            last_vp_h.set(next_h);
            sync_pane(&inner_lay, win, side);
        }
    });

    let inner_ed = Rc::clone(inner);
    ctx.window.on_editor_change(search_text_node, move |next| {
        let mut guard = inner_ed.borrow_mut();
        if guard.model.set_query(side, next) {
            match side {
                SymbolPickerSide::Selected => guard.left_query_dirty = true,
                SymbolPickerSide::Available => guard.right_query_dirty = true,
            }
        }
    });

    let inner_clear = Rc::clone(inner);
    ctx.window
        .on_event(search_clear_btn, EventPhase::Target, move |_, win| {
            sync_pending_inner(&inner_clear, win);
            Propagation::Continue
        });

    let inner_key = Rc::clone(inner);
    ctx.window
        .on_event(search_text_node, EventPhase::Target, move |ev, win| {
            sync_pending_inner(&inner_key, win);
            let RoutedEvent::KeyDown { key, repeat, .. } = ev.event else {
                return Propagation::Continue;
            };
            match key {
                KeyCode::ArrowDown => {
                    {
                        let mut guard = inner_key.borrow_mut();
                        if let Some(hi) = guard.model.move_highlight(side, 1) {
                            match side {
                                SymbolPickerSide::Selected => {
                                    let _ = guard.left.list.scroll_to_index(win, hi);
                                }
                                SymbolPickerSide::Available => {
                                    let _ = guard.right.list.scroll_to_index(win, hi);
                                }
                            }
                        }
                    }
                    sync_pane(&inner_key, win, side);
                    Propagation::Stop
                }
                KeyCode::ArrowUp => {
                    {
                        let mut guard = inner_key.borrow_mut();
                        if let Some(hi) = guard.model.move_highlight(side, -1) {
                            match side {
                                SymbolPickerSide::Selected => {
                                    let _ = guard.left.list.scroll_to_index(win, hi);
                                }
                                SymbolPickerSide::Available => {
                                    let _ = guard.right.list.scroll_to_index(win, hi);
                                }
                            }
                        }
                    }
                    sync_pane(&inner_key, win, side);
                    Propagation::Stop
                }
                KeyCode::Enter if !repeat => {
                    let activated = inner_key.borrow_mut().model.activate_highlighted(side);
                    if activated {
                        sync_both_panes(&inner_key, win);
                    }
                    Propagation::Stop
                }
                _ => Propagation::Continue,
            }
        });
}

fn sync_pending_inner(inner: &Rc<RefCell<PickerModalInner>>, window: &mut Window) {
    let (panes_dirty, left_q, right_q, left_s, right_s) = {
        let mut guard = inner.borrow_mut();
        let pd = guard.panes_dirty;
        let lq = guard.left_query_dirty;
        let rq = guard.right_query_dirty;
        let ls = guard.left_scroll_dirty;
        let rs = guard.right_scroll_dirty;
        guard.panes_dirty = false;
        guard.left_query_dirty = false;
        guard.right_query_dirty = false;
        guard.left_scroll_dirty = false;
        guard.right_scroll_dirty = false;
        if lq {
            let _ = guard.left.list.set_scroll_y(window, 0.0);
        }
        if rq {
            let _ = guard.right.list.set_scroll_y(window, 0.0);
        }
        (pd, lq, rq, ls, rs)
    };
    if panes_dirty {
        sync_both_panes(inner, window);
    } else {
        if left_q || left_s {
            sync_pane(inner, window, SymbolPickerSide::Selected);
        }
        if right_q || right_s {
            sync_pane(inner, window, SymbolPickerSide::Available);
        }
    }
}

fn sync_both_panes(inner: &Rc<RefCell<PickerModalInner>>, window: &mut Window) {
    sync_pane(inner, window, SymbolPickerSide::Selected);
    sync_pane(inner, window, SymbolPickerSide::Available);
}

fn sync_pane(inner: &Rc<RefCell<PickerModalInner>>, window: &mut Window, side: SymbolPickerSide) {
    let mut guard = inner.borrow_mut();
    let theme = Arc::clone(&guard.theme);
    let tr = guard.tr.clone();
    let offline_label = guard.offline_label.clone();
    let total_count = match side {
        SymbolPickerSide::Selected => guard.model.total_selected_count(),
        SymbolPickerSide::Available => guard.model.total_available_count(),
    };
    let action_should_show = match side {
        SymbolPickerSide::Selected => total_count > 0,
        SymbolPickerSide::Available => guard.model.can_add_right_matches(),
    };
    let highlighted = guard.model.highlighted(side);
    let split = &mut *guard;
    let spec = PaneSyncSpec {
        model: &split.model,
        theme: &theme,
        tr: &tr,
        offline_label: offline_label.as_str(),
        total_count,
        action_should_show,
        highlighted,
    };
    match side {
        SymbolPickerSide::Selected => sync_typed_pane(&mut split.left, window, spec),
        SymbolPickerSide::Available => sync_typed_pane(&mut split.right, window, spec),
    }
}

struct PaneSyncSpec<'a> {
    model: &'a SymbolPickerModel,
    theme: &'a Arc<Theme>,
    tr: &'a Translate,
    offline_label: &'a str,
    total_count: usize,
    action_should_show: bool,
    highlighted: Option<usize>,
}

fn sync_typed_pane<const IS_SELECTED: bool>(
    pane: &mut VirtualSymbolPane<IS_SELECTED>,
    window: &mut Window,
    spec: PaneSyncSpec<'_>,
) {
    let PaneSyncSpec {
        model,
        theme,
        tr,
        offline_label,
        total_count,
        action_should_show,
        highlighted,
    } = spec;
    let side = if IS_SELECTED {
        SymbolPickerSide::Selected
    } else {
        SymbolPickerSide::Available
    };

    if pane.last_header_count != total_count {
        pane.last_header_count = total_count;
        let next_title = if IS_SELECTED {
            t!(
                tr,
                "widget.liquidations.symbol_picker_selected",
                count = total_count
            )
        } else {
            t!(
                tr,
                "widget.liquidations.symbol_picker_available",
                count = total_count
            )
        };
        let _ = window.set_text_paint_only(pane.header_title, next_title);
    }

    if pane.header_action_visible != action_should_show {
        pane.header_action_visible = action_should_show;
        let lay = if action_should_show {
            pane.header_action_layout.clone()
        } else {
            LayoutStyle::default().display_none()
        };
        let _ = window.set_layout_style(pane.header_action_btn.root(), lay);
    }

    let visible = model.visible_ids(side);
    let total_items = visible.len();

    let show_empty = total_items == 0;
    if pane.empty_visible != show_empty {
        pane.empty_visible = show_empty;
        window.set_motion_scalar(
            pane.empty_wrap,
            PropertyKind::Opacity,
            if show_empty { 1.0 } else { 0.0 },
        );
        window.set_a11y_hidden(pane.empty_wrap, !show_empty);
    }

    if show_empty {
        pane.list.clear_content(window);
        return;
    }

    let measured_h = window.node_screen_rect(pane.list.root()).size.height.0;
    let eff_len = if measured_h.is_finite() && measured_h > 0.5 {
        total_items
    } else {
        total_items.min(pane.max_slots)
    };
    let mut ui = UiContext::new(window, Arc::clone(theme));
    let mut row_ctx = PickerRowContext {
        theme,
        offline_label,
    };
    pane.list.sync_uniform(
        &mut ui,
        &visible[..eff_len],
        |vis_idx| {
            let entry_id = visible[vis_idx];
            let entry = model.entry(entry_id)?;
            Some(PickerRowItem {
                symbol: entry.symbol.as_str(),
                offline: !entry.available,
                highlighted: highlighted == Some(vis_idx),
            })
        },
        &mut row_ctx,
    );
}

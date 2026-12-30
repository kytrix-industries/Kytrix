use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use data_core::{time::UnixMillis, translation::LocalTranslationStatus};
use i18n::{locale::Locale, t, translate::Translate};
use kytrix_model::domains::NewsKind;
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{
    app::{LocalLayer, Window},
    color::Color,
    context::UiContext,
    controls::{
        button::{Button, ButtonTone},
        floating_notice::{FloatingNotice, FloatingNoticeAnchor, FloatingNoticeHandle},
        icon::IconName,
        menu::{ContextMenu, MenuEntry, MenuHandle, MenuItem},
        row_flash::{RowFlashHandle, RowFlashSpec},
        surface::EmptyState,
        virtual_list::{
            HoverOverlay, RowBindMeta, RowClickKind, RowExtent, RowSlot, RowSlotHost,
            StackDirection, StickyGroupSpan, VirtualList, VirtualListConfig, VirtualListHandle,
        },
    },
    event::{KeyCode, PointerButton},
    interaction::{EventPhase, PopupId, Propagation, RoutedEvent},
    math::{LogicalEdges, LogicalPoint, LogicalPx, clamp_f32, px},
    style::{
        Cursor, InheritValue, InheritedPatch, LayoutStyle, NodeStateStyle, StateStyleTarget,
        VisualStyle,
    },
    text::shaper::{TextAlign, TextContent, TextOverflow, TextShaper, TextStyle, TextWrap},
    theme::{ControlSize, TextRole, Theme},
    tree::{FocusPolicy, NodeId},
};

use crate::{
    clock::{
        LocalDate, format_day_header, format_full_timestamp, format_smart_time_cached, local_today,
    },
    config::{NewsConfig, NewsViewMode},
    engine::{
        DisplayRow, ExactHeightKey, IndexedNewsItem, NewsEngine, RowSlotKey, is_item_row_key,
        locale_hash, quantize_width_px,
    },
    flash::{NewsFlashTracker, NewsSlotFlashAction},
    inspector::{
        DOCK_DIVIDER_PX, InspectorAction, InspectorPresentation, InspectorRenderData,
        NewsInspectorBodyDom, NewsModalInspectorDom, compute_dock_width,
    },
    text::{
        BADGE_HEIGHT_PX, DAY_HEADER_HEIGHT_PX, HEADLINE_GAP_PX, HEADLINES_ITEM_HEIGHT_PX,
        META_ROW_HEIGHT_PX, MIN_TEXT_AVAIL_WIDTH_PX, OVERSCAN_ROWS, ROW_DIVIDER_PX, ROW_PAD_X_PX,
        ROW_PAD_Y_PX, ROW_V_GAP_PX, RowShapeKey, build_search_highlight_spans, feed_row_metrics,
    },
    toolbar::{NewsToolbarDom, ToolbarPopoverKind},
    translation::{NewsTranslationController, TranslatedNews, TranslationEntryRef},
};

const MAX_SLOT_POOL: usize = 40;
const LIST_OVERSCAN_ROWS: usize = OVERSCAN_ROWS;
const HEADLINES_V_GAP_PX: f32 = 5.0;
const DEFAULT_BADGE_WIDTH_PX: f32 = 48.0;
const DEFAULT_TR_PILL_WIDTH_PX: f32 = 28.0;

thread_local! {
    static MOUNT_SLOT_WIDTHS: Cell<(f32, f32)> = const { Cell::new((DEFAULT_BADGE_WIDTH_PX, DEFAULT_TR_PILL_WIDTH_PX)) };
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NewsRenderCounters {
    pub toolbar_rebuilds: u64,
    pub slot_pool_rebuilds: u64,
    pub slot_layout_mutations: u64,
    pub slot_content_updates: u64,
    pub sticky_header_rebuilds: u64,
    pub inspector_rebuilds: u64,
    pub popover_rebuilds: u64,
    pub motion_only_frames: u64,
    pub shaper_cache_hits: u64,
    pub shaper_cache_misses: u64,
}

thread_local! {
    static NEWS_COUNTERS: Cell<NewsRenderCounters> = const {
        Cell::new(NewsRenderCounters {
            toolbar_rebuilds: 0,
            slot_pool_rebuilds: 0,
            slot_layout_mutations: 0,
            slot_content_updates: 0,
            sticky_header_rebuilds: 0,
            inspector_rebuilds: 0,
            popover_rebuilds: 0,
            motion_only_frames: 0,
            shaper_cache_hits: 0,
            shaper_cache_misses: 0,
        })
    };
}

pub(crate) fn bump_counter(f: impl FnOnce(&mut NewsRenderCounters)) {
    NEWS_COUNTERS.with(|cell| {
        let mut c = cell.get();
        f(&mut c);
        cell.set(c);
    });
}

pub fn news_render_counters() -> NewsRenderCounters {
    NEWS_COUNTERS.with(Cell::get)
}

pub fn reset_news_render_counters() {
    NEWS_COUNTERS.with(|cell| cell.set(NewsRenderCounters::default()));
}

#[derive(Clone, Debug)]
pub enum NewsUiAction {
    SearchChanged(SmolStr),
    ToggleToolbarPopover(ToolbarPopoverKind),
    ToolbarPopoverDismissed(PopupId),
    ViewModeChanged(NewsViewMode),
    ToggleCategoryFlag(NewsKind),
    ResetCategories,
    ToggleSoundEnabled,
    ToggleToastEnabled,
    ToggleAutoTranslate,
    SelectRow(SmolStr),
    OpenRowDetail(SmolStr),
    OpenRowDetailAt(usize),
    ToggleRowTranslation(SmolStr),
    CopyRow(SmolStr),
    JumpToNew,
    ScrollTo(f32),
    KeyArrowUp,
    KeyArrowDown,
    KeyEnter,
    KeyEscape,
    FocusSearch,
    ContextMenu { wire_id: SmolStr, pos: LogicalPoint },
    ContextMenuAt { row_idx: usize, pos: LogicalPoint },
    ContextMenuClosed(PopupId),
    Inspector(InspectorAction),
    UpgradePlans,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmptyViewKind {
    None,
    EmptyFeed,
    EmptyFiltered,
    LoggedOut,
}

fn ls() -> LayoutStyle {
    LayoutStyle::default()
}

fn col_w(gap: f32) -> LayoutStyle {
    ls().column().gap(px(0.0), px(gap)).width_percent(1.0)
}

fn row_c(gap: f32) -> LayoutStyle {
    ls().row().align_center().gap(px(gap), px(0.0))
}

fn bg_vis(bg: Color, r: LogicalPx) -> VisualStyle {
    VisualStyle::default().with_background(bg).with_radius(r)
}

fn mount_box_plain(ui: &mut UiContext<'_>, parent: NodeId, layout: LayoutStyle) -> NodeId {
    ui.mount_box(parent, layout, VisualStyle::default())
}

fn mount_text_content(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    content: TextContent,
    layout: LayoutStyle,
) -> NodeId {
    let style = content.style_override.clone().unwrap_or_default();
    let node = ui.mount_text_styled(parent, content.text.clone(), style, layout);
    ui.window.set_text_content(node, content);
    node
}

fn set_pointer_transparent(window: &mut Window, node: NodeId, transparent: bool) {
    window.set_pointer_transparent(node, transparent);
}

fn is_activate(ev: &RoutedEvent) -> bool {
    matches!(
        ev,
        RoutedEvent::Click {
            button: PointerButton::Primary,
            ..
        } | RoutedEvent::KeyDown {
            key: KeyCode::Enter | KeyCode::Space,
            ..
        }
    )
}

#[derive(Clone, Debug, PartialEq)]
struct SlotBinding {
    wire_id: Option<SmolStr>,
    kind: Option<NewsKind>,
    selected: bool,
    tr_rev: u64,
    tr_btn_state: u8,
    search_needle: SmolStr,
    primary_text: SmolStr,
    body_text: SmolStr,
    time_text: SmolStr,
    day_text: SmolStr,
    badge_text: SmolStr,
    theme_rev: u64,
    binding_rev: u64,
}

struct NewsRowItem<'a> {
    row: &'a DisplayRow,
    shape: RowShapeKey,
}

struct NewsBindContext<'a> {
    engine: &'a NewsEngine,
    config: &'a NewsConfig,
    translation: &'a NewsTranslationController,
    tr: &'a Translate,
    locale: Locale,
    selected_wire_id: Option<&'a str>,
    search_needle_lower: &'a str,
    now_ms: UnixMillis,
    today: LocalDate,
    time_changed: bool,
    has_any_tr: bool,
    theme_rev: u64,
    binding_rev: u64,
    badge_width_px: f32,
    tr_pill_width_px: f32,
    emit: &'a Rc<dyn Fn(NewsUiAction)>,
}

struct NewsRowSlot {
    row_node: NodeId,
    flash: RowFlashHandle,
    day_header_wrap: NodeId,
    day_header_text: NodeId,
    item_wrap: NodeId,
    headline_row: NodeId,
    category_badge: NodeId,
    category_badge_label: NodeId,
    primary_text: NodeId,
    body_label: NodeId,
    meta_row: NodeId,
    time_label: NodeId,
    tr_toggle_btn: NodeId,
    tr_toggle_label: NodeId,
    row_divider: NodeId,
    current_shape: Option<RowShapeKey>,
    last_mode_day: Option<bool>,
    last_state_selected: Option<bool>,
    last_state_theme_rev: u64,
    last_badge_width_px: f32,
    last_tr_pill_width_px: f32,
    active_row_key: Option<u64>,
    active_day_date: Option<LocalDate>,
    binding: Option<SlotBinding>,
    bound_wire_id: Rc<RefCell<Option<SmolStr>>>,
    slot_emit: Rc<RefCell<Option<Rc<dyn Fn(NewsUiAction)>>>>,
    deactivated: bool,
}

impl NewsRowSlot {
    fn wire_id(&self) -> Option<&SmolStr> {
        if self.deactivated {
            return None;
        }
        self.binding.as_ref().and_then(|b| b.wire_id.as_ref())
    }

    fn apply_badge_width(&mut self, window: &mut Window, badge_width_px: f32) {
        if (self.last_badge_width_px - badge_width_px).abs() <= 0.1 {
            return;
        }
        self.last_badge_width_px = badge_width_px;
        let _ = window.set_layout_style(
            self.category_badge,
            row_c(0.0)
                .justify_center()
                .width(px(badge_width_px))
                .height(px(BADGE_HEIGHT_PX))
                .flex_shrink(0.0),
        );
    }

    fn apply_tr_pill_width(&mut self, window: &mut Window, tr_pill_width_px: f32) {
        if (self.last_tr_pill_width_px - tr_pill_width_px).abs() <= 0.1 {
            return;
        }
        self.last_tr_pill_width_px = tr_pill_width_px;
        let _ = window.set_layout_style(
            self.tr_toggle_btn,
            row_c(0.0)
                .justify_end()
                .width(px(tr_pill_width_px))
                .height(px(META_ROW_HEIGHT_PX))
                .padding(LogicalEdges::xy(px(4.0), px(0.0)))
                .flex_shrink(0.0),
        );
    }

    fn apply_shape(&mut self, window: &mut Window, shape: RowShapeKey, theme: &Theme) {
        let prev = self.current_shape;
        if prev == Some(shape) {
            return;
        }
        bump_counter(|c| c.slot_layout_mutations += 1);
        self.current_shape = Some(shape);
        let p = theme.palette;
        match shape {
            RowShapeKey::DayHeader => {}
            RowShapeKey::HeadlinesItem => {
                let _ = window.set_layout_style(
                    self.item_wrap,
                    col_w(HEADLINES_V_GAP_PX)
                        .width_percent(1.0)
                        .flex_grow(1.0)
                        .min_height(px(0.0))
                        .padding(LogicalEdges::xy(px(ROW_PAD_X_PX), px(ROW_PAD_Y_PX)))
                        .overflow_hidden(),
                );
                let _ = window.set_layout_style(
                    self.headline_row,
                    row_c(HEADLINE_GAP_PX)
                        .width_percent(1.0)
                        .height(px(BADGE_HEIGHT_PX)),
                );
                let _ = window.set_layout_style(
                    self.primary_text,
                    ls().flex_basis(px(0.0))
                        .flex_grow(1.0)
                        .min_width(px(0.0))
                        .height(px(BADGE_HEIGHT_PX)),
                );
                let _ = window.set_layout_style(self.body_label, ls().display_none());
                if let Some(mut tc) = window.text_content(self.primary_text).cloned() {
                    tc.style_override = Some(
                        theme
                            .text_style(TextRole::ControlLabel, p.text_primary)
                            .with_wrap(TextWrap::NoWrap)
                            .with_max_lines(Some(1))
                            .with_overflow(TextOverflow::Ellipsis),
                    );
                    tc.version = tc.version.wrapping_add(1);
                    window.set_text_content_paint_only(self.primary_text, tc);
                }
            }
            RowShapeKey::FeedItem {
                has_title,
                primary_h_px,
                body_h_px,
            } => {
                let (prev_is_feed, prev_primary_h, prev_has_title, prev_body) = match prev {
                    Some(RowShapeKey::FeedItem {
                        has_title: ht,
                        primary_h_px: ph,
                        body_h_px: bh,
                    }) => (true, Some(ph), Some(ht), Some((ht, bh))),
                    _ => (false, None, None, None),
                };
                let primary_h = primary_h_px as f32;
                let body_h = body_h_px as f32;
                if !prev_is_feed {
                    let _ = window.set_layout_style(
                        self.item_wrap,
                        col_w(ROW_V_GAP_PX)
                            .width_percent(1.0)
                            .flex_grow(1.0)
                            .min_height(px(0.0))
                            .padding(LogicalEdges::xy(px(ROW_PAD_X_PX), px(ROW_PAD_Y_PX)))
                            .overflow_hidden(),
                    );
                }
                if prev_primary_h != Some(primary_h_px) || !prev_is_feed {
                    let _ = window.set_layout_style(
                        self.headline_row,
                        ls().row()
                            .gap(px(HEADLINE_GAP_PX), px(0.0))
                            .width_percent(1.0)
                            .height(px(primary_h)),
                    );
                    let _ = window.set_layout_style(
                        self.primary_text,
                        ls().flex_basis(px(0.0))
                            .flex_grow(1.0)
                            .min_width(px(0.0))
                            .height(px(primary_h)),
                    );
                }
                if prev_body != Some((has_title, body_h_px)) {
                    if has_title {
                        let _ = window.set_layout_style(
                            self.body_label,
                            ls().width_percent(1.0)
                                .min_width(px(0.0))
                                .height(px(body_h)),
                        );
                    } else {
                        let _ = window.set_layout_style(self.body_label, ls().display_none());
                    }
                }
                if prev_has_title != Some(has_title)
                    && let Some(mut tc) = window.text_content(self.primary_text).cloned()
                {
                    let (role, max_lines) = if has_title {
                        (TextRole::PanelTitle, Some(2))
                    } else {
                        (TextRole::Body, Some(4))
                    };
                    tc.style_override = Some(
                        theme
                            .text_style(role, p.text_primary)
                            .with_wrap(TextWrap::Word)
                            .with_max_lines(max_lines)
                            .with_overflow(TextOverflow::Ellipsis),
                    );
                    tc.version = tc.version.wrapping_add(1);
                    window.set_text_content_paint_only(self.primary_text, tc);
                }
            }
        }
    }
}

impl RowSlot for NewsRowSlot {
    type Item<'a> = NewsRowItem<'a>;
    type Context<'a> = NewsBindContext<'a>;

    fn mount_slot(ui: &mut UiContext<'_>, host: RowSlotHost) -> Self {
        bump_counter(|c| c.slot_pool_rebuilds += 1);
        let (init_badge_w, init_tr_pill_w) = MOUNT_SLOT_WIDTHS.with(Cell::get);
        let p = ui.theme.palette;
        let bound_wire_id: Rc<RefCell<Option<SmolStr>>> = Rc::new(RefCell::new(None));
        let slot_emit: Rc<RefCell<Option<Rc<dyn Fn(NewsUiAction)>>>> = Rc::new(RefCell::new(None));

        let flash = RowFlashHandle::mount_overlay(ui, host.backdrop_slot.flash_host, p.accent_soft);

        let inner = ui.mount_box(
            host.row_node,
            ls().column_reverse()
                .relative()
                .width_percent(1.0)
                .height_percent(1.0),
            VisualStyle::default(),
        );
        set_pointer_transparent(ui.window, inner, true);

        let day_header_wrap = ui.mount_box(
            inner,
            ls().absolute()
                .inset_all(px(0.0))
                .row()
                .align_center()
                .padding(LogicalEdges::xy(px(ROW_PAD_X_PX), px(0.0))),
            VisualStyle::default()
                .with_background(p.section_card)
                .with_opacity(0.0),
        );
        set_pointer_transparent(ui.window, day_header_wrap, true);

        let mut dh_tc = TextContent::plain(SmolStr::new_static(""));
        dh_tc.style_override = Some(
            ui.theme
                .text_style(TextRole::CompactLabel, p.text_primary)
                .with_wrap(TextWrap::NoWrap)
                .with_overflow(TextOverflow::Ellipsis)
                .with_max_lines(Some(1)),
        );
        let day_header_text = mount_text_content(
            ui,
            day_header_wrap,
            dh_tc,
            ls().flex_grow(1.0).min_width(px(0.0)),
        );
        set_pointer_transparent(ui.window, day_header_text, true);

        let row_divider = ui.mount_box(
            inner,
            ls().width_percent(1.0)
                .height(px(ROW_DIVIDER_PX))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(p.divider),
        );
        set_pointer_transparent(ui.window, row_divider, true);

        let item_wrap = ui.mount_box(
            inner,
            col_w(HEADLINES_V_GAP_PX)
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_height(px(0.0))
                .padding(LogicalEdges::xy(px(ROW_PAD_X_PX), px(ROW_PAD_Y_PX)))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        set_pointer_transparent(ui.window, item_wrap, true);

        let headline_row = mount_box_plain(
            ui,
            item_wrap,
            row_c(HEADLINE_GAP_PX)
                .width_percent(1.0)
                .height(px(BADGE_HEIGHT_PX)),
        );
        set_pointer_transparent(ui.window, headline_row, true);

        let category_badge = ui.mount_box(
            headline_row,
            row_c(0.0)
                .justify_center()
                .width(px(init_badge_w))
                .height(px(BADGE_HEIGHT_PX))
                .flex_shrink(0.0),
            bg_vis(p.control, ui.theme.radius.base),
        );
        set_pointer_transparent(ui.window, category_badge, true);

        let mut cat_tc = TextContent::plain(SmolStr::new_static(""));
        cat_tc.style_override = Some(
            ui.theme
                .text_style(TextRole::CompactLabel, p.text_secondary)
                .with_wrap(TextWrap::NoWrap)
                .with_overflow(TextOverflow::Ellipsis)
                .with_max_lines(Some(1)),
        );
        let category_badge_label = mount_text_content(ui, category_badge, cat_tc, ls());
        set_pointer_transparent(ui.window, category_badge_label, true);

        let mut pri_tc = TextContent::plain(SmolStr::new_static(""));
        pri_tc.style_override = Some(
            ui.theme
                .text_style(TextRole::ControlLabel, p.text_primary)
                .with_wrap(TextWrap::NoWrap)
                .with_overflow(TextOverflow::Ellipsis)
                .with_max_lines(Some(1)),
        );
        let primary_text = mount_text_content(
            ui,
            headline_row,
            pri_tc,
            ls().flex_basis(px(0.0))
                .flex_grow(1.0)
                .min_width(px(0.0))
                .height(px(BADGE_HEIGHT_PX)),
        );
        set_pointer_transparent(ui.window, primary_text, true);

        let mut body_tc = TextContent::plain(SmolStr::new_static(""));
        body_tc.style_override = Some(
            ui.theme
                .text_style(TextRole::Body, p.text_primary)
                .with_wrap(TextWrap::Word)
                .with_max_lines(Some(4))
                .with_overflow(TextOverflow::Ellipsis),
        );
        let body_label = mount_text_content(ui, item_wrap, body_tc, ls().display_none());
        set_pointer_transparent(ui.window, body_label, true);

        let meta_row = mount_box_plain(
            ui,
            item_wrap,
            row_c(HEADLINE_GAP_PX)
                .justify_between()
                .width_percent(1.0)
                .height(px(META_ROW_HEIGHT_PX)),
        );
        set_pointer_transparent(ui.window, meta_row, true);

        let mut time_tc = TextContent::plain(SmolStr::new_static(""));
        time_tc.style_override = Some(
            ui.theme
                .text_style(TextRole::NumericCompact, p.text_muted)
                .tabular()
                .with_wrap(TextWrap::NoWrap)
                .with_overflow(TextOverflow::Ellipsis)
                .with_max_lines(Some(1)),
        );
        let time_label = mount_text_content(
            ui,
            meta_row,
            time_tc,
            ls().flex_grow(1.0).flex_shrink(1.0).min_width(px(0.0)),
        );
        set_pointer_transparent(ui.window, time_label, true);

        let tr_toggle_btn = ui.mount_box(
            meta_row,
            row_c(0.0)
                .justify_end()
                .width(px(init_tr_pill_w))
                .height(px(META_ROW_HEIGHT_PX))
                .padding(LogicalEdges::xy(px(4.0), px(0.0)))
                .flex_shrink(0.0),
            VisualStyle::default().with_opacity(0.0),
        );
        set_pointer_transparent(ui.window, tr_toggle_btn, true);

        let mut tr_tc = TextContent::plain(SmolStr::new_static(""));
        tr_tc.style_override = Some(
            ui.theme
                .text_style(TextRole::Meta, p.accent)
                .with_align(TextAlign::End)
                .with_wrap(TextWrap::NoWrap)
                .with_overflow(TextOverflow::Clip)
                .with_max_lines(Some(1)),
        );
        let tr_toggle_label = mount_text_content(ui, tr_toggle_btn, tr_tc, ls().width_percent(1.0));
        set_pointer_transparent(ui.window, tr_toggle_label, true);

        let wid_tr = Rc::clone(&bound_wire_id);
        let emit_tr = Rc::clone(&slot_emit);
        ui.window
            .on_event(tr_toggle_btn, EventPhase::Target, move |ev, _| {
                if is_activate(&ev.event)
                    && let Some(wid) = wid_tr.borrow().clone()
                    && let Some(cb) = emit_tr.borrow().as_ref()
                {
                    cb(NewsUiAction::ToggleRowTranslation(wid));
                    return Propagation::Stop;
                }
                Propagation::Continue
            });

        Self {
            row_node: host.row_node,
            flash,
            day_header_wrap,
            day_header_text,
            item_wrap,
            headline_row,
            category_badge,
            category_badge_label,
            primary_text,
            body_label,
            meta_row,
            time_label,
            tr_toggle_btn,
            tr_toggle_label,
            row_divider,
            current_shape: Some(RowShapeKey::HeadlinesItem),
            last_mode_day: None,
            last_state_selected: None,
            last_state_theme_rev: 0,
            last_badge_width_px: init_badge_w,
            last_tr_pill_width_px: init_tr_pill_w,
            active_row_key: None,
            active_day_date: None,
            binding: None,
            bound_wire_id,
            slot_emit,
            deactivated: true,
        }
    }

    fn bind_slot(
        &mut self,
        ctx: &mut UiContext<'_>,
        meta: &RowBindMeta,
        item: Self::Item<'_>,
        user: &mut Self::Context<'_>,
    ) {
        if self.slot_emit.borrow().is_none() {
            *self.slot_emit.borrow_mut() = Some(Rc::clone(user.emit));
        }
        self.apply_badge_width(ctx.window, user.badge_width_px);
        self.apply_tr_pill_width(ctx.window, user.tr_pill_width_px);

        let NewsRowItem { row, shape } = item;

        let window = &mut *ctx.window;
        let theme = &*ctx.theme;
        let p = theme.palette;
        let was_deactivated = self.deactivated;
        self.deactivated = false;

        self.active_row_key = user.engine.row_keys.get(meta.row_index).copied();
        self.active_day_date = match row {
            DisplayRow::DayHeader { date, .. } => Some(*date),
            DisplayRow::Item { .. } => None,
        };
        self.apply_shape(window, shape, theme);

        match row {
            DisplayRow::DayHeader { date, count } => {
                let day_text = format_day_header(*date, user.today, *count, user.tr);
                let mode_changed = self.last_mode_day != Some(true);
                let theme_changed = self
                    .binding
                    .as_ref()
                    .is_none_or(|b| b.theme_rev != user.theme_rev);
                let rev_changed = self
                    .binding
                    .as_ref()
                    .is_none_or(|b| b.binding_rev != user.binding_rev);
                self.last_mode_day = Some(true);

                if was_deactivated || mode_changed || theme_changed || rev_changed {
                    set_pointer_transparent(window, self.row_node, true);
                    set_pointer_transparent(window, self.tr_toggle_btn, true);
                }
                if mode_changed || theme_changed || rev_changed {
                    *self.bound_wire_id.borrow_mut() = None;
                    set_cursor(window, self.row_node, Cursor::Default);
                    window.set_state_style(self.row_node, NodeStateStyle::default());
                    self.last_state_selected = None;
                    self.last_state_theme_rev = user.theme_rev;
                    let _ = window.set_visual_style(
                        self.day_header_wrap,
                        VisualStyle::default()
                            .with_background(p.section_card)
                            .with_opacity(1.0),
                    );
                    let _ = window
                        .set_visual_style(self.item_wrap, VisualStyle::default().with_opacity(0.0));
                    let _ = window.set_visual_style(
                        self.row_divider,
                        VisualStyle::default().with_opacity(0.0),
                    );
                    let _ = window.set_visual_style(
                        self.tr_toggle_btn,
                        VisualStyle::default().with_opacity(0.0),
                    );
                    window.set_text_paint_only(self.primary_text, SmolStr::new_static(""));
                    window.set_text_paint_only(self.body_label, SmolStr::new_static(""));
                    window.set_text_paint_only(self.time_label, SmolStr::new_static(""));
                    window.set_text_paint_only(self.tr_toggle_label, SmolStr::new_static(""));
                }
                let text_changed = self.binding.as_ref().is_none_or(|b| b.day_text != day_text);
                if text_changed {
                    bump_counter(|c| c.slot_content_updates += 1);
                    window.set_text_paint_only(self.day_header_text, day_text.clone());
                }
                self.binding = Some(SlotBinding {
                    wire_id: None,
                    kind: None,
                    selected: false,
                    tr_rev: 0,
                    tr_btn_state: 0,
                    search_needle: SmolStr::new_static(""),
                    primary_text: SmolStr::new_static(""),
                    body_text: SmolStr::new_static(""),
                    time_text: SmolStr::new_static(""),
                    day_text,
                    badge_text: SmolStr::new_static(""),
                    theme_rev: user.theme_rev,
                    binding_rev: user.binding_rev,
                });
            }
            DisplayRow::Item { wire_id } => {
                let Some(item) = user.engine.get_by_id(wire_id) else {
                    return;
                };
                let selected = user.selected_wire_id == Some(wire_id.as_str());
                let (tr_state, show_tr, tr_rev) = if user.has_any_tr {
                    let st = user.translation.peek_state(wire_id, user.locale);
                    let show = !user.translation.is_showing_original(wire_id);
                    let rev = if show && matches!(st, TranslationEntryRef::Ready(_)) {
                        1
                    } else {
                        0
                    };
                    (st, show, rev)
                } else {
                    (TranslationEntryRef::Idle, true, 0)
                };
                let tr_btn_state = match tr_state {
                    TranslationEntryRef::Ready(_) => {
                        if show_tr {
                            1u8
                        } else {
                            2u8
                        }
                    }
                    TranslationEntryRef::Pending => 3u8,
                    TranslationEntryRef::Failed(_) => 4u8,
                    TranslationEntryRef::Idle => 0u8,
                };

                if !was_deactivated
                    && self.last_mode_day == Some(false)
                    && let Some(b) = self.binding.as_mut()
                    && b.wire_id.as_deref() == Some(wire_id.as_str())
                    && b.theme_rev == user.theme_rev
                    && b.binding_rev == user.binding_rev
                    && b.selected == selected
                    && b.tr_rev == tr_rev
                    && b.tr_btn_state == tr_btn_state
                    && b.search_needle.as_str() == user.search_needle_lower
                {
                    if user.time_changed {
                        let next_time = format_smart_time_cached(
                            item.local_date,
                            item.hms,
                            item.raw.published_at_ms,
                            user.now_ms,
                            user.today,
                            user.tr,
                        );
                        if b.time_text != next_time {
                            window.set_text_paint_only(self.time_label, next_time.clone());
                            b.time_text = next_time;
                            bump_counter(|c| c.slot_content_updates += 1);
                        }
                    }
                    return;
                }

                let (tr_btn_text, tr_btn_clickable, tr_btn_color) = match tr_btn_state {
                    1 => (
                        user.tr.text("widget.news.translate_original_badge"),
                        true,
                        p.accent,
                    ),
                    2 => (
                        user.tr.text("widget.news.translate_show_translated"),
                        true,
                        p.text_secondary,
                    ),
                    3 => (
                        user.tr.text("widget.news.translate_pending"),
                        false,
                        p.text_muted,
                    ),
                    4 => (
                        user.tr.text("widget.news.translate_failed"),
                        true,
                        p.warning,
                    ),
                    _ => (SmolStr::new_static(""), false, p.text_muted),
                };

                let (title_opt, content_smol) = displayed_smol_texts(item, tr_state, show_tr);
                let has_title = title_opt.is_some();
                let next_primary = match title_opt {
                    Some(t) => t.clone(),
                    None => content_smol.clone(),
                };
                let next_body = if user.config.view_mode == NewsViewMode::Feed && has_title {
                    content_smol.clone()
                } else {
                    SmolStr::new_static("")
                };
                let next_time = format_smart_time_cached(
                    item.local_date,
                    item.hms,
                    item.raw.published_at_ms,
                    user.now_ms,
                    user.today,
                    user.tr,
                );
                let badge_text = category_label_text(item.raw.kind, user.tr);

                let prev = self.binding.as_ref();
                let mode_changed = self.last_mode_day != Some(false);
                let theme_changed = prev.is_none_or(|b| b.theme_rev != user.theme_rev);
                let rev_changed = prev.is_none_or(|b| b.binding_rev != user.binding_rev);
                let state_style_changed = self.last_state_theme_rev != user.theme_rev
                    || self.last_state_selected != Some(selected)
                    || rev_changed;

                self.last_mode_day = Some(false);

                if was_deactivated || mode_changed || theme_changed || rev_changed {
                    set_pointer_transparent(window, self.row_node, false);
                }
                if mode_changed || rev_changed {
                    set_cursor(window, self.row_node, Cursor::Pointer);
                }
                if mode_changed || state_style_changed {
                    self.last_state_selected = Some(selected);
                    self.last_state_theme_rev = user.theme_rev;
                    window.set_state_style(self.row_node, row_item_state_style(theme, selected));
                }
                if mode_changed || theme_changed || rev_changed {
                    let _ = window.set_visual_style(
                        self.day_header_wrap,
                        VisualStyle::default().with_opacity(0.0),
                    );
                    if prev.is_none_or(|b| !b.day_text.is_empty()) {
                        window.set_text_paint_only(self.day_header_text, SmolStr::new_static(""));
                    }
                    let _ = window
                        .set_visual_style(self.item_wrap, VisualStyle::default().with_opacity(1.0));
                    let _ = window.set_visual_style(
                        self.row_divider,
                        VisualStyle::default().with_background(p.divider),
                    );
                }

                *self.bound_wire_id.borrow_mut() = Some(wire_id.clone());

                if mode_changed
                    || theme_changed
                    || rev_changed
                    || prev
                        .is_none_or(|b| b.kind != Some(item.raw.kind) || b.badge_text != badge_text)
                {
                    let (fg, bg) = category_pill_colors(theme, item.raw.kind);
                    let _ =
                        window.set_visual_style(self.category_badge, bg_vis(bg, theme.radius.base));
                    set_paint_text_style_and_text(
                        window,
                        self.category_badge_label,
                        badge_text.clone(),
                        theme
                            .text_style(TextRole::CompactLabel, fg)
                            .with_wrap(TextWrap::NoWrap)
                            .with_overflow(TextOverflow::Ellipsis)
                            .with_max_lines(Some(1)),
                    );
                }

                let search_changed =
                    prev.is_none_or(|b| b.search_needle.as_str() != user.search_needle_lower);
                let primary_changed = prev.is_none_or(|b| b.primary_text != next_primary);
                let body_changed = prev.is_none_or(|b| b.body_text != next_body);

                if mode_changed || theme_changed || rev_changed || search_changed || primary_changed
                {
                    bump_counter(|c| c.slot_content_updates += 1);
                    set_paint_text_with_highlights(
                        window,
                        self.primary_text,
                        next_primary.clone(),
                        user.search_needle_lower,
                        p.accent,
                    );
                }
                if (mode_changed || theme_changed || rev_changed || search_changed || body_changed)
                    && (!next_body.is_empty() || mode_changed || body_changed)
                {
                    set_paint_text_with_highlights(
                        window,
                        self.body_label,
                        next_body.clone(),
                        user.search_needle_lower,
                        p.accent,
                    );
                }

                if mode_changed || rev_changed || prev.is_none_or(|b| b.time_text != next_time) {
                    window.set_text_paint_only(self.time_label, next_time.clone());
                }

                let tr_changed = mode_changed
                    || theme_changed
                    || rev_changed
                    || prev.is_none_or(|b| b.tr_btn_state != tr_btn_state);
                if tr_changed {
                    if tr_btn_state == 0 {
                        let _ = window.set_visual_style(
                            self.tr_toggle_btn,
                            VisualStyle::default().with_opacity(0.0),
                        );
                        set_pointer_transparent(window, self.tr_toggle_btn, true);
                        set_cursor(window, self.tr_toggle_btn, Cursor::Default);
                        if prev.is_none_or(|b| b.tr_btn_state != 0) {
                            window
                                .set_text_paint_only(self.tr_toggle_label, SmolStr::new_static(""));
                        }
                    } else {
                        let _ = window.set_visual_style(
                            self.tr_toggle_btn,
                            VisualStyle::default().with_opacity(1.0),
                        );
                        set_pointer_transparent(window, self.tr_toggle_btn, !tr_btn_clickable);
                        set_cursor(
                            window,
                            self.tr_toggle_btn,
                            if tr_btn_clickable {
                                Cursor::Pointer
                            } else {
                                Cursor::Default
                            },
                        );
                        set_paint_text_style_and_text(
                            window,
                            self.tr_toggle_label,
                            tr_btn_text,
                            theme
                                .text_style(TextRole::Meta, tr_btn_color)
                                .with_align(TextAlign::End)
                                .with_wrap(TextWrap::NoWrap)
                                .with_overflow(TextOverflow::Clip)
                                .with_max_lines(Some(1)),
                        );
                    }
                } else if was_deactivated && tr_btn_state != 0 {
                    set_pointer_transparent(window, self.tr_toggle_btn, !tr_btn_clickable);
                }

                self.binding = Some(SlotBinding {
                    wire_id: Some(wire_id.clone()),
                    kind: Some(item.raw.kind),
                    selected,
                    tr_rev,
                    tr_btn_state,
                    search_needle: SmolStr::new(user.search_needle_lower),
                    primary_text: next_primary,
                    body_text: next_body,
                    time_text: next_time,
                    day_text: SmolStr::new_static(""),
                    badge_text,
                    theme_rev: user.theme_rev,
                    binding_rev: user.binding_rev,
                });
            }
        }
    }

    fn deactivate_slot(&mut self, window: &mut Window) {
        self.deactivated = true;
        self.active_row_key = None;
        self.active_day_date = None;
        *self.bound_wire_id.borrow_mut() = None;
        self.flash.reset(window, 0.0);
        set_pointer_transparent(window, self.tr_toggle_btn, true);
    }

    fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        let p = theme.palette;
        let _ =
            window.set_visual_style(self.flash.node(), bg_vis(p.accent_soft, theme.radius.base));
        if let Some(mut tc) = window.text_content(self.day_header_text).cloned() {
            tc.style_override = Some(
                theme
                    .text_style(TextRole::CompactLabel, p.text_primary)
                    .with_wrap(TextWrap::NoWrap)
                    .with_overflow(TextOverflow::Ellipsis)
                    .with_max_lines(Some(1)),
            );
            tc.version = tc.version.wrapping_add(1);
            window.set_text_content_paint_only(self.day_header_text, tc);
        }
        if let Some(mut tc) = window.text_content(self.body_label).cloned() {
            tc.style_override = Some(
                theme
                    .text_style(TextRole::Body, p.text_primary)
                    .with_wrap(TextWrap::Word)
                    .with_max_lines(Some(4))
                    .with_overflow(TextOverflow::Ellipsis),
            );
            tc.version = tc.version.wrapping_add(1);
            window.set_text_content_paint_only(self.body_label, tc);
        }
        if let Some(mut tc) = window.text_content(self.primary_text).cloned() {
            let style = match self.current_shape {
                Some(RowShapeKey::FeedItem {
                    has_title: true, ..
                }) => theme
                    .text_style(TextRole::PanelTitle, p.text_primary)
                    .with_wrap(TextWrap::Word)
                    .with_max_lines(Some(2))
                    .with_overflow(TextOverflow::Ellipsis),
                Some(RowShapeKey::FeedItem {
                    has_title: false, ..
                }) => theme
                    .text_style(TextRole::Body, p.text_primary)
                    .with_wrap(TextWrap::Word)
                    .with_max_lines(Some(4))
                    .with_overflow(TextOverflow::Ellipsis),
                _ => theme
                    .text_style(TextRole::ControlLabel, p.text_primary)
                    .with_wrap(TextWrap::NoWrap)
                    .with_max_lines(Some(1))
                    .with_overflow(TextOverflow::Ellipsis),
            };
            tc.style_override = Some(style);
            tc.version = tc.version.wrapping_add(1);
            window.set_text_content_paint_only(self.primary_text, tc);
        }
        if let Some(mut tc) = window.text_content(self.time_label).cloned() {
            tc.style_override = Some(
                theme
                    .text_style(TextRole::NumericCompact, p.text_muted)
                    .tabular()
                    .with_wrap(TextWrap::NoWrap)
                    .with_overflow(TextOverflow::Ellipsis)
                    .with_max_lines(Some(1)),
            );
            tc.version = tc.version.wrapping_add(1);
            window.set_text_content_paint_only(self.time_label, tc);
        }
        let _ = self.meta_row;
    }
}

fn set_cursor(window: &mut Window, node: NodeId, cursor: Cursor) {
    let _ = window.merge_inherited_patch(
        node,
        InheritedPatch {
            cursor: InheritValue::Value(cursor),
            ..Default::default()
        },
    );
}

fn set_paint_text_with_highlights(
    window: &mut Window,
    node: NodeId,
    text: SmolStr,
    needle_lower: &str,
    highlight_color: Color,
) {
    if needle_lower.is_empty() && window.text_content(node).is_none_or(|c| c.spans.is_empty()) {
        window.set_text_paint_only(node, text);
        return;
    }
    let mut content = window
        .text_content(node)
        .cloned()
        .unwrap_or_else(|| TextContent::plain(SmolStr::new_static("")));
    content.spans = build_search_highlight_spans(&text, needle_lower, highlight_color);
    content.text = text;
    content.version = content.version.wrapping_add(1);
    window.set_text_content_paint_only(node, content);
}

fn set_paint_text_style_and_text(
    window: &mut Window,
    node: NodeId,
    text: SmolStr,
    style: TextStyle,
) {
    let mut content = window
        .text_content(node)
        .cloned()
        .unwrap_or_else(|| TextContent::plain(SmolStr::new_static("")));
    content.text = text;
    content.style_override = Some(style);
    content.version = content.version.wrapping_add(1);
    window.set_text_content_paint_only(node, content);
}

fn row_item_state_style(theme: &Theme, selected: bool) -> NodeStateStyle {
    let p = theme.palette;
    let m = theme.motion;
    if selected {
        NodeStateStyle::default()
            .with_rest(StateStyleTarget::default().with_fill(p.accent_soft))
            .with_hover(StateStyleTarget::default().with_fill(p.accent_soft_hover))
            .with_pressed(StateStyleTarget::default().with_fill(p.accent_soft_press))
            .with_focused(StateStyleTarget::default().with_fill(p.accent_soft))
            .with_durations(m.hover_duration_s, m.press_duration_s)
    } else {
        NodeStateStyle::default()
            .with_rest(StateStyleTarget::default().with_fill(Color::TRANSPARENT))
            .with_hover(StateStyleTarget::default().with_fill(p.hover_veil))
            .with_pressed(StateStyleTarget::default().with_fill(p.active_veil))
            .with_focused(StateStyleTarget::default().with_fill(Color::TRANSPARENT))
            .with_durations(m.hover_duration_s, m.press_duration_s)
    }
}

fn category_pill_colors(theme: &Theme, kind: NewsKind) -> (Color, Color) {
    let p = theme.palette;
    match kind {
        NewsKind::General => (p.text_secondary, p.control),
        NewsKind::Crypto => (p.accent, p.accent_soft),
        NewsKind::Political => (p.info, p.info_soft),
    }
}

fn category_label_text(kind: NewsKind, tr: &Translate) -> SmolStr {
    match kind {
        NewsKind::General => tr.text("widget.news.general"),
        NewsKind::Crypto => tr.text("widget.news.crypto"),
        NewsKind::Political => tr.text("widget.news.political"),
    }
}

pub fn displayed_texts<'a>(
    item: &'a IndexedNewsItem,
    tr_state: TranslationEntryRef<'a>,
    show_translated: bool,
) -> (Option<&'a str>, &'a str) {
    if show_translated
        && let TranslationEntryRef::Ready(TranslatedNews { title, content }) = tr_state
    {
        let t = title
            .as_deref()
            .or(item.raw.title.as_deref())
            .filter(|s| !s.trim().is_empty());
        return (t, content.as_str());
    }
    (
        item.raw.title.as_deref().filter(|s| !s.trim().is_empty()),
        item.raw.content.as_str(),
    )
}

fn displayed_smol_texts<'a>(
    item: &'a IndexedNewsItem,
    tr_state: TranslationEntryRef<'a>,
    show_translated: bool,
) -> (Option<&'a SmolStr>, &'a SmolStr) {
    if show_translated
        && let TranslationEntryRef::Ready(TranslatedNews { title, content }) = tr_state
    {
        let t = title
            .as_ref()
            .or(item.raw.title.as_ref())
            .filter(|s| !s.trim().is_empty());
        return (t, content);
    }
    (
        item.raw.title.as_ref().filter(|s| !s.trim().is_empty()),
        &item.raw.content,
    )
}

pub struct NewsViewDom {
    header_slot: NodeId,
    toolbar: NewsToolbarDom,
    body_root: NodeId,
    content_row: NodeId,
    feed_pane: NodeId,
    rows_host: NodeId,
    list: VirtualListHandle<u64, NewsRowSlot>,
    sticky_host: NodeId,
    jump_pill: FloatingNoticeHandle,
    empty_wrap: NodeId,
    empty_state_root: Option<NodeId>,
    dock_divider: NodeId,
    inspector_slot: NodeId,
    docked_inspector: Option<NewsInspectorBodyDom>,
    modal_inspector: Option<NewsModalInspectorDom>,
    context_menu: Option<MenuHandle>,
    sticky_groups: Vec<StickyGroupSpan>,
    last_sticky_groups_rev: u64,
    last_sticky_groups_today: Option<LocalDate>,
    last_sticky_groups_locale: Locale,
    last_active_sticky_date: Option<LocalDate>,
    slot_nodes: Vec<NodeId>,
    slot_wire_ids: Vec<Option<SmolStr>>,
    prev_slot_wire_ids: Vec<Option<SmolStr>>,
    slot_keys_scratch: Vec<Option<u64>>,
    flash_actions: Vec<NewsSlotFlashAction>,
    rendered_range: std::ops::Range<usize>,
    rendered_start_y: f32,
    rendered_end_y: f32,
    window_dirty: bool,
    had_active_flashes: bool,
    last_rendered_vp_h: f32,
    last_rendered_mode: Option<NewsViewMode>,
    last_rendered_selected: Option<SmolStr>,
    last_rendered_search: SmolStr,
    last_rendered_theme_rev: u64,
    last_rendered_locale: Locale,
    last_rendered_now_ms: i64,
    shaper: TextShaper,
    badge_width_px: f32,
    tr_pill_width_px: f32,
    theme_rev: u64,
    binding_rev: u64,
    last_empty_kind: EmptyViewKind,
    last_jump_count: usize,
    last_presentation: InspectorPresentation,
    last_dock_w: f32,
    last_locale: Locale,
    emit: Rc<dyn Fn(NewsUiAction)>,
}

impl NewsViewDom {
    pub fn mount(
        ui: &mut UiContext<'_>,
        header_slot: NodeId,
        body_host: NodeId,
        config: &NewsConfig,
        locale: Locale,
        tr: &Translate,
        emit: impl Fn(NewsUiAction) + 'static,
    ) -> Self {
        let emit: Rc<dyn Fn(NewsUiAction)> = Rc::new(emit);
        let p = ui.theme.palette;
        let sp = ui.theme.spacing;

        let body_root = mount_box_plain(
            ui,
            body_host,
            ls().column().width_percent(1.0).height_percent(1.0),
        );
        ui.window.set_focus_policy(body_root, FocusPolicy::TabStop);

        let toolbar = NewsToolbarDom::mount(ui, body_root, config, locale, tr, &emit);
        let content_row = mount_box_plain(
            ui,
            body_root,
            ls().row()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_height(px(0.0))
                .overflow_hidden(),
        );

        let feed_pane = mount_box_plain(
            ui,
            content_row,
            col_w(0.0)
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_width(px(0.0))
                .height_percent(1.0),
        );

        let rows_host = mount_box_plain(
            ui,
            feed_pane,
            ls().relative()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_height(px(0.0)),
        );

        let emit_click = Rc::clone(&emit);
        let emit_ctx = Rc::clone(&emit);
        let emit_scroll = Rc::clone(&emit);
        let list = VirtualList::<u64, NewsRowSlot>::mount(
            ui,
            rows_host,
            VirtualListConfig::new(tr.text("widget.names.news"))
                .direction(StackDirection::TopDown)
                .extent(RowExtent::Variable)
                .overscan(0)
                .separators(false)
                .hover_overlay(HoverOverlay::None)
                .sticky_header_height(DAY_HEADER_HEIGHT_PX)
                .on_click(move |&key, idx, kind| {
                    if matches!(kind, RowClickKind::Primary | RowClickKind::DoubleClick)
                        && is_item_row_key(key)
                    {
                        emit_click(NewsUiAction::OpenRowDetailAt(idx));
                    }
                })
                .on_context_menu(move |&key, idx, pos| {
                    if is_item_row_key(key) {
                        emit_ctx(NewsUiAction::ContextMenuAt { row_idx: idx, pos });
                    }
                })
                .on_scroll(move |offset| {
                    emit_scroll(NewsUiAction::ScrollTo(offset));
                }),
        );

        let sticky_host = list.sticky_header_node();
        ui.window.set_local_layer(sticky_host, LocalLayer::Raised);

        let emit_jmp = Rc::clone(&emit);
        let jump_pill = FloatingNotice::new("")
            .anchor(FloatingNoticeAnchor::BottomCenter)
            .margin(sp.md)
            .leading_icon(IconName::ArrowUp)
            .visible(false)
            .mount_with(ui, rows_host, move || {
                emit_jmp(NewsUiAction::JumpToNew);
            });

        let empty_wrap = mount_box_plain(
            ui,
            feed_pane,
            col_w(0.0)
                .width_percent(1.0)
                .flex_grow(1.0)
                .align_center()
                .justify_center()
                .display_none(),
        );

        let dock_divider = ui.mount_box(
            content_row,
            ls().display_none(),
            VisualStyle::default().with_background(p.divider),
        );
        let inspector_slot = mount_box_plain(ui, content_row, ls().display_none());

        let emit_cap = Rc::clone(&emit);
        ui.window
            .on_event(feed_pane, EventPhase::Capture, move |ev, win| {
                if let RoutedEvent::KeyDown { key, .. } = ev.event
                    && win.focused_editor_ime_snapshot().is_none()
                {
                    match key {
                        KeyCode::ArrowUp => {
                            emit_cap(NewsUiAction::KeyArrowUp);
                            return Propagation::Stop;
                        }
                        KeyCode::ArrowDown => {
                            emit_cap(NewsUiAction::KeyArrowDown);
                            return Propagation::Stop;
                        }
                        KeyCode::Enter => {
                            emit_cap(NewsUiAction::KeyEnter);
                            return Propagation::Stop;
                        }
                        _ => {}
                    }
                }
                Propagation::Continue
            });

        for phase in [EventPhase::Target, EventPhase::Bubble] {
            let emit_key = Rc::clone(&emit);
            ui.window.on_event(body_root, phase, move |ev, win| {
                if let RoutedEvent::KeyDown { key, modifiers, .. } = ev.event {
                    match key {
                        KeyCode::ArrowUp => {
                            emit_key(NewsUiAction::KeyArrowUp);
                            return Propagation::Stop;
                        }
                        KeyCode::ArrowDown => {
                            emit_key(NewsUiAction::KeyArrowDown);
                            return Propagation::Stop;
                        }
                        KeyCode::Enter => {
                            emit_key(NewsUiAction::KeyEnter);
                            return Propagation::Stop;
                        }
                        KeyCode::Escape => {
                            emit_key(NewsUiAction::KeyEscape);
                            return Propagation::Stop;
                        }
                        KeyCode::Slash
                            if modifiers.is_empty()
                                && win.focused_editor_ime_snapshot().is_none() =>
                        {
                            emit_key(NewsUiAction::FocusSearch);
                            return Propagation::Stop;
                        }
                        _ => {}
                    }
                }
                Propagation::Continue
            });
        }

        let mut shaper = TextShaper::new();
        shaper.set_locale(Some(locale.as_str()));
        let badge_width_px = measure_badge_width(&mut shaper, &ui.theme, tr);
        let tr_pill_width_px = measure_tr_pill_width(&mut shaper, &ui.theme, tr);

        Self {
            header_slot,
            toolbar,
            body_root,
            content_row,
            feed_pane,
            rows_host,
            list,
            sticky_host,
            jump_pill,
            empty_wrap,
            empty_state_root: None,
            dock_divider,
            inspector_slot,
            docked_inspector: None,
            modal_inspector: None,
            context_menu: None,
            sticky_groups: Vec::new(),
            last_sticky_groups_rev: u64::MAX,
            last_sticky_groups_today: None,
            last_sticky_groups_locale: locale,
            last_active_sticky_date: None,
            slot_nodes: Vec::new(),
            slot_wire_ids: Vec::new(),
            prev_slot_wire_ids: Vec::new(),
            slot_keys_scratch: Vec::new(),
            flash_actions: Vec::new(),
            rendered_range: 0..0,
            rendered_start_y: 0.0,
            rendered_end_y: 0.0,
            window_dirty: true,
            had_active_flashes: false,
            last_rendered_vp_h: -1.0,
            last_rendered_mode: None,
            last_rendered_selected: None,
            last_rendered_search: SmolStr::new_static(""),
            last_rendered_theme_rev: 0,
            last_rendered_locale: locale,
            last_rendered_now_ms: i64::MIN,
            shaper,
            badge_width_px,
            tr_pill_width_px,
            theme_rev: 1,
            binding_rev: 1,
            last_empty_kind: EmptyViewKind::None,
            last_jump_count: 0,
            last_presentation: InspectorPresentation::Closed,
            last_dock_w: 0.0,
            last_locale: locale,
            emit,
        }
    }

    pub fn body_root(&self) -> NodeId {
        self.body_root
    }

    pub fn feed_pane_node(&self) -> NodeId {
        self.feed_pane
    }

    pub fn rows_viewport(&self) -> NodeId {
        self.list.root()
    }

    pub fn rows_layer(&self) -> NodeId {
        self.list.rows_layer()
    }

    pub fn jump_pill_node(&self) -> NodeId {
        self.jump_pill.root()
    }

    pub fn is_jump_pill_visible(&self) -> bool {
        self.jump_pill.is_visible()
    }

    pub fn is_scrollbar_visible(&self) -> bool {
        self.list.is_scrollbar_visible()
    }

    pub fn sticky_header_node(&self) -> NodeId {
        self.sticky_host
    }

    pub fn dock_divider_node(&self) -> NodeId {
        self.dock_divider
    }

    pub fn inspector_slot_node(&self) -> NodeId {
        self.inspector_slot
    }

    pub const fn header_slot_node(&self) -> NodeId {
        self.header_slot
    }

    pub const fn toolbar_root(&self) -> NodeId {
        self.toolbar.toolbar_root()
    }

    pub const fn toolbar_row(&self) -> NodeId {
        self.toolbar.toolbar_row()
    }

    pub const fn content_row_node(&self) -> NodeId {
        self.content_row
    }

    pub fn view_mode_buttons(&self) -> &[NodeId] {
        self.toolbar.view_mode_buttons()
    }

    pub const fn search_input_node(&self) -> NodeId {
        self.toolbar.search_input_node()
    }

    pub const fn search_input_root(&self) -> NodeId {
        self.toolbar.search_input_root()
    }

    pub const fn filter_trigger_node(&self) -> NodeId {
        self.toolbar.filter_trigger_node()
    }

    pub const fn alerts_trigger_node(&self) -> NodeId {
        self.toolbar.alerts_trigger_node()
    }

    pub const fn ai_trigger_node(&self) -> NodeId {
        self.toolbar.ai_trigger_node()
    }

    pub fn active_toolbar_popover_kind(&self) -> Option<ToolbarPopoverKind> {
        self.toolbar.active_popover_kind()
    }

    pub fn active_toolbar_popover_panel(&self) -> Option<NodeId> {
        self.toolbar.active_popover_panel()
    }

    pub const fn alerts_button_icon(&self) -> Option<IconName> {
        self.toolbar.alerts_button_icon()
    }

    pub fn filter_inline_label_text(&self, window: &Window) -> Option<SmolStr> {
        self.toolbar.filter_inline_label_text(window)
    }

    pub fn docked_inspector_open(&self) -> bool {
        self.docked_inspector.is_some() && self.last_presentation == InspectorPresentation::Docked
    }

    pub fn modal_inspector_open(&self) -> bool {
        self.modal_inspector.is_some()
    }

    pub fn modal_panel_node(&self) -> Option<NodeId> {
        self.modal_inspector
            .as_ref()
            .map(NewsModalInspectorDom::panel)
    }

    pub fn badge_width_px(&self) -> f32 {
        self.badge_width_px
    }

    pub fn row_slot_count(&self) -> usize {
        self.list.stats().slot_mounts as usize
    }

    pub fn row_slot_root(&self, idx: usize) -> Option<NodeId> {
        self.list.row_node_for_visible(idx)
    }

    pub fn row_slot_key(&self, idx: usize) -> Option<RowSlotKey> {
        let slot = self.list.slot_for_visible(idx)?;
        if let Some(date) = slot.active_day_date {
            Some(RowSlotKey::DayHeader(date))
        } else {
            slot.wire_id().cloned().map(RowSlotKey::Item)
        }
    }

    pub fn row_slot_wire_id(&self, idx: usize) -> Option<SmolStr> {
        self.list
            .slot_for_visible(idx)
            .and_then(|s| s.wire_id().cloned())
    }

    pub fn compute_expected_feed_w(
        &self,
        panel_w: f32,
        presentation: InspectorPresentation,
    ) -> f32 {
        if !panel_w.is_finite() {
            return 0.0;
        }
        match presentation {
            InspectorPresentation::Docked => {
                let dock_w = compute_dock_width(panel_w);
                (panel_w - dock_w - DOCK_DIVIDER_PX).max(0.0)
            }
            InspectorPresentation::Closed | InspectorPresentation::Modal => panel_w.max(0.0),
        }
    }

    pub fn panel_width(&self, window: &Window) -> f32 {
        window.node_screen_rect(self.body_root).size.width.0
    }

    pub fn rows_viewport_size(&self, window: &Window) -> (f32, f32) {
        let sz = window.node_screen_rect(self.rows_host).size;
        (sz.width.0, sz.height.0)
    }

    pub fn close_all_overlays(&mut self, window: &mut Window) {
        self.toolbar.close_popover_immediately(window);
        self.close_context_menu(window);
        if let Some(modal) = self.modal_inspector.take() {
            modal.close(window);
        }
    }

    pub fn mark_window_dirty(&mut self) {
        self.window_dirty = true;
    }

    pub fn invalidate_slot_bindings(&mut self) {
        self.binding_rev = self.binding_rev.wrapping_add(1).max(1);
        self.window_dirty = true;
        self.last_sticky_groups_today = None;
        self.last_active_sticky_date = None;
        self.last_empty_kind = EmptyViewKind::None;
    }

    pub fn clear_list_content(&mut self, window: &mut Window) {
        self.list.clear_content(window);
        self.sticky_groups.clear();
        self.last_sticky_groups_rev = u64::MAX;
        self.rendered_range = 0..0;
        self.last_active_sticky_date = None;
        self.window_dirty = true;
    }

    pub fn focus_search(&self, window: &mut Window) -> bool {
        self.toolbar.focus_search(window)
    }

    pub fn focus_body(&self, window: &mut Window) -> bool {
        window.focus_node(self.body_root, false)
    }

    pub fn is_search_focused(&self, window: &Window) -> bool {
        self.toolbar.is_search_focused(window)
    }

    pub fn refresh_theme_and_locale(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        locale: Locale,
        tr: &Translate,
    ) -> bool {
        let locale_changed = self.last_locale != locale;
        self.last_locale = locale;
        self.theme_rev = self.theme_rev.wrapping_add(1).max(1);
        self.shaper.set_locale(Some(locale.as_str()));
        let prev_badge_w = self.badge_width_px;
        let prev_tr_pill_w = self.tr_pill_width_px;
        self.badge_width_px = measure_badge_width(&mut self.shaper, theme, tr);
        self.tr_pill_width_px = measure_tr_pill_width(&mut self.shaper, theme, tr);

        let p = theme.palette;
        let _ = window.set_visual_style(
            self.dock_divider,
            VisualStyle::default().with_background(p.divider),
        );
        self.list.sync_theme(window, theme);
        self.jump_pill.sync_theme(window, theme);
        if let Some(insp) = &self.docked_inspector {
            insp.sync_theme(window, theme);
        }
        if let Some(modal) = &self.modal_inspector {
            modal.sync_theme(window, theme);
        }
        self.last_empty_kind = EmptyViewKind::None;
        self.last_sticky_groups_today = None;
        self.last_active_sticky_date = None;
        self.window_dirty = true;
        locale_changed
            || (self.badge_width_px - prev_badge_w).abs() > 0.1
            || (self.tr_pill_width_px - prev_tr_pill_w).abs() > 0.1
    }

    pub fn sync_toolbar(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        tr: &Translate,
        config: &NewsConfig,
        search_query: &str,
        locale: Locale,
    ) {
        self.toolbar.sync(
            window,
            theme,
            tr,
            config,
            search_query,
            locale,
            self.theme_rev,
        );
    }

    pub fn toggle_toolbar_popover(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        tr: &Translate,
        kind: ToolbarPopoverKind,
        config: &NewsConfig,
        translation_status: LocalTranslationStatus,
    ) {
        self.toolbar
            .toggle_popover(window, theme, tr, kind, config, translation_status);
    }

    pub fn close_toolbar_popover(&mut self, window: &mut Window) {
        self.toolbar.close_popover(window);
    }

    pub fn close_toolbar_popover_immediately(&mut self, window: &mut Window) {
        self.toolbar.close_popover_immediately(window);
    }

    pub fn on_toolbar_popover_dismissed(&mut self, pid: PopupId) {
        self.toolbar.on_popover_dismissed(pid);
    }

    pub fn sync_toolbar_popover(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        tr: &Translate,
        config: &NewsConfig,
        translation_status: LocalTranslationStatus,
    ) {
        self.toolbar
            .sync_popover(window, theme, tr, config, translation_status);
    }

    pub fn open_context_menu(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        tr: &Translate,
        wire_id: SmolStr,
        pos: LogicalPoint,
        tr_state: TranslationEntryRef<'_>,
        show_translated: bool,
    ) {
        self.close_context_menu(window);
        let translate_label = match tr_state {
            TranslationEntryRef::Ready(_) => {
                if show_translated {
                    tr.text("widget.news.translate_show_original")
                } else {
                    tr.text("widget.news.translate_show_translated")
                }
            }
            TranslationEntryRef::Pending => tr.text("widget.news.translate_pending"),
            TranslationEntryRef::Idle | TranslationEntryRef::Failed(_) => {
                tr.text("widget.news.translate_action")
            }
        };
        let entries = vec![
            MenuEntry::Item(
                MenuItem::new("open", tr.text("widget.news.open_detail"))
                    .icon(IconName::ExternalLink),
            ),
            MenuEntry::Item(
                MenuItem::new("copy", tr.text("widget.news.copy_content")).icon(IconName::Copy),
            ),
            MenuEntry::Item(MenuItem::new("translate", translate_label).icon(IconName::Translate)),
        ];
        let emit = Rc::clone(&self.emit);
        let wid = wire_id;
        let menu_pid: Rc<Cell<Option<PopupId>>> = Rc::new(Cell::new(None));
        let menu_pid_cb = Rc::clone(&menu_pid);
        let mut ui = UiContext::new(window, Arc::clone(theme));
        let menu = ContextMenu::new(entries).open_at(&mut ui, pos, move |id| {
            match id.as_str() {
                "open" => emit(NewsUiAction::OpenRowDetail(wid.clone())),
                "copy" => emit(NewsUiAction::CopyRow(wid.clone())),
                "translate" => emit(NewsUiAction::ToggleRowTranslation(wid.clone())),
                _ => {}
            }
            if let Some(pid) = menu_pid_cb.get() {
                emit(NewsUiAction::ContextMenuClosed(pid));
            }
        });
        menu_pid.set(Some(menu.id()));
        self.context_menu = Some(menu);
    }

    pub fn close_context_menu(&mut self, window: &mut Window) {
        if let Some(menu) = self.context_menu.take()
            && window.is_alive(menu.panel())
        {
            menu.close(window);
        }
    }

    pub fn on_context_menu_closed(&mut self, pid: PopupId) {
        if self.context_menu.as_ref().is_some_and(|m| m.id() == pid) {
            self.context_menu = None;
        }
    }

    pub fn check_external_modal_dismiss(&mut self, window: &Window) -> bool {
        if let Some(modal) = &self.modal_inspector
            && modal.is_externally_dismissed(window)
        {
            self.modal_inspector = None;
            return true;
        }
        false
    }

    pub fn sync_presentation_and_inspector(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        tr: &Translate,
        presentation: InspectorPresentation,
        panel_w: f32,
        data: Option<InspectorRenderData<'_>>,
        force_inspector_rebuild: bool,
    ) {
        let dock_w = compute_dock_width(panel_w);
        if self.last_presentation != presentation
            || (presentation == InspectorPresentation::Docked
                && (self.last_dock_w - dock_w).abs() > 0.5)
        {
            self.last_presentation = presentation;
            self.last_dock_w = dock_w;
            match presentation {
                InspectorPresentation::Docked => {
                    let _ = window.set_layout_style(
                        self.dock_divider,
                        ls().width(px(DOCK_DIVIDER_PX))
                            .height_percent(1.0)
                            .flex_shrink(0.0),
                    );
                    let _ = window.set_layout_style(
                        self.inspector_slot,
                        ls().width(px(dock_w))
                            .height_percent(1.0)
                            .flex_shrink(0.0)
                            .overflow_hidden(),
                    );
                }
                InspectorPresentation::Closed | InspectorPresentation::Modal => {
                    let _ = window.set_layout_style(self.dock_divider, ls().display_none());
                    let _ = window.set_layout_style(self.inspector_slot, ls().display_none());
                }
            }
        }

        match (presentation, data) {
            (InspectorPresentation::Docked, Some(data)) => {
                if let Some(modal) = self.modal_inspector.take() {
                    modal.close(window);
                }
                if force_inspector_rebuild && self.docked_inspector.is_some() {
                    window.clear_children(self.inspector_slot);
                    self.docked_inspector = None;
                }
                if self.docked_inspector.is_none() {
                    bump_counter(|c| c.inspector_rebuilds += 1);
                    let emit = Rc::clone(&self.emit);
                    let emit_insp: Rc<dyn Fn(InspectorAction)> =
                        Rc::new(move |act| emit(NewsUiAction::Inspector(act)));
                    let mut ui = UiContext::new(window, Arc::clone(theme));
                    let body = NewsInspectorBodyDom::mount(
                        &mut ui,
                        self.inspector_slot,
                        tr,
                        false,
                        &emit_insp,
                    );
                    self.docked_inspector = Some(body);
                }
                if let Some(body) = &mut self.docked_inspector {
                    body.sync(window, theme, tr, &data);
                }
            }
            (InspectorPresentation::Modal, Some(data)) => {
                if self.docked_inspector.take().is_some() {
                    window.clear_children(self.inspector_slot);
                }
                if force_inspector_rebuild && let Some(modal) = self.modal_inspector.take() {
                    modal.close(window);
                }
                if self.modal_inspector.is_none() {
                    bump_counter(|c| c.inspector_rebuilds += 1);
                    let emit = Rc::clone(&self.emit);
                    let emit_insp: Rc<dyn Fn(InspectorAction)> =
                        Rc::new(move |act| emit(NewsUiAction::Inspector(act)));
                    let mut ui = UiContext::new(window, Arc::clone(theme));
                    let modal = NewsModalInspectorDom::mount(&mut ui, tr, &emit_insp, || {});
                    self.modal_inspector = Some(modal);
                }
                if let Some(modal) = &mut self.modal_inspector {
                    modal.sync(window, theme, tr, &data);
                }
            }
            _ => {
                if self.docked_inspector.take().is_some() {
                    window.clear_children(self.inspector_slot);
                }
                if let Some(modal) = self.modal_inspector.take() {
                    modal.close(window);
                }
            }
        }
    }

    pub fn shape_visible_and_reconcile(
        &mut self,
        engine: &mut NewsEngine,
        config: &NewsConfig,
        translation: &NewsTranslationController,
        theme: &Theme,
        locale: Locale,
        feed_w: f32,
        vp_h: f32,
        scale: f32,
        scroll_y: &mut f32,
    ) {
        if config.view_mode != NewsViewMode::Feed || !(feed_w.is_finite() && feed_w > 0.0) {
            let max_scroll = (engine.total_height - vp_h.max(0.0)).max(0.0);
            *scroll_y = clamp_f32(*scroll_y, 0.0, max_scroll);
            return;
        }
        let approx_range = engine.visible_window(*scroll_y, vp_h, LIST_OVERSCAN_ROWS);
        if approx_range.is_empty() {
            let max_scroll = (engine.total_height - vp_h.max(0.0)).max(0.0);
            *scroll_y = clamp_f32(*scroll_y, 0.0, max_scroll);
            return;
        }
        let clean_scale = if scale.is_finite() {
            scale.max(1.0)
        } else {
            1.0
        };
        let dpi_slack = if (clean_scale - 1.0).abs() > 0.01 {
            (2.0 / clean_scale).max(1.0)
        } else {
            0.5
        };
        let avail_primary_w =
            (feed_w - 2.0 * ROW_PAD_X_PX - self.badge_width_px - HEADLINE_GAP_PX - dpi_slack)
                .max(MIN_TEXT_AVAIL_WIDTH_PX);
        let avail_body_w = (feed_w - 2.0 * ROW_PAD_X_PX - dpi_slack).max(MIN_TEXT_AVAIL_WIDTH_PX);

        let has_any_tr = translation.has_any_state_for_locale(locale);
        let width_px = quantize_width_px(feed_w);
        let loc_hash = locale_hash(locale);
        let ts_title = theme
            .text_style(TextRole::PanelTitle, theme.palette.text_primary)
            .with_wrap(TextWrap::Word)
            .with_max_lines(Some(2))
            .with_overflow(TextOverflow::Clip);
        let ts_body = theme
            .text_style(TextRole::Body, theme.palette.text_primary)
            .with_wrap(TextWrap::Word)
            .with_max_lines(Some(4))
            .with_overflow(TextOverflow::Clip);

        let mut cache_hits = 0u64;
        let mut cache_misses = 0u64;
        let mut updates = Vec::new();
        for row_idx in approx_range {
            let DisplayRow::Item { ref wire_id } = engine.rows[row_idx] else {
                continue;
            };
            let Some(item) = engine.get_by_id(wire_id) else {
                continue;
            };
            let (tr_state, show_tr, tr_rev) = if has_any_tr {
                let st = translation.peek_state(wire_id, locale);
                let show = !translation.is_showing_original(wire_id);
                let rev = if show && matches!(st, TranslationEntryRef::Ready(_)) {
                    1
                } else {
                    0
                };
                (st, show, rev)
            } else {
                (TranslationEntryRef::Idle, true, 0)
            };
            if let Some(metrics) =
                engine.lookup_exact_height_quantized(item, width_px, tr_rev, loc_hash)
            {
                cache_hits += 1;
                if engine.row_shapes.get(row_idx) != Some(&metrics.shape) {
                    updates.push((row_idx, metrics));
                }
                continue;
            }
            cache_misses += 1;
            let (title_opt, content_str) = displayed_texts(item, tr_state, show_tr);
            let has_title = title_opt.is_some_and(|t| !t.trim().is_empty());
            let metrics = if has_title {
                let title_s = title_opt.unwrap_or("");
                let raw_p = self
                    .shaper
                    .shape(title_s, &[], &ts_title, Some(avail_primary_w + 0.01))
                    .height;
                let raw_b = self
                    .shaper
                    .shape(content_str, &[], &ts_body, Some(avail_body_w + 0.01))
                    .height;
                feed_row_metrics(true, raw_p, raw_b)
            } else {
                let raw_p = self
                    .shaper
                    .shape(content_str, &[], &ts_body, Some(avail_primary_w + 0.01))
                    .height;
                feed_row_metrics(false, raw_p, 0.0)
            };
            let key = ExactHeightKey {
                wire_id: wire_id.clone(),
                width_px,
                tr_rev,
                locale_hash: loc_hash,
            };
            engine.cache_exact_height(key, metrics);
            updates.push((row_idx, metrics));
        }

        if cache_hits > 0 || cache_misses > 0 {
            bump_counter(|c| {
                c.shaper_cache_hits += cache_hits;
                c.shaper_cache_misses += cache_misses;
            });
        }

        if !updates.is_empty() {
            let first_vis_idx = engine
                .visible_window(*scroll_y, vp_h, 0)
                .start
                .min(engine.rows.len());
            let delta = engine.reconcile_visible_heights(&updates, first_vis_idx);
            *scroll_y += delta;
            if delta.abs() > 0.001 {
                self.rendered_start_y = (self.rendered_start_y + delta).max(0.0);
                if self.rendered_end_y < f32::MAX {
                    self.rendered_end_y += delta;
                }
            }
            if updates.iter().any(|&(row_idx, _)| {
                row_idx >= self.rendered_range.start && row_idx < self.rendered_range.end
            }) {
                self.window_dirty = true;
            }
        }
        let max_scroll = (engine.total_height - vp_h.max(0.0)).max(0.0);
        *scroll_y = clamp_f32(*scroll_y, 0.0, max_scroll);
    }

    pub fn needs_window_recompute(
        &self,
        engine: &NewsEngine,
        view_mode: NewsViewMode,
        selected_wire_id: Option<&str>,
        search_needle_lower: &str,
        scroll_y: f32,
        vp_h: f32,
        locale: Locale,
    ) -> bool {
        self.window_dirty
            || (engine.rows.is_empty() != self.rendered_range.is_empty())
            || self.rendered_range.end > engine.rows.len()
            || self.last_rendered_mode != Some(view_mode)
            || (self.last_rendered_vp_h - vp_h).abs() > 0.5
            || self.last_rendered_theme_rev != self.theme_rev
            || self.last_rendered_locale != locale
            || self.last_rendered_selected.as_deref() != selected_wire_id
            || self.last_rendered_search.as_str() != search_needle_lower
            || (self.rendered_range.start > 0 && scroll_y < self.rendered_start_y)
            || (self.rendered_range.end < engine.rows.len()
                && scroll_y + vp_h > self.rendered_end_y)
    }

    fn prewarm_slots_if_needed(&mut self, ctx: &mut UiContext<'_>, vp_h: f32) {
        if !(vp_h.is_finite() && vp_h > 1.0) {
            return;
        }
        let vis = (vp_h / HEADLINES_ITEM_HEIGHT_PX).ceil() as usize + 1;
        let steady = vis
            .saturating_add(LIST_OVERSCAN_ROWS.saturating_mul(2))
            .saturating_add(2)
            .clamp(16, MAX_SLOT_POOL);
        if (self.list.stats().slot_mounts as usize) >= steady {
            return;
        }
        self.list
            .prewarm_slots(ctx, steady, HEADLINES_ITEM_HEIGHT_PX);
    }

    fn sync_sticky_groups(
        &mut self,
        engine: &NewsEngine,
        today: LocalDate,
        locale: Locale,
        tr: &Translate,
    ) {
        let rows_rev = engine.rows_rev();
        if self.last_sticky_groups_rev != rows_rev
            || self.last_sticky_groups_today != Some(today)
            || self.last_sticky_groups_locale != locale
            || self.sticky_groups.len() != engine.day_headers.len()
        {
            self.sticky_groups.clear();
            self.sticky_groups.reserve(engine.day_headers.len());
            for &(row_idx, date) in &engine.day_headers {
                let count = match engine.rows.get(row_idx) {
                    Some(DisplayRow::DayHeader { count, .. }) => *count,
                    _ => 0,
                };
                self.sticky_groups.push(StickyGroupSpan {
                    start_row: row_idx,
                    label: format_day_header(date, today, count, tr),
                });
            }
            self.last_sticky_groups_rev = rows_rev;
            self.last_sticky_groups_today = Some(today);
            self.last_sticky_groups_locale = locale;
        }
    }

    pub fn sync_feed_view(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        locale: Locale,
        tr: &Translate,
        engine: &NewsEngine,
        config: &NewsConfig,
        translation: &NewsTranslationController,
        flashes: &mut NewsFlashTracker,
        selected_wire_id: Option<&str>,
        search_needle_lower: &str,
        scroll_y: f32,
        vp_h: f32,
        now_ms: UnixMillis,
        tz_offset: UtcOffset,
        empty_kind: EmptyViewKind,
        unseen_above: usize,
    ) {
        self.sync_empty_state(window, theme, tr, empty_kind);
        self.sync_jump_pill(window, tr, unseen_above);

        let today = local_today(now_ms, tz_offset);
        let safe_scroll_y = if scroll_y.is_finite() && scroll_y > 0.0 {
            scroll_y
        } else {
            0.0
        };

        if empty_kind != EmptyViewKind::None || engine.rows.is_empty() {
            if !self.rendered_range.is_empty() || self.list.row_count() > 0 {
                self.list.clear_content(window);
                self.rendered_range = 0..0;
                self.rendered_start_y = 0.0;
                self.rendered_end_y = 0.0;
            }
            self.last_active_sticky_date = None;
            self.window_dirty = false;
            return;
        }

        let prev_counters = news_render_counters();
        let time_changed = now_ms.as_i64() != self.last_rendered_now_ms;
        let has_any_tr = translation.has_any_state_for_locale(locale);

        let need_recompute_window = self.needs_window_recompute(
            engine,
            config.view_mode,
            selected_wire_id,
            search_needle_lower,
            safe_scroll_y,
            vp_h,
            locale,
        );

        let data_clean_ignoring_selected = !self.window_dirty
            && self.last_rendered_mode == Some(config.view_mode)
            && (self.last_rendered_vp_h - vp_h).abs() <= 0.5
            && self.last_rendered_theme_rev == self.theme_rev
            && self.last_rendered_locale == locale
            && self.last_rendered_search.as_str() == search_needle_lower
            && self.last_sticky_groups_today == Some(today)
            && self.list.row_count() == engine.rows.len()
            && engine.row_keys.len() == engine.rows.len();
        let selected_changed = self.last_rendered_selected.as_deref() != selected_wire_id;
        let data_clean_for_scroll = data_clean_ignoring_selected && !selected_changed;

        if data_clean_ignoring_selected
            && (!need_recompute_window
                || (selected_changed
                    && (self.rendered_range.start == 0 || safe_scroll_y >= self.rendered_start_y)
                    && (self.rendered_range.end >= engine.rows.len()
                        || safe_scroll_y + vp_h <= self.rendered_end_y)))
        {
            if (self.list.scroll_y() - safe_scroll_y).abs() > 0.01 {
                let _ = self.list.set_scroll_y(window, safe_scroll_y);
            }
            if self
                .list
                .sync_scroll_motion_only(window, &self.sticky_groups)
            {
                if selected_changed {
                    let prev_sel = self.last_rendered_selected.take();
                    if let Some(old_id) = prev_sel
                        && let Some(old_key) = engine.row_key_for_wire_id(old_id.as_str())
                        && let Some(slot) = self.list.slot_for_key_mut(&old_key)
                    {
                        slot.last_state_selected = Some(false);
                        slot.last_state_theme_rev = self.theme_rev;
                        window.set_state_style(slot.row_node, row_item_state_style(theme, false));
                        if let Some(b) = slot.binding.as_mut() {
                            b.selected = false;
                        }
                    }
                    let next_key = selected_wire_id.and_then(|id| engine.row_key_for_wire_id(id));
                    if let Some(k) = &next_key
                        && let Some(slot) = self.list.slot_for_key_mut(k)
                    {
                        slot.last_state_selected = Some(true);
                        slot.last_state_theme_rev = self.theme_rev;
                        window.set_state_style(slot.row_node, row_item_state_style(theme, true));
                        if let Some(b) = slot.binding.as_mut() {
                            b.selected = true;
                        }
                    }
                    self.list.set_active_key(window, next_key);
                    self.last_rendered_selected = selected_wire_id.map(SmolStr::new);
                }
                self.last_rendered_now_ms = now_ms.as_i64();
                let sticky_date = engine.sticky_day_header_at(safe_scroll_y).map(|st| st.date);
                if self.last_active_sticky_date != sticky_date {
                    if sticky_date.is_some() {
                        bump_counter(|c| c.sticky_header_rebuilds += 1);
                    }
                    self.last_active_sticky_date = sticky_date;
                }
                let mut time_updates = 0u64;
                if time_changed {
                    self.list.for_each_visible_slot_mut(|row_idx, slot| {
                        if let Some(DisplayRow::Item { wire_id }) = engine.rows.get(row_idx)
                            && let Some(item) = engine.get_by_id(wire_id.as_str())
                            && let Some(b) = slot.binding.as_mut()
                        {
                            let next_time = format_smart_time_cached(
                                item.local_date,
                                item.hms,
                                item.raw.published_at_ms,
                                now_ms,
                                today,
                                tr,
                            );
                            if b.time_text != next_time {
                                window.set_text_paint_only(slot.time_label, next_time.clone());
                                b.time_text = next_time;
                                time_updates += 1;
                            }
                        }
                    });
                }
                if time_updates == 0 && !selected_changed && self.list.stats().slot_mounts > 0 {
                    bump_counter(|c| c.motion_only_frames += 1);
                }
                let now_s = window.clock_s();
                let reduce_motion = theme.config.reduce_motion || window.reduce_motion();
                let flash_active = flashes.has_active(now_s, reduce_motion);
                if self.had_active_flashes || flash_active {
                    self.had_active_flashes = flash_active;
                    self.sync_flashes(window, theme, flashes);
                }
                return;
            }
        }

        self.sync_sticky_groups(engine, today, locale, tr);

        let sticky_date = engine.sticky_day_header_at(safe_scroll_y).map(|st| st.date);
        if self.last_active_sticky_date != sticky_date {
            if sticky_date.is_some() {
                bump_counter(|c| c.sticky_header_rebuilds += 1);
            }
            self.last_active_sticky_date = sticky_date;
        }

        let selected_key = selected_wire_id.and_then(|id| engine.row_key_for_wire_id(id));
        self.list.set_active_key(window, selected_key);

        let emit = Rc::clone(&self.emit);
        let mut bind_ctx = NewsBindContext {
            engine,
            config,
            translation,
            tr,
            locale,
            selected_wire_id,
            search_needle_lower,
            now_ms,
            today,
            time_changed,
            has_any_tr,
            theme_rev: self.theme_rev,
            binding_rev: self.binding_rev,
            badge_width_px: self.badge_width_px,
            tr_pill_width_px: self.tr_pill_width_px,
            emit: &emit,
        };

        MOUNT_SLOT_WIDTHS.with(|c| c.set((self.badge_width_px, self.tr_pill_width_px)));
        {
            let dom_overscan = if safe_scroll_y > 0.5 {
                LIST_OVERSCAN_ROWS
            } else {
                0
            };
            self.list.set_overscan(dom_overscan);
            let mut ctx = UiContext::new(window, Arc::clone(theme));
            self.prewarm_slots_if_needed(&mut ctx, vp_h);
            if (self.list.scroll_y() - safe_scroll_y).abs() > 0.01 {
                let _ = self.list.set_scroll_y(ctx.window, safe_scroll_y);
            }
            if data_clean_for_scroll && !time_changed {
                let _ = self.list.sync_scroll(
                    &mut ctx,
                    &self.sticky_groups,
                    |idx| NewsRowItem {
                        row: &engine.rows[idx],
                        shape: engine.row_shapes[idx],
                    },
                    &mut bind_ctx,
                );
            } else {
                self.list.sync_variable(
                    &mut ctx,
                    &engine.row_keys,
                    &engine.row_heights,
                    &self.sticky_groups,
                    |idx| NewsRowItem {
                        row: &engine.rows[idx],
                        shape: engine.row_shapes[idx],
                    },
                    &mut bind_ctx,
                );
                let target_clamped = clamp_f32(safe_scroll_y, 0.0, self.list.max_scroll());
                if (self.list.scroll_y() - target_clamped).abs() > 0.05 {
                    let _ = self.list.set_scroll_y(ctx.window, target_clamped);
                    let _ = self.list.sync_scroll(
                        &mut ctx,
                        &self.sticky_groups,
                        |idx| NewsRowItem {
                            row: &engine.rows[idx],
                            shape: engine.row_shapes[idx],
                        },
                        &mut bind_ctx,
                    );
                }
            }
        }

        let vis = self.list.visible_range();
        self.rendered_range = vis.clone();
        self.rendered_start_y = if vis.start == 0 || vis.is_empty() {
            0.0
        } else {
            engine.row_offsets[vis.start]
        };
        self.rendered_end_y = if vis.end >= engine.rows.len() || vis.is_empty() {
            f32::MAX
        } else {
            engine.row_offsets[vis.end - 1] + engine.row_heights[vis.end - 1]
        };

        self.window_dirty = false;
        self.last_rendered_vp_h = vp_h;
        self.last_rendered_mode = Some(config.view_mode);
        if self.last_rendered_selected.as_deref() != selected_wire_id {
            self.last_rendered_selected = selected_wire_id.map(SmolStr::new);
        }
        if self.last_rendered_search.as_str() != search_needle_lower {
            self.last_rendered_search = SmolStr::new(search_needle_lower);
        }
        self.last_rendered_theme_rev = self.theme_rev;
        self.last_rendered_locale = locale;
        self.last_rendered_now_ms = now_ms.as_i64();

        let after_counters = news_render_counters();
        if after_counters.slot_pool_rebuilds == prev_counters.slot_pool_rebuilds
            && after_counters.slot_layout_mutations == prev_counters.slot_layout_mutations
            && after_counters.slot_content_updates == prev_counters.slot_content_updates
            && self.list.stats().slot_mounts > 0
        {
            bump_counter(|c| c.motion_only_frames += 1);
        }

        let now_s = window.clock_s();
        let reduce_motion = theme.config.reduce_motion || window.reduce_motion();
        let flash_active = flashes.has_active(now_s, reduce_motion);
        if self.had_active_flashes || flash_active {
            self.had_active_flashes = flash_active;
            self.sync_flashes(window, theme, flashes);
        }
    }

    fn slot_index_for_node(&mut self, node: NodeId) -> usize {
        if let Some(pos) = self.slot_nodes.iter().position(|&n| n == node) {
            pos
        } else {
            let pos = self.slot_nodes.len();
            self.slot_nodes.push(node);
            pos
        }
    }

    fn sync_flashes(&mut self, window: &mut Window, theme: &Theme, flashes: &mut NewsFlashTracker) {
        let vis_len = self.list.visible_range().len();
        for vis_idx in 0..vis_len {
            if let Some(node) = self.list.row_node_for_visible(vis_idx) {
                let _ = self.slot_index_for_node(node);
            }
        }
        let n_slots = self.slot_nodes.len().min(MAX_SLOT_POOL);
        self.slot_wire_ids.clear();
        self.slot_wire_ids.resize(n_slots, None);
        self.slot_keys_scratch.clear();
        self.slot_keys_scratch.resize(n_slots, None);
        for vis_idx in 0..vis_len {
            if let Some(node) = self.list.row_node_for_visible(vis_idx)
                && let Some(slot_idx) = self.slot_nodes.iter().position(|&n| n == node)
                && slot_idx < n_slots
                && let Some(slot) = self.list.slot_for_visible(vis_idx)
            {
                self.slot_wire_ids[slot_idx] = slot.wire_id().cloned();
                self.slot_keys_scratch[slot_idx] = slot.active_row_key;
            }
        }
        if self.prev_slot_wire_ids.len() < n_slots {
            self.prev_slot_wire_ids.resize(n_slots, None);
        }
        let now_s = window.clock_s();
        let reduce_motion = theme.config.reduce_motion || window.reduce_motion();
        let mut visible_refs: [Option<&str>; MAX_SLOT_POOL] = [None; MAX_SLOT_POOL];
        for (i, w) in self.slot_wire_ids[..n_slots].iter().enumerate() {
            visible_refs[i] = w.as_deref();
        }
        flashes.reconcile_slots(
            &visible_refs[..n_slots],
            &self.prev_slot_wire_ids[..n_slots],
            now_s,
            reduce_motion,
            &mut self.flash_actions,
        );
        let flash_color = theme.palette.accent_soft;
        for (slot_idx, action) in self.flash_actions.iter().copied().enumerate() {
            let Some(key) = self
                .slot_keys_scratch
                .get(slot_idx)
                .and_then(Option::as_ref)
            else {
                continue;
            };
            let Some(slot) = self.list.slot_for_key_mut(key) else {
                continue;
            };
            match action {
                NewsSlotFlashAction::TriggerFresh {
                    peak_opacity,
                    duration_s,
                } => {
                    slot.flash.trigger(
                        window,
                        Some(flash_color),
                        RowFlashSpec {
                            peak_opacity,
                            rest_opacity: 0.0,
                            duration_s,
                        },
                    );
                }
                NewsSlotFlashAction::KeepRunning => {}
                NewsSlotFlashAction::TransferRemaining {
                    from_opacity,
                    remaining_s,
                } => {
                    slot.flash.trigger(
                        window,
                        Some(flash_color),
                        RowFlashSpec {
                            peak_opacity: from_opacity,
                            rest_opacity: 0.0,
                            duration_s: remaining_s,
                        },
                    );
                }
                NewsSlotFlashAction::EnsureOff => {
                    slot.flash.reset(window, 0.0);
                }
            }
        }
        self.prev_slot_wire_ids.clear();
        self.prev_slot_wire_ids
            .extend(self.slot_wire_ids.iter().cloned());
    }

    fn sync_jump_pill(&mut self, window: &mut Window, tr: &Translate, unseen_above: usize) {
        if self.last_jump_count == unseen_above {
            return;
        }
        self.last_jump_count = unseen_above;
        if unseen_above == 0 {
            self.jump_pill.hide(window);
        } else {
            let label = t!(tr, "widget.news.jump_new_items", count = unseen_above);
            self.jump_pill.show(window, label.as_str());
        }
    }

    fn sync_empty_state(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        tr: &Translate,
        empty_kind: EmptyViewKind,
    ) {
        if self.last_empty_kind == empty_kind {
            return;
        }
        self.last_empty_kind = empty_kind;
        if empty_kind == EmptyViewKind::None {
            let _ = window.set_layout_style(self.empty_wrap, ls().display_none());
            let _ = window.set_layout_style(
                self.rows_host,
                ls().relative()
                    .width_percent(1.0)
                    .flex_grow(1.0)
                    .min_height(px(0.0))
                    .overflow_hidden(),
            );
            return;
        }

        let _ = window.set_layout_style(self.rows_host, ls().display_none());
        let _ = window.set_layout_style(
            self.empty_wrap,
            col_w(0.0)
                .width_percent(1.0)
                .flex_grow(1.0)
                .align_center()
                .justify_center(),
        );
        if self.empty_state_root.take().is_some() {
            window.clear_children(self.empty_wrap);
        }
        let mut ui = UiContext::new(window, Arc::clone(theme));
        let root = match empty_kind {
            EmptyViewKind::None => return,
            EmptyViewKind::EmptyFeed => EmptyState::new(tr.text("widget.news.empty_feed"))
                .icon(Some(IconName::Empty))
                .mount(&mut ui, self.empty_wrap),
            EmptyViewKind::EmptyFiltered => EmptyState::new(tr.text("widget.news.empty_filtered"))
                .icon(Some(IconName::FilterOff))
                .mount(&mut ui, self.empty_wrap),
            EmptyViewKind::LoggedOut => {
                let sp = ui.theme.spacing;
                let col = mount_box_plain(
                    &mut ui,
                    self.empty_wrap,
                    col_w(sp.sm.0)
                        .width_percent(1.0)
                        .align_center()
                        .justify_center()
                        .padding(LogicalEdges::all(sp.lg)),
                );
                let es = EmptyState::new(tr.text("widget.news.logged_out"))
                    .icon(Some(IconName::Lock))
                    .mount(&mut ui, col);
                let _ = ui
                    .window
                    .set_layout_style(es, col_w(sp.sm.0).align_center().justify_center());
                let emit = Rc::clone(&self.emit);
                let _ = Button::new(tr.text("widget.news.view_plans"))
                    .tone(ButtonTone::Primary)
                    .size(ControlSize::Sm)
                    .mount_with(&mut ui, col, move || {
                        emit(NewsUiAction::UpgradePlans);
                    });
                col
            }
        };
        self.empty_state_root = Some(root);
    }

    pub fn format_inspector_timestamp(ts: UnixMillis, tz: UtcOffset) -> SmolStr {
        format_full_timestamp(ts, tz)
    }
}

fn measure_badge_width(shaper: &mut TextShaper, theme: &Theme, tr: &Translate) -> f32 {
    let ts = theme
        .text_style(TextRole::CompactLabel, theme.palette.text_secondary)
        .with_wrap(TextWrap::NoWrap)
        .with_overflow(TextOverflow::Clip)
        .with_max_lines(Some(1));
    let mut max_w = 0.0_f32;
    for key in [
        "widget.news.general",
        "widget.news.crypto",
        "widget.news.political",
    ] {
        let lbl = tr.text(key);
        let shaped = shaper.shape(&lbl, &[], &ts, None);
        if shaped.width.is_finite() {
            max_w = max_w.max(shaped.width);
        }
    }
    (max_w.ceil() + 12.0).max(40.0)
}

fn measure_tr_pill_width(shaper: &mut TextShaper, theme: &Theme, tr: &Translate) -> f32 {
    let ts = theme
        .text_style(TextRole::Meta, theme.palette.accent)
        .with_wrap(TextWrap::NoWrap)
        .with_overflow(TextOverflow::Clip)
        .with_max_lines(Some(1));
    let mut max_w = 0.0_f32;
    for key in [
        "widget.news.translate_original_badge",
        "widget.news.translate_show_translated",
        "widget.news.translate_pending",
        "widget.news.translate_failed",
    ] {
        let lbl = tr.text(key);
        let shaped = shaper.shape(&lbl, &[], &ts, None);
        if shaped.width.is_finite() {
            max_w = max_w.max(shaped.width);
        }
    }
    (max_w.ceil() + 8.0).max(24.0)
}

use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
    sync::Arc,
};

use data_core::time::UnixMillis;
use i18n::{locale::Locale, t, translate::Translate};
use kytrix_model::domains::NewsKind;
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{
    animation::{Easing, PropertyKind, RepeatMode, TransitionCurve},
    app::{LocalLayer, Window},
    color::Color,
    controls::{
        button::{Button, ButtonHandle, ButtonStyle, ButtonTone},
        input::{SearchInput, SearchInputHandle},
        menu::{ContextMenu, MenuEntry, MenuHandle, MenuItem},
        navigation::ScrollArea,
        overlay::{Popover, PopoverHandle},
        scrollbar::{OverlayScrollbar, OverlayScrollbarHandle},
        toggle::{
            CheckState, Checkbox, CheckboxHandle, RadioGroup, RadioGroupHandle, RadioOption,
            Switch, SwitchHandle,
        },
    },
    event::{KeyCode, PointerButton},
    interaction::{EventPhase, PopupAlign, PopupId, PopupSide, Propagation, RoutedEvent},
    kit::{
        context::UiContext,
        icon::IconName,
        surface::{EmptyState, Separator},
    },
    math::{LogicalEdges, LogicalPoint, LogicalPx, clamp_f32, px},
    style::{
        Cursor, InheritValue, InheritedPatch, LayoutStyle, NodeStateStyle, StateStyleTarget,
        VisualStyle,
    },
    text::shaper::{TextAlign, TextContent, TextOverflow, TextShaper, TextStyle, TextWrap},
    theme::{ControlSize, TextRole, Theme, blend_over},
    tree::{FocusPolicy, NodeId, ScrollAxes},
};
use widget::header::mount_trailing_header;

use crate::{
    clock::{
        LocalDate, format_day_header, format_full_timestamp, format_smart_time_cached, local_today,
    },
    config::{NewsConfig, NewsViewMode},
    engine::{
        DisplayRow, ExactHeightKey, IndexedNewsItem, NewsEngine, RowSlotKey, locale_hash,
        quantize_width_px,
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
    translation::{NewsTranslationController, TranslatedNews, TranslationEntryRef},
};

const MAX_SLOT_POOL: usize = 40;
const PARK_OFFSCREEN_Y: f32 = -10_000.0;
const HEADLINES_V_GAP_PX: f32 = 5.0;
const SHORT_VIEWPORT_POPOVER_THRESHOLD_PX: f32 = 340.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NewsRenderCounters {
    pub header_rebuilds: u64,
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
            header_rebuilds: 0,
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

fn bump_counter(f: impl FnOnce(&mut NewsRenderCounters)) {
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
    ToggleSettingsPopover,
    SettingsPopoverDismissed(PopupId),
    ViewModeChanged(NewsViewMode),
    ToggleCategoryFlag(NewsKind),
    ToggleSoundEnabled,
    ToggleToastEnabled,
    ToggleAutoTranslate,
    SelectRow(SmolStr),
    OpenRowDetail(SmolStr),
    ToggleRowTranslation(SmolStr),
    CopyRow(SmolStr),
    JumpToNew,
    ScrollTo(f32),
    ScrollDelta(f32),
    KeyArrowUp,
    KeyArrowDown,
    KeyEnter,
    KeyEscape,
    FocusSearch,
    ContextMenu { wire_id: SmolStr, pos: LogicalPoint },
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

struct HeaderControlsDom {
    search_wrap: NodeId,
    search_input: SearchInputHandle,
    settings_btn: ButtonHandle,
}

impl HeaderControlsDom {
    fn mount(
        ui: &mut UiContext<'_>,
        header_slot: NodeId,
        tr: &Translate,
        emit: &Rc<dyn Fn(NewsUiAction)>,
    ) -> Self {
        bump_counter(|c| c.header_rebuilds += 1);
        let slot = mount_trailing_header(ui, header_slot);
        let search_wrap = mount_box_plain(
            ui,
            slot,
            ls().row()
                .align_center()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_width(px(48.0))
                .max_size(px(260.0), ControlSize::Xs.height())
                .overflow_hidden(),
        );
        let emit_search = Rc::clone(emit);
        let search_input = SearchInput::new("")
            .size(ControlSize::Xs)
            .placeholder(tr.text("widget.news.search_placeholder"))
            .a11y_label(tr.text("widget.news.search_placeholder"))
            .mount_with(
                ui,
                search_wrap,
                move |next| emit_search(NewsUiAction::SearchChanged(next)),
                |_| {},
            );

        let emit_esc = Rc::clone(emit);
        let esc_handler = Rc::new(move |ev: &RoutedEvent| -> Propagation {
            if let RoutedEvent::KeyDown {
                key: KeyCode::Escape,
                modifiers,
                ..
            } = ev
                && modifiers.is_empty()
            {
                emit_esc(NewsUiAction::KeyEscape);
                return Propagation::Stop;
            }
            Propagation::Continue
        });
        let esc_t = Rc::clone(&esc_handler);
        ui.window
            .on_event(search_input.root(), EventPhase::Target, move |ev, _| {
                esc_t(&ev.event)
            });
        ui.window
            .on_event(search_input.root(), EventPhase::Bubble, move |ev, _| {
                esc_handler(&ev.event)
            });

        let emit_cfg = Rc::clone(emit);
        let settings_btn = Button::icon(IconName::Faders, tr.text("widget.news.settings"))
            .size(ControlSize::Xs)
            .style(ButtonStyle::Surface)
            .tone(ButtonTone::Default)
            .tooltip(tr.text("widget.news.settings"))
            .mount_with(ui, slot, move || {
                emit_cfg(NewsUiAction::ToggleSettingsPopover);
            });
        ui.window
            .set_a11y_expanded(settings_btn.root(), Some(false));

        Self {
            search_wrap,
            search_input,
            settings_btn,
        }
    }

    fn sync_header(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        tr: &Translate,
        search_query: &str,
        settings_open: bool,
        has_custom_filter: bool,
        locale_changed: bool,
    ) {
        if self.search_input.value(window) != search_query {
            self.search_input.set_value(window, search_query, false);
        }
        let active = settings_open || has_custom_filter;
        self.settings_btn.set_active(window, active, theme);
        window.set_a11y_expanded(self.settings_btn.root(), Some(settings_open));
        if locale_changed {
            let lbl = tr.text("widget.news.settings");
            window.set_a11y_label(self.settings_btn.root(), lbl.clone());
            window.set_tooltip(self.settings_btn.root(), Some(lbl));
            window.set_a11y_label(
                self.search_input.text_node(),
                tr.text("widget.news.search_placeholder"),
            );
        }
        let _ = self.search_wrap;
    }
}

struct SettingsPopoverDom {
    handle: PopoverHandle,
    view_mode_radio: RadioGroupHandle,
    cat_general: CheckboxHandle,
    cat_crypto: CheckboxHandle,
    cat_political: CheckboxHandle,
    sound_switch: SwitchHandle,
    toast_switch: SwitchHandle,
    auto_translate_switch: SwitchHandle,
    dismissed: Rc<Cell<bool>>,
}

impl SettingsPopoverDom {
    fn open(
        ui: &mut UiContext<'_>,
        anchor: NodeId,
        tr: &Translate,
        config: &NewsConfig,
        emit: &Rc<dyn Fn(NewsUiAction)>,
    ) -> Self {
        bump_counter(|c| c.popover_rebuilds += 1);
        let dismissed = Rc::new(Cell::new(false));
        let dismissed_cb = Rc::clone(&dismissed);
        let emit_weak: Weak<dyn Fn(NewsUiAction)> = Rc::downgrade(emit);
        let vp_h = ui.window.viewport().height.0;
        let max_h = (vp_h - 16.0).max(160.0);

        let mut view_mode_radio_slot: Option<RadioGroupHandle> = None;
        let mut cat_general_slot: Option<CheckboxHandle> = None;
        let mut cat_crypto_slot: Option<CheckboxHandle> = None;
        let mut cat_political_slot: Option<CheckboxHandle> = None;
        let mut sound_switch_slot: Option<SwitchHandle> = None;
        let mut toast_switch_slot: Option<SwitchHandle> = None;
        let mut auto_translate_slot: Option<SwitchHandle> = None;

        let handle = Popover::new()
            .side(PopupSide::Bottom)
            .align(PopupAlign::End)
            .width(px(248.0))
            .max_height(px(max_h))
            .a11y_label(tr.text("widget.news.settings"))
            .open_anchored(
                ui,
                anchor,
                |ctx, panel| {
                    let p = ctx.theme.palette;
                    let sp = ctx.theme.spacing;
                    let body_parent = if vp_h < SHORT_VIEWPORT_POPOVER_THRESHOLD_PX {
                        let sa = ScrollArea::new()
                            .axes(ScrollAxes::Vertical)
                            .layout(
                                ls().width_percent(1.0)
                                    .max_size(px(248.0), px(max_h - 16.0)),
                            )
                            .mount(ctx, panel);
                        mount_box_plain(ctx, sa.viewport(), col_w(sp.sm.0))
                    } else {
                        panel
                    };

                    ctx.mount_text(
                        body_parent,
                        tr.text("widget.news.view_mode_label"),
                        TextRole::Meta,
                        p.text_muted,
                        ls(),
                    );
                    let selected_mode = match config.view_mode {
                        NewsViewMode::Headlines => 0,
                        NewsViewMode::Feed => 1,
                    };
                    let emit_vm = Rc::clone(emit);
                    let radio = RadioGroup::new(
                        vec![
                            RadioOption::new("headlines", tr.text("widget.news.view_headlines")),
                            RadioOption::new("feed", tr.text("widget.news.view_feed")),
                        ],
                        Some(selected_mode),
                    )
                    .size(ControlSize::Xs)
                    .a11y_label(tr.text("widget.news.view_mode_label"))
                    .mount_with(ctx, body_parent, move |idx| {
                        let mode = if idx == 0 {
                            NewsViewMode::Headlines
                        } else {
                            NewsViewMode::Feed
                        };
                        emit_vm(NewsUiAction::ViewModeChanged(mode));
                    });
                    view_mode_radio_slot = Some(radio);

                    Separator::horizontal().mount(ctx, body_parent);

                    ctx.mount_text(
                        body_parent,
                        tr.text("widget.news.categories_label"),
                        TextRole::Meta,
                        p.text_muted,
                        ls(),
                    );
                    let emit_g = Rc::clone(emit);
                    let cg = Checkbox::new(
                        tr.text("widget.news.general"),
                        check_state(config.categories.contains(NewsKind::General)),
                    )
                    .size(ControlSize::Xs)
                    .mount_with(ctx, body_parent, move || {
                        emit_g(NewsUiAction::ToggleCategoryFlag(NewsKind::General));
                    });
                    cat_general_slot = Some(cg);

                    let emit_c = Rc::clone(emit);
                    let cc = Checkbox::new(
                        tr.text("widget.news.crypto"),
                        check_state(config.categories.contains(NewsKind::Crypto)),
                    )
                    .size(ControlSize::Xs)
                    .mount_with(ctx, body_parent, move || {
                        emit_c(NewsUiAction::ToggleCategoryFlag(NewsKind::Crypto));
                    });
                    cat_crypto_slot = Some(cc);

                    let emit_p = Rc::clone(emit);
                    let cp = Checkbox::new(
                        tr.text("widget.news.political"),
                        check_state(config.categories.contains(NewsKind::Political)),
                    )
                    .size(ControlSize::Xs)
                    .mount_with(ctx, body_parent, move || {
                        emit_p(NewsUiAction::ToggleCategoryFlag(NewsKind::Political));
                    });
                    cat_political_slot = Some(cp);

                    Separator::horizontal().mount(ctx, body_parent);

                    ctx.mount_text(
                        body_parent,
                        tr.text("widget.news.alerts_label"),
                        TextRole::Meta,
                        p.text_muted,
                        ls(),
                    );
                    let emit_snd = Rc::clone(emit);
                    let snd = Switch::new(config.alerts.sound_enabled)
                        .label(tr.text("widget.news.sound_enabled"))
                        .size(ControlSize::Xs)
                        .mount_with(ctx, body_parent, move || {
                            emit_snd(NewsUiAction::ToggleSoundEnabled);
                        });
                    sound_switch_slot = Some(snd);

                    let emit_tst = Rc::clone(emit);
                    let tst = Switch::new(config.alerts.toast_enabled)
                        .label(tr.text("widget.news.toast_enabled"))
                        .size(ControlSize::Xs)
                        .mount_with(ctx, body_parent, move || {
                            emit_tst(NewsUiAction::ToggleToastEnabled);
                        });
                    toast_switch_slot = Some(tst);

                    Separator::horizontal().mount(ctx, body_parent);

                    ctx.mount_text(
                        body_parent,
                        tr.text("widget.news.translation_label"),
                        TextRole::Meta,
                        p.text_muted,
                        ls(),
                    );
                    let emit_tr = Rc::clone(emit);
                    let atr = Switch::new(config.auto_translate)
                        .label(tr.text("widget.news.auto_translate"))
                        .size(ControlSize::Xs)
                        .mount_with(ctx, body_parent, move || {
                            emit_tr(NewsUiAction::ToggleAutoTranslate);
                        });
                    auto_translate_slot = Some(atr);
                },
                Some(Box::new(move |pid, _win| {
                    dismissed_cb.set(true);
                    if let Some(cb) = emit_weak.upgrade() {
                        cb(NewsUiAction::SettingsPopoverDismissed(pid));
                    }
                })),
            );

        Self {
            handle,
            view_mode_radio: view_mode_radio_slot.expect("view mode radio"),
            cat_general: cat_general_slot.expect("general checkbox"),
            cat_crypto: cat_crypto_slot.expect("crypto checkbox"),
            cat_political: cat_political_slot.expect("political checkbox"),
            sound_switch: sound_switch_slot.expect("sound switch"),
            toast_switch: toast_switch_slot.expect("toast switch"),
            auto_translate_switch: auto_translate_slot.expect("auto translate switch"),
            dismissed,
        }
    }

    fn sync(&mut self, window: &mut Window, theme: &Theme, config: &NewsConfig) {
        let mode_idx = match config.view_mode {
            NewsViewMode::Headlines => 0,
            NewsViewMode::Feed => 1,
        };
        self.view_mode_radio
            .set_selected(window, Some(mode_idx), theme);
        self.cat_general.set_state(
            window,
            check_state(config.categories.contains(NewsKind::General)),
            theme,
        );
        self.cat_crypto.set_state(
            window,
            check_state(config.categories.contains(NewsKind::Crypto)),
            theme,
        );
        self.cat_political.set_state(
            window,
            check_state(config.categories.contains(NewsKind::Political)),
            theme,
        );
        self.sound_switch
            .set_checked(window, config.alerts.sound_enabled, theme);
        self.toast_switch
            .set_checked(window, config.alerts.toast_enabled, theme);
        self.auto_translate_switch
            .set_checked(window, config.auto_translate, theme);
    }

    fn close(self, window: &mut Window) {
        if !self.dismissed.get() {
            window.dismiss_overlay(self.handle.id());
        }
    }
}

fn check_state(checked: bool) -> CheckState {
    if checked {
        CheckState::Checked
    } else {
        CheckState::Unchecked
    }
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
}

struct FeedRowSlot {
    root: NodeId,
    flash_overlay: NodeId,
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
    is_day_header_mode: bool,
    last_mode_day: Option<bool>,
    last_state_selected: Option<bool>,
    last_state_theme_rev: u64,
    active_row_key: Option<RowSlotKey>,
    binding: Option<SlotBinding>,
    bound_wire_id: Rc<RefCell<Option<SmolStr>>>,
    last_top_y: f32,
    parked: bool,
}

impl FeedRowSlot {
    fn mount(
        ui: &mut UiContext<'_>,
        parent: NodeId,
        badge_width_px: f32,
        tr_pill_width_px: f32,
        emit: &Rc<dyn Fn(NewsUiAction)>,
    ) -> Self {
        let p = ui.theme.palette;
        let bound_wire_id: Rc<RefCell<Option<SmolStr>>> = Rc::new(RefCell::new(None));

        let root = ui.mount_box(
            parent,
            ls().column_reverse()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .width_percent(1.0)
                .height(px(HEADLINES_ITEM_HEIGHT_PX))
                .overflow_hidden(),
            VisualStyle::default().with_opacity(0.0),
        );
        set_pointer_transparent(ui.window, root, true);
        ui.window
            .set_motion_scalar(root, PropertyKind::TranslateY, PARK_OFFSCREEN_Y);

        let flash_overlay = ui.mount_box(
            root,
            ls().absolute().inset_all(px(0.0)),
            VisualStyle::default()
                .with_background(p.accent_soft)
                .with_opacity(0.0),
        );
        set_pointer_transparent(ui.window, flash_overlay, true);

        let day_header_wrap = ui.mount_box(
            root,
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
            root,
            ls().width_percent(1.0)
                .height(px(ROW_DIVIDER_PX))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(p.divider),
        );
        set_pointer_transparent(ui.window, row_divider, true);

        let item_wrap = ui.mount_box(
            root,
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
                .height(px(BADGE_HEIGHT_PX))
                .overflow_hidden(),
        );
        set_pointer_transparent(ui.window, headline_row, true);

        let category_badge = ui.mount_box(
            headline_row,
            row_c(0.0)
                .justify_center()
                .width(px(badge_width_px))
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
                .height(px(META_ROW_HEIGHT_PX))
                .overflow_hidden(),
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
                .width(px(tr_pill_width_px))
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

        let wid_root = Rc::clone(&bound_wire_id);
        let emit_root = Rc::clone(emit);
        let root_handler = Rc::new(move |event: &RoutedEvent| -> Propagation {
            let Some(wid) = wid_root.borrow().clone() else {
                return Propagation::Continue;
            };
            if is_activate(event) {
                emit_root(NewsUiAction::OpenRowDetail(wid));
                return Propagation::Stop;
            }
            if let RoutedEvent::PointerDown {
                button: PointerButton::Secondary,
                position,
                ..
            } = *event
            {
                emit_root(NewsUiAction::ContextMenu {
                    wire_id: wid,
                    pos: position,
                });
                return Propagation::Stop;
            }
            Propagation::Continue
        });
        let rh_t = Rc::clone(&root_handler);
        ui.window
            .on_event(root, EventPhase::Target, move |ev, _| rh_t(&ev.event));
        ui.window.on_event(root, EventPhase::Bubble, move |ev, _| {
            root_handler(&ev.event)
        });

        let wid_tr = Rc::clone(&bound_wire_id);
        let emit_tr = Rc::clone(emit);
        ui.window
            .on_event(tr_toggle_btn, EventPhase::Target, move |ev, _| {
                if is_activate(&ev.event)
                    && let Some(wid) = wid_tr.borrow().clone()
                {
                    emit_tr(NewsUiAction::ToggleRowTranslation(wid));
                    return Propagation::Stop;
                }
                Propagation::Continue
            });

        Self {
            root,
            flash_overlay,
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
            is_day_header_mode: false,
            last_mode_day: None,
            last_state_selected: None,
            last_state_theme_rev: 0,
            active_row_key: None,
            binding: None,
            bound_wire_id,
            last_top_y: PARK_OFFSCREEN_Y,
            parked: true,
        }
    }

    fn park(&mut self, window: &mut Window) {
        if self.parked {
            return;
        }
        self.parked = true;
        self.active_row_key = None;
        *self.bound_wire_id.borrow_mut() = None;
        self.last_top_y = PARK_OFFSCREEN_Y;
        window.set_motion_scalar(self.root, PropertyKind::TranslateY, PARK_OFFSCREEN_Y);
        window.set_motion_scalar(self.flash_overlay, PropertyKind::Opacity, 0.0);
        let _ = window.set_visual_style(self.root, VisualStyle::default().with_opacity(0.0));
        set_pointer_transparent(window, self.root, true);
        set_pointer_transparent(window, self.tr_toggle_btn, true);
    }

    fn set_top_y(&mut self, window: &mut Window, top_y: f32) {
        if (self.last_top_y - top_y).abs() > 0.05 {
            self.last_top_y = top_y;
            window.set_motion_scalar(self.root, PropertyKind::TranslateY, top_y);
        }
    }

    fn apply_badge_width(&self, window: &mut Window, badge_width_px: f32) {
        let _ = window.set_layout_style(
            self.category_badge,
            row_c(0.0)
                .justify_center()
                .width(px(badge_width_px))
                .height(px(BADGE_HEIGHT_PX))
                .flex_shrink(0.0),
        );
    }

    fn apply_tr_pill_width(&self, window: &mut Window, tr_pill_width_px: f32) {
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

    fn apply_shape(
        &mut self,
        window: &mut Window,
        shape: RowShapeKey,
        total_h: f32,
        theme: &Theme,
    ) {
        let prev = self.current_shape;
        if prev == Some(shape) {
            return;
        }
        bump_counter(|c| c.slot_layout_mutations += 1);
        self.current_shape = Some(shape);
        let p = theme.palette;
        match shape {
            RowShapeKey::DayHeader => {
                let _ = window.set_layout_style(
                    self.root,
                    ls().column_reverse()
                        .absolute()
                        .inset_xy(px(0.0), px(0.0))
                        .width_percent(1.0)
                        .height(px(DAY_HEADER_HEIGHT_PX))
                        .overflow_hidden(),
                );
            }
            RowShapeKey::HeadlinesItem => {
                let _ = window.set_layout_style(
                    self.root,
                    ls().column_reverse()
                        .absolute()
                        .inset_xy(px(0.0), px(0.0))
                        .width_percent(1.0)
                        .height(px(HEADLINES_ITEM_HEIGHT_PX))
                        .overflow_hidden(),
                );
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
                        .height(px(BADGE_HEIGHT_PX))
                        .overflow_hidden(),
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
                let _ = window.set_layout_style(
                    self.root,
                    ls().column_reverse()
                        .absolute()
                        .inset_xy(px(0.0), px(0.0))
                        .width_percent(1.0)
                        .height(px(total_h))
                        .overflow_hidden(),
                );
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
                            .height(px(primary_h))
                            .overflow_hidden(),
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

    fn sync_theme_styles(&self, window: &mut Window, theme: &Theme) {
        let p = theme.palette;
        let _ = window.set_visual_style(
            self.flash_overlay,
            VisualStyle::default().with_background(p.accent_soft),
        );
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
        let _ = (self.meta_row, self.badge_unused_guard());
    }

    fn badge_unused_guard(&self) {}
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
    header: HeaderControlsDom,
    body_root: NodeId,
    feed_pane: NodeId,
    rows_viewport: NodeId,
    rows_layer: NodeId,
    sticky_root: NodeId,
    sticky_text: NodeId,
    scrollbar: OverlayScrollbarHandle,
    jump_pill_wrap: NodeId,
    jump_pill: ButtonHandle,
    empty_wrap: NodeId,
    empty_state_root: Option<NodeId>,
    dock_divider: NodeId,
    inspector_slot: NodeId,
    docked_inspector: Option<NewsInspectorBodyDom>,
    modal_inspector: Option<NewsModalInspectorDom>,
    settings_popover: Option<SettingsPopoverDom>,
    context_menu: Option<MenuHandle>,
    slots: Vec<FeedRowSlot>,
    slot_wire_ids: Vec<Option<SmolStr>>,
    prev_slot_wire_ids: Vec<Option<SmolStr>>,
    flash_actions: Vec<NewsSlotFlashAction>,
    active_pairs_scratch: Vec<(usize, usize)>,
    rendered_pairs: Vec<(usize, usize)>,
    rendered_range: std::ops::Range<usize>,
    rendered_start_y: f32,
    rendered_end_y: f32,
    window_dirty: bool,
    had_active_flashes: bool,
    last_rendered_vp_h: f32,
    last_rendered_mode: Option<NewsViewMode>,
    last_rendered_scroll_gt_zero: bool,
    last_rendered_selected: Option<SmolStr>,
    last_rendered_search: SmolStr,
    last_rendered_theme_rev: u64,
    last_rendered_locale: Locale,
    last_rendered_now_ms: i64,
    shaper: TextShaper,
    badge_width_px: f32,
    tr_pill_width_px: f32,
    theme_rev: u64,
    last_sticky_visible: bool,
    last_sticky_text: Option<SmolStr>,
    last_sticky_key: Option<(LocalDate, LocalDate, usize, Locale)>,
    last_sticky_push_y: f32,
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
        locale: Locale,
        tr: &Translate,
        emit: impl Fn(NewsUiAction) + 'static,
    ) -> Self {
        let emit: Rc<dyn Fn(NewsUiAction)> = Rc::new(emit);
        let p = ui.theme.palette;
        let sp = ui.theme.spacing;
        let header = HeaderControlsDom::mount(ui, header_slot, tr, &emit);

        let body_root = mount_box_plain(
            ui,
            body_host,
            ls().row().width_percent(1.0).height_percent(1.0),
        );
        ui.window.set_focus_policy(body_root, FocusPolicy::TabStop);

        let feed_pane = mount_box_plain(
            ui,
            body_root,
            col_w(0.0)
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_width(px(0.0))
                .height_percent(1.0),
        );

        let rows_viewport = mount_box_plain(
            ui,
            feed_pane,
            ls().relative()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_height(px(0.0))
                .overflow_hidden(),
        );

        let rows_layer = mount_box_plain(
            ui,
            rows_viewport,
            ls().absolute()
                .inset_xy(px(0.0), px(0.0))
                .width_percent(1.0)
                .height(px(0.0)),
        );

        let sticky_bg = blend_over(p.glass_panel, p.canvas);
        let sticky_root = ui.mount_box(
            rows_viewport,
            ls().absolute()
                .inset_xy(px(0.0), px(0.0))
                .width_percent(1.0)
                .height(px(DAY_HEADER_HEIGHT_PX))
                .row()
                .align_center()
                .padding(LogicalEdges::xy(px(ROW_PAD_X_PX), px(0.0))),
            VisualStyle::default()
                .with_background(sticky_bg)
                .with_opacity(0.0),
        );
        ui.window.set_local_layer(sticky_root, LocalLayer::Raised);
        set_pointer_transparent(ui.window, sticky_root, true);
        ui.window
            .set_motion_scalar(sticky_root, PropertyKind::TranslateY, PARK_OFFSCREEN_Y);

        let mut st_tc = TextContent::plain(SmolStr::new_static(""));
        st_tc.style_override = Some(
            ui.theme
                .text_style(TextRole::CompactLabel, p.text_primary)
                .with_wrap(TextWrap::NoWrap)
                .with_overflow(TextOverflow::Ellipsis)
                .with_max_lines(Some(1)),
        );
        let sticky_text = mount_text_content(
            ui,
            sticky_root,
            st_tc,
            ls().flex_grow(1.0).min_width(px(0.0)),
        );
        set_pointer_transparent(ui.window, sticky_text, true);

        let emit_sb = Rc::clone(&emit);
        let scrollbar = OverlayScrollbar::vertical().mount(ui, rows_viewport, move |offset| {
            emit_sb(NewsUiAction::ScrollTo(offset))
        });

        let jump_pill_wrap = mount_box_plain(
            ui,
            rows_viewport,
            ls().absolute()
                .inset_xy(px(0.0), px(0.0))
                .width_percent(1.0)
                .height_percent(1.0)
                .column()
                .justify_end()
                .align_center()
                .padding(LogicalEdges::all(sp.md))
                .display_none(),
        );
        set_pointer_transparent(ui.window, jump_pill_wrap, true);

        let emit_jmp = Rc::clone(&emit);
        let jump_pill = Button::new("")
            .tone(ButtonTone::Primary)
            .size(ControlSize::Xs)
            .leading_icon(IconName::ArrowUp)
            .mount_with(ui, jump_pill_wrap, move || {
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
            body_root,
            ls().display_none(),
            VisualStyle::default().with_background(p.divider),
        );
        let inspector_slot = mount_box_plain(ui, body_root, ls().display_none());

        let emit_scroll = Rc::clone(&emit);
        ui.window
            .on_event(rows_viewport, EventPhase::Bubble, move |ev, _| {
                if let RoutedEvent::Scroll { delta_y, .. } = ev.event
                    && delta_y.is_finite()
                    && delta_y.abs() > 0.0
                {
                    emit_scroll(NewsUiAction::ScrollDelta(delta_y));
                    return Propagation::Stop;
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
            header,
            body_root,
            feed_pane,
            rows_viewport,
            rows_layer,
            sticky_root,
            sticky_text,
            scrollbar,
            jump_pill_wrap,
            jump_pill,
            empty_wrap,
            empty_state_root: None,
            dock_divider,
            inspector_slot,
            docked_inspector: None,
            modal_inspector: None,
            settings_popover: None,
            context_menu: None,
            slots: Vec::new(),
            slot_wire_ids: Vec::new(),
            prev_slot_wire_ids: Vec::new(),
            flash_actions: Vec::new(),
            active_pairs_scratch: Vec::new(),
            rendered_pairs: Vec::new(),
            rendered_range: 0..0,
            rendered_start_y: 0.0,
            rendered_end_y: 0.0,
            window_dirty: true,
            had_active_flashes: false,
            last_rendered_vp_h: -1.0,
            last_rendered_mode: None,
            last_rendered_scroll_gt_zero: false,
            last_rendered_selected: None,
            last_rendered_search: SmolStr::new_static(""),
            last_rendered_theme_rev: 0,
            last_rendered_locale: locale,
            last_rendered_now_ms: i64::MIN,
            shaper,
            badge_width_px,
            tr_pill_width_px,
            theme_rev: 1,
            last_sticky_visible: false,
            last_sticky_text: None,
            last_sticky_key: None,
            last_sticky_push_y: PARK_OFFSCREEN_Y,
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
        self.rows_viewport
    }

    pub fn rows_layer(&self) -> NodeId {
        self.rows_layer
    }

    pub fn jump_pill_node(&self) -> NodeId {
        self.jump_pill.root()
    }

    pub fn sticky_header_node(&self) -> NodeId {
        self.sticky_root
    }

    pub fn dock_divider_node(&self) -> NodeId {
        self.dock_divider
    }

    pub fn inspector_slot_node(&self) -> NodeId {
        self.inspector_slot
    }

    pub fn header_search_node(&self) -> NodeId {
        self.header.search_input.text_node()
    }

    pub fn header_search_root(&self) -> NodeId {
        self.header.search_input.root()
    }

    pub fn settings_trigger_node(&self) -> NodeId {
        self.header.settings_btn.root()
    }

    pub fn settings_popover_panel(&self) -> Option<NodeId> {
        self.settings_popover.as_ref().map(|p| p.handle.panel())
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
        self.slots.len()
    }

    pub fn row_slot_root(&self, idx: usize) -> Option<NodeId> {
        self.slots.get(idx).map(|s| s.root)
    }

    pub fn row_slot_key(&self, idx: usize) -> Option<RowSlotKey> {
        self.slots.get(idx).and_then(|s| s.active_row_key.clone())
    }

    pub fn row_slot_wire_id(&self, idx: usize) -> Option<SmolStr> {
        self.slots.get(idx).and_then(|s| {
            if s.parked {
                None
            } else {
                s.binding.as_ref().and_then(|b| b.wire_id.clone())
            }
        })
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
        let sz = window.node_screen_rect(self.rows_viewport).size;
        (sz.width.0, sz.height.0)
    }

    pub fn close_all_overlays(&mut self, window: &mut Window) {
        self.close_settings_popover(window);
        self.close_context_menu(window);
        if let Some(modal) = self.modal_inspector.take() {
            modal.close(window);
        }
    }

    pub fn mark_window_dirty(&mut self) {
        self.window_dirty = true;
    }

    pub fn invalidate_slot_bindings(&mut self) {
        for slot in &mut self.slots {
            slot.active_row_key = None;
            slot.binding = None;
            slot.last_mode_day = None;
            slot.last_state_selected = None;
        }
        self.window_dirty = true;
        self.last_sticky_text = None;
        self.last_sticky_key = None;
        self.last_empty_kind = EmptyViewKind::None;
    }

    pub fn focus_search(&self, window: &mut Window) -> bool {
        self.header.search_input.focus(window)
    }

    pub fn focus_body(&self, window: &mut Window) -> bool {
        window.focus_node(self.body_root, false)
    }

    pub fn is_search_focused(&self, window: &Window) -> bool {
        window.focused_node() == Some(self.header.search_input.text_node())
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
        let sticky_bg = blend_over(p.glass_panel, p.canvas);
        let _ = window.set_visual_style(
            self.sticky_root,
            VisualStyle::default()
                .with_background(sticky_bg)
                .with_opacity(if self.last_sticky_visible { 1.0 } else { 0.0 }),
        );
        if let Some(mut tc) = window.text_content(self.sticky_text).cloned() {
            tc.style_override = Some(
                theme
                    .text_style(TextRole::CompactLabel, p.text_primary)
                    .with_wrap(TextWrap::NoWrap)
                    .with_overflow(TextOverflow::Ellipsis)
                    .with_max_lines(Some(1)),
            );
            tc.version = tc.version.wrapping_add(1);
            window.set_text_content_paint_only(self.sticky_text, tc);
        }
        let _ = window.set_visual_style(
            self.dock_divider,
            VisualStyle::default().with_background(p.divider),
        );
        self.scrollbar.sync_theme(window, theme);

        for slot in &mut self.slots {
            slot.sync_theme_styles(window, theme);
            if (self.badge_width_px - prev_badge_w).abs() > 0.1 {
                slot.apply_badge_width(window, self.badge_width_px);
            }
            if (self.tr_pill_width_px - prev_tr_pill_w).abs() > 0.1 {
                slot.apply_tr_pill_width(window, self.tr_pill_width_px);
            }
        }
        if let Some(insp) = &self.docked_inspector {
            insp.sync_theme(window, theme);
        }
        if let Some(modal) = &self.modal_inspector {
            modal.sync_theme(window, theme);
        }
        self.last_empty_kind = EmptyViewKind::None;
        self.last_sticky_key = None;
        self.window_dirty = true;
        locale_changed || (self.badge_width_px - prev_badge_w).abs() > 0.1
    }

    pub fn sync_header(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        tr: &Translate,
        search_query: &str,
        has_custom_filter: bool,
        locale_changed: bool,
    ) {
        let settings_open = self.settings_popover.is_some();
        self.header.sync_header(
            window,
            theme,
            tr,
            search_query,
            settings_open,
            has_custom_filter,
            locale_changed,
        );
    }

    pub fn toggle_settings_popover(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        tr: &Translate,
        config: &NewsConfig,
    ) {
        if let Some(pop) = self.settings_popover.take() {
            pop.close(window);
            return;
        }
        let mut ui = UiContext::new(window, Arc::clone(theme));
        let pop = SettingsPopoverDom::open(
            &mut ui,
            self.header.settings_btn.root(),
            tr,
            config,
            &self.emit,
        );
        self.settings_popover = Some(pop);
    }

    pub fn close_settings_popover(&mut self, window: &mut Window) {
        if let Some(pop) = self.settings_popover.take() {
            pop.close(window);
        }
    }

    pub fn on_settings_popover_dismissed(&mut self, pid: PopupId) {
        if self
            .settings_popover
            .as_ref()
            .is_some_and(|p| p.handle.id() == pid)
        {
            self.settings_popover = None;
        }
    }

    pub fn sync_settings_popover(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        config: &NewsConfig,
    ) {
        if let Some(pop) = &mut self.settings_popover {
            if pop.dismissed.get() || !window.is_alive(pop.handle.panel()) {
                self.settings_popover = None;
                return;
            }
            pop.sync(window, theme, config);
        }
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
        let approx_range = engine.visible_window(*scroll_y, vp_h, OVERSCAN_ROWS);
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
        let scroll_gt_zero = scroll_y > 0.5;
        self.window_dirty
            || (engine.rows.is_empty() != self.rendered_range.is_empty())
            || self.rendered_range.end > engine.rows.len()
            || self.last_rendered_mode != Some(view_mode)
            || (self.last_rendered_vp_h - vp_h).abs() > 0.5
            || self.last_rendered_theme_rev != self.theme_rev
            || self.last_rendered_locale != locale
            || self.last_rendered_selected.as_deref() != selected_wire_id
            || self.last_rendered_search.as_str() != search_needle_lower
            || (!self.last_rendered_scroll_gt_zero && scroll_gt_zero)
            || (self.rendered_range.start > 0 && scroll_y < self.rendered_start_y)
            || (self.rendered_range.end < engine.rows.len()
                && scroll_y + vp_h > self.rendered_end_y)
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

        let p = theme.palette;
        let today = local_today(now_ms, tz_offset);

        self.scrollbar.sync(
            window,
            vp_h.max(0.0),
            engine.total_height.max(0.0),
            scroll_y,
        );
        self.sync_sticky_header(window, tr, engine, scroll_y, today);

        if !engine.rows.is_empty() {
            let needed_pool = ((vp_h.max(200.0) / HEADLINES_ITEM_HEIGHT_PX).ceil() as usize
                + OVERSCAN_ROWS * 2
                + 4)
            .clamp(16, MAX_SLOT_POOL);
            while self.slots.len() < needed_pool {
                bump_counter(|c| c.slot_pool_rebuilds += 1);
                let mut ui = UiContext::new(window, Arc::clone(theme));
                let slot = FeedRowSlot::mount(
                    &mut ui,
                    self.rows_layer,
                    self.badge_width_px,
                    self.tr_pill_width_px,
                    &self.emit,
                );
                self.slots.push(slot);
            }
        }

        let scroll_gt_zero = scroll_y > 0.5;
        let need_recompute_window = self.needs_window_recompute(
            engine,
            config.view_mode,
            selected_wire_id,
            search_needle_lower,
            scroll_y,
            vp_h,
            locale,
        );

        if !need_recompute_window {
            let time_changed = now_ms.as_i64() != self.last_rendered_now_ms;
            self.last_rendered_now_ms = now_ms.as_i64();
            let mut time_updates = 0u64;
            for &(row_idx, slot_idx) in &self.rendered_pairs {
                let slot = &mut self.slots[slot_idx];
                let top_y = engine.row_offsets[row_idx] - scroll_y;
                slot.set_top_y(window, top_y);
                if time_changed
                    && let DisplayRow::Item { ref wire_id } = engine.rows[row_idx]
                    && let Some(item) = engine.get_by_id(wire_id)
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
            }
            if time_updates > 0 {
                bump_counter(|c| c.slot_content_updates += time_updates);
            } else if !self.slots.is_empty() {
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

        let time_changed = now_ms.as_i64() != self.last_rendered_now_ms;
        let has_any_tr = translation.has_any_state_for_locale(locale);
        let prev_counters = news_render_counters();

        self.window_dirty = false;
        self.last_rendered_vp_h = vp_h;
        self.last_rendered_mode = Some(config.view_mode);
        self.last_rendered_scroll_gt_zero |= scroll_gt_zero;
        if self.last_rendered_selected.as_deref() != selected_wire_id {
            self.last_rendered_selected = selected_wire_id.map(SmolStr::new);
        }
        if self.last_rendered_search.as_str() != search_needle_lower {
            self.last_rendered_search = SmolStr::new(search_needle_lower);
        }
        self.last_rendered_theme_rev = self.theme_rev;
        self.last_rendered_locale = locale;
        self.last_rendered_now_ms = now_ms.as_i64();

        let mut active_pairs = std::mem::take(&mut self.active_pairs_scratch);
        active_pairs.clear();
        let dom_overscan = if scroll_gt_zero { OVERSCAN_ROWS } else { 0 };
        let vis_range = engine.visible_window(scroll_y, vp_h, dom_overscan);
        let vis_len = vis_range.len().min(self.slots.len()).min(MAX_SLOT_POOL);
        let actual_end = vis_range.start + vis_len;
        self.rendered_range = vis_range.start..actual_end;
        self.rendered_start_y = if vis_range.start == 0 || vis_len == 0 {
            0.0
        } else {
            engine.row_offsets[vis_range.start]
        };
        self.rendered_end_y = if actual_end >= engine.rows.len() || vis_len == 0 {
            f32::MAX
        } else {
            engine.row_offsets[actual_end - 1] + engine.row_heights[actual_end - 1]
        };

        let mut row_to_slot: [Option<usize>; MAX_SLOT_POOL] = [None; MAX_SLOT_POOL];
        let mut slot_taken: [bool; MAX_SLOT_POOL] = [false; MAX_SLOT_POOL];

        for (rel_idx, row_idx) in vis_range.clone().take(vis_len).enumerate() {
            let row = &engine.rows[row_idx];
            if let Some((slot_idx, _)) = self.slots.iter().enumerate().find(|(s_idx, s)| {
                !slot_taken[*s_idx]
                    && s.active_row_key
                        .as_ref()
                        .is_some_and(|key| display_row_matches_key(row, key))
            }) {
                row_to_slot[rel_idx] = Some(slot_idx);
                slot_taken[slot_idx] = true;
            }
        }

        for (rel_idx, row_idx) in vis_range.clone().take(vis_len).enumerate() {
            if row_to_slot[rel_idx].is_some() {
                continue;
            }
            let target_shape = engine.row_shapes[row_idx];
            if let Some((slot_idx, _)) = self
                .slots
                .iter()
                .enumerate()
                .find(|(s_idx, s)| !slot_taken[*s_idx] && s.current_shape == Some(target_shape))
            {
                row_to_slot[rel_idx] = Some(slot_idx);
                slot_taken[slot_idx] = true;
            }
        }

        for (rel_idx, _) in vis_range.clone().take(vis_len).enumerate() {
            if row_to_slot[rel_idx].is_some() {
                continue;
            }
            if let Some(slot_idx) = slot_taken[..self.slots.len()]
                .iter()
                .position(|&taken| !taken)
            {
                row_to_slot[rel_idx] = Some(slot_idx);
                slot_taken[slot_idx] = true;
            }
        }

        for (slot_idx, slot) in self.slots.iter_mut().enumerate() {
            if !slot_taken[slot_idx] {
                slot.park(window);
            }
        }

        for (rel_idx, row_idx) in vis_range.take(vis_len).enumerate() {
            if let Some(slot_idx) = row_to_slot[rel_idx] {
                active_pairs.push((row_idx, slot_idx));
            }
        }

        for &(row_idx, slot_idx) in &active_pairs {
            let top_y = engine.row_offsets[row_idx] - scroll_y;
            let row = &engine.rows[row_idx];
            let shape = engine.row_shapes[row_idx];
            let total_h = engine.row_heights[row_idx];

            let slot = &mut self.slots[slot_idx];
            let was_parked = slot.parked;
            slot.parked = false;
            if !slot
                .active_row_key
                .as_ref()
                .is_some_and(|key| display_row_matches_key(row, key))
            {
                slot.active_row_key = Some(row.slot_key());
            }
            slot.set_top_y(window, top_y);
            slot.apply_shape(window, shape, total_h, theme);

            match &engine.rows[row_idx] {
                DisplayRow::DayHeader { date, count } => {
                    let day_text = format_day_header(*date, today, *count, tr);
                    let mode_changed = slot.last_mode_day != Some(true);
                    let theme_changed = slot
                        .binding
                        .as_ref()
                        .is_none_or(|b| b.theme_rev != self.theme_rev);
                    slot.is_day_header_mode = true;
                    slot.last_mode_day = Some(true);
                    if was_parked || mode_changed || theme_changed {
                        let _ = window
                            .set_visual_style(slot.root, VisualStyle::default().with_opacity(1.0));
                        set_pointer_transparent(window, slot.root, true);
                        set_pointer_transparent(window, slot.tr_toggle_btn, true);
                    }
                    if mode_changed || theme_changed {
                        *slot.bound_wire_id.borrow_mut() = None;
                        set_cursor(window, slot.root, Cursor::Default);
                        window.set_state_style(slot.root, NodeStateStyle::default());
                        slot.last_state_selected = None;
                        slot.last_state_theme_rev = self.theme_rev;
                        let _ = window.set_visual_style(
                            slot.day_header_wrap,
                            VisualStyle::default()
                                .with_background(p.section_card)
                                .with_opacity(1.0),
                        );
                        let _ = window.set_visual_style(
                            slot.item_wrap,
                            VisualStyle::default().with_opacity(0.0),
                        );
                        let _ = window.set_visual_style(
                            slot.row_divider,
                            VisualStyle::default().with_opacity(0.0),
                        );
                        let _ = window.set_visual_style(
                            slot.tr_toggle_btn,
                            VisualStyle::default().with_opacity(0.0),
                        );
                        window.set_text_paint_only(slot.primary_text, SmolStr::new_static(""));
                        window.set_text_paint_only(slot.body_label, SmolStr::new_static(""));
                        window.set_text_paint_only(slot.time_label, SmolStr::new_static(""));
                        window.set_text_paint_only(slot.tr_toggle_label, SmolStr::new_static(""));
                    }
                    let text_changed = slot.binding.as_ref().is_none_or(|b| b.day_text != day_text);
                    if text_changed {
                        bump_counter(|c| c.slot_content_updates += 1);
                        window.set_text_paint_only(slot.day_header_text, day_text.clone());
                    }
                    slot.binding = Some(SlotBinding {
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
                        theme_rev: self.theme_rev,
                    });
                }
                DisplayRow::Item { wire_id } => {
                    let Some(item) = engine.get_by_id(wire_id) else {
                        continue;
                    };
                    let selected = selected_wire_id == Some(wire_id.as_str());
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

                    if !was_parked
                        && slot.last_mode_day == Some(false)
                        && let Some(b) = slot.binding.as_mut()
                        && b.wire_id.as_deref() == Some(wire_id.as_str())
                        && b.theme_rev == self.theme_rev
                        && b.selected == selected
                        && b.tr_rev == tr_rev
                        && b.tr_btn_state == tr_btn_state
                        && b.search_needle.as_str() == search_needle_lower
                    {
                        if time_changed {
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
                            }
                        }
                        continue;
                    }

                    let (tr_btn_text, tr_btn_clickable, tr_btn_color) = match tr_btn_state {
                        1 => (
                            tr.text("widget.news.translate_original_badge"),
                            true,
                            p.accent,
                        ),
                        2 => (
                            tr.text("widget.news.translate_show_translated"),
                            true,
                            p.text_secondary,
                        ),
                        3 => (
                            tr.text("widget.news.translate_pending"),
                            false,
                            p.text_muted,
                        ),
                        4 => (tr.text("widget.news.translate_failed"), true, p.warning),
                        _ => (SmolStr::new_static(""), false, p.text_muted),
                    };

                    let (title_opt, content_smol) = displayed_smol_texts(item, tr_state, show_tr);
                    let has_title = title_opt.is_some();
                    let next_primary = match title_opt {
                        Some(t) => t.clone(),
                        None => content_smol.clone(),
                    };
                    let next_body = if config.view_mode == NewsViewMode::Feed && has_title {
                        content_smol.clone()
                    } else {
                        SmolStr::new_static("")
                    };
                    let next_time = format_smart_time_cached(
                        item.local_date,
                        item.hms,
                        item.raw.published_at_ms,
                        now_ms,
                        today,
                        tr,
                    );
                    let badge_text = category_label_text(item.raw.kind, tr);

                    let prev = slot.binding.as_ref();
                    let mode_changed = slot.last_mode_day != Some(false);
                    let theme_changed = prev.is_none_or(|b| b.theme_rev != self.theme_rev);
                    let state_style_changed = slot.last_state_theme_rev != self.theme_rev
                        || slot.last_state_selected != Some(selected);

                    slot.is_day_header_mode = false;
                    slot.last_mode_day = Some(false);

                    if was_parked || mode_changed || theme_changed {
                        let _ = window
                            .set_visual_style(slot.root, VisualStyle::default().with_opacity(1.0));
                        set_pointer_transparent(window, slot.root, false);
                    }
                    if mode_changed {
                        set_cursor(window, slot.root, Cursor::Pointer);
                    }
                    if mode_changed || state_style_changed {
                        slot.last_state_selected = Some(selected);
                        slot.last_state_theme_rev = self.theme_rev;
                        window.set_state_style(slot.root, row_item_state_style(theme, selected));
                    }
                    if mode_changed || theme_changed {
                        let _ = window.set_visual_style(
                            slot.day_header_wrap,
                            VisualStyle::default().with_opacity(0.0),
                        );
                        if prev.is_none_or(|b| !b.day_text.is_empty()) {
                            window
                                .set_text_paint_only(slot.day_header_text, SmolStr::new_static(""));
                        }
                        let _ = window.set_visual_style(
                            slot.item_wrap,
                            VisualStyle::default().with_opacity(1.0),
                        );
                        let _ = window.set_visual_style(
                            slot.row_divider,
                            VisualStyle::default().with_background(p.divider),
                        );
                    }

                    *slot.bound_wire_id.borrow_mut() = Some(wire_id.clone());

                    if mode_changed
                        || theme_changed
                        || prev.is_none_or(|b| {
                            b.kind != Some(item.raw.kind) || b.badge_text != badge_text
                        })
                    {
                        let (fg, bg) = category_pill_colors(theme, item.raw.kind);
                        let _ = window
                            .set_visual_style(slot.category_badge, bg_vis(bg, theme.radius.base));
                        set_paint_text_style_and_text(
                            window,
                            slot.category_badge_label,
                            badge_text.clone(),
                            theme
                                .text_style(TextRole::CompactLabel, fg)
                                .with_wrap(TextWrap::NoWrap)
                                .with_overflow(TextOverflow::Ellipsis)
                                .with_max_lines(Some(1)),
                        );
                    }

                    let search_changed =
                        prev.is_none_or(|b| b.search_needle.as_str() != search_needle_lower);
                    let primary_changed = prev.is_none_or(|b| b.primary_text != next_primary);
                    let body_changed = prev.is_none_or(|b| b.body_text != next_body);

                    if mode_changed || theme_changed || search_changed || primary_changed {
                        bump_counter(|c| c.slot_content_updates += 1);
                        set_paint_text_with_highlights(
                            window,
                            slot.primary_text,
                            next_primary.clone(),
                            search_needle_lower,
                            p.accent,
                        );
                    }
                    if (mode_changed || theme_changed || search_changed || body_changed)
                        && (!next_body.is_empty() || mode_changed || body_changed)
                    {
                        set_paint_text_with_highlights(
                            window,
                            slot.body_label,
                            next_body.clone(),
                            search_needle_lower,
                            p.accent,
                        );
                    }

                    if mode_changed || prev.is_none_or(|b| b.time_text != next_time) {
                        window.set_text_paint_only(slot.time_label, next_time.clone());
                    }

                    let tr_changed = mode_changed
                        || theme_changed
                        || prev.is_none_or(|b| b.tr_btn_state != tr_btn_state);
                    if tr_changed {
                        if tr_btn_state == 0 {
                            let _ = window.set_visual_style(
                                slot.tr_toggle_btn,
                                VisualStyle::default().with_opacity(0.0),
                            );
                            set_pointer_transparent(window, slot.tr_toggle_btn, true);
                            set_cursor(window, slot.tr_toggle_btn, Cursor::Default);
                            if prev.is_none_or(|b| b.tr_btn_state != 0) {
                                window.set_text_paint_only(
                                    slot.tr_toggle_label,
                                    SmolStr::new_static(""),
                                );
                            }
                        } else {
                            let _ = window.set_visual_style(
                                slot.tr_toggle_btn,
                                VisualStyle::default().with_opacity(1.0),
                            );
                            set_pointer_transparent(window, slot.tr_toggle_btn, !tr_btn_clickable);
                            set_cursor(
                                window,
                                slot.tr_toggle_btn,
                                if tr_btn_clickable {
                                    Cursor::Pointer
                                } else {
                                    Cursor::Default
                                },
                            );
                            set_paint_text_style_and_text(
                                window,
                                slot.tr_toggle_label,
                                tr_btn_text,
                                theme
                                    .text_style(TextRole::Meta, tr_btn_color)
                                    .with_align(TextAlign::End)
                                    .with_wrap(TextWrap::NoWrap)
                                    .with_overflow(TextOverflow::Clip)
                                    .with_max_lines(Some(1)),
                            );
                        }
                    } else if was_parked && tr_btn_state != 0 {
                        set_pointer_transparent(window, slot.tr_toggle_btn, !tr_btn_clickable);
                    }

                    slot.binding = Some(SlotBinding {
                        wire_id: Some(wire_id.clone()),
                        kind: Some(item.raw.kind),
                        selected,
                        tr_rev,
                        tr_btn_state,
                        search_needle: SmolStr::new(search_needle_lower),
                        primary_text: next_primary,
                        body_text: next_body,
                        time_text: next_time,
                        day_text: SmolStr::new_static(""),
                        badge_text,
                        theme_rev: self.theme_rev,
                    });
                }
            }
        }

        self.rendered_pairs.clear();
        self.rendered_pairs.extend_from_slice(&active_pairs);
        active_pairs.clear();
        self.active_pairs_scratch = active_pairs;

        let after_counters = news_render_counters();
        if after_counters.slot_pool_rebuilds == prev_counters.slot_pool_rebuilds
            && after_counters.slot_layout_mutations == prev_counters.slot_layout_mutations
            && after_counters.slot_content_updates == prev_counters.slot_content_updates
            && !self.slots.is_empty()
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

    fn sync_flashes(&mut self, window: &mut Window, theme: &Theme, flashes: &mut NewsFlashTracker) {
        self.slot_wire_ids.clear();
        self.slot_wire_ids.extend(self.slots.iter().map(|slot| {
            if slot.parked {
                None
            } else {
                slot.binding.as_ref().and_then(|b| b.wire_id.clone())
            }
        }));
        if self.prev_slot_wire_ids.len() < self.slot_wire_ids.len() {
            self.prev_slot_wire_ids
                .resize(self.slot_wire_ids.len(), None);
        }
        let now_s = window.clock_s();
        let reduce_motion = theme.config.reduce_motion || window.reduce_motion();
        let n_slots = self.slot_wire_ids.len().min(MAX_SLOT_POOL);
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
        for (slot_idx, action) in self.flash_actions.iter().copied().enumerate() {
            let Some(slot) = self.slots.get(slot_idx) else {
                continue;
            };
            match action {
                NewsSlotFlashAction::TriggerFresh {
                    peak_opacity,
                    duration_s,
                } => {
                    window.animate_scalar(
                        Some(slot.flash_overlay),
                        PropertyKind::Opacity,
                        peak_opacity,
                        0.0,
                        TransitionCurve::Timed {
                            duration_s,
                            easing: Easing::EaseOut,
                            repeat: RepeatMode::Once,
                        },
                        0.0,
                    );
                }
                NewsSlotFlashAction::KeepRunning => {}
                NewsSlotFlashAction::TransferRemaining {
                    from_opacity,
                    remaining_s,
                } => {
                    window.animate_scalar(
                        Some(slot.flash_overlay),
                        PropertyKind::Opacity,
                        from_opacity,
                        0.0,
                        TransitionCurve::Timed {
                            duration_s: remaining_s,
                            easing: Easing::EaseOut,
                            repeat: RepeatMode::Once,
                        },
                        0.0,
                    );
                }
                NewsSlotFlashAction::EnsureOff => {
                    window.set_motion_scalar(slot.flash_overlay, PropertyKind::Opacity, 0.0);
                }
            }
        }
        self.prev_slot_wire_ids.clear();
        self.prev_slot_wire_ids
            .extend(self.slot_wire_ids.iter().cloned());
    }

    fn sync_sticky_header(
        &mut self,
        window: &mut Window,
        tr: &Translate,
        engine: &NewsEngine,
        scroll_y: f32,
        today: LocalDate,
    ) {
        let Some(sticky) = engine.sticky_day_header_at(scroll_y) else {
            if self.last_sticky_visible {
                self.last_sticky_visible = false;
                self.last_sticky_key = None;
                self.last_sticky_push_y = PARK_OFFSCREEN_Y;
                window.set_motion_scalar(
                    self.sticky_root,
                    PropertyKind::TranslateY,
                    PARK_OFFSCREEN_Y,
                );
                if let Some(mut vis) = window.visual_style(self.sticky_root) {
                    vis = vis.with_opacity(0.0);
                    let _ = window.set_visual_style(self.sticky_root, vis);
                }
            }
            return;
        };

        let sticky_key = (sticky.date, today, sticky.count, self.last_locale);
        if !self.last_sticky_visible {
            self.last_sticky_visible = true;
            if let Some(mut vis) = window.visual_style(self.sticky_root) {
                vis = vis.with_opacity(1.0);
                let _ = window.set_visual_style(self.sticky_root, vis);
            }
        }
        if (self.last_sticky_push_y - sticky.push_y).abs() > 0.05 {
            self.last_sticky_push_y = sticky.push_y;
            window.set_motion_scalar(self.sticky_root, PropertyKind::TranslateY, sticky.push_y);
        }
        if self.last_sticky_key != Some(sticky_key) || self.last_sticky_text.is_none() {
            self.last_sticky_key = Some(sticky_key);
            let text = format_day_header(sticky.date, today, sticky.count, tr);
            if self.last_sticky_text.as_ref() != Some(&text) {
                bump_counter(|c| c.sticky_header_rebuilds += 1);
                self.last_sticky_text = Some(text.clone());
                window.set_text_paint_only(self.sticky_text, text);
            }
        }
    }

    fn sync_jump_pill(&mut self, window: &mut Window, tr: &Translate, unseen_above: usize) {
        if self.last_jump_count == unseen_above {
            return;
        }
        self.last_jump_count = unseen_above;
        if unseen_above == 0 {
            let _ = window.set_layout_style(self.jump_pill_wrap, ls().display_none());
        } else {
            let sp = px(12.0);
            let _ = window.set_layout_style(
                self.jump_pill_wrap,
                ls().absolute()
                    .inset_xy(px(0.0), px(0.0))
                    .width_percent(1.0)
                    .height_percent(1.0)
                    .column()
                    .justify_end()
                    .align_center()
                    .padding(LogicalEdges::all(sp)),
            );
            let label = t!(tr, "widget.news.jump_new_items", count = unseen_above);
            self.jump_pill.set_label(window, label);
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
                self.rows_viewport,
                ls().width_percent(1.0)
                    .flex_grow(1.0)
                    .min_height(px(0.0))
                    .overflow_hidden(),
            );
            return;
        }

        let _ = window.set_layout_style(self.rows_viewport, ls().display_none());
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

fn display_row_matches_key(row: &DisplayRow, key: &RowSlotKey) -> bool {
    match (row, key) {
        (DisplayRow::DayHeader { date: a, .. }, RowSlotKey::DayHeader(b)) => a == b,
        (DisplayRow::Item { wire_id: a }, RowSlotKey::Item(b)) => a == b,
        _ => false,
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

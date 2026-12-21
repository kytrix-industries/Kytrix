use std::{
    cell::{Cell, RefCell},
    ops::Range,
    rc::Rc,
};

use ahash::AHashMap;
use i18n::{locale::Locale, translate::Translate};
use kytrix_model::domains::{NewsKind, NewsSource};
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{
    animation::{Easing, PropertyKind, RepeatMode, TransitionCurve},
    app::{LocalLayer, Window},
    color::Color,
    controls::{
        button::{
            Button, ButtonTone, IconButton, IconButtonHandle, IconButtonStyle, SegmentedControl,
            SegmentedControlHandle, SegmentedOption,
        },
        input::{SearchInput, SearchInputHandle, TextInput, TextInputHandle},
        menu::{ContextMenu, MenuEntry, MenuItem},
        navigation::ScrollArea,
        overlay::{Popover, PopoverHandle},
        scrollbar::{OverlayScrollbar, OverlayScrollbarHandle},
        select::{MultiCombobox, MultiComboboxHandle, SelectOption},
        toggle::{
            CheckState, Checkbox, CheckboxHandle, RadioGroup, RadioGroupHandle, RadioOption,
            Switch, SwitchHandle,
        },
    },
    event::{KeyCode, PointerButton},
    interaction::{EventPhase, PopupAlign, PopupSide, Propagation, RoutedEvent},
    kit::{
        context::UiContext, icon::IconName, interactive::wire_click_handler, surface::Separator,
    },
    math::{LogicalEdges, LogicalPoint, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::{TextContent, TextOverflow, TextSpan, TextStyle, TextWrap},
    theme::{ControlSize, SurfaceRole, TextRole, Theme, blend_over},
    tree::{FocusPolicy, NodeId, ScrollAxes},
};

use crate::{
    clock::{
        LocalDate, format_day_header, format_smart_time_cached, local_today,
        next_relative_bucket_boundary_ms,
    },
    config::{
        CategoryMask, DEFAULT_SPLITTER_RATIO, NewsAlertScope, NewsConfig, NewsViewMode,
        clamp_splitter_ratio,
    },
    engine::{DisplayRow, NewsEngine, RowSlotKey, StickyHeaderState},
    flash::{NewsFlashKind, NewsFlashTracker, NewsSlotFlashAction},
    inspector::{
        INSPECTOR_DOCK_BREAKPOINT_PX, InspectorAction, InspectorRenderData, NewsInspectorBodyDom,
        NewsModalInspectorDom, format_source_channel,
    },
    text::{CompiledKeywordRules, RowShapeKey, build_highlight_spans},
    translation::{NewsTranslationController, TranslationEntryState},
};

const TOOLBAR_WIDE_MIN_PX: f32 = 720.0;
const TOOLBAR_MEDIUM_MIN_PX: f32 = 440.0;
const TOOLBAR_HYSTERESIS_PX: f32 = 8.0;
const POPOVER_WIDTH_PX: f32 = 320.0;
const POPOVER_MAX_HEIGHT_PX: f32 = 440.0;
const MAX_FEED_POOL_SLOTS: usize = 40;
const MIN_SLOT_POOL_SLOTS: usize = 16;
const MIN_ROW_HEIGHT_PX: f32 = 40.0;
const OVERSCAN_ROWS: usize = 6;
const PARK_OFFSCREEN_Y: f32 = -100_000.0;
const DAY_HEADER_HEIGHT_PX: f32 = 28.0;
const SPLITTER_HIT_WIDTH_PX: f32 = 6.0;
const MAX_FILTER_CHIPS: usize = 64;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct NewsRenderCounters {
    pub toolbar_rebuilds: u64,
    pub slot_pool_rebuilds: u64,
    pub slot_layout_mutations: u64,
    pub slot_content_updates: u64,
    pub sticky_header_rebuilds: u64,
    pub inspector_rebuilds: u64,
    pub popover_rebuilds: u64,
    pub motion_only_frames: u64,
}

thread_local! {
    static RENDER_COUNTERS: Cell<NewsRenderCounters> = const { Cell::new(NewsRenderCounters {
        toolbar_rebuilds: 0,
        slot_pool_rebuilds: 0,
        slot_layout_mutations: 0,
        slot_content_updates: 0,
        sticky_header_rebuilds: 0,
        inspector_rebuilds: 0,
        popover_rebuilds: 0,
        motion_only_frames: 0,
    }) };
}

pub fn news_render_counters() -> NewsRenderCounters {
    RENDER_COUNTERS.with(Cell::get)
}

pub fn reset_news_render_counters() {
    RENDER_COUNTERS.with(|c| c.set(NewsRenderCounters::default()));
}

fn inc_counter(f: impl FnOnce(&mut NewsRenderCounters)) {
    RENDER_COUNTERS.with(|c| {
        let mut val = c.get();
        f(&mut val);
        c.set(val);
    });
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ToolbarTier {
    Wide,
    Medium,
    Narrow,
}

impl ToolbarTier {
    pub fn resolve(width_px: f32, prev: Option<Self>) -> Self {
        match prev {
            None => {
                if width_px >= TOOLBAR_WIDE_MIN_PX {
                    Self::Wide
                } else if width_px >= TOOLBAR_MEDIUM_MIN_PX {
                    Self::Medium
                } else {
                    Self::Narrow
                }
            }
            Some(Self::Wide) => {
                if width_px < TOOLBAR_MEDIUM_MIN_PX - TOOLBAR_HYSTERESIS_PX {
                    Self::Narrow
                } else if width_px < TOOLBAR_WIDE_MIN_PX - TOOLBAR_HYSTERESIS_PX {
                    Self::Medium
                } else {
                    Self::Wide
                }
            }
            Some(Self::Medium) => {
                if width_px >= TOOLBAR_WIDE_MIN_PX + TOOLBAR_HYSTERESIS_PX {
                    Self::Wide
                } else if width_px < TOOLBAR_MEDIUM_MIN_PX - TOOLBAR_HYSTERESIS_PX {
                    Self::Narrow
                } else {
                    Self::Medium
                }
            }
            Some(Self::Narrow) => {
                if width_px >= TOOLBAR_WIDE_MIN_PX + TOOLBAR_HYSTERESIS_PX {
                    Self::Wide
                } else if width_px >= TOOLBAR_MEDIUM_MIN_PX + TOOLBAR_HYSTERESIS_PX {
                    Self::Medium
                } else {
                    Self::Narrow
                }
            }
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum QuickCategory {
    All,
    General,
    Crypto,
    Political,
}

impl QuickCategory {
    pub fn from_mask(mask: CategoryMask) -> Self {
        if mask == CategoryMask::ALL {
            Self::All
        } else if mask == CategoryMask::GENERAL {
            Self::General
        } else if mask == CategoryMask::CRYPTO {
            Self::Crypto
        } else if mask == CategoryMask::POLITICAL {
            Self::Political
        } else {
            Self::All
        }
    }

    pub const fn to_mask(&self) -> CategoryMask {
        match self {
            Self::All => CategoryMask::ALL,
            Self::General => CategoryMask::GENERAL,
            Self::Crypto => CategoryMask::CRYPTO,
            Self::Political => CategoryMask::POLITICAL,
        }
    }

    const fn index(&self) -> usize {
        match self {
            Self::All => 0,
            Self::General => 1,
            Self::Crypto => 2,
            Self::Political => 3,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum NewsUiAction {
    QuickCategory(QuickCategory),
    SearchChanged(SmolStr),
    ViewModeChanged(NewsViewMode),
    TogglePause,
    ToggleAutoTranslate,
    ToggleFilterPopover,
    ToggleAlertsPopover,
    ToggleCategoryFlag(NewsKind),
    ToggleSourceFlag(NewsSource),
    SetSelectedChannels(Vec<SmolStr>),
    ToggleOnlyBookmarked,
    ToggleOnlyPriority,
    ToggleDedupEnabled,
    UnblockChannel(SmolStr),
    AddExcludedKeyword(SmolStr),
    RemoveExcludedKeyword(SmolStr),
    ResetFilters,
    ToggleSoundEnabled,
    ToggleToastEnabled,
    SetAlertScope(NewsAlertScope),
    ToggleBreakingEnabled,
    AddWatchKeyword(SmolStr),
    RemoveWatchKeyword(SmolStr),
    SelectRow(SmolStr),
    OpenRowDetail(SmolStr),
    ToggleBookmark(SmolStr),
    ToggleRowTranslation(SmolStr),
    CopyRow(SmolStr),
    OpenRowUrl(SmolStr),
    BlockChannel(SmolStr),
    JumpToNew,
    ScrollTo(f32),
    ScrollDelta(f32),
    DragSplitter(f32),
    CommitSplitter(f32),
    ResetSplitter,
    KeyArrowUp,
    KeyArrowDown,
    KeyEnter,
    KeyEscape,
    FocusSearch,
    ContextMenu {
        wire_id: SmolStr,
        position: LogicalPoint,
    },
    Inspector(InspectorAction),
}

struct ToolbarDom {
    category_wrap: NodeId,
    category_seg: SegmentedControlHandle,
    search_input: SearchInputHandle,
    mode_wrap: NodeId,
    mode_seg: SegmentedControlHandle,
    pause_btn: IconButtonHandle,
    translate_wrap: NodeId,
    translate_btn: IconButtonHandle,
    filter_btn: IconButtonHandle,
    alerts_btn: IconButtonHandle,
    tier: Cell<Option<ToolbarTier>>,
}

impl ToolbarDom {
    fn mount(
        ui: &mut UiContext<'_>,
        parent: NodeId,
        tr: &Translate,
        on_action: &Rc<dyn Fn(NewsUiAction)>,
    ) -> Self {
        inc_counter(|c| c.toolbar_rebuilds += 1);

        let root = ui.mount_surface(
            parent,
            SurfaceRole::GlassPanel,
            LayoutStyle::default()
                .row()
                .align_center()
                .justify_between()
                .width_percent(1.0)
                .padding(LogicalEdges::xy(ui.theme.spacing.sm, ui.theme.spacing.xs))
                .gap(ui.theme.spacing.xs, ui.theme.spacing.xs)
                .flex_shrink(0.0),
        );
        let _sep = Separator::horizontal().mount(ui, parent);

        let category_wrap = ui.mount_box(
            root,
            LayoutStyle::default().row().align_center().flex_shrink(0.0),
            VisualStyle::default(),
        );

        let cat_cb = Rc::clone(on_action);
        let category_seg = SegmentedControl::new(
            vec![
                SegmentedOption::new("all", tr.text("widget.news.category_all")),
                SegmentedOption::new("general", tr.text("widget.news.general")),
                SegmentedOption::new("crypto", tr.text("widget.news.crypto")),
                SegmentedOption::new("political", tr.text("widget.news.political")),
            ],
            0,
        )
        .size(ControlSize::Xs)
        .mount_with(ui, category_wrap, move |idx| {
            let cat = match idx {
                1 => QuickCategory::General,
                2 => QuickCategory::Crypto,
                3 => QuickCategory::Political,
                _ => QuickCategory::All,
            };
            cat_cb(NewsUiAction::QuickCategory(cat));
        });

        let search_wrap = ui.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_width(px(80.0)),
            VisualStyle::default(),
        );

        let search_cb = Rc::clone(on_action);
        let search_submit_cb = Rc::clone(on_action);
        let search_input = SearchInput::new("")
            .size(ControlSize::Xs)
            .placeholder(tr.text("widget.news.search_placeholder"))
            .mount_with(
                ui,
                search_wrap,
                move |query| {
                    search_cb(NewsUiAction::SearchChanged(query));
                },
                move |query| {
                    search_submit_cb(NewsUiAction::SearchChanged(query));
                },
            );

        let right_group = ui.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(ui.theme.spacing.xs, ui.theme.spacing.xs)
                .flex_shrink(0.0),
            VisualStyle::default(),
        );

        let mode_wrap = ui.mount_box(
            right_group,
            LayoutStyle::default().row().align_center().flex_shrink(0.0),
            VisualStyle::default(),
        );

        let mode_cb = Rc::clone(on_action);
        let mode_seg = SegmentedControl::new(
            vec![
                SegmentedOption::new("feed", tr.text("widget.news.view_feed")),
                SegmentedOption::new("headlines", tr.text("widget.news.view_headlines")),
            ],
            0,
        )
        .size(ControlSize::Xs)
        .mount_with(ui, mode_wrap, move |idx| {
            let mode = if idx == 1 {
                NewsViewMode::Headlines
            } else {
                NewsViewMode::Feed
            };
            mode_cb(NewsUiAction::ViewModeChanged(mode));
        });

        let pause_cb = Rc::clone(on_action);
        let pause_label = tr.text("widget.news.pause_feed");
        let pause_btn = IconButton::new(IconName::Pause, pause_label.clone())
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .style(IconButtonStyle::Surface)
            .tooltip(pause_label)
            .mount_with(ui, right_group, move || {
                pause_cb(NewsUiAction::TogglePause);
            });

        let translate_wrap = ui.mount_box(
            right_group,
            LayoutStyle::default().flex_shrink(0.0),
            VisualStyle::default(),
        );

        let tr_cb = Rc::clone(on_action);
        let tr_label = tr.text("widget.news.auto_translate");
        let translate_btn = IconButton::new(IconName::Translate, tr_label.clone())
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .style(IconButtonStyle::Surface)
            .tooltip(tr_label)
            .mount_with(ui, translate_wrap, move || {
                tr_cb(NewsUiAction::ToggleAutoTranslate);
            });

        let filter_cb = Rc::clone(on_action);
        let filter_label = tr.text("widget.news.filter_popover_title");
        let filter_btn = IconButton::new(IconName::Filter, filter_label.clone())
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .style(IconButtonStyle::Surface)
            .tooltip(filter_label)
            .mount_with(ui, right_group, move || {
                filter_cb(NewsUiAction::ToggleFilterPopover);
            });

        let alerts_cb = Rc::clone(on_action);
        let alerts_label = tr.text("widget.news.alerts_popover_title");
        let alerts_btn = IconButton::new(IconName::Bell, alerts_label.clone())
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .style(IconButtonStyle::Surface)
            .tooltip(alerts_label)
            .mount_with(ui, right_group, move || {
                alerts_cb(NewsUiAction::ToggleAlertsPopover);
            });

        Self {
            category_wrap,
            category_seg,
            search_input,
            mode_wrap,
            mode_seg,
            pause_btn,
            translate_wrap,
            translate_btn,
            filter_btn,
            alerts_btn,
            tier: Cell::new(None),
        }
    }

    fn sync(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        width_px: f32,
        config: &NewsConfig,
        search_query: &str,
        paused: bool,
        filter_open: bool,
        alerts_open: bool,
        tr: &Translate,
    ) {
        let next_tier = ToolbarTier::resolve(width_px, self.tier.get());
        if self.tier.get() != Some(next_tier) {
            self.tier.set(Some(next_tier));
            set_layout_visible(
                window,
                self.category_wrap,
                matches!(next_tier, ToolbarTier::Wide | ToolbarTier::Medium),
            );
            set_layout_visible(
                window,
                self.mode_wrap,
                matches!(next_tier, ToolbarTier::Wide),
            );
            set_layout_visible(
                window,
                self.translate_wrap,
                matches!(next_tier, ToolbarTier::Wide | ToolbarTier::Medium),
            );
        }

        let cat_idx = QuickCategory::from_mask(config.categories).index();
        self.category_seg.set_selected(window, cat_idx, theme);
        if self.search_input.value(window) != search_query {
            self.search_input.set_value(window, search_query, false);
        }

        let mode_idx = match config.view_mode {
            NewsViewMode::Feed => 0,
            NewsViewMode::Headlines => 1,
        };
        self.mode_seg.set_selected(window, mode_idx, theme);

        self.pause_btn.set_icon(
            window,
            if paused {
                IconName::Play
            } else {
                IconName::Pause
            },
            theme,
        );
        self.pause_btn.set_active(window, paused, theme);
        window.set_tooltip(
            self.pause_btn.root(),
            Some(if paused {
                tr.text("widget.news.resume_feed")
            } else {
                tr.text("widget.news.pause_feed")
            }),
        );

        self.translate_btn
            .set_active(window, config.auto_translate, theme);
        window.set_tooltip(
            self.translate_btn.root(),
            Some(tr.text("widget.news.auto_translate")),
        );

        let active_count = config.active_filter_count();
        self.filter_btn
            .set_active(window, filter_open || active_count > 0, theme);
        let filter_tip = if active_count > 0 {
            tr.format(
                "widget.news.active_filters_count",
                &[("count", &active_count)],
            )
        } else {
            tr.text("widget.news.filter_popover_title")
        };
        window.set_tooltip(self.filter_btn.root(), Some(filter_tip));

        self.alerts_btn.set_active(window, alerts_open, theme);
        window.set_tooltip(
            self.alerts_btn.root(),
            Some(tr.text("widget.news.alerts_popover_title")),
        );
    }
}

struct ChipSlot {
    row: NodeId,
    label: NodeId,
    value: Rc<RefCell<SmolStr>>,
}

struct FilterPopoverHandles {
    chk_general: CheckboxHandle,
    chk_crypto: CheckboxHandle,
    chk_political: CheckboxHandle,
    chk_telegram: CheckboxHandle,
    chk_fj: CheckboxHandle,
    channels_combo: MultiComboboxHandle,
    sw_bookmarked: SwitchHandle,
    sw_priority: SwitchHandle,
    sw_dedup: SwitchHandle,
    blocked_empty_label: NodeId,
    blocked_chips: Vec<ChipSlot>,
    excluded_input: TextInputHandle,
    clear_excl_input: Rc<Cell<bool>>,
    excluded_chips: Vec<ChipSlot>,
    last_channels: Rc<RefCell<Vec<SmolStr>>>,
}

struct FilterPopoverDom {
    popover: PopoverHandle,
    handles: FilterPopoverHandles,
}

impl FilterPopoverDom {
    fn open(
        ui: &mut UiContext<'_>,
        anchor: NodeId,
        tr: &Translate,
        channels: &[SmolStr],
        config: &NewsConfig,
        on_action: &Rc<dyn Fn(NewsUiAction)>,
        on_close: impl Fn() + 'static,
    ) -> Self {
        inc_counter(|c| c.popover_rebuilds += 1);

        let built: Rc<RefCell<Option<FilterPopoverHandles>>> = Rc::new(RefCell::new(None));
        let built_ref = Rc::clone(&built);
        let action_ref = Rc::clone(on_action);
        let channels_vec = channels.to_vec();
        let config_snap = config.clone();

        let popover = Popover::new()
            .side(PopupSide::Bottom)
            .align(PopupAlign::End)
            .width(px(POPOVER_WIDTH_PX))
            .max_height(px(POPOVER_MAX_HEIGHT_PX))
            .open_anchored(
                ui,
                anchor,
                move |ui, panel| {
                    let scroll = ScrollArea::new()
                        .axes(ScrollAxes::Vertical)
                        .layout(
                            LayoutStyle::default()
                                .width_percent(1.0)
                                .max_size(px(POPOVER_WIDTH_PX), px(POPOVER_MAX_HEIGHT_PX))
                                .min_height(px(0.0)),
                        )
                        .mount(ui, panel);

                    let col = ui.mount_box(
                        scroll.viewport(),
                        LayoutStyle::default()
                            .column()
                            .width_percent(1.0)
                            .padding(LogicalEdges::all(ui.theme.spacing.sm))
                            .gap(ui.theme.spacing.sm, ui.theme.spacing.sm),
                        VisualStyle::default(),
                    );

                    mount_section_label(ui, col, tr.text("widget.news.categories_label"));

                    let chk_general = {
                        let cb = Rc::clone(&action_ref);
                        Checkbox::new(
                            tr.text("widget.news.general"),
                            check_state(config_snap.categories.contains(NewsKind::General)),
                        )
                        .mount_with(ui, col, move || {
                            cb(NewsUiAction::ToggleCategoryFlag(NewsKind::General));
                        })
                    };
                    let chk_crypto = {
                        let cb = Rc::clone(&action_ref);
                        Checkbox::new(
                            tr.text("widget.news.crypto"),
                            check_state(config_snap.categories.contains(NewsKind::Crypto)),
                        )
                        .mount_with(ui, col, move || {
                            cb(NewsUiAction::ToggleCategoryFlag(NewsKind::Crypto));
                        })
                    };
                    let chk_political = {
                        let cb = Rc::clone(&action_ref);
                        Checkbox::new(
                            tr.text("widget.news.political"),
                            check_state(config_snap.categories.contains(NewsKind::Political)),
                        )
                        .mount_with(ui, col, move || {
                            cb(NewsUiAction::ToggleCategoryFlag(NewsKind::Political));
                        })
                    };

                    mount_section_label(ui, col, tr.text("widget.news.sources_label"));

                    let chk_telegram = {
                        let cb = Rc::clone(&action_ref);
                        Checkbox::new(
                            tr.text("widget.news.source_telegram"),
                            check_state(config_snap.sources.contains(NewsSource::Telegram)),
                        )
                        .mount_with(ui, col, move || {
                            cb(NewsUiAction::ToggleSourceFlag(NewsSource::Telegram));
                        })
                    };
                    let chk_fj = {
                        let cb = Rc::clone(&action_ref);
                        Checkbox::new(
                            tr.text("widget.news.source_financial_juice"),
                            check_state(config_snap.sources.contains(NewsSource::FinancialJuice)),
                        )
                        .mount_with(ui, col, move || {
                            cb(NewsUiAction::ToggleSourceFlag(NewsSource::FinancialJuice));
                        })
                    };

                    mount_section_label(ui, col, tr.text("widget.news.channels_label"));
                    let last_channels = Rc::new(RefCell::new(channels_vec.clone()));
                    let ch_list = Rc::clone(&last_channels);
                    let ch_cb = Rc::clone(&action_ref);
                    let channel_opts: Vec<SelectOption> = channels_vec
                        .iter()
                        .map(|c| SelectOption::new(c.clone(), c.clone()))
                        .collect();
                    let sel_indices =
                        selected_channel_indices(&channels_vec, &config_snap.selected_channels);
                    let channels_combo = MultiCombobox::new(channel_opts, sel_indices)
                        .placeholder(tr.text("widget.news.channels_placeholder"))
                        .size(ControlSize::Xs)
                        .width(px(POPOVER_WIDTH_PX - 32.0))
                        .mount_with(ui, col, move |indices| {
                            let chs = ch_list.borrow();
                            let picked: Vec<SmolStr> = indices
                                .iter()
                                .filter_map(|&idx| chs.get(idx).cloned())
                                .collect();
                            ch_cb(NewsUiAction::SetSelectedChannels(picked));
                        });

                    let sw_bookmarked = {
                        let cb = Rc::clone(&action_ref);
                        Switch::new(config_snap.only_bookmarked)
                            .label(tr.text("widget.news.only_bookmarked"))
                            .size(ControlSize::Xs)
                            .mount_with(ui, col, move || cb(NewsUiAction::ToggleOnlyBookmarked))
                    };
                    let sw_priority = {
                        let cb = Rc::clone(&action_ref);
                        Switch::new(config_snap.only_priority)
                            .label(tr.text("widget.news.only_priority"))
                            .size(ControlSize::Xs)
                            .mount_with(ui, col, move || cb(NewsUiAction::ToggleOnlyPriority))
                    };
                    let sw_dedup = {
                        let cb = Rc::clone(&action_ref);
                        Switch::new(config_snap.dedup_enabled)
                            .label(tr.text("widget.news.dedup_enabled"))
                            .size(ControlSize::Xs)
                            .mount_with(ui, col, move || cb(NewsUiAction::ToggleDedupEnabled))
                    };

                    mount_section_label(ui, col, tr.text("widget.news.blocked_channels"));
                    let blocked_empty_label = ui.mount_text(
                        col,
                        tr.text("widget.news.blocked_channels_empty"),
                        TextRole::Meta,
                        ui.theme.palette.text_muted,
                        LayoutStyle::default(),
                    );

                    let blocked_wrap = mount_chip_wrap(ui, col);
                    let blocked_chips = mount_chip_pool(ui, blocked_wrap, {
                        let cb = Rc::clone(&action_ref);
                        move |val| cb(NewsUiAction::UnblockChannel(val))
                    });

                    mount_section_label(ui, col, tr.text("widget.news.excluded_keywords"));
                    let draft_excl = Rc::new(RefCell::new(String::new()));
                    let clear_excl_input = Rc::new(Cell::new(false));
                    let excl_row = mount_input_row(ui, col);
                    let excluded_input = {
                        let draft_ref = Rc::clone(&draft_excl);
                        let clear_flag = Rc::clone(&clear_excl_input);
                        let cb = Rc::clone(&action_ref);
                        TextInput::new("")
                            .size(ControlSize::Xs)
                            .placeholder(tr.text("widget.news.excluded_keywords_placeholder"))
                            .mount_with(
                                ui,
                                excl_row,
                                move |txt| {
                                    *draft_ref.borrow_mut() = txt.into();
                                },
                                move |txt| {
                                    let trimmed = txt.trim();
                                    if !trimmed.is_empty() {
                                        cb(NewsUiAction::AddExcludedKeyword(SmolStr::new(trimmed)));
                                        clear_flag.set(true);
                                    }
                                },
                            )
                    };
                    {
                        let draft_ref = Rc::clone(&draft_excl);
                        let clear_flag = Rc::clone(&clear_excl_input);
                        let cb = Rc::clone(&action_ref);
                        let _add_btn = Button::new(tr.text("widget.news.keyword_add"))
                            .size(ControlSize::Xs)
                            .tone(ButtonTone::Default)
                            .mount_with(ui, excl_row, move || {
                                let val = draft_ref.borrow().trim().to_owned();
                                if !val.is_empty() {
                                    cb(NewsUiAction::AddExcludedKeyword(SmolStr::new(val)));
                                    draft_ref.borrow_mut().clear();
                                    clear_flag.set(true);
                                }
                            });
                    }

                    let excluded_wrap = mount_chip_wrap(ui, col);
                    let excluded_chips = mount_chip_pool(ui, excluded_wrap, {
                        let cb = Rc::clone(&action_ref);
                        move |val| cb(NewsUiAction::RemoveExcludedKeyword(val))
                    });

                    let reset_cb = Rc::clone(&action_ref);
                    let _reset_btn = Button::new(tr.text("widget.news.reset_filters"))
                        .size(ControlSize::Xs)
                        .tone(ButtonTone::Ghost)
                        .mount_with(ui, col, move || reset_cb(NewsUiAction::ResetFilters));

                    *built_ref.borrow_mut() = Some(FilterPopoverHandles {
                        chk_general,
                        chk_crypto,
                        chk_political,
                        chk_telegram,
                        chk_fj,
                        channels_combo,
                        sw_bookmarked,
                        sw_priority,
                        sw_dedup,
                        blocked_empty_label,
                        blocked_chips,
                        excluded_input,
                        clear_excl_input,
                        excluded_chips,
                        last_channels,
                    });
                },
                Some(Box::new(move |_, _| on_close())),
            );

        let handles = built.borrow_mut().take().expect("popover mounted");
        let mut dom = Self { popover, handles };
        dom.sync(ui.window, &ui.theme, config, channels);
        dom
    }

    fn sync(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        config: &NewsConfig,
        channels: &[SmolStr],
    ) {
        self.handles.chk_general.set_state(
            window,
            check_state(config.categories.contains(NewsKind::General)),
            theme,
        );
        self.handles.chk_crypto.set_state(
            window,
            check_state(config.categories.contains(NewsKind::Crypto)),
            theme,
        );
        self.handles.chk_political.set_state(
            window,
            check_state(config.categories.contains(NewsKind::Political)),
            theme,
        );
        self.handles.chk_telegram.set_state(
            window,
            check_state(config.sources.contains(NewsSource::Telegram)),
            theme,
        );
        self.handles.chk_fj.set_state(
            window,
            check_state(config.sources.contains(NewsSource::FinancialJuice)),
            theme,
        );

        let sel_indices = selected_channel_indices(channels, &config.selected_channels);
        if *self.handles.last_channels.borrow() != channels {
            let opts: Vec<SelectOption> = channels
                .iter()
                .map(|c| SelectOption::new(c.clone(), c.clone()))
                .collect();
            self.handles
                .channels_combo
                .set_options(window, opts, sel_indices, theme);
            *self.handles.last_channels.borrow_mut() = channels.to_vec();
        } else {
            self.handles
                .channels_combo
                .set_selected(window, sel_indices, theme);
        }

        self.handles
            .sw_bookmarked
            .set_checked(window, config.only_bookmarked, theme);
        self.handles
            .sw_priority
            .set_checked(window, config.only_priority, theme);
        self.handles
            .sw_dedup
            .set_checked(window, config.dedup_enabled, theme);

        set_layout_visible(
            window,
            self.handles.blocked_empty_label,
            config.blocked_channels.is_empty(),
        );
        sync_chip_pool(
            window,
            &self.handles.blocked_chips,
            &config.blocked_channels,
        );
        sync_chip_pool(
            window,
            &self.handles.excluded_chips,
            &config.excluded_keywords,
        );
        if self.handles.clear_excl_input.replace(false) {
            self.handles.excluded_input.set_value(window, "", false);
        }
    }

    fn close(self, window: &mut Window) {
        window.close_overlay_immediately(self.popover.id());
        window.mark_scene_dirty();
    }
}

struct AlertsPopoverHandles {
    sw_sound: SwitchHandle,
    sw_toast: SwitchHandle,
    scope_group: RadioGroupHandle,
    sw_breaking: SwitchHandle,
    watch_input: TextInputHandle,
    clear_watch_input: Rc<Cell<bool>>,
    watch_chips: Vec<ChipSlot>,
}

struct AlertsPopoverDom {
    popover: PopoverHandle,
    handles: AlertsPopoverHandles,
}

impl AlertsPopoverDom {
    fn open(
        ui: &mut UiContext<'_>,
        anchor: NodeId,
        tr: &Translate,
        config: &NewsConfig,
        on_action: &Rc<dyn Fn(NewsUiAction)>,
        on_close: impl Fn() + 'static,
    ) -> Self {
        inc_counter(|c| c.popover_rebuilds += 1);

        let built: Rc<RefCell<Option<AlertsPopoverHandles>>> = Rc::new(RefCell::new(None));
        let built_ref = Rc::clone(&built);
        let action_ref = Rc::clone(on_action);
        let config_snap = config.clone();

        let popover = Popover::new()
            .side(PopupSide::Bottom)
            .align(PopupAlign::End)
            .width(px(POPOVER_WIDTH_PX))
            .max_height(px(POPOVER_MAX_HEIGHT_PX))
            .open_anchored(
                ui,
                anchor,
                move |ui, panel| {
                    let scroll = ScrollArea::new()
                        .axes(ScrollAxes::Vertical)
                        .layout(
                            LayoutStyle::default()
                                .width_percent(1.0)
                                .max_size(px(POPOVER_WIDTH_PX), px(POPOVER_MAX_HEIGHT_PX))
                                .min_height(px(0.0)),
                        )
                        .mount(ui, panel);

                    let col = ui.mount_box(
                        scroll.viewport(),
                        LayoutStyle::default()
                            .column()
                            .width_percent(1.0)
                            .padding(LogicalEdges::all(ui.theme.spacing.sm))
                            .gap(ui.theme.spacing.sm, ui.theme.spacing.sm),
                        VisualStyle::default(),
                    );

                    let sw_sound = {
                        let cb = Rc::clone(&action_ref);
                        Switch::new(config_snap.alerts.sound_enabled)
                            .label(tr.text("widget.news.sound_enabled"))
                            .size(ControlSize::Xs)
                            .mount_with(ui, col, move || cb(NewsUiAction::ToggleSoundEnabled))
                    };
                    let sw_toast = {
                        let cb = Rc::clone(&action_ref);
                        Switch::new(config_snap.alerts.toast_enabled)
                            .label(tr.text("widget.news.toast_enabled"))
                            .size(ControlSize::Xs)
                            .mount_with(ui, col, move || cb(NewsUiAction::ToggleToastEnabled))
                    };

                    mount_section_label(ui, col, tr.text("widget.news.alert_scope_label"));
                    let scope_cb = Rc::clone(&action_ref);
                    let scope_group = RadioGroup::new(
                        vec![
                            RadioOption::new("all", tr.text("widget.news.alert_scope_all")),
                            RadioOption::new(
                                "priority",
                                tr.text("widget.news.alert_scope_priority"),
                            ),
                        ],
                        Some(alert_scope_index(config_snap.alerts.scope)),
                    )
                    .size(ControlSize::Xs)
                    .mount_with(ui, col, move |idx| {
                        let scope = if idx == 1 {
                            NewsAlertScope::PriorityOnly
                        } else {
                            NewsAlertScope::AllMatched
                        };
                        scope_cb(NewsUiAction::SetAlertScope(scope));
                    });

                    let sw_breaking = {
                        let cb = Rc::clone(&action_ref);
                        Switch::new(config_snap.alerts.breaking_enabled)
                            .label(tr.text("widget.news.breaking_enabled"))
                            .size(ControlSize::Xs)
                            .mount_with(ui, col, move || cb(NewsUiAction::ToggleBreakingEnabled))
                    };

                    mount_section_label(ui, col, tr.text("widget.news.watch_keywords"));
                    let draft_watch = Rc::new(RefCell::new(String::new()));
                    let clear_watch_input = Rc::new(Cell::new(false));
                    let watch_row = mount_input_row(ui, col);
                    let watch_input = {
                        let draft_ref = Rc::clone(&draft_watch);
                        let clear_flag = Rc::clone(&clear_watch_input);
                        let cb = Rc::clone(&action_ref);
                        TextInput::new("")
                            .size(ControlSize::Xs)
                            .placeholder(tr.text("widget.news.watch_keywords_placeholder"))
                            .mount_with(
                                ui,
                                watch_row,
                                move |txt| {
                                    *draft_ref.borrow_mut() = txt.into();
                                },
                                move |txt| {
                                    let trimmed = txt.trim();
                                    if !trimmed.is_empty() {
                                        cb(NewsUiAction::AddWatchKeyword(SmolStr::new(trimmed)));
                                        clear_flag.set(true);
                                    }
                                },
                            )
                    };
                    {
                        let draft_ref = Rc::clone(&draft_watch);
                        let clear_flag = Rc::clone(&clear_watch_input);
                        let cb = Rc::clone(&action_ref);
                        let _add_watch_btn = Button::new(tr.text("widget.news.keyword_add"))
                            .size(ControlSize::Xs)
                            .tone(ButtonTone::Default)
                            .mount_with(ui, watch_row, move || {
                                let val = draft_ref.borrow().trim().to_owned();
                                if !val.is_empty() {
                                    cb(NewsUiAction::AddWatchKeyword(SmolStr::new(val)));
                                    draft_ref.borrow_mut().clear();
                                    clear_flag.set(true);
                                }
                            });
                    }

                    let watch_wrap = mount_chip_wrap(ui, col);
                    let watch_chips = mount_chip_pool(ui, watch_wrap, {
                        let cb = Rc::clone(&action_ref);
                        move |val| cb(NewsUiAction::RemoveWatchKeyword(val))
                    });

                    *built_ref.borrow_mut() = Some(AlertsPopoverHandles {
                        sw_sound,
                        sw_toast,
                        scope_group,
                        sw_breaking,
                        watch_input,
                        clear_watch_input,
                        watch_chips,
                    });
                },
                Some(Box::new(move |_, _| on_close())),
            );

        let handles = built.borrow_mut().take().expect("alerts popover mounted");
        let mut dom = Self { popover, handles };
        dom.sync(ui.window, &ui.theme, config);
        dom
    }

    fn sync(&mut self, window: &mut Window, theme: &Theme, config: &NewsConfig) {
        self.handles
            .sw_sound
            .set_checked(window, config.alerts.sound_enabled, theme);
        self.handles
            .sw_toast
            .set_checked(window, config.alerts.toast_enabled, theme);
        self.handles.scope_group.set_selected(
            window,
            Some(alert_scope_index(config.alerts.scope)),
            theme,
        );
        self.handles
            .sw_breaking
            .set_checked(window, config.alerts.breaking_enabled, theme);
        sync_chip_pool(window, &self.handles.watch_chips, &config.watch_keywords);
        if self.handles.clear_watch_input.replace(false) {
            self.handles.watch_input.set_value(window, "", false);
        }
    }

    fn close(self, window: &mut Window) {
        window.close_overlay_immediately(self.popover.id());
        window.mark_scene_dirty();
    }
}

struct FeedRowSlot {
    root: NodeId,
    day_header_wrap: NodeId,
    day_header_text: NodeId,
    day_count_text: NodeId,
    item_wrap: NodeId,
    accent_bar: NodeId,
    flash_overlay: NodeId,
    meta_source: NodeId,
    priority_tag: NodeId,
    priority_tag_label: NodeId,
    breaking_tag: NodeId,
    breaking_tag_label: NodeId,
    time_label: NodeId,
    bookmark_btn: IconButtonHandle,
    title_label: NodeId,
    body_label: NodeId,
    footer_row: NodeId,
    cluster_badge: NodeId,
    cluster_badge_label: NodeId,
    tr_toggle_btn: NodeId,
    tr_toggle_label: NodeId,
    bound_wire_id: Rc<RefCell<Option<SmolStr>>>,
    bound_key: Option<RowSlotKey>,
    current_shape: Option<RowShapeKey>,
    last_visible: bool,
    last_kind_is_header: Option<bool>,
    last_shape_flags: Option<(bool, bool, bool)>,
    last_mode: Option<NewsViewMode>,
    last_top: f32,
    last_height: f32,
    last_selected: bool,
    last_bookmarked: bool,
    last_flash_alpha: f32,
    last_flash_kind: Option<NewsFlashKind>,
    last_content_epoch: u64,
    last_day_count: usize,
    last_cluster_count: usize,
    last_time_rendered_ms: i64,
    last_time_bucket_until_ms: Option<i64>,
    last_time_today: Option<LocalDate>,
}

pub struct NewsViewDom {
    pub root: NodeId,
    toolbar: ToolbarDom,
    feed_pane: NodeId,
    rows_viewport: NodeId,
    rows_layer: NodeId,
    last_rows_layer_y: f32,
    rendered_range: Range<usize>,
    rendered_start_y: f32,
    rendered_end_y: f32,
    last_rendered_epoch: u64,
    last_rendered_mode: Option<NewsViewMode>,
    last_rendered_vp_h: f32,
    scrollbar: OverlayScrollbarHandle,
    sticky_root: NodeId,
    sticky_text: NodeId,
    sticky_count: NodeId,
    last_sticky_visible: bool,
    last_sticky_date: Option<LocalDate>,
    last_sticky_push_y: f32,
    jump_pill: NodeId,
    jump_pill_label: NodeId,
    last_jump_visible: bool,
    last_jump_text: String,
    empty_state: NodeId,
    empty_label: NodeId,
    last_empty_key: Option<&'static str>,
    splitter_handle: NodeId,
    docked_inspector_pane: NodeId,
    docked_inspector: Option<NewsInspectorBodyDom>,
    docked_inspector_visible: bool,
    modal_inspector: Option<NewsModalInspectorDom>,
    filter_popover: Option<FilterPopoverDom>,
    alerts_popover: Option<AlertsPopoverDom>,
    slots: Vec<FeedRowSlot>,
    bound_slots: AHashMap<RowSlotKey, usize>,
    prev_flash_slot_ids: Vec<Option<SmolStr>>,
    content_epoch: u64,
    window_dirty: bool,
    split_width_cell: Rc<Cell<f32>>,
    split_ratio_cell: Rc<Cell<f32>>,
    last_viewport_width: f32,
    on_action: Rc<dyn Fn(NewsUiAction)>,
}

impl NewsViewDom {
    pub fn mount(
        ui: &mut UiContext<'_>,
        parent: NodeId,
        tr: &Translate,
        on_action: Rc<dyn Fn(NewsUiAction)>,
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
        ui.set_focusable(root, FocusPolicy::TabStop);

        {
            let key_cb = Rc::clone(&on_action);
            ui.window.on_event(root, EventPhase::Target, move |ev, _| {
                if let RoutedEvent::KeyDown { key, .. } = ev.event {
                    match key {
                        KeyCode::ArrowUp => {
                            key_cb(NewsUiAction::KeyArrowUp);
                            return Propagation::Stop;
                        }
                        KeyCode::ArrowDown => {
                            key_cb(NewsUiAction::KeyArrowDown);
                            return Propagation::Stop;
                        }
                        KeyCode::Enter => {
                            key_cb(NewsUiAction::KeyEnter);
                            return Propagation::Stop;
                        }
                        KeyCode::Escape => {
                            key_cb(NewsUiAction::KeyEscape);
                            return Propagation::Stop;
                        }
                        KeyCode::Slash => {
                            key_cb(NewsUiAction::FocusSearch);
                            return Propagation::Stop;
                        }
                        _ => {}
                    }
                }
                Propagation::Continue
            });
        }

        let toolbar = ToolbarDom::mount(ui, root, tr, &on_action);

        let main_split = ui.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let feed_pane = ui.mount_box(
            main_split,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let rows_viewport = ui.mount_box(
            feed_pane,
            LayoutStyle::default()
                .relative()
                .flex_grow(1.0)
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        {
            let wheel_cb = Rc::clone(&on_action);
            ui.window
                .on_event(rows_viewport, EventPhase::Bubble, move |ev, _| {
                    if let RoutedEvent::Scroll { delta_y, .. } = ev.event
                        && delta_y.is_finite()
                        && delta_y != 0.0
                    {
                        wheel_cb(NewsUiAction::ScrollDelta(delta_y));
                        return Propagation::Stop;
                    }
                    Propagation::Continue
                });
        }

        let rows_layer = ui.mount_box(
            rows_viewport,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .width_percent(1.0),
            VisualStyle::default(),
        );
        ui.window.set_pointer_transparent(rows_layer, true);
        ui.window
            .set_motion_scalar(rows_layer, PropertyKind::TranslateY, 0.0);

        let scrollbar_cb = Rc::clone(&on_action);
        let scrollbar = OverlayScrollbar::vertical().mount(ui, rows_viewport, move |y| {
            scrollbar_cb(NewsUiAction::ScrollTo(y))
        });

        inc_counter(|c| c.sticky_header_rebuilds += 1);
        let sticky_layout = LayoutStyle::default()
            .absolute()
            .inset_xy(px(0.0), px(0.0))
            .width_percent(1.0)
            .row()
            .align_center()
            .justify_between()
            .height(px(DAY_HEADER_HEIGHT_PX))
            .padding(LogicalEdges::xy(ui.theme.spacing.sm, px(0.0)));
        let sticky_root = ui.mount_box(
            rows_viewport,
            sticky_layout,
            VisualStyle::default().with_opacity(0.0),
        );
        ui.window.set_local_layer(sticky_root, LocalLayer::Raised);
        ui.window.set_pointer_transparent(sticky_root, true);
        ui.window
            .set_motion_scalar(sticky_root, PropertyKind::TranslateY, PARK_OFFSCREEN_Y);

        let sticky_text = ui.mount_text(
            sticky_root,
            "",
            TextRole::ControlLabel,
            ui.theme.palette.text_secondary,
            LayoutStyle::default(),
        );
        let sticky_count = ui.mount_text_styled(
            sticky_root,
            "",
            ui.theme
                .text_style(TextRole::Meta, ui.theme.palette.text_muted)
                .tabular(),
            LayoutStyle::default(),
        );

        let jump_overlay = ui.mount_box(
            rows_viewport,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), ui.theme.spacing.sm)
                .width_percent(1.0)
                .column()
                .align_center(),
            VisualStyle::default(),
        );
        ui.window.set_local_layer(jump_overlay, LocalLayer::Hud);
        ui.window.set_pointer_transparent(jump_overlay, true);

        let jump_pill = ui.mount_box(
            jump_overlay,
            LayoutStyle::default()
                .row()
                .align_center()
                .padding(LogicalEdges::xy(ui.theme.spacing.sm, ui.theme.spacing.xxs)),
            VisualStyle::default().with_opacity(0.0),
        );
        ui.window.set_pointer_transparent(jump_pill, true);
        {
            let jump_cb = Rc::clone(&on_action);
            wire_click_handler(ui, jump_pill, false, move || {
                jump_cb(NewsUiAction::JumpToNew);
            });
        }
        let jump_pill_label = ui.mount_text_styled(
            jump_pill,
            "",
            ui.theme
                .text_style(TextRole::ControlLabel, ui.theme.palette.on_accent)
                .tabular(),
            LayoutStyle::default(),
        );

        let empty_state = ui.mount_box(
            rows_viewport,
            LayoutStyle::default()
                .absolute()
                .inset_all(px(0.0))
                .column()
                .display_none()
                .align_center()
                .justify_center()
                .padding(LogicalEdges::all(ui.theme.spacing.lg)),
            VisualStyle::default(),
        );
        ui.window.set_pointer_transparent(empty_state, true);
        let empty_label = ui.mount_text(
            empty_state,
            "",
            TextRole::Body,
            ui.theme.palette.text_muted,
            LayoutStyle::default(),
        );

        let splitter_handle = ui.mount_box(
            main_split,
            LayoutStyle::default()
                .display_none()
                .width(px(SPLITTER_HIT_WIDTH_PX))
                .height_percent(1.0)
                .flex_shrink(0.0)
                .align_center()
                .justify_center(),
            VisualStyle::default().with_background(ui.theme.palette.section_card),
        );
        ui.set_cursor(splitter_handle, Cursor::ResizeEw);
        let _splitter_sep = Separator::vertical().mount(ui, splitter_handle);

        let splitter_drag_active = Rc::new(Cell::new(false));
        let splitter_drag_start_x = Rc::new(Cell::new(0.0_f32));
        let splitter_drag_start_ratio = Rc::new(Cell::new(DEFAULT_SPLITTER_RATIO));
        let split_width_cell = Rc::new(Cell::new(800.0_f32));
        let split_ratio_cell = Rc::new(Cell::new(DEFAULT_SPLITTER_RATIO));

        {
            let active = Rc::clone(&splitter_drag_active);
            let start_x = Rc::clone(&splitter_drag_start_x);
            let start_ratio = Rc::clone(&splitter_drag_start_ratio);
            let width_cell = Rc::clone(&split_width_cell);
            let ratio_cell = Rc::clone(&split_ratio_cell);
            let act_cb = Rc::clone(&on_action);
            ui.window
                .on_event(splitter_handle, EventPhase::Target, move |ev, win| {
                    match ev.event {
                        RoutedEvent::PointerDown {
                            button: PointerButton::Primary,
                            position,
                            click_count,
                            ..
                        } => {
                            if click_count >= 2 {
                                act_cb(NewsUiAction::ResetSplitter);
                            } else {
                                active.set(true);
                                start_x.set(position.x.0);
                                start_ratio.set(ratio_cell.get());
                                win.capture_pointer(splitter_handle);
                            }
                            return Propagation::Stop;
                        }
                        RoutedEvent::PointerMove { position, .. } if active.get() => {
                            let w = width_cell.get().max(1.0);
                            let dx = position.x.0 - start_x.get();
                            let ratio = clamp_splitter_ratio(start_ratio.get() + dx / w);
                            act_cb(NewsUiAction::DragSplitter(ratio));
                            return Propagation::Stop;
                        }
                        RoutedEvent::PointerUp {
                            button: PointerButton::Primary,
                            position,
                            ..
                        } if active.replace(false) => {
                            win.release_pointer(splitter_handle);
                            let w = width_cell.get().max(1.0);
                            let dx = position.x.0 - start_x.get();
                            let ratio = clamp_splitter_ratio(start_ratio.get() + dx / w);
                            act_cb(NewsUiAction::CommitSplitter(ratio));
                            return Propagation::Stop;
                        }
                        RoutedEvent::PointerCancel if active.replace(false) => {
                            win.release_pointer(splitter_handle);
                            return Propagation::Stop;
                        }
                        _ => {}
                    }
                    Propagation::Continue
                });
        }

        let docked_inspector_pane = ui.mount_box(
            main_split,
            LayoutStyle::default()
                .display_none()
                .flex_grow(1.0)
                .height_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        Self {
            root,
            toolbar,
            feed_pane,
            rows_viewport,
            rows_layer,
            last_rows_layer_y: 0.0,
            rendered_range: 0..0,
            rendered_start_y: 0.0,
            rendered_end_y: 0.0,
            last_rendered_epoch: 0,
            last_rendered_mode: None,
            last_rendered_vp_h: 0.0,
            scrollbar,
            sticky_root,
            sticky_text,
            sticky_count,
            last_sticky_visible: false,
            last_sticky_date: None,
            last_sticky_push_y: PARK_OFFSCREEN_Y,
            jump_pill,
            jump_pill_label,
            last_jump_visible: false,
            last_jump_text: String::new(),
            empty_state,
            empty_label,
            last_empty_key: None,
            splitter_handle,
            docked_inspector_pane,
            docked_inspector: None,
            docked_inspector_visible: false,
            modal_inspector: None,
            filter_popover: None,
            alerts_popover: None,
            slots: Vec::new(),
            bound_slots: AHashMap::new(),
            prev_flash_slot_ids: Vec::new(),
            content_epoch: 1,
            window_dirty: true,
            split_width_cell,
            split_ratio_cell,
            last_viewport_width: 0.0,
            on_action,
        }
    }

    pub fn focus_search(&self, window: &mut Window) {
        self.toolbar.search_input.focus(window);
    }

    pub fn invalidate_window(&mut self) {
        self.window_dirty = true;
        self.last_empty_key = None;
    }

    pub fn invalidate_slot_contents(&mut self) {
        self.content_epoch = self.content_epoch.wrapping_add(1).max(1);
        self.window_dirty = true;
        self.last_sticky_date = None;
        self.last_empty_key = None;
    }

    pub fn sync_visible_relative_times(
        &mut self,
        window: &mut Window,
        engine: &NewsEngine,
        scroll_y: f32,
        now_ms: i64,
        zone: UtcOffset,
        tr: &Translate,
    ) -> bool {
        let now_unix =
            data_core::time::UnixMillis::new(now_ms).unwrap_or(data_core::time::UnixMillis::ZERO);
        let today = local_today(now_unix, zone);
        let (_, vp_h) = self.feed_viewport_size(window);
        let on_screen = engine.visible_window(scroll_y, vp_h, 0);
        let mut any_changed = false;
        for row_idx in on_screen {
            let Some(DisplayRow::Item { wire_id, .. }) = engine.rows.get(row_idx) else {
                continue;
            };
            let key = RowSlotKey::Item(wire_id.clone());
            let Some(&slot_idx) = self.bound_slots.get(&key) else {
                continue;
            };
            let Some(slot) = self.slots.get_mut(slot_idx) else {
                continue;
            };
            if !slot.last_visible || slot.last_kind_is_header != Some(false) {
                continue;
            }
            let due = slot.last_time_today != Some(today)
                || now_ms < slot.last_time_rendered_ms
                || slot.last_time_bucket_until_ms.is_some_and(|b| now_ms >= b);
            if !due {
                continue;
            }
            if let Some(item) = engine.get_by_id(wire_id.as_str()) {
                let time_str = format_smart_time_cached(
                    item.local_date,
                    item.hms,
                    item.raw.published_at_ms,
                    now_unix,
                    today,
                    tr,
                );
                if window.set_text_paint_only(slot.time_label, time_str.as_str()) {
                    any_changed = true;
                }
                slot.last_time_rendered_ms = now_ms;
                slot.last_time_bucket_until_ms =
                    next_relative_bucket_boundary_ms(item.raw.published_at_ms, now_unix);
                slot.last_time_today = Some(today);
            }
        }
        any_changed
    }

    pub fn filter_popover_open(&self) -> bool {
        self.filter_popover.is_some()
    }

    pub fn alerts_popover_open(&self) -> bool {
        self.alerts_popover.is_some()
    }

    pub fn toggle_filter_popover(
        &mut self,
        ui: &mut UiContext<'_>,
        tr: &Translate,
        channels: &[SmolStr],
        config: &NewsConfig,
    ) {
        if let Some(pop) = self.filter_popover.take() {
            pop.close(ui.window);
            return;
        }
        if let Some(pop) = self.alerts_popover.take() {
            pop.close(ui.window);
        }
        let close_cb = Rc::clone(&self.on_action);
        let pop = FilterPopoverDom::open(
            ui,
            self.toolbar.filter_btn.root(),
            tr,
            channels,
            config,
            &self.on_action,
            move || close_cb(NewsUiAction::ToggleFilterPopover),
        );
        self.filter_popover = Some(pop);
    }

    pub fn toggle_alerts_popover(
        &mut self,
        ui: &mut UiContext<'_>,
        tr: &Translate,
        config: &NewsConfig,
    ) {
        if let Some(pop) = self.alerts_popover.take() {
            pop.close(ui.window);
            return;
        }
        if let Some(pop) = self.filter_popover.take() {
            pop.close(ui.window);
        }
        let close_cb = Rc::clone(&self.on_action);
        let pop = AlertsPopoverDom::open(
            ui,
            self.toolbar.alerts_btn.root(),
            tr,
            config,
            &self.on_action,
            move || close_cb(NewsUiAction::ToggleAlertsPopover),
        );
        self.alerts_popover = Some(pop);
    }

    pub fn close_popovers(&mut self, window: &mut Window) {
        if let Some(pop) = self.filter_popover.take() {
            pop.close(window);
        }
        if let Some(pop) = self.alerts_popover.take() {
            pop.close(window);
        }
    }

    pub fn sync_open_popovers(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        config: &NewsConfig,
        channels: &[SmolStr],
    ) {
        if let Some(pop) = &mut self.filter_popover {
            pop.sync(window, theme, config, channels);
        }
        if let Some(pop) = &mut self.alerts_popover {
            pop.sync(window, theme, config);
        }
    }

    pub fn sync_toolbar(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        viewport_width_px: f32,
        config: &NewsConfig,
        search_query: &str,
        paused: bool,
        tr: &Translate,
    ) {
        let filter_open = self.filter_popover.is_some();
        let alerts_open = self.alerts_popover.is_some();
        self.toolbar.sync(
            window,
            theme,
            viewport_width_px,
            config,
            search_query,
            paused,
            filter_open,
            alerts_open,
            tr,
        );
    }

    pub fn feed_viewport_size(&self, window: &Window) -> (f32, f32) {
        window
            .node_geometry(self.rows_viewport)
            .map(|g| {
                (
                    g.world_rect.size.width.0.max(1.0),
                    g.world_rect.size.height.0.max(1.0),
                )
            })
            .unwrap_or((1.0, 1.0))
    }

    pub fn container_width(&self, window: &Window) -> f32 {
        window
            .node_geometry(self.root)
            .map_or(1.0, |g| g.world_rect.size.width.0.max(1.0))
    }

    pub fn sync_feed(
        &mut self,
        ui: &mut UiContext<'_>,
        engine: &NewsEngine,
        flash_tracker: &mut NewsFlashTracker,
        translations: &NewsTranslationController,
        config: &NewsConfig,
        rules: &CompiledKeywordRules,
        search_query_lower: &str,
        selected_wire_id: Option<&str>,
        scroll_y: f32,
        now_ms: i64,
        zone: UtcOffset,
        locale: Locale,
        tr: &Translate,
    ) {
        let (vp_w, vp_h) = self.feed_viewport_size(ui.window);
        let desired_pool = ((vp_h / MIN_ROW_HEIGHT_PX).ceil() as usize + 8)
            .clamp(MIN_SLOT_POOL_SLOTS, MAX_FEED_POOL_SLOTS);
        self.ensure_slot_pool(ui, desired_pool);

        let mut did_layout = false;
        let mut did_content = false;
        let mut did_motion = false;

        let is_empty = engine.rows.is_empty();
        if set_layout_visible(ui.window, self.empty_state, is_empty) {
            did_layout = true;
        }
        let next_empty_key = if is_empty {
            Some(if engine.items.is_empty() {
                "widget.news.empty_feed"
            } else {
                "widget.news.empty_filtered"
            })
        } else {
            None
        };
        if next_empty_key != self.last_empty_key {
            self.last_empty_key = next_empty_key;
            let empty_txt = next_empty_key.map_or(SmolStr::new_static(""), |k| tr.text(k));
            ui.window.set_text_paint_only(self.empty_label, empty_txt);
            did_content = true;
        }

        let jump_text = if engine.paused && !engine.paused_staging.is_empty() {
            let cnt = engine.paused_staging.len();
            tr.format("widget.news.paused_pending", &[("count", &cnt)])
                .to_string()
        } else if !engine.paused && engine.unseen_above_count > 0 {
            let cnt = engine.unseen_above_count;
            tr.format("widget.news.jump_new_items", &[("count", &cnt)])
                .to_string()
        } else {
            String::new()
        };
        let show_jump = !jump_text.is_empty();
        if show_jump != self.last_jump_visible {
            self.last_jump_visible = show_jump;
            let jump_style = if show_jump {
                VisualStyle::default()
                    .with_background(ui.theme.palette.accent)
                    .with_shadow(ui.theme.palette.shadow_floating)
                    .with_radius(ui.theme.radius.base)
            } else {
                VisualStyle::default().with_opacity(0.0)
            };
            let _ = ui.window.set_visual_style(self.jump_pill, jump_style);
            ui.window
                .set_pointer_transparent(self.jump_pill, !show_jump);
            did_content = true;
        }
        if show_jump && jump_text != self.last_jump_text {
            ui.window
                .set_text_paint_only(self.jump_pill_label, &jump_text);
            self.last_jump_text = jump_text;
            did_content = true;
        } else if !show_jump && !self.last_jump_text.is_empty() {
            ui.window.set_text_paint_only(self.jump_pill_label, "");
            self.last_jump_text.clear();
            did_content = true;
        }

        let slot_count = self.slots.len();
        let need_recompute_window = if is_empty || slot_count == 0 {
            !self.rendered_range.is_empty()
        } else {
            self.window_dirty
                || self.rendered_range.is_empty()
                || self.last_rendered_epoch != self.content_epoch
                || self.last_rendered_mode != Some(config.view_mode)
                || (self.last_rendered_vp_h - vp_h).abs() > 0.5
                || self.rendered_range.end > engine.rows.len()
                || self.rendered_range.len() > slot_count
                || scroll_y < self.rendered_start_y
                || scroll_y + vp_h > self.rendered_end_y
        };
        self.window_dirty = false;
        if need_recompute_window {
            let next_range = if is_empty || slot_count == 0 {
                0..0
            } else {
                match config.view_mode {
                    NewsViewMode::Headlines => {
                        let headline_h = engine
                            .row_heights
                            .first()
                            .copied()
                            .unwrap_or(MIN_ROW_HEIGHT_PX)
                            .max(1.0);
                        let window_slots = ((vp_h / headline_h).ceil() as usize
                            + 2 * OVERSCAN_ROWS)
                            .min(engine.rows.len())
                            .min(slot_count);
                        let first_visible = engine.visible_window(scroll_y, vp_h, 0).start;
                        let max_start = engine.rows.len().saturating_sub(window_slots);
                        let start = first_visible.saturating_sub(OVERSCAN_ROWS).min(max_start);
                        start..(start + window_slots)
                    }
                    NewsViewMode::Feed => {
                        let raw = engine.visible_window(scroll_y, vp_h, OVERSCAN_ROWS);
                        let end = raw.end.min(raw.start + slot_count);
                        raw.start..end
                    }
                }
            };
            self.rendered_start_y = if next_range.is_empty() || next_range.start == 0 {
                0.0
            } else {
                engine.row_offsets[next_range.start]
            };
            self.rendered_end_y = if next_range.is_empty() {
                0.0
            } else if next_range.end >= engine.rows.len() {
                engine.total_height.max(vp_h)
            } else {
                let last = next_range.end - 1;
                engine.row_offsets[last] + engine.row_heights[last]
            };
            self.rendered_range = next_range;
            self.last_rendered_epoch = self.content_epoch;
            self.last_rendered_mode = Some(config.view_mode);
            self.last_rendered_vp_h = vp_h;
        }
        let vis_range = self.rendered_range.clone();
        let vis_len = vis_range.len();

        let first_row_offset = if vis_len > 0 {
            engine.row_offsets[vis_range.start]
        } else {
            0.0
        };
        let layer_y = if is_empty {
            0.0
        } else {
            first_row_offset - scroll_y
        };
        if (self.last_rows_layer_y - layer_y).abs() > 0.01 {
            ui.window
                .set_motion_scalar(self.rows_layer, PropertyKind::TranslateY, layer_y);
            self.last_rows_layer_y = layer_y;
            did_motion = true;
        }

        let mut slot_in_use = vec![false; slot_count];
        let mut row_to_slot: Vec<Option<usize>> = vec![None; vis_len];
        if config.view_mode == NewsViewMode::Headlines {
            self.bound_slots.clear();
            for (rel_idx, row_idx) in vis_range.clone().enumerate() {
                if rel_idx < slot_count {
                    slot_in_use[rel_idx] = true;
                    row_to_slot[rel_idx] = Some(rel_idx);
                    self.bound_slots
                        .insert(engine.rows[row_idx].slot_key(), rel_idx);
                }
            }
        } else {
            for (rel_idx, row_idx) in vis_range.clone().enumerate() {
                let key = engine.rows[row_idx].slot_key();
                if let Some(&slot_idx) = self.bound_slots.get(&key)
                    && slot_idx < slot_count
                    && !slot_in_use[slot_idx]
                {
                    slot_in_use[slot_idx] = true;
                    row_to_slot[rel_idx] = Some(slot_idx);
                }
            }
            self.bound_slots.clear();
        }

        let mut free_slots: Vec<usize> = slot_in_use
            .iter()
            .enumerate()
            .filter_map(|(idx, used)| (!used).then_some(idx))
            .collect();

        if config.view_mode != NewsViewMode::Headlines {
            for (rel_idx, row_idx) in vis_range.clone().enumerate() {
                if let Some(slot_idx) = row_to_slot[rel_idx] {
                    let key = engine.rows[row_idx].slot_key();
                    self.bound_slots.insert(key, slot_idx);
                    continue;
                }
                let target_shape = engine.row_shapes[row_idx];
                let picked_pos = free_slots
                    .iter()
                    .position(|&s| self.slots[s].current_shape == Some(target_shape))
                    .or_else(|| {
                        free_slots.iter().position(|&s| {
                            self.slots[s].last_visible
                                && matches!(
                                    (self.slots[s].current_shape, target_shape),
                                    (Some(RowShapeKey::DayHeader), RowShapeKey::DayHeader)
                                        | (
                                            Some(RowShapeKey::Item { .. }),
                                            RowShapeKey::Item { .. }
                                        )
                                )
                        })
                    })
                    .or_else(|| {
                        free_slots.iter().position(|&s| {
                            matches!(
                                (self.slots[s].current_shape, target_shape),
                                (Some(RowShapeKey::DayHeader), RowShapeKey::DayHeader)
                                    | (Some(RowShapeKey::Item { .. }), RowShapeKey::Item { .. })
                            )
                        })
                    })
                    .or_else(|| free_slots.iter().position(|&s| self.slots[s].last_visible))
                    .or(if free_slots.is_empty() { None } else { Some(0) });
                if let Some(pos) = picked_pos {
                    let slot_idx = free_slots.swap_remove(pos);
                    slot_in_use[slot_idx] = true;
                    row_to_slot[rel_idx] = Some(slot_idx);
                    let key = engine.rows[row_idx].slot_key();
                    self.bound_slots.insert(key, slot_idx);
                }
            }
        }

        for free_idx in free_slots {
            let slot = &mut self.slots[free_idx];
            if slot.last_visible {
                if set_layout_visible(ui.window, slot.root, false) {
                    did_layout = true;
                }
                slot.last_visible = false;
                slot.bound_key = None;
                *slot.bound_wire_id.borrow_mut() = None;
            }
            if slot.last_flash_alpha > 0.0 {
                ui.window.cancel_node_animations(slot.flash_overlay);
                let _ = ui
                    .window
                    .set_visual_style(slot.flash_overlay, VisualStyle::default().with_opacity(0.0));
                slot.last_flash_alpha = 0.0;
                did_content = true;
            }
        }

        let now_unix =
            data_core::time::UnixMillis::new(now_ms).unwrap_or(data_core::time::UnixMillis::ZERO);
        let today = local_today(now_unix, zone);
        let on_screen = engine.visible_window(scroll_y, vp_h, 0);
        let mut slot_wire_ids: Vec<Option<SmolStr>> = vec![None; slot_count];
        for (rel_idx, row_idx) in vis_range.clone().enumerate() {
            if let (Some(slot_idx), DisplayRow::Item { wire_id, .. }) =
                (row_to_slot[rel_idx], &engine.rows[row_idx])
            {
                slot_wire_ids[slot_idx] = Some(wire_id.clone());
            }
        }
        let slot_wire_refs: Vec<Option<&str>> =
            slot_wire_ids.iter().map(|id| id.as_deref()).collect();
        if self.prev_flash_slot_ids.len() < slot_count {
            self.prev_flash_slot_ids.resize(slot_count, None);
        }
        let now_s = ui.window.clock_s();
        let reduce_motion = ui.window.reduce_motion();
        let mut flash_actions = Vec::with_capacity(slot_count);
        flash_tracker.reconcile_slots(
            &slot_wire_refs,
            &self.prev_flash_slot_ids[..slot_count],
            now_s,
            reduce_motion,
            &mut flash_actions,
        );
        self.prev_flash_slot_ids.clear();
        self.prev_flash_slot_ids.extend(slot_wire_ids);

        let search_color = ui.theme.palette.accent;
        let watch_color = ui.theme.palette.warning;

        for (rel_idx, row_idx) in vis_range.enumerate() {
            let Some(slot_idx) = row_to_slot[rel_idx] else {
                continue;
            };
            let row = &engine.rows[row_idx];
            let target_shape = engine.row_shapes[row_idx];
            let target_top = engine.row_offsets[row_idx] - first_row_offset;
            let target_h = engine.row_heights[row_idx];
            let key = row.slot_key();

            let slot = &mut self.slots[slot_idx];
            if !slot.last_visible {
                if set_layout_visible(ui.window, slot.root, true) {
                    did_layout = true;
                }
                slot.last_visible = true;
            }

            let shape_changed = slot.current_shape != Some(target_shape);
            if shape_changed
                || (slot.last_top - target_top).abs() > 0.1
                || (slot.last_height - target_h).abs() > 0.5
                || slot.last_mode != Some(config.view_mode)
            {
                let (mutated_layout, moved_motion) = apply_slot_shape(
                    ui.window,
                    slot,
                    target_shape,
                    config.view_mode,
                    target_top,
                    target_h,
                );
                if mutated_layout {
                    inc_counter(|c| c.slot_layout_mutations += 1);
                    did_layout = true;
                }
                if moved_motion {
                    did_motion = true;
                }
            }
            slot.current_shape = Some(target_shape);

            let is_header = matches!(row, DisplayRow::DayHeader { .. });
            if slot.last_kind_is_header != Some(is_header) {
                slot.last_kind_is_header = Some(is_header);
                if is_header {
                    let _ = ui.window.set_visual_style(
                        slot.day_header_wrap,
                        VisualStyle::default().with_background(ui.theme.palette.section_card),
                    );
                    ui.window
                        .set_pointer_transparent(slot.day_header_wrap, false);

                    let _ = ui
                        .window
                        .set_visual_style(slot.item_wrap, VisualStyle::default().with_opacity(0.0));
                    let _ = ui
                        .window
                        .set_visual_style(slot.accent_bar, VisualStyle::default());
                    ui.window.set_pointer_transparent(slot.item_wrap, true);
                    slot.bookmark_btn.set_active(ui.window, false, &ui.theme);
                    let _ = ui.window.set_visual_style(
                        slot.bookmark_btn.root(),
                        VisualStyle::default().with_opacity(0.0),
                    );
                    ui.window
                        .set_pointer_transparent(slot.bookmark_btn.root(), true);
                    let _ = ui.window.set_visual_style(
                        slot.priority_tag,
                        VisualStyle::default().with_opacity(0.0),
                    );
                    let _ = ui.window.set_visual_style(
                        slot.breaking_tag,
                        VisualStyle::default().with_opacity(0.0),
                    );
                    let _ = ui.window.set_visual_style(
                        slot.cluster_badge,
                        VisualStyle::default().with_opacity(0.0),
                    );
                    let _ = ui.window.set_visual_style(
                        slot.tr_toggle_btn,
                        VisualStyle::default().with_opacity(0.0),
                    );
                    ui.window.set_pointer_transparent(slot.tr_toggle_btn, true);
                    ui.window.set_text_paint_only(slot.meta_source, "");
                    ui.window.set_text_paint_only(slot.priority_tag_label, "");
                    ui.window.set_text_paint_only(slot.breaking_tag_label, "");
                    ui.window.set_text_paint_only(slot.time_label, "");
                    ui.window.set_text_paint_only(slot.title_label, "");
                    ui.window.set_text_paint_only(slot.body_label, "");
                    ui.window.set_text_paint_only(slot.cluster_badge_label, "");
                    ui.window.set_text_paint_only(slot.tr_toggle_label, "");
                    slot.last_selected = false;
                    slot.last_bookmarked = false;
                } else {
                    let _ = ui.window.set_visual_style(
                        slot.day_header_wrap,
                        VisualStyle::default().with_opacity(0.0),
                    );
                    ui.window
                        .set_pointer_transparent(slot.day_header_wrap, true);
                    ui.window.set_text_paint_only(slot.day_header_text, "");
                    ui.window.set_text_paint_only(slot.day_count_text, "");

                    let _ = ui
                        .window
                        .set_visual_style(slot.item_wrap, VisualStyle::default());
                    ui.window.set_pointer_transparent(slot.item_wrap, false);
                }
                did_content = true;
            }

            let (is_selected, is_bookmarked) = match row {
                DisplayRow::Item { wire_id, .. } => (
                    selected_wire_id == Some(wire_id.as_str()),
                    engine.is_bookmarked(wire_id.as_str()),
                ),
                DisplayRow::DayHeader { .. } => (false, false),
            };

            let mode_changed = slot.last_mode != Some(config.view_mode);
            let bound_changed = slot.bound_key.as_ref() != Some(&key);
            let count_changed = match row {
                DisplayRow::DayHeader { count, .. } => slot.last_day_count != *count,
                DisplayRow::Item { cluster_count, .. } => slot.last_cluster_count != *cluster_count,
            };
            let needs_content = bound_changed
                || slot.last_content_epoch != self.content_epoch
                || slot.last_selected != is_selected
                || slot.last_bookmarked != is_bookmarked
                || mode_changed
                || count_changed;

            if needs_content {
                inc_counter(|c| c.slot_content_updates += 1);
                did_content = true;
                slot.bound_key = Some(key);
                slot.last_content_epoch = self.content_epoch;
                slot.last_selected = is_selected;
                slot.last_bookmarked = is_bookmarked;
                match row {
                    DisplayRow::DayHeader { count, .. } => slot.last_day_count = *count,
                    DisplayRow::Item { cluster_count, .. } => {
                        slot.last_cluster_count = *cluster_count;
                    }
                }

                match row {
                    DisplayRow::DayHeader { date, count } => {
                        *slot.bound_wire_id.borrow_mut() = None;
                        if slot.last_mode != Some(config.view_mode) {
                            let title_style = ui
                                .theme
                                .text_style(TextRole::PanelTitle, ui.theme.palette.text_primary);
                            let mut body_style = ui
                                .theme
                                .text_style(TextRole::Body, ui.theme.palette.text_secondary);
                            if config.view_mode == NewsViewMode::Headlines {
                                body_style.wrap = TextWrap::NoWrap;
                                body_style.overflow = TextOverflow::Ellipsis;
                            }
                            ui.window.set_text_content(
                                slot.title_label,
                                TextContent::styled("", title_style),
                            );
                            ui.window.set_text_content(
                                slot.body_label,
                                TextContent::styled("", body_style),
                            );
                            slot.last_mode = Some(config.view_mode);
                            did_layout = true;
                        }
                        let header_label = format_day_header(*date, today, tr);
                        ui.window
                            .set_text_paint_only(slot.day_header_text, header_label);
                        let count_label = tr.format("widget.news.items_total", &[("total", count)]);
                        ui.window
                            .set_text_paint_only(slot.day_count_text, count_label.as_str());
                    }
                    DisplayRow::Item {
                        wire_id,
                        cluster_count,
                    } => {
                        *slot.bound_wire_id.borrow_mut() = Some(wire_id.clone());
                        if let Some(item) = engine.get_by_id(wire_id.as_str()) {
                            let is_priority = (config.alerts.breaking_enabled && item.is_breaking)
                                || !rules
                                    .matched_watch_keywords(item.search_haystack_lower.as_str())
                                    .is_empty();
                            let item_style = if is_selected {
                                VisualStyle::default()
                                    .with_background(ui.theme.palette.control_hover)
                            } else {
                                VisualStyle::default()
                            };
                            let _ = ui.window.set_visual_style(slot.item_wrap, item_style);

                            let bar_style = if item.is_breaking && is_priority {
                                VisualStyle::default().with_background(ui.theme.palette.danger)
                            } else if is_priority {
                                VisualStyle::default().with_background(ui.theme.palette.warning)
                            } else {
                                VisualStyle::default()
                            };
                            let _ = ui.window.set_visual_style(slot.accent_bar, bar_style);

                            let src = format_source_channel(
                                item.raw.source,
                                item.raw.channel.as_deref(),
                                tr,
                            );
                            ui.window.set_text_paint_only(slot.meta_source, src);

                            if is_priority {
                                ui.window.set_text_paint_only(slot.priority_tag_label, " P");
                                let _ = ui.window.set_visual_style(
                                    slot.priority_tag,
                                    VisualStyle::default()
                                        .with_background(ui.theme.palette.section_card)
                                        .with_radius(ui.theme.radius.base),
                                );
                            } else {
                                ui.window.set_text_paint_only(slot.priority_tag_label, "");
                                let _ = ui.window.set_visual_style(
                                    slot.priority_tag,
                                    VisualStyle::default().with_opacity(0.0),
                                );
                            }

                            if item.is_breaking {
                                ui.window.set_text_paint_only(slot.breaking_tag_label, " !");
                                let _ = ui.window.set_visual_style(
                                    slot.breaking_tag,
                                    VisualStyle::default()
                                        .with_background(ui.theme.palette.section_card)
                                        .with_radius(ui.theme.radius.base),
                                );
                            } else {
                                ui.window.set_text_paint_only(slot.breaking_tag_label, "");
                                let _ = ui.window.set_visual_style(
                                    slot.breaking_tag,
                                    VisualStyle::default().with_opacity(0.0),
                                );
                            }

                            let smart_time = format_smart_time_cached(
                                item.local_date,
                                item.hms,
                                item.raw.published_at_ms,
                                now_unix,
                                today,
                                tr,
                            );
                            ui.window.set_text_paint_only(slot.time_label, smart_time);
                            slot.last_time_rendered_ms = now_ms;
                            slot.last_time_bucket_until_ms = next_relative_bucket_boundary_ms(
                                item.raw.published_at_ms,
                                now_unix,
                            );
                            slot.last_time_today = Some(today);
                            if is_selected || is_bookmarked {
                                let _ = ui.window.set_visual_style(
                                    slot.bookmark_btn.root(),
                                    VisualStyle::default(),
                                );
                                slot.bookmark_btn
                                    .set_active(ui.window, is_bookmarked, &ui.theme);
                                ui.window
                                    .set_pointer_transparent(slot.bookmark_btn.root(), false);
                            } else {
                                slot.bookmark_btn.set_active(ui.window, false, &ui.theme);
                                let _ = ui.window.set_visual_style(
                                    slot.bookmark_btn.root(),
                                    VisualStyle::default().with_opacity(0.0),
                                );
                                ui.window
                                    .set_pointer_transparent(slot.bookmark_btn.root(), true);
                            }

                            let tr_state = translations.state_for(wire_id.as_str(), locale);
                            let showing_original =
                                translations.is_showing_original(wire_id.as_str());
                            let (display_title, display_body) = match &tr_state {
                                TranslationEntryState::Ready(translated) if !showing_original => (
                                    translated.title.as_deref().or(item.raw.title.as_deref()),
                                    translated.content.as_str(),
                                ),
                                _ => (item.raw.title.as_deref(), item.raw.content.as_str()),
                            };

                            let is_headlines = config.view_mode == NewsViewMode::Headlines;
                            let relayout_text = if is_headlines {
                                mode_changed
                            } else {
                                mode_changed || shape_changed
                            };
                            if relayout_text {
                                did_layout = true;
                            }
                            let mut title_style = ui
                                .theme
                                .text_style(TextRole::PanelTitle, ui.theme.palette.text_primary);
                            if !is_headlines {
                                title_style = title_style
                                    .with_max_lines(Some(2))
                                    .with_overflow(TextOverflow::Ellipsis);
                            }
                            if !is_headlines && let Some(title) = display_title {
                                let spans = build_highlight_spans(
                                    title,
                                    search_query_lower,
                                    rules.watch_keywords(),
                                    search_color,
                                    watch_color,
                                );
                                apply_slot_text(
                                    ui.window,
                                    slot.title_label,
                                    title,
                                    spans,
                                    title_style,
                                    true,
                                    relayout_text,
                                );
                            } else if relayout_text {
                                ui.window.set_text_content(
                                    slot.title_label,
                                    TextContent::styled("", title_style),
                                );
                            } else {
                                ui.window.set_text_paint_only(slot.title_label, "");
                            }

                            let body_spans = build_highlight_spans(
                                display_body,
                                search_query_lower,
                                rules.watch_keywords(),
                                search_color,
                                watch_color,
                            );
                            let mut body_style = ui
                                .theme
                                .text_style(TextRole::Body, ui.theme.palette.text_secondary);
                            if is_headlines {
                                body_style.wrap = TextWrap::NoWrap;
                                body_style.overflow = TextOverflow::Ellipsis;
                            } else {
                                body_style = body_style
                                    .with_max_lines(Some(4))
                                    .with_overflow(TextOverflow::Ellipsis);
                            }
                            apply_slot_text(
                                ui.window,
                                slot.body_label,
                                display_body,
                                body_spans,
                                body_style,
                                true,
                                relayout_text,
                            );
                            slot.last_mode = Some(config.view_mode);

                            if !is_headlines {
                                let show_cluster = *cluster_count > 1;
                                if set_layout_visible(ui.window, slot.cluster_badge, show_cluster) {
                                    did_layout = true;
                                }
                                if show_cluster {
                                    let extra = cluster_count.saturating_sub(1);
                                    let clabel = tr.format(
                                        "widget.news.cluster_plus_sources",
                                        &[("count", &extra)],
                                    );
                                    ui.window.set_text_paint_only(
                                        slot.cluster_badge_label,
                                        clabel.as_str(),
                                    );
                                    let _ = ui.window.set_visual_style(
                                        slot.cluster_badge,
                                        VisualStyle::default()
                                            .with_background(ui.theme.palette.section_card)
                                            .with_radius(ui.theme.radius.base),
                                    );
                                } else {
                                    ui.window.set_text_paint_only(slot.cluster_badge_label, "");
                                    let _ = ui.window.set_visual_style(
                                        slot.cluster_badge,
                                        VisualStyle::default().with_opacity(0.0),
                                    );
                                }

                                let show_tr_pill = matches!(
                                    tr_state,
                                    TranslationEntryState::Ready(_)
                                        | TranslationEntryState::Pending
                                );
                                if set_layout_visible(ui.window, slot.tr_toggle_btn, show_tr_pill) {
                                    did_layout = true;
                                }
                                if show_tr_pill {
                                    let badge_txt =
                                        if matches!(tr_state, TranslationEntryState::Pending) {
                                            SmolStr::new_static("…")
                                        } else if showing_original {
                                            tr.text("widget.news.translate_original_badge")
                                        } else {
                                            SmolStr::new_static("译")
                                        };
                                    ui.window
                                        .set_text_paint_only(slot.tr_toggle_label, badge_txt);
                                    let _ = ui.window.set_visual_style(
                                        slot.tr_toggle_btn,
                                        VisualStyle::default()
                                            .with_background(ui.theme.palette.section_card)
                                            .with_radius(ui.theme.radius.base),
                                    );
                                    ui.window.set_pointer_transparent(slot.tr_toggle_btn, false);
                                } else {
                                    ui.window.set_text_paint_only(slot.tr_toggle_label, "");
                                    let _ = ui.window.set_visual_style(
                                        slot.tr_toggle_btn,
                                        VisualStyle::default().with_opacity(0.0),
                                    );
                                    ui.window.set_pointer_transparent(slot.tr_toggle_btn, true);
                                }
                            }
                        }
                    }
                }
            } else if on_screen.contains(&row_idx)
                && let DisplayRow::Item { wire_id, .. } = row
                && (slot.last_time_today != Some(today)
                    || now_ms < slot.last_time_rendered_ms
                    || slot.last_time_bucket_until_ms.is_some_and(|b| now_ms >= b))
                && let Some(item) = engine.get_by_id(wire_id.as_str())
            {
                let smart_time = format_smart_time_cached(
                    item.local_date,
                    item.hms,
                    item.raw.published_at_ms,
                    now_unix,
                    today,
                    tr,
                );
                if ui
                    .window
                    .set_text_paint_only(slot.time_label, smart_time.as_str())
                {
                    did_content = true;
                }
                slot.last_time_rendered_ms = now_ms;
                slot.last_time_bucket_until_ms =
                    next_relative_bucket_boundary_ms(item.raw.published_at_ms, now_unix);
                slot.last_time_today = Some(today);
            }

            if let Some(action) = flash_actions.get(slot_idx).copied() {
                match action {
                    NewsSlotFlashAction::TriggerFresh {
                        kind,
                        peak_opacity,
                        duration_s,
                    } => {
                        let flash_bg = match kind {
                            NewsFlashKind::Priority => ui.theme.palette.warning,
                            NewsFlashKind::Standard => ui.theme.palette.accent,
                        };
                        let _ = ui.window.set_visual_style(
                            slot.flash_overlay,
                            VisualStyle::default().with_background(flash_bg),
                        );
                        slot.last_flash_kind = Some(kind);
                        ui.window.animate_scalar(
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
                        slot.last_flash_alpha = peak_opacity;
                        did_motion = true;
                    }
                    NewsSlotFlashAction::TransferRemaining {
                        kind,
                        from_opacity,
                        remaining_s,
                    } => {
                        if slot.last_flash_kind != Some(kind) {
                            let flash_bg = match kind {
                                NewsFlashKind::Priority => ui.theme.palette.warning,
                                NewsFlashKind::Standard => ui.theme.palette.accent,
                            };
                            let _ = ui.window.set_visual_style(
                                slot.flash_overlay,
                                VisualStyle::default().with_background(flash_bg),
                            );
                            slot.last_flash_kind = Some(kind);
                        }
                        ui.window.animate_scalar(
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
                        slot.last_flash_alpha = from_opacity;
                        did_motion = true;
                    }
                    NewsSlotFlashAction::KeepRunning => {}
                    NewsSlotFlashAction::EnsureOff => {
                        if slot.last_flash_alpha > 0.0 {
                            ui.window.cancel_node_animations(slot.flash_overlay);
                            let _ = ui.window.set_visual_style(
                                slot.flash_overlay,
                                VisualStyle::default().with_opacity(0.0),
                            );
                            slot.last_flash_alpha = 0.0;
                            did_content = true;
                        }
                    }
                }
            }
        }

        let suppress_sticky =
            scroll_y <= 0.5 && matches!(engine.rows.first(), Some(DisplayRow::DayHeader { .. }));
        if !suppress_sticky
            && let Some(StickyHeaderState { date, push_y }) = engine.sticky_day_header_at(scroll_y)
        {
            if !self.last_sticky_visible || self.last_sticky_date != Some(date) {
                let sticky_bg = blend_over(ui.theme.palette.glass_panel, ui.theme.palette.canvas);
                let _ = ui.window.set_visual_style(
                    self.sticky_root,
                    VisualStyle::default().with_background(sticky_bg),
                );
            }
            if !self.last_sticky_visible {
                self.last_sticky_visible = true;
                did_content = true;
            }
            if (self.last_sticky_push_y - push_y).abs() > 0.01 {
                ui.window
                    .set_motion_scalar(self.sticky_root, PropertyKind::TranslateY, push_y);
                self.last_sticky_push_y = push_y;
                did_motion = true;
            }
            if self.last_sticky_date != Some(date) {
                self.last_sticky_date = Some(date);
                let label = format_day_header(date, today, tr);
                ui.window.set_text_paint_only(self.sticky_text, label);
                let day_count = engine
                    .rows
                    .iter()
                    .find_map(|r| match r {
                        DisplayRow::DayHeader { date: d, count } if *d == date => Some(*count),
                        _ => None,
                    })
                    .unwrap_or(0);
                let count_label = tr.format("widget.news.items_total", &[("total", &day_count)]);
                ui.window
                    .set_text_paint_only(self.sticky_count, count_label.as_str());
                did_content = true;
            }
        } else if self.last_sticky_visible {
            self.last_sticky_visible = false;
            let _ = ui
                .window
                .set_visual_style(self.sticky_root, VisualStyle::default().with_opacity(0.0));
            ui.window.set_motion_scalar(
                self.sticky_root,
                PropertyKind::TranslateY,
                PARK_OFFSCREEN_Y,
            );
            ui.window.set_text_paint_only(self.sticky_text, "");
            ui.window.set_text_paint_only(self.sticky_count, "");
            self.last_sticky_push_y = PARK_OFFSCREEN_Y;
            self.last_sticky_date = None;
            did_motion = true;
            did_content = true;
        }

        let _ = vp_w;
        self.scrollbar
            .sync(ui.window, vp_h, engine.total_height, scroll_y);

        if did_motion && !did_layout && !did_content {
            inc_counter(|c| c.motion_only_frames += 1);
        }
    }

    pub fn sync_inspector(
        &mut self,
        ui: &mut UiContext<'_>,
        viewport_width_px: f32,
        splitter_ratio: f32,
        data: Option<InspectorRenderData<'_>>,
        tr: &Translate,
    ) {
        self.last_viewport_width = viewport_width_px;
        self.split_width_cell.set(viewport_width_px.max(1.0));
        self.split_ratio_cell
            .set(clamp_splitter_ratio(splitter_ratio));
        let is_wide = viewport_width_px >= INSPECTOR_DOCK_BREAKPOINT_PX;

        let Some(data) = data else {
            self.docked_inspector_visible = false;
            set_layout_visible(ui.window, self.splitter_handle, false);
            set_layout_visible(ui.window, self.docked_inspector_pane, false);
            if let Some(modal) = self.modal_inspector.take() {
                modal.close(ui);
            }
            self.set_feed_pane_width_full(ui.window);
            return;
        };

        if is_wide {
            if let Some(modal) = self.modal_inspector.take() {
                modal.close(ui);
            }
            self.docked_inspector_visible = true;
            set_layout_visible(ui.window, self.splitter_handle, true);
            set_layout_visible(ui.window, self.docked_inspector_pane, true);

            let clamped = clamp_splitter_ratio(splitter_ratio);
            let feed_w = (viewport_width_px * clamped).round().max(180.0);
            let feed_style = ui
                .window
                .layout_style(self.feed_pane)
                .unwrap_or_default()
                .flex_grow(0.0)
                .flex_shrink(0.0)
                .width(px(feed_w))
                .height_percent(1.0);
            let _ = ui.window.set_layout_style(self.feed_pane, feed_style);

            if self.docked_inspector.is_none() {
                inc_counter(|c| c.inspector_rebuilds += 1);
                let action_cb = Rc::clone(&self.on_action);
                let body = NewsInspectorBodyDom::mount(
                    ui,
                    self.docked_inspector_pane,
                    tr,
                    Rc::new(move |act| action_cb(NewsUiAction::Inspector(act))),
                );
                self.docked_inspector = Some(body);
            }
            if let Some(body) = &mut self.docked_inspector {
                body.sync(ui, &data);
            }
        } else {
            self.docked_inspector_visible = false;
            set_layout_visible(ui.window, self.splitter_handle, false);
            set_layout_visible(ui.window, self.docked_inspector_pane, false);
            self.set_feed_pane_width_full(ui.window);

            if let Some(existing) = &self.modal_inspector
                && existing.is_externally_dismissed(ui)
                && let Some(modal) = self.modal_inspector.take()
            {
                modal.close(ui);
            }

            if self.modal_inspector.is_none() {
                inc_counter(|c| c.inspector_rebuilds += 1);
                let action_cb = Rc::clone(&self.on_action);
                let dismiss_cb = Rc::clone(&self.on_action);
                let modal = NewsModalInspectorDom::open(
                    ui,
                    tr,
                    Rc::new(move |act| action_cb(NewsUiAction::Inspector(act))),
                    Rc::new(move || dismiss_cb(NewsUiAction::Inspector(InspectorAction::Close))),
                );
                self.modal_inspector = Some(modal);
            }
            if let Some(modal) = &mut self.modal_inspector {
                modal.sync(ui, &data);
            }
        }
    }

    pub fn open_row_context_menu(
        &self,
        ui: &mut UiContext<'_>,
        pos: LogicalPoint,
        wire_id: SmolStr,
        is_bookmarked: bool,
        has_url: bool,
        url: Option<SmolStr>,
        channel: Option<SmolStr>,
        is_translated_showing: bool,
        tr: &Translate,
    ) {
        let items = vec![
            MenuEntry::Item(MenuItem::new("open", tr.text("widget.news.open_detail"))),
            MenuEntry::Item(MenuItem::new("copy", tr.text("widget.news.copy_content"))),
            MenuEntry::Item(
                MenuItem::new("link", tr.text("widget.news.open_link")).disabled(!has_url),
            ),
            MenuEntry::Item(MenuItem::new(
                "bookmark",
                if is_bookmarked {
                    tr.text("widget.news.bookmark_remove")
                } else {
                    tr.text("widget.news.bookmark_add")
                },
            )),
            MenuEntry::Item(MenuItem::new(
                "translate",
                if is_translated_showing {
                    tr.text("widget.news.translate_show_original")
                } else {
                    tr.text("widget.news.translate_action")
                },
            )),
            MenuEntry::Item(
                MenuItem::new("block", tr.text("widget.news.block_channel"))
                    .disabled(channel.is_none()),
            ),
        ];
        let cb = Rc::clone(&self.on_action);
        ContextMenu::new(items).open_at(ui, pos, move |id| match id.as_str() {
            "open" => cb(NewsUiAction::OpenRowDetail(wire_id.clone())),
            "copy" => cb(NewsUiAction::CopyRow(wire_id.clone())),
            "link" => {
                if let Some(u) = &url {
                    cb(NewsUiAction::OpenRowUrl(u.clone()));
                }
            }
            "bookmark" => cb(NewsUiAction::ToggleBookmark(wire_id.clone())),
            "translate" => cb(NewsUiAction::ToggleRowTranslation(wire_id.clone())),
            "block" => {
                if let Some(ch) = &channel {
                    cb(NewsUiAction::BlockChannel(ch.clone()));
                }
            }
            _ => {}
        });
    }

    fn set_feed_pane_width_full(&self, window: &mut Window) {
        let current = window.layout_style(self.feed_pane).unwrap_or_default();
        if current.taffy.flex_grow != 1.0 {
            let next = current.flex_grow(1.0).flex_shrink(1.0).width_percent(1.0);
            let _ = window.set_layout_style(self.feed_pane, next);
        }
    }

    fn ensure_slot_pool(&mut self, ui: &mut UiContext<'_>, desired: usize) {
        let target = desired.min(MAX_FEED_POOL_SLOTS);
        if self.slots.len() >= target {
            return;
        }
        if self.slots.is_empty() {
            inc_counter(|c| c.slot_pool_rebuilds += 1);
        }
        while self.slots.len() < target {
            let slot = create_feed_slot(ui, self.rows_layer, &self.on_action);
            self.slots.push(slot);
        }
    }

    pub const fn body_root(&self) -> NodeId {
        self.root
    }

    pub const fn rows_viewport(&self) -> NodeId {
        self.rows_viewport
    }

    pub const fn rows_layer(&self) -> NodeId {
        self.rows_layer
    }

    pub const fn jump_pill_node(&self) -> NodeId {
        self.jump_pill
    }

    pub fn row_slot_count(&self) -> usize {
        self.slots.len()
    }

    pub fn row_slot_root(&self, idx: usize) -> Option<NodeId> {
        self.slots.get(idx).map(|s| s.root)
    }

    pub fn row_slot_key(&self, idx: usize) -> Option<&RowSlotKey> {
        self.slots.get(idx).and_then(|s| s.bound_key.as_ref())
    }

    pub fn row_slot_wire_id(&self, idx: usize) -> Option<SmolStr> {
        let slot = self.slots.get(idx)?;
        match slot.bound_key.as_ref() {
            Some(RowSlotKey::Item(id)) => Some(id.clone()),
            _ => None,
        }
    }

    pub const fn docked_inspector_open(&self) -> bool {
        self.docked_inspector_visible
    }

    pub const fn modal_inspector_open(&self) -> bool {
        self.modal_inspector.is_some()
    }

    pub const fn filter_trigger_node(&self) -> NodeId {
        self.toolbar.filter_btn.root()
    }

    pub const fn alerts_trigger_node(&self) -> NodeId {
        self.toolbar.alerts_btn.root()
    }
}

fn create_feed_slot(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    on_action: &Rc<dyn Fn(NewsUiAction)>,
) -> FeedRowSlot {
    let bound_wire_id = Rc::new(RefCell::new(None::<SmolStr>));

    let root_layout = LayoutStyle::default()
        .absolute()
        .inset_xy(px(0.0), px(0.0))
        .display_none()
        .width_percent(1.0)
        .height(px(DAY_HEADER_HEIGHT_PX));
    let root = ui.mount_box(parent, root_layout, VisualStyle::default());

    let day_header_wrap = ui.mount_box(
        root,
        LayoutStyle::default()
            .absolute()
            .inset_all(px(0.0))
            .row()
            .align_center()
            .justify_between()
            .padding(LogicalEdges::xy(ui.theme.spacing.sm, px(0.0))),
        VisualStyle::default().with_opacity(0.0),
    );
    ui.window.set_pointer_transparent(day_header_wrap, true);
    let day_header_text = ui.mount_text(
        day_header_wrap,
        "",
        TextRole::ControlLabel,
        ui.theme.palette.text_secondary,
        LayoutStyle::default(),
    );
    let day_count_text = ui.mount_text_styled(
        day_header_wrap,
        "",
        ui.theme
            .text_style(TextRole::Meta, ui.theme.palette.text_muted)
            .tabular(),
        LayoutStyle::default(),
    );

    let item_wrap = ui.mount_box(
        root,
        LayoutStyle::default().absolute().inset_all(px(0.0)).row(),
        VisualStyle::default().with_opacity(0.0),
    );
    ui.window.set_pointer_transparent(item_wrap, true);

    for phase in [EventPhase::Target, EventPhase::Bubble] {
        let wire_ref = Rc::clone(&bound_wire_id);
        let act_cb = Rc::clone(on_action);
        ui.window
            .on_event(item_wrap, phase, move |ev, _| match ev.event {
                RoutedEvent::Click {
                    button: PointerButton::Primary,
                    ..
                } => {
                    if let Some(id) = wire_ref.borrow().clone() {
                        act_cb(NewsUiAction::SelectRow(id));
                        return Propagation::Stop;
                    }
                    Propagation::Continue
                }
                RoutedEvent::PointerDown {
                    button: PointerButton::Secondary,
                    position,
                    ..
                } => {
                    if let Some(id) = wire_ref.borrow().clone() {
                        act_cb(NewsUiAction::ContextMenu {
                            wire_id: id,
                            position,
                        });
                        return Propagation::Stop;
                    }
                    Propagation::Continue
                }
                RoutedEvent::PointerUp {
                    button: PointerButton::Secondary,
                    ..
                }
                | RoutedEvent::Click {
                    button: PointerButton::Secondary,
                    ..
                } => Propagation::Stop,
                _ => Propagation::Continue,
            });
    }

    let flash_overlay = ui.mount_box(
        item_wrap,
        LayoutStyle::default().absolute().inset_all(px(0.0)),
        VisualStyle::default().with_opacity(0.0),
    );
    ui.window.set_pointer_transparent(flash_overlay, true);

    let accent_bar = ui.mount_box(
        item_wrap,
        LayoutStyle::default()
            .width(px(3.0))
            .height_percent(1.0)
            .flex_shrink(0.0),
        VisualStyle::default(),
    );

    let content_col = ui.mount_box(
        item_wrap,
        LayoutStyle::default()
            .column()
            .flex_grow(1.0)
            .min_width(px(0.0))
            .padding(LogicalEdges::xy(ui.theme.spacing.sm, ui.theme.spacing.xs))
            .gap(ui.theme.spacing.xxs, ui.theme.spacing.xxs),
        VisualStyle::default(),
    );

    let top_row = ui.mount_box(
        content_col,
        LayoutStyle::default()
            .row()
            .align_center()
            .justify_between()
            .width_percent(1.0)
            .gap(ui.theme.spacing.xs, ui.theme.spacing.xs),
        VisualStyle::default(),
    );

    let meta_left = ui.mount_box(
        top_row,
        LayoutStyle::default()
            .row()
            .align_center()
            .min_width(px(0.0))
            .flex_shrink(1.0),
        VisualStyle::default(),
    );

    let meta_source = ui.mount_text(
        meta_left,
        "",
        TextRole::Meta,
        ui.theme.palette.text_muted,
        LayoutStyle::default(),
    );
    let (priority_tag, priority_tag_label) =
        create_inline_tag(ui, meta_left, ui.theme.palette.warning);
    let (breaking_tag, breaking_tag_label) =
        create_inline_tag(ui, meta_left, ui.theme.palette.danger);

    let meta_right = ui.mount_box(
        top_row,
        LayoutStyle::default()
            .row()
            .align_center()
            .gap(ui.theme.spacing.xxs, ui.theme.spacing.xxs)
            .flex_shrink(0.0),
        VisualStyle::default(),
    );

    let time_label = ui.mount_text_styled(
        meta_right,
        "",
        ui.theme
            .text_style(TextRole::Meta, ui.theme.palette.text_muted)
            .tabular(),
        LayoutStyle::default(),
    );

    let bm_wire = Rc::clone(&bound_wire_id);
    let bm_cb = Rc::clone(on_action);
    let bookmark_btn = IconButton::new(IconName::Star, "bookmark")
        .size(ControlSize::Xs)
        .style(IconButtonStyle::TintOnly)
        .mount_with(ui, meta_right, move || {
            if let Some(id) = bm_wire.borrow().clone() {
                bm_cb(NewsUiAction::ToggleBookmark(id));
            }
        });
    let _ = ui.window.set_visual_style(
        bookmark_btn.root(),
        VisualStyle::default().with_opacity(0.0),
    );
    ui.window.set_pointer_transparent(bookmark_btn.root(), true);

    let title_label = ui.mount_text_styled(
        content_col,
        "",
        ui.theme
            .text_style(TextRole::PanelTitle, ui.theme.palette.text_primary)
            .with_max_lines(Some(2))
            .with_overflow(TextOverflow::Ellipsis),
        LayoutStyle::default().width_percent(1.0).min_width(px(0.0)),
    );
    let body_label = ui.mount_text_styled(
        content_col,
        "",
        ui.theme
            .text_style(TextRole::Body, ui.theme.palette.text_secondary)
            .with_max_lines(Some(4))
            .with_overflow(TextOverflow::Ellipsis),
        LayoutStyle::default().width_percent(1.0).min_width(px(0.0)),
    );

    let footer_row = ui.mount_box(
        content_col,
        LayoutStyle::default()
            .display_none()
            .row()
            .align_center()
            .gap(ui.theme.spacing.xs, ui.theme.spacing.xs),
        VisualStyle::default(),
    );

    let cluster_badge_box = ui.mount_box(
        footer_row,
        LayoutStyle::default().padding(LogicalEdges::xy(ui.theme.spacing.xs, px(1.0))),
        VisualStyle::default().with_opacity(0.0),
    );
    let cluster_badge_label = ui.mount_text_styled(
        cluster_badge_box,
        "",
        ui.theme
            .text_style(TextRole::Meta, ui.theme.palette.text_muted)
            .tabular(),
        LayoutStyle::default(),
    );

    let tr_toggle_btn = ui.mount_box(
        footer_row,
        LayoutStyle::default()
            .align_center()
            .justify_center()
            .padding(LogicalEdges::xy(ui.theme.spacing.xs, px(1.0))),
        VisualStyle::default().with_opacity(0.0),
    );
    ui.window.set_pointer_transparent(tr_toggle_btn, true);
    {
        let tr_wire = Rc::clone(&bound_wire_id);
        let tr_cb = Rc::clone(on_action);
        wire_click_handler(ui, tr_toggle_btn, false, move || {
            if let Some(id) = tr_wire.borrow().clone() {
                tr_cb(NewsUiAction::ToggleRowTranslation(id));
            }
        });
    }
    let tr_toggle_label = ui.mount_text(
        tr_toggle_btn,
        "",
        TextRole::Meta,
        ui.theme.palette.accent,
        LayoutStyle::default(),
    );

    FeedRowSlot {
        root,
        day_header_wrap,
        day_header_text,
        day_count_text,
        item_wrap,
        accent_bar,
        flash_overlay,
        meta_source,
        priority_tag,
        priority_tag_label,
        breaking_tag,
        breaking_tag_label,
        time_label,
        bookmark_btn,
        title_label,
        body_label,
        footer_row,
        cluster_badge: cluster_badge_box,
        cluster_badge_label,
        tr_toggle_btn,
        tr_toggle_label,
        bound_wire_id,
        bound_key: None,
        current_shape: None,
        last_visible: false,
        last_kind_is_header: None,
        last_shape_flags: None,
        last_mode: None,
        last_top: 0.0,
        last_height: DAY_HEADER_HEIGHT_PX,
        last_selected: false,
        last_bookmarked: false,
        last_flash_alpha: 0.0,
        last_flash_kind: None,
        last_content_epoch: 0,
        last_day_count: 0,
        last_cluster_count: 0,
        last_time_rendered_ms: 0,
        last_time_bucket_until_ms: None,
        last_time_today: None,
    }
}

fn apply_slot_shape(
    window: &mut Window,
    slot: &mut FeedRowSlot,
    shape: RowShapeKey,
    view_mode: NewsViewMode,
    top_px: f32,
    height_px: f32,
) -> (bool, bool) {
    let mut mutated_layout = false;
    if (slot.last_top - top_px).abs() > 0.1 || (slot.last_height - height_px).abs() > 0.5 {
        let root_style = window
            .layout_style(slot.root)
            .unwrap_or_default()
            .inset_xy(px(0.0), px(top_px))
            .height(px(height_px));
        let _ = window.set_layout_style(slot.root, root_style);
        slot.last_top = top_px;
        slot.last_height = height_px;
        mutated_layout = true;
    }

    let next_flags = match view_mode {
        NewsViewMode::Headlines => Some((false, true, false)),
        NewsViewMode::Feed => match shape {
            RowShapeKey::Item {
                title_lines,
                body_lines,
                has_footer,
                ..
            } => Some((title_lines > 0, body_lines > 0, has_footer)),
            RowShapeKey::DayHeader => None,
        },
    };
    if let Some(flags) = next_flags
        && slot.last_shape_flags != Some(flags)
    {
        let mut changed = false;
        changed |= set_layout_visible(window, slot.title_label, flags.0);
        changed |= set_layout_visible(window, slot.body_label, flags.1);
        changed |= set_layout_visible(window, slot.footer_row, flags.2);
        slot.last_shape_flags = Some(flags);
        mutated_layout |= changed;
    }

    (mutated_layout, false)
}

fn create_inline_tag(ui: &mut UiContext<'_>, parent: NodeId, color: Color) -> (NodeId, NodeId) {
    let wrap = ui.mount_box(
        parent,
        LayoutStyle::default(),
        VisualStyle::default().with_opacity(0.0),
    );
    let label = ui.mount_text(wrap, "", TextRole::Meta, color, LayoutStyle::default());
    (wrap, label)
}

fn mount_section_label(ui: &mut UiContext<'_>, parent: NodeId, text: SmolStr) {
    let _ = ui.mount_text(
        parent,
        text,
        TextRole::ControlLabel,
        ui.theme.palette.text_secondary,
        LayoutStyle::default(),
    );
}

fn mount_input_row(ui: &mut UiContext<'_>, parent: NodeId) -> NodeId {
    ui.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .align_center()
            .width_percent(1.0)
            .gap(ui.theme.spacing.xs, ui.theme.spacing.xs),
        VisualStyle::default(),
    )
}

fn mount_chip_wrap(ui: &mut UiContext<'_>, parent: NodeId) -> NodeId {
    ui.mount_box(
        parent,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .gap(ui.theme.spacing.xxs, ui.theme.spacing.xxs),
        VisualStyle::default(),
    )
}

fn mount_chip_pool(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    on_remove: impl Fn(SmolStr) + 'static,
) -> Vec<ChipSlot> {
    let cb = Rc::new(on_remove);
    let mut chips = Vec::with_capacity(MAX_FILTER_CHIPS);
    for _ in 0..MAX_FILTER_CHIPS {
        let value = Rc::new(RefCell::new(SmolStr::default()));
        let row = ui.mount_box(
            parent,
            LayoutStyle::default()
                .display_none()
                .row()
                .align_center()
                .justify_between()
                .width_percent(1.0)
                .padding(LogicalEdges::xy(ui.theme.spacing.xs, ui.theme.spacing.xxs)),
            VisualStyle::default()
                .with_background(ui.theme.palette.section_card)
                .with_border(px(1.0), ui.theme.palette.divider)
                .with_radius(ui.theme.radius.base),
        );
        let label = ui.mount_text(
            row,
            "",
            TextRole::Meta,
            ui.theme.palette.text_primary,
            LayoutStyle::default(),
        );
        let val_ref = Rc::clone(&value);
        let cb_ref = Rc::clone(&cb);
        let _rm = IconButton::new(IconName::Close, "remove")
            .size(ControlSize::Xs)
            .style(IconButtonStyle::TintOnly)
            .mount_with(ui, row, move || {
                let v = val_ref.borrow().clone();
                if !v.is_empty() {
                    cb_ref(v);
                }
            });
        chips.push(ChipSlot { row, label, value });
    }
    chips
}

fn sync_chip_pool(window: &mut Window, chips: &[ChipSlot], values: &[SmolStr]) {
    for (idx, chip) in chips.iter().enumerate() {
        if let Some(val) = values.get(idx) {
            *chip.value.borrow_mut() = val.clone();
            set_layout_visible(window, chip.row, true);
            window.set_text_paint_only(chip.label, val.as_str());
        } else {
            *chip.value.borrow_mut() = SmolStr::default();
            set_layout_visible(window, chip.row, false);
        }
    }
}

fn selected_channel_indices(channels: &[SmolStr], selected: &[SmolStr]) -> Vec<usize> {
    selected
        .iter()
        .filter_map(|sel| {
            channels
                .iter()
                .position(|ch| ch.eq_ignore_ascii_case(sel.as_str()))
        })
        .collect()
}

fn check_state(checked: bool) -> CheckState {
    if checked {
        CheckState::Checked
    } else {
        CheckState::Unchecked
    }
}

fn alert_scope_index(scope: NewsAlertScope) -> usize {
    match scope {
        NewsAlertScope::AllMatched => 0,
        NewsAlertScope::PriorityOnly => 1,
    }
}

fn apply_slot_text(
    window: &mut Window,
    node: NodeId,
    text: &str,
    spans: Vec<TextSpan>,
    style: TextStyle,
    force_style: bool,
    relayout: bool,
) {
    if relayout {
        let mut content = TextContent::styled(text, style);
        content.spans = spans;
        window.set_text_content(node, content);
    } else if spans.is_empty() && !force_style {
        window.set_text_paint_only(node, text);
    } else {
        let mut content = TextContent::styled(text, style);
        content.spans = spans;
        window.set_text_content_paint_only(node, content);
    }
}

fn set_layout_visible(window: &mut Window, node: NodeId, visible: bool) -> bool {
    let mut style = window.layout_style(node).unwrap_or_default();
    if style.is_display_none() == visible {
        if visible {
            style.taffy.display = LayoutStyle::default().taffy.display;
        } else {
            style = style.display_none();
        }
        let _ = window.set_layout_style(node, style);
        true
    } else {
        false
    }
}

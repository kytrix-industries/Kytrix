use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use data_core::time::UnixMillis;
use i18n::t;
use kytrix_model::domains::{CalendarCategory, CalendarDate, CalendarImportance};
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    animation::{Easing, PropertyKind, RepeatMode, TransitionCurve},
    app::{LocalLayer, Window},
    color::Color,
    controls::{
        button::{Button, ButtonHandle, ButtonTone},
        forms::{FormField, SettingRow},
        input::{SearchInput, SearchInputHandle, TextInput},
        menu::{ContextMenu, MenuEntry, MenuHandle, MenuItem},
        overlay::{HoverCard, PersistentHoverCardHandle, Popover, PopoverHandle},
        pane::{PaneFooter, PaneToolbar},
        scrollbar::{OverlayScrollbar, OverlayScrollbarHandle},
        select::{
            MultiCombobox, MultiComboboxHandle, MultiSelect, MultiSelectHandle, Select,
            SelectHandle, SelectOption,
        },
        toggle::{Switch, SwitchHandle},
    },
    event::{KeyCode, PointerButton},
    interaction::{EventPhase, PopupAlign, PopupId, PopupSide, Propagation, RoutedEvent},
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        interactive::{attach_row_motion, wire_click_handler},
        surface::Separator,
    },
    math::{LogicalEdges, LogicalPoint, LogicalPx, LogicalRect, clamp_f32, px},
    runtime::types::Dispatcher,
    style::{Cursor, LayoutStyle, NodeStateStyle, StateStyleTarget, VisualStyle},
    text::shaper::{TextAlign, TextOverflow, TextStyle, TextWrap},
    theme::{ControlSize, IconSize, SurfaceRole, TextRole, Theme, blend_over},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::{
    chart::outcome_color,
    clock::{
        IMMINENT_WINDOW_MS, format_calendar_date, format_countdown_hms, format_imminent_badge,
        local_date_and_hhmm, local_today, next_countdown_or_elapsed_boundary_ms,
        next_imminent_bucket_boundary_ms, parse_calendar_date,
    },
    config::{
        AlertConfig, AlertScope, CategoryMask, DateRangePreset, EconomicCalendarConfig,
        HistoryPeriod, ImportanceMask, PreReleaseLeadTime,
    },
    countries::{COUNTRIES, RegionPreset},
    engine::{
        BeatOutcome, CalendarEngine, DisplayRow, IndexedEvent, NextUpKind, NextUpMatch, RowHeights,
    },
    flash::{CalendarFlashTracker, CalendarSlotFlashAction},
    format::{
        format_countdown_or_elapsed, format_custom_date_range, format_day_header, format_hhmm,
        format_local_datetime, format_revised_from, format_revision_diff, format_timezone_label,
        format_utc_datetime, localized_category, localized_country_name, localized_importance,
    },
    inspector::{InspectorAction, InspectorBodyDom},
};

fn ls() -> LayoutStyle {
    LayoutStyle::default()
}

fn row_c(gap: f32) -> LayoutStyle {
    ls().row().align_center().gap(px(gap), px(0.0))
}

fn row_w(gap: f32) -> LayoutStyle {
    ls().row().width_percent(1.0).gap(px(gap), px(0.0))
}

fn col_w(gap: f32) -> LayoutStyle {
    ls().column().width_percent(1.0).gap(px(0.0), px(gap))
}

fn bg_vis(bg: Color, r: LogicalPx) -> VisualStyle {
    VisualStyle::default().with_background(bg).with_radius(r)
}

fn mount_box_plain(ui: &mut UiContext<'_>, parent: NodeId, layout: LayoutStyle) -> NodeId {
    ui.mount_box(parent, layout, VisualStyle::default())
}

fn box_bg(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    layout: LayoutStyle,
    bg: Color,
    radius: LogicalPx,
) -> NodeId {
    ui.mount_box(parent, layout, bg_vis(bg, radius))
}

fn mount_ellipsis(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    text: SmolStr,
    role: TextRole,
    color: Color,
) -> NodeId {
    let mut st = ui.theme.text_style(role, color);
    st.wrap = TextWrap::NoWrap;
    st.overflow = TextOverflow::Ellipsis;
    st.max_lines = Some(1);
    let n = ui.mount_text_styled(
        parent,
        text,
        st,
        ls().flex_grow(1.0).flex_shrink(1.0).min_width(px(0.0)),
    );
    ui.window.set_pointer_transparent(n, true);
    n
}

pub const LIST_WIDE_BREAKPOINT_PX: f32 = 640.0;
pub const LIST_MEDIUM_BREAKPOINT_PX: f32 = 460.0;
pub const INSPECTOR_DOCK_BREAKPOINT_PX: f32 = 800.0;

const TOOLBAR_HYSTERESIS_PX: f32 = 8.0;
const TOOLBAR_SEARCH_MIN_W_PX: f32 = 88.0;
const TOOLBAR_CHROME_OVERHEAD_PX: f32 = 20.0;
const TOOLBAR_DATE_PRESET_W_PX: f32 = 100.0;
const TOOLBAR_DATE_CUSTOM_W_PX: f32 = 188.0;
const TOOLBAR_RIGHT_IDLE_W_PX: f32 = 48.0;
const TOOLBAR_RIGHT_BADGE_W_PX: f32 = 64.0;
const HEADER_HEIGHT_PX: f32 = 24.0;
const NEXT_UP_HEIGHT_PX: f32 = 24.0;
const STICKY_HEADER_HEIGHT_PX: f32 = 28.0;

const PIN_COL_W: f32 = 24.0;
const TIME_COL_W: f32 = 76.0;
const COUNTRY_COL_W: f32 = 46.0;
const IMP_COL_W: f32 = 26.0;
const ACTUAL_COL_W: f32 = 64.0;
const SURPRISE_COL_W: f32 = 58.0;
const FORECAST_COL_W: f32 = 60.0;
const PREVIOUS_COL_W: f32 = 66.0;
const COL_GAP_PX: f32 = 4.0;
const ROW_PAD_X_PX: f32 = 8.0;

const HOVER_CARD_WIDTH_PX: f32 = 268.0;
const FILTER_POPOVER_WIDTH_PX: f32 = 360.0;
const DATE_POPOVER_WIDTH_PX: f32 = 276.0;
const ALERT_POPOVER_WIDTH_PX: f32 = 360.0;
const POPOVER_CONTROL_WIDTH_PX: f32 = 176.0;
const COUNTRY_COMBO_POPUP_MIN_WIDTH_PX: f32 = 240.0;
const CATEGORY_SELECT_POPUP_MIN_WIDTH_PX: f32 = 200.0;
const ALERT_SCOPE_POPUP_MIN_WIDTH_PX: f32 = 216.0;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CalRenderCounters {
    pub toolbar_rebuilds: u64,
    pub slot_pool_rebuilds: u64,
    pub sticky_header_rebuilds: u64,
    pub hover_card_rebuilds: u64,
    pub chart_base_rebuilds: u64,
    pub detail_fetches: u64,
    pub range_fetches: u64,
    pub slot_updates: u64,
    pub footer_syncs: u64,
    pub filter_popover_opens: u64,
    pub alert_popover_opens: u64,
}

thread_local! {
    static CAL_COUNTERS: Cell<CalRenderCounters> = const { Cell::new(CalRenderCounters {
        toolbar_rebuilds: 0,
        slot_pool_rebuilds: 0,
        sticky_header_rebuilds: 0,
        hover_card_rebuilds: 0,
        chart_base_rebuilds: 0,
        detail_fetches: 0,
        range_fetches: 0,
        slot_updates: 0,
        footer_syncs: 0,
        filter_popover_opens: 0,
        alert_popover_opens: 0,
    }) };
}

pub fn cal_render_counters() -> CalRenderCounters {
    CAL_COUNTERS.with(Cell::get)
}

pub fn reset_cal_render_counters() {
    CAL_COUNTERS.with(|c| c.set(CalRenderCounters::default()));
}

pub fn bump_toolbar_rebuild() {
    CAL_COUNTERS.with(|c| {
        let mut cur = c.get();
        cur.toolbar_rebuilds = cur.toolbar_rebuilds.wrapping_add(1);
        c.set(cur);
    });
}

pub fn bump_slot_pool_rebuild() {
    CAL_COUNTERS.with(|c| {
        let mut cur = c.get();
        cur.slot_pool_rebuilds = cur.slot_pool_rebuilds.wrapping_add(1);
        c.set(cur);
    });
}

pub fn bump_sticky_header_rebuild() {
    CAL_COUNTERS.with(|c| {
        let mut cur = c.get();
        cur.sticky_header_rebuilds = cur.sticky_header_rebuilds.wrapping_add(1);
        c.set(cur);
    });
}

pub fn bump_chart_base_rebuild() {
    CAL_COUNTERS.with(|c| {
        let mut cur = c.get();
        cur.chart_base_rebuilds = cur.chart_base_rebuilds.wrapping_add(1);
        c.set(cur);
    });
}

pub fn bump_detail_fetch() {
    CAL_COUNTERS.with(|c| {
        let mut cur = c.get();
        cur.detail_fetches = cur.detail_fetches.wrapping_add(1);
        c.set(cur);
    });
}

pub fn bump_range_fetch() {
    CAL_COUNTERS.with(|c| {
        let mut cur = c.get();
        cur.range_fetches = cur.range_fetches.wrapping_add(1);
        c.set(cur);
    });
}

fn bump_slot_update() {
    CAL_COUNTERS.with(|c| {
        let mut cur = c.get();
        cur.slot_updates = cur.slot_updates.wrapping_add(1);
        c.set(cur);
    });
}

fn bump_footer_sync() {
    CAL_COUNTERS.with(|c| {
        let mut cur = c.get();
        cur.footer_syncs = cur.footer_syncs.wrapping_add(1);
        c.set(cur);
    });
}

fn bump_hover_card_rebuild() {
    CAL_COUNTERS.with(|c| {
        let mut cur = c.get();
        cur.hover_card_rebuilds = cur.hover_card_rebuilds.wrapping_add(1);
        c.set(cur);
    });
}

fn bump_filter_popover_open() {
    CAL_COUNTERS.with(|c| {
        let mut cur = c.get();
        cur.filter_popover_opens = cur.filter_popover_opens.wrapping_add(1);
        c.set(cur);
    });
}

fn bump_alert_popover_open() {
    CAL_COUNTERS.with(|c| {
        let mut cur = c.get();
        cur.alert_popover_opens = cur.alert_popover_opens.wrapping_add(1);
        c.set(cur);
    });
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ListWidthTier {
    Narrow,
    Medium,
    Wide,
}

impl ListWidthTier {
    pub fn from_width(width: f32) -> Self {
        if width >= LIST_WIDE_BREAKPOINT_PX {
            Self::Wide
        } else if width >= LIST_MEDIUM_BREAKPOINT_PX {
            Self::Medium
        } else {
            Self::Narrow
        }
    }

    pub const fn row_heights(self) -> RowHeights {
        match self {
            Self::Wide | Self::Medium => RowHeights::UNIFORM,
            Self::Narrow => RowHeights::NARROW,
        }
    }

    pub const fn shows_header_row(self) -> bool {
        !matches!(self, Self::Narrow)
    }

    pub const fn shows_surprise(self) -> bool {
        matches!(self, Self::Wide)
    }

    pub const fn shows_category_chip(self) -> bool {
        matches!(self, Self::Wide)
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ToolbarLayoutTier {
    FullDate,
    IconDate,
}

impl ToolbarLayoutTier {
    pub fn resolve(
        toolbar_w: f32,
        prev: Self,
        custom_range_active: bool,
        filter_count: usize,
    ) -> Self {
        if !toolbar_w.is_finite() {
            return Self::IconDate;
        }
        let w_date_full = if custom_range_active {
            TOOLBAR_DATE_CUSTOM_W_PX
        } else {
            TOOLBAR_DATE_PRESET_W_PX
        };
        let w_right = if filter_count > 0 {
            TOOLBAR_RIGHT_BADGE_W_PX
        } else {
            TOOLBAR_RIGHT_IDLE_W_PX
        };
        let t_full = w_date_full + TOOLBAR_SEARCH_MIN_W_PX + w_right + TOOLBAR_CHROME_OVERHEAD_PX;
        let threshold = if prev == Self::FullDate {
            t_full
        } else {
            t_full + TOOLBAR_HYSTERESIS_PX
        };
        if toolbar_w >= threshold {
            Self::FullDate
        } else {
            Self::IconDate
        }
    }

    pub const fn shows_date_label(self) -> bool {
        matches!(self, Self::FullDate)
    }
}

#[derive(Clone, Debug)]
pub enum ViewAction {
    SelectPreset(DateRangePreset),
    ToggleDatePopover,
    ApplyCustomRange(CalendarDate, CalendarDate),
    TogglePinnedOnly,
    ToggleUpcomingOnly,
    ToggleFilterPopover,
    SetImportanceFilter(ImportanceMask),
    SetCountryFilter(Vec<SmolStr>),
    ApplyRegionPreset(RegionPreset),
    SetCategoryFilter(CategoryMask),
    ResetAllFilters,
    SearchChanged(SmolStr),
    ToggleAlertPopover,
    ToggleSoundEnabled,
    ToggleToastEnabled,
    ToggleOnRelease,
    SetAlertScope(AlertScope),
    SetPreReleaseLead(PreReleaseLeadTime),
    JumpToNow,
    JumpToNextUp(SmolStr),
    BackToThisWeek,
    ScrollDelta(f32),
    ScrollToY(f32),
    HoverMove(LogicalPoint),
    HoverLeave,
    ClickRow(usize),
    TogglePinRow(usize),
    OpenRowContextMenu(LogicalPoint),
    ContextPin(SmolStr),
    ContextInspect(SmolStr),
    ContextCopy(SmolStr),
    ContextOnlyCountry(SmolStr),
    ContextOnlyCategory(CalendarCategory),
    ContextClearFilters,
    KeyStep(i32),
    KeyActivate,
    EscapePressed,
    PopupDismissed(PopupId),
}

struct SlotCellSync<'a> {
    ev: &'a IndexedEvent,
    time_text: &'a SmolStr,
    imminent_text: &'a SmolStr,
    pinned: bool,
    past: bool,
    show_surprise: bool,
    show_cat: bool,
    force: bool,
    layout_force: bool,
}

struct StickySyncInput<'a> {
    tr: &'a i18n::translate::Translate,
    sticky: Option<crate::engine::StickyHeaderState>,
    today: CalendarDate,
    force_styles: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SlotMode {
    Inactive,
    DayHeader,
    NowDivider,
    EventWide,
    EventNarrow,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct SlotVisualCache {
    event_id: Option<SmolStr>,
    mode: Option<SlotMode>,
    tier: Option<ListWidthTier>,
    selected: bool,
    past: bool,
    pinned: bool,
    importance: Option<CalendarImportance>,
    beat_outcome: BeatOutcome,
    time_text: SmolStr,
    imminent_text: SmolStr,
    country_text: SmolStr,
    name_text: SmolStr,
    cat_text: SmolStr,
    actual_text: SmolStr,
    surprise_text: SmolStr,
    forecast_text: SmolStr,
    previous_text: SmolStr,
    has_revision: bool,
    day_header_text: SmolStr,
    now_text: SmolStr,
}

struct RowSlotDom {
    root: NodeId,
    flash_bg: NodeId,
    imp_edge: NodeId,
    day_box: NodeId,
    day_text: NodeId,
    now_pill: NodeId,
    now_text: NodeId,
    now_line: NodeId,
    s_pin_btn: NodeId,
    s_pin_icon: NodeId,
    s_time_text: NodeId,
    s_imminent_badge: NodeId,
    s_imminent_text: NodeId,
    s_country_text: NodeId,
    s_imp_bars: [NodeId; 3],
    s_name_text: NodeId,
    s_cat_badge: NodeId,
    s_cat_text: NodeId,
    s_actual_text: NodeId,
    s_surprise_text: NodeId,
    s_forecast_text: NodeId,
    s_prev_box: NodeId,
    s_rev_dot: NodeId,
    s_prev_text: NodeId,
    n_time_text: NodeId,
    n_imminent_badge: NodeId,
    n_imminent_text: NodeId,
    n_country_text: NodeId,
    n_name_text: NodeId,
    n_pin_btn: NodeId,
    n_pin_icon: NodeId,
    n_actual_text: NodeId,
    n_forecast_text: NodeId,
    n_prev_text: NodeId,
    last_height: f32,
    flash_active: bool,
    last_flash_outcome: Option<BeatOutcome>,
    cache: SlotVisualCache,
}

struct StickyHeaderDom {
    root: NodeId,
    text: NodeId,
    visible: bool,
    last_text: SmolStr,
    last_push_y: f32,
}

struct RowHoverCardDom {
    handle: Rc<Cell<PersistentHoverCardHandle>>,
    title: NodeId,
    meta_row: NodeId,
    imp_wrap: NodeId,
    imp_bars: [NodeId; 3],
    meta_text: NodeId,
    cat_badge: NodeId,
    cat_text: NodeId,
    time_local: NodeId,
    time_utc: NodeId,
    countdown: NodeId,
    lbl_actual: NodeId,
    lbl_forecast: NodeId,
    lbl_previous: NodeId,
    lbl_surprise: NodeId,
    val_actual: NodeId,
    val_forecast: NodeId,
    val_previous: NodeId,
    val_surprise: NodeId,
    revised_node: NodeId,
    last_event_id: Option<SmolStr>,
    last_hovered_row: Option<usize>,
    last_countdown_sec: i64,
    last_countdown: SmolStr,
    last_title: SmolStr,
    last_meta_text: SmolStr,
    last_importance: Option<CalendarImportance>,
    last_cat: Option<CalendarCategory>,
    last_revised_visible: Option<bool>,
    is_visible: Rc<Cell<bool>>,
    last_anchor_pos: Rc<Cell<Option<LogicalPoint>>>,
    theme_ref: Rc<RefCell<Arc<Theme>>>,
}

impl RowHoverCardDom {
    fn mount(ui: &mut UiContext<'_>, lang: &LanguageState) -> Self {
        bump_hover_card_rebuild();
        let sp = ui.theme.spacing;
        let p = ui.theme.palette;
        let mut captured: Option<([NodeId; 18], [NodeId; 3])> = None;

        let handle = HoverCard::new()
            .side(PopupSide::Right)
            .align(PopupAlign::Start)
            .offset(12.0)
            .margin(8.0)
            .width(px(HOVER_CARD_WIDTH_PX))
            .padding(LogicalEdges::all(sp.sm))
            .animate_enter(false)
            .mount_persistent(ui, |c, root| {
                let mut title_ts = c.theme.text_style(TextRole::SectionTitle, p.text_primary);
                title_ts.wrap = TextWrap::Word;
                let title = c.mount_text_styled(
                    root,
                    SmolStr::new_static(""),
                    title_ts,
                    ls().width_percent(1.0),
                );
                c.window.set_pointer_transparent(title, true);

                let meta_row = mount_box_plain(c, root, row_w(sp.xs.0).align_center());
                c.window.set_pointer_transparent(meta_row, true);

                let imp_wrap = mount_box_plain(c, meta_row, row_c(2.0).flex_shrink(0.0));
                c.window.set_pointer_transparent(imp_wrap, true);
                let imp_bars = std::array::from_fn(|i| {
                    let h = match i {
                        0 => 5.0,
                        1 => 8.0,
                        _ => 11.0,
                    };
                    let b = box_bg(
                        c,
                        imp_wrap,
                        ls().size(px(2.5), px(h)).flex_shrink(0.0),
                        p.text_dim,
                        c.theme.radius.none,
                    );
                    c.window.set_pointer_transparent(b, true);
                    b
                });

                let meta_text = c.mount_text_styled(
                    meta_row,
                    SmolStr::new_static(""),
                    single_line_ts(&c.theme, TextRole::Meta, p.text_muted, TextAlign::Start),
                    ls().flex_shrink(1.0).min_width(px(0.0)),
                );
                c.window.set_pointer_transparent(meta_text, true);

                let cat_badge = mount_box_plain(c, meta_row, ls().display_none());
                c.window.set_pointer_transparent(cat_badge, true);
                let cat_text = c.mount_text_styled(
                    cat_badge,
                    SmolStr::new_static(""),
                    single_line_ts(
                        &c.theme,
                        TextRole::Meta,
                        p.text_secondary,
                        TextAlign::Center,
                    ),
                    ls().flex_shrink(0.0),
                );
                c.window.set_pointer_transparent(cat_text, true);

                let time_local = c.mount_text_styled(
                    root,
                    SmolStr::new_static(""),
                    single_line_ts(
                        &c.theme,
                        TextRole::NumericCompact,
                        p.text_secondary,
                        TextAlign::Start,
                    ),
                    ls().width_percent(1.0),
                );
                c.window.set_pointer_transparent(time_local, true);

                let time_utc = c.mount_text_styled(
                    root,
                    SmolStr::new_static(""),
                    single_line_ts(
                        &c.theme,
                        TextRole::NumericCompact,
                        p.text_muted,
                        TextAlign::Start,
                    ),
                    ls().width_percent(1.0),
                );
                c.window.set_pointer_transparent(time_utc, true);

                let countdown = c.mount_text_styled(
                    root,
                    SmolStr::new_static(""),
                    single_line_ts(
                        &c.theme,
                        TextRole::NumericCompact,
                        p.accent,
                        TextAlign::Start,
                    ),
                    ls().width_percent(1.0),
                );
                c.window.set_pointer_transparent(countdown, true);

                let div = Separator::horizontal().mount(c, root);
                c.window.set_pointer_transparent(div, true);

                let mut mk_kv = |key: &str| -> (NodeId, NodeId) {
                    let row = mount_box_plain(c, root, row_w(sp.sm.0).justify_between());
                    c.window.set_pointer_transparent(row, true);
                    let l = c.mount_text_styled(
                        row,
                        lang.text(key),
                        single_line_ts(&c.theme, TextRole::Meta, p.text_muted, TextAlign::Start),
                        ls().flex_shrink(0.0),
                    );
                    c.window.set_pointer_transparent(l, true);
                    let v = c.mount_text_styled(
                        row,
                        SmolStr::new_static("--"),
                        single_line_ts(
                            &c.theme,
                            TextRole::NumericCompact,
                            p.text_primary,
                            TextAlign::End,
                        ),
                        ls().flex_grow(1.0).min_width(px(0.0)),
                    );
                    c.window.set_pointer_transparent(v, true);
                    (l, v)
                };

                let (la, va) = mk_kv("widget.economic_calendar.actual");
                let (lsup, vsup) = mk_kv("widget.economic_calendar.surprise");
                let (lf, vf) = mk_kv("widget.economic_calendar.forecast");
                let (lp, vp) = mk_kv("widget.economic_calendar.previous");

                let revised_node = c.mount_text_styled(
                    root,
                    SmolStr::new_static(""),
                    single_line_ts(&c.theme, TextRole::Meta, p.warning, TextAlign::Start),
                    ls().display_none(),
                );
                c.window.set_pointer_transparent(revised_node, true);

                captured = Some((
                    [
                        title,
                        meta_row,
                        imp_wrap,
                        meta_text,
                        cat_badge,
                        cat_text,
                        time_local,
                        time_utc,
                        countdown,
                        la,
                        lf,
                        lp,
                        lsup,
                        va,
                        vf,
                        vp,
                        vsup,
                        revised_node,
                    ],
                    imp_bars,
                ));
            });

        let (
            [
                title,
                meta_row,
                imp_wrap,
                meta_text,
                cat_badge,
                cat_text,
                time_local,
                time_utc,
                countdown,
                lbl_actual,
                lbl_forecast,
                lbl_previous,
                lbl_surprise,
                val_actual,
                val_forecast,
                val_previous,
                val_surprise,
                revised_node,
            ],
            imp_bars,
        ) = captured.expect("row hover card nodes");

        let root_id = handle.root();
        let handle = Rc::new(Cell::new(handle));
        let is_visible = Rc::new(Cell::new(false));
        let last_anchor_pos = Rc::new(Cell::new(None));
        let last_laid_out_h = Cell::new(0.0_f32);
        let theme_ref = Rc::new(RefCell::new(Arc::clone(&ui.theme)));

        let vis_cb = Rc::clone(&is_visible);
        let anchor_cb = Rc::clone(&last_anchor_pos);
        let th_cb = Rc::clone(&theme_ref);
        let handle_cb = Rc::clone(&handle);
        ui.window.on_layout_change(root_id, move |geom, win| {
            let h = geom.local_rect.size.height.value();
            if !h.is_finite() {
                return;
            }
            if (h - last_laid_out_h.get()).abs() > 0.25 {
                last_laid_out_h.set(h);
                if vis_cb.get()
                    && let Some(pos) = anchor_cb.get()
                {
                    let th = th_cb.borrow();
                    let mut cur = handle_cb.get();
                    cur.show_at_point(win, pos, Some(geom.local_rect.size), &th);
                    handle_cb.set(cur);
                }
            }
        });

        Self {
            handle,
            title,
            meta_row,
            imp_wrap,
            imp_bars,
            meta_text,
            cat_badge,
            cat_text,
            time_local,
            time_utc,
            countdown,
            lbl_actual,
            lbl_forecast,
            lbl_previous,
            lbl_surprise,
            val_actual,
            val_forecast,
            val_previous,
            val_surprise,
            revised_node,
            last_event_id: None,
            last_hovered_row: None,
            last_countdown_sec: i64::MIN,
            last_countdown: SmolStr::new_static(""),
            last_title: SmolStr::new_static(""),
            last_meta_text: SmolStr::new_static(""),
            last_importance: None,
            last_cat: None,
            last_revised_visible: None,
            is_visible,
            last_anchor_pos,
            theme_ref,
        }
    }

    fn show_event(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        lang: &LanguageState,
        event: &IndexedEvent,
        row_idx: usize,
        zone: UtcOffset,
        now_ms: UnixMillis,
        screen_pos: LogicalPoint,
    ) {
        if !(screen_pos.x.0.is_finite() && screen_pos.y.0.is_finite()) {
            self.hide(window, theme);
            return;
        }
        {
            let mut tr_ref = self.theme_ref.borrow_mut();
            if !Arc::ptr_eq(&*tr_ref, theme) {
                *tr_ref = Arc::clone(theme);
            }
        }

        let tr = lang.translate();
        let p = theme.palette;
        let now_sec = now_ms.as_i64().div_euclid(1_000);
        let same_event = self.last_event_id.as_deref() == Some(event.raw.event_id.as_str());

        if self.is_visible.get() && same_event && self.last_hovered_row == Some(row_idx) {
            if now_sec != self.last_countdown_sec {
                self.last_countdown_sec = now_sec;
                let cd_str = format_countdown_or_elapsed(event.at_ms, now_ms.as_i64(), tr);
                if self.last_countdown != cd_str {
                    self.last_countdown = cd_str.clone();
                    window.set_text_paint_only(self.countdown, cd_str);
                }
            }
            let moved = self.last_anchor_pos.get().is_none_or(|prev| {
                (screen_pos.x.0 - prev.x.0).abs() >= 0.5 || (screen_pos.y.0 - prev.y.0).abs() >= 0.5
            });
            if moved {
                self.last_anchor_pos.set(Some(screen_pos));
                let mut h = self.handle.get();
                h.show_at_point(window, screen_pos, None, theme);
                self.handle.set(h);
            }
            return;
        }

        self.last_anchor_pos.set(Some(screen_pos));
        self.is_visible.set(true);
        self.last_hovered_row = Some(row_idx);

        if !same_event {
            self.last_event_id = Some(event.raw.event_id.clone());

            let full_title = match &event.raw.reference {
                Some(r) if !r.trim().is_empty() => {
                    format_smolstr!("{} ({})", event.raw.name, r.trim())
                }
                _ => event.raw.name.clone(),
            };
            if self.last_title != full_title {
                self.last_title = full_title.clone();
                let _ = window.set_text(self.title, full_title);
            }

            let country_name = localized_country_name(event.country_upper.as_str(), tr);
            let meta_str = match event.currency_upper.as_deref() {
                Some(cur) => format_smolstr!("{} · {country_name} · {cur}", event.country_upper),
                None => format_smolstr!("{} · {country_name}", event.country_upper),
            };
            if self.last_meta_text != meta_str {
                self.last_meta_text = meta_str.clone();
                let _ = window.set_text(self.meta_text, meta_str);
            }

            if self.last_importance != Some(event.raw.importance) {
                self.last_importance = Some(event.raw.importance);
                let filled = match event.raw.importance {
                    CalendarImportance::High => 3,
                    CalendarImportance::Medium => 2,
                    CalendarImportance::Low => 1,
                    CalendarImportance::Unspecified => 0,
                };
                let active_col = match event.raw.importance {
                    CalendarImportance::High => p.danger,
                    CalendarImportance::Medium => p.warning,
                    CalendarImportance::Low => p.info,
                    CalendarImportance::Unspecified => p.text_dim,
                };
                for (i, &b) in self.imp_bars.iter().enumerate() {
                    let col = if i < filled {
                        active_col
                    } else {
                        p.text_dim.with_opacity(0.3)
                    };
                    let _ = window.set_visual_style(b, bg_vis(col, theme.radius.none));
                }
            }

            if self.last_cat != Some(event.raw.category) {
                self.last_cat = Some(event.raw.category);
                if event.raw.category == CalendarCategory::Unspecified {
                    let _ = window.set_layout_style(self.cat_badge, ls().display_none());
                    let _ = window.set_visual_style(self.cat_badge, VisualStyle::default());
                    let _ = window.set_text(self.cat_text, SmolStr::new_static(""));
                } else {
                    let cat_str = localized_category(event.raw.category, tr);
                    let _ = window.set_layout_style(
                        self.cat_badge,
                        row_c(0.0)
                            .height(px(16.0))
                            .padding(LogicalEdges::xy(px(6.0), px(0.0)))
                            .justify_center()
                            .flex_shrink(0.0),
                    );
                    let _ = window
                        .set_visual_style(self.cat_badge, bg_vis(p.control, theme.radius.base));
                    let _ = window.set_text(self.cat_text, cat_str);
                }
            }

            let local_str =
                format_local_datetime(event.raw.date, event.raw.seconds_of_day, zone, tr);
            let utc_str = format_utc_datetime(event.raw.date, event.raw.seconds_of_day, tr);
            window.set_text_paint_only(
                self.time_local,
                t!(tr, "widget.economic_calendar.local_time", time = local_str),
            );
            window.set_text_paint_only(
                self.time_utc,
                t!(tr, "widget.economic_calendar.utc_time", time = utc_str),
            );

            let act = event
                .raw
                .actual
                .as_ref()
                .map_or_else(|| SmolStr::new_static("--"), |v| v.display.clone());
            let fc = event
                .raw
                .forecast
                .as_ref()
                .map_or_else(|| SmolStr::new_static("--"), |v| v.display.clone());
            let prev = event
                .raw
                .previous
                .as_ref()
                .map_or_else(|| SmolStr::new_static("--"), |v| v.display.clone());
            let sup = event
                .surprise_display
                .clone()
                .unwrap_or_else(|| SmolStr::new_static("--"));
            let act_col = outcome_color(event.beat_outcome, theme, p.text_primary);

            window.set_text_paint_only(self.val_actual, act);
            window.set_text_color(self.val_actual, act_col);
            window.set_text_paint_only(self.val_surprise, sup);
            window.set_text_color(
                self.val_surprise,
                outcome_color(event.beat_outcome, theme, p.text_secondary),
            );
            window.set_text_paint_only(self.val_forecast, fc);
            window.set_text_paint_only(self.val_previous, prev);

            let rev_vis = event.raw.revised_previous.is_some();
            if let Some(initial) = event.raw.revised_previous.as_ref() {
                let rev_txt = match event.raw.previous.as_ref() {
                    Some(cur) => format_revision_diff(initial, cur),
                    None => format_revised_from(initial, tr),
                };
                if self.last_revised_visible != Some(true) {
                    let _ = window.set_layout_style(self.revised_node, ls().width_percent(1.0));
                }
                window.set_text_paint_only(self.revised_node, rev_txt);
            } else if self.last_revised_visible != Some(false) {
                let _ = window.set_layout_style(self.revised_node, ls().display_none());
            }
            self.last_revised_visible = Some(rev_vis);
        }

        if !same_event || now_sec != self.last_countdown_sec {
            self.last_countdown_sec = now_sec;
            let cd_str = format_countdown_or_elapsed(event.at_ms, now_ms.as_i64(), tr);
            if self.last_countdown != cd_str || !same_event {
                self.last_countdown = cd_str.clone();
                window.set_text_paint_only(self.countdown, cd_str);
            }
        }

        let mut h = self.handle.get();
        h.show_at_point(window, screen_pos, None, theme);
        self.handle.set(h);
    }

    fn hide(&mut self, window: &mut Window, theme: &Theme) {
        self.is_visible.set(false);
        self.last_hovered_row = None;
        self.last_anchor_pos.set(None);
        let mut h = self.handle.get();
        h.hide(window, theme);
        self.handle.set(h);
    }

    fn apply_theme_and_locale(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        lang: &LanguageState,
    ) {
        self.handle.get().apply_theme(window, theme);
        let p = theme.palette;
        window.set_text_color(self.title, p.text_primary);
        window.set_text_color(self.meta_text, p.text_muted);
        window.set_text_color(self.cat_text, p.text_secondary);
        if matches!(
            self.last_cat,
            Some(cat) if cat != CalendarCategory::Unspecified
        ) {
            let _ = window.set_visual_style(self.cat_badge, bg_vis(p.control, theme.radius.base));
        }
        window.set_text_color(self.time_local, p.text_secondary);
        window.set_text_color(self.time_utc, p.text_muted);
        window.set_text_color(self.countdown, p.accent);
        window.set_text_color(self.lbl_actual, p.text_muted);
        window.set_text_color(self.lbl_forecast, p.text_muted);
        window.set_text_color(self.lbl_previous, p.text_muted);
        window.set_text_color(self.lbl_surprise, p.text_muted);
        window.set_text_color(self.val_forecast, p.text_secondary);
        window.set_text_color(self.val_previous, p.text_secondary);
        window.set_text_color(self.revised_node, p.warning);

        let _ = window.set_text(
            self.lbl_actual,
            lang.text("widget.economic_calendar.actual"),
        );
        let _ = window.set_text(
            self.lbl_forecast,
            lang.text("widget.economic_calendar.forecast"),
        );
        let _ = window.set_text(
            self.lbl_previous,
            lang.text("widget.economic_calendar.previous"),
        );
        let _ = window.set_text(
            self.lbl_surprise,
            lang.text("widget.economic_calendar.surprise"),
        );
        self.invalidate_cache();
        *self.theme_ref.borrow_mut() = Arc::clone(theme);
    }

    fn invalidate_cache(&mut self) {
        self.last_event_id = None;
        self.last_hovered_row = None;
        self.last_countdown_sec = i64::MIN;
        self.last_title = SmolStr::new_static("");
        self.last_meta_text = SmolStr::new_static("");
        self.last_importance = None;
        self.last_cat = None;
        self.last_revised_visible = None;
    }

    fn unmount(&mut self, window: &mut Window) {
        self.is_visible.set(false);
        self.last_anchor_pos.set(None);
        let mut h = self.handle.get();
        h.unmount(window);
        self.handle.set(h);
    }
}

enum ActivePopoverKind {
    DateRange,
    FilterPanel {
        imp_select: MultiSelectHandle,
        imp_needs_norm: Rc<Cell<bool>>,
        country_combo: MultiComboboxHandle,
        country_codes: Rc<RefCell<Vec<SmolStr>>>,
        cat_select: MultiSelectHandle,
        cat_needs_norm: Rc<Cell<bool>>,
        upcoming_sw: SwitchHandle,
        pinned_sw: SwitchHandle,
        reset_btn: ButtonHandle,
        last_importances: ImportanceMask,
        last_categories: CategoryMask,
        last_countries: Vec<SmolStr>,
        last_upcoming: bool,
        last_pinned: bool,
        last_active_count: usize,
    },
    AlertsPanel {
        sound_sw: SwitchHandle,
        toast_sw: SwitchHandle,
        on_release_sw: SwitchHandle,
        scope_select: SelectHandle,
        lead_select: SelectHandle,
        last_alerts: AlertConfig,
    },
}

enum ActivePopupDom {
    Popover {
        handle: PopoverHandle,
        kind: Box<ActivePopoverKind>,
    },
    Menu {
        handle: MenuHandle,
    },
}

pub struct EconomicCalendarView {
    body_root: NodeId,
    header_slot: NodeId,
    toolbar_root: NodeId,
    toolbar_row: NodeId,
    date_btn: ButtonHandle,
    filter_btn: ButtonHandle,
    search_input: SearchInputHandle,
    alert_btn: ButtonHandle,
    next_up_strip: NodeId,
    next_up_divider: NodeId,
    next_up_prefix: NodeId,
    next_up_name: NodeId,
    next_up_countdown: NodeId,
    header_row: NodeId,
    hdr_time: NodeId,
    hdr_country: NodeId,
    hdr_imp: NodeId,
    hdr_name: NodeId,
    hdr_actual: NodeId,
    hdr_surprise: NodeId,
    hdr_forecast: NodeId,
    hdr_previous: NodeId,
    list_stage: NodeId,
    rows_clip_host: NodeId,
    rows_layer: NodeId,
    sticky_header: StickyHeaderDom,
    jump_pill_wrap: NodeId,
    jump_pill_btn: NodeId,
    jump_pill_icon: NodeId,
    jump_pill_label: NodeId,
    jump_pill_now_above: bool,
    empty_notice_wrap: NodeId,
    empty_notice_text: NodeId,
    scrollbar: OverlayScrollbarHandle,
    dock_divider: NodeId,
    dock_inspector_col: NodeId,
    dock_inspector: InspectorBodyDom,
    footer_left_text: NodeId,
    footer_right_text: NodeId,
    footer_back_btn: ButtonHandle,
    row_slots: Vec<RowSlotDom>,
    prev_slot_ids_scratch: Vec<Option<SmolStr>>,
    visible_ids_scratch: Vec<Option<SmolStr>>,
    flash_actions_scratch: Vec<CalendarSlotFlashAction>,
    row_hover: RowHoverCardDom,
    active_popup: Option<ActivePopupDom>,
    actions: Rc<RefCell<Vec<ViewAction>>>,
    inspector_actions: Rc<RefCell<Vec<InspectorAction>>>,
    toolbar_tier: ToolbarLayoutTier,
    list_tier: ListWidthTier,
    docked_open: bool,
    last_dock_w: f32,
    any_slot_flash_active: bool,
    next_up_visible: bool,
    next_up_target_id: Rc<RefCell<Option<SmolStr>>>,
    last_next_up_kind: Option<NextUpKind>,
    last_next_up_name: SmolStr,
    last_next_up_cd: SmolStr,
    jump_pill_visible: bool,
    empty_visible: bool,
    last_empty_text: SmolStr,
    last_footer_left: SmolStr,
    last_footer_right: SmolStr,
    last_footer_back_vis: bool,
    last_filter_count: usize,
    last_date_btn_label: SmolStr,
    last_scrollbar_state: (f32, f32, f32),
    last_list_rect: LogicalRect,
    last_rows_clip_y: f32,
    last_rows_translate_y: f32,
    pending_header_row_deduct: bool,
}

impl EconomicCalendarView {
    pub fn mount(
        body_slot: NodeId,
        header_slot: NodeId,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        config: &EconomicCalendarConfig,
        custom_range: Option<(CalendarDate, CalendarDate)>,
        period: HistoryPeriod,
        search_query: &str,
        dispatcher: Dispatcher,
    ) -> Self {
        let theme = ui.theme.clone();
        let p = theme.palette;
        let sp = theme.spacing;
        let actions = Rc::new(RefCell::new(Vec::with_capacity(24)));
        let inspector_actions = Rc::new(RefCell::new(Vec::with_capacity(12)));

        let init_w = ui.window.viewport().width.value().max(320.0);
        let init_filter_count = config.active_filter_count();
        let toolbar_tier = ToolbarLayoutTier::resolve(
            init_w,
            ToolbarLayoutTier::FullDate,
            custom_range.is_some(),
            init_filter_count,
        );
        let list_tier = ListWidthTier::from_width(init_w);

        let body_root = ui.mount_box(
            body_slot,
            ls().column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ui.set_a11y(
            body_root,
            accesskit::Role::Grid,
            lang.text("widget.names.economic_calendar"),
            None,
        );

        let (toolbar_root, toolbar_row) = PaneToolbar::new().mount(ui, body_root);
        bump_toolbar_rebuild();
        ui.set_a11y(
            toolbar_row,
            accesskit::Role::Toolbar,
            lang.text("widget.names.economic_calendar"),
            None,
        );
        ui.window
            .on_event(toolbar_root, EventPhase::Bubble, move |ev, _| {
                let RoutedEvent::KeyDown { key, .. } = ev.event else {
                    return Propagation::Continue;
                };
                match key {
                    KeyCode::ArrowUp | KeyCode::ArrowDown | KeyCode::Enter | KeyCode::Escape => {
                        Propagation::Stop
                    }
                    _ => Propagation::Continue,
                }
            });

        let tr = lang.translate();
        let date_btn_lbl = match custom_range {
            Some((from, to)) => format_custom_date_range(from, to, tr),
            None => lang.text(config.date_preset.label_key()),
        };
        let q_date = Rc::clone(&actions);
        let date_btn = Button::icon(IconName::Calendar, date_btn_lbl.clone())
            .inline_label(
                toolbar_tier
                    .shows_date_label()
                    .then(|| date_btn_lbl.clone()),
            )
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .tooltip(date_btn_lbl.clone())
            .mount_with(ui, toolbar_row, move || {
                q_date.borrow_mut().push(ViewAction::ToggleDatePopover);
            });

        let q_search_chg = Rc::clone(&actions);
        let q_search_sub = Rc::clone(&actions);
        let search_input = SearchInput::new(search_query)
            .placeholder(lang.text("widget.economic_calendar.search_placeholder"))
            .size(ControlSize::Xs)
            .a11y_label(lang.text("widget.economic_calendar.search_placeholder"))
            .mount_with(
                ui,
                toolbar_row,
                move |q| q_search_chg.borrow_mut().push(ViewAction::SearchChanged(q)),
                move |q| q_search_sub.borrow_mut().push(ViewAction::SearchChanged(q)),
            );
        let _ = ui.window.set_layout_style(
            search_input.root(),
            ls().row()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .flex_basis(px(0.0))
                .min_width(px(0.0))
                .height(ControlSize::Xs.height())
                .padding(LogicalEdges::xy(ControlSize::Xs.pad_x(), px(0.0)))
                .align_center()
                .gap(px(sp.xs.0), px(0.0))
                .overflow_hidden(),
        );

        let count_label = (init_filter_count > 0).then(|| format_smolstr!("{init_filter_count}"));
        let filter_tip = format_filter_btn_label(lang, init_filter_count);
        let q_flt = Rc::clone(&actions);
        let filter_btn = Button::icon(IconName::Filter, filter_tip.clone())
            .inline_label(count_label)
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .tabular(true)
            .active(init_filter_count > 0)
            .tooltip(filter_tip)
            .mount_with(ui, toolbar_row, move || {
                q_flt.borrow_mut().push(ViewAction::ToggleFilterPopover);
            });

        let q_alert = Rc::clone(&actions);
        let alert_tip = lang.text("widget.economic_calendar.alerts");
        let alert_btn = Button::icon(IconName::Bell, alert_tip.clone())
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .active(false)
            .tooltip(alert_tip)
            .mount_with(ui, toolbar_row, move || {
                q_alert.borrow_mut().push(ViewAction::ToggleAlertPopover);
            });

        let next_up_target_id: Rc<RefCell<Option<SmolStr>>> = Rc::new(RefCell::new(None));
        let next_up_strip = ui.mount_box(body_root, ls().display_none(), VisualStyle::default());
        ui.set_cursor(next_up_strip, Cursor::Pointer);
        ui.set_a11y(
            next_up_strip,
            accesskit::Role::Button,
            lang.text("widget.economic_calendar.next_up_major"),
            None,
        );
        attach_row_motion(ui, next_up_strip, Color::TRANSPARENT, false);
        let target_ref = Rc::clone(&next_up_target_id);
        let q_next_up = Rc::clone(&actions);
        wire_click_handler(ui, next_up_strip, false, move || {
            if let Some(eid) = target_ref.borrow().clone() {
                q_next_up.borrow_mut().push(ViewAction::JumpToNextUp(eid));
            }
        });
        let next_up_prefix = ui.mount_text_styled(
            next_up_strip,
            SmolStr::new_static(""),
            single_line_ts(
                &theme,
                TextRole::CompactLabel,
                p.text_secondary,
                TextAlign::Start,
            ),
            ls().flex_shrink(0.0),
        );
        ui.window.set_pointer_transparent(next_up_prefix, true);
        let mut next_up_cd_ts =
            single_line_ts(&theme, TextRole::NumericCompact, p.accent, TextAlign::Start);
        next_up_cd_ts.tabular_nums = true;
        let next_up_countdown = ui.mount_text_styled(
            next_up_strip,
            SmolStr::new_static(""),
            next_up_cd_ts,
            ls().flex_shrink(0.0),
        );
        ui.window.set_pointer_transparent(next_up_countdown, true);
        let next_up_name = mount_ellipsis(
            ui,
            next_up_strip,
            SmolStr::new_static(""),
            TextRole::CompactLabel,
            p.text_primary,
        );
        let next_up_divider = Separator::horizontal().mount(ui, body_root);
        let _ = ui
            .window
            .set_layout_style(next_up_divider, ls().display_none());

        let split_content = mount_box_plain(
            ui,
            body_root,
            ls().row()
                .width_percent(1.0)
                .flex_grow(1.0)
                .flex_basis(px(0.0))
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
        );

        let list_pane = mount_box_plain(
            ui,
            split_content,
            ls().column()
                .flex_grow(1.0)
                .flex_basis(px(0.0))
                .height_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
        );

        let header_row = mount_box_plain(
            ui,
            list_pane,
            header_row_layout(list_tier.shows_header_row()),
        );
        let _hdr_pin = mount_box_plain(ui, header_row, ls().width(px(PIN_COL_W)).flex_shrink(0.0));
        let hdr_time = mount_box_plain(ui, header_row, ls().width(px(TIME_COL_W)).flex_shrink(0.0));
        let hdr_country = mount_box_plain(
            ui,
            header_row,
            ls().width(px(COUNTRY_COL_W)).flex_shrink(0.0),
        );
        let hdr_imp = mount_box_plain(ui, header_row, ls().width(px(IMP_COL_W)).flex_shrink(0.0));
        let hdr_name = mount_box_plain(
            ui,
            header_row,
            ls().flex_grow(1.0).flex_basis(px(0.0)).min_width(px(80.0)),
        );
        let hdr_actual = ui.mount_text_styled(
            header_row,
            lang.text("widget.economic_calendar.actual"),
            header_ts(&theme, p.text_muted, TextAlign::End),
            ls().width(px(ACTUAL_COL_W)).flex_shrink(0.0),
        );
        let hdr_surprise = ui.mount_text_styled(
            header_row,
            lang.text("widget.economic_calendar.surprise"),
            header_ts(&theme, p.text_muted, TextAlign::End),
            surprise_col_layout(list_tier.shows_surprise()),
        );
        let hdr_forecast = ui.mount_text_styled(
            header_row,
            lang.text("widget.economic_calendar.forecast"),
            header_ts(&theme, p.text_muted, TextAlign::End),
            ls().width(px(FORECAST_COL_W)).flex_shrink(0.0),
        );
        let hdr_previous = ui.mount_text_styled(
            header_row,
            lang.text("widget.economic_calendar.previous"),
            header_ts(&theme, p.text_muted, TextAlign::End),
            ls().width(px(PREVIOUS_COL_W)).flex_shrink(0.0),
        );

        let _ = Separator::horizontal().mount(ui, list_pane);

        let list_stage = mount_box_plain(
            ui,
            list_pane,
            ls().column()
                .width_percent(1.0)
                .flex_grow(1.0)
                .flex_basis(px(0.0))
                .min_height(px(0.0))
                .relative()
                .overflow_hidden(),
        );
        ui.set_focusable(list_stage, ui::tree::FocusPolicy::TabStop);
        ui.set_a11y(
            list_stage,
            accesskit::Role::List,
            lang.text("widget.names.economic_calendar"),
            None,
        );

        let rows_clip_host = mount_box_plain(
            ui,
            list_stage,
            ls().absolute().inset_all(px(0.0)).overflow_hidden(),
        );
        ui.window.set_pointer_transparent(rows_clip_host, true);
        ui.window
            .set_motion_scalar(rows_clip_host, PropertyKind::TranslateY, 0.0);

        let rows_layer = mount_box_plain(
            ui,
            rows_clip_host,
            ls().column().width_percent(1.0).flex_shrink(0.0),
        );
        ui.window.set_pointer_transparent(rows_layer, true);
        ui.window
            .set_motion_scalar(rows_layer, PropertyKind::TranslateY, 0.0);

        let sticky_root = ui.mount_box(
            list_stage,
            row_c(0.0)
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .width_percent(1.0)
                .height(px(STICKY_HEADER_HEIGHT_PX))
                .padding(LogicalEdges::xy(px(ROW_PAD_X_PX), px(0.0))),
            VisualStyle::default().with_background(p.section_card),
        );
        ui.set_local_layer(sticky_root, LocalLayer::Raised);
        ui.window.set_pointer_transparent(sticky_root, true);
        ui.window.set_motion_scalar(
            sticky_root,
            PropertyKind::TranslateY,
            -STICKY_HEADER_HEIGHT_PX,
        );
        let sticky_text = ui.mount_text_styled(
            sticky_root,
            SmolStr::new_static(""),
            single_line_ts(
                &theme,
                TextRole::CompactLabel,
                p.text_primary,
                TextAlign::Start,
            ),
            ls().width_percent(1.0).min_width(px(0.0)),
        );
        ui.window.set_pointer_transparent(sticky_text, true);

        let sticky_header = StickyHeaderDom {
            root: sticky_root,
            text: sticky_text,
            visible: false,
            last_text: SmolStr::new_static(""),
            last_push_y: -STICKY_HEADER_HEIGHT_PX,
        };
        bump_sticky_header_rebuild();

        let jump_pill_wrap = mount_box_plain(
            ui,
            list_stage,
            ls().absolute()
                .inset_xy(px(0.0), px(34.0))
                .width_percent(1.0)
                .row()
                .justify_center(),
        );
        ui.set_local_layer(jump_pill_wrap, LocalLayer::Hud);
        ui.window.set_pointer_transparent(jump_pill_wrap, true);
        let jump_pill_btn = ui.mount_box(
            jump_pill_wrap,
            row_c(sp.xs.0)
                .height(px(22.0))
                .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                .justify_center()
                .flex_shrink(0.0)
                .overflow_hidden(),
            VisualStyle::default().with_opacity(0.0),
        );
        ui.set_cursor(jump_pill_btn, Cursor::Pointer);
        ui.window.set_pointer_transparent(jump_pill_btn, true);
        let jump_lbl_str = lang.text("widget.economic_calendar.jump_to_now");
        ui.set_a11y(
            jump_pill_btn,
            accesskit::Role::Button,
            jump_lbl_str.clone(),
            None,
        );
        let q_jump = Rc::clone(&actions);
        wire_click_handler(ui, jump_pill_btn, false, move || {
            q_jump.borrow_mut().push(ViewAction::JumpToNow);
        });
        let q_jump_hover = Rc::clone(&actions);
        ui.window
            .on_event(jump_pill_btn, EventPhase::Target, move |ev, _| {
                match ev.event {
                    RoutedEvent::PointerMove { .. } | RoutedEvent::PointerEnter { .. } => {
                        q_jump_hover.borrow_mut().push(ViewAction::HoverLeave);
                        Propagation::Stop
                    }
                    _ => Propagation::Continue,
                }
            });
        let jump_pill_icon = Icon::new(IconName::ArrowLineUp)
            .size(px(11.0))
            .color(p.accent)
            .mount(ui, jump_pill_btn);
        ui.window.set_pointer_transparent(jump_pill_icon, true);
        let jump_pill_label = ui.mount_text_styled(
            jump_pill_btn,
            jump_lbl_str,
            single_line_ts(&theme, TextRole::Meta, p.text_primary, TextAlign::Center),
            ls().flex_shrink(0.0),
        );
        ui.window.set_pointer_transparent(jump_pill_label, true);

        let empty_notice_wrap = mount_box_plain(
            ui,
            list_stage,
            ls().absolute()
                .inset_all(px(0.0))
                .column()
                .align_center()
                .justify_center()
                .padding(LogicalEdges::all(sp.lg))
                .display_none(),
        );
        ui.window.set_pointer_transparent(empty_notice_wrap, true);
        let mut empty_ts = theme.text_style(TextRole::Body, p.text_muted);
        empty_ts.align = TextAlign::Center;
        empty_ts.wrap = TextWrap::Word;
        let empty_notice_text = ui.mount_text_styled(
            empty_notice_wrap,
            SmolStr::new_static(""),
            empty_ts,
            ls().width_percent(1.0),
        );
        ui.window.set_pointer_transparent(empty_notice_text, true);

        let q_scroll_to = Rc::clone(&actions);
        let scrollbar = OverlayScrollbar::vertical().mount(ui, list_stage, move |next_y| {
            q_scroll_to.borrow_mut().push(ViewAction::ScrollToY(next_y));
        });

        for phase in [EventPhase::Target, EventPhase::Bubble] {
            let q_wheel = Rc::clone(&actions);
            let q_move = Rc::clone(&actions);
            let q_leave = Rc::clone(&actions);
            let q_ctx = Rc::clone(&actions);
            ui.window
                .on_event(list_stage, phase, move |ev, _| match ev.event {
                    RoutedEvent::Scroll { delta_y, .. } => {
                        if delta_y.is_finite() && delta_y.abs() > 0.01 {
                            q_wheel.borrow_mut().push(ViewAction::ScrollDelta(delta_y));
                        }
                        Propagation::Stop
                    }
                    RoutedEvent::PointerMove { position, .. } => {
                        q_move.borrow_mut().push(ViewAction::HoverMove(position));
                        Propagation::Continue
                    }
                    RoutedEvent::PointerLeave => {
                        q_leave.borrow_mut().push(ViewAction::HoverLeave);
                        Propagation::Continue
                    }
                    RoutedEvent::PointerDown {
                        position,
                        button: PointerButton::Secondary,
                        ..
                    } => {
                        q_ctx
                            .borrow_mut()
                            .push(ViewAction::OpenRowContextMenu(position));
                        Propagation::Stop
                    }
                    _ => Propagation::Continue,
                });
        }

        let q_key = Rc::clone(&actions);
        ui.window
            .on_event(body_root, EventPhase::Bubble, move |ev, _| {
                let RoutedEvent::KeyDown { key, .. } = ev.event else {
                    return Propagation::Continue;
                };
                match key {
                    KeyCode::ArrowDown => {
                        q_key.borrow_mut().push(ViewAction::KeyStep(1));
                        Propagation::Stop
                    }
                    KeyCode::ArrowUp => {
                        q_key.borrow_mut().push(ViewAction::KeyStep(-1));
                        Propagation::Stop
                    }
                    KeyCode::Enter => {
                        q_key.borrow_mut().push(ViewAction::KeyActivate);
                        Propagation::Stop
                    }
                    KeyCode::Escape => {
                        q_key.borrow_mut().push(ViewAction::EscapePressed);
                        Propagation::Stop
                    }
                    _ => Propagation::Continue,
                }
            });

        let dock_divider = ui.mount_box(
            split_content,
            ls().display_none(),
            VisualStyle::default().with_background(p.divider),
        );
        let dock_inspector_col = mount_box_plain(ui, split_content, ls().display_none());
        let dock_inspector = InspectorBodyDom::mount(
            ui,
            dock_inspector_col,
            lang,
            true,
            period,
            320.0,
            dispatcher,
            Rc::clone(&inspector_actions),
        );

        let (_footer_root, footer_left, footer_right) = PaneFooter::new().mount(ui, body_root);
        let footer_left_text = mount_ellipsis(
            ui,
            footer_left,
            SmolStr::new_static(""),
            TextRole::Meta,
            p.text_muted,
        );
        let footer_right_text = ui.mount_text_styled(
            footer_right,
            SmolStr::new_static(""),
            single_line_ts(
                &theme,
                TextRole::NumericCompact,
                p.text_muted,
                TextAlign::End,
            ),
            ls().width(px(130.0)).flex_shrink(0.0),
        );
        let q_back = Rc::clone(&actions);
        let footer_back_btn = Button::new(lang.text("widget.economic_calendar.back_to_this_week"))
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Xs)
            .mount_with(ui, footer_right, move || {
                q_back.borrow_mut().push(ViewAction::BackToThisWeek);
            });
        let _ = ui
            .window
            .set_layout_style(footer_back_btn.root(), ls().display_none());

        let row_hover = RowHoverCardDom::mount(ui, lang);

        Self {
            body_root,
            header_slot,
            toolbar_root,
            toolbar_row,
            date_btn,
            filter_btn,
            search_input,
            alert_btn,
            next_up_strip,
            next_up_divider,
            next_up_prefix,
            next_up_name,
            next_up_countdown,
            header_row,
            hdr_time,
            hdr_country,
            hdr_imp,
            hdr_name,
            hdr_actual,
            hdr_surprise,
            hdr_forecast,
            hdr_previous,
            list_stage,
            rows_clip_host,
            rows_layer,
            sticky_header,
            jump_pill_wrap,
            jump_pill_btn,
            jump_pill_icon,
            jump_pill_label,
            jump_pill_now_above: true,
            empty_notice_wrap,
            empty_notice_text,
            scrollbar,
            dock_divider,
            dock_inspector_col,
            dock_inspector,
            footer_left_text,
            footer_right_text,
            footer_back_btn,
            row_slots: Vec::with_capacity(32),
            prev_slot_ids_scratch: Vec::with_capacity(32),
            visible_ids_scratch: Vec::with_capacity(32),
            flash_actions_scratch: Vec::with_capacity(32),
            row_hover,
            active_popup: None,
            actions,
            inspector_actions,
            toolbar_tier,
            list_tier,
            docked_open: false,
            last_dock_w: 0.0,
            any_slot_flash_active: false,
            next_up_visible: false,
            next_up_target_id,
            last_next_up_kind: None,
            last_next_up_name: SmolStr::new_static(""),
            last_next_up_cd: SmolStr::new_static(""),
            jump_pill_visible: false,
            empty_visible: false,
            last_empty_text: SmolStr::new_static(""),
            last_footer_left: SmolStr::new_static(""),
            last_footer_right: SmolStr::new_static(""),
            last_footer_back_vis: false,
            last_filter_count: init_filter_count,
            last_date_btn_label: date_btn_lbl,
            last_scrollbar_state: (-1.0, -1.0, -1.0),
            last_list_rect: LogicalRect::ZERO,
            last_rows_clip_y: 0.0,
            last_rows_translate_y: 0.0,
            pending_header_row_deduct: false,
        }
    }

    pub fn drain_actions(&self, out: &mut Vec<ViewAction>) {
        out.extend(self.actions.borrow_mut().drain(..));
    }

    pub fn drain_inspector_actions(&self, out: &mut Vec<InspectorAction>) {
        out.extend(self.inspector_actions.borrow_mut().drain(..));
    }

    pub const fn body_root(&self) -> NodeId {
        self.body_root
    }

    pub const fn header_slot_node(&self) -> NodeId {
        self.header_slot
    }

    pub const fn toolbar_root_node(&self) -> NodeId {
        self.toolbar_root
    }

    pub const fn toolbar_row_node(&self) -> NodeId {
        self.toolbar_row
    }

    pub const fn toolbar_tier(&self) -> ToolbarLayoutTier {
        self.toolbar_tier
    }

    pub fn search_input(&self) -> &SearchInputHandle {
        &self.search_input
    }

    pub fn search_input_mut(&mut self) -> &mut SearchInputHandle {
        &mut self.search_input
    }

    pub fn inspector_actions_rc(&self) -> Rc<RefCell<Vec<InspectorAction>>> {
        Rc::clone(&self.inspector_actions)
    }

    pub fn filter_btn_node(&self) -> NodeId {
        self.filter_btn.root()
    }

    pub fn date_btn_node(&self) -> NodeId {
        self.date_btn.root()
    }

    pub fn alert_btn_node(&self) -> NodeId {
        self.alert_btn.root()
    }

    pub const fn next_up_strip_node(&self) -> NodeId {
        self.next_up_strip
    }

    pub const fn next_up_divider_node(&self) -> NodeId {
        self.next_up_divider
    }

    pub const fn next_up_child_nodes(&self) -> (NodeId, NodeId, NodeId) {
        (
            self.next_up_prefix,
            self.next_up_countdown,
            self.next_up_name,
        )
    }

    pub const fn jump_pill_wrap_node(&self) -> NodeId {
        self.jump_pill_wrap
    }

    pub const fn jump_pill_node(&self) -> NodeId {
        self.jump_pill_btn
    }

    pub const fn jump_pill_icon_node(&self) -> NodeId {
        self.jump_pill_icon
    }

    pub fn scrollbar(&self) -> &OverlayScrollbarHandle {
        &self.scrollbar
    }

    pub const fn sticky_header_nodes(&self) -> (NodeId, NodeId) {
        (self.sticky_header.root, self.sticky_header.text)
    }

    pub const fn rows_clip_host_node(&self) -> NodeId {
        self.rows_clip_host
    }

    pub const fn rows_layer_node(&self) -> NodeId {
        self.rows_layer
    }

    pub fn list_motion_offset_y(&self, window: &Window) -> f32 {
        window.node_motion(self.rows_clip_host).translate.y
            + window.node_motion(self.rows_layer).translate.y
    }

    pub const fn list_stage_node(&self) -> NodeId {
        self.list_stage
    }

    pub const fn list_tier(&self) -> ListWidthTier {
        self.list_tier
    }

    pub const fn left_header_cell_nodes(&self) -> (NodeId, NodeId, NodeId, NodeId) {
        (self.hdr_time, self.hdr_country, self.hdr_imp, self.hdr_name)
    }

    pub const fn header_cell_nodes(&self) -> (NodeId, NodeId, NodeId, NodeId) {
        (
            self.hdr_actual,
            self.hdr_surprise,
            self.hdr_forecast,
            self.hdr_previous,
        )
    }

    pub fn row_slot_count(&self) -> usize {
        self.row_slots.len()
    }

    pub fn row_slot_root(&self, slot_idx: usize) -> Option<NodeId> {
        self.row_slots.get(slot_idx).map(|s| s.root)
    }

    pub fn row_slot_flash_node(&self, slot_idx: usize) -> Option<NodeId> {
        self.row_slots.get(slot_idx).map(|s| s.flash_bg)
    }

    pub fn row_slot_pin_btn(&self, slot_idx: usize) -> Option<NodeId> {
        self.row_slots.get(slot_idx).map(|s| {
            if self.list_tier == ListWidthTier::Narrow {
                s.n_pin_btn
            } else {
                s.s_pin_btn
            }
        })
    }

    pub fn row_slot_wide_cells(&self, slot_idx: usize) -> Option<(NodeId, NodeId, NodeId, NodeId)> {
        self.row_slots.get(slot_idx).map(|s| {
            (
                s.s_actual_text,
                s.s_surprise_text,
                s.s_forecast_text,
                s.s_prev_box,
            )
        })
    }

    pub fn row_slot_narrow_nodes(
        &self,
        slot_idx: usize,
    ) -> Option<(NodeId, NodeId, NodeId, NodeId)> {
        self.row_slots.get(slot_idx).map(|s| {
            (
                s.n_name_text,
                s.n_actual_text,
                s.n_forecast_text,
                s.n_prev_text,
            )
        })
    }

    pub fn row_slot_event_id(&self, slot_idx: usize) -> Option<&str> {
        self.row_slots
            .get(slot_idx)
            .and_then(|s| s.cache.event_id.as_deref())
    }

    pub fn row_hover_card_root(&self) -> Option<NodeId> {
        let h = self.row_hover.handle.get();
        h.is_visible().then_some(h.root())
    }

    pub fn row_hover_card_nodes(
        &self,
    ) -> (
        NodeId,
        NodeId,
        NodeId,
        NodeId,
        NodeId,
        NodeId,
        NodeId,
        NodeId,
    ) {
        (
            self.row_hover.handle.get().root(),
            self.row_hover.title,
            self.row_hover.meta_row,
            self.row_hover.imp_wrap,
            self.row_hover.meta_text,
            self.row_hover.cat_badge,
            self.row_hover.time_local,
            self.row_hover.time_utc,
        )
    }

    pub const fn dock_inspector(&self) -> &InspectorBodyDom {
        &self.dock_inspector
    }

    pub fn dock_inspector_mut(&mut self) -> &mut InspectorBodyDom {
        &mut self.dock_inspector
    }

    pub fn footer_back_btn_node(&self) -> NodeId {
        self.footer_back_btn.root()
    }

    pub fn active_popup_root(&self) -> Option<NodeId> {
        self.active_popup.as_ref().map(|p| match p {
            ActivePopupDom::Popover { handle, .. } => handle.panel(),
            ActivePopupDom::Menu { handle } => handle.panel(),
        })
    }

    pub fn filter_country_combo(&self) -> Option<MultiComboboxHandle> {
        match &self.active_popup {
            Some(ActivePopupDom::Popover { kind, .. }) => match kind.as_ref() {
                ActivePopoverKind::FilterPanel { country_combo, .. } => Some(country_combo.clone()),
                _ => None,
            },
            _ => None,
        }
    }

    pub fn filter_category_select(&self) -> Option<MultiSelectHandle> {
        match &self.active_popup {
            Some(ActivePopupDom::Popover { kind, .. }) => match kind.as_ref() {
                ActivePopoverKind::FilterPanel { cat_select, .. } => Some(cat_select.clone()),
                _ => None,
            },
            _ => None,
        }
    }

    pub fn filter_importance_select(&self) -> Option<MultiSelectHandle> {
        match &self.active_popup {
            Some(ActivePopupDom::Popover { kind, .. }) => match kind.as_ref() {
                ActivePopoverKind::FilterPanel { imp_select, .. } => Some(imp_select.clone()),
                _ => None,
            },
            _ => None,
        }
    }

    pub fn filter_upcoming_switch(&self) -> Option<NodeId> {
        match &self.active_popup {
            Some(ActivePopupDom::Popover { kind, .. }) => match kind.as_ref() {
                ActivePopoverKind::FilterPanel { upcoming_sw, .. } => Some(upcoming_sw.root()),
                _ => None,
            },
            _ => None,
        }
    }

    pub fn filter_pinned_switch(&self) -> Option<NodeId> {
        match &self.active_popup {
            Some(ActivePopupDom::Popover { kind, .. }) => match kind.as_ref() {
                ActivePopoverKind::FilterPanel { pinned_sw, .. } => Some(pinned_sw.root()),
                _ => None,
            },
            _ => None,
        }
    }

    pub fn alert_scope_select(&self) -> Option<SelectHandle> {
        match &self.active_popup {
            Some(ActivePopupDom::Popover { kind, .. }) => match kind.as_ref() {
                ActivePopoverKind::AlertsPanel { scope_select, .. } => Some(scope_select.clone()),
                _ => None,
            },
            _ => None,
        }
    }

    pub fn alert_lead_select(&self) -> Option<SelectHandle> {
        match &self.active_popup {
            Some(ActivePopupDom::Popover { kind, .. }) => match kind.as_ref() {
                ActivePopoverKind::AlertsPanel { lead_select, .. } => Some(lead_select.clone()),
                _ => None,
            },
            _ => None,
        }
    }

    pub fn alert_switches(&self) -> Option<[NodeId; 3]> {
        match &self.active_popup {
            Some(ActivePopupDom::Popover { kind, .. }) => match kind.as_ref() {
                ActivePopoverKind::AlertsPanel {
                    sound_sw,
                    toast_sw,
                    on_release_sw,
                    ..
                } => Some([sound_sw.root(), toast_sw.root(), on_release_sw.root()]),
                _ => None,
            },
            _ => None,
        }
    }

    pub fn measure_panel_width(&self, window: &Window) -> f32 {
        window
            .node_geometry(self.body_root)
            .map(|g| g.world_rect.size.width.value())
            .filter(|&w| w > 1.0)
            .unwrap_or_else(|| window.viewport().width.value().max(320.0))
    }

    pub fn measure_list_viewport(&self, window: &Window) -> (f32, f32, LogicalRect) {
        let rect = window.node_screen_rect(self.list_stage);
        let w = if rect.size.width.value() > 1.0 {
            rect.size.width.value()
        } else {
            self.measure_panel_width(window)
        };
        let mut h = if rect.size.height.value() > 1.0 {
            rect.size.height.value()
        } else {
            (window.viewport().height.value() - 144.0).max(120.0)
        };
        if self.pending_header_row_deduct && rect.size.height.value() > 1.0 {
            let hdr_h = window.node_screen_rect(self.header_row).size.height.value();
            if !(hdr_h.is_finite() && hdr_h >= 1.0) {
                h = (h - HEADER_HEIGHT_PX).max(1.0);
            }
        }
        (w, h, rect)
    }

    pub fn sync_responsive(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        docked_open: bool,
        splitter_ratio: f32,
        custom_range_active: bool,
        filter_count: usize,
    ) -> (bool, bool) {
        if self.pending_header_row_deduct {
            let hdr_h = window.node_screen_rect(self.header_row).size.height.value();
            if hdr_h.is_finite() && hdr_h >= 1.0 {
                self.pending_header_row_deduct = false;
            }
        }
        let panel_w = self.measure_panel_width(window);
        let next_toolbar_tier = ToolbarLayoutTier::resolve(
            panel_w,
            self.toolbar_tier,
            custom_range_active,
            filter_count,
        );
        let toolbar_tier_changed = next_toolbar_tier != self.toolbar_tier;
        if toolbar_tier_changed {
            self.toolbar_tier = next_toolbar_tier;
        }

        let want_docked = docked_open && panel_w >= INSPECTOR_DOCK_BREAKPOINT_PX;
        let dock_w = if want_docked {
            clamp_f32(panel_w * (1.0 - splitter_ratio), 300.0, 460.0)
        } else {
            0.0
        };
        if want_docked != self.docked_open {
            self.docked_open = want_docked;
            self.last_dock_w = dock_w;
            if want_docked {
                let _ = window.set_layout_style(
                    self.dock_divider,
                    ls().width(px(1.0)).height_percent(1.0).flex_shrink(0.0),
                );
                let _ = window.set_layout_style(
                    self.dock_inspector_col,
                    ls().column()
                        .width(px(dock_w))
                        .height_percent(1.0)
                        .flex_shrink(0.0)
                        .overflow_hidden(),
                );
            } else {
                let _ = window.set_layout_style(self.dock_divider, ls().display_none());
                let _ = window.set_layout_style(self.dock_inspector_col, ls().display_none());
                self.dock_inspector.clear_chart_hover(window, theme);
            }
        } else if want_docked && (dock_w - self.last_dock_w).abs() > 0.25 {
            self.last_dock_w = dock_w;
            let _ = window.set_layout_style(
                self.dock_inspector_col,
                ls().column()
                    .width(px(dock_w))
                    .height_percent(1.0)
                    .flex_shrink(0.0)
                    .overflow_hidden(),
            );
        }

        let list_avail_w = (panel_w - dock_w).max(240.0);
        let next_list_tier = ListWidthTier::from_width(list_avail_w);
        let tier_changed = next_list_tier != self.list_tier;
        if tier_changed {
            let prev_show_hdr = self.list_tier.shows_header_row();
            self.list_tier = next_list_tier;
            let next_show_hdr = next_list_tier.shows_header_row();
            if !prev_show_hdr && next_show_hdr {
                self.pending_header_row_deduct = true;
            } else if !next_show_hdr {
                self.pending_header_row_deduct = false;
            }
            let _ = window.set_layout_style(self.header_row, header_row_layout(next_show_hdr));
            let _ = window.set_layout_style(
                self.hdr_surprise,
                surprise_col_layout(next_list_tier.shows_surprise()),
            );
        }
        (tier_changed, toolbar_tier_changed)
    }

    pub fn sync_toolbar(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        config: &EconomicCalendarConfig,
        custom_range: Option<(CalendarDate, CalendarDate)>,
    ) {
        let tr = lang.translate();
        let date_lbl = match custom_range {
            Some((from, to)) => format_custom_date_range(from, to, tr),
            None => lang.text(config.date_preset.label_key()),
        };
        let label_changed = date_lbl != self.last_date_btn_label;
        if label_changed {
            self.last_date_btn_label = date_lbl.clone();
            window.set_tooltip(self.date_btn.root(), Some(date_lbl.clone()));
            window.set_a11y_label(self.date_btn.root(), date_lbl);
        }
        if label_changed || self.date_btn.is_icon_only() == self.toolbar_tier.shows_date_label() {
            let _ = self.date_btn.set_inline_label(
                window,
                self.toolbar_tier
                    .shows_date_label()
                    .then(|| self.last_date_btn_label.clone()),
                theme,
            );
        }

        let f_count = config.active_filter_count();
        if f_count != self.last_filter_count {
            self.last_filter_count = f_count;
            let count_label = (f_count > 0).then(|| format_smolstr!("{f_count}"));
            let tip = format_filter_btn_label(lang, f_count);
            let _ = self.filter_btn.set_inline_label(window, count_label, theme);
            let _ = self.filter_btn.set_active(window, f_count > 0, theme);
            window.set_tooltip(self.filter_btn.root(), Some(tip.clone()));
            window.set_a11y_label(self.filter_btn.root(), tip);
        }
    }

    pub fn sync_next_up(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        target: Option<NextUpMatch<'_>>,
        now_ms: UnixMillis,
    ) {
        let Some(matched) = target.filter(|m| m.event.at_ms.is_some()) else {
            if self.next_up_visible {
                self.next_up_visible = false;
                *self.next_up_target_id.borrow_mut() = None;
                let _ = window.set_layout_style(self.next_up_strip, ls().display_none());
                let _ = window.set_layout_style(self.next_up_divider, ls().display_none());
            }
            return;
        };
        let ev = matched.event;
        let at = ev.at_ms.expect("checked");
        let remaining = (at - now_ms.as_i64()).max(0);
        let cd_str = format_countdown_hms(remaining);
        let name_str = match &ev.raw.reference {
            Some(r) if !r.trim().is_empty() => {
                format_smolstr!("[{}] {} ({})", ev.country_upper, ev.raw.name, r.trim())
            }
            _ => format_smolstr!("[{}] {}", ev.country_upper, ev.raw.name),
        };

        *self.next_up_target_id.borrow_mut() = Some(ev.raw.event_id.clone());

        if !self.next_up_visible {
            self.next_up_visible = true;
            let sp = theme.spacing;
            let _ = window.set_layout_style(
                self.next_up_strip,
                row_c(sp.sm.0)
                    .width_percent(1.0)
                    .height(px(NEXT_UP_HEIGHT_PX))
                    .padding(LogicalEdges::xy(sp.sm, px(0.0)))
                    .flex_shrink(0.0)
                    .overflow_hidden(),
            );
            let _ = window.set_layout_style(
                self.next_up_divider,
                ls().width_percent(1.0).height(px(1.0)).flex_shrink(0.0),
            );
        }

        if self.last_next_up_kind != Some(matched.kind) {
            self.last_next_up_kind = Some(matched.kind);
            let kind_key = match matched.kind {
                NextUpKind::Pinned => "widget.economic_calendar.next_up_pinned",
                NextUpKind::Major => "widget.economic_calendar.next_up_major",
            };
            let prefix = lang.text(kind_key);
            let _ = window.set_text(self.next_up_prefix, prefix.clone());
            window.set_a11y_label(self.next_up_strip, prefix);
        }

        if name_str != self.last_next_up_name {
            self.last_next_up_name = name_str.clone();
            window.set_text_paint_only(self.next_up_name, name_str);
        }
        if cd_str != self.last_next_up_cd {
            self.last_next_up_cd = cd_str.clone();
            window.set_text_paint_only(self.next_up_countdown, cd_str);
        }
    }

    pub fn sync_list(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        engine: &CalendarEngine,
        config: &EconomicCalendarConfig,
        flash: &mut CalendarFlashTracker,
        scroll_y: f32,
        selected_event_id: Option<&str>,
        zone: UtcOffset,
        now_ms: UnixMillis,
        show_jump_now: bool,
        now_above: bool,
        force_styles: bool,
    ) {
        let theme = ui.theme.clone();
        let p = theme.palette;
        let tr = lang.translate();
        if self.pending_header_row_deduct {
            let hdr_h = ui
                .window
                .node_screen_rect(self.header_row)
                .size
                .height
                .value();
            if hdr_h.is_finite() && hdr_h >= 1.0 {
                self.pending_header_row_deduct = false;
            }
        }
        let (_vp_w, vp_h, list_rect) = self.measure_list_viewport(ui.window);
        let list_rect_changed = !rects_close(list_rect, self.last_list_rect);
        self.last_list_rect = list_rect;

        let vis_range = engine.visible_window(scroll_y, vp_h, 2);
        let event_h = self.list_tier.row_heights().event.max(1.0);
        let tier_slots = if vp_h.is_finite() && vp_h > 0.0 {
            (vp_h / event_h).ceil() as usize + 6
        } else {
            16
        };
        let max_slots_needed = vis_range.len().max(tier_slots).max(16);
        self.ensure_slot_capacity(ui, max_slots_needed);

        let sticky = engine.sticky_day_header_at(scroll_y);
        let sticky_bottom = sticky.map_or(0.0, |s| {
            (STICKY_HEADER_HEIGHT_PX + s.push_up_offset_y).max(0.0)
        });
        if force_styles || (self.last_rows_clip_y - sticky_bottom).abs() > 0.05 {
            self.last_rows_clip_y = sticky_bottom;
            ui.window.set_motion_scalar(
                self.rows_clip_host,
                PropertyKind::TranslateY,
                sticky_bottom,
            );
        }

        let vis_len = vis_range.len().min(self.row_slots.len());
        let first_row = vis_range.start;
        let frac = if vis_len > 0 && first_row < engine.row_offsets.len() {
            scroll_y - engine.row_offsets[first_row]
        } else {
            0.0
        };
        let next_ty = -frac - sticky_bottom;
        if force_styles || (self.last_rows_translate_y - next_ty).abs() > 0.05 {
            self.last_rows_translate_y = next_ty;
            ui.window
                .set_motion_scalar(self.rows_layer, PropertyKind::TranslateY, next_ty);
        }

        let need_flash_reconcile = !flash.is_empty() || self.any_slot_flash_active;
        if need_flash_reconcile {
            self.prev_slot_ids_scratch.clear();
            for slot in self.row_slots.iter().take(vis_len) {
                self.prev_slot_ids_scratch.push(slot.cache.event_id.clone());
            }

            self.visible_ids_scratch.clear();
            for row_idx in vis_range.clone().take(vis_len) {
                let eid = match engine.rows[row_idx] {
                    DisplayRow::Event(ev_idx) => engine
                        .active_dataset()
                        .and_then(|ds| ds.events.get(ev_idx))
                        .map(|ev| ev.raw.event_id.clone()),
                    _ => None,
                };
                self.visible_ids_scratch.push(eid);
            }

            let now_s = ui.window.clock_s();
            let reduce_motion = theme.config.reduce_motion || ui.window.reduce_motion();
            flash.reconcile_slots(
                &self.visible_ids_scratch,
                &self.prev_slot_ids_scratch,
                now_s,
                reduce_motion,
                &mut self.flash_actions_scratch,
            );
        }

        let today = local_today(now_ms, zone);
        let now_i64 = now_ms.as_i64();
        let is_narrow = self.list_tier == ListWidthTier::Narrow;
        let show_surprise = self.list_tier.shows_surprise();
        let show_cat = self.list_tier.shows_category_chip();
        let has_pins = !config.pinned_series.is_empty() || !config.pinned_events.is_empty();
        let use_pin_cache = has_pins && engine.pin_index_matches(config);
        let mut any_flash_active = false;

        for (slot_idx, row_idx) in vis_range.take(vis_len).enumerate() {
            let row_h = engine.row_heights[row_idx];
            let row_kind = engine.rows[row_idx];
            let flash_action = if need_flash_reconcile {
                self.flash_actions_scratch
                    .get(slot_idx)
                    .copied()
                    .unwrap_or(CalendarSlotFlashAction::EnsureOff)
            } else {
                CalendarSlotFlashAction::EnsureOff
            };
            let slot = &mut self.row_slots[slot_idx];

            let desired_mode = match row_kind {
                DisplayRow::DayHeader { .. } => SlotMode::DayHeader,
                DisplayRow::NowDivider { .. } => SlotMode::NowDivider,
                DisplayRow::Event(_) if is_narrow => SlotMode::EventNarrow,
                DisplayRow::Event(_) => SlotMode::EventWide,
            };

            let mode_changed = slot.cache.mode != Some(desired_mode);
            if mode_changed {
                apply_slot_mode_visibility(ui.window, &theme, slot, desired_mode);
                slot.cache.mode = Some(desired_mode);
                bump_slot_update();
            }

            if (slot.last_height - row_h).abs() > 0.25 {
                let _ = ui.window.set_layout_style(
                    slot.root,
                    ls().width_percent(1.0)
                        .height(px(row_h))
                        .flex_shrink(0.0)
                        .relative(),
                );
                slot.last_height = row_h;
            }

            match row_kind {
                DisplayRow::DayHeader { date, count } => {
                    let text = format_day_header(date, today, count, tr);
                    if force_styles || slot.cache.day_header_text != text {
                        slot.cache.day_header_text = text.clone();
                        ui.window.set_text_paint_only(slot.day_text, text);
                        bump_slot_update();
                    }
                    slot.cache.event_id = None;
                    if slot.flash_active {
                        apply_slot_flash_action(
                            ui.window,
                            &theme,
                            slot,
                            CalendarSlotFlashAction::EnsureOff,
                            force_styles,
                        );
                    }
                }
                DisplayRow::NowDivider { .. } => {
                    let now_lbl = lang.text("widget.economic_calendar.now");
                    if force_styles || slot.cache.now_text != now_lbl {
                        slot.cache.now_text = now_lbl.clone();
                        ui.window.set_text_paint_only(slot.now_text, now_lbl);
                        let _ = ui.window.set_visual_style(
                            slot.now_pill,
                            bg_vis(p.accent_soft, theme.radius.base),
                        );
                        let _ = ui.window.set_visual_style(
                            slot.now_line,
                            VisualStyle::default().with_background(p.accent.with_opacity(0.45)),
                        );
                        ui.window.set_text_color(slot.now_text, p.accent);
                        bump_slot_update();
                    }
                    slot.cache.event_id = None;
                    if slot.flash_active {
                        apply_slot_flash_action(
                            ui.window,
                            &theme,
                            slot,
                            CalendarSlotFlashAction::EnsureOff,
                            force_styles,
                        );
                    }
                }
                DisplayRow::Event(ev_idx) => {
                    let Some(ev) = engine.active_dataset().and_then(|ds| ds.events.get(ev_idx))
                    else {
                        continue;
                    };
                    let selected =
                        selected_event_id.is_some_and(|sel| sel == ev.raw.event_id.as_str());
                    let pinned = if !has_pins {
                        false
                    } else if use_pin_cache {
                        engine.is_pinned_fast(ev.raw.event_id.as_str(), ev.raw.series_id.as_deref())
                    } else {
                        config.is_pinned(ev.raw.event_id.as_str(), ev.raw.series_id.as_deref())
                    };
                    let past = ev.is_past_at(now_i64, today);
                    let remaining_ms = ev.at_ms.map(|at| at - now_i64);
                    let imminent = remaining_ms
                        .filter(|&r| r > 0 && r < IMMINENT_WINDOW_MS)
                        .and_then(format_imminent_badge)
                        .unwrap_or_default();
                    let time_text = format_hhmm(ev.local_hhmm, tr);

                    let tier_changed = slot.cache.tier != Some(self.list_tier);
                    let id_changed =
                        slot.cache.event_id.as_deref() != Some(ev.raw.event_id.as_str());

                    if force_styles || mode_changed || slot.cache.selected != selected {
                        if slot.cache.selected != selected && !mode_changed {
                            ui.window.cancel_node_animations(slot.root);
                        }
                        slot.cache.selected = selected;
                        let (vis, rest_bg) = if selected {
                            (bg_vis(p.accent_soft, theme.radius.base), p.accent_soft)
                        } else {
                            (
                                theme.surface_visual(SurfaceRole::FlatRow),
                                Color::TRANSPARENT,
                            )
                        };
                        let _ = ui.window.set_visual_style(slot.root, vis);
                        ui.window
                            .set_state_style(slot.root, build_row_state_style(&theme, rest_bg));
                    }

                    if force_styles
                        || id_changed
                        || slot.cache.importance != Some(ev.raw.importance)
                    {
                        let edge_vis = if ev.raw.importance == CalendarImportance::High {
                            VisualStyle::default().with_background(p.danger)
                        } else {
                            VisualStyle::default()
                        };
                        let _ = ui.window.set_visual_style(slot.imp_edge, edge_vis);
                    }

                    let layout_force = force_styles || tier_changed || mode_changed;
                    let cell_sync = SlotCellSync {
                        ev,
                        time_text: &time_text,
                        imminent_text: &imminent,
                        pinned,
                        past,
                        show_surprise,
                        show_cat,
                        force: layout_force || id_changed,
                        layout_force,
                    };
                    if is_narrow {
                        sync_narrow_slot_cells(ui.window, &theme, slot, &cell_sync);
                    } else {
                        sync_wide_slot_cells(ui.window, &theme, tr, slot, &cell_sync);
                    }

                    slot.cache.importance = Some(ev.raw.importance);
                    if id_changed {
                        slot.cache.event_id = Some(ev.raw.event_id.clone());
                    }
                    slot.cache.tier = Some(self.list_tier);
                    if need_flash_reconcile || slot.flash_active {
                        apply_slot_flash_action(
                            ui.window,
                            &theme,
                            slot,
                            flash_action,
                            force_styles,
                        );
                    }
                    any_flash_active |= slot.flash_active;
                }
            }
        }

        for slot in self.row_slots.iter_mut().skip(vis_len) {
            if slot.cache.mode != Some(SlotMode::Inactive) {
                apply_slot_mode_visibility(ui.window, &theme, slot, SlotMode::Inactive);
                slot.cache.mode = Some(SlotMode::Inactive);
                slot.cache.event_id = None;
                slot.cache.selected = false;
                slot.cache.importance = None;
                if slot.flash_active {
                    apply_slot_flash_action(
                        ui.window,
                        &theme,
                        slot,
                        CalendarSlotFlashAction::EnsureOff,
                        false,
                    );
                }
            }
            any_flash_active |= slot.flash_active;
        }
        self.any_slot_flash_active = any_flash_active;

        self.sync_sticky_header(
            ui.window,
            StickySyncInput {
                tr,
                sticky,
                today,
                force_styles,
            },
        );

        let was_jump_vis = self.jump_pill_visible;
        if show_jump_now != was_jump_vis {
            self.jump_pill_visible = show_jump_now;
            let _ = ui.window.set_visual_style(
                self.jump_pill_btn,
                if show_jump_now {
                    VisualStyle::default()
                        .with_background(blend_over(p.glass_floating, p.canvas))
                        .with_radius(theme.radius.base)
                        .with_shadow(p.shadow_floating)
                } else {
                    VisualStyle::default().with_opacity(0.0)
                },
            );
            ui.window
                .set_pointer_transparent(self.jump_pill_btn, !show_jump_now);
        }
        if show_jump_now && (now_above != self.jump_pill_now_above || !was_jump_vis) {
            self.jump_pill_now_above = now_above;
            let icon = if now_above {
                IconName::ArrowLineUp
            } else {
                IconName::ArrowLineDown
            };
            Icon::new(icon).size(px(11.0)).color(p.accent).update_node(
                ui.window,
                self.jump_pill_icon,
                p.accent,
            );
        }

        let sb_state = (vp_h, engine.total_height, scroll_y);
        if force_styles
            || list_rect_changed
            || (sb_state.0 - self.last_scrollbar_state.0).abs() > 0.25
            || (sb_state.1 - self.last_scrollbar_state.1).abs() > 0.25
            || (sb_state.2 - self.last_scrollbar_state.2).abs() > 0.25
        {
            self.last_scrollbar_state = sb_state;
            self.scrollbar
                .sync(ui.window, vp_h, engine.total_height, scroll_y);
        }
    }

    fn sync_sticky_header(&mut self, window: &mut Window, input: StickySyncInput<'_>) {
        let StickySyncInput {
            tr,
            sticky,
            today,
            force_styles,
        } = input;
        let Some(state) = sticky else {
            if self.sticky_header.visible || force_styles {
                self.sticky_header.visible = false;
                if (self.sticky_header.last_push_y + STICKY_HEADER_HEIGHT_PX).abs() > 0.05
                    || force_styles
                {
                    self.sticky_header.last_push_y = -STICKY_HEADER_HEIGHT_PX;
                    window.set_motion_scalar(
                        self.sticky_header.root,
                        PropertyKind::TranslateY,
                        -STICKY_HEADER_HEIGHT_PX,
                    );
                }
                if !self.sticky_header.last_text.is_empty() {
                    self.sticky_header.last_text = SmolStr::new_static("");
                    window.set_text_paint_only(self.sticky_header.text, SmolStr::new_static(""));
                }
            }
            return;
        };

        self.sticky_header.visible = true;

        let text = format_day_header(state.date, today, state.count, tr);
        if force_styles || self.sticky_header.last_text != text {
            self.sticky_header.last_text = text.clone();
            window.set_text_paint_only(self.sticky_header.text, text);
        }

        let push = state.push_up_offset_y;
        if force_styles || (push - self.sticky_header.last_push_y).abs() > 0.05 {
            self.sticky_header.last_push_y = push;
            window.set_motion_scalar(self.sticky_header.root, PropertyKind::TranslateY, push);
        }
    }

    pub fn sync_1hz_countdowns(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        engine: &CalendarEngine,
        zone: UtcOffset,
        now_ms: UnixMillis,
    ) {
        let tr = lang.translate();
        let now_i64 = now_ms.as_i64();
        let today = local_today(now_ms, zone);
        let is_narrow = self.list_tier == ListWidthTier::Narrow;
        let p = theme.palette;

        for slot in &mut self.row_slots {
            if !matches!(
                slot.cache.mode,
                Some(SlotMode::EventWide | SlotMode::EventNarrow)
            ) {
                continue;
            }
            let Some(eid) = slot.cache.event_id.as_deref() else {
                continue;
            };
            let Some(ev) = engine.active_dataset().and_then(|ds| ds.get_by_id(eid)) else {
                continue;
            };

            let remaining = ev.at_ms.map(|at| at - now_i64);
            let next_imminent = remaining
                .filter(|&r| r > 0 && r < IMMINENT_WINDOW_MS)
                .and_then(format_imminent_badge)
                .unwrap_or_default();
            let next_past = ev.is_past_at(now_i64, today);

            if slot.cache.imminent_text != next_imminent {
                let was_vis = !slot.cache.imminent_text.is_empty();
                let now_vis = !next_imminent.is_empty();
                slot.cache.imminent_text = next_imminent.clone();
                let vis = if now_vis {
                    bg_vis(p.warning_soft, theme.radius.base)
                } else {
                    VisualStyle::default()
                };
                if is_narrow {
                    if was_vis != now_vis {
                        let _ = window.set_visual_style(slot.n_imminent_badge, vis);
                    }
                    window.set_text_paint_only(slot.n_imminent_text, next_imminent);
                } else {
                    if was_vis != now_vis {
                        let _ = window.set_visual_style(slot.s_imminent_badge, vis);
                    }
                    window.set_text_paint_only(slot.s_imminent_text, next_imminent);
                }
            }

            if slot.cache.past != next_past {
                slot.cache.past = next_past;
                let title_col = if next_past {
                    p.text_muted
                } else {
                    p.text_primary
                };
                let time_col = if next_past {
                    p.text_dim
                } else {
                    p.text_secondary
                };
                if is_narrow {
                    window.set_text_color(slot.n_name_text, title_col);
                    window.set_text_color(slot.n_time_text, time_col);
                } else {
                    window.set_text_color(slot.s_name_text, title_col);
                    window.set_text_color(slot.s_time_text, time_col);
                }
            }
        }

        if self.row_hover.handle.get().is_visible()
            && let Some(eid) = self.row_hover.last_event_id.as_deref()
            && let Some(ev) = engine.active_dataset().and_then(|ds| ds.get_by_id(eid))
        {
            self.row_hover.last_countdown_sec = now_i64.div_euclid(1_000);
            let cd = format_countdown_or_elapsed(ev.at_ms, now_i64, tr);
            if cd != self.row_hover.last_countdown {
                self.row_hover.last_countdown = cd.clone();
                window.set_text_paint_only(self.row_hover.countdown, cd);
            }
        }
    }

    pub fn next_visible_countdown_wake_ms(
        &self,
        engine: &CalendarEngine,
        now_ms: UnixMillis,
    ) -> Option<i64> {
        let now_i64 = now_ms.as_i64();
        let mut earliest: Option<i64> = None;
        let mut push_wake = |ts: i64| {
            if ts > now_i64 {
                earliest = Some(earliest.map_or(ts, |cur| cur.min(ts)));
            }
        };

        if self.next_up_visible {
            let next_sec = (now_i64.div_euclid(1_000) + 1) * 1_000;
            push_wake(next_sec);
        }

        if let Some(ds) = engine.active_dataset() {
            for slot in &self.row_slots {
                if !matches!(
                    slot.cache.mode,
                    Some(SlotMode::EventWide | SlotMode::EventNarrow)
                ) {
                    continue;
                }
                let Some(eid) = slot.cache.event_id.as_deref() else {
                    continue;
                };
                let Some(ev) = ds.get_by_id(eid) else {
                    continue;
                };
                if let Some(at) = ev.at_ms
                    && let Some(boundary) = next_imminent_bucket_boundary_ms(at, now_i64)
                {
                    push_wake(boundary);
                }
            }

            if self.row_hover.handle.get().is_visible()
                && let Some(eid) = self.row_hover.last_event_id.as_deref()
                && let Some(ev) = ds.get_by_id(eid)
                && let Some(at) = ev.at_ms
                && let Some(boundary) = next_countdown_or_elapsed_boundary_ms(at, now_i64)
            {
                push_wake(boundary);
            }
        }

        earliest
    }

    pub fn invalidate_row_hover_cache(&mut self) {
        self.row_hover.invalidate_cache();
    }

    pub fn sync_empty_notice(&mut self, window: &mut Window, message: Option<SmolStr>) {
        let visible = message.is_some();
        let text = message.unwrap_or_default();
        if visible != self.empty_visible {
            self.empty_visible = visible;
            let _ = window.set_layout_style(
                self.empty_notice_wrap,
                if visible {
                    ls().absolute()
                        .inset_all(px(0.0))
                        .column()
                        .align_center()
                        .justify_center()
                        .padding(LogicalEdges::all(px(16.0)))
                } else {
                    ls().display_none()
                },
            );
        }
        if visible && self.last_empty_text != text {
            self.last_empty_text = text.clone();
            let _ = window.set_text(self.empty_notice_text, text);
        }
    }

    pub fn sync_footer(
        &mut self,
        window: &mut Window,
        lang: &LanguageState,
        matched: usize,
        total: usize,
        active_is_live: bool,
        synced_at_ms: UnixMillis,
        zone: UtcOffset,
    ) {
        bump_footer_sync();
        let tr = lang.translate();
        let tz_lbl = format_timezone_label(zone);
        let count_str = if matched == total {
            t!(tr, "widget.economic_calendar.events_total", total = total)
        } else {
            t!(
                tr,
                "widget.economic_calendar.events_count",
                matched = matched,
                total = total
            )
        };
        let left_str = format_smolstr!("{count_str} · {tz_lbl}");
        if left_str != self.last_footer_left {
            self.last_footer_left = left_str.clone();
            let _ = window.set_text(self.footer_left_text, left_str);
        }

        let (right_str, show_back) = if active_is_live {
            let sync_hhmm = if synced_at_ms.as_i64() > 0 {
                let utc_s = (synced_at_ms.as_i64().div_euclid(1_000)).rem_euclid(86_400) as u32;
                let utc_d = local_today(synced_at_ms, UtcOffset::UTC);
                let (_, hm) = local_date_and_hhmm(utc_d, Some(utc_s), zone);
                format_hhmm(hm, tr)
            } else {
                SmolStr::new_static("--:--")
            };
            (
                t!(tr, "widget.economic_calendar.synced", time = sync_hhmm),
                false,
            )
        } else {
            (lang.text("widget.economic_calendar.historical_range"), true)
        };

        if right_str != self.last_footer_right {
            self.last_footer_right = right_str.clone();
            window.set_text_paint_only(self.footer_right_text, right_str);
        }
        if show_back != self.last_footer_back_vis {
            self.last_footer_back_vis = show_back;
            let _ = window.set_layout_style(
                self.footer_back_btn.root(),
                if show_back {
                    row_c(4.0)
                        .height(ControlSize::Xs.height())
                        .padding(LogicalEdges::xy(ControlSize::Xs.pad_x(), px(0.0)))
                        .justify_center()
                } else {
                    ls().display_none()
                },
            );
        }
    }

    pub fn hit_test_row(
        &self,
        window: &Window,
        engine: &CalendarEngine,
        scroll_y: f32,
        screen_pos: LogicalPoint,
    ) -> Option<usize> {
        let rect = window.node_screen_rect(self.list_stage);
        if !rect.contains(screen_pos) {
            return None;
        }
        let local_y = screen_pos.y.value() - rect.origin.y.value();
        if self.sticky_header.visible
            && local_y < STICKY_HEADER_HEIGHT_PX + self.sticky_header.last_push_y
        {
            return None;
        }
        let content_y = scroll_y + local_y;
        if content_y < 0.0 || content_y >= engine.total_height {
            return None;
        }
        let idx = engine
            .row_offsets
            .partition_point(|&off| off <= content_y)
            .saturating_sub(1);
        (idx < engine.rows.len()).then_some(idx)
    }

    pub fn show_row_hover(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        lang: &LanguageState,
        event: &IndexedEvent,
        row_idx: usize,
        zone: UtcOffset,
        now_ms: UnixMillis,
        screen_pos: LogicalPoint,
    ) {
        self.row_hover.show_event(
            window, theme, lang, event, row_idx, zone, now_ms, screen_pos,
        );
    }

    pub fn hide_row_hover(&mut self, window: &mut Window, theme: &Theme) {
        self.row_hover.hide(window, theme);
    }

    pub fn is_date_popover_open(&self) -> bool {
        matches!(
            &self.active_popup,
            Some(ActivePopupDom::Popover { kind, .. })
                if matches!(kind.as_ref(), ActivePopoverKind::DateRange)
        )
    }

    pub fn is_filter_popover_open(&self) -> bool {
        matches!(
            &self.active_popup,
            Some(ActivePopupDom::Popover { kind, .. })
                if matches!(kind.as_ref(), ActivePopoverKind::FilterPanel { .. })
        )
    }

    pub fn is_alert_popover_open(&self) -> bool {
        matches!(
            &self.active_popup,
            Some(ActivePopupDom::Popover { kind, .. })
                if matches!(kind.as_ref(), ActivePopoverKind::AlertsPanel { .. })
        )
    }

    pub fn close_popup(&mut self, window: &mut Window) {
        if let Some(popup) = self.active_popup.take() {
            match popup {
                ActivePopupDom::Popover { handle, mut kind } => {
                    match kind.as_mut() {
                        ActivePopoverKind::FilterPanel {
                            imp_select,
                            country_combo,
                            cat_select,
                            ..
                        } => {
                            let _ = imp_select.close(window);
                            let _ = country_combo.close(window);
                            let _ = cat_select.close(window);
                        }
                        ActivePopoverKind::AlertsPanel {
                            scope_select,
                            lead_select,
                            ..
                        } => {
                            let _ = scope_select.close(window);
                            let _ = lead_select.close(window);
                        }
                        ActivePopoverKind::DateRange => {}
                    }
                    let _ = handle.dismiss(window);
                }
                ActivePopupDom::Menu { handle } => {
                    let _ = handle.close(window);
                }
            }
        }
    }

    pub fn close_popup_immediately(&mut self, window: &mut Window) {
        if let Some(popup) = self.active_popup.take() {
            match popup {
                ActivePopupDom::Popover { handle, mut kind } => {
                    match kind.as_mut() {
                        ActivePopoverKind::FilterPanel {
                            imp_select,
                            country_combo,
                            cat_select,
                            ..
                        } => {
                            let _ = imp_select.close(window);
                            let _ = country_combo.close(window);
                            let _ = cat_select.close(window);
                        }
                        ActivePopoverKind::AlertsPanel {
                            scope_select,
                            lead_select,
                            ..
                        } => {
                            let _ = scope_select.close(window);
                            let _ = lead_select.close(window);
                        }
                        ActivePopoverKind::DateRange => {}
                    }
                    let _ = window.close_overlay_immediately(handle.id());
                }
                ActivePopupDom::Menu { handle } => {
                    let _ = window.close_overlay_immediately(handle.id());
                }
            }
        }
    }

    pub fn clear_popup_if_id(&mut self, pid: PopupId) {
        let matches_id = match &self.active_popup {
            Some(ActivePopupDom::Popover { handle, .. }) => handle.id() == pid,
            Some(ActivePopupDom::Menu { handle }) => handle.id() == pid,
            None => false,
        };
        if matches_id {
            self.active_popup = None;
        }
    }

    pub fn sync_popup_dismissed(&mut self, window: &Window) {
        if let Some(ActivePopupDom::Menu { handle }) = &self.active_popup
            && (!window.has_open_popups() || !window.is_alive(handle.panel()))
        {
            self.active_popup = None;
        }
    }

    pub fn open_date_popover(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        active_from: CalendarDate,
        active_to: CalendarDate,
    ) {
        self.close_popup(ui.window);
        let actions = Rc::clone(&self.actions);
        let q_dismiss = Rc::clone(&self.actions);
        let captured = Rc::new(RefCell::new(None));
        let cap_out = Rc::clone(&captured);

        let init_from = format_calendar_date(active_from);
        let init_to = format_calendar_date(active_to);
        let from_label = lang.text("widget.economic_calendar.from");
        let to_label = lang.text("widget.economic_calendar.to");
        let placeholder = lang.text("widget.economic_calendar.date_placeholder");
        let apply_label = lang.text("widget.economic_calendar.apply");
        let invalid_msg = lang.text("widget.economic_calendar.invalid_range");
        let preset_labels: Vec<(DateRangePreset, SmolStr)> = DateRangePreset::ALL
            .iter()
            .map(|&pr| (pr, lang.text(pr.label_key())))
            .collect();

        let handle = Popover::new()
            .side(PopupSide::Bottom)
            .align(PopupAlign::Start)
            .offset(4.0)
            .margin(8.0)
            .width(px(DATE_POPOVER_WIDTH_PX))
            .a11y_label(lang.text("widget.economic_calendar.date_range"))
            .open_anchored(
                ui,
                self.date_btn.root(),
                move |c, root| {
                    let sp = c.theme.spacing;
                    let presets_row = mount_box_plain(c, root, row_w(sp.xs.0).wrap());
                    for (pr, lbl) in preset_labels {
                        let q = Rc::clone(&actions);
                        Button::new(lbl)
                            .tone(ButtonTone::Default)
                            .size(ControlSize::Xs)
                            .mount_with(c, presets_row, move || {
                                q.borrow_mut().push(ViewAction::SelectPreset(pr));
                            });
                    }
                    let _ = Separator::horizontal().mount(c, root);
                    let (from_field, from_input) =
                        FormField::new(from_label).mount_with(c, root, |cc, slot| {
                            TextInput::new(init_from)
                                .placeholder(placeholder.clone())
                                .size(ControlSize::Xs)
                                .mount(cc, slot)
                        });
                    let (to_field, to_input) =
                        FormField::new(to_label).mount_with(c, root, |cc, slot| {
                            TextInput::new(init_to)
                                .placeholder(placeholder)
                                .size(ControlSize::Xs)
                                .mount(cc, slot)
                        });

                    let fi_apply = from_input.clone();
                    let ti_apply = to_input.clone();
                    let ff_apply = Rc::new(RefCell::new(from_field.clone()));
                    let tf_apply = Rc::new(RefCell::new(to_field.clone()));
                    let fi_ref = Rc::new(RefCell::new(fi_apply));
                    let ti_ref = Rc::new(RefCell::new(ti_apply));
                    let apply_flag = Rc::new(Cell::new(false));
                    let af = Rc::clone(&apply_flag);
                    let apply_btn = Button::new(apply_label)
                        .tone(ButtonTone::Primary)
                        .size(ControlSize::Xs)
                        .full_width(true)
                        .mount_with(c, root, move || af.set(true));

                    let th = c.theme.clone();
                    let q_apply = Rc::clone(&actions);
                    c.window
                        .on_event(apply_btn.root(), EventPhase::Target, move |_, win| {
                            if apply_flag.replace(false) {
                                let f_raw = fi_ref.borrow().value(win);
                                let t_raw = ti_ref.borrow().value(win);
                                let parsed =
                                    parse_calendar_date(&f_raw).zip(parse_calendar_date(&t_raw));
                                let valid = parsed.filter(|&(f, t)| {
                                    f <= t && f.days_until(t).is_some_and(|d| d <= 93)
                                });
                                if let Some((f, t)) = valid {
                                    ff_apply.borrow_mut().set_error(win, None, &th);
                                    tf_apply.borrow_mut().set_error(win, None, &th);
                                    let _ = fi_ref.borrow_mut().set_invalid(win, false, &th);
                                    let _ = ti_ref.borrow_mut().set_invalid(win, false, &th);
                                    q_apply
                                        .borrow_mut()
                                        .push(ViewAction::ApplyCustomRange(f, t));
                                } else {
                                    ff_apply.borrow_mut().set_error(
                                        win,
                                        Some(invalid_msg.clone()),
                                        &th,
                                    );
                                    let _ = fi_ref.borrow_mut().set_invalid(win, true, &th);
                                    let _ = ti_ref.borrow_mut().set_invalid(win, true, &th);
                                }
                            }
                            Propagation::Continue
                        });

                    let _ = (from_field, from_input, to_field, to_input);
                    *cap_out.borrow_mut() = Some(ActivePopoverKind::DateRange);
                },
                Some(Box::new(move |pid, _| {
                    q_dismiss.borrow_mut().push(ViewAction::PopupDismissed(pid));
                })),
            );

        if let Some(kind) = captured.borrow_mut().take() {
            self.active_popup = Some(ActivePopupDom::Popover {
                handle,
                kind: Box::new(kind),
            });
        }
    }

    pub fn open_filter_popover(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        config: &EconomicCalendarConfig,
        extra_countries: &[SmolStr],
    ) {
        self.close_popup(ui.window);
        bump_filter_popover_open();
        let actions = Rc::clone(&self.actions);
        let q_dismiss = Rc::clone(&self.actions);
        let tr = lang.translate();

        let mut all_codes: Vec<SmolStr> = COUNTRIES
            .iter()
            .map(|c| SmolStr::new_static(c.code))
            .collect();
        let mut has_extra = false;
        for extra in extra_countries {
            if COUNTRIES
                .binary_search_by(|c| c.code.cmp(extra.as_str()))
                .is_err()
                && !all_codes[COUNTRIES.len()..].iter().any(|c| c == extra)
            {
                all_codes.push(extra.clone());
                has_extra = true;
            }
        }
        if has_extra {
            all_codes.sort_unstable();
        }
        let country_codes_rc = Rc::new(RefCell::new(all_codes.clone()));
        let cc_for_cb = Rc::clone(&country_codes_rc);

        let country_options: Vec<SelectOption> = all_codes
            .iter()
            .map(|code| {
                let name = localized_country_name(code.as_str(), tr);
                SelectOption::new(code.clone(), format_smolstr!("{code} · {name}"))
            })
            .collect();
        let selected_countries: Vec<usize> = config
            .countries
            .iter()
            .filter_map(|c| all_codes.binary_search(c).ok())
            .collect();

        let cat_options: Vec<SelectOption> = CalendarCategory::ALL
            .iter()
            .map(|&cat| {
                let lbl = localized_category(cat, tr);
                SelectOption::new(lbl.clone(), lbl)
            })
            .collect();
        let selected_cats = config.categories.to_indices();

        let imp_options: Vec<SelectOption> = ImportanceMask::DISPLAY_ORDER
            .iter()
            .map(|&imp| {
                let lbl = localized_importance(imp, tr);
                SelectOption::new(lbl.clone(), lbl)
            })
            .collect();
        let init_imp_indices = config.importances.to_display_indices();

        let init_importances = config.importances;
        let init_categories = config.categories;
        let init_countries = config.countries.clone();
        let init_upcoming = config.upcoming_only;
        let init_pinned = config.pinned_only;
        let init_active_count = config.active_filter_count();

        let title_str = lang.text("widget.economic_calendar.filters");
        let reset_str = lang.text("widget.economic_calendar.reset_filters");
        let imp_title = lang.text("widget.economic_calendar.importance");
        let all_importances_str = lang.text("widget.economic_calendar.all_importances");
        let country_title = lang.text("widget.economic_calendar.country");
        let all_countries_str = lang.text("widget.economic_calendar.all_countries");
        let search_ph = lang.text("widget.economic_calendar.search_placeholder");
        let cat_title = lang.text("widget.economic_calendar.category");
        let all_cats_str = lang.text("widget.economic_calendar.all_categories");
        let upcoming_str = lang.text("widget.economic_calendar.upcoming_only");
        let pinned_str = lang.text("widget.economic_calendar.pinned_only");
        let region_labels: Vec<(RegionPreset, SmolStr)> = RegionPreset::ALL
            .iter()
            .map(|&rp| (rp, lang.text(rp.label_key())))
            .collect();

        let imp_needs_norm = Rc::new(Cell::new(false));
        let imp_needs_norm_cb = Rc::clone(&imp_needs_norm);
        let imp_needs_norm_dom = Rc::clone(&imp_needs_norm);
        let cat_needs_norm = Rc::new(Cell::new(false));
        let cat_needs_norm_cb = Rc::clone(&cat_needs_norm);
        let cat_needs_norm_dom = Rc::clone(&cat_needs_norm);

        let captured = Rc::new(RefCell::new(None));
        let cap_out = Rc::clone(&captured);
        let child_popups: Rc<
            RefCell<Option<(MultiSelectHandle, MultiComboboxHandle, MultiSelectHandle)>>,
        > = Rc::new(RefCell::new(None));
        let child_build = Rc::clone(&child_popups);
        let sm_gap = ui.theme.spacing.sm;

        let handle = Popover::new()
            .side(PopupSide::Bottom)
            .align(PopupAlign::End)
            .offset(4.0)
            .margin(6.0)
            .width(px(FILTER_POPOVER_WIDTH_PX))
            .padding(LogicalEdges::all(sm_gap))
            .a11y_label(title_str.clone())
            .open_anchored(
                ui,
                self.filter_btn.root(),
                move |c, root| {
                    let sp = c.theme.spacing;
                    let p = c.theme.palette;

                    let hdr =
                        mount_box_plain(c, root, row_w(sp.xs.0).align_center().justify_between());
                    mount_ellipsis(c, hdr, title_str, TextRole::SectionTitle, p.text_primary);
                    let q_reset = Rc::clone(&actions);
                    let reset_btn = Button::new(reset_str)
                        .tone(ButtonTone::Ghost)
                        .size(ControlSize::Xs)
                        .disabled(init_active_count == 0)
                        .mount_with(c, hdr, move || {
                            q_reset.borrow_mut().push(ViewAction::ResetAllFilters);
                        });

                    let q_imp = Rc::clone(&actions);
                    let (_, imp_select) = SettingRow::new(imp_title)
                        .control_width(px(POPOVER_CONTROL_WIDTH_PX))
                        .mount_with(c, root, move |cc, slot| {
                            MultiSelect::new(imp_options, init_imp_indices)
                                .size(ControlSize::Xs)
                                .width(px(POPOVER_CONTROL_WIDTH_PX))
                                .popup_align(PopupAlign::End)
                                .placeholder(all_importances_str)
                                .clearable(true)
                                .mount_with(cc, slot, move |indices| {
                                    if indices.len() == ImportanceMask::DISPLAY_ORDER.len() {
                                        imp_needs_norm_cb.set(true);
                                    }
                                    q_imp.borrow_mut().push(ViewAction::SetImportanceFilter(
                                        ImportanceMask::from_display_indices(indices),
                                    ));
                                })
                        });

                    let q_country = Rc::clone(&actions);
                    let (_, country_combo) = SettingRow::new(country_title)
                        .control_width(px(POPOVER_CONTROL_WIDTH_PX))
                        .mount_with(c, root, move |cc, slot| {
                            MultiCombobox::new(country_options, selected_countries)
                                .size(ControlSize::Xs)
                                .width(px(POPOVER_CONTROL_WIDTH_PX))
                                .popup_min_width(px(COUNTRY_COMBO_POPUP_MIN_WIDTH_PX))
                                .popup_align(PopupAlign::End)
                                .placeholder(all_countries_str)
                                .search_placeholder(search_ph)
                                .clearable(true)
                                .mount_with(cc, slot, move |indices| {
                                    let guard = cc_for_cb.borrow();
                                    let picked: Vec<SmolStr> = indices
                                        .iter()
                                        .filter_map(|&i| guard.get(i).cloned())
                                        .collect();
                                    q_country
                                        .borrow_mut()
                                        .push(ViewAction::SetCountryFilter(picked));
                                })
                        });

                    let region_row =
                        mount_box_plain(c, root, row_w(sp.xs.0).wrap().gap(sp.xs, sp.xs));
                    for (rp, lbl) in region_labels {
                        let q = Rc::clone(&actions);
                        Button::new(lbl)
                            .tone(ButtonTone::Default)
                            .size(ControlSize::Xs)
                            .mount_with(c, region_row, move || {
                                q.borrow_mut().push(ViewAction::ApplyRegionPreset(rp));
                            });
                    }

                    let q_cat = Rc::clone(&actions);
                    let (_, cat_select) = SettingRow::new(cat_title)
                        .control_width(px(POPOVER_CONTROL_WIDTH_PX))
                        .mount_with(c, root, move |cc, slot| {
                            MultiSelect::new(cat_options, selected_cats)
                                .size(ControlSize::Xs)
                                .width(px(POPOVER_CONTROL_WIDTH_PX))
                                .popup_min_width(px(CATEGORY_SELECT_POPUP_MIN_WIDTH_PX))
                                .popup_align(PopupAlign::End)
                                .placeholder(all_cats_str)
                                .clearable(true)
                                .mount_with(cc, slot, move |indices| {
                                    if indices.len() == CalendarCategory::ALL.len() {
                                        cat_needs_norm_cb.set(true);
                                    }
                                    q_cat.borrow_mut().push(ViewAction::SetCategoryFilter(
                                        CategoryMask::from_indices(indices),
                                    ));
                                })
                        });

                    let q_up = Rc::clone(&actions);
                    let (_, upcoming_sw) =
                        SettingRow::new(upcoming_str).mount_with(c, root, move |cc, slot| {
                            Switch::new(init_upcoming).size(ControlSize::Xs).mount_with(
                                cc,
                                slot,
                                move || {
                                    q_up.borrow_mut().push(ViewAction::ToggleUpcomingOnly);
                                },
                            )
                        });

                    let q_pin = Rc::clone(&actions);
                    let (_, pinned_sw) =
                        SettingRow::new(pinned_str).mount_with(c, root, move |cc, slot| {
                            Switch::new(init_pinned).size(ControlSize::Xs).mount_with(
                                cc,
                                slot,
                                move || {
                                    q_pin.borrow_mut().push(ViewAction::TogglePinnedOnly);
                                },
                            )
                        });

                    *child_build.borrow_mut() = Some((
                        imp_select.clone(),
                        country_combo.clone(),
                        cat_select.clone(),
                    ));
                    *cap_out.borrow_mut() = Some(ActivePopoverKind::FilterPanel {
                        imp_select,
                        imp_needs_norm: imp_needs_norm_dom,
                        country_combo,
                        country_codes: country_codes_rc,
                        cat_select,
                        cat_needs_norm: cat_needs_norm_dom,
                        upcoming_sw,
                        pinned_sw,
                        reset_btn,
                        last_importances: init_importances,
                        last_categories: init_categories,
                        last_countries: init_countries,
                        last_upcoming: init_upcoming,
                        last_pinned: init_pinned,
                        last_active_count: init_active_count,
                    });
                },
                Some(Box::new(move |pid, win| {
                    if let Some((mut ims, mut cc, mut cs)) = child_popups.borrow_mut().take() {
                        let _ = ims.close(win);
                        let _ = cc.close(win);
                        let _ = cs.close(win);
                    }
                    q_dismiss.borrow_mut().push(ViewAction::PopupDismissed(pid));
                })),
            );

        if let Some(kind) = captured.borrow_mut().take() {
            self.active_popup = Some(ActivePopupDom::Popover {
                handle,
                kind: Box::new(kind),
            });
        }
    }

    pub fn sync_open_filter_popover(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        config: &EconomicCalendarConfig,
    ) {
        let Some(ActivePopupDom::Popover { kind, .. }) = &mut self.active_popup else {
            return;
        };
        let ActivePopoverKind::FilterPanel {
            imp_select,
            imp_needs_norm,
            country_combo,
            country_codes,
            cat_select,
            cat_needs_norm,
            upcoming_sw,
            pinned_sw,
            reset_btn,
            last_importances,
            last_categories,
            last_countries,
            last_upcoming,
            last_pinned,
            last_active_count,
        } = kind.as_mut()
        else {
            return;
        };

        if *last_importances != config.importances || imp_needs_norm.replace(false) {
            *last_importances = config.importances;
            let _ = imp_select.set_selected(window, config.importances.to_display_indices(), theme);
        }

        if *last_countries != config.countries {
            *last_countries = config.countries.clone();
            let sel_cc: Vec<usize> = {
                let codes = country_codes.borrow();
                config
                    .countries
                    .iter()
                    .filter_map(|c| codes.binary_search(c).ok())
                    .collect()
            };
            let _ = country_combo.set_selected(window, sel_cc, theme);
        }

        if *last_categories != config.categories || cat_needs_norm.replace(false) {
            *last_categories = config.categories;
            let _ = cat_select.set_selected(window, config.categories.to_indices(), theme);
        }

        if *last_upcoming != config.upcoming_only {
            *last_upcoming = config.upcoming_only;
            let _ = upcoming_sw.set_checked(window, config.upcoming_only, theme);
        }

        if *last_pinned != config.pinned_only {
            *last_pinned = config.pinned_only;
            let _ = pinned_sw.set_checked(window, config.pinned_only, theme);
        }

        let next_active = config.active_filter_count();
        if *last_active_count != next_active {
            *last_active_count = next_active;
            let _ = reset_btn.set_disabled(window, next_active == 0, theme);
        }
    }

    pub fn open_alert_popover(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        config: &EconomicCalendarConfig,
    ) {
        self.close_popup(ui.window);
        bump_alert_popover_open();
        let actions = Rc::clone(&self.actions);
        let q_dismiss = Rc::clone(&self.actions);
        let alerts = config.alerts;

        let title_str = lang.text("widget.economic_calendar.alerts");
        let sound_str = lang.text("widget.economic_calendar.sound_alerts");
        let toast_str = lang.text("widget.economic_calendar.toast_alerts");
        let release_str = lang.text("widget.economic_calendar.on_release");
        let scope_title = lang.text("widget.economic_calendar.alert_scope");
        let lead_title = lang.text("widget.economic_calendar.lead_time");

        let scope_opts: Vec<SelectOption> = AlertScope::ALL
            .iter()
            .map(|sc| SelectOption::new(sc.label_key(), lang.text(sc.label_key())))
            .collect();
        let scope_idx = AlertScope::ALL.iter().position(|&s| s == alerts.scope);

        let lead_opts: Vec<SelectOption> = PreReleaseLeadTime::ALL
            .iter()
            .map(|lt| SelectOption::new(lt.label_key(), lang.text(lt.label_key())))
            .collect();
        let lead_idx = PreReleaseLeadTime::ALL
            .iter()
            .position(|&l| l == alerts.lead_time);

        let captured = Rc::new(RefCell::new(None));
        let cap_out = Rc::clone(&captured);
        let child_popups: Rc<RefCell<Option<(SelectHandle, SelectHandle)>>> =
            Rc::new(RefCell::new(None));
        let child_build = Rc::clone(&child_popups);
        let sm_gap = ui.theme.spacing.sm;

        let handle = Popover::new()
            .side(PopupSide::Bottom)
            .align(PopupAlign::End)
            .offset(4.0)
            .margin(6.0)
            .width(px(ALERT_POPOVER_WIDTH_PX))
            .padding(LogicalEdges::all(sm_gap))
            .a11y_label(title_str.clone())
            .open_anchored(
                ui,
                self.alert_btn.root(),
                move |c, root| {
                    let p = c.theme.palette;
                    c.mount_text_styled(
                        root,
                        title_str,
                        single_line_ts(
                            &c.theme,
                            TextRole::SectionTitle,
                            p.text_primary,
                            TextAlign::Start,
                        ),
                        ls().width_percent(1.0).min_width(px(0.0)),
                    );

                    let q_snd = Rc::clone(&actions);
                    let (_, sound_sw) =
                        SettingRow::new(sound_str).mount_with(c, root, move |cc, slot| {
                            Switch::new(alerts.sound_enabled)
                                .size(ControlSize::Xs)
                                .mount_with(cc, slot, move || {
                                    q_snd.borrow_mut().push(ViewAction::ToggleSoundEnabled);
                                })
                        });

                    let q_tst = Rc::clone(&actions);
                    let (_, toast_sw) =
                        SettingRow::new(toast_str).mount_with(c, root, move |cc, slot| {
                            Switch::new(alerts.toast_enabled)
                                .size(ControlSize::Xs)
                                .mount_with(cc, slot, move || {
                                    q_tst.borrow_mut().push(ViewAction::ToggleToastEnabled);
                                })
                        });

                    let q_rel = Rc::clone(&actions);
                    let (_, on_release_sw) =
                        SettingRow::new(release_str).mount_with(c, root, move |cc, slot| {
                            Switch::new(alerts.on_release)
                                .size(ControlSize::Xs)
                                .mount_with(cc, slot, move || {
                                    q_rel.borrow_mut().push(ViewAction::ToggleOnRelease);
                                })
                        });

                    let q_sc = Rc::clone(&actions);
                    let (_, scope_select) = SettingRow::new(scope_title)
                        .control_width(px(POPOVER_CONTROL_WIDTH_PX))
                        .mount_with(c, root, move |cc, slot| {
                            Select::new(scope_opts, scope_idx)
                                .size(ControlSize::Xs)
                                .width(px(POPOVER_CONTROL_WIDTH_PX))
                                .popup_min_width(px(ALERT_SCOPE_POPUP_MIN_WIDTH_PX))
                                .popup_align(PopupAlign::End)
                                .mount_with(cc, slot, move |idx| {
                                    if let Some(&sc) = AlertScope::ALL.get(idx) {
                                        q_sc.borrow_mut().push(ViewAction::SetAlertScope(sc));
                                    }
                                })
                        });

                    let q_lt = Rc::clone(&actions);
                    let (_, lead_select) = SettingRow::new(lead_title)
                        .control_width(px(POPOVER_CONTROL_WIDTH_PX))
                        .mount_with(c, root, move |cc, slot| {
                            Select::new(lead_opts, lead_idx)
                                .size(ControlSize::Xs)
                                .width(px(POPOVER_CONTROL_WIDTH_PX))
                                .popup_align(PopupAlign::End)
                                .mount_with(cc, slot, move |idx| {
                                    if let Some(&lt) = PreReleaseLeadTime::ALL.get(idx) {
                                        q_lt.borrow_mut().push(ViewAction::SetPreReleaseLead(lt));
                                    }
                                })
                        });

                    *child_build.borrow_mut() = Some((scope_select.clone(), lead_select.clone()));
                    *cap_out.borrow_mut() = Some(ActivePopoverKind::AlertsPanel {
                        sound_sw,
                        toast_sw,
                        on_release_sw,
                        scope_select,
                        lead_select,
                        last_alerts: alerts,
                    });
                },
                Some(Box::new(move |pid, win| {
                    if let Some((mut ss, mut ls_h)) = child_popups.borrow_mut().take() {
                        let _ = ss.close(win);
                        let _ = ls_h.close(win);
                    }
                    q_dismiss.borrow_mut().push(ViewAction::PopupDismissed(pid));
                })),
            );

        if let Some(kind) = captured.borrow_mut().take() {
            self.active_popup = Some(ActivePopupDom::Popover {
                handle,
                kind: Box::new(kind),
            });
        }
    }

    pub fn sync_open_alert_popover(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        config: &EconomicCalendarConfig,
    ) {
        let Some(ActivePopupDom::Popover { kind, .. }) = &mut self.active_popup else {
            return;
        };
        let ActivePopoverKind::AlertsPanel {
            sound_sw,
            toast_sw,
            on_release_sw,
            scope_select,
            lead_select,
            last_alerts,
        } = kind.as_mut()
        else {
            return;
        };
        if *last_alerts == config.alerts {
            return;
        }
        if last_alerts.sound_enabled != config.alerts.sound_enabled {
            let _ = sound_sw.set_checked(window, config.alerts.sound_enabled, theme);
        }
        if last_alerts.toast_enabled != config.alerts.toast_enabled {
            let _ = toast_sw.set_checked(window, config.alerts.toast_enabled, theme);
        }
        if last_alerts.on_release != config.alerts.on_release {
            let _ = on_release_sw.set_checked(window, config.alerts.on_release, theme);
        }
        if last_alerts.scope != config.alerts.scope {
            let sc_idx = AlertScope::ALL
                .iter()
                .position(|&s| s == config.alerts.scope);
            let _ = scope_select.set_selected(window, sc_idx, theme);
        }
        if last_alerts.lead_time != config.alerts.lead_time {
            let lt_idx = PreReleaseLeadTime::ALL
                .iter()
                .position(|&l| l == config.alerts.lead_time);
            let _ = lead_select.set_selected(window, lt_idx, theme);
        }
        *last_alerts = config.alerts;
    }

    pub fn open_row_context_menu(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        event: &IndexedEvent,
        pinned: bool,
        has_filters: bool,
        position: LogicalPoint,
    ) {
        self.close_popup(ui.window);
        let tr = lang.translate();
        let cat_lbl = localized_category(event.raw.category, tr);
        let pin_item = MenuItem::new(
            "pin",
            lang.text(if pinned {
                "widget.economic_calendar.unpin_event"
            } else {
                "widget.economic_calendar.pin_event"
            }),
        )
        .icon(if pinned {
            IconName::StarFill
        } else {
            IconName::Star
        });
        let inspect_item = MenuItem::new(
            "inspect",
            lang.text("widget.economic_calendar.view_details"),
        )
        .icon(IconName::ChartLine);
        let copy_item = MenuItem::new("copy", lang.text("widget.economic_calendar.copy_summary"))
            .icon(IconName::Copy);
        let country_item = MenuItem::new(
            "only_country",
            t!(
                tr,
                "widget.economic_calendar.only_this_country",
                country = event.country_upper
            ),
        )
        .icon(IconName::Filter);
        let cat_item = MenuItem::new(
            "only_category",
            t!(
                tr,
                "widget.economic_calendar.only_this_category",
                category = cat_lbl
            ),
        )
        .icon(IconName::Filter);
        let clear_item = MenuItem::new(
            "clear_filters",
            lang.text("widget.economic_calendar.clear_all_filters"),
        )
        .icon(IconName::FilterOff)
        .disabled(!has_filters);

        let entries = vec![
            MenuEntry::Item(pin_item),
            MenuEntry::Item(inspect_item),
            MenuEntry::Item(copy_item),
            MenuEntry::Divider,
            MenuEntry::Item(country_item),
            MenuEntry::Item(cat_item),
            MenuEntry::Item(clear_item),
        ];

        let eid = event.raw.event_id.clone();
        let cc = event.country_upper.clone();
        let cat = event.raw.category;
        let q = Rc::clone(&self.actions);

        let handle =
            ContextMenu::new(entries)
                .min_width(px(210.0))
                .open_at(ui, position, move |id| {
                    let mut acts = q.borrow_mut();
                    match id.as_str() {
                        "pin" => acts.push(ViewAction::ContextPin(eid.clone())),
                        "inspect" => acts.push(ViewAction::ContextInspect(eid.clone())),
                        "copy" => acts.push(ViewAction::ContextCopy(eid.clone())),
                        "only_country" => acts.push(ViewAction::ContextOnlyCountry(cc.clone())),
                        "only_category" => acts.push(ViewAction::ContextOnlyCategory(cat)),
                        "clear_filters" => acts.push(ViewAction::ContextClearFilters),
                        _ => {}
                    }
                });

        self.active_popup = Some(ActivePopupDom::Menu { handle });
    }

    pub fn apply_theme_and_locale(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        config: &EconomicCalendarConfig,
        custom_range: Option<(CalendarDate, CalendarDate)>,
    ) {
        self.close_popup_immediately(ctx.window);
        let theme = ctx.theme.clone();
        let p = theme.palette;

        self.scrollbar.sync_theme(ctx.window, &theme);
        self.row_hover
            .apply_theme_and_locale(ctx.window, &theme, lang);
        self.dock_inspector
            .apply_theme_and_locale(ctx.window, &theme, lang);

        let _ = ctx.window.set_visual_style(
            self.dock_divider,
            VisualStyle::default().with_background(p.divider),
        );
        let _ = ctx.window.set_visual_style(
            self.next_up_divider,
            VisualStyle::default().with_background(p.divider),
        );
        let _ = ctx.window.set_visual_style(
            self.sticky_header.root,
            VisualStyle::default().with_background(p.section_card),
        );
        ctx.window
            .set_text_color(self.sticky_header.text, p.text_primary);
        ctx.window
            .set_text_color(self.next_up_prefix, p.text_secondary);
        ctx.window.set_text_color(self.next_up_name, p.text_primary);
        ctx.window.set_text_color(self.next_up_countdown, p.accent);
        attach_row_motion(ctx, self.next_up_strip, Color::TRANSPARENT, false);
        self.last_next_up_kind = None;

        let _ = self.search_input.set_placeholder(
            ctx.window,
            lang.text("widget.economic_calendar.search_placeholder"),
            &theme,
        );

        let alert_tip = lang.text("widget.economic_calendar.alerts");
        ctx.window
            .set_tooltip(self.alert_btn.root(), Some(alert_tip.clone()));
        ctx.window.set_a11y_label(self.alert_btn.root(), alert_tip);

        let widget_name = lang.text("widget.names.economic_calendar");
        ctx.window
            .set_a11y_label(self.body_root, widget_name.clone());
        ctx.window
            .set_a11y_label(self.toolbar_row, widget_name.clone());
        ctx.window.set_a11y_label(self.list_stage, widget_name);

        let _ = ctx.window.set_text(
            self.hdr_actual,
            lang.text("widget.economic_calendar.actual"),
        );
        let _ = ctx.window.set_text(
            self.hdr_surprise,
            lang.text("widget.economic_calendar.surprise"),
        );
        let _ = ctx.window.set_text(
            self.hdr_forecast,
            lang.text("widget.economic_calendar.forecast"),
        );
        let _ = ctx.window.set_text(
            self.hdr_previous,
            lang.text("widget.economic_calendar.previous"),
        );
        for hdr in [
            self.hdr_actual,
            self.hdr_surprise,
            self.hdr_forecast,
            self.hdr_previous,
        ] {
            ctx.window.set_text_color(hdr, p.text_muted);
        }

        let jump_lbl_str = lang.text("widget.economic_calendar.jump_to_now");
        ctx.window
            .set_a11y_label(self.jump_pill_btn, jump_lbl_str.clone());
        let _ = ctx.window.set_text(self.jump_pill_label, jump_lbl_str);
        ctx.window
            .set_text_color(self.jump_pill_label, p.text_primary);
        Icon::new(if self.jump_pill_now_above {
            IconName::ArrowLineUp
        } else {
            IconName::ArrowLineDown
        })
        .size(px(11.0))
        .color(p.accent)
        .update_node(ctx.window, self.jump_pill_icon, p.accent);
        let _ = ctx.window.set_visual_style(
            self.jump_pill_btn,
            if self.jump_pill_visible {
                VisualStyle::default()
                    .with_background(blend_over(p.glass_floating, p.canvas))
                    .with_radius(theme.radius.base)
                    .with_shadow(p.shadow_floating)
            } else {
                VisualStyle::default().with_opacity(0.0)
            },
        );
        let _ = self.footer_back_btn.set_label(
            ctx.window,
            lang.text("widget.economic_calendar.back_to_this_week"),
        );

        self.date_btn.sync_theme(ctx.window, &theme);
        self.filter_btn.sync_theme(ctx.window, &theme);
        self.alert_btn.sync_theme(ctx.window, &theme);
        self.last_date_btn_label = SmolStr::new_static("");
        self.last_filter_count = usize::MAX;
        self.sync_toolbar(ctx.window, &theme, lang, config, custom_range);

        ctx.window
            .set_text_color(self.footer_left_text, p.text_muted);
        ctx.window
            .set_text_color(self.footer_right_text, p.text_muted);
        ctx.window
            .set_text_color(self.empty_notice_text, p.text_muted);

        for slot in &mut self.row_slots {
            slot.cache.mode = None;
            slot.cache.day_header_text = SmolStr::new_static("");
            slot.cache.now_text = SmolStr::new_static("");
            slot.cache.cat_text = SmolStr::new_static("");
            slot.cache.importance = None;
            slot.last_flash_outcome = None;
            if !slot.flash_active {
                let _ = ctx
                    .window
                    .set_visual_style(slot.flash_bg, VisualStyle::default());
            }
        }
    }

    pub fn unmount(&mut self, window: &mut Window) {
        self.close_popup_immediately(window);
        self.row_hover.unmount(window);
        self.dock_inspector.unmount(window);
        for slot in &self.row_slots {
            window.cancel_node_animations(slot.flash_bg);
        }
    }

    fn ensure_slot_capacity(&mut self, ui: &mut UiContext<'_>, needed: usize) {
        if self.row_slots.len() < needed {
            bump_slot_pool_rebuild();
            while self.row_slots.len() < needed {
                let slot_idx = self.row_slots.len();
                let slot = mount_row_slot(ui, self.rows_layer, slot_idx, Rc::clone(&self.actions));
                self.row_slots.push(slot);
            }
        }
    }
}

fn mount_row_slot(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    slot_idx: usize,
    actions: Rc<RefCell<Vec<ViewAction>>>,
) -> RowSlotDom {
    let theme = ui.theme.clone();
    let p = theme.palette;

    let root = ui.mount_box(
        parent,
        ls().width_percent(1.0)
            .height(px(28.0))
            .flex_shrink(0.0)
            .relative(),
        VisualStyle::default(),
    );
    ui.set_cursor(root, Cursor::Pointer);
    ui.window.set_pointer_transparent(root, true);

    let flash_bg = ui.mount_box(
        root,
        ls().absolute().inset_all(px(0.0)),
        VisualStyle::default(),
    );
    ui.window.set_pointer_transparent(flash_bg, true);
    ui.window
        .set_motion_scalar(flash_bg, PropertyKind::Opacity, 0.0);

    let imp_edge = ui.mount_box(
        root,
        ls().absolute()
            .inset_xy(px(0.0), px(2.0))
            .width(px(2.0))
            .height_percent(0.85),
        VisualStyle::default(),
    );
    ui.window.set_pointer_transparent(imp_edge, true);

    let day_box = ui.mount_box(
        root,
        row_c(0.0)
            .absolute()
            .inset_all(px(0.0))
            .padding(LogicalEdges::xy(px(ROW_PAD_X_PX), px(0.0))),
        VisualStyle::default(),
    );
    ui.window.set_pointer_transparent(day_box, true);
    let day_text = ui.mount_text_styled(
        day_box,
        SmolStr::new_static(""),
        single_line_ts(
            &theme,
            TextRole::CompactLabel,
            p.text_primary,
            TextAlign::Start,
        ),
        ls().width_percent(1.0).min_width(px(0.0)),
    );
    ui.window.set_pointer_transparent(day_text, true);

    let now_box = mount_box_plain(
        ui,
        root,
        row_c(6.0)
            .absolute()
            .inset_all(px(0.0))
            .padding(LogicalEdges::xy(px(ROW_PAD_X_PX), px(0.0))),
    );
    ui.window.set_pointer_transparent(now_box, true);
    let now_pill = ui.mount_box(
        now_box,
        row_c(0.0)
            .height(px(18.0))
            .padding(LogicalEdges::xy(px(6.0), px(0.0)))
            .flex_shrink(0.0),
        VisualStyle::default(),
    );
    ui.window.set_pointer_transparent(now_pill, true);
    let now_text = ui.mount_text_styled(
        now_pill,
        SmolStr::new_static(""),
        single_line_ts(&theme, TextRole::CompactLabel, p.accent, TextAlign::Center),
        ls().min_width(px(34.0)),
    );
    ui.window.set_pointer_transparent(now_text, true);
    let now_line = ui.mount_box(
        now_box,
        ls().flex_grow(1.0).height(px(1.0)),
        VisualStyle::default(),
    );
    ui.window.set_pointer_transparent(now_line, true);

    let single_box = mount_box_plain(
        ui,
        root,
        row_c(COL_GAP_PX)
            .absolute()
            .inset_all(px(0.0))
            .padding(LogicalEdges::xy(px(ROW_PAD_X_PX), px(0.0))),
    );
    ui.window.set_pointer_transparent(single_box, true);

    let s_pin_btn = ui.mount_box(
        single_box,
        row_c(0.0)
            .width(px(PIN_COL_W))
            .height(px(22.0))
            .justify_center()
            .flex_shrink(0.0),
        VisualStyle::default().with_radius(theme.radius.base),
    );
    ui.set_cursor(s_pin_btn, Cursor::Pointer);
    ui.window.set_pointer_transparent(s_pin_btn, true);
    let s_pin_icon = Icon::new(IconName::Star)
        .size(IconSize::Xs.px())
        .color(p.text_dim)
        .mount(ui, s_pin_btn);
    ui.window.set_pointer_transparent(s_pin_icon, true);
    let _ = ui
        .window
        .set_visual_style(s_pin_icon, VisualStyle::default().with_opacity(0.0));

    let s_time_box = mount_box_plain(
        ui,
        single_box,
        row_c(3.0).width(px(TIME_COL_W)).flex_shrink(0.0),
    );
    ui.window.set_pointer_transparent(s_time_box, true);
    let s_time_text = ui.mount_text_styled(
        s_time_box,
        SmolStr::new_static(""),
        single_line_ts(
            &theme,
            TextRole::NumericCompact,
            p.text_secondary,
            TextAlign::Start,
        ),
        ls().width(px(40.0)).flex_shrink(0.0),
    );
    ui.window.set_pointer_transparent(s_time_text, true);
    let s_imminent_badge = mount_box_plain(
        ui,
        s_time_box,
        row_c(0.0)
            .width(px(32.0))
            .height(px(16.0))
            .justify_center()
            .flex_shrink(0.0),
    );
    ui.window.set_pointer_transparent(s_imminent_badge, true);
    let s_imminent_text = ui.mount_text_styled(
        s_imminent_badge,
        SmolStr::new_static(""),
        single_line_ts(
            &theme,
            TextRole::NumericCompact,
            p.warning,
            TextAlign::Center,
        ),
        ls().width_percent(1.0),
    );
    ui.window.set_pointer_transparent(s_imminent_text, true);

    let s_country_text = ui.mount_text_styled(
        single_box,
        SmolStr::new_static(""),
        single_line_ts(
            &theme,
            TextRole::CompactLabel,
            p.text_secondary,
            TextAlign::Start,
        ),
        ls().width(px(COUNTRY_COL_W)).flex_shrink(0.0),
    );
    ui.window.set_pointer_transparent(s_country_text, true);

    let s_imp_wrap = mount_box_plain(
        ui,
        single_box,
        row_c(2.0)
            .width(px(IMP_COL_W))
            .justify_center()
            .flex_shrink(0.0),
    );
    ui.window.set_pointer_transparent(s_imp_wrap, true);
    let s_imp_bars = std::array::from_fn(|i| {
        let h = match i {
            0 => 5.0,
            1 => 8.0,
            _ => 11.0,
        };
        let b = box_bg(
            ui,
            s_imp_wrap,
            ls().size(px(2.5), px(h)).flex_shrink(0.0),
            p.text_dim,
            theme.radius.none,
        );
        ui.window.set_pointer_transparent(b, true);
        let _ = ui
            .window
            .set_visual_style(b, VisualStyle::default().with_opacity(0.0));
        b
    });

    let s_name_box = mount_box_plain(
        ui,
        single_box,
        row_c(4.0)
            .flex_grow(1.0)
            .flex_basis(px(0.0))
            .min_width(px(80.0)),
    );
    ui.window.set_pointer_transparent(s_name_box, true);
    let s_name_text = mount_ellipsis(
        ui,
        s_name_box,
        SmolStr::new_static(""),
        TextRole::Body,
        p.text_primary,
    );
    let s_cat_badge = mount_box_plain(
        ui,
        s_name_box,
        row_c(0.0)
            .width(px(68.0))
            .height(px(16.0))
            .padding(LogicalEdges::xy(px(4.0), px(0.0)))
            .justify_center()
            .flex_shrink(0.0),
    );
    ui.window.set_pointer_transparent(s_cat_badge, true);
    let s_cat_text = ui.mount_text_styled(
        s_cat_badge,
        SmolStr::new_static(""),
        single_line_ts(&theme, TextRole::Meta, p.text_muted, TextAlign::Center),
        ls().width_percent(1.0),
    );
    ui.window.set_pointer_transparent(s_cat_text, true);

    let s_actual_text = ui.mount_text_styled(
        single_box,
        SmolStr::new_static(""),
        single_line_ts(
            &theme,
            TextRole::NumericCompact,
            p.text_primary,
            TextAlign::End,
        ),
        ls().width(px(ACTUAL_COL_W)).flex_shrink(0.0),
    );
    ui.window.set_pointer_transparent(s_actual_text, true);

    let s_surprise_text = ui.mount_text_styled(
        single_box,
        SmolStr::new_static(""),
        single_line_ts(
            &theme,
            TextRole::NumericCompact,
            p.text_secondary,
            TextAlign::End,
        ),
        surprise_col_layout(true),
    );
    ui.window.set_pointer_transparent(s_surprise_text, true);

    let s_forecast_text = ui.mount_text_styled(
        single_box,
        SmolStr::new_static(""),
        single_line_ts(
            &theme,
            TextRole::NumericCompact,
            p.text_secondary,
            TextAlign::End,
        ),
        ls().width(px(FORECAST_COL_W)).flex_shrink(0.0),
    );
    ui.window.set_pointer_transparent(s_forecast_text, true);

    let s_prev_box = mount_box_plain(
        ui,
        single_box,
        row_c(3.0)
            .width(px(PREVIOUS_COL_W))
            .justify_end()
            .flex_shrink(0.0),
    );
    ui.window.set_pointer_transparent(s_prev_box, true);
    let s_rev_dot = ui.mount_box(
        s_prev_box,
        ls().size(px(4.0), px(4.0)).flex_shrink(0.0),
        bg_vis(p.warning, theme.radius.pill).with_opacity(0.0),
    );
    ui.window.set_pointer_transparent(s_rev_dot, true);
    let s_prev_text = ui.mount_text_styled(
        s_prev_box,
        SmolStr::new_static(""),
        single_line_ts(
            &theme,
            TextRole::NumericCompact,
            p.text_muted,
            TextAlign::End,
        ),
        ls().flex_grow(1.0).flex_basis(px(0.0)).min_width(px(0.0)),
    );
    ui.window.set_pointer_transparent(s_prev_text, true);

    let narrow_box = mount_box_plain(
        ui,
        root,
        col_w(2.0)
            .absolute()
            .inset_all(px(0.0))
            .padding(LogicalEdges::xy(px(ROW_PAD_X_PX), px(2.0))),
    );
    ui.window.set_pointer_transparent(narrow_box, true);
    let n_line1 = mount_box_plain(
        ui,
        narrow_box,
        row_c(4.0).width_percent(1.0).height(px(20.0)),
    );
    ui.window.set_pointer_transparent(n_line1, true);
    let n_time_text = ui.mount_text_styled(
        n_line1,
        SmolStr::new_static(""),
        single_line_ts(
            &theme,
            TextRole::NumericCompact,
            p.text_secondary,
            TextAlign::Start,
        ),
        ls().width(px(38.0)).flex_shrink(0.0),
    );
    ui.window.set_pointer_transparent(n_time_text, true);
    let n_imminent_badge = mount_box_plain(
        ui,
        n_line1,
        row_c(0.0)
            .width(px(30.0))
            .height(px(16.0))
            .justify_center()
            .flex_shrink(0.0),
    );
    ui.window.set_pointer_transparent(n_imminent_badge, true);
    let n_imminent_text = ui.mount_text_styled(
        n_imminent_badge,
        SmolStr::new_static(""),
        single_line_ts(
            &theme,
            TextRole::NumericCompact,
            p.warning,
            TextAlign::Center,
        ),
        ls().width_percent(1.0),
    );
    ui.window.set_pointer_transparent(n_imminent_text, true);
    let n_country_text = ui.mount_text_styled(
        n_line1,
        SmolStr::new_static(""),
        single_line_ts(
            &theme,
            TextRole::CompactLabel,
            p.text_secondary,
            TextAlign::Start,
        ),
        ls().width(px(24.0)).flex_shrink(0.0),
    );
    ui.window.set_pointer_transparent(n_country_text, true);
    let n_name_text = ui.mount_text_styled(
        n_line1,
        SmolStr::new_static(""),
        single_line_ts(&theme, TextRole::Body, p.text_primary, TextAlign::Start),
        ls().flex_grow(1.0).flex_shrink(1.0).min_width(px(120.0)),
    );
    ui.window.set_pointer_transparent(n_name_text, true);
    let n_pin_btn = ui.mount_box(
        n_line1,
        row_c(0.0)
            .size(px(20.0), px(20.0))
            .justify_center()
            .flex_shrink(0.0),
        VisualStyle::default().with_radius(theme.radius.base),
    );
    ui.set_cursor(n_pin_btn, Cursor::Pointer);
    ui.window.set_pointer_transparent(n_pin_btn, true);
    let n_pin_icon = Icon::new(IconName::Star)
        .size(IconSize::Xs.px())
        .color(p.text_dim)
        .mount(ui, n_pin_btn);
    ui.window.set_pointer_transparent(n_pin_icon, true);
    let _ = ui
        .window
        .set_visual_style(n_pin_icon, VisualStyle::default().with_opacity(0.0));

    let n_line2 = mount_box_plain(
        ui,
        narrow_box,
        row_c(6.0).width_percent(1.0).height(px(20.0)),
    );
    ui.window.set_pointer_transparent(n_line2, true);
    let n_actual_text = ui.mount_text_styled(
        n_line2,
        SmolStr::new_static(""),
        single_line_ts(
            &theme,
            TextRole::NumericCompact,
            p.text_primary,
            TextAlign::Start,
        ),
        ls().flex_grow(1.0).flex_basis(px(0.0)).min_width(px(0.0)),
    );
    ui.window.set_pointer_transparent(n_actual_text, true);
    let n_forecast_text = ui.mount_text_styled(
        n_line2,
        SmolStr::new_static(""),
        single_line_ts(
            &theme,
            TextRole::NumericCompact,
            p.text_secondary,
            TextAlign::Center,
        ),
        ls().flex_grow(1.0).flex_basis(px(0.0)).min_width(px(0.0)),
    );
    ui.window.set_pointer_transparent(n_forecast_text, true);
    let n_prev_text = ui.mount_text_styled(
        n_line2,
        SmolStr::new_static(""),
        single_line_ts(
            &theme,
            TextRole::NumericCompact,
            p.text_muted,
            TextAlign::End,
        ),
        ls().flex_grow(1.0).flex_basis(px(0.0)).min_width(px(0.0)),
    );
    ui.window.set_pointer_transparent(n_prev_text, true);

    let q_pin_s = Rc::clone(&actions);
    wire_click_handler(ui, s_pin_btn, false, move || {
        q_pin_s
            .borrow_mut()
            .push(ViewAction::TogglePinRow(slot_idx));
    });
    let q_pin_n = Rc::clone(&actions);
    wire_click_handler(ui, n_pin_btn, false, move || {
        q_pin_n
            .borrow_mut()
            .push(ViewAction::TogglePinRow(slot_idx));
    });
    let q_click = Rc::clone(&actions);
    wire_click_handler(ui, root, false, move || {
        q_click.borrow_mut().push(ViewAction::ClickRow(slot_idx));
    });

    RowSlotDom {
        root,
        flash_bg,
        imp_edge,
        day_box,
        day_text,
        now_pill,
        now_text,
        now_line,
        s_pin_btn,
        s_pin_icon,
        s_time_text,
        s_imminent_badge,
        s_imminent_text,
        s_country_text,
        s_imp_bars,
        s_name_text,
        s_cat_badge,
        s_cat_text,
        s_actual_text,
        s_surprise_text,
        s_forecast_text,
        s_prev_box,
        s_rev_dot,
        s_prev_text,
        n_time_text,
        n_imminent_badge,
        n_imminent_text,
        n_country_text,
        n_name_text,
        n_pin_btn,
        n_pin_icon,
        n_actual_text,
        n_forecast_text,
        n_prev_text,
        last_height: 28.0,
        flash_active: false,
        last_flash_outcome: None,
        cache: SlotVisualCache::default(),
    }
}

fn build_row_state_style(theme: &Theme, rest_bg: Color) -> NodeStateStyle {
    let p = theme.palette;
    let m = theme.motion;
    let (hover_bg, press_bg) = if rest_bg == p.accent_soft {
        (p.accent_soft_hover, p.accent_soft_press)
    } else {
        (p.hover_veil, p.active_veil)
    };
    NodeStateStyle::default()
        .with_rest(StateStyleTarget {
            fill: Some(rest_bg),
            ..Default::default()
        })
        .with_hover(StateStyleTarget {
            fill: Some(hover_bg),
            ..Default::default()
        })
        .with_pressed(StateStyleTarget {
            fill: Some(press_bg),
            ..Default::default()
        })
        .with_focus_ring(theme.focus_ring())
        .with_durations(m.hover_duration_s, m.press_duration_s)
}

fn apply_slot_mode_visibility(
    window: &mut Window,
    theme: &Theme,
    slot: &mut RowSlotDom,
    mode: SlotMode,
) {
    let p = theme.palette;
    let prev_mode = slot.cache.mode;

    if matches!(
        mode,
        SlotMode::Inactive | SlotMode::DayHeader | SlotMode::NowDivider
    ) {
        window.cancel_node_animations(slot.root);
        window.set_state_style(slot.root, NodeStateStyle::default());
        let _ = window.set_visual_style(slot.root, VisualStyle::default());
        let _ = window.set_visual_style(slot.imp_edge, VisualStyle::default());
        slot.cache.selected = false;
    } else if !matches!(prev_mode, Some(SlotMode::EventWide | SlotMode::EventNarrow)) {
        let _ = window.set_visual_style(slot.root, theme.surface_visual(SurfaceRole::FlatRow));
        window.set_state_style(slot.root, build_row_state_style(theme, Color::TRANSPARENT));
    }

    if mode == SlotMode::DayHeader {
        let _ = window.set_visual_style(
            slot.day_box,
            VisualStyle::default().with_background(p.section_card),
        );
    } else if prev_mode == Some(SlotMode::DayHeader) || prev_mode.is_none() {
        let _ = window.set_visual_style(slot.day_box, VisualStyle::default());
        window.set_text_paint_only(slot.day_text, SmolStr::new_static(""));
        slot.cache.day_header_text = SmolStr::new_static("");
    }

    if mode == SlotMode::NowDivider {
        let _ = window.set_visual_style(slot.now_pill, bg_vis(p.accent_soft, theme.radius.base));
        let _ = window.set_visual_style(
            slot.now_line,
            VisualStyle::default().with_background(p.accent.with_opacity(0.45)),
        );
    } else if prev_mode == Some(SlotMode::NowDivider) || prev_mode.is_none() {
        let _ = window.set_visual_style(slot.now_pill, VisualStyle::default());
        let _ = window.set_visual_style(slot.now_line, VisualStyle::default());
        window.set_text_paint_only(slot.now_text, SmolStr::new_static(""));
        slot.cache.now_text = SmolStr::new_static("");
    }

    if mode == SlotMode::EventWide {
        let _ = window.set_visual_style(slot.s_pin_icon, VisualStyle::default());
    } else if matches!(prev_mode, None | Some(SlotMode::EventWide)) {
        clear_wide_slot_leaves(window, slot);
    }

    if mode == SlotMode::EventNarrow {
        let _ = window.set_visual_style(slot.n_pin_icon, VisualStyle::default());
    } else if matches!(prev_mode, None | Some(SlotMode::EventNarrow)) {
        clear_narrow_slot_leaves(window, slot);
    }

    let is_event = matches!(mode, SlotMode::EventWide | SlotMode::EventNarrow);
    window.set_pointer_transparent(slot.root, !is_event);
    window.set_pointer_transparent(slot.s_pin_btn, mode != SlotMode::EventWide);
    window.set_pointer_transparent(slot.n_pin_btn, mode != SlotMode::EventNarrow);
}

fn clear_wide_slot_leaves(window: &mut Window, slot: &mut RowSlotDom) {
    let empty = SmolStr::new_static("");
    for leaf in [
        slot.s_time_text,
        slot.s_imminent_text,
        slot.s_country_text,
        slot.s_name_text,
        slot.s_cat_text,
        slot.s_actual_text,
        slot.s_surprise_text,
        slot.s_forecast_text,
        slot.s_prev_text,
    ] {
        window.set_text_paint_only(leaf, empty.clone());
    }
    let _ = window.set_visual_style(slot.s_imminent_badge, VisualStyle::default());
    let _ = window.set_visual_style(slot.s_cat_badge, VisualStyle::default());
    let _ = window.set_visual_style(slot.s_pin_icon, VisualStyle::default().with_opacity(0.0));
    let _ = window.set_visual_style(slot.s_rev_dot, VisualStyle::default().with_opacity(0.0));
    for b in slot.s_imp_bars {
        let _ = window.set_visual_style(b, VisualStyle::default().with_opacity(0.0));
    }
    slot.cache.time_text = empty.clone();
    slot.cache.imminent_text = empty.clone();
    slot.cache.country_text = empty.clone();
    slot.cache.name_text = empty.clone();
    slot.cache.cat_text = empty.clone();
    slot.cache.actual_text = empty.clone();
    slot.cache.surprise_text = empty.clone();
    slot.cache.forecast_text = empty.clone();
    slot.cache.previous_text = empty;
    slot.cache.importance = None;
    slot.cache.has_revision = false;
}

fn clear_narrow_slot_leaves(window: &mut Window, slot: &mut RowSlotDom) {
    let empty = SmolStr::new_static("");
    for leaf in [
        slot.n_time_text,
        slot.n_imminent_text,
        slot.n_country_text,
        slot.n_name_text,
        slot.n_actual_text,
        slot.n_forecast_text,
        slot.n_prev_text,
    ] {
        window.set_text_paint_only(leaf, empty.clone());
    }
    let _ = window.set_visual_style(slot.n_imminent_badge, VisualStyle::default());
    let _ = window.set_visual_style(slot.n_pin_icon, VisualStyle::default().with_opacity(0.0));
    slot.cache.time_text = empty.clone();
    slot.cache.imminent_text = empty.clone();
    slot.cache.country_text = empty.clone();
    slot.cache.name_text = empty.clone();
    slot.cache.actual_text = empty.clone();
    slot.cache.forecast_text = empty.clone();
    slot.cache.previous_text = empty;
}

fn sync_wide_slot_cells(
    window: &mut Window,
    theme: &Theme,
    tr: &i18n::translate::Translate,
    slot: &mut RowSlotDom,
    sync: &SlotCellSync<'_>,
) {
    let SlotCellSync {
        ev,
        time_text,
        imminent_text,
        pinned,
        past,
        show_surprise,
        show_cat,
        force,
        layout_force,
    } = *sync;
    let p = theme.palette;

    if force || slot.cache.pinned != pinned {
        slot.cache.pinned = pinned;
        let col = if pinned { p.accent } else { p.text_dim };
        Icon::new(if pinned {
            IconName::StarFill
        } else {
            IconName::Star
        })
        .size(IconSize::Xs.px())
        .color(col)
        .update_node(window, slot.s_pin_icon, col);
        bump_slot_update();
    }

    if force || slot.cache.time_text != *time_text {
        slot.cache.time_text = time_text.clone();
        window.set_text_paint_only(slot.s_time_text, time_text.clone());
        bump_slot_update();
    }

    if force || slot.cache.imminent_text != *imminent_text {
        let was_vis = !slot.cache.imminent_text.is_empty();
        let now_vis = !imminent_text.is_empty();
        slot.cache.imminent_text = imminent_text.clone();
        if force || was_vis != now_vis {
            let _ = window.set_visual_style(
                slot.s_imminent_badge,
                if now_vis {
                    bg_vis(p.warning_soft, theme.radius.base)
                } else {
                    VisualStyle::default()
                },
            );
        }
        window.set_text_paint_only(slot.s_imminent_text, imminent_text.clone());
    }

    let cc_text = match ev.currency_upper.as_deref() {
        Some(cur) if cur != ev.country_upper.as_str() => {
            format_smolstr!("{}·{}", ev.country_upper, cur)
        }
        _ => ev.country_upper.clone(),
    };
    if force || slot.cache.country_text != cc_text {
        slot.cache.country_text = cc_text.clone();
        window.set_text_paint_only(slot.s_country_text, cc_text);
    }

    if force || slot.cache.importance != Some(ev.raw.importance) {
        let filled = match ev.raw.importance {
            CalendarImportance::High => 3,
            CalendarImportance::Medium => 2,
            CalendarImportance::Low => 1,
            CalendarImportance::Unspecified => 0,
        };
        let active_col = match ev.raw.importance {
            CalendarImportance::High => p.danger,
            CalendarImportance::Medium => p.warning,
            CalendarImportance::Low => p.info,
            CalendarImportance::Unspecified => p.text_dim,
        };
        for (i, &b) in slot.s_imp_bars.iter().enumerate() {
            let col = if i < filled {
                active_col
            } else {
                p.text_dim.with_opacity(0.3)
            };
            let _ = window.set_visual_style(b, bg_vis(col, theme.radius.none));
        }
    }

    let title = match &ev.raw.reference {
        Some(r) if !r.trim().is_empty() => format_smolstr!("{} ({})", ev.raw.name, r.trim()),
        _ => ev.raw.name.clone(),
    };
    if force || slot.cache.name_text != title {
        slot.cache.name_text = title.clone();
        window.set_text_paint_only(slot.s_name_text, title);
    }

    if layout_force {
        let _ = window.set_layout_style(
            slot.s_cat_badge,
            if show_cat {
                row_c(0.0)
                    .width(px(68.0))
                    .height(px(16.0))
                    .padding(LogicalEdges::xy(px(4.0), px(0.0)))
                    .justify_center()
                    .flex_shrink(0.0)
            } else {
                ls().display_none()
            },
        );
    }
    let cat_text = if show_cat && ev.raw.category != CalendarCategory::Unspecified {
        localized_category(ev.raw.category, tr)
    } else {
        SmolStr::new_static("")
    };
    if force || slot.cache.cat_text != cat_text {
        let was_vis = !slot.cache.cat_text.is_empty();
        let now_vis = !cat_text.is_empty();
        slot.cache.cat_text = cat_text.clone();
        if force || was_vis != now_vis {
            let _ = window.set_visual_style(
                slot.s_cat_badge,
                if now_vis {
                    bg_vis(p.control, theme.radius.base)
                } else {
                    VisualStyle::default()
                },
            );
        }
        window.set_text_paint_only(slot.s_cat_text, cat_text);
    }

    let act_text = ev
        .raw
        .actual
        .as_ref()
        .map_or_else(|| SmolStr::new_static("--"), |v| v.display.clone());
    if force || slot.cache.actual_text != act_text || slot.cache.beat_outcome != ev.beat_outcome {
        slot.cache.actual_text = act_text.clone();
        window.set_text_paint_only(slot.s_actual_text, act_text);
        let col = outcome_color(ev.beat_outcome, theme, p.text_primary);
        window.set_text_color(slot.s_actual_text, col);
    }

    if layout_force {
        let _ = window.set_layout_style(slot.s_surprise_text, surprise_col_layout(show_surprise));
    }
    let sup_text = ev
        .surprise_display
        .clone()
        .unwrap_or_else(|| SmolStr::new_static("--"));
    if force || slot.cache.surprise_text != sup_text || slot.cache.beat_outcome != ev.beat_outcome {
        slot.cache.surprise_text = sup_text.clone();
        window.set_text_paint_only(slot.s_surprise_text, sup_text);
        let col = outcome_color(ev.beat_outcome, theme, p.text_muted);
        window.set_text_color(slot.s_surprise_text, col);
    }
    slot.cache.beat_outcome = ev.beat_outcome;

    let fc_text = ev
        .raw
        .forecast
        .as_ref()
        .map_or_else(|| SmolStr::new_static("--"), |v| v.display.clone());
    if force || slot.cache.forecast_text != fc_text {
        slot.cache.forecast_text = fc_text.clone();
        window.set_text_paint_only(slot.s_forecast_text, fc_text);
    }

    let prev_text = ev
        .raw
        .previous
        .as_ref()
        .map_or_else(|| SmolStr::new_static("--"), |v| v.display.clone());
    if force || slot.cache.previous_text != prev_text {
        slot.cache.previous_text = prev_text.clone();
        window.set_text_paint_only(slot.s_prev_text, prev_text);
    }

    if force || slot.cache.has_revision != ev.has_revision {
        slot.cache.has_revision = ev.has_revision;
        let _ = window.set_visual_style(
            slot.s_rev_dot,
            bg_vis(p.warning, theme.radius.pill).with_opacity(if ev.has_revision {
                1.0
            } else {
                0.0
            }),
        );
    }

    if force || slot.cache.past != past {
        slot.cache.past = past;
        window.set_text_color(
            slot.s_name_text,
            if past { p.text_muted } else { p.text_primary },
        );
        window.set_text_color(
            slot.s_time_text,
            if past { p.text_dim } else { p.text_secondary },
        );
    }
}

fn sync_narrow_slot_cells(
    window: &mut Window,
    theme: &Theme,
    slot: &mut RowSlotDom,
    sync: &SlotCellSync<'_>,
) {
    let SlotCellSync {
        ev,
        time_text,
        imminent_text,
        pinned,
        past,
        force,
        ..
    } = *sync;
    let p = theme.palette;

    if force || slot.cache.time_text != *time_text {
        slot.cache.time_text = time_text.clone();
        window.set_text_paint_only(slot.n_time_text, time_text.clone());
    }
    if force || slot.cache.imminent_text != *imminent_text {
        let was_vis = !slot.cache.imminent_text.is_empty();
        let now_vis = !imminent_text.is_empty();
        slot.cache.imminent_text = imminent_text.clone();
        if force || was_vis != now_vis {
            let _ = window.set_visual_style(
                slot.n_imminent_badge,
                if now_vis {
                    bg_vis(p.warning_soft, theme.radius.base)
                } else {
                    VisualStyle::default()
                },
            );
        }
        window.set_text_paint_only(slot.n_imminent_text, imminent_text.clone());
    }
    if force || slot.cache.country_text != ev.country_upper {
        slot.cache.country_text = ev.country_upper.clone();
        window.set_text_paint_only(slot.n_country_text, ev.country_upper.clone());
    }
    let title = match &ev.raw.reference {
        Some(r) if !r.trim().is_empty() => format_smolstr!("{} ({})", ev.raw.name, r.trim()),
        _ => ev.raw.name.clone(),
    };
    if force || slot.cache.name_text != title {
        slot.cache.name_text = title.clone();
        window.set_text_paint_only(slot.n_name_text, title);
    }
    if force || slot.cache.pinned != pinned {
        slot.cache.pinned = pinned;
        let col = if pinned { p.accent } else { p.text_dim };
        Icon::new(if pinned {
            IconName::StarFill
        } else {
            IconName::Star
        })
        .size(IconSize::Xs.px())
        .color(col)
        .update_node(window, slot.n_pin_icon, col);
    }

    let act_text = ev.raw.actual.as_ref().map_or_else(
        || SmolStr::new_static("A:--"),
        |v| format_smolstr!("A:{}", v.display),
    );
    if force || slot.cache.actual_text != act_text || slot.cache.beat_outcome != ev.beat_outcome {
        slot.cache.actual_text = act_text.clone();
        window.set_text_paint_only(slot.n_actual_text, act_text);
        let col = outcome_color(ev.beat_outcome, theme, p.text_primary);
        window.set_text_color(slot.n_actual_text, col);
    }
    slot.cache.beat_outcome = ev.beat_outcome;

    let fc_text = ev.raw.forecast.as_ref().map_or_else(
        || SmolStr::new_static("F:--"),
        |v| format_smolstr!("F:{}", v.display),
    );
    if force || slot.cache.forecast_text != fc_text {
        slot.cache.forecast_text = fc_text.clone();
        window.set_text_paint_only(slot.n_forecast_text, fc_text);
    }

    let prev_text = ev.raw.previous.as_ref().map_or_else(
        || SmolStr::new_static("P:--"),
        |v| format_smolstr!("P:{}", v.display),
    );
    if force || slot.cache.previous_text != prev_text {
        slot.cache.previous_text = prev_text.clone();
        window.set_text_paint_only(slot.n_prev_text, prev_text);
    }

    if force || slot.cache.past != past {
        slot.cache.past = past;
        window.set_text_color(
            slot.n_name_text,
            if past { p.text_muted } else { p.text_primary },
        );
        window.set_text_color(
            slot.n_time_text,
            if past { p.text_dim } else { p.text_secondary },
        );
    }
}

fn apply_slot_flash_action(
    window: &mut Window,
    theme: &Theme,
    slot: &mut RowSlotDom,
    action: CalendarSlotFlashAction,
    force_styles: bool,
) {
    let p = theme.palette;
    match action {
        CalendarSlotFlashAction::TriggerFresh {
            outcome,
            peak_opacity,
            duration_s,
        } => {
            if force_styles || slot.last_flash_outcome != Some(outcome) {
                slot.last_flash_outcome = Some(outcome);
                let col = outcome_color(outcome, theme, p.accent);
                let _ = window
                    .set_visual_style(slot.flash_bg, VisualStyle::default().with_background(col));
            }
            window.cancel_node_animations(slot.flash_bg);
            window.animate_scalar(
                Some(slot.flash_bg),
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
            slot.flash_active = true;
        }
        CalendarSlotFlashAction::KeepRunning => {}
        CalendarSlotFlashAction::TransferRemaining {
            outcome,
            from_opacity,
            remaining_s,
        } => {
            if from_opacity > 0.004 && remaining_s > 0.01 {
                if force_styles || slot.last_flash_outcome != Some(outcome) {
                    slot.last_flash_outcome = Some(outcome);
                    let col = outcome_color(outcome, theme, p.accent);
                    let _ = window.set_visual_style(
                        slot.flash_bg,
                        VisualStyle::default().with_background(col),
                    );
                }
                window.cancel_node_animations(slot.flash_bg);
                window.animate_scalar(
                    Some(slot.flash_bg),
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
                slot.flash_active = true;
            } else if slot.flash_active {
                window.cancel_node_animations(slot.flash_bg);
                window.set_motion_scalar(slot.flash_bg, PropertyKind::Opacity, 0.0);
                slot.last_flash_outcome = None;
                let _ = window.set_visual_style(slot.flash_bg, VisualStyle::default());
                slot.flash_active = false;
            }
        }
        CalendarSlotFlashAction::EnsureOff => {
            if slot.flash_active {
                window.cancel_node_animations(slot.flash_bg);
                window.set_motion_scalar(slot.flash_bg, PropertyKind::Opacity, 0.0);
                slot.last_flash_outcome = None;
                let _ = window.set_visual_style(slot.flash_bg, VisualStyle::default());
                slot.flash_active = false;
            }
        }
    }
}

fn header_row_layout(shown: bool) -> LayoutStyle {
    if shown {
        row_c(COL_GAP_PX)
            .width_percent(1.0)
            .height(px(HEADER_HEIGHT_PX))
            .flex_shrink(0.0)
            .padding(LogicalEdges::xy(px(ROW_PAD_X_PX), px(0.0)))
    } else {
        ls().display_none()
    }
}

fn surprise_col_layout(shown: bool) -> LayoutStyle {
    if shown {
        ls().width(px(SURPRISE_COL_W)).flex_shrink(0.0)
    } else {
        ls().display_none()
    }
}

fn header_ts(theme: &Theme, color: Color, align: TextAlign) -> TextStyle {
    single_line_ts(theme, TextRole::Meta, color, align)
}

fn single_line_ts(theme: &Theme, role: TextRole, color: Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(role, color);
    ts.align = align;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

fn format_filter_btn_label(lang: &LanguageState, count: usize) -> SmolStr {
    if count > 0 {
        t!(
            lang.translate(),
            "widget.economic_calendar.filters_count",
            count = count
        )
    } else {
        lang.text("widget.economic_calendar.filters")
    }
}

fn rects_close(a: LogicalRect, b: LogicalRect) -> bool {
    (a.origin.x.value() - b.origin.x.value()).abs() <= 0.1
        && (a.origin.y.value() - b.origin.y.value()).abs() <= 0.1
        && (a.size.width.value() - b.size.width.value()).abs() <= 0.1
        && (a.size.height.value() - b.size.height.value()).abs() <= 0.1
}

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use data_core::time::UnixMillis;
use i18n::{locale::Locale, t};
use kytrix_model::domains::{CalendarCategory, CalendarDate, CalendarImportance};
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    animation::PropertyKind,
    app::{LocalLayer, Window},
    color::Color,
    context::UiContext,
    controls::{
        button::{Button, ButtonHandle, ButtonStyle, ButtonTintColors, ButtonTone},
        forms::{FormField, SettingRow},
        icon::{Icon, IconName},
        input::{SearchInput, SearchInputHandle, TextInput},
        list_item::{ListItem, ListItemHandle},
        menu::{ContextMenu, MenuEntry, MenuHandle, MenuItem},
        overlay::{HoverCard, PersistentHoverCardHandle, Popover, PopoverHandle},
        pane::{PaneFooter, PaneToolbar},
        row_flash::{RowFlashHandle, RowFlashSpec},
        scroll_area::ScrollbarMetrics,
        select::{
            MultiCombobox, MultiComboboxHandle, MultiSelect, MultiSelectHandle, Select,
            SelectHandle, SelectOption,
        },
        surface::Separator,
        text::{RetainedText, RetainedTextHandle, RetainedTextMode},
        toggle::{Switch, SwitchHandle},
        virtual_list::{
            HoverOverlay, RowBindMeta, RowClickKind, RowExtent, RowSlot, RowSlotHost,
            StackDirection, StickyGroupSpan, VirtualList, VirtualListConfig, VirtualListHandle,
        },
    },
    event::{KeyCode, PointerButton},
    interaction::{EventPhase, PopupAlign, PopupId, PopupSide, Propagation, RoutedEvent},
    math::{LogicalEdges, LogicalPoint, LogicalPx, LogicalRect, clamp_f32, px},
    runtime::types::Dispatcher,
    style::{Cursor, LayoutStyle, NodeStateStyle, StateStyleTarget, VisualStyle},
    text::shaper::{TextAlign, TextOverflow, TextStyle, TextWrap},
    theme::{ControlSize, IconSize, TextRole, Theme, blend_over},
    tree::{FocusPolicy, NodeId},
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
        BeatOutcome, CalendarEngine, DayHeaderMeta, DisplayRow, IndexedEvent, NextUpKind,
        NextUpMatch, RowHeights,
    },
    flash::CalendarFlashTracker,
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
    ScrollBy(f32),
    ScrollToY(f32),
    HoverMove(LogicalPoint),
    HoverLeave,
    ClickRow(usize),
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

const LIST_OVERSCAN_ROWS: usize = 2;
const KEY_TAG_RESERVE: u64 = 0;
const KEY_TAG_DAY_HEADER: u64 = 1 << 62;
const KEY_TAG_NOW_DIVIDER: u64 = 2 << 62;
const KEY_TAG_EVENT: u64 = 3 << 62;
const KEY_TAG_SHIFT: u32 = 62;
const KEY_PAYLOAD_MASK: u64 = (1u64 << 62) - 1;

fn key_for_reserve(i: usize) -> u64 {
    KEY_TAG_RESERVE | ((i as u64) & KEY_PAYLOAD_MASK)
}

fn key_for_day_header(date: CalendarDate) -> u64 {
    KEY_TAG_DAY_HEADER
        | (((date.year as u16) as u64) << 16)
        | ((date.month as u64) << 8)
        | (date.day as u64)
}

const fn key_for_now_divider() -> u64 {
    KEY_TAG_NOW_DIVIDER
}

const fn key_for_event_hash(hash: u64) -> u64 {
    KEY_TAG_EVENT | (hash & KEY_PAYLOAD_MASK)
}

const fn is_event_key(key: u64) -> bool {
    (key >> KEY_TAG_SHIFT) == 3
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

enum CalRowItem<'a> {
    Reserve,
    DayHeader { date: CalendarDate, count: u32 },
    NowDivider,
    Event(&'a IndexedEvent),
}

struct CalBindCtx<'a> {
    lang: &'a LanguageState,
    tr: &'a i18n::translate::Translate,
    engine: &'a CalendarEngine,
    config: &'a EconomicCalendarConfig,
    flash: &'a CalendarFlashTracker,
    actions: &'a Rc<RefCell<Vec<ViewAction>>>,
    selected_event_id: Option<&'a str>,
    today: CalendarDate,
    now_i64: i64,
    now_s: f64,
    reduce_motion: bool,
    list_tier: ListWidthTier,
    has_pins: bool,
    use_pin_cache: bool,
    force_styles: bool,
}

struct CalRowSlot {
    root: NodeId,
    flash: RowFlashHandle,
    flash_seq: u64,
    flash_event_id: Option<SmolStr>,
    flash_outcome: Option<BeatOutcome>,
    pin_sink: Rc<RefCell<Option<Rc<RefCell<Vec<ViewAction>>>>>>,
    bound_event_id: Rc<RefCell<Option<SmolStr>>>,
    imp_edge: NodeId,
    day_box: NodeId,
    day_text: RetainedTextHandle,
    now_pill: NodeId,
    now_text: RetainedTextHandle,
    now_line: NodeId,
    s_pin_btn: ButtonHandle,
    s_time_text: RetainedTextHandle,
    s_imminent_badge: NodeId,
    s_imminent_text: RetainedTextHandle,
    s_country_text: RetainedTextHandle,
    s_imp_bars: [NodeId; 3],
    s_name_text: RetainedTextHandle,
    s_cat_badge: NodeId,
    s_cat_text: RetainedTextHandle,
    s_actual_text: RetainedTextHandle,
    s_surprise_text: RetainedTextHandle,
    s_forecast_text: RetainedTextHandle,
    s_prev_box: NodeId,
    s_rev_dot: NodeId,
    s_prev_text: RetainedTextHandle,
    n_time_text: RetainedTextHandle,
    n_imminent_badge: NodeId,
    n_imminent_text: RetainedTextHandle,
    n_country_text: RetainedTextHandle,
    n_name_text: RetainedTextHandle,
    n_pin_btn: ButtonHandle,
    n_actual_text: RetainedTextHandle,
    n_forecast_text: RetainedTextHandle,
    n_prev_text: RetainedTextHandle,
    cache: SlotVisualCache,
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

            let secs = event.raw.seconds_of_day.map(|s| s.as_u32());
            let local_str = format_local_datetime(event.raw.date, secs, zone, tr);
            let utc_str = format_utc_datetime(event.raw.date, secs, tr);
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
                .actual()
                .map_or_else(|| SmolStr::new_static("--"), |v| v.display.clone());
            let fc = event
                .raw
                .forecast()
                .map_or_else(|| SmolStr::new_static("--"), |v| v.display.clone());
            let prev = event
                .raw
                .previous()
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

            let rev_vis = event.raw.revised_previous().is_some();
            if let Some(initial) = event.raw.revised_previous() {
                let rev_txt = match event.raw.previous() {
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
    next_up_item: ListItemHandle,
    next_up_divider: NodeId,
    next_up_prefix: RetainedTextHandle,
    next_up_name: RetainedTextHandle,
    next_up_countdown: RetainedTextHandle,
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
    list: VirtualListHandle<u64, CalRowSlot>,
    sticky_bottom_px: Rc<Cell<f32>>,
    jump_pill_wrap: NodeId,
    jump_pill_btn: NodeId,
    jump_pill_icon: NodeId,
    jump_pill_label: NodeId,
    jump_pill_now_above: bool,
    empty_notice_wrap: NodeId,
    empty_notice_text: NodeId,
    dock_divider: NodeId,
    dock_inspector_col: NodeId,
    dock_inspector: InspectorBodyDom,
    footer_left_text: NodeId,
    footer_right_text: NodeId,
    footer_back_btn: ButtonHandle,
    keys_scratch: Vec<u64>,
    sticky_groups_scratch: Vec<StickyGroupSpan>,
    cached_day_headers: Vec<DayHeaderMeta>,
    cached_sticky_sig: Option<(CalendarDate, Locale)>,
    cached_list_sig: Option<(u64, CalendarDate, Locale)>,
    reserve_keys_scratch: Vec<u64>,
    reserve_heights_scratch: Vec<f32>,
    row_hover: RowHoverCardDom,
    active_popup: Option<ActivePopupDom>,
    actions: Rc<RefCell<Vec<ViewAction>>>,
    inspector_actions: Rc<RefCell<Vec<InspectorAction>>>,
    toolbar_tier: ToolbarLayoutTier,
    list_tier: ListWidthTier,
    docked_open: bool,
    last_dock_w: f32,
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
        let target_ref = Rc::clone(&next_up_target_id);
        let q_next_up = Rc::clone(&actions);
        let (next_up_item, (next_up_prefix, next_up_countdown, next_up_name)) =
            ListItem::new(lang.text("widget.economic_calendar.next_up_major"))
                .height(px(NEXT_UP_HEIGHT_PX))
                .padding(LogicalEdges::xy(sp.sm, px(0.0)))
                .gap(sp.sm)
                .a11y_role(accesskit::Role::Button)
                .mount_custom_with(
                    ui,
                    body_root,
                    |c, strip| {
                        let prefix = RetainedText::new(
                            RetainedTextMode::IntrinsicTabularSans,
                            TextRole::CompactLabel,
                            p.text_secondary,
                        )
                        .align(TextAlign::Start)
                        .wrap(TextWrap::NoWrap)
                        .overflow(TextOverflow::Ellipsis)
                        .max_lines(Some(1))
                        .pointer_transparent(true)
                        .layout(ls().flex_shrink(0.0))
                        .mount(c, strip, "");
                        let countdown = RetainedText::new(
                            RetainedTextMode::IntrinsicMono,
                            TextRole::NumericCompact,
                            p.accent,
                        )
                        .align(TextAlign::Start)
                        .wrap(TextWrap::NoWrap)
                        .overflow(TextOverflow::Ellipsis)
                        .max_lines(Some(1))
                        .tabular(true)
                        .pointer_transparent(true)
                        .layout(ls().flex_shrink(0.0))
                        .mount(c, strip, "");
                        let name = RetainedText::new(
                            RetainedTextMode::FixedBox,
                            TextRole::CompactLabel,
                            p.text_primary,
                        )
                        .align(TextAlign::Start)
                        .wrap(TextWrap::NoWrap)
                        .overflow(TextOverflow::Ellipsis)
                        .max_lines(Some(1))
                        .pointer_transparent(true)
                        .layout(ls().flex_grow(1.0).flex_shrink(1.0).min_width(px(0.0)))
                        .mount(c, strip, "");
                        (prefix, countdown, name)
                    },
                    move || {
                        if let Some(eid) = target_ref.borrow().clone() {
                            q_next_up.borrow_mut().push(ViewAction::JumpToNextUp(eid));
                        }
                    },
                );
        let _ = ui
            .window
            .set_layout_style(next_up_item.root(), ls().display_none());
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
        ui.set_focusable(list_stage, FocusPolicy::TabStop);

        let sticky_bottom_px = Rc::new(Cell::new(0.0f32));
        let q_scroll_to = Rc::clone(&actions);
        let q_click_row = Rc::clone(&actions);
        let q_ctx_menu = Rc::clone(&actions);
        let list = VirtualList::<u64, CalRowSlot>::mount(
            ui,
            list_stage,
            VirtualListConfig::<u64>::new(lang.text("widget.names.economic_calendar"))
                .direction(StackDirection::TopDown)
                .extent(RowExtent::Variable)
                .overscan(LIST_OVERSCAN_ROWS)
                .hover_overlay(HoverOverlay::None)
                .sticky_header_height(STICKY_HEADER_HEIGHT_PX)
                .on_scroll(move |next_y| {
                    q_scroll_to.borrow_mut().push(ViewAction::ScrollToY(next_y));
                })
                .on_click(move |key, row_idx, kind| {
                    if is_event_key(*key)
                        && matches!(kind, RowClickKind::Primary | RowClickKind::DoubleClick)
                    {
                        q_click_row.borrow_mut().push(ViewAction::ClickRow(row_idx));
                    }
                })
                .on_context_menu(move |key, _row_idx, pos| {
                    if is_event_key(*key) {
                        q_ctx_menu
                            .borrow_mut()
                            .push(ViewAction::OpenRowContextMenu(pos));
                    }
                }),
        );
        ui.set_focusable(list.root(), FocusPolicy::None);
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
        let jump_lbl_str = lang.text("widget.economic_calendar.jump_to_now");
        let q_jump = Rc::clone(&actions);
        let (jump_pill_handle, (jump_pill_icon, jump_pill_label)) =
            Button::new(jump_lbl_str.clone())
                .style(ButtonStyle::TintOnly)
                .height_px(22.0)
                .padding_x_px(8.0)
                .mount_custom_with(
                    ui,
                    jump_pill_wrap,
                    |c, slot| {
                        let icon = Icon::new(IconName::ArrowLineUp)
                            .size(px(11.0))
                            .color(p.accent)
                            .mount(c, slot.root());
                        c.window.set_pointer_transparent(icon, true);
                        let label = c.mount_text_styled(
                            slot.root(),
                            jump_lbl_str,
                            single_line_ts(
                                &c.theme,
                                TextRole::Meta,
                                p.text_primary,
                                TextAlign::Center,
                            ),
                            ls().flex_shrink(0.0),
                        );
                        c.window.set_pointer_transparent(label, true);
                        (icon, label)
                    },
                    move |_| {
                        q_jump.borrow_mut().push(ViewAction::JumpToNow);
                    },
                );
        let jump_pill_btn = jump_pill_handle.root();
        let _ = ui
            .window
            .set_visual_style(jump_pill_btn, VisualStyle::default().with_opacity(0.0));
        ui.window.set_pointer_transparent(jump_pill_btn, true);
        ui.set_focusable(jump_pill_btn, FocusPolicy::None);
        let q_jump_hover = Rc::clone(&actions);
        ui.window
            .on_event(jump_pill_btn, EventPhase::Target, move |ev, _| {
                match ev.event {
                    RoutedEvent::PointerMove { .. } | RoutedEvent::PointerEnter { .. } => {
                        q_jump_hover.borrow_mut().push(ViewAction::HoverLeave);
                        Propagation::Stop
                    }
                    RoutedEvent::Scroll {
                        delta_y, modifiers, ..
                    } if !modifiers.contains(ui::event::Modifiers::SHIFT) => {
                        q_jump_hover
                            .borrow_mut()
                            .push(ViewAction::ScrollBy(delta_y));
                        Propagation::Stop
                    }
                    _ => Propagation::Continue,
                }
            });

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
        ui.set_local_layer(empty_notice_wrap, LocalLayer::Overlay);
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

        let sb_cap = Rc::clone(&sticky_bottom_px);
        let q_cap_leave = Rc::clone(&actions);
        ui.window
            .on_event(list_stage, EventPhase::Capture, move |ev, _| {
                let pos = match ev.event {
                    RoutedEvent::PointerMove { position, .. }
                    | RoutedEvent::PointerDown { position, .. }
                    | RoutedEvent::Click { position, .. } => Some(position),
                    _ => None,
                };
                if let Some(position) = pos {
                    let local_x = position.x.0 - ev.current_rect.origin.x.0;
                    let local_y = position.y.0 - ev.current_rect.origin.y.0;
                    let in_scrollbar =
                        local_x >= ev.current_rect.size.width.0 - ScrollbarMetrics::HOVER_ZONE_PX;
                    if !in_scrollbar && local_y >= 0.0 && local_y < sb_cap.get() {
                        return match ev.event {
                            RoutedEvent::PointerMove { .. } => {
                                q_cap_leave.borrow_mut().push(ViewAction::HoverLeave);
                                Propagation::Stop
                            }
                            RoutedEvent::Click { .. }
                            | RoutedEvent::PointerDown {
                                button: PointerButton::Primary | PointerButton::Secondary,
                                ..
                            } => Propagation::Stop,
                            _ => Propagation::Continue,
                        };
                    }
                }
                Propagation::Continue
            });

        for phase in [EventPhase::Target, EventPhase::Bubble] {
            let q_move = Rc::clone(&actions);
            let q_leave = Rc::clone(&actions);
            ui.window
                .on_event(list_stage, phase, move |ev, _| match ev.event {
                    RoutedEvent::PointerMove { position, .. } => {
                        q_move.borrow_mut().push(ViewAction::HoverMove(position));
                        Propagation::Continue
                    }
                    RoutedEvent::PointerLeave => {
                        q_leave.borrow_mut().push(ViewAction::HoverLeave);
                        Propagation::Continue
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
            next_up_item,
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
            list,
            sticky_bottom_px,
            jump_pill_wrap,
            jump_pill_btn,
            jump_pill_icon,
            jump_pill_label,
            jump_pill_now_above: true,
            empty_notice_wrap,
            empty_notice_text,
            dock_divider,
            dock_inspector_col,
            dock_inspector,
            footer_left_text,
            footer_right_text,
            footer_back_btn,
            keys_scratch: Vec::with_capacity(64),
            sticky_groups_scratch: Vec::with_capacity(16),
            cached_day_headers: Vec::with_capacity(16),
            cached_sticky_sig: None,
            cached_list_sig: None,
            reserve_keys_scratch: Vec::new(),
            reserve_heights_scratch: Vec::new(),
            row_hover,
            active_popup: None,
            actions,
            inspector_actions,
            toolbar_tier,
            list_tier,
            docked_open: false,
            last_dock_w: 0.0,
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
        self.next_up_item.root()
    }

    pub const fn next_up_divider_node(&self) -> NodeId {
        self.next_up_divider
    }

    pub const fn next_up_child_nodes(&self) -> (NodeId, NodeId, NodeId) {
        (
            self.next_up_prefix.node(),
            self.next_up_countdown.node(),
            self.next_up_name.node(),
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

    pub fn is_scrollbar_visible(&self) -> bool {
        self.list.is_scrollbar_visible()
    }

    pub fn sticky_header_nodes(&self, window: &Window) -> Option<(NodeId, NodeId)> {
        let host = self.list.sticky_header_node();
        if host == self.list.root() {
            return None;
        }
        let label = *window.children(host).first()?;
        Some((host, label))
    }

    pub fn list_motion_offset_y(&self, _window: &Window) -> f32 {
        0.0
    }

    pub fn list_scroll_y(&self) -> f32 {
        self.list.scroll_y()
    }

    pub fn max_scroll_y(&self, engine: &CalendarEngine, vp_h: f32) -> f32 {
        if self.list.row_count() == engine.rows.len() && self.list.row_count() > 0 {
            self.list.max_scroll()
        } else {
            (engine.total_height - vp_h).max(0.0)
        }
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
        self.list.visible_range().len()
    }

    pub fn allocated_slot_count(&self) -> usize {
        self.list.stats().slot_mounts as usize
    }

    pub fn row_slot_root(&self, vis_idx: usize) -> Option<NodeId> {
        self.list.row_node_for_visible(vis_idx)
    }

    pub fn row_slot_flash_node(&self, vis_idx: usize) -> Option<NodeId> {
        self.list.slot_for_visible(vis_idx).map(|s| s.flash.node())
    }

    pub fn row_slot_pin_btn(&self, vis_idx: usize) -> Option<NodeId> {
        self.list.slot_for_visible(vis_idx).map(|s| {
            if self.list_tier == ListWidthTier::Narrow {
                s.n_pin_btn.root()
            } else {
                s.s_pin_btn.root()
            }
        })
    }

    pub fn row_slot_wide_cells(&self, vis_idx: usize) -> Option<(NodeId, NodeId, NodeId, NodeId)> {
        self.list.slot_for_visible(vis_idx).map(|s| {
            (
                s.s_actual_text.node(),
                s.s_surprise_text.node(),
                s.s_forecast_text.node(),
                s.s_prev_box,
            )
        })
    }

    pub fn row_slot_narrow_nodes(
        &self,
        vis_idx: usize,
    ) -> Option<(NodeId, NodeId, NodeId, NodeId)> {
        self.list.slot_for_visible(vis_idx).map(|s| {
            (
                s.n_name_text.node(),
                s.n_actual_text.node(),
                s.n_forecast_text.node(),
                s.n_prev_text.node(),
            )
        })
    }

    pub fn row_slot_event_id(&self, vis_idx: usize) -> Option<&str> {
        self.list
            .slot_for_visible(vis_idx)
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
                let _ = window.set_layout_style(self.next_up_item.root(), ls().display_none());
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
                self.next_up_item.root(),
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
            self.next_up_prefix.set_text(window, prefix.as_str());
            window.set_a11y_label(self.next_up_item.root(), prefix);
        }

        if name_str != self.last_next_up_name {
            self.last_next_up_name = name_str.clone();
            self.next_up_name.set_text(window, name_str.as_str());
        }
        if cd_str != self.last_next_up_cd {
            self.last_next_up_cd = cd_str.clone();
            self.next_up_countdown.set_text(window, cd_str.as_str());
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
        let (_vp_w, vp_h, _list_rect) = self.measure_list_viewport(ui.window);
        let today = local_today(now_ms, zone);
        let now_i64 = now_ms.as_i64();
        let now_s = ui.window.clock_s();
        let reduce_motion = theme.config.reduce_motion || ui.window.reduce_motion();
        if reduce_motion && !flash.is_empty() {
            flash.clear();
        }

        if engine.rows.is_empty() {
            self.keys_scratch.clear();
            self.sticky_groups_scratch.clear();
            self.cached_day_headers.clear();
            self.cached_sticky_sig = None;
            self.cached_list_sig = None;
            self.sticky_bottom_px.set(0.0);
            self.list.clear_content(ui.window);
        } else {
            let list_sig = (engine.view_rebuild_count(), today, lang.current());
            if self.cached_list_sig != Some(list_sig)
                || self.keys_scratch.len() != engine.rows.len()
            {
                self.cached_list_sig = Some(list_sig);
                self.keys_scratch.clear();
                self.keys_scratch.reserve(engine.rows.len());
                let ds = engine.active_dataset();
                for (row_idx, row_kind) in engine.rows.iter().enumerate() {
                    let key = match *row_kind {
                        DisplayRow::DayHeader { date, .. } => key_for_day_header(date),
                        DisplayRow::NowDivider { .. } => key_for_now_divider(),
                        DisplayRow::Event(ev_idx) => ds
                            .and_then(|d| d.event_id_hashes.get(ev_idx))
                            .copied()
                            .map_or_else(|| key_for_reserve(row_idx), key_for_event_hash),
                    };
                    self.keys_scratch.push(key);
                }
                let sticky_sig = (today, lang.current());
                if self.cached_sticky_sig != Some(sticky_sig)
                    || self.cached_day_headers != engine.day_headers
                {
                    self.cached_sticky_sig = Some(sticky_sig);
                    self.cached_day_headers.clear();
                    self.cached_day_headers
                        .extend_from_slice(&engine.day_headers);
                    self.sticky_groups_scratch.clear();
                    self.sticky_groups_scratch.reserve(engine.day_headers.len());
                    for dh in &engine.day_headers {
                        self.sticky_groups_scratch.push(StickyGroupSpan {
                            start_row: dh.row_index,
                            label: format_day_header(dh.date, today, dh.count, tr),
                        });
                    }
                }
            }

            let prev_mounts = self.list.stats().slot_mounts;
            let has_pins = !config.pinned_series.is_empty() || !config.pinned_events.is_empty();
            let use_pin_cache = has_pins && engine.pin_index_matches(config);

            let min_eff_h = 28.0;
            let needed_steady = if vp_h.is_finite() && vp_h > 1.0 {
                ((vp_h / min_eff_h).ceil() as usize + 2 + LIST_OVERSCAN_ROWS * 2)
                    .min(engine.rows.len())
            } else {
                0
            };
            if prev_mounts == 0
                && needed_steady > 0
                && vp_h.is_finite()
                && vp_h >= (needed_steady as f32).max(8.0)
            {
                self.reserve_keys_scratch.clear();
                self.reserve_heights_scratch.clear();
                self.reserve_keys_scratch
                    .extend((0..needed_steady).map(key_for_reserve));
                self.reserve_heights_scratch.resize(needed_steady, 1.0);
                let mut pre_ctx = CalBindCtx {
                    lang,
                    tr,
                    engine,
                    config,
                    flash,
                    actions: &self.actions,
                    selected_event_id,
                    today,
                    now_i64,
                    now_s,
                    reduce_motion,
                    list_tier: self.list_tier,
                    has_pins,
                    use_pin_cache,
                    force_styles: false,
                };
                self.list.sync_variable(
                    ui,
                    &self.reserve_keys_scratch,
                    &self.reserve_heights_scratch,
                    &[],
                    |_| CalRowItem::Reserve,
                    &mut pre_ctx,
                );
            }

            if (self.list.scroll_y() - scroll_y).abs() > 0.01
                && scroll_y <= self.list.max_scroll() + 0.01
            {
                self.list.set_scroll_y(ui.window, scroll_y);
            }

            let mut bind_ctx = CalBindCtx {
                lang,
                tr,
                engine,
                config,
                flash,
                actions: &self.actions,
                selected_event_id,
                today,
                now_i64,
                now_s,
                reduce_motion,
                list_tier: self.list_tier,
                has_pins,
                use_pin_cache,
                force_styles,
            };
            let ds = engine.active_dataset();
            self.list.sync_variable(
                ui,
                &self.keys_scratch,
                &engine.row_heights,
                &self.sticky_groups_scratch,
                |row_idx| match engine.rows[row_idx] {
                    DisplayRow::DayHeader { date, count } => CalRowItem::DayHeader { date, count },
                    DisplayRow::NowDivider { .. } => CalRowItem::NowDivider,
                    DisplayRow::Event(ev_idx) => ds
                        .and_then(|d| d.events.get(ev_idx))
                        .map_or(CalRowItem::Reserve, CalRowItem::Event),
                },
                &mut bind_ctx,
            );

            let clamped_target = clamp_f32(scroll_y, 0.0, self.list.max_scroll());
            if (self.list.scroll_y() - clamped_target).abs() > 0.05 {
                self.list.set_scroll_y(ui.window, clamped_target);
                let _ = self.list.sync_scroll(
                    ui,
                    &self.sticky_groups_scratch,
                    |row_idx| match engine.rows[row_idx] {
                        DisplayRow::DayHeader { date, count } => {
                            CalRowItem::DayHeader { date, count }
                        }
                        DisplayRow::NowDivider { .. } => CalRowItem::NowDivider,
                        DisplayRow::Event(ev_idx) => ds
                            .and_then(|d| d.events.get(ev_idx))
                            .map_or(CalRowItem::Reserve, CalRowItem::Event),
                    },
                    &mut bind_ctx,
                );
            }

            if self.list.stats().slot_mounts > prev_mounts {
                bump_slot_pool_rebuild();
            }

            let sticky = engine.sticky_day_header_at(self.list.scroll_y());
            let sticky_bottom = sticky.map_or(0.0, |s| {
                (STICKY_HEADER_HEIGHT_PX + s.push_up_offset_y).max(0.0)
            });
            self.sticky_bottom_px.set(sticky_bottom);
            flash.prune(now_s);
        }

        let was_jump_vis = self.jump_pill_visible;
        if show_jump_now != was_jump_vis {
            self.jump_pill_visible = show_jump_now;
            let _ = ui.window.set_visual_style(
                self.jump_pill_btn,
                if show_jump_now {
                    VisualStyle::default()
                        .with_background(blend_over(p.glass_floating, p.window_backdrop))
                        .with_radius(theme.radius.base)
                        .with_shadow(p.shadow_floating)
                } else {
                    VisualStyle::default().with_opacity(0.0)
                },
            );
            ui.window
                .set_pointer_transparent(self.jump_pill_btn, !show_jump_now);
            ui.window.set_focus_policy(
                self.jump_pill_btn,
                if show_jump_now {
                    FocusPolicy::TabStop
                } else {
                    FocusPolicy::None
                },
            );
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
    }

    pub fn rebind_visible_list(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        engine: &CalendarEngine,
        config: &EconomicCalendarConfig,
        flash: &mut CalendarFlashTracker,
        selected_event_id: Option<&str>,
        zone: UtcOffset,
        now_ms: UnixMillis,
    ) {
        if engine.rows.is_empty() {
            return;
        }
        let theme = ui.theme.clone();
        let tr = lang.translate();
        let today = local_today(now_ms, zone);
        let now_i64 = now_ms.as_i64();
        let now_s = ui.window.clock_s();
        let reduce_motion = theme.config.reduce_motion || ui.window.reduce_motion();
        if reduce_motion && !flash.is_empty() {
            flash.clear();
        }
        let has_pins = !config.pinned_series.is_empty() || !config.pinned_events.is_empty();
        let use_pin_cache = has_pins && engine.pin_index_matches(config);
        let mut bind_ctx = CalBindCtx {
            lang,
            tr,
            engine,
            config,
            flash,
            actions: &self.actions,
            selected_event_id,
            today,
            now_i64,
            now_s,
            reduce_motion,
            list_tier: self.list_tier,
            has_pins,
            use_pin_cache,
            force_styles: false,
        };
        let ds = engine.active_dataset();
        self.list.rebind_visible(
            ui,
            |row_idx| match engine.rows[row_idx] {
                DisplayRow::DayHeader { date, count } => CalRowItem::DayHeader { date, count },
                DisplayRow::NowDivider { .. } => CalRowItem::NowDivider,
                DisplayRow::Event(ev_idx) => ds
                    .and_then(|d| d.events.get(ev_idx))
                    .map_or(CalRowItem::Reserve, CalRowItem::Event),
            },
            &mut bind_ctx,
        );
        flash.prune(now_s);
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

        let vis_range = self.list.visible_range();
        for row_idx in vis_range {
            let Some(&key) = self.keys_scratch.get(row_idx) else {
                continue;
            };
            if !is_event_key(key) {
                continue;
            }
            let Some(slot) = self.list.slot_for_key_mut(&key) else {
                continue;
            };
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
                    slot.n_imminent_text
                        .set_text(window, next_imminent.as_str());
                } else {
                    if was_vis != now_vis {
                        let _ = window.set_visual_style(slot.s_imminent_badge, vis);
                    }
                    slot.s_imminent_text
                        .set_text(window, next_imminent.as_str());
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
                    slot.n_name_text.set_color(window, title_col);
                    slot.n_time_text.set_color(window, time_col);
                } else {
                    slot.s_name_text.set_color(window, title_col);
                    slot.s_time_text.set_color(window, time_col);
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
            let vis_len = self.list.visible_range().len();
            for vi in 0..vis_len {
                let Some(slot) = self.list.slot_for_visible(vi) else {
                    continue;
                };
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
        let sb = self.sticky_bottom_px.get();
        if sb > 0.0 && local_y < sb {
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

        self.list.sync_theme(ctx.window, &theme);
        self.cached_list_sig = None;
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
        self.next_up_item.sync_theme(ctx.window, &theme);
        self.next_up_prefix
            .sync_theme(ctx.window, &theme, p.text_secondary);
        self.next_up_name
            .sync_theme(ctx.window, &theme, p.text_primary);
        self.next_up_countdown
            .sync_theme(ctx.window, &theme, p.accent);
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
        ctx.window.set_a11y_label(self.list.root(), widget_name);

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
                    .with_background(blend_over(p.glass_floating, p.window_backdrop))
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
    }

    pub fn unmount(&mut self, window: &mut Window) {
        self.close_popup_immediately(window);
        self.row_hover.unmount(window);
        self.dock_inspector.unmount(window);
        self.list.clear_content(window);
    }
}

fn pin_tint_colors(theme: &Theme, pinned: bool) -> ButtonTintColors {
    let p = theme.palette;
    if pinned {
        ButtonTintColors::accent(theme)
    } else {
        ButtonTintColors {
            rest: p.text_dim,
            hover: p.text_primary,
            pressed: p.text_primary.with_opacity(0.72),
        }
    }
}

impl RowSlot for CalRowSlot {
    type Item<'a> = CalRowItem<'a>;
    type Context<'a> = CalBindCtx<'a>;

    fn mount_slot(ctx: &mut UiContext<'_>, host: RowSlotHost) -> Self {
        let theme = ctx.theme.clone();
        let p = theme.palette;
        let root = host.row_node;
        ctx.set_cursor(root, Cursor::Pointer);

        let flash = RowFlashHandle::mount_overlay(ctx, host.backdrop_slot.flash_host, p.accent);
        let pin_sink: Rc<RefCell<Option<Rc<RefCell<Vec<ViewAction>>>>>> =
            Rc::new(RefCell::new(None));
        let bound_event_id: Rc<RefCell<Option<SmolStr>>> = Rc::new(RefCell::new(None));

        let imp_edge = ctx.mount_box(
            root,
            ls().absolute()
                .inset_xy(px(0.0), px(2.0))
                .width(px(2.0))
                .height_percent(0.85),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(imp_edge, true);

        let day_box = ctx.mount_box(
            root,
            row_c(0.0)
                .absolute()
                .inset_all(px(0.0))
                .padding(LogicalEdges::xy(px(ROW_PAD_X_PX), px(0.0))),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(day_box, true);
        let day_text = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::CompactLabel,
            p.text_primary,
        )
        .align(TextAlign::Start)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Ellipsis)
        .max_lines(Some(1))
        .pointer_transparent(true)
        .layout(ls().width_percent(1.0).min_width(px(0.0)))
        .mount(ctx, day_box, "");

        let now_box = mount_box_plain(
            ctx,
            root,
            row_c(6.0)
                .absolute()
                .inset_all(px(0.0))
                .padding(LogicalEdges::xy(px(ROW_PAD_X_PX), px(0.0))),
        );
        ctx.window.set_pointer_transparent(now_box, true);
        let now_pill = ctx.mount_box(
            now_box,
            row_c(0.0)
                .height(px(18.0))
                .padding(LogicalEdges::xy(px(6.0), px(0.0)))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(now_pill, true);
        let now_text = RetainedText::new(
            RetainedTextMode::IntrinsicTabularSans,
            TextRole::CompactLabel,
            p.accent,
        )
        .align(TextAlign::Center)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Ellipsis)
        .max_lines(Some(1))
        .pointer_transparent(true)
        .layout(ls().min_width(px(34.0)))
        .mount(ctx, now_pill, "");
        let now_line = ctx.mount_box(
            now_box,
            ls().flex_grow(1.0).height(px(1.0)),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(now_line, true);

        let single_box = mount_box_plain(
            ctx,
            root,
            row_c(COL_GAP_PX)
                .absolute()
                .inset_all(px(0.0))
                .padding(LogicalEdges::xy(px(ROW_PAD_X_PX), px(0.0))),
        );
        ctx.window.set_pointer_transparent(single_box, true);

        let s_sink = Rc::clone(&pin_sink);
        let s_eid = Rc::clone(&bound_event_id);
        let s_pin_btn = Button::icon(IconName::Star, "Pin")
            .style(ButtonStyle::TintOnly)
            .size(ControlSize::Xs)
            .icon_size(IconSize::Xs.px())
            .tint_colors(pin_tint_colors(&theme, false))
            .width_px(PIN_COL_W)
            .height_px(22.0)
            .mount_with(ctx, single_box, move || {
                if let (Some(sink), Some(eid)) = (s_sink.borrow().as_ref(), s_eid.borrow().clone())
                {
                    sink.borrow_mut().push(ViewAction::ContextPin(eid));
                }
            });
        ctx.window
            .set_focus_policy(s_pin_btn.root(), FocusPolicy::None);
        ctx.window.set_pointer_transparent(s_pin_btn.root(), true);
        let _ = ctx
            .window
            .set_node_opacity_paint_only(s_pin_btn.root(), 0.0);

        let s_time_box = mount_box_plain(
            ctx,
            single_box,
            row_c(3.0).width(px(TIME_COL_W)).flex_shrink(0.0),
        );
        ctx.window.set_pointer_transparent(s_time_box, true);
        let s_time_text = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            p.text_secondary,
        )
        .align(TextAlign::Start)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Ellipsis)
        .max_lines(Some(1))
        .pointer_transparent(true)
        .layout(ls().width(px(40.0)).flex_shrink(0.0))
        .mount(ctx, s_time_box, "");
        let s_imminent_badge = mount_box_plain(
            ctx,
            s_time_box,
            row_c(0.0)
                .width(px(32.0))
                .height(px(16.0))
                .justify_center()
                .flex_shrink(0.0),
        );
        ctx.window.set_pointer_transparent(s_imminent_badge, true);
        let s_imminent_text = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            p.warning,
        )
        .align(TextAlign::Center)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Ellipsis)
        .max_lines(Some(1))
        .pointer_transparent(true)
        .layout(ls().width_percent(1.0))
        .mount(ctx, s_imminent_badge, "");

        let s_country_text = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::CompactLabel,
            p.text_secondary,
        )
        .align(TextAlign::Start)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Ellipsis)
        .max_lines(Some(1))
        .pointer_transparent(true)
        .layout(ls().width(px(COUNTRY_COL_W)).flex_shrink(0.0))
        .mount(ctx, single_box, "");

        let s_imp_wrap = mount_box_plain(
            ctx,
            single_box,
            row_c(2.0)
                .width(px(IMP_COL_W))
                .justify_center()
                .flex_shrink(0.0),
        );
        ctx.window.set_pointer_transparent(s_imp_wrap, true);
        let s_imp_bars = std::array::from_fn(|i| {
            let h = match i {
                0 => 5.0,
                1 => 8.0,
                _ => 11.0,
            };
            let b = box_bg(
                ctx,
                s_imp_wrap,
                ls().size(px(2.5), px(h)).flex_shrink(0.0),
                p.text_dim,
                theme.radius.none,
            );
            ctx.window.set_pointer_transparent(b, true);
            let _ = ctx
                .window
                .set_visual_style(b, VisualStyle::default().with_opacity(0.0));
            b
        });

        let s_name_box = mount_box_plain(
            ctx,
            single_box,
            row_c(4.0)
                .flex_grow(1.0)
                .flex_basis(px(0.0))
                .min_width(px(80.0)),
        );
        ctx.window.set_pointer_transparent(s_name_box, true);
        let s_name_text =
            RetainedText::new(RetainedTextMode::FixedBox, TextRole::Body, p.text_primary)
                .align(TextAlign::Start)
                .wrap(TextWrap::NoWrap)
                .overflow(TextOverflow::Ellipsis)
                .max_lines(Some(1))
                .pointer_transparent(true)
                .layout(ls().flex_grow(1.0).flex_shrink(1.0).min_width(px(0.0)))
                .mount(ctx, s_name_box, "");
        let s_cat_badge = mount_box_plain(
            ctx,
            s_name_box,
            row_c(0.0)
                .width(px(68.0))
                .height(px(16.0))
                .padding(LogicalEdges::xy(px(4.0), px(0.0)))
                .justify_center()
                .flex_shrink(0.0),
        );
        ctx.window.set_pointer_transparent(s_cat_badge, true);
        let s_cat_text =
            RetainedText::new(RetainedTextMode::FixedBox, TextRole::Meta, p.text_muted)
                .align(TextAlign::Center)
                .wrap(TextWrap::NoWrap)
                .overflow(TextOverflow::Ellipsis)
                .max_lines(Some(1))
                .pointer_transparent(true)
                .layout(ls().width_percent(1.0))
                .mount(ctx, s_cat_badge, "");

        let s_actual_text = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            p.text_primary,
        )
        .align(TextAlign::End)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Ellipsis)
        .max_lines(Some(1))
        .pointer_transparent(true)
        .layout(ls().width(px(ACTUAL_COL_W)).flex_shrink(0.0))
        .mount(ctx, single_box, "");

        let s_surprise_text = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            p.text_secondary,
        )
        .align(TextAlign::End)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Ellipsis)
        .max_lines(Some(1))
        .pointer_transparent(true)
        .layout(surprise_col_layout(true))
        .mount(ctx, single_box, "");

        let s_forecast_text = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            p.text_secondary,
        )
        .align(TextAlign::End)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Ellipsis)
        .max_lines(Some(1))
        .pointer_transparent(true)
        .layout(ls().width(px(FORECAST_COL_W)).flex_shrink(0.0))
        .mount(ctx, single_box, "");

        let s_prev_box = mount_box_plain(
            ctx,
            single_box,
            row_c(3.0)
                .width(px(PREVIOUS_COL_W))
                .justify_end()
                .flex_shrink(0.0),
        );
        ctx.window.set_pointer_transparent(s_prev_box, true);
        let s_rev_dot = ctx.mount_box(
            s_prev_box,
            ls().size(px(4.0), px(4.0)).flex_shrink(0.0),
            bg_vis(p.warning, theme.radius.pill).with_opacity(0.0),
        );
        ctx.window.set_pointer_transparent(s_rev_dot, true);
        let s_prev_text = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            p.text_muted,
        )
        .align(TextAlign::End)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Ellipsis)
        .max_lines(Some(1))
        .pointer_transparent(true)
        .layout(ls().flex_grow(1.0).flex_basis(px(0.0)).min_width(px(0.0)))
        .mount(ctx, s_prev_box, "");

        let narrow_box = mount_box_plain(
            ctx,
            root,
            col_w(2.0)
                .absolute()
                .inset_all(px(0.0))
                .padding(LogicalEdges::xy(px(ROW_PAD_X_PX), px(2.0))),
        );
        ctx.window.set_pointer_transparent(narrow_box, true);
        let n_line1 = mount_box_plain(
            ctx,
            narrow_box,
            row_c(4.0).width_percent(1.0).height(px(20.0)),
        );
        ctx.window.set_pointer_transparent(n_line1, true);
        let n_time_text = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            p.text_secondary,
        )
        .align(TextAlign::Start)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Ellipsis)
        .max_lines(Some(1))
        .pointer_transparent(true)
        .layout(ls().width(px(38.0)).flex_shrink(0.0))
        .mount(ctx, n_line1, "");
        let n_imminent_badge = mount_box_plain(
            ctx,
            n_line1,
            row_c(0.0)
                .width(px(30.0))
                .height(px(16.0))
                .justify_center()
                .flex_shrink(0.0),
        );
        ctx.window.set_pointer_transparent(n_imminent_badge, true);
        let n_imminent_text = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            p.warning,
        )
        .align(TextAlign::Center)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Ellipsis)
        .max_lines(Some(1))
        .pointer_transparent(true)
        .layout(ls().width_percent(1.0))
        .mount(ctx, n_imminent_badge, "");
        let n_country_text = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::CompactLabel,
            p.text_secondary,
        )
        .align(TextAlign::Start)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Ellipsis)
        .max_lines(Some(1))
        .pointer_transparent(true)
        .layout(ls().width(px(24.0)).flex_shrink(0.0))
        .mount(ctx, n_line1, "");
        let n_name_text =
            RetainedText::new(RetainedTextMode::FixedBox, TextRole::Body, p.text_primary)
                .align(TextAlign::Start)
                .wrap(TextWrap::NoWrap)
                .overflow(TextOverflow::Ellipsis)
                .max_lines(Some(1))
                .pointer_transparent(true)
                .layout(ls().flex_grow(1.0).flex_shrink(1.0).min_width(px(120.0)))
                .mount(ctx, n_line1, "");

        let n_sink = Rc::clone(&pin_sink);
        let n_eid = Rc::clone(&bound_event_id);
        let n_pin_btn = Button::icon(IconName::Star, "Pin")
            .style(ButtonStyle::TintOnly)
            .size(ControlSize::Xs)
            .icon_size(IconSize::Xs.px())
            .tint_colors(pin_tint_colors(&theme, false))
            .width_px(20.0)
            .height_px(20.0)
            .mount_with(ctx, n_line1, move || {
                if let (Some(sink), Some(eid)) = (n_sink.borrow().as_ref(), n_eid.borrow().clone())
                {
                    sink.borrow_mut().push(ViewAction::ContextPin(eid));
                }
            });
        ctx.window
            .set_focus_policy(n_pin_btn.root(), FocusPolicy::None);
        ctx.window.set_pointer_transparent(n_pin_btn.root(), true);
        let _ = ctx
            .window
            .set_node_opacity_paint_only(n_pin_btn.root(), 0.0);

        let n_line2 = mount_box_plain(
            ctx,
            narrow_box,
            row_c(6.0).width_percent(1.0).height(px(20.0)),
        );
        ctx.window.set_pointer_transparent(n_line2, true);
        let n_actual_text = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            p.text_primary,
        )
        .align(TextAlign::Start)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Ellipsis)
        .max_lines(Some(1))
        .pointer_transparent(true)
        .layout(ls().flex_grow(1.0).flex_basis(px(0.0)).min_width(px(0.0)))
        .mount(ctx, n_line2, "");
        let n_forecast_text = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            p.text_secondary,
        )
        .align(TextAlign::Center)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Ellipsis)
        .max_lines(Some(1))
        .pointer_transparent(true)
        .layout(ls().flex_grow(1.0).flex_basis(px(0.0)).min_width(px(0.0)))
        .mount(ctx, n_line2, "");
        let n_prev_text = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            p.text_muted,
        )
        .align(TextAlign::End)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Ellipsis)
        .max_lines(Some(1))
        .pointer_transparent(true)
        .layout(ls().flex_grow(1.0).flex_basis(px(0.0)).min_width(px(0.0)))
        .mount(ctx, n_line2, "");

        Self {
            root,
            flash,
            flash_seq: 0,
            flash_event_id: None,
            flash_outcome: None,
            pin_sink,
            bound_event_id,
            imp_edge,
            day_box,
            day_text,
            now_pill,
            now_text,
            now_line,
            s_pin_btn,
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
            n_actual_text,
            n_forecast_text,
            n_prev_text,
            cache: SlotVisualCache::default(),
        }
    }

    fn bind_slot(
        &mut self,
        ctx: &mut UiContext<'_>,
        meta: &RowBindMeta,
        item: Self::Item<'_>,
        user: &mut Self::Context<'_>,
    ) {
        if self.pin_sink.borrow().is_none() {
            *self.pin_sink.borrow_mut() = Some(Rc::clone(user.actions));
        }
        let theme = ctx.theme.clone();
        let p = theme.palette;
        let is_narrow = user.list_tier == ListWidthTier::Narrow;

        let desired_mode = match item {
            CalRowItem::Reserve => SlotMode::Inactive,
            CalRowItem::DayHeader { .. } => SlotMode::DayHeader,
            CalRowItem::NowDivider => SlotMode::NowDivider,
            CalRowItem::Event(_) if is_narrow => SlotMode::EventNarrow,
            CalRowItem::Event(_) => SlotMode::EventWide,
        };

        let mode_changed = self.cache.mode != Some(desired_mode);
        if mode_changed {
            apply_slot_mode_visibility(ctx.window, &theme, self, desired_mode);
            self.cache.mode = Some(desired_mode);
            if desired_mode != SlotMode::Inactive {
                bump_slot_update();
            }
        } else {
            let want_transparent =
                !matches!(desired_mode, SlotMode::EventWide | SlotMode::EventNarrow);
            if ctx.window.is_pointer_transparent(self.root) != want_transparent {
                ctx.window
                    .set_pointer_transparent(self.root, want_transparent);
            }
        }

        match item {
            CalRowItem::Reserve => {
                *self.bound_event_id.borrow_mut() = None;
                self.cache.event_id = None;
                self.clear_flash(ctx.window);
            }
            CalRowItem::DayHeader { date, count } => {
                let text = format_day_header(date, user.today, count, user.tr);
                if user.force_styles || self.cache.day_header_text != text {
                    self.cache.day_header_text = text.clone();
                    self.day_text.set_text(ctx.window, text.as_str());
                    bump_slot_update();
                }
                *self.bound_event_id.borrow_mut() = None;
                self.cache.event_id = None;
                self.clear_flash(ctx.window);
            }
            CalRowItem::NowDivider => {
                let now_lbl = user.lang.text("widget.economic_calendar.now");
                if user.force_styles || self.cache.now_text != now_lbl {
                    self.cache.now_text = now_lbl.clone();
                    self.now_text.set_text(ctx.window, now_lbl.as_str());
                    let _ = ctx
                        .window
                        .set_visual_style(self.now_pill, bg_vis(p.accent_soft, theme.radius.base));
                    let _ = ctx.window.set_visual_style(
                        self.now_line,
                        VisualStyle::default().with_background(p.accent.with_opacity(0.45)),
                    );
                    self.now_text.set_color(ctx.window, p.accent);
                    bump_slot_update();
                }
                *self.bound_event_id.borrow_mut() = None;
                self.cache.event_id = None;
                self.clear_flash(ctx.window);
            }
            CalRowItem::Event(ev) => {
                let selected = user
                    .selected_event_id
                    .is_some_and(|sel| sel == ev.raw.event_id.as_str());
                let pinned = if !user.has_pins {
                    false
                } else if user.use_pin_cache {
                    user.engine
                        .is_pinned_fast(ev.raw.event_id.as_str(), ev.raw.series_id.as_deref())
                } else {
                    user.config
                        .is_pinned(ev.raw.event_id.as_str(), ev.raw.series_id.as_deref())
                };
                let past = ev.is_past_at(user.now_i64, user.today);
                let remaining_ms = ev.at_ms.map(|at| at - user.now_i64);
                let imminent = remaining_ms
                    .filter(|&r| r > 0 && r < IMMINENT_WINDOW_MS)
                    .and_then(format_imminent_badge)
                    .unwrap_or_default();

                let tier_changed = self.cache.tier != Some(user.list_tier);
                let id_changed = self.cache.event_id.as_deref() != Some(ev.raw.event_id.as_str());
                let layout_force = user.force_styles || tier_changed || mode_changed;
                let force_cells = layout_force || id_changed;
                let time_text = if force_cells {
                    format_hhmm(ev.local_hhmm, user.tr)
                } else {
                    SmolStr::new_static("")
                };

                if user.force_styles || mode_changed || self.cache.selected != selected {
                    if self.cache.selected != selected && !mode_changed {
                        ctx.window
                            .clear_motion_property(self.root, PropertyKind::Fill);
                    }
                    self.cache.selected = selected;
                    let (vis, rest_bg) = if selected {
                        (bg_vis(p.accent_soft, theme.radius.base), p.accent_soft)
                    } else {
                        (
                            VisualStyle::default().with_radius(theme.radius.base),
                            Color::TRANSPARENT,
                        )
                    };
                    let _ = ctx.window.set_visual_style(self.root, vis);
                    ctx.window
                        .set_state_style(self.root, build_row_state_style(&theme, rest_bg));
                }

                if user.force_styles
                    || id_changed
                    || self.cache.importance != Some(ev.raw.importance)
                {
                    let edge_vis = if ev.raw.importance == CalendarImportance::High {
                        VisualStyle::default().with_background(p.danger)
                    } else {
                        VisualStyle::default()
                    };
                    let _ = ctx.window.set_visual_style(self.imp_edge, edge_vis);
                }

                let cell_sync = SlotCellSync {
                    ev,
                    time_text: &time_text,
                    imminent_text: &imminent,
                    pinned,
                    past,
                    show_surprise: user.list_tier.shows_surprise(),
                    show_cat: user.list_tier.shows_category_chip(),
                    force: force_cells,
                    layout_force,
                };
                if is_narrow {
                    sync_narrow_slot_cells(ctx.window, &theme, self, &cell_sync);
                } else {
                    sync_wide_slot_cells(ctx.window, &theme, user.tr, self, &cell_sync);
                }

                self.cache.importance = Some(ev.raw.importance);
                if id_changed {
                    self.cache.event_id = Some(ev.raw.event_id.clone());
                    *self.bound_event_id.borrow_mut() = Some(ev.raw.event_id.clone());
                }
                self.cache.tier = Some(user.list_tier);

                self.reconcile_flash(ctx.window, &theme, ev.raw.event_id.as_str(), meta, user);
            }
        }
    }

    fn deactivate_slot(&mut self, window: &mut Window) {
        *self.bound_event_id.borrow_mut() = None;
        self.clear_flash(window);
        window.clear_motion_property(self.root, PropertyKind::Fill);
        window.set_state_style(self.root, NodeStateStyle::default());
        let _ = window.set_visual_style(self.root, VisualStyle::default());
        let _ = window.set_visual_style(self.imp_edge, VisualStyle::default());
        let _ = window.set_visual_style(self.day_box, VisualStyle::default());
        self.day_text.set_text(window, "");
        self.cache.day_header_text = SmolStr::new_static("");
        let _ = window.set_visual_style(self.now_pill, VisualStyle::default());
        let _ = window.set_visual_style(self.now_line, VisualStyle::default());
        self.now_text.set_text(window, "");
        self.cache.now_text = SmolStr::new_static("");
        clear_wide_slot_leaves(window, self);
        clear_narrow_slot_leaves(window, self);
        window.set_pointer_transparent(self.s_pin_btn.root(), true);
        let _ = window.set_node_opacity_paint_only(self.s_pin_btn.root(), 0.0);
        window.set_pointer_transparent(self.n_pin_btn.root(), true);
        let _ = window.set_node_opacity_paint_only(self.n_pin_btn.root(), 0.0);
        self.cache.mode = None;
        self.cache.event_id = None;
        self.cache.selected = false;
        self.cache.importance = None;
    }

    fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        let p = theme.palette;
        self.day_text.sync_theme(window, theme, p.text_primary);
        self.now_text.sync_theme(window, theme, p.accent);
        self.s_pin_btn.sync_theme(window, theme);
        window.set_focus_policy(self.s_pin_btn.root(), FocusPolicy::None);
        self.n_pin_btn.sync_theme(window, theme);
        window.set_focus_policy(self.n_pin_btn.root(), FocusPolicy::None);
        self.s_time_text.sync_theme(window, theme, p.text_secondary);
        self.s_imminent_text.sync_theme(window, theme, p.warning);
        self.s_country_text
            .sync_theme(window, theme, p.text_secondary);
        self.s_name_text.sync_theme(window, theme, p.text_primary);
        self.s_cat_text.sync_theme(window, theme, p.text_muted);
        self.s_actual_text.sync_theme(window, theme, p.text_primary);
        self.s_surprise_text
            .sync_theme(window, theme, p.text_secondary);
        self.s_forecast_text
            .sync_theme(window, theme, p.text_secondary);
        self.s_prev_text.sync_theme(window, theme, p.text_muted);
        self.n_time_text.sync_theme(window, theme, p.text_secondary);
        self.n_imminent_text.sync_theme(window, theme, p.warning);
        self.n_country_text
            .sync_theme(window, theme, p.text_secondary);
        self.n_name_text.sync_theme(window, theme, p.text_primary);
        self.n_actual_text.sync_theme(window, theme, p.text_primary);
        self.n_forecast_text
            .sync_theme(window, theme, p.text_secondary);
        self.n_prev_text.sync_theme(window, theme, p.text_muted);
        self.cache.mode = None;
        self.cache.day_header_text = SmolStr::new_static("");
        self.cache.now_text = SmolStr::new_static("");
        self.cache.cat_text = SmolStr::new_static("");
        self.cache.importance = None;
        self.flash_outcome = None;
    }
}

impl CalRowSlot {
    fn clear_flash(&mut self, window: &mut Window) {
        if self.flash_seq != 0 || self.flash_event_id.is_some() {
            self.flash.reset(window, 0.0);
            window.cancel_node_animations(self.flash.node());
            self.flash_seq = 0;
            self.flash_event_id = None;
            self.flash_outcome = None;
        }
    }

    fn reconcile_flash(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        event_id: &str,
        meta: &RowBindMeta,
        user: &CalBindCtx<'_>,
    ) {
        let Some(gate) = user
            .flash
            .active_gate(event_id, user.now_s, user.reduce_motion)
        else {
            self.clear_flash(window);
            return;
        };
        let same_running = meta.slot_reused
            && self.flash_seq == gate.trigger_seq
            && self.flash_event_id.as_deref() == Some(event_id)
            && !user.force_styles
            && self.flash_outcome == Some(gate.outcome);
        if same_running {
            return;
        }
        if gate.opacity > 0.004 && gate.remaining_s > 0.01 {
            let col = outcome_color(gate.outcome, theme, theme.palette.accent);
            self.flash.trigger(
                window,
                Some(col),
                RowFlashSpec {
                    peak_opacity: gate.opacity,
                    rest_opacity: 0.0,
                    duration_s: gate.remaining_s,
                },
            );
            self.flash_seq = gate.trigger_seq;
            self.flash_event_id = Some(SmolStr::new(event_id));
            self.flash_outcome = Some(gate.outcome);
        } else {
            self.clear_flash(window);
        }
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
    slot: &mut CalRowSlot,
    mode: SlotMode,
) {
    let p = theme.palette;
    let prev_mode = slot.cache.mode;

    if matches!(
        mode,
        SlotMode::Inactive | SlotMode::DayHeader | SlotMode::NowDivider
    ) {
        window.clear_motion_property(slot.root, PropertyKind::Fill);
        window.set_state_style(slot.root, NodeStateStyle::default());
        let _ = window.set_visual_style(slot.root, VisualStyle::default());
        let _ = window.set_visual_style(slot.imp_edge, VisualStyle::default());
        slot.cache.selected = false;
    } else if !matches!(prev_mode, Some(SlotMode::EventWide | SlotMode::EventNarrow)) {
        let _ = window.set_visual_style(
            slot.root,
            VisualStyle::default().with_radius(theme.radius.base),
        );
        window.set_state_style(slot.root, build_row_state_style(theme, Color::TRANSPARENT));
    }

    if mode == SlotMode::DayHeader {
        let _ = window.set_visual_style(
            slot.day_box,
            VisualStyle::default().with_background(p.glass_panel),
        );
    } else if prev_mode == Some(SlotMode::DayHeader) || prev_mode.is_none() {
        let _ = window.set_visual_style(slot.day_box, VisualStyle::default());
        slot.day_text.set_text(window, "");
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
        slot.now_text.set_text(window, "");
        slot.cache.now_text = SmolStr::new_static("");
    }

    if mode == SlotMode::EventWide {
        let _ = window.set_node_opacity_paint_only(slot.s_pin_btn.root(), 1.0);
    } else if matches!(prev_mode, None | Some(SlotMode::EventWide)) {
        clear_wide_slot_leaves(window, slot);
    }

    if mode == SlotMode::EventNarrow {
        let _ = window.set_node_opacity_paint_only(slot.n_pin_btn.root(), 1.0);
    } else if matches!(prev_mode, None | Some(SlotMode::EventNarrow)) {
        clear_narrow_slot_leaves(window, slot);
    }

    let is_event = matches!(mode, SlotMode::EventWide | SlotMode::EventNarrow);
    window.set_pointer_transparent(slot.root, !is_event);
    window.set_pointer_transparent(slot.s_pin_btn.root(), mode != SlotMode::EventWide);
    window.set_pointer_transparent(slot.n_pin_btn.root(), mode != SlotMode::EventNarrow);
}

fn clear_wide_slot_leaves(window: &mut Window, slot: &mut CalRowSlot) {
    let empty = SmolStr::new_static("");
    slot.s_time_text.set_text(window, "");
    slot.s_imminent_text.set_text(window, "");
    slot.s_country_text.set_text(window, "");
    slot.s_name_text.set_text(window, "");
    slot.s_cat_text.set_text(window, "");
    slot.s_actual_text.set_text(window, "");
    slot.s_surprise_text.set_text(window, "");
    slot.s_forecast_text.set_text(window, "");
    slot.s_prev_text.set_text(window, "");
    let _ = window.set_visual_style(slot.s_imminent_badge, VisualStyle::default());
    let _ = window.set_visual_style(slot.s_cat_badge, VisualStyle::default());
    let _ = window.set_node_opacity_paint_only(slot.s_pin_btn.root(), 0.0);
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

fn clear_narrow_slot_leaves(window: &mut Window, slot: &mut CalRowSlot) {
    let empty = SmolStr::new_static("");
    slot.n_time_text.set_text(window, "");
    slot.n_imminent_text.set_text(window, "");
    slot.n_country_text.set_text(window, "");
    slot.n_name_text.set_text(window, "");
    slot.n_actual_text.set_text(window, "");
    slot.n_forecast_text.set_text(window, "");
    slot.n_prev_text.set_text(window, "");
    let _ = window.set_visual_style(slot.n_imminent_badge, VisualStyle::default());
    let _ = window.set_node_opacity_paint_only(slot.n_pin_btn.root(), 0.0);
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
    slot: &mut CalRowSlot,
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
        let icon = if pinned {
            IconName::StarFill
        } else {
            IconName::Star
        };
        let _ = slot.s_pin_btn.set_icon(window, icon, theme);
        let _ = slot
            .s_pin_btn
            .set_tint_colors(window, Some(pin_tint_colors(theme, pinned)), theme);
        window.set_focus_policy(slot.s_pin_btn.root(), FocusPolicy::None);
        bump_slot_update();
    }

    if force && slot.cache.time_text != *time_text {
        slot.cache.time_text = time_text.clone();
        slot.s_time_text.set_text(window, time_text.as_str());
        bump_slot_update();
    } else if force {
        slot.s_time_text.set_text(window, time_text.as_str());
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
        slot.s_imminent_text
            .set_text(window, imminent_text.as_str());
    }

    if force {
        let cc_text = match ev.currency_upper.as_deref() {
            Some(cur) if cur != ev.country_upper.as_str() => {
                format_smolstr!("{}·{}", ev.country_upper, cur)
            }
            _ => ev.country_upper.clone(),
        };
        if slot.cache.country_text != cc_text {
            slot.cache.country_text = cc_text;
        }
        slot.s_country_text
            .set_text(window, slot.cache.country_text.as_str());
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

    if force {
        let title = match &ev.raw.reference {
            Some(r) if !r.trim().is_empty() => format_smolstr!("{} ({})", ev.raw.name, r.trim()),
            _ => ev.raw.name.clone(),
        };
        if slot.cache.name_text != title {
            slot.cache.name_text = title;
        }
        slot.s_name_text
            .set_text(window, slot.cache.name_text.as_str());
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
    if force {
        let cat_text = if show_cat && ev.raw.category != CalendarCategory::Unspecified {
            localized_category(ev.raw.category, tr)
        } else {
            SmolStr::new_static("")
        };
        let now_vis = !cat_text.is_empty();
        slot.cache.cat_text = cat_text;
        let _ = window.set_visual_style(
            slot.s_cat_badge,
            if now_vis {
                bg_vis(p.control, theme.radius.base)
            } else {
                VisualStyle::default()
            },
        );
        slot.s_cat_text
            .set_text(window, slot.cache.cat_text.as_str());
    }

    let act_str = ev.raw.actual().map_or("--", |v| v.display.as_str());
    if force
        || slot.cache.actual_text.as_str() != act_str
        || slot.cache.beat_outcome != ev.beat_outcome
    {
        if slot.cache.actual_text.as_str() != act_str {
            slot.cache.actual_text = ev
                .raw
                .actual()
                .map_or_else(|| SmolStr::new_static("--"), |v| v.display.clone());
        }
        let col = outcome_color(ev.beat_outcome, theme, p.text_primary);
        slot.s_actual_text.set_text_and_color(window, act_str, col);
    }

    if layout_force {
        let _ = window.set_layout_style(
            slot.s_surprise_text.node(),
            surprise_col_layout(show_surprise),
        );
    }
    let sup_str = ev.surprise_display.as_deref().unwrap_or("--");
    if force
        || slot.cache.surprise_text.as_str() != sup_str
        || slot.cache.beat_outcome != ev.beat_outcome
    {
        if slot.cache.surprise_text.as_str() != sup_str {
            slot.cache.surprise_text = ev
                .surprise_display
                .clone()
                .unwrap_or_else(|| SmolStr::new_static("--"));
        }
        let col = outcome_color(ev.beat_outcome, theme, p.text_muted);
        slot.s_surprise_text
            .set_text_and_color(window, sup_str, col);
    }
    slot.cache.beat_outcome = ev.beat_outcome;

    let fc_str = ev.raw.forecast().map_or("--", |v| v.display.as_str());
    if force || slot.cache.forecast_text.as_str() != fc_str {
        if slot.cache.forecast_text.as_str() != fc_str {
            slot.cache.forecast_text = ev
                .raw
                .forecast()
                .map_or_else(|| SmolStr::new_static("--"), |v| v.display.clone());
        }
        slot.s_forecast_text.set_text(window, fc_str);
    }

    let prev_str = ev.raw.previous().map_or("--", |v| v.display.as_str());
    if force || slot.cache.previous_text.as_str() != prev_str {
        if slot.cache.previous_text.as_str() != prev_str {
            slot.cache.previous_text = ev
                .raw
                .previous()
                .map_or_else(|| SmolStr::new_static("--"), |v| v.display.clone());
        }
        slot.s_prev_text.set_text(window, prev_str);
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
        slot.s_name_text
            .set_color(window, if past { p.text_muted } else { p.text_primary });
        slot.s_time_text
            .set_color(window, if past { p.text_dim } else { p.text_secondary });
    }
}

fn sync_narrow_slot_cells(
    window: &mut Window,
    theme: &Theme,
    slot: &mut CalRowSlot,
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

    if force {
        if slot.cache.time_text != *time_text {
            slot.cache.time_text = time_text.clone();
        }
        slot.n_time_text.set_text(window, time_text.as_str());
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
        slot.n_imminent_text
            .set_text(window, imminent_text.as_str());
    }
    if force {
        if slot.cache.country_text != ev.country_upper {
            slot.cache.country_text = ev.country_upper.clone();
        }
        slot.n_country_text
            .set_text(window, ev.country_upper.as_str());
        let title = match &ev.raw.reference {
            Some(r) if !r.trim().is_empty() => format_smolstr!("{} ({})", ev.raw.name, r.trim()),
            _ => ev.raw.name.clone(),
        };
        if slot.cache.name_text != title {
            slot.cache.name_text = title;
        }
        slot.n_name_text
            .set_text(window, slot.cache.name_text.as_str());
    }
    if force || slot.cache.pinned != pinned {
        slot.cache.pinned = pinned;
        let icon = if pinned {
            IconName::StarFill
        } else {
            IconName::Star
        };
        let _ = slot.n_pin_btn.set_icon(window, icon, theme);
        let _ = slot
            .n_pin_btn
            .set_tint_colors(window, Some(pin_tint_colors(theme, pinned)), theme);
        window.set_focus_policy(slot.n_pin_btn.root(), FocusPolicy::None);
    }

    let act_text = ev.raw.actual().map_or_else(
        || SmolStr::new_static("A:--"),
        |v| format_smolstr!("A:{}", v.display),
    );
    if force || slot.cache.actual_text != act_text || slot.cache.beat_outcome != ev.beat_outcome {
        slot.cache.actual_text = act_text.clone();
        let col = outcome_color(ev.beat_outcome, theme, p.text_primary);
        slot.n_actual_text
            .set_text_and_color(window, act_text.as_str(), col);
    }
    slot.cache.beat_outcome = ev.beat_outcome;

    let fc_text = ev.raw.forecast().map_or_else(
        || SmolStr::new_static("F:--"),
        |v| format_smolstr!("F:{}", v.display),
    );
    if force || slot.cache.forecast_text != fc_text {
        slot.cache.forecast_text = fc_text.clone();
        slot.n_forecast_text.set_text(window, fc_text.as_str());
    }

    let prev_text = ev.raw.previous().map_or_else(
        || SmolStr::new_static("P:--"),
        |v| format_smolstr!("P:{}", v.display),
    );
    if force || slot.cache.previous_text != prev_text {
        slot.cache.previous_text = prev_text.clone();
        slot.n_prev_text.set_text(window, prev_text.as_str());
    }

    if force || slot.cache.past != past {
        slot.cache.past = past;
        slot.n_name_text
            .set_color(window, if past { p.text_muted } else { p.text_primary });
        slot.n_time_text
            .set_color(window, if past { p.text_dim } else { p.text_secondary });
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

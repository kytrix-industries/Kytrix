use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use i18n::{locale::Locale, t};
use kytrix_model::calendar::MarketSessionKind;
use market_model::{instrument::ListingKey, venue::VenueId};
use smol_str::{SmolStr, format_smolstr};
use ui::{
    app::Window,
    context::UiContext,
    controls::{
        button::{
            Button, ButtonHandle, ButtonTone, SegmentedControl, SegmentedControlHandle,
            SegmentedOption,
        },
        feedback::{Badge, BadgeHandle, BadgeTone, RatioBar, RatioBarHandle},
        forms::SettingRow,
        icon::{Icon, IconName},
        input::{SearchInput, SearchInputHandle},
        menu::{ContextMenu, MenuEntry, MenuHandle, MenuItem},
        overlay::{Popover, PopoverHandle},
        pane::{PaneFooter, PaneToolbar},
        select::{MultiSelect, MultiSelectHandle, Select, SelectHandle, SelectOption},
        surface::{EmptyState, Separator},
        tabs::{TabBar, TabBarHandle, TabItem},
        toggle::{Switch, SwitchHandle},
        treemap::{
            TreemapCallbacks, TreemapClickCallback, TreemapContextMenuCallback, TreemapFitMode,
            TreemapGroup, TreemapGroupClickCallback, TreemapHoverCallback, TreemapItem,
            TreemapPool, treemap_legend_stops,
        },
    },
    interaction::{
        EventPhase, PopupAlign, PopupDismissHandler, PopupSide, Propagation, RoutedEvent,
    },
    math::{LogicalEdges, LogicalPoint, LogicalPx, LogicalRect, LogicalSize, px},
    runtime::types::Dispatcher,
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextOverflow, TextWrap},
    theme::{ControlSize, IconSize, TextRole, Theme},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::{
    config::{
        AreaScaleMode, EquityColorMetric, EquityLayoutMode, EquitySizeMetric, MarketHeatmapConfig,
        MarketHeatmapTab, PerpColorMetric, PerpSizeMetric, RefreshCadence, TileLimit,
    },
    detail_card::HeatmapDetailCard,
    model::{
        HeatmapColorScale, HeatmapSceneData, HeatmapTile, TilePayload, matches_search_query,
        venue_brand_icon, venue_display_name,
    },
    us_universe::{UsGroupId, UsUniverseKind},
};

const NARROW_TOOLBAR_WIDTH_PX: f32 = 460.0;
const PERP_SIZE_SEG_BREAKPOINT_PX: f32 = 540.0;
const PERP_COLOR_SEG_BREAKPOINT_PX: f32 = 680.0;
const US_SIZE_SEG_BREAKPOINT_PX: f32 = 580.0;
const US_COLOR_SEG_BREAKPOINT_PX: f32 = 740.0;
const US_LAYOUT_SEG_BREAKPOINT_PX: f32 = 860.0;
const LEGEND_HIDE_BREAKPOINT_PX: f32 = 380.0;
const WIDE_VENUE_SELECT_W_PX: f32 = 124.0;
const NARROW_VENUE_SELECT_W_PX: f32 = 92.0;
const US_UNIVERSE_SELECT_W_PX: f32 = 124.0;
const WIDE_SEARCH_W_PX: f32 = 136.0;
const NARROW_SEARCH_W_PX: f32 = 96.0;
const SELECT_POPUP_MIN_WIDTH_PX: f32 = 164.0;
const OPTIONS_POPOVER_WIDTH_PX: f32 = 284.0;
const POPOVER_SELECT_WIDTH_PX: f32 = 116.0;
const POPOVER_SELECT_POPUP_MIN_WIDTH_PX: f32 = 152.0;
const RATIO_BAR_WIDTH_PX: f32 = 48.0;
const LEGEND_SWATCH_W_PX: f32 = 10.0;
const LEGEND_SWATCH_H_PX: f32 = 8.0;
pub const POINTER_MOVE_EPSILON_PX: f32 = 1.0;

#[derive(Clone, Debug)]
pub enum ContextMenuAction {
    LinkListing(ListingKey),
    FocusSector(UsGroupId),
    ClearSector,
    CopySymbol(SmolStr),
}

#[derive(Clone, Debug)]
pub enum UiAction {
    SwitchTab(MarketHeatmapTab),
    SelectSpotVenues(Vec<usize>),
    SelectPerpVenues(Vec<usize>),
    SetPerpSizeMetric(PerpSizeMetric),
    SetPerpColorMetric(PerpColorMetric),
    SelectUsUniverse(UsUniverseKind),
    SetEquitySizeMetric(EquitySizeMetric),
    SetEquityColorMetric(EquityColorMetric),
    SetEquityLayoutMode(EquityLayoutMode),
    ClearActiveSector,
    SetAreaScale(AreaScaleMode),
    SetTileLimit(TileLimit),
    SetRefreshCadence(RefreshCadence),
    ToggleExcludeStablecoins,
    ToggleExcludeMajors,
    SetSearchQuery(SmolStr),
    ToggleOptionsPopover,
    OptionsPopoverDismissed,
    ManualRefresh,
    HoverTile(Option<usize>),
    ClickTile(usize),
    ContextMenuTile(usize, LogicalPoint),
    ClickGroup(usize),
    ExecuteContextAction(ContextMenuAction),
    PointerMove(LogicalPoint),
    PointerLeave,
    StageGeometryChanged(LogicalRect),
    BodyWidthChanged(f32),
}

pub type UiActionQueue = Rc<RefCell<Vec<UiAction>>>;

pub struct HeaderHandles {
    pub tab_bar: TabBarHandle,
    pub cached_locale: Locale,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmptyStateKind {
    Hidden,
    SelectMarkets,
    NoData,
}

pub struct OptionsPopoverState {
    pub handle: PopoverHandle,
    pub nested_selects: Vec<SelectHandle>,
    pub stablecoins_switch: Option<SwitchHandle>,
    pub majors_switch: Option<SwitchHandle>,
}

pub struct BodyHandles {
    pub body_root: NodeId,
    pub toolbar_root: NodeId,
    pub spot_venue_slot: NodeId,
    pub spot_venue_select: MultiSelectHandle,
    pub perp_venue_slot: NodeId,
    pub perp_venue_select: MultiSelectHandle,
    pub perp_size_slot: NodeId,
    pub perp_size_seg: SegmentedControlHandle,
    pub perp_color_slot: NodeId,
    pub perp_color_seg: SegmentedControlHandle,
    pub us_back_slot: NodeId,
    pub us_back_btn: ButtonHandle,
    pub us_universe_slot: NodeId,
    pub us_universe_select: SelectHandle,
    pub us_size_slot: NodeId,
    pub us_size_seg: SegmentedControlHandle,
    pub us_color_slot: NodeId,
    pub us_color_seg: SegmentedControlHandle,
    pub us_layout_slot: NodeId,
    pub us_layout_seg: SegmentedControlHandle,
    pub search_input: SearchInputHandle,
    pub options_btn: ButtonHandle,
    pub refresh_btn: ButtonHandle,
    pub options_popover: Option<OptionsPopoverState>,
    pub context_menu: Option<MenuHandle>,
    pub stage: NodeId,
    pub stage_inner: NodeId,
    pub treemap_pool: TreemapPool,
    pub empty_wrap: NodeId,
    pub empty_title_node: NodeId,
    pub empty_kind: EmptyStateKind,
    pub treemap_visible: bool,
    pub treemap_items: Vec<TreemapItem>,
    pub treemap_groups: Vec<TreemapGroup>,
    pub cached_scene_version: u64,
    pub cached_locale: Locale,
    pub cached_spot_venues: Vec<VenueId>,
    pub cached_perp_venues: Vec<VenueId>,
    pub last_venue_w: f32,
    pub last_search_w: f32,
    pub last_active_sector: Option<UsGroupId>,
    pub up_icon: NodeId,
    pub flat_icon: NodeId,
    pub down_icon: NodeId,
    pub up_lbl: NodeId,
    pub flat_lbl: NodeId,
    pub down_lbl: NodeId,
    pub ratio_bar: RatioBarHandle,
    pub legend_wrap: NodeId,
    pub legend_min_lbl: NodeId,
    pub legend_max_lbl: NodeId,
    pub legend_swatches: [NodeId; 5],
    pub session_badge_slot: NodeId,
    pub session_badge: BadgeHandle,
    pub last_up_txt: SmolStr,
    pub last_flat_txt: SmolStr,
    pub last_down_txt: SmolStr,
    pub last_legend_min: SmolStr,
    pub last_legend_max: SmolStr,
    pub last_legend_scale: Option<HeatmapColorScale>,
    pub last_legend_visible: bool,
    pub last_session_visible: bool,
    pub last_session_kind: Option<MarketSessionKind>,
    pub hovered_tile_cell: Rc<Cell<Option<usize>>>,
    pub last_pointer_pos_cell: Rc<Cell<Option<LogicalPoint>>>,
}

pub struct HeaderSyncState<'a> {
    pub active_tab: MarketHeatmapTab,
    pub actions: &'a UiActionQueue,
    pub dispatcher: &'a Dispatcher,
    pub lang: &'a LanguageState,
}

pub struct BodySyncState<'a> {
    pub config: &'a MarketHeatmapConfig,
    pub spot_venues: &'a [VenueId],
    pub effective_spot_venues: &'a [VenueId],
    pub perp_venues: &'a [VenueId],
    pub effective_perp_venues: &'a [VenueId],
    pub active_sector: Option<UsGroupId>,
    pub search_query: &'a str,
    pub scene: &'a HeatmapSceneData,
    pub scene_version: u64,
    pub us_session: MarketSessionKind,
    pub awaiting_market: bool,
    pub selected_empty: bool,
    pub has_loaded_snapshot: bool,
    pub refresh_disabled: bool,
    pub refresh_paused: bool,
    pub countdown_text: Option<&'a SmolStr>,
    pub hovered: Option<usize>,
    pub stage_size: Option<LogicalSize>,
    pub body_width: f32,
    pub lang: &'a LanguageState,
}

pub fn clear_children_and_layout_cache(ctx: &mut UiContext<'_>, parent: NodeId) {
    ctx.clear_children(parent);
    let root = ctx.root();
    ctx.window.mark_layout_dirty(root);
}

fn slot_row_layout(visible: bool) -> LayoutStyle {
    if visible {
        LayoutStyle::default().row().align_center().flex_shrink(0.0)
    } else {
        LayoutStyle::default().display_none()
    }
}

fn build_venue_options(venues: &[VenueId], lang: &LanguageState) -> Vec<SelectOption> {
    venues
        .iter()
        .map(|&venue| {
            SelectOption::new(
                SmolStr::new(venue.as_str()),
                venue_display_name(venue, lang),
            )
            .icon(venue_brand_icon(venue))
        })
        .collect()
}

fn selected_indices_for(venues: &[VenueId], selected: &[VenueId]) -> Vec<usize> {
    let mut out = Vec::with_capacity(selected.len());
    for (idx, venue) in venues.iter().enumerate() {
        if selected.contains(venue) {
            out.push(idx);
        }
    }
    out
}

fn footer_slot_layout(visible: bool) -> LayoutStyle {
    if visible {
        LayoutStyle::default()
            .row()
            .height_percent(1.0)
            .align_center()
            .flex_shrink(0.0)
    } else {
        LayoutStyle::default().display_none()
    }
}

fn legend_wrap_layout(visible: bool, gap_x: LogicalPx) -> LayoutStyle {
    if visible {
        LayoutStyle::default()
            .row()
            .height_percent(1.0)
            .align_center()
            .gap(gap_x, px(0.0))
            .flex_shrink(0.0)
    } else {
        LayoutStyle::default().display_none()
    }
}

fn refresh_tooltip_text(
    countdown: Option<&SmolStr>,
    refresh_paused: bool,
    lang: &LanguageState,
) -> SmolStr {
    if let Some(cd) = countdown.filter(|t| !t.is_empty()) {
        t!(
            lang.translate(),
            "widget.market_heatmap.refresh_tooltip_countdown",
            countdown = cd.as_str(),
        )
    } else if refresh_paused {
        lang.text("widget.market_heatmap.refresh_tooltip_paused")
    } else {
        lang.text("widget.market_heatmap.refresh_tooltip")
    }
}

pub fn mount_header(
    ctx: &mut UiContext<'_>,
    header_container: NodeId,
    state: &HeaderSyncState<'_>,
) -> HeaderHandles {
    clear_children_and_layout_cache(ctx, header_container);

    let tab_items: Vec<TabItem> = MarketHeatmapTab::ALL
        .iter()
        .map(|tab| TabItem::new(tab.id(), state.lang.text(tab.i18n_key())))
        .collect();
    let q_tab = Rc::clone(state.actions);
    let d_tab = state.dispatcher.clone();
    let tab_bar = TabBar::new(tab_items, state.active_tab.index())
        .size(ControlSize::Xs)
        .flush_bottom(true)
        .mount_with(ctx, header_container, move |idx| {
            q_tab
                .borrow_mut()
                .push(UiAction::SwitchTab(MarketHeatmapTab::from_index(idx)));
            d_tab.wake();
        });

    HeaderHandles {
        tab_bar,
        cached_locale: state.lang.current(),
    }
}

pub fn sync_header(
    ctx: &mut UiContext<'_>,
    handles: &mut HeaderHandles,
    state: &HeaderSyncState<'_>,
) {
    handles
        .tab_bar
        .set_active(ctx.window, state.active_tab.index(), &ctx.theme);
}

pub fn update_countdown_text(
    window: &mut Window,
    theme: &Theme,
    handles: &mut BodyHandles,
    text: &SmolStr,
    lang: &LanguageState,
) -> bool {
    if !window.is_alive(handles.refresh_btn.root()) {
        return false;
    }
    let next = (!text.is_empty()).then(|| text.clone());
    handles
        .refresh_btn
        .set_inline_label(window, next.clone(), theme);
    let tip = refresh_tooltip_text(next.as_ref(), false, lang);
    window.set_tooltip(handles.refresh_btn.root(), Some(tip));
    window.set_a11y_value(handles.refresh_btn.root(), next);
    true
}

fn mount_empty_state_content(
    ctx: &mut UiContext<'_>,
    empty_wrap: NodeId,
    title: SmolStr,
) -> NodeId {
    ctx.clear_children(empty_wrap);
    let empty_root = EmptyState::new(title)
        .icon(Some(IconName::Grid))
        .mount(ctx, empty_wrap);
    ctx.window
        .children(empty_root)
        .into_iter()
        .last()
        .expect("empty state title node")
}

fn perp_size_options(lang: &LanguageState) -> Vec<SegmentedOption> {
    PerpSizeMetric::ALL
        .iter()
        .map(|m| SegmentedOption::new(m.id(), lang.text(m.i18n_key())))
        .collect()
}

fn perp_color_options(lang: &LanguageState) -> Vec<SegmentedOption> {
    PerpColorMetric::ALL
        .iter()
        .map(|m| SegmentedOption::new(m.id(), lang.text(m.i18n_key())))
        .collect()
}

fn us_universe_options(lang: &LanguageState) -> Vec<SelectOption> {
    UsUniverseKind::ALL
        .iter()
        .map(|u| SelectOption::new(u.id(), lang.text(u.i18n_key())))
        .collect()
}

fn us_size_options(lang: &LanguageState) -> Vec<SegmentedOption> {
    EquitySizeMetric::ALL
        .iter()
        .map(|m| SegmentedOption::new(m.id(), lang.text(m.i18n_key())))
        .collect()
}

fn us_color_options(lang: &LanguageState) -> Vec<SegmentedOption> {
    EquityColorMetric::ALL
        .iter()
        .map(|m| SegmentedOption::new(m.id(), lang.text(m.i18n_key())))
        .collect()
}

fn us_layout_options(lang: &LanguageState) -> Vec<SegmentedOption> {
    EquityLayoutMode::ALL
        .iter()
        .map(|m| SegmentedOption::new(m.id(), lang.text(m.i18n_key())))
        .collect()
}

fn session_badge_tone(session: MarketSessionKind) -> BadgeTone {
    match session {
        MarketSessionKind::Open => BadgeTone::Success,
        MarketSessionKind::Pre
        | MarketSessionKind::Post
        | MarketSessionKind::Overnight
        | MarketSessionKind::Lunch => BadgeTone::Info,
        MarketSessionKind::Closed => BadgeTone::Neutral,
    }
}

fn count_active_option_overrides(config: &MarketHeatmapConfig, body_width: f32) -> usize {
    let mut n = 0usize;
    if config.area_scale != AreaScaleMode::default() {
        n += 1;
    }
    if config.tile_limit != TileLimit::default() {
        n += 1;
    }
    if config.refresh_cadence != RefreshCadence::default() {
        n += 1;
    }
    match config.active_tab {
        MarketHeatmapTab::Spot => {
            if !config.spot.exclude_stablecoins {
                n += 1;
            }
            if config.spot.exclude_majors {
                n += 1;
            }
        }
        MarketHeatmapTab::Perps => {
            if !config.perps.exclude_stablecoins {
                n += 1;
            }
            if config.perps.exclude_majors {
                n += 1;
            }
            if body_width > 1.0
                && body_width < PERP_SIZE_SEG_BREAKPOINT_PX
                && config.perps.size_metric != PerpSizeMetric::default()
            {
                n += 1;
            }
            if body_width > 1.0
                && body_width < PERP_COLOR_SEG_BREAKPOINT_PX
                && config.perps.color_metric != PerpColorMetric::default()
            {
                n += 1;
            }
        }
        MarketHeatmapTab::UsStocks => {
            if body_width > 1.0
                && body_width < US_SIZE_SEG_BREAKPOINT_PX
                && config.us_stocks.size_metric != EquitySizeMetric::default()
            {
                n += 1;
            }
            if body_width > 1.0
                && body_width < US_COLOR_SEG_BREAKPOINT_PX
                && config.us_stocks.color_metric != EquityColorMetric::default()
            {
                n += 1;
            }
            if body_width > 1.0
                && body_width < US_LAYOUT_SEG_BREAKPOINT_PX
                && config.us_stocks.layout_mode != EquityLayoutMode::default()
            {
                n += 1;
            }
        }
    }
    n
}

fn footer_meta_style(theme: &Theme, color: ui::color::Color) -> ui::text::shaper::TextStyle {
    let mut ts = theme.text_style(TextRole::Meta, color).tabular();
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts.max_lines = Some(1);
    ts
}

fn footer_compact_num_style(theme: &Theme, color: ui::color::Color) -> ui::text::shaper::TextStyle {
    let mut ts = theme.text_style(TextRole::NumericCompact, color);
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts.max_lines = Some(1);
    ts
}

pub fn mount_body(
    ctx: &mut UiContext<'_>,
    body_slot: NodeId,
    config: &MarketHeatmapConfig,
    spot_venues: &[VenueId],
    perp_venues: &[VenueId],
    actions: &UiActionQueue,
    dispatcher: &Dispatcher,
    lang: &LanguageState,
) -> BodyHandles {
    clear_children_and_layout_cache(ctx, body_slot);
    let sp = ctx.theme.spacing;
    let p = ctx.theme.palette;

    let body_root = ctx.mount_box(
        body_slot,
        LayoutStyle::default()
            .column()
            .fill()
            .min_size(px(0.0), px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );

    let q_bw = Rc::clone(actions);
    let d_bw = dispatcher.clone();
    ctx.window.on_layout_change(body_root, move |geom, _| {
        q_bw.borrow_mut()
            .push(UiAction::BodyWidthChanged(geom.world_rect.size.width.0));
        d_bw.wake();
    });

    let (toolbar_root, toolbar_row) = PaneToolbar::new()
        .justify_between(true)
        .mount(ctx, body_root);

    let toolbar_left = ctx.mount_box(
        toolbar_row,
        LayoutStyle::default()
            .row()
            .flex_grow(1.0)
            .flex_shrink(1.0)
            .min_width(px(0.0))
            .align_center()
            .gap(sp.xs, px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );

    let placeholder = lang.text("widget.market_heatmap.choose_venue");

    let spot_venue_slot = ctx.mount_box(
        toolbar_left,
        slot_row_layout(config.active_tab == MarketHeatmapTab::Spot),
        VisualStyle::default(),
    );
    let q_sv = Rc::clone(actions);
    let d_sv = dispatcher.clone();
    let spot_venue_select = MultiSelect::new(
        build_venue_options(spot_venues, lang),
        selected_indices_for(spot_venues, &config.spot.venues),
    )
    .size(ControlSize::Xs)
    .width(px(WIDE_VENUE_SELECT_W_PX))
    .popup_min_width(px(SELECT_POPUP_MIN_WIDTH_PX))
    .clearable(false)
    .placeholder(placeholder.clone())
    .mount_with(ctx, spot_venue_slot, move |indices| {
        q_sv.borrow_mut()
            .push(UiAction::SelectSpotVenues(indices.to_vec()));
        d_sv.wake();
    });

    let perp_venue_slot = ctx.mount_box(
        toolbar_left,
        slot_row_layout(config.active_tab == MarketHeatmapTab::Perps),
        VisualStyle::default(),
    );
    let q_pv = Rc::clone(actions);
    let d_pv = dispatcher.clone();
    let perp_venue_select = MultiSelect::new(
        build_venue_options(perp_venues, lang),
        selected_indices_for(perp_venues, &config.perps.venues),
    )
    .size(ControlSize::Xs)
    .width(px(WIDE_VENUE_SELECT_W_PX))
    .popup_min_width(px(SELECT_POPUP_MIN_WIDTH_PX))
    .clearable(false)
    .placeholder(placeholder)
    .mount_with(ctx, perp_venue_slot, move |indices| {
        q_pv.borrow_mut()
            .push(UiAction::SelectPerpVenues(indices.to_vec()));
        d_pv.wake();
    });

    let perp_size_slot =
        ctx.mount_box(toolbar_left, slot_row_layout(false), VisualStyle::default());
    let q_ps = Rc::clone(actions);
    let d_ps = dispatcher.clone();
    let perp_size_seg =
        SegmentedControl::new(perp_size_options(lang), config.perps.size_metric.index())
            .size(ControlSize::Xs)
            .mount_with(ctx, perp_size_slot, move |idx| {
                q_ps.borrow_mut()
                    .push(UiAction::SetPerpSizeMetric(PerpSizeMetric::from_index(idx)));
                d_ps.wake();
            });

    let perp_color_slot =
        ctx.mount_box(toolbar_left, slot_row_layout(false), VisualStyle::default());
    let q_pc = Rc::clone(actions);
    let d_pc = dispatcher.clone();
    let perp_color_seg =
        SegmentedControl::new(perp_color_options(lang), config.perps.color_metric.index())
            .size(ControlSize::Xs)
            .mount_with(ctx, perp_color_slot, move |idx| {
                q_pc.borrow_mut()
                    .push(UiAction::SetPerpColorMetric(PerpColorMetric::from_index(
                        idx,
                    )));
                d_pc.wake();
            });

    let us_back_slot = ctx.mount_box(toolbar_left, slot_row_layout(false), VisualStyle::default());
    let q_back = Rc::clone(actions);
    let d_back = dispatcher.clone();
    let us_back_btn = Button::new(lang.text("widget.market_heatmap.all_sectors"))
        .leading_icon(IconName::ArrowLeft)
        .tone(ButtonTone::Default)
        .size(ControlSize::Xs)
        .mount_with(ctx, us_back_slot, move || {
            q_back.borrow_mut().push(UiAction::ClearActiveSector);
            d_back.wake();
        });

    let us_universe_slot = ctx.mount_box(
        toolbar_left,
        slot_row_layout(config.active_tab == MarketHeatmapTab::UsStocks),
        VisualStyle::default(),
    );
    let q_uni = Rc::clone(actions);
    let d_uni = dispatcher.clone();
    let us_universe_select = Select::new(
        us_universe_options(lang),
        Some(match config.us_stocks.universe {
            UsUniverseKind::Sp500 => 0,
            UsUniverseKind::Nasdaq100 => 1,
            UsUniverseKind::TopEtfs => 2,
        }),
    )
    .size(ControlSize::Xs)
    .width(px(US_UNIVERSE_SELECT_W_PX))
    .popup_min_width(px(SELECT_POPUP_MIN_WIDTH_PX))
    .mount_with(ctx, us_universe_slot, move |idx| {
        let u = UsUniverseKind::ALL
            .get(idx)
            .copied()
            .unwrap_or(UsUniverseKind::Sp500);
        q_uni.borrow_mut().push(UiAction::SelectUsUniverse(u));
        d_uni.wake();
    });

    let us_size_slot = ctx.mount_box(toolbar_left, slot_row_layout(false), VisualStyle::default());
    let q_us = Rc::clone(actions);
    let d_us = dispatcher.clone();
    let us_size_seg =
        SegmentedControl::new(us_size_options(lang), config.us_stocks.size_metric.index())
            .size(ControlSize::Xs)
            .mount_with(ctx, us_size_slot, move |idx| {
                q_us.borrow_mut().push(UiAction::SetEquitySizeMetric(
                    EquitySizeMetric::from_index(idx),
                ));
                d_us.wake();
            });

    let us_color_slot = ctx.mount_box(toolbar_left, slot_row_layout(false), VisualStyle::default());
    let q_uc = Rc::clone(actions);
    let d_uc = dispatcher.clone();
    let us_color_seg = SegmentedControl::new(
        us_color_options(lang),
        config.us_stocks.color_metric.index(),
    )
    .size(ControlSize::Xs)
    .mount_with(ctx, us_color_slot, move |idx| {
        q_uc.borrow_mut().push(UiAction::SetEquityColorMetric(
            EquityColorMetric::from_index(idx),
        ));
        d_uc.wake();
    });

    let us_layout_slot =
        ctx.mount_box(toolbar_left, slot_row_layout(false), VisualStyle::default());
    let q_ul = Rc::clone(actions);
    let d_ul = dispatcher.clone();
    let us_layout_seg = SegmentedControl::new(
        us_layout_options(lang),
        config.us_stocks.layout_mode.index(),
    )
    .size(ControlSize::Xs)
    .mount_with(ctx, us_layout_slot, move |idx| {
        q_ul.borrow_mut()
            .push(UiAction::SetEquityLayoutMode(EquityLayoutMode::from_index(
                idx,
            )));
        d_ul.wake();
    });

    let toolbar_right = ctx.mount_box(
        toolbar_row,
        LayoutStyle::default()
            .row()
            .flex_shrink(0.0)
            .align_center()
            .gap(sp.xs, px(0.0)),
        VisualStyle::default(),
    );

    let q_sc = Rc::clone(actions);
    let d_sc = dispatcher.clone();
    let q_ss = Rc::clone(actions);
    let d_ss = dispatcher.clone();
    let search_ph = lang.text("widget.market_heatmap.search_placeholder");
    let search_input = SearchInput::new("")
        .placeholder(search_ph.clone())
        .size(ControlSize::Xs)
        .width(px(WIDE_SEARCH_W_PX))
        .a11y_label(search_ph)
        .mount_with(
            ctx,
            toolbar_right,
            move |q| {
                q_sc.borrow_mut().push(UiAction::SetSearchQuery(q));
                d_sc.wake();
            },
            move |q| {
                q_ss.borrow_mut().push(UiAction::SetSearchQuery(q));
                d_ss.wake();
            },
        );

    let options_label = lang.text("widget.market_heatmap.options");
    let q_opt = Rc::clone(actions);
    let d_opt = dispatcher.clone();
    let options_btn = Button::icon(IconName::Sliders, options_label.clone())
        .inline_label(None)
        .tone(ButtonTone::Default)
        .size(ControlSize::Xs)
        .tabular(true)
        .tooltip(options_label)
        .mount_with(ctx, toolbar_right, move || {
            q_opt.borrow_mut().push(UiAction::ToggleOptionsPopover);
            d_opt.wake();
        });
    ctx.window
        .set_a11y_expanded(options_btn.root(), Some(false));

    let q_refresh = Rc::clone(actions);
    let d_refresh = dispatcher.clone();
    let refresh_btn = Button::icon(
        IconName::Refresh,
        lang.text("widget.market_heatmap.refresh_now"),
    )
    .inline_label(None)
    .tone(ButtonTone::Default)
    .size(ControlSize::Xs)
    .tabular(true)
    .tooltip(lang.text("widget.market_heatmap.refresh_tooltip"))
    .disabled(true)
    .mount_with(ctx, toolbar_right, move || {
        q_refresh.borrow_mut().push(UiAction::ManualRefresh);
        d_refresh.wake();
    });

    let stage = ctx.mount_box(
        body_root,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .flex_grow(1.0)
            .min_size(px(0.0), px(0.0))
            .padding(LogicalEdges::all(px(1.0)))
            .overflow_hidden(),
        VisualStyle::default(),
    );

    let stage_inner = ctx.mount_box(
        stage,
        LayoutStyle::default()
            .column()
            .fill()
            .min_size(px(0.0), px(0.0))
            .relative()
            .overflow_hidden(),
        VisualStyle::default(),
    );

    let q_stage = Rc::clone(actions);
    let d_stage = dispatcher.clone();
    ctx.window.on_layout_change(stage_inner, move |geom, _| {
        q_stage
            .borrow_mut()
            .push(UiAction::StageGeometryChanged(geom.world_rect));
        d_stage.wake();
    });

    let hovered_tile_cell: Rc<Cell<Option<usize>>> = Rc::new(Cell::new(None));
    let last_pointer_pos_cell: Rc<Cell<Option<LogicalPoint>>> = Rc::new(Cell::new(None));

    let q_hover = Rc::clone(actions);
    let d_hover = dispatcher.clone();
    let h_hover = Rc::clone(&hovered_tile_cell);
    let p_hover = Rc::clone(&last_pointer_pos_cell);
    let on_hover: TreemapHoverCallback = Rc::new(RefCell::new(move |idx: Option<usize>| {
        if h_hover.replace(idx) == idx {
            return;
        }
        if idx.is_none() {
            p_hover.set(None);
        }
        q_hover.borrow_mut().push(UiAction::HoverTile(idx));
        d_hover.wake();
    }));

    let q_click = Rc::clone(actions);
    let d_click = dispatcher.clone();
    let on_click: TreemapClickCallback = Rc::new(RefCell::new(move |idx: usize| {
        q_click.borrow_mut().push(UiAction::ClickTile(idx));
        d_click.wake();
    }));

    let q_ctx = Rc::clone(actions);
    let d_ctx = dispatcher.clone();
    let on_context_menu: TreemapContextMenuCallback =
        Rc::new(RefCell::new(move |idx: usize, pos: LogicalPoint| {
            q_ctx.borrow_mut().push(UiAction::ContextMenuTile(idx, pos));
            d_ctx.wake();
        }));

    let q_grp = Rc::clone(actions);
    let d_grp = dispatcher.clone();
    let on_group_click: TreemapGroupClickCallback = Rc::new(RefCell::new(move |g_idx: usize| {
        q_grp.borrow_mut().push(UiAction::ClickGroup(g_idx));
        d_grp.wake();
    }));

    let mut treemap_pool = TreemapPool::mount(
        ctx,
        stage_inner,
        TreemapCallbacks {
            on_hover: Some(on_hover),
            on_click: Some(on_click),
            on_context_menu: Some(on_context_menu),
            on_group_click: Some(on_group_click),
        },
    );
    treemap_pool.set_visible(ctx.window, false);
    let treemap_root = treemap_pool.root();

    let q_leave = Rc::clone(actions);
    let d_leave = dispatcher.clone();
    let h_leave = Rc::clone(&hovered_tile_cell);
    let p_leave = Rc::clone(&last_pointer_pos_cell);
    ctx.window
        .on_event(treemap_root, EventPhase::Target, move |ev, _| {
            if matches!(ev.event, RoutedEvent::PointerLeave) {
                let had_hover = h_leave.replace(None).is_some();
                let had_pos = p_leave.replace(None).is_some();
                if had_hover || had_pos {
                    q_leave.borrow_mut().push(UiAction::PointerLeave);
                    d_leave.wake();
                }
            }
            Propagation::Continue
        });

    let q_move = Rc::clone(actions);
    let d_move = dispatcher.clone();
    let h_move = Rc::clone(&hovered_tile_cell);
    let p_move = Rc::clone(&last_pointer_pos_cell);
    ctx.window
        .on_event(stage_inner, EventPhase::Capture, move |ev, _| {
            if let RoutedEvent::PointerMove { position, .. } = ev.event
                && h_move.get().is_some()
            {
                let moved_enough = p_move.get().is_none_or(|prev| {
                    (prev.x.0 - position.x.0).abs() > POINTER_MOVE_EPSILON_PX
                        || (prev.y.0 - position.y.0).abs() > POINTER_MOVE_EPSILON_PX
                });
                if moved_enough {
                    p_move.set(Some(position));
                    q_move.borrow_mut().push(UiAction::PointerMove(position));
                    d_move.wake();
                }
            }
            Propagation::Continue
        });

    let empty_wrap = ctx.mount_box(
        stage_inner,
        LayoutStyle::default().display_none(),
        VisualStyle::default(),
    );
    let empty_title_node = mount_empty_state_content(
        ctx,
        empty_wrap,
        lang.text("widget.market_heatmap.select_markets_prompt"),
    );

    let (_footer_root, footer_left, footer_right) = PaneFooter::new().mount(ctx, body_root);
    ctx.set_layout_style(
        footer_left,
        LayoutStyle::default()
            .row()
            .height_percent(1.0)
            .flex_grow(1.0)
            .min_width(px(0.0))
            .align_center()
            .gap(sp.sm, px(0.0))
            .overflow_hidden(),
    );
    ctx.set_layout_style(
        footer_right,
        LayoutStyle::default()
            .row()
            .height_percent(1.0)
            .align_center()
            .gap(sp.sm, px(0.0))
            .flex_shrink(0.0),
    );

    let breadth_group_layout = LayoutStyle::default()
        .row()
        .height_percent(1.0)
        .align_center()
        .gap(sp.xxs, px(0.0))
        .flex_shrink(0.0);

    let up_group = ctx.mount_box(
        footer_left,
        breadth_group_layout.clone(),
        VisualStyle::default(),
    );
    let up_icon = Icon::new(IconName::ArrowUp)
        .icon_size(IconSize::Xs)
        .color(p.market_up)
        .mount(ctx, up_group);
    ctx.window.set_pointer_transparent(up_icon, true);
    ctx.set_a11y_hidden(up_icon, true);
    let up_lbl = ctx.mount_text_styled(
        up_group,
        SmolStr::new_static("0"),
        footer_meta_style(&ctx.theme, p.market_up),
        LayoutStyle::default().flex_shrink(0.0),
    );

    let flat_group = ctx.mount_box(
        footer_left,
        breadth_group_layout.clone(),
        VisualStyle::default(),
    );
    let flat_icon = Icon::new(IconName::Minus)
        .icon_size(IconSize::Xs)
        .color(p.text_muted)
        .mount(ctx, flat_group);
    ctx.window.set_pointer_transparent(flat_icon, true);
    ctx.set_a11y_hidden(flat_icon, true);
    let flat_lbl = ctx.mount_text_styled(
        flat_group,
        SmolStr::new_static("0"),
        footer_meta_style(&ctx.theme, p.text_muted),
        LayoutStyle::default().flex_shrink(0.0),
    );

    let down_group = ctx.mount_box(footer_left, breadth_group_layout, VisualStyle::default());
    let down_icon = Icon::new(IconName::ArrowDown)
        .icon_size(IconSize::Xs)
        .color(p.market_down)
        .mount(ctx, down_group);
    ctx.window.set_pointer_transparent(down_icon, true);
    ctx.set_a11y_hidden(down_icon, true);
    let down_lbl = ctx.mount_text_styled(
        down_group,
        SmolStr::new_static("0"),
        footer_meta_style(&ctx.theme, p.market_down),
        LayoutStyle::default().flex_shrink(0.0),
    );

    let ratio_wrap = ctx.mount_box(
        footer_left,
        LayoutStyle::default()
            .row()
            .width(px(RATIO_BAR_WIDTH_PX))
            .height_percent(1.0)
            .align_center()
            .flex_shrink(0.0),
        VisualStyle::default(),
    );
    let ratio_bar = RatioBar::new(0.5)
        .height(px(4.0))
        .colors(p.market_up, p.market_down)
        .mount(ctx, ratio_wrap);

    let legend_wrap = ctx.mount_box(
        footer_right,
        legend_wrap_layout(true, sp.xs),
        VisualStyle::default(),
    );
    let legend_min_lbl = ctx.mount_text_styled(
        legend_wrap,
        SmolStr::new_static("-10%"),
        footer_compact_num_style(&ctx.theme, p.text_muted),
        LayoutStyle::default().flex_shrink(0.0),
    );
    let legend_bar = ctx.mount_box(
        legend_wrap,
        LayoutStyle::default()
            .row()
            .align_center()
            .flex_shrink(0.0)
            .overflow_hidden(),
        VisualStyle::default().with_radius(ctx.theme.radius.base),
    );
    let initial_resolver = HeatmapColorScale::MarketDelta.color_resolver(&ctx.theme);
    treemap_pool.set_resolver(Some(initial_resolver));
    let initial_stops = treemap_legend_stops(
        &initial_resolver,
        HeatmapColorScale::MarketDelta.scale_kind(),
    );
    let legend_swatches = std::array::from_fn(|i| {
        let swatch = ctx.mount_box(
            legend_bar,
            LayoutStyle::default()
                .size(px(LEGEND_SWATCH_W_PX), px(LEGEND_SWATCH_H_PX))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(initial_stops[i].1),
        );
        ctx.window.set_pointer_transparent(swatch, true);
        ctx.set_a11y_hidden(swatch, true);
        swatch
    });
    let legend_max_lbl = ctx.mount_text_styled(
        legend_wrap,
        SmolStr::new_static("+10%"),
        footer_compact_num_style(&ctx.theme, p.text_muted),
        LayoutStyle::default().flex_shrink(0.0),
    );

    let session_badge_slot = ctx.mount_box(
        footer_right,
        footer_slot_layout(false),
        VisualStyle::default(),
    );
    let session_badge = Badge::new("")
        .tone(BadgeTone::Neutral)
        .tabular(true)
        .mount(ctx, session_badge_slot);

    BodyHandles {
        body_root,
        toolbar_root,
        spot_venue_slot,
        spot_venue_select,
        perp_venue_slot,
        perp_venue_select,
        perp_size_slot,
        perp_size_seg,
        perp_color_slot,
        perp_color_seg,
        us_back_slot,
        us_back_btn,
        us_universe_slot,
        us_universe_select,
        us_size_slot,
        us_size_seg,
        us_color_slot,
        us_color_seg,
        us_layout_slot,
        us_layout_seg,
        search_input,
        options_btn,
        refresh_btn,
        options_popover: None,
        context_menu: None,
        stage,
        stage_inner,
        treemap_pool,
        empty_wrap,
        empty_title_node,
        empty_kind: EmptyStateKind::Hidden,
        treemap_visible: false,
        treemap_items: Vec::new(),
        treemap_groups: Vec::new(),
        cached_scene_version: 0,
        cached_locale: lang.current(),
        cached_spot_venues: spot_venues.to_vec(),
        cached_perp_venues: perp_venues.to_vec(),
        last_venue_w: WIDE_VENUE_SELECT_W_PX,
        last_search_w: WIDE_SEARCH_W_PX,
        last_active_sector: None,
        up_icon,
        flat_icon,
        down_icon,
        up_lbl,
        flat_lbl,
        down_lbl,
        ratio_bar,
        legend_wrap,
        legend_min_lbl,
        legend_max_lbl,
        legend_swatches,
        session_badge_slot,
        session_badge,
        last_up_txt: SmolStr::new_static("0"),
        last_flat_txt: SmolStr::new_static("0"),
        last_down_txt: SmolStr::new_static("0"),
        last_legend_min: SmolStr::new_static("-10%"),
        last_legend_max: SmolStr::new_static("+10%"),
        last_legend_scale: Some(HeatmapColorScale::MarketDelta),
        last_legend_visible: true,
        last_session_visible: false,
        last_session_kind: None,
        hovered_tile_cell,
        last_pointer_pos_cell,
    }
}

pub fn dismiss_options_popover(
    window: &mut Window,
    theme: &Theme,
    handles: &mut BodyHandles,
    config: &MarketHeatmapConfig,
    body_width: f32,
) {
    if let Some(mut state) = handles.options_popover.take() {
        for sel in &mut state.nested_selects {
            sel.close(window);
        }
        state.handle.dismiss(window);
    }
    window.set_a11y_expanded(handles.options_btn.root(), Some(false));
    let count = count_active_option_overrides(config, body_width);
    handles.options_btn.set_active(window, count > 0, theme);
}

pub fn handle_options_popover_dismissed(
    window: &mut Window,
    theme: &Theme,
    handles: &mut BodyHandles,
    config: &MarketHeatmapConfig,
    body_width: f32,
) {
    if let Some(mut state) = handles.options_popover.take() {
        for sel in &mut state.nested_selects {
            sel.close(window);
        }
    }
    window.set_a11y_expanded(handles.options_btn.root(), Some(false));
    let count = count_active_option_overrides(config, body_width);
    handles.options_btn.set_active(window, count > 0, theme);
}

pub fn toggle_options_popover(
    ctx: &mut UiContext<'_>,
    handles: &mut BodyHandles,
    config: &MarketHeatmapConfig,
    body_width: f32,
    actions: &UiActionQueue,
    dispatcher: &Dispatcher,
    lang: &LanguageState,
) {
    if handles.options_popover.is_some() {
        dismiss_options_popover(ctx.window, &ctx.theme, handles, config, body_width);
        return;
    }

    let q_dis = Rc::clone(actions);
    let d_dis = dispatcher.clone();
    let on_dismiss: PopupDismissHandler = Box::new(move |_pid, _win| {
        q_dis.borrow_mut().push(UiAction::OptionsPopoverDismissed);
        d_dis.wake();
    });

    let sp = ctx.theme.spacing;
    let p = ctx.theme.palette;
    let mut nested_selects: Vec<SelectHandle> = Vec::new();
    let mut stablecoins_switch: Option<SwitchHandle> = None;
    let mut majors_switch: Option<SwitchHandle> = None;
    let active_tab = config.active_tab;
    let show_perp_size_overflow = active_tab == MarketHeatmapTab::Perps
        && body_width > 1.0
        && body_width < PERP_SIZE_SEG_BREAKPOINT_PX;
    let show_perp_color_overflow = active_tab == MarketHeatmapTab::Perps
        && body_width > 1.0
        && body_width < PERP_COLOR_SEG_BREAKPOINT_PX;
    let show_us_size_overflow = active_tab == MarketHeatmapTab::UsStocks
        && body_width > 1.0
        && body_width < US_SIZE_SEG_BREAKPOINT_PX;
    let show_us_color_overflow = active_tab == MarketHeatmapTab::UsStocks
        && body_width > 1.0
        && body_width < US_COLOR_SEG_BREAKPOINT_PX;
    let show_us_layout_overflow = active_tab == MarketHeatmapTab::UsStocks
        && body_width > 1.0
        && body_width < US_LAYOUT_SEG_BREAKPOINT_PX;
    let has_overflow = show_perp_size_overflow
        || show_perp_color_overflow
        || show_us_size_overflow
        || show_us_color_overflow
        || show_us_layout_overflow;

    let anchor = handles.options_btn.root();
    let handle = Popover::new()
        .side(PopupSide::Bottom)
        .align(PopupAlign::End)
        .width(px(OPTIONS_POPOVER_WIDTH_PX))
        .a11y_label(lang.text("widget.market_heatmap.options"))
        .open_anchored(
            ctx,
            anchor,
            |c, panel| {
                if has_overflow {
                    c.mount_text(
                        panel,
                        lang.text("widget.market_heatmap.section_metrics"),
                        TextRole::SectionTitle,
                        p.text_primary,
                        LayoutStyle::default(),
                    );
                    if show_perp_size_overflow {
                        let opts: Vec<SelectOption> = PerpSizeMetric::ALL
                            .iter()
                            .map(|m| SelectOption::new(m.id(), lang.text(m.i18n_key())))
                            .collect();
                        let q = Rc::clone(actions);
                        let d = dispatcher.clone();
                        let (_, sel) =
                            SettingRow::new(lang.text("widget.market_heatmap.size_metric"))
                                .control_width(px(POPOVER_SELECT_WIDTH_PX))
                                .mount_with(c, panel, |c2, slot| {
                                    Select::new(opts, Some(config.perps.size_metric.index()))
                                        .size(ControlSize::Xs)
                                        .width(px(POPOVER_SELECT_WIDTH_PX))
                                        .popup_min_width(px(POPOVER_SELECT_POPUP_MIN_WIDTH_PX))
                                        .mount_with(c2, slot, move |idx| {
                                            q.borrow_mut().push(UiAction::SetPerpSizeMetric(
                                                PerpSizeMetric::from_index(idx),
                                            ));
                                            d.wake();
                                        })
                                });
                        nested_selects.push(sel);
                    }
                    if show_perp_color_overflow {
                        let opts: Vec<SelectOption> = PerpColorMetric::ALL
                            .iter()
                            .map(|m| SelectOption::new(m.id(), lang.text(m.i18n_key())))
                            .collect();
                        let q = Rc::clone(actions);
                        let d = dispatcher.clone();
                        let (_, sel) =
                            SettingRow::new(lang.text("widget.market_heatmap.color_metric"))
                                .control_width(px(POPOVER_SELECT_WIDTH_PX))
                                .mount_with(c, panel, |c2, slot| {
                                    Select::new(opts, Some(config.perps.color_metric.index()))
                                        .size(ControlSize::Xs)
                                        .width(px(POPOVER_SELECT_WIDTH_PX))
                                        .popup_min_width(px(POPOVER_SELECT_POPUP_MIN_WIDTH_PX))
                                        .mount_with(c2, slot, move |idx| {
                                            q.borrow_mut().push(UiAction::SetPerpColorMetric(
                                                PerpColorMetric::from_index(idx),
                                            ));
                                            d.wake();
                                        })
                                });
                        nested_selects.push(sel);
                    }
                    if show_us_size_overflow {
                        let opts: Vec<SelectOption> = EquitySizeMetric::ALL
                            .iter()
                            .map(|m| SelectOption::new(m.id(), lang.text(m.i18n_key())))
                            .collect();
                        let q = Rc::clone(actions);
                        let d = dispatcher.clone();
                        let (_, sel) =
                            SettingRow::new(lang.text("widget.market_heatmap.size_metric"))
                                .control_width(px(POPOVER_SELECT_WIDTH_PX))
                                .mount_with(c, panel, |c2, slot| {
                                    Select::new(opts, Some(config.us_stocks.size_metric.index()))
                                        .size(ControlSize::Xs)
                                        .width(px(POPOVER_SELECT_WIDTH_PX))
                                        .popup_min_width(px(POPOVER_SELECT_POPUP_MIN_WIDTH_PX))
                                        .mount_with(c2, slot, move |idx| {
                                            q.borrow_mut().push(UiAction::SetEquitySizeMetric(
                                                EquitySizeMetric::from_index(idx),
                                            ));
                                            d.wake();
                                        })
                                });
                        nested_selects.push(sel);
                    }
                    if show_us_color_overflow {
                        let opts: Vec<SelectOption> = EquityColorMetric::ALL
                            .iter()
                            .map(|m| SelectOption::new(m.id(), lang.text(m.i18n_key())))
                            .collect();
                        let q = Rc::clone(actions);
                        let d = dispatcher.clone();
                        let (_, sel) =
                            SettingRow::new(lang.text("widget.market_heatmap.color_metric"))
                                .control_width(px(POPOVER_SELECT_WIDTH_PX))
                                .mount_with(c, panel, |c2, slot| {
                                    Select::new(opts, Some(config.us_stocks.color_metric.index()))
                                        .size(ControlSize::Xs)
                                        .width(px(POPOVER_SELECT_WIDTH_PX))
                                        .popup_min_width(px(POPOVER_SELECT_POPUP_MIN_WIDTH_PX))
                                        .mount_with(c2, slot, move |idx| {
                                            q.borrow_mut().push(UiAction::SetEquityColorMetric(
                                                EquityColorMetric::from_index(idx),
                                            ));
                                            d.wake();
                                        })
                                });
                        nested_selects.push(sel);
                    }
                    if show_us_layout_overflow {
                        let opts: Vec<SelectOption> = EquityLayoutMode::ALL
                            .iter()
                            .map(|m| SelectOption::new(m.id(), lang.text(m.i18n_key())))
                            .collect();
                        let q = Rc::clone(actions);
                        let d = dispatcher.clone();
                        let (_, sel) =
                            SettingRow::new(lang.text("widget.market_heatmap.layout_mode"))
                                .control_width(px(POPOVER_SELECT_WIDTH_PX))
                                .mount_with(c, panel, |c2, slot| {
                                    Select::new(opts, Some(config.us_stocks.layout_mode.index()))
                                        .size(ControlSize::Xs)
                                        .width(px(POPOVER_SELECT_WIDTH_PX))
                                        .popup_min_width(px(POPOVER_SELECT_POPUP_MIN_WIDTH_PX))
                                        .mount_with(c2, slot, move |idx| {
                                            q.borrow_mut().push(UiAction::SetEquityLayoutMode(
                                                EquityLayoutMode::from_index(idx),
                                            ));
                                            d.wake();
                                        })
                                });
                        nested_selects.push(sel);
                    }
                    Separator::horizontal().margin(sp.xxs).mount(c, panel);
                }

                c.mount_text(
                    panel,
                    lang.text("widget.market_heatmap.section_display"),
                    TextRole::SectionTitle,
                    p.text_primary,
                    LayoutStyle::default(),
                );

                let scale_opts: Vec<SelectOption> = AreaScaleMode::ALL
                    .iter()
                    .map(|m| SelectOption::new(m.id(), lang.text(m.i18n_key())))
                    .collect();
                let q_sc = Rc::clone(actions);
                let d_sc = dispatcher.clone();
                let (_, scale_sel) = SettingRow::new(lang.text("widget.market_heatmap.area_scale"))
                    .control_width(px(POPOVER_SELECT_WIDTH_PX))
                    .mount_with(c, panel, |c2, slot| {
                        Select::new(scale_opts, Some(config.area_scale.index()))
                            .size(ControlSize::Xs)
                            .width(px(POPOVER_SELECT_WIDTH_PX))
                            .popup_min_width(px(POPOVER_SELECT_POPUP_MIN_WIDTH_PX))
                            .mount_with(c2, slot, move |idx| {
                                q_sc.borrow_mut()
                                    .push(UiAction::SetAreaScale(AreaScaleMode::from_index(idx)));
                                d_sc.wake();
                            })
                    });
                nested_selects.push(scale_sel);

                let limit_opts: Vec<SelectOption> = TileLimit::ALL
                    .iter()
                    .map(|m| SelectOption::new(m.id(), lang.text(m.i18n_key())))
                    .collect();
                let q_lim = Rc::clone(actions);
                let d_lim = dispatcher.clone();
                let (_, limit_sel) = SettingRow::new(lang.text("widget.market_heatmap.tile_limit"))
                    .control_width(px(POPOVER_SELECT_WIDTH_PX))
                    .mount_with(c, panel, |c2, slot| {
                        Select::new(limit_opts, Some(config.tile_limit.index()))
                            .size(ControlSize::Xs)
                            .width(px(POPOVER_SELECT_WIDTH_PX))
                            .popup_min_width(px(POPOVER_SELECT_POPUP_MIN_WIDTH_PX))
                            .mount_with(c2, slot, move |idx| {
                                q_lim
                                    .borrow_mut()
                                    .push(UiAction::SetTileLimit(TileLimit::from_index(idx)));
                                d_lim.wake();
                            })
                    });
                nested_selects.push(limit_sel);

                let cad_opts: Vec<SelectOption> = RefreshCadence::ALL
                    .iter()
                    .map(|m| SelectOption::new(m.id(), lang.text(m.i18n_key())))
                    .collect();
                let q_cad = Rc::clone(actions);
                let d_cad = dispatcher.clone();
                let (_, cad_sel) =
                    SettingRow::new(lang.text("widget.market_heatmap.refresh_interval"))
                        .control_width(px(POPOVER_SELECT_WIDTH_PX))
                        .mount_with(c, panel, |c2, slot| {
                            Select::new(cad_opts, Some(config.refresh_cadence.index()))
                                .size(ControlSize::Xs)
                                .width(px(POPOVER_SELECT_WIDTH_PX))
                                .popup_min_width(px(POPOVER_SELECT_POPUP_MIN_WIDTH_PX))
                                .mount_with(c2, slot, move |idx| {
                                    q_cad.borrow_mut().push(UiAction::SetRefreshCadence(
                                        RefreshCadence::from_index(idx),
                                    ));
                                    d_cad.wake();
                                })
                        });
                nested_selects.push(cad_sel);

                if matches!(active_tab, MarketHeatmapTab::Spot | MarketHeatmapTab::Perps) {
                    Separator::horizontal().margin(sp.xxs).mount(c, panel);
                    c.mount_text(
                        panel,
                        lang.text("widget.market_heatmap.section_filters"),
                        TextRole::SectionTitle,
                        p.text_primary,
                        LayoutStyle::default(),
                    );
                    let (ex_stable, ex_majors) = match active_tab {
                        MarketHeatmapTab::Spot => {
                            (config.spot.exclude_stablecoins, config.spot.exclude_majors)
                        }
                        MarketHeatmapTab::Perps => (
                            config.perps.exclude_stablecoins,
                            config.perps.exclude_majors,
                        ),
                        MarketHeatmapTab::UsStocks => (true, false),
                    };

                    let stable_lbl = lang.text("widget.market_heatmap.exclude_stablecoins");
                    let q_st = Rc::clone(actions);
                    let d_st = dispatcher.clone();
                    let (_, sw_st) =
                        SettingRow::new(stable_lbl.clone()).mount_with(c, panel, |c2, slot| {
                            let sw = Switch::new(ex_stable).size(ControlSize::Sm).mount_with(
                                c2,
                                slot,
                                move || {
                                    q_st.borrow_mut().push(UiAction::ToggleExcludeStablecoins);
                                    d_st.wake();
                                },
                            );
                            c2.window.set_a11y_label(sw.root(), stable_lbl);
                            sw
                        });
                    stablecoins_switch = Some(sw_st);

                    let majors_lbl = lang.text("widget.market_heatmap.exclude_majors");
                    let q_mj = Rc::clone(actions);
                    let d_mj = dispatcher.clone();
                    let (_, sw_mj) =
                        SettingRow::new(majors_lbl.clone()).mount_with(c, panel, |c2, slot| {
                            let sw = Switch::new(ex_majors).size(ControlSize::Sm).mount_with(
                                c2,
                                slot,
                                move || {
                                    q_mj.borrow_mut().push(UiAction::ToggleExcludeMajors);
                                    d_mj.wake();
                                },
                            );
                            c2.window.set_a11y_label(sw.root(), majors_lbl);
                            sw
                        });
                    majors_switch = Some(sw_mj);
                }
            },
            Some(on_dismiss),
        );

    handles.options_popover = Some(OptionsPopoverState {
        handle,
        nested_selects,
        stablecoins_switch,
        majors_switch,
    });
    ctx.window
        .set_a11y_expanded(handles.options_btn.root(), Some(true));
    handles.options_btn.set_active(ctx.window, true, &ctx.theme);
}

pub fn close_context_menu(window: &mut Window, handles: &mut BodyHandles) {
    if let Some(menu) = handles.context_menu.take() {
        menu.close(window);
    }
}

pub fn open_tile_context_menu(
    ctx: &mut UiContext<'_>,
    handles: &mut BodyHandles,
    tile: &HeatmapTile,
    config: &MarketHeatmapConfig,
    active_sector: Option<UsGroupId>,
    position: LogicalPoint,
    actions: &UiActionQueue,
    dispatcher: &Dispatcher,
    lang: &LanguageState,
) {
    close_context_menu(ctx.window, handles);

    let mut entries: Vec<MenuEntry> = Vec::new();
    let mut mapped: Vec<(SmolStr, ContextMenuAction)> = Vec::new();
    fn push_ctx_item(
        entries: &mut Vec<MenuEntry>,
        mapped: &mut Vec<(SmolStr, ContextMenuAction)>,
        label: SmolStr,
        icon: IconName,
        action: ContextMenuAction,
    ) {
        let id = format_smolstr!("mhm_ctx_{}", mapped.len());
        entries.push(MenuEntry::Item(MenuItem::new(id.clone(), label).icon(icon)));
        mapped.push((id, action));
    }

    let tr = lang.translate();
    match &tile.payload {
        TilePayload::Spot(spot) => {
            for vb in &spot.venues {
                let venue_name = venue_display_name(vb.venue, lang);
                if let Some(ref key) = vb.usdt_listing {
                    let pair = format_smolstr!("{}/USDT", spot.base);
                    let label = t!(
                        tr,
                        "widget.market_heatmap.ctx_link_pair",
                        venue = venue_name.as_str(),
                        pair = pair.as_str(),
                    );
                    push_ctx_item(
                        &mut entries,
                        &mut mapped,
                        label,
                        venue_brand_icon(vb.venue),
                        ContextMenuAction::LinkListing(key.clone()),
                    );
                }
                if let Some(ref key) = vb.usdc_listing {
                    let pair = format_smolstr!("{}/USDC", spot.base);
                    let label = t!(
                        tr,
                        "widget.market_heatmap.ctx_link_pair",
                        venue = venue_name.as_str(),
                        pair = pair.as_str(),
                    );
                    push_ctx_item(
                        &mut entries,
                        &mut mapped,
                        label,
                        venue_brand_icon(vb.venue),
                        ContextMenuAction::LinkListing(key.clone()),
                    );
                }
            }
        }
        TilePayload::Perp(perp) => {
            for vb in &perp.venues {
                if let Some(ref key) = vb.listing {
                    let venue_name = venue_display_name(vb.venue, lang);
                    let label = t!(
                        tr,
                        "widget.market_heatmap.ctx_link_pair",
                        venue = venue_name.as_str(),
                        pair = key.symbol.as_str(),
                    );
                    push_ctx_item(
                        &mut entries,
                        &mut mapped,
                        label,
                        venue_brand_icon(vb.venue),
                        ContextMenuAction::LinkListing(key.clone()),
                    );
                }
            }
        }
        TilePayload::Equity(eq) => {
            let link_label = t!(
                tr,
                "widget.market_heatmap.ctx_link_symbol",
                symbol = eq.symbol.as_str(),
            );
            push_ctx_item(
                &mut entries,
                &mut mapped,
                link_label,
                IconName::BrandLongbridge,
                ContextMenuAction::LinkListing(tile.primary_listing.clone()),
            );
            if config.us_stocks.layout_mode == EquityLayoutMode::Sector && active_sector.is_none() {
                let sector_name = lang.text(eq.group.i18n_key());
                let focus_label = t!(
                    tr,
                    "widget.market_heatmap.ctx_focus_sector",
                    sector = sector_name.as_str(),
                );
                push_ctx_item(
                    &mut entries,
                    &mut mapped,
                    focus_label,
                    IconName::Layers,
                    ContextMenuAction::FocusSector(eq.group),
                );
            } else if active_sector.is_some() {
                push_ctx_item(
                    &mut entries,
                    &mut mapped,
                    lang.text("widget.market_heatmap.ctx_show_all_sectors"),
                    IconName::ArrowLeft,
                    ContextMenuAction::ClearSector,
                );
            }
        }
    }

    if !entries.is_empty() {
        entries.push(MenuEntry::Divider);
    }
    let copy_label = t!(
        tr,
        "widget.market_heatmap.ctx_copy_symbol",
        symbol = tile.symbol.as_str(),
    );
    push_ctx_item(
        &mut entries,
        &mut mapped,
        copy_label,
        IconName::Copy,
        ContextMenuAction::CopySymbol(tile.symbol.clone()),
    );

    let q_act = Rc::clone(actions);
    let d_act = dispatcher.clone();
    let handle =
        ContextMenu::new(entries)
            .min_width(px(196.0))
            .open_at(ctx, position, move |chosen_id| {
                if let Some((_, act)) = mapped.iter().find(|(id, _)| id == &chosen_id) {
                    q_act
                        .borrow_mut()
                        .push(UiAction::ExecuteContextAction(act.clone()));
                    d_act.wake();
                }
            });
    handles.context_menu = Some(handle);
}

pub fn sync_search_visuals(
    ctx: &mut UiContext<'_>,
    handles: &mut BodyHandles,
    scene: &HeatmapSceneData,
    search_query: &str,
    hovered: Option<usize>,
) {
    let query_lower = search_query.trim().to_ascii_lowercase();
    let has_query = !query_lower.is_empty();
    for (item, tile) in handles.treemap_items.iter_mut().zip(scene.tiles.iter()) {
        if has_query {
            let matched = matches_search_query(tile, &query_lower);
            item.highlighted = matched;
            item.dimmed = !matched;
        } else {
            item.highlighted = false;
            item.dimmed = false;
        }
    }
    if handles.treemap_visible {
        handles.treemap_pool.sync_visual_states(
            ctx.window,
            &ctx.theme,
            &handles.treemap_items,
            hovered,
        );
    }
}

pub fn refresh_body_theme_or_locale(
    ctx: &mut UiContext<'_>,
    handles: &mut BodyHandles,
    state: &BodySyncState<'_>,
) {
    let options_lbl = state.lang.text("widget.market_heatmap.options");
    ctx.window
        .set_a11y_label(handles.options_btn.root(), options_lbl.clone());
    ctx.set_tooltip_content(
        handles.options_btn.root(),
        ui::tooltip::TooltipContent::plain(options_lbl),
    );

    let theme = &ctx.theme;
    let p = theme.palette;

    let perp_size_labels: Vec<SmolStr> = PerpSizeMetric::ALL
        .iter()
        .map(|m| state.lang.text(m.i18n_key()))
        .collect();
    handles
        .perp_size_seg
        .set_labels(ctx.window, &perp_size_labels);
    handles.perp_size_seg.sync_theme(ctx.window, theme);
    let perp_color_labels: Vec<SmolStr> = PerpColorMetric::ALL
        .iter()
        .map(|m| state.lang.text(m.i18n_key()))
        .collect();
    handles
        .perp_color_seg
        .set_labels(ctx.window, &perp_color_labels);
    handles.perp_color_seg.sync_theme(ctx.window, theme);
    let us_size_labels: Vec<SmolStr> = EquitySizeMetric::ALL
        .iter()
        .map(|m| state.lang.text(m.i18n_key()))
        .collect();
    handles.us_size_seg.set_labels(ctx.window, &us_size_labels);
    handles.us_size_seg.sync_theme(ctx.window, theme);
    let us_color_labels: Vec<SmolStr> = EquityColorMetric::ALL
        .iter()
        .map(|m| state.lang.text(m.i18n_key()))
        .collect();
    handles
        .us_color_seg
        .set_labels(ctx.window, &us_color_labels);
    handles.us_color_seg.sync_theme(ctx.window, theme);
    let us_layout_labels: Vec<SmolStr> = EquityLayoutMode::ALL
        .iter()
        .map(|m| state.lang.text(m.i18n_key()))
        .collect();
    handles
        .us_layout_seg
        .set_labels(ctx.window, &us_layout_labels);
    handles.us_layout_seg.sync_theme(ctx.window, theme);
    handles.us_back_btn.sync_theme(ctx.window, theme);
    handles.options_btn.sync_theme(ctx.window, theme);
    let refresh_a11y = state.lang.text("widget.market_heatmap.refresh_now");
    ctx.window
        .set_a11y_label(handles.refresh_btn.root(), refresh_a11y);
    handles.refresh_btn.sync_theme(ctx.window, theme);
    let refresh_tip = refresh_tooltip_text(state.countdown_text, state.refresh_paused, state.lang);
    ctx.window
        .set_tooltip(handles.refresh_btn.root(), Some(refresh_tip));

    let search_ph = state.lang.text("widget.market_heatmap.search_placeholder");
    handles
        .search_input
        .set_placeholder(ctx.window, search_ph.as_str(), theme);
    ctx.window
        .set_a11y_label(handles.search_input.root(), search_ph);

    let spot_indices = selected_indices_for(state.spot_venues, state.effective_spot_venues);
    handles.spot_venue_select.set_options(
        ctx.window,
        build_venue_options(state.spot_venues, state.lang),
        spot_indices,
        theme,
    );
    handles.cached_spot_venues.clear();
    handles
        .cached_spot_venues
        .extend_from_slice(state.spot_venues);

    let perp_indices = selected_indices_for(state.perp_venues, state.effective_perp_venues);
    handles.perp_venue_select.set_options(
        ctx.window,
        build_venue_options(state.perp_venues, state.lang),
        perp_indices,
        theme,
    );
    handles.cached_perp_venues.clear();
    handles
        .cached_perp_venues
        .extend_from_slice(state.perp_venues);

    let uni_idx = match state.config.us_stocks.universe {
        UsUniverseKind::Sp500 => 0,
        UsUniverseKind::Nasdaq100 => 1,
        UsUniverseKind::TopEtfs => 2,
    };
    handles.us_universe_select.set_options(
        ctx.window,
        us_universe_options(state.lang),
        Some(uni_idx),
        theme,
    );

    handles
        .ratio_bar
        .set_colors(ctx.window, p.market_up, p.market_down);

    Icon::new(IconName::ArrowUp)
        .icon_size(IconSize::Xs)
        .color(p.market_up)
        .update_node(ctx.window, handles.up_icon, p.market_up);
    Icon::new(IconName::Minus)
        .icon_size(IconSize::Xs)
        .color(p.text_muted)
        .update_node(ctx.window, handles.flat_icon, p.text_muted);
    Icon::new(IconName::ArrowDown)
        .icon_size(IconSize::Xs)
        .color(p.market_down)
        .update_node(ctx.window, handles.down_icon, p.market_down);

    ctx.window.set_text_content(
        handles.up_lbl,
        ui::text::shaper::TextContent::styled(
            handles.last_up_txt.clone(),
            footer_meta_style(theme, p.market_up),
        ),
    );
    ctx.window.set_text_content(
        handles.flat_lbl,
        ui::text::shaper::TextContent::styled(
            handles.last_flat_txt.clone(),
            footer_meta_style(theme, p.text_muted),
        ),
    );
    ctx.window.set_text_content(
        handles.down_lbl,
        ui::text::shaper::TextContent::styled(
            handles.last_down_txt.clone(),
            footer_meta_style(theme, p.market_down),
        ),
    );
    ctx.window.set_text_content(
        handles.legend_min_lbl,
        ui::text::shaper::TextContent::styled(
            handles.last_legend_min.clone(),
            footer_compact_num_style(theme, p.text_muted),
        ),
    );
    ctx.window.set_text_content(
        handles.legend_max_lbl,
        ui::text::shaper::TextContent::styled(
            handles.last_legend_max.clone(),
            footer_compact_num_style(theme, p.text_muted),
        ),
    );
    handles.last_legend_scale = None;
    handles.last_session_kind = None;
    handles.last_active_sector = None;
    handles.cached_scene_version = 0;
    handles
        .treemap_pool
        .set_resolver(Some(state.scene.color_scale.color_resolver(theme)));

    let title = match handles.empty_kind {
        EmptyStateKind::SelectMarkets | EmptyStateKind::Hidden => state
            .lang
            .text("widget.market_heatmap.select_markets_prompt"),
        EmptyStateKind::NoData => state.lang.text("common.no_data"),
    };
    handles.empty_title_node = mount_empty_state_content(ctx, handles.empty_wrap, title);
}

pub fn sync_body(ctx: &mut UiContext<'_>, handles: &mut BodyHandles, state: &BodySyncState<'_>) {
    let locale = state.lang.current();
    let locale_changed = handles.cached_locale != locale;
    let tab = state.config.active_tab;
    let body_w = state.body_width;
    let is_narrow = body_w > 1.0 && body_w < NARROW_TOOLBAR_WIDTH_PX;

    let want_venue_w = if is_narrow {
        NARROW_VENUE_SELECT_W_PX
    } else {
        WIDE_VENUE_SELECT_W_PX
    };
    if (handles.last_venue_w - want_venue_w).abs() > 0.5 {
        for root in [
            handles.spot_venue_select.root(),
            handles.perp_venue_select.root(),
        ] {
            if let Some(mut layout) = ctx.window.layout_style(root) {
                layout = layout.width(px(want_venue_w));
                let _ = ctx.window.set_layout_style(root, layout);
            }
        }
        handles.last_venue_w = want_venue_w;
    }

    let want_search_w = if is_narrow {
        NARROW_SEARCH_W_PX
    } else {
        WIDE_SEARCH_W_PX
    };
    if (handles.last_search_w - want_search_w).abs() > 0.5
        && let Some(mut layout) = ctx.window.layout_style(handles.search_input.root())
    {
        layout = layout.width(px(want_search_w));
        let _ = ctx
            .window
            .set_layout_style(handles.search_input.root(), layout);
        handles.last_search_w = want_search_w;
    }

    let spot_indices = selected_indices_for(state.spot_venues, state.effective_spot_venues);
    if handles.cached_spot_venues != state.spot_venues || locale_changed {
        handles.spot_venue_select.set_options(
            ctx.window,
            build_venue_options(state.spot_venues, state.lang),
            spot_indices,
            &ctx.theme,
        );
        handles.cached_spot_venues.clear();
        handles
            .cached_spot_venues
            .extend_from_slice(state.spot_venues);
    } else if handles.spot_venue_select.selected() != spot_indices {
        handles
            .spot_venue_select
            .set_selected(ctx.window, spot_indices, &ctx.theme);
    }

    let perp_indices = selected_indices_for(state.perp_venues, state.effective_perp_venues);
    if handles.cached_perp_venues != state.perp_venues || locale_changed {
        handles.perp_venue_select.set_options(
            ctx.window,
            build_venue_options(state.perp_venues, state.lang),
            perp_indices,
            &ctx.theme,
        );
        handles.cached_perp_venues.clear();
        handles
            .cached_perp_venues
            .extend_from_slice(state.perp_venues);
    } else if handles.perp_venue_select.selected() != perp_indices {
        handles
            .perp_venue_select
            .set_selected(ctx.window, perp_indices, &ctx.theme);
    }

    let show_spot_venue = tab == MarketHeatmapTab::Spot;
    let show_perp_venue = tab == MarketHeatmapTab::Perps;
    let show_perp_size =
        tab == MarketHeatmapTab::Perps && (body_w <= 1.0 || body_w >= PERP_SIZE_SEG_BREAKPOINT_PX);
    let show_perp_color =
        tab == MarketHeatmapTab::Perps && (body_w <= 1.0 || body_w >= PERP_COLOR_SEG_BREAKPOINT_PX);
    let show_us_back = tab == MarketHeatmapTab::UsStocks && state.active_sector.is_some();
    let show_us_universe = tab == MarketHeatmapTab::UsStocks && !(show_us_back && is_narrow);
    let show_us_size =
        tab == MarketHeatmapTab::UsStocks && (body_w <= 1.0 || body_w >= US_SIZE_SEG_BREAKPOINT_PX);
    let show_us_color = tab == MarketHeatmapTab::UsStocks
        && (body_w <= 1.0 || body_w >= US_COLOR_SEG_BREAKPOINT_PX);
    let show_us_layout = tab == MarketHeatmapTab::UsStocks
        && (body_w <= 1.0 || body_w >= US_LAYOUT_SEG_BREAKPOINT_PX);

    let _ = ctx
        .window
        .set_layout_style(handles.spot_venue_slot, slot_row_layout(show_spot_venue));
    let _ = ctx
        .window
        .set_layout_style(handles.perp_venue_slot, slot_row_layout(show_perp_venue));
    let _ = ctx
        .window
        .set_layout_style(handles.perp_size_slot, slot_row_layout(show_perp_size));
    let _ = ctx
        .window
        .set_layout_style(handles.perp_color_slot, slot_row_layout(show_perp_color));
    let _ = ctx
        .window
        .set_layout_style(handles.us_back_slot, slot_row_layout(show_us_back));
    let _ = ctx
        .window
        .set_layout_style(handles.us_universe_slot, slot_row_layout(show_us_universe));
    let _ = ctx
        .window
        .set_layout_style(handles.us_size_slot, slot_row_layout(show_us_size));
    let _ = ctx
        .window
        .set_layout_style(handles.us_color_slot, slot_row_layout(show_us_color));
    let _ = ctx
        .window
        .set_layout_style(handles.us_layout_slot, slot_row_layout(show_us_layout));

    handles.perp_size_seg.set_selected(
        ctx.window,
        state.config.perps.size_metric.index(),
        &ctx.theme,
    );
    handles.perp_color_seg.set_selected(
        ctx.window,
        state.config.perps.color_metric.index(),
        &ctx.theme,
    );
    let uni_idx = match state.config.us_stocks.universe {
        UsUniverseKind::Sp500 => 0,
        UsUniverseKind::Nasdaq100 => 1,
        UsUniverseKind::TopEtfs => 2,
    };
    handles
        .us_universe_select
        .set_selected(ctx.window, Some(uni_idx), &ctx.theme);
    handles.us_size_seg.set_selected(
        ctx.window,
        state.config.us_stocks.size_metric.index(),
        &ctx.theme,
    );
    handles.us_color_seg.set_selected(
        ctx.window,
        state.config.us_stocks.color_metric.index(),
        &ctx.theme,
    );
    handles.us_layout_seg.set_selected(
        ctx.window,
        state.config.us_stocks.layout_mode.index(),
        &ctx.theme,
    );

    if handles.last_active_sector != state.active_sector || locale_changed {
        handles.last_active_sector = state.active_sector;
        if let Some(sector) = state.active_sector {
            let label = format_smolstr!(
                "{} / {}",
                state.lang.text("widget.market_heatmap.all_sectors"),
                state.lang.text(sector.i18n_key()),
            );
            handles.us_back_btn.set_label(ctx.window, label);
        }
    }

    let opt_count = count_active_option_overrides(state.config, body_w);
    let badge_lbl = (opt_count > 0).then(|| format_smolstr!("{opt_count}"));
    handles
        .options_btn
        .set_inline_label(ctx.window, badge_lbl, &ctx.theme);
    let opt_active = handles.options_popover.is_some() || opt_count > 0;
    handles
        .options_btn
        .set_active(ctx.window, opt_active, &ctx.theme);

    handles
        .refresh_btn
        .set_disabled(ctx.window, state.refresh_disabled, &ctx.theme);
    let refresh_cd = state.countdown_text.filter(|t| !t.is_empty()).cloned();
    handles
        .refresh_btn
        .set_inline_label(ctx.window, refresh_cd.clone(), &ctx.theme);
    let refresh_tip = refresh_tooltip_text(refresh_cd.as_ref(), state.refresh_paused, state.lang);
    ctx.window
        .set_tooltip(handles.refresh_btn.root(), Some(refresh_tip));
    ctx.window
        .set_a11y_value(handles.refresh_btn.root(), refresh_cd);
    if let Some(pop) = handles.options_popover.as_mut() {
        let (ex_stable, ex_majors) = match tab {
            MarketHeatmapTab::Spot => (
                state.config.spot.exclude_stablecoins,
                state.config.spot.exclude_majors,
            ),
            MarketHeatmapTab::Perps => (
                state.config.perps.exclude_stablecoins,
                state.config.perps.exclude_majors,
            ),
            MarketHeatmapTab::UsStocks => (true, false),
        };
        if let Some(sw) = pop.stablecoins_switch.as_mut() {
            sw.set_checked(ctx.window, ex_stable, &ctx.theme);
        }
        if let Some(sw) = pop.majors_switch.as_mut() {
            sw.set_checked(ctx.window, ex_majors, &ctx.theme);
        }
    }

    let desired_empty = if state.awaiting_market {
        EmptyStateKind::Hidden
    } else if state.selected_empty {
        EmptyStateKind::SelectMarkets
    } else if state.scene.tiles.is_empty() && state.has_loaded_snapshot {
        EmptyStateKind::NoData
    } else {
        EmptyStateKind::Hidden
    };

    let show_treemap =
        !state.awaiting_market && !state.selected_empty && !state.scene.tiles.is_empty();

    if handles.treemap_visible != show_treemap {
        handles.treemap_visible = show_treemap;
        handles.treemap_pool.set_visible(ctx.window, show_treemap);
    }

    if handles.empty_kind != desired_empty
        || (locale_changed && desired_empty != EmptyStateKind::Hidden)
    {
        if desired_empty == EmptyStateKind::Hidden {
            ctx.set_layout_style(handles.empty_wrap, LayoutStyle::default().display_none());
        } else {
            if handles.empty_kind == EmptyStateKind::Hidden {
                ctx.set_layout_style(
                    handles.empty_wrap,
                    LayoutStyle::default()
                        .column()
                        .fill()
                        .align_center()
                        .justify_center(),
                );
            }
            let title = match desired_empty {
                EmptyStateKind::SelectMarkets => state
                    .lang
                    .text("widget.market_heatmap.select_markets_prompt"),
                EmptyStateKind::NoData => state.lang.text("common.no_data"),
                EmptyStateKind::Hidden => SmolStr::new_static(""),
            };
            ctx.set_text(handles.empty_title_node, title);
        }
        handles.empty_kind = desired_empty;
        handles.cached_locale = locale;
    }

    sync_footer(ctx, handles, state);

    let resolver = state.scene.color_scale.color_resolver(&ctx.theme);
    handles.treemap_pool.set_resolver(Some(resolver));

    if show_treemap {
        let Some(stage_size) = state
            .stage_size
            .filter(|s| s.is_finite() && s.width.0 > 1.0 && s.height.0 > 1.0)
        else {
            return;
        };
        if handles.cached_scene_version != state.scene_version
            || handles.treemap_items.len() != state.scene.tiles.len()
            || handles.treemap_groups.len() != state.scene.groups.len()
            || locale_changed
        {
            let query_lower = state.search_query.trim().to_ascii_lowercase();
            let has_query = !query_lower.is_empty();
            handles.treemap_items.clear();
            handles
                .treemap_items
                .extend(state.scene.tiles.iter().map(|tile| {
                    let (highlighted, dimmed) = if has_query {
                        let matched = matches_search_query(tile, &query_lower);
                        (matched, !matched)
                    } else {
                        (false, false)
                    };
                    TreemapItem {
                        id: tile.id.clone(),
                        title: tile.title.clone(),
                        subtitle: tile.subtitle.clone(),
                        detail: tile.detail.clone(),
                        weight: tile.weight,
                        color: tile.color,
                        highlighted,
                        dimmed,
                    }
                }));
            handles.treemap_groups.clear();
            handles
                .treemap_groups
                .extend(state.scene.groups.iter().map(|g| TreemapGroup {
                    id: SmolStr::new_static(g.group_id.id()),
                    title: state.lang.text(g.title_key),
                    meta: g.meta_label.clone(),
                    color: g.color,
                    weight: g.weight,
                    items_range: g.items_range.clone(),
                }));
            handles.cached_scene_version = state.scene_version;
        }
        handles.treemap_pool.sync_with_mode(
            ctx,
            &handles.treemap_items,
            &handles.treemap_groups,
            stage_size,
            state.config.tile_limit.count(),
            TreemapFitMode::PruneToFitTitle,
            state.hovered,
        );
    } else if !handles.treemap_items.is_empty() {
        handles.treemap_items.clear();
        handles.treemap_groups.clear();
        handles.cached_scene_version = 0;
        handles.treemap_pool.sync_with_mode(
            ctx,
            &handles.treemap_items,
            &handles.treemap_groups,
            LogicalSize::ZERO,
            state.config.tile_limit.count(),
            TreemapFitMode::PruneToFitTitle,
            None,
        );
    }
    handles.cached_locale = locale;
}

fn sync_footer(ctx: &mut UiContext<'_>, handles: &mut BodyHandles, state: &BodySyncState<'_>) {
    let breadth = state.scene.breadth;
    let up_txt = format_smolstr!("{}", breadth.up);
    if handles.last_up_txt != up_txt {
        ctx.set_text(handles.up_lbl, up_txt.clone());
        handles.last_up_txt = up_txt;
    }
    let flat_txt = format_smolstr!("{}", breadth.flat);
    if handles.last_flat_txt != flat_txt {
        ctx.set_text(handles.flat_lbl, flat_txt.clone());
        handles.last_flat_txt = flat_txt;
    }
    let down_txt = format_smolstr!("{}", breadth.down);
    if handles.last_down_txt != down_txt {
        ctx.set_text(handles.down_lbl, down_txt.clone());
        handles.last_down_txt = down_txt;
    }
    handles.ratio_bar.set_ratio(ctx.window, breadth.up_ratio());

    let want_legend = state.body_width <= 1.0 || state.body_width >= LEGEND_HIDE_BREAKPOINT_PX;
    if handles.last_legend_visible != want_legend {
        handles.last_legend_visible = want_legend;
        let _ = ctx.window.set_layout_style(
            handles.legend_wrap,
            legend_wrap_layout(want_legend, ctx.theme.spacing.xs),
        );
    }

    if handles.last_legend_scale != Some(state.scene.color_scale) {
        handles.last_legend_scale = Some(state.scene.color_scale);
        let resolver = state.scene.color_scale.color_resolver(&ctx.theme);
        let stops = treemap_legend_stops(&resolver, state.scene.color_scale.scale_kind());
        for (idx, &node) in handles.legend_swatches.iter().enumerate() {
            let _ = ctx
                .window
                .set_visual_style(node, VisualStyle::default().with_background(stops[idx].1));
        }
    }
    if handles.last_legend_min != state.scene.legend_min_label {
        ctx.set_text(handles.legend_min_lbl, state.scene.legend_min_label.clone());
        handles.last_legend_min = state.scene.legend_min_label.clone();
    }
    if handles.last_legend_max != state.scene.legend_max_label {
        ctx.set_text(handles.legend_max_lbl, state.scene.legend_max_label.clone());
        handles.last_legend_max = state.scene.legend_max_label.clone();
    }

    let want_session = state.config.active_tab == MarketHeatmapTab::UsStocks;
    if handles.last_session_visible != want_session {
        handles.last_session_visible = want_session;
        let _ = ctx
            .window
            .set_layout_style(handles.session_badge_slot, footer_slot_layout(want_session));
    }
    if want_session
        && (handles.last_session_kind != Some(state.us_session)
            || handles.cached_locale != state.lang.current())
    {
        handles.last_session_kind = Some(state.us_session);
        let label = state.lang.text(state.us_session.i18n_key());
        handles.session_badge.set_content(
            ctx.window,
            label,
            session_badge_tone(state.us_session),
            &ctx.theme,
        );
    }
}

pub fn update_hover_in_place(
    ctx: &mut UiContext<'_>,
    handles: &mut BodyHandles,
    detail_card: &mut HeatmapDetailCard,
    tiles: &[HeatmapTile],
    next_hovered: Option<usize>,
    pointer_world: Option<LogicalPoint>,
    lang: &LanguageState,
) {
    handles
        .treemap_pool
        .set_hovered(ctx.window, &ctx.theme, &handles.treemap_items, next_hovered);

    let Some(idx) = next_hovered else {
        detail_card.hide(ctx.window, &ctx.theme);
        return;
    };
    let Some(tile) = tiles.get(idx) else {
        detail_card.hide(ctx.window, &ctx.theme);
        return;
    };
    let Some(fitted) = handles
        .treemap_pool
        .fitted()
        .iter()
        .find(|ft| ft.index == idx)
    else {
        detail_card.hide(ctx.window, &ctx.theme);
        return;
    };

    let point = pointer_world.unwrap_or_else(|| {
        let root_origin = ctx
            .window
            .node_geometry(handles.treemap_pool.root())
            .map_or(LogicalPoint::ZERO, |g| g.world_rect.origin);
        LogicalPoint::new(
            px(root_origin.x.0 + fitted.rect.origin.x.0 + fitted.rect.size.width.0 * 0.5),
            px(root_origin.y.0 + fitted.rect.origin.y.0 + fitted.rect.size.height.0 * 0.5),
        )
    });
    detail_card.show(ctx, tile, point, lang);
}

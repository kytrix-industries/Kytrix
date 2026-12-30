use std::{cell::RefCell, rc::Rc};

use market_model::{
    prediction::{
        PredictionCategory, PredictionEventDetail, PredictionEventsSort, PredictionOracleStatus,
        PredictionRange,
    },
    venue::VenueId,
};
use smol_str::{SmolStr, format_smolstr};
use ui::{
    app::Window,
    color::Color,
    context::UiContext,
    controls::{
        button::{
            Button, ButtonHandle, ButtonTone, SegmentedControl, SegmentedControlHandle,
            SegmentedOption,
        },
        feedback::{AlertBanner, AlertBannerHandle, AlertTone, Badge, BadgeHandle, BadgeTone},
        forms::SettingRow,
        icon::IconName,
        input::{SearchInput, SearchInputHandle},
        overlay::{Popover, PopoverHandle},
        pane::PaneToolbar,
        select::{Select, SelectHandle, SelectOption},
        surface::Separator,
        text::{RetainedTextHandle, RetainedTextMode, RetainedTextUpdate},
        toggle::{Switch, SwitchHandle},
    },
    interaction::{PopupAlign, PopupId, PopupSide},
    math::{LogicalEdges, clamp_f32, px},
    runtime::types::Dispatcher,
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextContent, TextOverflow, TextStyle, TextWrap},
    theme::{ControlSize, TextRole, Theme},
    tree::NodeId,
};
use widget::{pane::chrome::venue_brand_icon, services::LanguageState};

use crate::{
    config::{
        ChartMode, ChartScale, CurveStyle, OddsUnit, PREDICTION_VENUES, PredictionMarketTabConfig,
        SubPanelDock, WidgetMode,
    },
    math::{
        format_compact_usd, format_countdown_localized, format_delta_pp, format_odds,
        format_overround_pct,
    },
    quant::{HeadlinePrice, ImpliedApy, OverroundMetrics, format_apy},
    view::actions::{ActionSink, ViewAction, push_action, record_toolbar_rebuild},
    viewport::{BreakpointTier, effective_subpanel_dock},
};

const RANGE_SELECT_BREAKPOINT_PX: f32 = 680.0;
const CHART_MODE_INLINE_BREAKPOINT_PX: f32 = 500.0;
const MONITOR_GROUP_BREAKPOINT_PX: f32 = 460.0;
const SUBPANEL_TOGGLE_BREAKPOINT_PX: f32 = 520.0;
const INLINE_LABEL_BREAKPOINT_PX: f32 = 560.0;
const SCANNER_VENUE_BREAKPOINT_PX: f32 = 520.0;
const SCANNER_SORT_BREAKPOINT_PX: f32 = 580.0;
const SCANNER_CAT_BREAKPOINT_PX: f32 = 680.0;
const CHART_OPTIONS_POPOVER_W_PX: f32 = 340.0;
const CHART_OPTIONS_SELECT_W_PX: f32 = 172.0;
const CHART_OPTIONS_SELECT_POPUP_MIN_W_PX: f32 = 196.0;
const SUMMARY_KPI_COUNT: usize = 8;

const SUMMARY_KPI_KEYS: [&str; SUMMARY_KPI_COUNT] = [
    "widget.prediction_market.summary.lead",
    "widget.prediction_market.summary.change_24h",
    "widget.prediction_market.summary.volume",
    "widget.prediction_market.summary.liquidity",
    "widget.prediction_market.summary.remaining",
    "widget.prediction_market.summary.open_interest",
    "widget.prediction_market.summary.overround",
    "widget.prediction_market.summary.implied_apy",
];

pub struct SummaryStripData {
    pub title: SmolStr,
    pub oracle_status: PredictionOracleStatus,
    pub resolved_outcome: Option<SmolStr>,
    pub headline: Option<HeadlinePrice>,
    pub change_24h: Option<f64>,
    pub volume_24h: Option<f64>,
    pub liquidity: Option<f64>,
    pub open_interest: Option<f64>,
    pub overround: Option<OverroundMetrics>,
    pub implied_apy: Option<ImpliedApy>,
    pub end_time_ms: Option<i64>,
    pub has_external_url: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChartOptionsAvailability {
    pub trend_active: bool,
    pub has_candles: bool,
    pub has_volume: bool,
    pub is_single_series: bool,
    pub supports_vig: bool,
    pub has_distribution: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct OracleBannerSig {
    tone: AlertTone,
    message: SmolStr,
}

struct SummaryKpiSlot {
    slot: NodeId,
    label: RetainedTextHandle,
    value: RetainedTextHandle,
    shown: bool,
}

struct ChartOptionsPopoverState {
    handle: PopoverHandle,
    scale_select: SelectHandle,
    unit_select: SelectHandle,
    curve_select: SelectHandle,
    chart_mode_select: Option<SelectHandle>,
    candles: (NodeId, SwitchHandle),
    volume: (NodeId, SwitchHandle),
    area: (NodeId, SwitchHandle),
    midline: (NodeId, SwitchHandle),
    spread_guides: (NodeId, SwitchHandle),
    future_dimming: (NodeId, SwitchHandle),
    vig: (NodeId, SwitchHandle),
    ruler: (NodeId, SwitchHandle),
    child_selects: Rc<RefCell<Vec<SelectHandle>>>,
    last_availability: ChartOptionsAvailability,
}

struct ScannerOverflowPopoverState {
    handle: PopoverHandle,
    child_selects: Rc<RefCell<Vec<SelectHandle>>>,
}

struct ScannerChrome {
    scanner_bar: NodeId,
    scanner_back_slot: NodeId,
    scanner_back_btn: ButtonHandle,
    scanner_venue_slot: NodeId,
    scanner_venue_select: SelectHandle,
    scanner_cat_slot: NodeId,
    scanner_cat_select: SelectHandle,
    scanner_cat_keys: Rc<RefCell<Vec<Option<SmolStr>>>>,
    scanner_search: SearchInputHandle,
    scanner_sort_slot: NodeId,
    scanner_sort_select: SelectHandle,
    scanner_overflow_slot: NodeId,
    scanner_overflow_btn: ButtonHandle,
    scanner_translate_btn: ButtonHandle,
    scanner_refresh_btn: ButtonHandle,
    last_cat_sig: Vec<SmolStr>,
    last_back_lbl_shown: bool,
}

struct MonitorChrome {
    monitor_bar: NodeId,
    monitor_scanner_btn: ButtonHandle,
    range_seg_slot: NodeId,
    range_seg: SegmentedControlHandle,
    range_select_slot: NodeId,
    range_select: SelectHandle,
    chart_mode_slot: NodeId,
    chart_mode_seg: Option<SegmentedControlHandle>,
    monitor_group_slot: NodeId,
    monitor_group_select: Option<SelectHandle>,
    monitor_group_keys: Rc<RefCell<Vec<Option<SmolStr>>>>,
    chart_options_btn: ButtonHandle,
    monitor_translate_btn: ButtonHandle,
    subpanel_toggle_slot: NodeId,
    subpanel_toggle_btn: ButtonHandle,
    summary_root: NodeId,
    summary_row: NodeId,
    summary_badge: BadgeHandle,
    last_badge_sig: Option<(SmolStr, BadgeTone)>,
    summary_title: RetainedTextHandle,
    summary_kpis: [SummaryKpiSlot; SUMMARY_KPI_COUNT],
    summary_wide_slot: NodeId,
    summary_wide_badge: Option<BadgeHandle>,
    summary_wide_shown: bool,
    summary_ext_slot: NodeId,
    summary_ext_btn: ButtonHandle,
    oracle_banner_slot: NodeId,
    oracle_banner: Option<AlertBannerHandle>,
    oracle_banner_visible: bool,
    last_oracle_sig: Option<OracleBannerSig>,
    last_group_sig: Vec<SmolStr>,
    last_group_shown: bool,
    last_use_range_seg: bool,
    last_chart_mode_shown: bool,
    last_sub_toggle_shown: bool,
    last_scanner_lbl_shown: bool,
    last_ext_shown: bool,
    last_summary_compact: bool,
}

pub struct ChromeView {
    body_root: NodeId,
    toolbar_root: NodeId,
    toolbar_row: NodeId,
    monitor_header_slot: NodeId,
    content_host: NodeId,
    scanner: Option<ScannerChrome>,
    monitor: Option<MonitorChrome>,
    options_popover: Option<ChartOptionsPopoverState>,
    scanner_overflow_popover: Option<ScannerOverflowPopoverState>,
    actions: ActionSink,
    dispatcher: Dispatcher,
    last_mode: Option<WidgetMode>,
    last_width: f32,
}

impl ChromeView {
    pub(crate) fn mount(
        body_slot: NodeId,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        config: &PredictionMarketTabConfig,
        actions: ActionSink,
        dispatcher: Dispatcher,
    ) -> Self {
        record_toolbar_rebuild();

        let body_root = ui.mount_box(
            body_slot,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let a_bw = Rc::clone(&actions);
        let d_bw = dispatcher.clone();
        ui.window.on_layout_change(body_root, move |geom, _| {
            push_action(
                &a_bw,
                &d_bw,
                ViewAction::BodyResized(
                    geom.world_rect.size.width.0,
                    geom.world_rect.size.height.0,
                ),
            );
        });

        let (toolbar_root, toolbar_row) = PaneToolbar::new()
            .justify_between(false)
            .mount(ui, body_root);
        ui.set_a11y(
            toolbar_row,
            accesskit::Role::Toolbar,
            lang.text("widget.names.prediction_market"),
            None,
        );

        let monitor_header_slot = ui.mount_box(
            body_root,
            monitor_header_slot_layout(config.mode == WidgetMode::Monitor),
            VisualStyle::default(),
        );

        let content_host = ui.mount_box(
            body_root,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let mut this = Self {
            body_root,
            toolbar_root,
            toolbar_row,
            monitor_header_slot,
            content_host,
            scanner: None,
            monitor: None,
            options_popover: None,
            scanner_overflow_popover: None,
            actions,
            dispatcher,
            last_mode: Some(config.mode),
            last_width: 1024.0,
        };
        this.ensure_mode_bar(ui, lang, config, config.mode);
        this
    }

    fn ensure_mode_bar(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        config: &PredictionMarketTabConfig,
        mode: WidgetMode,
    ) {
        match mode {
            WidgetMode::Scanner if self.scanner.is_none() => {
                self.scanner = Some(mount_scanner_chrome(
                    ui,
                    self.toolbar_row,
                    lang,
                    config,
                    &self.actions,
                    &self.dispatcher,
                ));
            }
            WidgetMode::Monitor if self.monitor.is_none() => {
                self.monitor = Some(mount_monitor_chrome(
                    ui,
                    self.toolbar_row,
                    self.monitor_header_slot,
                    lang,
                    config,
                    &self.actions,
                    &self.dispatcher,
                ));
            }
            _ => {}
        }
    }

    pub const fn body_root(&self) -> NodeId {
        self.body_root
    }

    pub const fn toolbar_root(&self) -> NodeId {
        self.toolbar_root
    }

    pub const fn content_host(&self) -> NodeId {
        self.content_host
    }

    pub fn chart_options_button(&self) -> NodeId {
        self.monitor
            .as_ref()
            .map_or(self.toolbar_root, |m| m.chart_options_btn.root())
    }

    pub fn monitor_scanner_button(&self) -> NodeId {
        self.monitor
            .as_ref()
            .map_or(self.toolbar_root, |m| m.monitor_scanner_btn.root())
    }

    pub fn range_seg_node(&self) -> NodeId {
        self.monitor
            .as_ref()
            .map_or(self.toolbar_root, |m| m.range_seg.root())
    }

    pub fn chart_mode_seg_node(&self) -> NodeId {
        self.monitor.as_ref().map_or(self.monitor_header_slot, |m| {
            m.chart_mode_seg
                .as_ref()
                .map_or(m.chart_mode_slot, |s| s.root())
        })
    }

    pub fn summary_root(&self) -> NodeId {
        self.monitor
            .as_ref()
            .map_or(self.monitor_header_slot, |m| m.summary_root)
    }

    pub fn oracle_banner_node(&self) -> NodeId {
        self.monitor.as_ref().map_or(self.monitor_header_slot, |m| {
            m.oracle_banner
                .as_ref()
                .map_or(m.oracle_banner_slot, |b| b.root())
        })
    }

    pub fn sync_toolbar(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        config: &PredictionMarketTabConfig,
        width_px: f32,
        has_selection: bool,
        categories: &[PredictionCategory],
        detail: Option<&PredictionEventDetail>,
        has_distribution: bool,
        translating: bool,
        scanner_refreshing: bool,
    ) {
        self.ensure_mode_bar(ui, lang, config, config.mode);
        let theme = ui.theme.clone();
        let w = if width_px.is_finite() && width_px > 0.0 {
            width_px
        } else {
            self.last_width
        };
        self.last_width = w;

        let mode_changed = self.last_mode != Some(config.mode);
        if mode_changed {
            self.last_mode = Some(config.mode);
            if let Some(s) = &mut self.scanner {
                let _ = ui.window.set_layout_style(
                    s.scanner_bar,
                    toolbar_mode_layout(config.mode == WidgetMode::Scanner),
                );
                if config.mode != WidgetMode::Scanner {
                    s.scanner_refresh_btn.set_loading(ui.window, false, &theme);
                    s.scanner_translate_btn
                        .set_loading(ui.window, false, &theme);
                }
            }
            if let Some(m) = &mut self.monitor {
                let _ = ui.window.set_layout_style(
                    m.monitor_bar,
                    toolbar_mode_layout(config.mode == WidgetMode::Monitor),
                );
                if config.mode != WidgetMode::Monitor {
                    m.monitor_translate_btn
                        .set_loading(ui.window, false, &theme);
                }
                let summary_h = if m.last_summary_compact {
                    theme.chrome.compact_row_height.0
                } else {
                    theme.chrome.pane_toolbar.0
                };
                let _ = ui.window.set_layout_style(
                    m.summary_root,
                    summary_root_layout(config.mode == WidgetMode::Monitor, summary_h),
                );
            }
            let _ = ui.window.set_layout_style(
                self.monitor_header_slot,
                monitor_header_slot_layout(config.mode == WidgetMode::Monitor),
            );
            if config.mode == WidgetMode::Scanner {
                self.hide_oracle_banner(ui.window);
            }
            self.close_popovers(ui.window);
        }

        if config.mode == WidgetMode::Scanner {
            let window = &mut *ui.window;
            let Some(s) = &mut self.scanner else {
                return;
            };
            let show_back = has_selection;
            let _ = window.set_layout_style(s.scanner_back_slot, inline_slot_layout(show_back));
            let show_back_lbl = w >= INLINE_LABEL_BREAKPOINT_PX;
            if s.last_back_lbl_shown != show_back_lbl {
                s.last_back_lbl_shown = show_back_lbl;
                let back_lbl = lang.text("widget.prediction_market.scanner.back_to_event");
                s.scanner_back_btn.set_inline_label(
                    window,
                    show_back_lbl.then_some(back_lbl),
                    &theme,
                );
            }

            let show_venue = w >= SCANNER_VENUE_BREAKPOINT_PX;
            let show_sort = w >= SCANNER_SORT_BREAKPOINT_PX;
            let show_cat = w >= SCANNER_CAT_BREAKPOINT_PX;
            let show_overflow = !(show_venue && show_sort && show_cat);

            let _ = window.set_layout_style(s.scanner_venue_slot, inline_slot_layout(show_venue));
            let _ = window.set_layout_style(s.scanner_cat_slot, inline_slot_layout(show_cat));
            let _ = window.set_layout_style(s.scanner_sort_slot, inline_slot_layout(show_sort));
            let _ =
                window.set_layout_style(s.scanner_overflow_slot, inline_slot_layout(show_overflow));

            let search_w = if w >= 640.0 {
                140.0
            } else if w >= 420.0 {
                110.0
            } else {
                82.0
            };
            let _ = window.set_layout_style(
                s.scanner_search.root(),
                LayoutStyle::default()
                    .row()
                    .align_center()
                    .width(px(search_w))
                    .height(ControlSize::Xs.height())
                    .padding(LogicalEdges::xy(theme.spacing.xs, px(0.0)))
                    .gap(theme.spacing.xs, px(0.0))
                    .flex_shrink(1.0)
                    .min_width(px(64.0)),
            );

            s.scanner_venue_select.set_selected(
                window,
                Some(venue_filter_to_idx(config.scanner.venue_filter)),
                &theme,
            );
            s.scanner_sort_select.set_selected(
                window,
                Some(sort_to_idx(config.scanner.sort)),
                &theme,
            );

            let cat_sig: Vec<SmolStr> = categories.iter().map(|c| c.key.clone()).collect();
            if s.last_cat_sig != cat_sig {
                s.last_cat_sig = cat_sig;
                let mut keys = Vec::with_capacity(categories.len() + 1);
                let mut opts = Vec::with_capacity(categories.len() + 1);
                keys.push(None);
                opts.push(SelectOption::new(
                    "all",
                    lang.text("widget.prediction_market.scanner.all_categories"),
                ));
                for cat in categories {
                    keys.push(Some(cat.key.clone()));
                    opts.push(SelectOption::new(cat.key.clone(), cat.label.clone()));
                }
                let sel = config
                    .scanner
                    .category
                    .as_ref()
                    .and_then(|c| keys.iter().position(|k| k.as_ref() == Some(c)))
                    .unwrap_or(0);
                *s.scanner_cat_keys.borrow_mut() = keys;
                s.scanner_cat_select
                    .set_options(window, opts, Some(sel), &theme);
            } else {
                let sel = config
                    .scanner
                    .category
                    .as_ref()
                    .and_then(|c| {
                        s.scanner_cat_keys
                            .borrow()
                            .iter()
                            .position(|k| k.as_ref() == Some(c))
                    })
                    .unwrap_or(0);
                s.scanner_cat_select.set_selected(window, Some(sel), &theme);
            }

            s.scanner_translate_btn
                .set_active(window, config.scanner.ai_translate_enabled, &theme);
            s.scanner_translate_btn
                .set_loading(window, translating, &theme);
            s.scanner_refresh_btn
                .set_loading(window, scanner_refreshing, &theme);
        } else {
            let show_scanner_lbl = w >= INLINE_LABEL_BREAKPOINT_PX;
            let groups = collect_groups(detail);
            let has_groups = groups.len() >= 2 && w >= MONITOR_GROUP_BREAKPOINT_PX;
            let use_range_seg = w >= RANGE_SELECT_BREAKPOINT_PX;
            let show_chart_mode = has_distribution && w >= CHART_MODE_INLINE_BREAKPOINT_PX;
            let show_sub_toggle = w >= SUBPANEL_TOGGLE_BREAKPOINT_PX;
            let eff_dock =
                effective_subpanel_dock(BreakpointTier::from_width(w), config.subpanel_dock);

            if has_groups
                && let Some(m) = &mut self.monitor
                && m.monitor_group_select.is_none()
            {
                let gk_cb = Rc::clone(&m.monitor_group_keys);
                let a_grp = Rc::clone(&self.actions);
                let d_grp = self.dispatcher.clone();
                m.monitor_group_select = Some(
                    Select::new(
                        vec![SelectOption::new(
                            "all",
                            lang.text("widget.prediction_market.all_groups"),
                        )],
                        Some(0),
                    )
                    .size(ControlSize::Xs)
                    .fill_width(true)
                    .popup_min_width(px(160.0))
                    .popup_side(PopupSide::Bottom)
                    .popup_align(PopupAlign::Start)
                    .mount_with(ui, m.monitor_group_slot, move |idx| {
                        let key = gk_cb.borrow().get(idx).cloned().flatten();
                        push_action(&a_grp, &d_grp, ViewAction::SelectGroup(key));
                    }),
                );
            }
            if has_distribution
                && let Some(m) = &mut self.monitor
                && m.chart_mode_seg.is_none()
            {
                let cm_opts = vec![
                    SegmentedOption::new(
                        "trend",
                        lang.text("widget.prediction_market.chart.mode_trend"),
                    ),
                    SegmentedOption::new(
                        "dist",
                        lang.text("widget.prediction_market.chart.mode_distribution"),
                    ),
                ];
                let a_cm = Rc::clone(&self.actions);
                let d_cm = self.dispatcher.clone();
                m.chart_mode_seg = Some(
                    SegmentedControl::new(cm_opts, chart_mode_to_idx(config.chart_mode))
                        .size(ControlSize::Xs)
                        .a11y_label(lang.text("widget.prediction_market.chart.mode_label"))
                        .mount_with(ui, m.chart_mode_slot, move |idx| {
                            push_action(
                                &a_cm,
                                &d_cm,
                                ViewAction::SelectChartMode(idx_to_chart_mode(idx)),
                            );
                        }),
                );
            }

            let window = &mut *ui.window;
            let Some(m) = &mut self.monitor else {
                return;
            };
            if m.last_scanner_lbl_shown != show_scanner_lbl {
                m.last_scanner_lbl_shown = show_scanner_lbl;
                let sc_lbl = lang.text("widget.prediction_market.scanner.back_to_scanner");
                m.monitor_scanner_btn.set_inline_label(
                    window,
                    show_scanner_lbl.then_some(sc_lbl),
                    &theme,
                );
            }

            if m.last_group_shown != has_groups {
                m.last_group_shown = has_groups;
                let _ = window
                    .set_layout_style(m.monitor_group_slot, monitor_group_slot_layout(has_groups));
            }
            let group_sig: Vec<SmolStr> = groups.iter().map(|(k, _)| k.clone()).collect();
            if m.last_group_sig != group_sig {
                if let Some(sel_h) = &mut m.monitor_group_select {
                    m.last_group_sig = group_sig;
                    let mut keys = Vec::with_capacity(groups.len() + 1);
                    let mut opts = Vec::with_capacity(groups.len() + 1);
                    keys.push(None);
                    opts.push(SelectOption::new(
                        "all",
                        lang.text("widget.prediction_market.all_groups"),
                    ));
                    for (k, lbl) in groups {
                        keys.push(Some(k.clone()));
                        opts.push(SelectOption::new(k, lbl));
                    }
                    let sel = config
                        .active_group
                        .as_ref()
                        .and_then(|g| keys.iter().position(|k| k.as_ref() == Some(g)))
                        .unwrap_or(0);
                    *m.monitor_group_keys.borrow_mut() = keys;
                    sel_h.set_options(window, opts, Some(sel), &theme);
                }
            } else if let Some(sel_h) = &mut m.monitor_group_select {
                let sel = config
                    .active_group
                    .as_ref()
                    .and_then(|g| {
                        m.monitor_group_keys
                            .borrow()
                            .iter()
                            .position(|k| k.as_ref() == Some(g))
                    })
                    .unwrap_or(0);
                sel_h.set_selected(window, Some(sel), &theme);
            }

            if m.last_use_range_seg != use_range_seg {
                m.last_use_range_seg = use_range_seg;
                let _ =
                    window.set_layout_style(m.range_seg_slot, inline_slot_layout(use_range_seg));
                let _ = window
                    .set_layout_style(m.range_select_slot, inline_slot_layout(!use_range_seg));
            }
            let r_idx = range_to_idx(config.range);
            m.range_seg.set_selected(window, r_idx, &theme);
            m.range_select.set_selected(window, Some(r_idx), &theme);

            if m.last_chart_mode_shown != show_chart_mode {
                m.last_chart_mode_shown = show_chart_mode;
                let _ =
                    window.set_layout_style(m.chart_mode_slot, inline_slot_layout(show_chart_mode));
            }
            if let Some(cm) = &mut m.chart_mode_seg {
                cm.set_selected(window, chart_mode_to_idx(config.chart_mode), &theme);
            }

            m.monitor_translate_btn
                .set_active(window, config.ai_translate_enabled, &theme);
            m.monitor_translate_btn
                .set_loading(window, translating, &theme);

            if m.last_sub_toggle_shown != show_sub_toggle {
                m.last_sub_toggle_shown = show_sub_toggle;
                let _ = window
                    .set_layout_style(m.subpanel_toggle_slot, inline_slot_layout(show_sub_toggle));
            }
            m.subpanel_toggle_btn
                .set_icon(window, subpanel_toggle_icon(eff_dock), &theme);
            m.subpanel_toggle_btn
                .set_active(window, config.subpanel_open, &theme);
            let sp_tip = subpanel_toggle_tooltip(lang, config.subpanel_open);
            m.subpanel_toggle_btn.set_label(window, sp_tip.clone());
            window.set_tooltip(m.subpanel_toggle_btn.root(), Some(sp_tip));
        }
    }

    pub fn sync_summary_and_banner(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        data: &SummaryStripData,
        unit: OddsUnit,
        now_ms: i64,
        body_height: f32,
    ) {
        let w = self.last_width;
        let want_wide = data.headline.is_some_and(|h| h.is_wide_spread);
        let closing_soon = data.oracle_status == PredictionOracleStatus::Active
            && data
                .end_time_ms
                .is_some_and(|e| e > now_ms && e.saturating_sub(now_ms) < 86_400_000);
        let compact_h = body_height.is_finite() && body_height > 0.0 && body_height < 260.0;
        let banner_spec = if compact_h {
            None
        } else {
            match data.oracle_status {
                PredictionOracleStatus::Disputed => Some(OracleBannerSig {
                    tone: AlertTone::Danger,
                    message: lang.text("widget.prediction_market.oracle.banner_disputed"),
                }),
                PredictionOracleStatus::Proposed => Some(OracleBannerSig {
                    tone: AlertTone::Warning,
                    message: lang.text("widget.prediction_market.oracle.banner_proposed"),
                }),
                PredictionOracleStatus::Resolved => {
                    let msg = match data.resolved_outcome.as_deref() {
                        Some(out) if !out.trim().is_empty() => lang
                            .translate()
                            .try_format(
                                "widget.prediction_market.oracle.banner_resolved",
                                &[("outcome", &out.trim())],
                            )
                            .unwrap_or_else(|| {
                                lang.text("widget.prediction_market.oracle.banner_resolved_generic")
                            }),
                        _ => lang.text("widget.prediction_market.oracle.banner_resolved_generic"),
                    };
                    Some(OracleBannerSig {
                        tone: AlertTone::Info,
                        message: msg,
                    })
                }
                PredictionOracleStatus::Active if closing_soon => {
                    let cd = data
                        .end_time_ms
                        .map(|e| format_countdown_localized(now_ms, e, lang))
                        .unwrap_or_else(|| SmolStr::new_static(""));
                    let msg = lang
                        .translate()
                        .try_format(
                            "widget.prediction_market.oracle.banner_closing_soon",
                            &[("time", &cd)],
                        )
                        .unwrap_or(cd);
                    Some(OracleBannerSig {
                        tone: AlertTone::Warning,
                        message: msg,
                    })
                }
                PredictionOracleStatus::Active => None,
            }
        };

        let wide_lbl = lang.text("widget.prediction_market.chart.headline_last_trade");
        if want_wide
            && let Some(m) = &mut self.monitor
            && m.summary_wide_badge.is_none()
        {
            let b = Badge::new(wide_lbl.clone())
                .tone(BadgeTone::Warning)
                .mount(ui, m.summary_wide_slot);
            m.summary_wide_badge = Some(b);
        }
        if banner_spec.is_some()
            && let Some(m) = &mut self.monitor
            && m.oracle_banner.is_none()
        {
            m.oracle_banner =
                Some(AlertBanner::new("", AlertTone::Warning).mount(ui, m.oracle_banner_slot));
        }

        let theme = ui.theme.clone();
        let window = &mut *ui.window;
        let Some(m) = &mut self.monitor else {
            return;
        };
        let p = theme.palette;
        let sp = theme.spacing;

        if m.last_summary_compact != compact_h {
            m.last_summary_compact = compact_h;
            let bar_h = if compact_h {
                theme.chrome.compact_row_height.0
            } else {
                theme.chrome.pane_toolbar.0
            };
            let _ = window.set_layout_style(
                m.summary_root,
                summary_root_layout(self.last_mode == Some(WidgetMode::Monitor), bar_h),
            );
            let _ = window.set_layout_style(m.summary_row, summary_row_layout(bar_h, sp));
        }

        let (badge_lbl, badge_tone) = match data.oracle_status {
            PredictionOracleStatus::Disputed => (
                lang.text("widget.prediction_market.oracle.disputed"),
                BadgeTone::Danger,
            ),
            PredictionOracleStatus::Proposed => (
                lang.text("widget.prediction_market.oracle.proposed"),
                BadgeTone::Warning,
            ),
            PredictionOracleStatus::Resolved => (
                lang.text("widget.prediction_market.oracle.resolved"),
                BadgeTone::Neutral,
            ),
            PredictionOracleStatus::Active if closing_soon => (
                lang.text("widget.prediction_market.oracle.closing_soon"),
                BadgeTone::Warning,
            ),
            PredictionOracleStatus::Active => (
                lang.text("widget.prediction_market.oracle.active"),
                BadgeTone::Success,
            ),
        };
        let next_badge_sig = (badge_lbl.clone(), badge_tone);
        if m.last_badge_sig.as_ref() != Some(&next_badge_sig) {
            m.summary_badge
                .set_content(window, badge_lbl.clone(), badge_tone, &theme);
            m.last_badge_sig = Some(next_badge_sig);
        }

        let title_outcome = m.summary_title.set_text_content(
            window,
            TextContent::styled(data.title.clone(), summary_title_ts(&theme)),
        );
        if title_outcome != RetainedTextUpdate::Unchanged {
            window.set_tooltip_when_truncated(
                m.summary_title.node(),
                m.summary_title.node(),
                Some(data.title.clone()),
            );
        }

        let labels: [SmolStr; SUMMARY_KPI_COUNT] =
            std::array::from_fn(|i| lang.text(SUMMARY_KPI_KEYS[i]));

        let lead_val = data
            .headline
            .map_or_else(|| SmolStr::new_static("--"), |h| format_odds(h.price, unit));
        let (has_chg, chg_val, chg_col) = match data.change_24h {
            Some(d) => (true, format_delta_pp(d), theme.market_color(d >= 0.0)),
            None => (false, SmolStr::new_static(""), p.text_dim),
        };
        let (has_vol, vol_val) = match data.volume_24h {
            Some(v) => (true, format_compact_usd(v)),
            None => (false, SmolStr::new_static("")),
        };
        let (has_liq, liq_val) = match data.liquidity {
            Some(l) => (true, format_compact_usd(l)),
            None => (false, SmolStr::new_static("")),
        };
        let (has_cd, cd_val) = match data.end_time_ms {
            Some(end_ms) => (true, format_countdown_localized(now_ms, end_ms, lang)),
            None => (false, SmolStr::new_static("")),
        };
        let (has_oi, oi_val) = match data.open_interest {
            Some(oi) => (true, format_compact_usd(oi)),
            None => (false, SmolStr::new_static("")),
        };
        let (has_ov, ov_val, ov_col) = match data.overround {
            Some(ov) => {
                let sum_pct = format_overround_pct(ov.sum_prob);
                let sum_s = if ov.vig_pp.abs() >= 0.05 {
                    let sign = if ov.vig_pp >= 0.0 { "+" } else { "-" };
                    let mag = ov.vig_pp.abs();
                    format_smolstr!("{sum_pct} ({sign}{mag:.1}%)")
                } else {
                    sum_pct
                };
                let col = if ov.vig_pp.abs() > 5.0 {
                    p.warning
                } else {
                    p.text_secondary
                };
                (true, sum_s, col)
            }
            None => (false, SmolStr::new_static(""), p.text_secondary),
        };
        let (has_apy, apy_val) = match data.implied_apy {
            Some(apy) => (true, format_apy(apy.simple_annualized)),
            None => (false, SmolStr::new_static("")),
        };

        let has_data = [
            true, has_chg, has_vol, has_liq, has_cd, has_oi, has_ov, has_apy,
        ];
        let values = [
            lead_val, chg_val, vol_val, liq_val, cd_val, oi_val, ov_val, apy_val,
        ];
        let val_colors = [
            p.text_primary,
            chg_col,
            p.text_primary,
            p.text_secondary,
            p.text_secondary,
            p.text_secondary,
            ov_col,
            p.accent,
        ];

        let safe_w = if w.is_finite() && w > 0.0 { w } else { 0.0 };
        let pad_w = sp.xs.0 * 2.0;
        let lr_gap = sp.sm.0;
        let badge_w = clamp_f32(est_sans_11_w(&badge_lbl) + 16.0, 48.0, 112.0) + sp.xs.0;
        let title_min_w = if safe_w >= 440.0 {
            140.0
        } else {
            clamp_f32(safe_w * 0.28, 72.0, 140.0)
        };
        let ext_w = if data.has_external_url {
            ControlSize::Xs.height().0 + sp.sm.0
        } else {
            0.0
        };
        let kpi_budget = (safe_w - pad_w - lr_gap - badge_w - title_min_w - ext_w).max(0.0);

        let mut shown = [false; SUMMARY_KPI_COUNT];
        let mut show_wide = false;
        let mut used = 0.0f32;
        let mut visible_count = 0usize;
        let kpi_gap = sp.md.0;
        let pair_gap = sp.xxs.0;

        for i in 0..SUMMARY_KPI_COUNT {
            if !has_data[i] {
                continue;
            }
            let item_w = est_sans_11_w(&labels[i]) + pair_gap + est_mono_11_w(&values[i]);
            let gap = if visible_count > 0 { kpi_gap } else { 0.0 };
            if i == 0 && want_wide {
                let wide_w = est_sans_11_w(&wide_lbl) + 18.0;
                if used + gap + item_w + wide_w <= kpi_budget {
                    shown[0] = true;
                    show_wide = true;
                    used += gap + item_w + wide_w;
                    visible_count += 1;
                } else if used + gap + item_w <= kpi_budget {
                    shown[0] = true;
                    show_wide = false;
                    used += gap + item_w;
                    visible_count += 1;
                } else {
                    break;
                }
            } else if used + gap + item_w <= kpi_budget {
                shown[i] = true;
                used += gap + item_w;
                visible_count += 1;
            } else {
                break;
            }
        }

        let lbl_ts = summary_kpi_lbl_ts(&theme);
        for i in 0..SUMMARY_KPI_COUNT {
            let slot = &mut m.summary_kpis[i];
            if slot.shown != shown[i] {
                slot.shown = shown[i];
                let _ =
                    window.set_layout_style(slot.slot, summary_kpi_slot_layout(shown[i], sp.xxs));
            }
            if shown[i] {
                slot.label.set_text_content(
                    window,
                    TextContent::styled(labels[i].clone(), lbl_ts.clone()),
                );
                slot.value.set_text_content(
                    window,
                    TextContent::styled(
                        values[i].clone(),
                        summary_kpi_val_ts(&theme, val_colors[i], i == 0),
                    ),
                );
            }
        }

        if m.summary_wide_shown != show_wide {
            m.summary_wide_shown = show_wide;
            let _ = window.set_layout_style(
                m.summary_wide_slot,
                if show_wide {
                    LayoutStyle::default()
                        .row()
                        .align_center()
                        .padding(LogicalEdges::new(px(0.0), px(0.0), px(0.0), sp.xxs))
                        .flex_shrink(0.0)
                } else {
                    LayoutStyle::default().display_none()
                },
            );
        }

        if m.last_ext_shown != data.has_external_url {
            m.last_ext_shown = data.has_external_url;
            let _ = window.set_layout_style(
                m.summary_ext_slot,
                inline_slot_layout(data.has_external_url),
            );
        }

        match banner_spec {
            Some(spec) => {
                if m.last_oracle_sig.as_ref() != Some(&spec)
                    && let Some(banner) = &mut m.oracle_banner
                {
                    banner.set_content(window, spec.tone, spec.message.clone(), None, &theme);
                    m.last_oracle_sig = Some(spec);
                }
                if !m.oracle_banner_visible {
                    m.oracle_banner_visible = true;
                    let _ = window.set_layout_style(
                        m.oracle_banner_slot,
                        LayoutStyle::default()
                            .column()
                            .width_percent(1.0)
                            .padding(LogicalEdges::xy(theme.spacing.xs, px(2.0)))
                            .flex_shrink(0.0),
                    );
                }
            }
            None => {
                self.hide_oracle_banner(window);
            }
        }
    }

    pub fn sync_countdown_only(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        end_time_ms: Option<i64>,
        now_ms: i64,
    ) {
        if let Some(m) = &mut self.monitor
            && m.summary_kpis[4].shown
            && let Some(end_ms) = end_time_ms
        {
            let cd = format_countdown_localized(now_ms, end_ms, lang);
            m.summary_kpis[4].value.set_text_content(
                window,
                TextContent::styled(
                    cd,
                    summary_kpi_val_ts(theme, theme.palette.text_secondary, false),
                ),
            );
        }
    }

    pub fn toggle_chart_options_popover(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        config: &PredictionMarketTabConfig,
        avail: ChartOptionsAvailability,
    ) {
        if let Some(st) = self.options_popover.take() {
            close_select_list(ui.window, &st.child_selects);
            let was_alive = ui.window.is_alive(st.handle.panel());
            let _ = st.handle.dismiss(ui.window);
            if was_alive {
                return;
            }
        }
        let Some(m) = &self.monitor else {
            return;
        };
        let anchor = m.chart_options_btn.root();
        let a = Rc::clone(&self.actions);
        let d = self.dispatcher.clone();
        let cfg = config.clone();
        let child_selects: Rc<RefCell<Vec<SelectHandle>>> = Rc::new(RefCell::new(Vec::new()));

        let child_sel_dis = Rc::clone(&child_selects);
        let a_dis = Rc::clone(&self.actions);
        let d_dis = self.dispatcher.clone();
        let on_dismiss = Box::new(move |pid: PopupId, win: &mut Window| {
            close_select_list(win, &child_sel_dis);
            push_action(&a_dis, &d_dis, ViewAction::OptionsPopoverDismissed(pid));
        });

        let mut scale_sel_out: Option<SelectHandle> = None;
        let mut unit_sel_out: Option<SelectHandle> = None;
        let mut curve_sel_out: Option<SelectHandle> = None;
        let mut mode_sel_out: Option<SelectHandle> = None;
        let mut candles_out: Option<(NodeId, SwitchHandle)> = None;
        let mut volume_out: Option<(NodeId, SwitchHandle)> = None;
        let mut area_out: Option<(NodeId, SwitchHandle)> = None;
        let mut midline_out: Option<(NodeId, SwitchHandle)> = None;
        let mut guides_out: Option<(NodeId, SwitchHandle)> = None;
        let mut dim_out: Option<(NodeId, SwitchHandle)> = None;
        let mut vig_out: Option<(NodeId, SwitchHandle)> = None;
        let mut ruler_out: Option<(NodeId, SwitchHandle)> = None;
        let child_sel_build = Rc::clone(&child_selects);

        let handle = Popover::new()
            .side(PopupSide::Bottom)
            .align(PopupAlign::End)
            .width(px(CHART_OPTIONS_POPOVER_W_PX))
            .a11y_label(lang.text("widget.prediction_market.chart_options"))
            .open_anchored(
                ui,
                anchor,
                |ctx, panel| {
                    let scale_opts = vec![
                        SelectOption::new("auto", lang.text("widget.prediction_market.scale_auto")),
                        SelectOption::new("full", lang.text("widget.prediction_market.scale_full")),
                        SelectOption::new(
                            "logit",
                            lang.text("widget.prediction_market.scale_logit"),
                        ),
                    ];
                    let a_sc = Rc::clone(&a);
                    let d_sc = d.clone();
                    let (_, sc_h) =
                        SettingRow::new(lang.text("widget.prediction_market.scale_label"))
                            .control_width(px(CHART_OPTIONS_SELECT_W_PX))
                            .mount_with(ctx, panel, |c, slot| {
                                Select::new(scale_opts, Some(scale_to_idx(cfg.chart_scale)))
                                    .size(ControlSize::Xs)
                                    .width(px(CHART_OPTIONS_SELECT_W_PX))
                                    .popup_min_width(px(CHART_OPTIONS_SELECT_POPUP_MIN_W_PX))
                                    .popup_side(PopupSide::Bottom)
                                    .popup_align(PopupAlign::End)
                                    .mount_with(c, slot, move |idx| {
                                        push_action(
                                            &a_sc,
                                            &d_sc,
                                            ViewAction::SelectChartScale(idx_to_scale(idx)),
                                        );
                                    })
                            });
                    child_sel_build.borrow_mut().push(sc_h.clone());
                    scale_sel_out = Some(sc_h);

                    let unit_opts = vec![
                        SelectOption::new(
                            "pct",
                            lang.text("widget.prediction_market.unit_percent_name"),
                        ),
                        SelectOption::new(
                            "cents",
                            lang.text("widget.prediction_market.unit_cents_name"),
                        ),
                        SelectOption::new(
                            "dec",
                            lang.text("widget.prediction_market.unit_decimal_name"),
                        ),
                        SelectOption::new(
                            "us",
                            lang.text("widget.prediction_market.unit_american_name"),
                        ),
                    ];
                    let a_un = Rc::clone(&a);
                    let d_un = d.clone();
                    let (_, un_h) =
                        SettingRow::new(lang.text("widget.prediction_market.unit_label"))
                            .control_width(px(CHART_OPTIONS_SELECT_W_PX))
                            .mount_with(ctx, panel, |c, slot| {
                                Select::new(unit_opts, Some(unit_to_idx(cfg.odds_unit)))
                                    .size(ControlSize::Xs)
                                    .width(px(CHART_OPTIONS_SELECT_W_PX))
                                    .popup_min_width(px(CHART_OPTIONS_SELECT_POPUP_MIN_W_PX))
                                    .popup_side(PopupSide::Bottom)
                                    .popup_align(PopupAlign::End)
                                    .mount_with(c, slot, move |idx| {
                                        push_action(
                                            &a_un,
                                            &d_un,
                                            ViewAction::SelectOddsUnit(idx_to_unit(idx)),
                                        );
                                    })
                            });
                    child_sel_build.borrow_mut().push(un_h.clone());
                    unit_sel_out = Some(un_h);

                    let curve_opts = vec![
                        SelectOption::new(
                            "linear",
                            lang.text("widget.prediction_market.curve_linear"),
                        ),
                        SelectOption::new("step", lang.text("widget.prediction_market.curve_step")),
                    ];
                    let a_cv = Rc::clone(&a);
                    let d_cv = d.clone();
                    let (_, cv_h) =
                        SettingRow::new(lang.text("widget.prediction_market.curve_style"))
                            .control_width(px(CHART_OPTIONS_SELECT_W_PX))
                            .mount_with(ctx, panel, |c, slot| {
                                Select::new(curve_opts, Some(curve_to_idx(cfg.curve_style)))
                                    .size(ControlSize::Xs)
                                    .width(px(CHART_OPTIONS_SELECT_W_PX))
                                    .popup_min_width(px(CHART_OPTIONS_SELECT_POPUP_MIN_W_PX))
                                    .popup_side(PopupSide::Bottom)
                                    .popup_align(PopupAlign::End)
                                    .mount_with(c, slot, move |idx| {
                                        push_action(
                                            &a_cv,
                                            &d_cv,
                                            ViewAction::SelectCurveStyle(idx_to_curve(idx)),
                                        );
                                    })
                            });
                    child_sel_build.borrow_mut().push(cv_h.clone());
                    curve_sel_out = Some(cv_h);

                    if avail.has_distribution {
                        let mode_opts = vec![
                            SelectOption::new(
                                "trend",
                                lang.text("widget.prediction_market.chart.mode_trend"),
                            ),
                            SelectOption::new(
                                "dist",
                                lang.text("widget.prediction_market.chart.mode_distribution"),
                            ),
                        ];
                        let a_cm = Rc::clone(&a);
                        let d_cm = d.clone();
                        let (_, cm_h) =
                            SettingRow::new(lang.text("widget.prediction_market.chart.mode_label"))
                                .control_width(px(CHART_OPTIONS_SELECT_W_PX))
                                .mount_with(ctx, panel, |c, slot| {
                                    Select::new(mode_opts, Some(chart_mode_to_idx(cfg.chart_mode)))
                                        .size(ControlSize::Xs)
                                        .width(px(CHART_OPTIONS_SELECT_W_PX))
                                        .popup_min_width(px(CHART_OPTIONS_SELECT_POPUP_MIN_W_PX))
                                        .popup_side(PopupSide::Bottom)
                                        .popup_align(PopupAlign::End)
                                        .mount_with(c, slot, move |idx| {
                                            push_action(
                                                &a_cm,
                                                &d_cm,
                                                ViewAction::SelectChartMode(idx_to_chart_mode(idx)),
                                            );
                                        })
                                });
                        child_sel_build.borrow_mut().push(cm_h.clone());
                        mode_sel_out = Some(cm_h);
                    }

                    Separator::horizontal().mount(ctx, panel);

                    let candles_tip = candles_disabled_tip(lang, avail);
                    candles_out = Some(mount_switch_row(
                        ctx,
                        panel,
                        lang.text("widget.prediction_market.chart.candles"),
                        cfg.show_candles,
                        candles_tip,
                        &a,
                        &d,
                        ViewAction::ToggleCandles,
                    ));

                    let volume_tip = volume_disabled_tip(lang, avail);
                    volume_out = Some(mount_switch_row(
                        ctx,
                        panel,
                        lang.text("widget.prediction_market.chart.volume_bars"),
                        cfg.show_volume,
                        volume_tip,
                        &a,
                        &d,
                        ViewAction::ToggleVolume,
                    ));

                    let area_tip = area_disabled_tip(lang, avail);
                    area_out = Some(mount_switch_row(
                        ctx,
                        panel,
                        lang.text("widget.prediction_market.area_fill"),
                        cfg.show_area,
                        area_tip,
                        &a,
                        &d,
                        ViewAction::ToggleArea,
                    ));

                    let trend_tip = trend_only_disabled_tip(lang, avail);
                    midline_out = Some(mount_switch_row(
                        ctx,
                        panel,
                        lang.text("widget.prediction_market.midline_50"),
                        cfg.show_midline_50,
                        trend_tip.clone(),
                        &a,
                        &d,
                        ViewAction::ToggleMidline50,
                    ));
                    guides_out = Some(mount_switch_row(
                        ctx,
                        panel,
                        lang.text("widget.prediction_market.spread_guides"),
                        cfg.show_bid_ask_guides,
                        trend_tip.clone(),
                        &a,
                        &d,
                        ViewAction::ToggleBidAskGuides,
                    ));
                    dim_out = Some(mount_switch_row(
                        ctx,
                        panel,
                        lang.text("widget.prediction_market.chart.future_dimming"),
                        cfg.show_future_dimming,
                        trend_tip.clone(),
                        &a,
                        &d,
                        ViewAction::ToggleFutureDimming,
                    ));

                    let vig_tip = vig_disabled_tip(lang, avail);
                    vig_out = Some(mount_switch_row(
                        ctx,
                        panel,
                        lang.text("widget.prediction_market.quant.vig_normalize"),
                        cfg.vig_normalized,
                        vig_tip,
                        &a,
                        &d,
                        ViewAction::ToggleVigNormalize,
                    ));

                    ruler_out = Some(mount_switch_row(
                        ctx,
                        panel,
                        lang.text("widget.prediction_market.range_ruler"),
                        cfg.ruler_active,
                        trend_tip,
                        &a,
                        &d,
                        ViewAction::ToggleRuler,
                    ));

                    Separator::horizontal().mount(ctx, panel);
                    let a_rz = Rc::clone(&a);
                    let d_rz = d.clone();
                    Button::new(lang.text("widget.prediction_market.reset_zoom"))
                        .tone(ButtonTone::Default)
                        .size(ControlSize::Xs)
                        .full_width(true)
                        .mount_with(ctx, panel, move || {
                            push_action(&a_rz, &d_rz, ViewAction::ResetZoom(None));
                        });
                },
                Some(on_dismiss),
            );

        self.options_popover = Some(ChartOptionsPopoverState {
            handle,
            scale_select: scale_sel_out.expect("scale select"),
            unit_select: unit_sel_out.expect("unit select"),
            curve_select: curve_sel_out.expect("curve select"),
            chart_mode_select: mode_sel_out,
            candles: candles_out.expect("candles switch"),
            volume: volume_out.expect("volume switch"),
            area: area_out.expect("area switch"),
            midline: midline_out.expect("midline switch"),
            spread_guides: guides_out.expect("spread guides switch"),
            future_dimming: dim_out.expect("future dimming switch"),
            vig: vig_out.expect("vig switch"),
            ruler: ruler_out.expect("ruler switch"),
            child_selects,
            last_availability: avail,
        });
    }

    pub fn sync_open_options_popover(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        config: &PredictionMarketTabConfig,
        avail: ChartOptionsAvailability,
    ) {
        let Some(st) = &mut self.options_popover else {
            return;
        };
        if !window.is_alive(st.handle.panel()) {
            self.options_popover = None;
            return;
        }
        st.scale_select
            .set_selected(window, Some(scale_to_idx(config.chart_scale)), theme);
        st.unit_select
            .set_selected(window, Some(unit_to_idx(config.odds_unit)), theme);
        st.curve_select
            .set_selected(window, Some(curve_to_idx(config.curve_style)), theme);
        if let Some(cm) = &mut st.chart_mode_select {
            cm.set_selected(window, Some(chart_mode_to_idx(config.chart_mode)), theme);
        }

        let avail_changed = st.last_availability != avail;
        st.last_availability = avail;

        sync_switch_row(
            window,
            theme,
            &mut st.candles,
            config.show_candles,
            avail_changed.then(|| candles_disabled_tip(lang, avail)),
        );
        sync_switch_row(
            window,
            theme,
            &mut st.volume,
            config.show_volume,
            avail_changed.then(|| volume_disabled_tip(lang, avail)),
        );
        sync_switch_row(
            window,
            theme,
            &mut st.area,
            config.show_area,
            avail_changed.then(|| area_disabled_tip(lang, avail)),
        );
        let trend_tip = avail_changed.then(|| trend_only_disabled_tip(lang, avail));
        sync_switch_row(
            window,
            theme,
            &mut st.midline,
            config.show_midline_50,
            trend_tip.clone(),
        );
        sync_switch_row(
            window,
            theme,
            &mut st.spread_guides,
            config.show_bid_ask_guides,
            trend_tip.clone(),
        );
        sync_switch_row(
            window,
            theme,
            &mut st.future_dimming,
            config.show_future_dimming,
            trend_tip.clone(),
        );
        sync_switch_row(
            window,
            theme,
            &mut st.vig,
            config.vig_normalized,
            avail_changed.then(|| vig_disabled_tip(lang, avail)),
        );
        sync_switch_row(window, theme, &mut st.ruler, config.ruler_active, trend_tip);
    }

    pub fn on_options_popover_dismissed(&mut self, pid: PopupId) {
        if self
            .options_popover
            .as_ref()
            .is_some_and(|st| st.handle.id() == pid)
        {
            self.options_popover = None;
        }
    }

    pub fn toggle_scanner_overflow_popover(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        config: &PredictionMarketTabConfig,
        categories: &[PredictionCategory],
    ) {
        if let Some(st) = self.scanner_overflow_popover.take() {
            close_select_list(ui.window, &st.child_selects);
            let was_alive = ui.window.is_alive(st.handle.panel());
            let _ = st.handle.dismiss(ui.window);
            if was_alive {
                return;
            }
        }
        let Some(s) = &self.scanner else {
            return;
        };
        let anchor = s.scanner_overflow_btn.root();
        let a = Rc::clone(&self.actions);
        let d = self.dispatcher.clone();
        let filter = config.scanner.clone();
        let cats: Vec<PredictionCategory> = categories.to_vec();
        let child_selects: Rc<RefCell<Vec<SelectHandle>>> = Rc::new(RefCell::new(Vec::new()));

        let child_sel_dis = Rc::clone(&child_selects);
        let a_dis = Rc::clone(&self.actions);
        let d_dis = self.dispatcher.clone();
        let on_dismiss = Box::new(move |pid: PopupId, win: &mut Window| {
            close_select_list(win, &child_sel_dis);
            push_action(&a_dis, &d_dis, ViewAction::ScannerOverflowDismissed(pid));
        });

        let child_sel_build = Rc::clone(&child_selects);
        let handle = Popover::new()
            .side(PopupSide::Bottom)
            .align(PopupAlign::End)
            .width(px(268.0))
            .a11y_label(lang.text("widget.prediction_market.chart.more_options"))
            .open_anchored(
                ui,
                anchor,
                move |ctx, panel| {
                    let a_vn = Rc::clone(&a);
                    let d_vn = d.clone();
                    let (_, vn_h) =
                        SettingRow::new(lang.text("widget.prediction_market.scanner.all_venues"))
                            .mount_with(ctx, panel, |c, slot| {
                                Select::new(
                                    build_venue_options(lang),
                                    Some(venue_filter_to_idx(filter.venue_filter)),
                                )
                                .size(ControlSize::Xs)
                                .width(px(136.0))
                                .popup_min_width(px(140.0))
                                .popup_side(PopupSide::Bottom)
                                .popup_align(PopupAlign::End)
                                .mount_with(c, slot, move |idx| {
                                    push_action(
                                        &a_vn,
                                        &d_vn,
                                        ViewAction::ScannerSelectVenue(idx_to_venue_filter(idx)),
                                    );
                                })
                            });
                    child_sel_build.borrow_mut().push(vn_h);

                    let mut cat_keys = Vec::with_capacity(cats.len() + 1);
                    let mut cat_opts = Vec::with_capacity(cats.len() + 1);
                    cat_keys.push(None);
                    cat_opts.push(SelectOption::new(
                        "all",
                        lang.text("widget.prediction_market.scanner.all_categories"),
                    ));
                    for c_item in &cats {
                        cat_keys.push(Some(c_item.key.clone()));
                        cat_opts.push(SelectOption::new(c_item.key.clone(), c_item.label.clone()));
                    }
                    let cat_sel = filter
                        .category
                        .as_ref()
                        .and_then(|c| cat_keys.iter().position(|k| k.as_ref() == Some(c)))
                        .unwrap_or(0);
                    let a_ct = Rc::clone(&a);
                    let d_ct = d.clone();
                    let (_, ct_h) = SettingRow::new(
                        lang.text("widget.prediction_market.scanner.all_categories"),
                    )
                    .mount_with(ctx, panel, |c, slot| {
                        Select::new(cat_opts, Some(cat_sel))
                            .size(ControlSize::Xs)
                            .width(px(136.0))
                            .popup_side(PopupSide::Bottom)
                            .popup_align(PopupAlign::End)
                            .mount_with(c, slot, move |idx| {
                                let key = cat_keys.get(idx).cloned().flatten();
                                push_action(&a_ct, &d_ct, ViewAction::ScannerSelectCategory(key));
                            })
                    });
                    child_sel_build.borrow_mut().push(ct_h);

                    let a_so = Rc::clone(&a);
                    let d_so = d.clone();
                    let (_, so_h) =
                        SettingRow::new(lang.text("widget.prediction_market.scanner.sort_label"))
                            .mount_with(ctx, panel, |c, slot| {
                                Select::new(
                                    build_sort_options(lang),
                                    Some(sort_to_idx(filter.sort)),
                                )
                                .size(ControlSize::Xs)
                                .width(px(136.0))
                                .popup_side(PopupSide::Bottom)
                                .popup_align(PopupAlign::End)
                                .mount_with(c, slot, move |idx| {
                                    push_action(
                                        &a_so,
                                        &d_so,
                                        ViewAction::ScannerSelectSort(idx_to_sort(idx)),
                                    );
                                })
                            });
                    child_sel_build.borrow_mut().push(so_h);
                },
                Some(on_dismiss),
            );
        self.scanner_overflow_popover = Some(ScannerOverflowPopoverState {
            handle,
            child_selects,
        });
    }

    pub fn on_scanner_overflow_dismissed(&mut self, pid: PopupId) {
        if self
            .scanner_overflow_popover
            .as_ref()
            .is_some_and(|st| st.handle.id() == pid)
        {
            self.scanner_overflow_popover = None;
        }
    }

    pub fn suspend_loading(&mut self, window: &mut Window, theme: &Theme) {
        if let Some(s) = &mut self.scanner {
            s.scanner_refresh_btn.set_loading(window, false, theme);
            s.scanner_translate_btn.set_loading(window, false, theme);
        }
        if let Some(m) = &mut self.monitor {
            m.monitor_translate_btn.set_loading(window, false, theme);
        }
    }

    pub fn close_popovers(&mut self, window: &mut Window) {
        if let Some(st) = self.options_popover.take() {
            close_select_list(window, &st.child_selects);
            let _ = st.handle.dismiss(window);
        }
        if let Some(st) = self.scanner_overflow_popover.take() {
            close_select_list(window, &st.child_selects);
            let _ = st.handle.dismiss(window);
        }
    }

    pub fn apply_theme_or_locale(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        config: &PredictionMarketTabConfig,
    ) {
        self.close_popovers(window);

        let tr_tip = lang.text("widget.prediction_market.ai_translate");
        let eff_dock = effective_subpanel_dock(
            BreakpointTier::from_width(self.last_width),
            config.subpanel_dock,
        );

        if let Some(s) = &mut self.scanner {
            s.last_cat_sig.clear();
            s.scanner_back_btn.sync_theme(window, theme);
            s.scanner_overflow_btn.sync_theme(window, theme);
            s.scanner_translate_btn.sync_theme(window, theme);
            s.scanner_refresh_btn.sync_theme(window, theme);

            let back_lbl = lang.text("widget.prediction_market.scanner.back_to_event");
            s.scanner_back_btn.set_label(window, back_lbl.clone());
            s.scanner_back_btn.set_inline_label(
                window,
                s.last_back_lbl_shown.then_some(back_lbl.clone()),
                theme,
            );
            window.set_tooltip(s.scanner_back_btn.root(), Some(back_lbl));

            let ov_tip = lang.text("widget.prediction_market.chart.more_options");
            s.scanner_overflow_btn.set_label(window, ov_tip.clone());
            window.set_tooltip(s.scanner_overflow_btn.root(), Some(ov_tip));

            s.scanner_translate_btn.set_label(window, tr_tip.clone());
            window.set_tooltip(s.scanner_translate_btn.root(), Some(tr_tip.clone()));

            let ref_tip = lang.text("widget.prediction_market.scanner.refresh_tooltip");
            s.scanner_refresh_btn.set_label(window, ref_tip.clone());
            window.set_tooltip(s.scanner_refresh_btn.root(), Some(ref_tip));

            s.scanner_search.set_placeholder(
                window,
                lang.text("widget.prediction_market.scanner.search_placeholder"),
                theme,
            );
            s.scanner_venue_select.set_options(
                window,
                build_venue_options(lang),
                Some(venue_filter_to_idx(config.scanner.venue_filter)),
                theme,
            );
            s.scanner_sort_select.set_options(
                window,
                build_sort_options(lang),
                Some(sort_to_idx(config.scanner.sort)),
                theme,
            );
        }

        if let Some(m) = &mut self.monitor {
            m.last_group_sig.clear();
            m.last_oracle_sig = None;
            m.last_badge_sig = None;
            m.monitor_scanner_btn.sync_theme(window, theme);
            m.chart_options_btn.sync_theme(window, theme);
            m.monitor_translate_btn.sync_theme(window, theme);
            m.subpanel_toggle_btn.sync_theme(window, theme);
            m.summary_ext_btn.sync_theme(window, theme);

            m.monitor_translate_btn.set_label(window, tr_tip.clone());
            window.set_tooltip(m.monitor_translate_btn.root(), Some(tr_tip));

            let sc_lbl = lang.text("widget.prediction_market.scanner.back_to_scanner");
            m.monitor_scanner_btn.set_label(window, sc_lbl.clone());
            m.monitor_scanner_btn.set_inline_label(
                window,
                m.last_scanner_lbl_shown.then_some(sc_lbl.clone()),
                theme,
            );
            window.set_tooltip(m.monitor_scanner_btn.root(), Some(sc_lbl));

            let opt_tip = lang.text("widget.prediction_market.chart_options");
            m.chart_options_btn.set_label(window, opt_tip.clone());
            window.set_tooltip(m.chart_options_btn.root(), Some(opt_tip));

            m.subpanel_toggle_btn
                .set_icon(window, subpanel_toggle_icon(eff_dock), theme);
            let sp_tip = subpanel_toggle_tooltip(lang, config.subpanel_open);
            m.subpanel_toggle_btn.set_label(window, sp_tip.clone());
            window.set_tooltip(m.subpanel_toggle_btn.root(), Some(sp_tip));

            let ext_tip = lang.text("widget.prediction_market.rules.open_external_generic");
            m.summary_ext_btn.set_label(window, ext_tip.clone());
            window.set_tooltip(m.summary_ext_btn.root(), Some(ext_tip));

            window.set_tooltip(
                m.summary_kpis[6].slot,
                Some(lang.text("widget.prediction_market.overround_tooltip")),
            );
            window.set_tooltip(
                m.summary_kpis[7].slot,
                Some(lang.text("widget.prediction_market.quant.implied_apy_tooltip")),
            );

            let range_labels: Vec<SmolStr> = PredictionRange::ALL
                .iter()
                .map(|&r| lang.text(range_i18n_key(r)))
                .collect();
            m.range_seg.set_labels(window, &range_labels);
            m.range_seg.sync_theme(window, theme);
            m.range_select.set_options(
                window,
                build_range_options(lang),
                Some(range_to_idx(config.range)),
                theme,
            );
            if let Some(cm) = &mut m.chart_mode_seg {
                cm.set_labels(
                    window,
                    &[
                        lang.text("widget.prediction_market.chart.mode_trend"),
                        lang.text("widget.prediction_market.chart.mode_distribution"),
                    ],
                );
                cm.sync_theme(window, theme);
            }
            if let Some(wb) = &mut m.summary_wide_badge {
                wb.set_content(
                    window,
                    lang.text("widget.prediction_market.chart.headline_last_trade"),
                    BadgeTone::Warning,
                    theme,
                );
            }

            m.summary_title.invalidate_style();
            for slot in &mut m.summary_kpis {
                slot.label.invalidate_style();
                slot.value.invalidate_style();
            }
        }
    }

    fn hide_oracle_banner(&mut self, window: &mut Window) {
        if let Some(m) = &mut self.monitor
            && m.oracle_banner_visible
        {
            m.oracle_banner_visible = false;
            m.last_oracle_sig = None;
            let _ = window
                .set_layout_style(m.oracle_banner_slot, LayoutStyle::default().display_none());
        }
    }
}

fn close_select_list(window: &mut Window, selects: &Rc<RefCell<Vec<SelectHandle>>>) {
    let handles: Vec<SelectHandle> = selects.borrow().clone();
    for mut h in handles {
        let _ = h.close(window);
    }
}

fn mount_scanner_chrome(
    ui: &mut UiContext<'_>,
    toolbar_row: NodeId,
    lang: &LanguageState,
    config: &PredictionMarketTabConfig,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
) -> ScannerChrome {
    let sp = ui.theme.spacing;
    let scanner_bar = ui.mount_box(
        toolbar_row,
        toolbar_mode_layout(config.mode == WidgetMode::Scanner),
        VisualStyle::default(),
    );
    let scanner_left = ui.mount_box(
        scanner_bar,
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
    let scanner_right = ui.mount_box(
        scanner_bar,
        LayoutStyle::default()
            .row()
            .flex_shrink(0.0)
            .align_center()
            .gap(sp.xs, px(0.0)),
        VisualStyle::default(),
    );

    let scanner_back_slot = ui.mount_box(
        scanner_left,
        LayoutStyle::default().display_none(),
        VisualStyle::default(),
    );
    let back_lbl = lang.text("widget.prediction_market.scanner.back_to_event");
    let a_bk = Rc::clone(actions);
    let d_bk = dispatcher.clone();
    let scanner_back_btn = Button::icon(IconName::ArrowUUpLeft, back_lbl.clone())
        .tone(ButtonTone::Default)
        .size(ControlSize::Xs)
        .inline_label(Some(back_lbl.clone()))
        .tooltip(back_lbl)
        .mount_with(ui, scanner_back_slot, move || {
            push_action(&a_bk, &d_bk, ViewAction::ReturnToMonitor);
        });

    let scanner_venue_slot = ui.mount_box(
        scanner_left,
        LayoutStyle::default().row().align_center().flex_shrink(0.0),
        VisualStyle::default(),
    );
    let venue_opts = build_venue_options(lang);
    let venue_sel = venue_filter_to_idx(config.scanner.venue_filter);
    let a_vn = Rc::clone(actions);
    let d_vn = dispatcher.clone();
    let scanner_venue_select = Select::new(venue_opts, Some(venue_sel))
        .size(ControlSize::Xs)
        .fit_content(true)
        .popup_min_width(px(140.0))
        .popup_side(PopupSide::Bottom)
        .popup_align(PopupAlign::Start)
        .mount_with(ui, scanner_venue_slot, move |idx| {
            push_action(
                &a_vn,
                &d_vn,
                ViewAction::ScannerSelectVenue(idx_to_venue_filter(idx)),
            );
        });

    let scanner_cat_slot = ui.mount_box(
        scanner_left,
        LayoutStyle::default().row().align_center().flex_shrink(0.0),
        VisualStyle::default(),
    );
    let scanner_cat_keys: Rc<RefCell<Vec<Option<SmolStr>>>> = Rc::new(RefCell::new(vec![None]));
    let cat_opts = vec![SelectOption::new(
        "all",
        lang.text("widget.prediction_market.scanner.all_categories"),
    )];
    let ck_cb = Rc::clone(&scanner_cat_keys);
    let a_ct = Rc::clone(actions);
    let d_ct = dispatcher.clone();
    let scanner_cat_select = Select::new(cat_opts, Some(0))
        .size(ControlSize::Xs)
        .fit_content(true)
        .popup_min_width(px(136.0))
        .popup_side(PopupSide::Bottom)
        .popup_align(PopupAlign::Start)
        .mount_with(ui, scanner_cat_slot, move |idx| {
            let key = ck_cb.borrow().get(idx).cloned().flatten();
            push_action(&a_ct, &d_ct, ViewAction::ScannerSelectCategory(key));
        });

    let a_sq = Rc::clone(actions);
    let d_sq = dispatcher.clone();
    let a_ss = Rc::clone(actions);
    let d_ss = dispatcher.clone();
    let scanner_search = SearchInput::new(config.scanner.search.clone())
        .placeholder(lang.text("widget.prediction_market.scanner.search_placeholder"))
        .size(ControlSize::Xs)
        .width(px(132.0))
        .mount_with(
            ui,
            scanner_left,
            move |q| {
                push_action(&a_sq, &d_sq, ViewAction::ScannerSearchChanged(q));
            },
            move |q| {
                push_action(&a_ss, &d_ss, ViewAction::ScannerSearchChanged(q));
            },
        );

    let scanner_sort_slot = ui.mount_box(
        scanner_right,
        LayoutStyle::default().row().align_center().flex_shrink(0.0),
        VisualStyle::default(),
    );
    let sort_opts = build_sort_options(lang);
    let sort_sel = sort_to_idx(config.scanner.sort);
    let a_so = Rc::clone(actions);
    let d_so = dispatcher.clone();
    let scanner_sort_select = Select::new(sort_opts, Some(sort_sel))
        .size(ControlSize::Xs)
        .fit_content(true)
        .popup_min_width(px(132.0))
        .popup_side(PopupSide::Bottom)
        .popup_align(PopupAlign::End)
        .mount_with(ui, scanner_sort_slot, move |idx| {
            push_action(
                &a_so,
                &d_so,
                ViewAction::ScannerSelectSort(idx_to_sort(idx)),
            );
        });

    let scanner_overflow_slot = ui.mount_box(
        scanner_right,
        LayoutStyle::default().display_none(),
        VisualStyle::default(),
    );
    let ov_tip = lang.text("widget.prediction_market.chart.more_options");
    let a_ov = Rc::clone(actions);
    let d_ov = dispatcher.clone();
    let scanner_overflow_btn = Button::icon(IconName::Sliders, ov_tip.clone())
        .tone(ButtonTone::Default)
        .size(ControlSize::Xs)
        .tooltip(ov_tip)
        .mount_with(ui, scanner_overflow_slot, move || {
            push_action(&a_ov, &d_ov, ViewAction::ScannerToggleOverflow);
        });

    let tr_tip = lang.text("widget.prediction_market.ai_translate");
    let a_tr1 = Rc::clone(actions);
    let d_tr1 = dispatcher.clone();
    let scanner_translate_btn = Button::icon(IconName::Translate, tr_tip.clone())
        .tone(ButtonTone::Default)
        .size(ControlSize::Xs)
        .active(config.scanner.ai_translate_enabled)
        .allow_click_while_loading(true)
        .tooltip(tr_tip)
        .mount_with(ui, scanner_right, move || {
            push_action(&a_tr1, &d_tr1, ViewAction::ToggleAiTranslate);
        });

    let ref_tip = lang.text("widget.prediction_market.scanner.refresh_tooltip");
    let a_rf = Rc::clone(actions);
    let d_rf = dispatcher.clone();
    let scanner_refresh_btn = Button::icon(IconName::Refresh, ref_tip.clone())
        .tone(ButtonTone::Default)
        .size(ControlSize::Xs)
        .tooltip(ref_tip)
        .mount_with(ui, scanner_right, move || {
            push_action(&a_rf, &d_rf, ViewAction::ScannerRefresh);
        });

    ScannerChrome {
        scanner_bar,
        scanner_back_slot,
        scanner_back_btn,
        scanner_venue_slot,
        scanner_venue_select,
        scanner_cat_slot,
        scanner_cat_select,
        scanner_cat_keys,
        scanner_search,
        scanner_sort_slot,
        scanner_sort_select,
        scanner_overflow_slot,
        scanner_overflow_btn,
        scanner_translate_btn,
        scanner_refresh_btn,
        last_cat_sig: Vec::new(),
        last_back_lbl_shown: true,
    }
}

fn mount_monitor_chrome(
    ui: &mut UiContext<'_>,
    toolbar_row: NodeId,
    monitor_header_slot: NodeId,
    lang: &LanguageState,
    config: &PredictionMarketTabConfig,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
) -> MonitorChrome {
    let theme = ui.theme.clone();
    let sp = theme.spacing;
    let ch = theme.chrome;

    let monitor_bar = ui.mount_box(
        toolbar_row,
        toolbar_mode_layout(config.mode == WidgetMode::Monitor),
        VisualStyle::default(),
    );
    let monitor_left = ui.mount_box(
        monitor_bar,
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
    let monitor_right = ui.mount_box(
        monitor_bar,
        LayoutStyle::default()
            .row()
            .flex_shrink(0.0)
            .align_center()
            .gap(sp.xs, px(0.0)),
        VisualStyle::default(),
    );

    let sc_lbl = lang.text("widget.prediction_market.scanner.back_to_scanner");
    let a_sc = Rc::clone(actions);
    let d_sc = dispatcher.clone();
    let monitor_scanner_btn = Button::icon(IconName::Compass, sc_lbl.clone())
        .tone(ButtonTone::Default)
        .size(ControlSize::Xs)
        .inline_label(Some(sc_lbl.clone()))
        .tooltip(sc_lbl)
        .mount_with(ui, monitor_left, move || {
            push_action(&a_sc, &d_sc, ViewAction::SwitchToScanner);
        });

    let range_seg_slot = ui.mount_box(
        monitor_left,
        LayoutStyle::default().row().align_center().flex_shrink(0.0),
        VisualStyle::default(),
    );
    let range_seg_opts: Vec<SegmentedOption> = PredictionRange::ALL
        .iter()
        .map(|&r| {
            let lbl = lang.text(range_i18n_key(r));
            SegmentedOption::new(range_i18n_key(r), lbl)
        })
        .collect();
    let a_rs = Rc::clone(actions);
    let d_rs = dispatcher.clone();
    let range_seg = SegmentedControl::new(range_seg_opts, range_to_idx(config.range))
        .size(ControlSize::Xs)
        .tabular(true)
        .a11y_label(lang.text("widget.prediction_market.timeframe"))
        .mount_with(ui, range_seg_slot, move |idx| {
            push_action(&a_rs, &d_rs, ViewAction::SelectRange(idx_to_range(idx)));
        });

    let range_select_slot = ui.mount_box(
        monitor_left,
        LayoutStyle::default().display_none(),
        VisualStyle::default(),
    );
    let range_sel_opts = build_range_options(lang);
    let a_rsl = Rc::clone(actions);
    let d_rsl = dispatcher.clone();
    let range_select = Select::new(range_sel_opts, Some(range_to_idx(config.range)))
        .size(ControlSize::Xs)
        .fit_content(true)
        .popup_min_width(px(80.0))
        .popup_side(PopupSide::Bottom)
        .popup_align(PopupAlign::Start)
        .mount_with(ui, range_select_slot, move |idx| {
            push_action(&a_rsl, &d_rsl, ViewAction::SelectRange(idx_to_range(idx)));
        });

    let chart_mode_slot = ui.mount_box(
        monitor_left,
        LayoutStyle::default().display_none(),
        VisualStyle::default(),
    );

    let monitor_group_slot = ui.mount_box(
        monitor_left,
        LayoutStyle::default().display_none(),
        VisualStyle::default(),
    );
    let monitor_group_keys: Rc<RefCell<Vec<Option<SmolStr>>>> = Rc::new(RefCell::new(vec![None]));

    let opt_tip = lang.text("widget.prediction_market.chart_options");
    let a_opt = Rc::clone(actions);
    let d_opt = dispatcher.clone();
    let chart_options_btn = Button::icon(IconName::Sliders, opt_tip.clone())
        .tone(ButtonTone::Default)
        .size(ControlSize::Xs)
        .tooltip(opt_tip)
        .mount_with(ui, monitor_right, move || {
            push_action(&a_opt, &d_opt, ViewAction::ToggleChartOptionsPopover);
        });

    let tr_tip = lang.text("widget.prediction_market.ai_translate");
    let a_tr2 = Rc::clone(actions);
    let d_tr2 = dispatcher.clone();
    let monitor_translate_btn = Button::icon(IconName::Translate, tr_tip.clone())
        .tone(ButtonTone::Default)
        .size(ControlSize::Xs)
        .active(config.ai_translate_enabled)
        .allow_click_while_loading(true)
        .tooltip(tr_tip)
        .mount_with(ui, monitor_right, move || {
            push_action(&a_tr2, &d_tr2, ViewAction::ToggleAiTranslate);
        });

    let subpanel_toggle_slot = ui.mount_box(
        monitor_right,
        LayoutStyle::default().row().align_center().flex_shrink(0.0),
        VisualStyle::default(),
    );
    let sp_tip = subpanel_toggle_tooltip(lang, config.subpanel_open);
    let a_sp = Rc::clone(actions);
    let d_sp = dispatcher.clone();
    let subpanel_toggle_btn =
        Button::icon(subpanel_toggle_icon(config.subpanel_dock), sp_tip.clone())
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .active(config.subpanel_open)
            .tooltip(sp_tip)
            .mount_with(ui, subpanel_toggle_slot, move || {
                push_action(&a_sp, &d_sp, ViewAction::ToggleSubPanelOpen);
            });

    let summary_root = ui.mount_box(
        monitor_header_slot,
        summary_root_layout(config.mode == WidgetMode::Monitor, ch.pane_toolbar.0),
        VisualStyle::default(),
    );
    let summary_row = ui.mount_box(
        summary_root,
        summary_row_layout(ch.pane_toolbar.0, sp),
        VisualStyle::default(),
    );
    Separator::horizontal().mount(ui, summary_root);

    let sum_left = ui.mount_box(
        summary_row,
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
    let init_badge_lbl = lang.text("widget.prediction_market.oracle.active");
    let summary_badge = Badge::new(init_badge_lbl.clone())
        .tone(BadgeTone::Success)
        .mount(ui, sum_left);
    let title_ts = summary_title_ts(&theme);
    let sum_title_n = ui.mount_text_styled(
        sum_left,
        SmolStr::new_static(""),
        title_ts.clone(),
        LayoutStyle::default()
            .flex_grow(1.0)
            .flex_shrink(1.0)
            .min_width(px(0.0))
            .overflow_hidden(),
    );

    let sum_right = ui.mount_box(
        summary_row,
        LayoutStyle::default()
            .row()
            .flex_shrink(0.0)
            .align_center()
            .gap(sp.sm, px(0.0)),
        VisualStyle::default(),
    );

    let sum_kpis = ui.mount_box(
        sum_right,
        LayoutStyle::default()
            .row()
            .flex_shrink(0.0)
            .align_center()
            .gap(sp.md, px(0.0)),
        VisualStyle::default(),
    );

    let summary_kpis: [SummaryKpiSlot; SUMMARY_KPI_COUNT] =
        std::array::from_fn(|i| mount_summary_kpi_slot(ui, sum_kpis, &theme, i == 0));

    ui.window.set_tooltip(
        summary_kpis[6].slot,
        Some(lang.text("widget.prediction_market.overround_tooltip")),
    );
    ui.window.set_tooltip(
        summary_kpis[7].slot,
        Some(lang.text("widget.prediction_market.quant.implied_apy_tooltip")),
    );

    let summary_wide_slot = ui.mount_box(
        summary_kpis[0].slot,
        LayoutStyle::default().display_none(),
        VisualStyle::default(),
    );

    let summary_ext_slot = ui.mount_box(
        sum_right,
        LayoutStyle::default().display_none(),
        VisualStyle::default(),
    );
    let ext_tip = lang.text("widget.prediction_market.rules.open_external_generic");
    let a_ext = Rc::clone(actions);
    let d_ext = dispatcher.clone();
    let summary_ext_btn = Button::icon(IconName::ExternalLink, ext_tip.clone())
        .tone(ButtonTone::Ghost)
        .size(ControlSize::Xs)
        .tooltip(ext_tip)
        .mount_with(ui, summary_ext_slot, move || {
            push_action(&a_ext, &d_ext, ViewAction::OpenExternalUrl);
        });

    let oracle_banner_slot = ui.mount_box(
        monitor_header_slot,
        LayoutStyle::default().display_none(),
        VisualStyle::default(),
    );

    MonitorChrome {
        monitor_bar,
        monitor_scanner_btn,
        range_seg_slot,
        range_seg,
        range_select_slot,
        range_select,
        chart_mode_slot,
        chart_mode_seg: None,
        monitor_group_slot,
        monitor_group_select: None,
        monitor_group_keys,
        chart_options_btn,
        monitor_translate_btn,
        subpanel_toggle_slot,
        subpanel_toggle_btn,
        summary_root,
        summary_row,
        summary_badge,
        last_badge_sig: Some((init_badge_lbl, BadgeTone::Success)),
        summary_title: RetainedTextHandle::adopt(
            sum_title_n,
            RetainedTextMode::FixedBox,
            TextRole::PanelTitle,
            SmolStr::new_static(""),
            title_ts,
        ),
        summary_kpis,
        summary_wide_slot,
        summary_wide_badge: None,
        summary_wide_shown: false,
        summary_ext_slot,
        summary_ext_btn,
        oracle_banner_slot,
        oracle_banner: None,
        oracle_banner_visible: false,
        last_oracle_sig: None,
        last_group_sig: Vec::new(),
        last_group_shown: false,
        last_use_range_seg: true,
        last_chart_mode_shown: false,
        last_sub_toggle_shown: true,
        last_scanner_lbl_shown: true,
        last_ext_shown: false,
        last_summary_compact: false,
    }
}

fn mount_summary_kpi_slot(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    theme: &Theme,
    bold_val: bool,
) -> SummaryKpiSlot {
    let slot = ui.mount_box(
        parent,
        LayoutStyle::default().display_none(),
        VisualStyle::default(),
    );
    let lbl_ts = summary_kpi_lbl_ts(theme);
    let lbl_n = ui.mount_text_styled(
        slot,
        SmolStr::new_static(""),
        lbl_ts.clone(),
        LayoutStyle::default().flex_shrink(0.0),
    );
    let val_ts = summary_kpi_val_ts(theme, theme.palette.text_primary, bold_val);
    let val_n = ui.mount_text_styled(
        slot,
        SmolStr::new_static(""),
        val_ts.clone(),
        LayoutStyle::default().flex_shrink(0.0),
    );
    SummaryKpiSlot {
        slot,
        label: RetainedTextHandle::adopt(
            lbl_n,
            RetainedTextMode::IntrinsicTabularSans,
            TextRole::Meta,
            SmolStr::new_static(""),
            lbl_ts,
        ),
        value: RetainedTextHandle::adopt(
            val_n,
            RetainedTextMode::IntrinsicMono,
            TextRole::NumericCompact,
            SmolStr::new_static(""),
            val_ts,
        ),
        shown: false,
    }
}

fn mount_switch_row(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    label: SmolStr,
    initial: bool,
    disabled_tip: Option<SmolStr>,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
    action: ViewAction,
) -> (NodeId, SwitchHandle) {
    let disabled = disabled_tip.is_some();
    let a = Rc::clone(actions);
    let d = dispatcher.clone();
    let (row, sw) = SettingRow::new(label).mount_with(ctx, parent, |c, slot| {
        Switch::new(initial)
            .size(ControlSize::Xs)
            .disabled(disabled)
            .mount_with(c, slot, move || {
                push_action(&a, &d, action.clone());
            })
    });
    ctx.window.set_tooltip(row, disabled_tip.clone());
    ctx.window.set_tooltip(sw.root(), disabled_tip);
    (row, sw)
}

fn sync_switch_row(
    window: &mut Window,
    theme: &Theme,
    pair: &mut (NodeId, SwitchHandle),
    checked: bool,
    disabled_tip_update: Option<Option<SmolStr>>,
) {
    let _ = pair.1.set_checked(window, checked, theme);
    if let Some(tip) = disabled_tip_update {
        let disabled = tip.is_some();
        let _ = pair.1.set_disabled(window, disabled, theme);
        window.set_tooltip(pair.0, tip.clone());
        window.set_tooltip(pair.1.root(), tip);
    }
}

fn trend_only_disabled_tip(
    lang: &LanguageState,
    avail: ChartOptionsAvailability,
) -> Option<SmolStr> {
    if !avail.trend_active {
        Some(lang.text("widget.prediction_market.chart.trend_only_disabled_tooltip"))
    } else {
        None
    }
}

fn candles_disabled_tip(lang: &LanguageState, avail: ChartOptionsAvailability) -> Option<SmolStr> {
    if !avail.trend_active {
        Some(lang.text("widget.prediction_market.chart.trend_only_disabled_tooltip"))
    } else if !avail.has_candles {
        Some(lang.text("widget.prediction_market.chart.candles_disabled_tooltip"))
    } else {
        None
    }
}

fn volume_disabled_tip(lang: &LanguageState, avail: ChartOptionsAvailability) -> Option<SmolStr> {
    if !avail.trend_active {
        Some(lang.text("widget.prediction_market.chart.trend_only_disabled_tooltip"))
    } else if !avail.has_volume {
        Some(lang.text("widget.prediction_market.chart.volume_disabled_tooltip"))
    } else {
        None
    }
}

fn area_disabled_tip(lang: &LanguageState, avail: ChartOptionsAvailability) -> Option<SmolStr> {
    if !avail.trend_active {
        Some(lang.text("widget.prediction_market.chart.trend_only_disabled_tooltip"))
    } else if !avail.is_single_series {
        Some(lang.text("widget.prediction_market.chart.area_disabled_tooltip"))
    } else {
        None
    }
}

fn vig_disabled_tip(lang: &LanguageState, avail: ChartOptionsAvailability) -> Option<SmolStr> {
    if !avail.supports_vig {
        Some(lang.text("widget.prediction_market.chart.vig_disabled_tooltip"))
    } else {
        None
    }
}

fn est_sans_11_w(s: &str) -> f32 {
    let mut sum = 0.0f32;
    for ch in s.chars() {
        sum += if ch.is_ascii() { 7.0 } else { 12.0 };
    }
    sum
}

fn est_mono_11_w(s: &str) -> f32 {
    let mut sum = 0.0f32;
    for ch in s.chars() {
        sum += if ch.is_ascii() { 7.2 } else { 12.0 };
    }
    sum
}

fn monitor_header_slot_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .column()
        .width_percent(1.0)
        .flex_shrink(0.0);
    if shown { base } else { base.display_none() }
}

fn collect_groups(detail: Option<&PredictionEventDetail>) -> Vec<(SmolStr, SmolStr)> {
    let Some(detail) = detail else {
        return Vec::new();
    };
    let mut out: Vec<(SmolStr, SmolStr)> = Vec::new();
    for m in &detail.markets {
        if m.group_key.trim().is_empty() {
            continue;
        }
        if !out.iter().any(|(k, _)| k == &m.group_key) {
            let lbl = if m.group_label.trim().is_empty() {
                m.group_key.clone()
            } else {
                m.group_label.clone()
            };
            out.push((m.group_key.clone(), lbl));
        }
    }
    out
}

fn build_venue_options(lang: &LanguageState) -> Vec<SelectOption> {
    let mut out = Vec::with_capacity(PREDICTION_VENUES.len() + 1);
    out.push(SelectOption::new(
        "all",
        lang.text("widget.prediction_market.scanner.all_venues"),
    ));
    for v in PREDICTION_VENUES {
        out.push(
            SelectOption::new(v.as_str(), lang.text(v.display_name_key()))
                .icon(venue_brand_icon(v)),
        );
    }
    out
}

fn build_sort_options(lang: &LanguageState) -> Vec<SelectOption> {
    vec![
        SelectOption::new(
            "vol24h",
            lang.text("widget.prediction_market.scanner.sort_volume_24h"),
        ),
        SelectOption::new(
            "chg24h",
            lang.text("widget.prediction_market.scanner.sort_change_24h"),
        ),
        SelectOption::new(
            "liq",
            lang.text("widget.prediction_market.scanner.sort_liquidity"),
        ),
        SelectOption::new(
            "end",
            lang.text("widget.prediction_market.scanner.sort_end_time"),
        ),
        SelectOption::new(
            "apy",
            lang.text("widget.prediction_market.scanner.sort_implied_apy"),
        ),
        SelectOption::new(
            "spread",
            lang.text("widget.prediction_market.scanner.sort_spread"),
        ),
        SelectOption::new(
            "oi",
            lang.text("widget.prediction_market.scanner.sort_open_interest"),
        ),
    ]
}

fn build_range_options(lang: &LanguageState) -> Vec<SelectOption> {
    PredictionRange::ALL
        .iter()
        .map(|&r| {
            let lbl = lang.text(range_i18n_key(r));
            SelectOption::new(range_i18n_key(r), lbl)
        })
        .collect()
}

const fn range_i18n_key(r: PredictionRange) -> &'static str {
    match r {
        PredictionRange::Hour1 => "widget.prediction_market.range.hour_1",
        PredictionRange::Hour6 => "widget.prediction_market.range.hour_6",
        PredictionRange::Day1 => "widget.prediction_market.range.day_1",
        PredictionRange::Week1 => "widget.prediction_market.range.week_1",
        PredictionRange::Month1 => "widget.prediction_market.range.month_1",
        PredictionRange::All => "widget.prediction_market.range.all",
    }
}

const fn range_to_idx(r: PredictionRange) -> usize {
    match r {
        PredictionRange::Hour1 => 0,
        PredictionRange::Hour6 => 1,
        PredictionRange::Day1 => 2,
        PredictionRange::Week1 => 3,
        PredictionRange::Month1 => 4,
        PredictionRange::All => 5,
    }
}

const fn idx_to_range(idx: usize) -> PredictionRange {
    match idx {
        0 => PredictionRange::Hour1,
        1 => PredictionRange::Hour6,
        2 => PredictionRange::Day1,
        3 => PredictionRange::Week1,
        4 => PredictionRange::Month1,
        _ => PredictionRange::All,
    }
}

const fn venue_filter_to_idx(v: Option<VenueId>) -> usize {
    match v {
        None => 0,
        Some(VenueId::Polymarket) => 1,
        Some(VenueId::Kalshi) => 2,
        Some(VenueId::Hyperliquid) => 3,
        _ => 0,
    }
}

const fn idx_to_venue_filter(idx: usize) -> Option<VenueId> {
    match idx {
        1 => Some(VenueId::Polymarket),
        2 => Some(VenueId::Kalshi),
        3 => Some(VenueId::Hyperliquid),
        _ => None,
    }
}

const fn sort_to_idx(s: PredictionEventsSort) -> usize {
    match s {
        PredictionEventsSort::Volume24h => 0,
        PredictionEventsSort::Change24h => 1,
        PredictionEventsSort::Liquidity => 2,
        PredictionEventsSort::EndTime => 3,
        PredictionEventsSort::ImpliedApy => 4,
        PredictionEventsSort::Spread => 5,
        PredictionEventsSort::OpenInterest => 6,
    }
}

const fn idx_to_sort(idx: usize) -> PredictionEventsSort {
    match idx {
        1 => PredictionEventsSort::Change24h,
        2 => PredictionEventsSort::Liquidity,
        3 => PredictionEventsSort::EndTime,
        4 => PredictionEventsSort::ImpliedApy,
        5 => PredictionEventsSort::Spread,
        6 => PredictionEventsSort::OpenInterest,
        _ => PredictionEventsSort::Volume24h,
    }
}

const fn chart_mode_to_idx(m: ChartMode) -> usize {
    match m {
        ChartMode::Trend => 0,
        ChartMode::Distribution => 1,
    }
}

const fn idx_to_chart_mode(idx: usize) -> ChartMode {
    match idx {
        1 => ChartMode::Distribution,
        _ => ChartMode::Trend,
    }
}

const fn scale_to_idx(s: ChartScale) -> usize {
    match s {
        ChartScale::Auto => 0,
        ChartScale::ZeroToHundred => 1,
        ChartScale::Logit => 2,
    }
}

const fn idx_to_scale(idx: usize) -> ChartScale {
    match idx {
        1 => ChartScale::ZeroToHundred,
        2 => ChartScale::Logit,
        _ => ChartScale::Auto,
    }
}

const fn unit_to_idx(u: OddsUnit) -> usize {
    match u {
        OddsUnit::Percent => 0,
        OddsUnit::Cents => 1,
        OddsUnit::Decimal => 2,
        OddsUnit::American => 3,
    }
}

const fn idx_to_unit(idx: usize) -> OddsUnit {
    match idx {
        1 => OddsUnit::Cents,
        2 => OddsUnit::Decimal,
        3 => OddsUnit::American,
        _ => OddsUnit::Percent,
    }
}

const fn curve_to_idx(c: CurveStyle) -> usize {
    match c {
        CurveStyle::Linear => 0,
        CurveStyle::Step => 1,
    }
}

const fn idx_to_curve(idx: usize) -> CurveStyle {
    match idx {
        1 => CurveStyle::Step,
        _ => CurveStyle::Linear,
    }
}

const fn subpanel_toggle_icon(eff_dock: SubPanelDock) -> IconName {
    match eff_dock {
        SubPanelDock::Right => IconName::SquareHalfFill,
        SubPanelDock::Bottom => IconName::SquareHalfBottomFill,
    }
}

fn subpanel_toggle_tooltip(lang: &LanguageState, open: bool) -> SmolStr {
    if open {
        lang.text("widget.prediction_market.sub_panel_collapse")
    } else {
        lang.text("widget.prediction_market.sub_panel_expand")
    }
}

fn toolbar_mode_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .height_percent(1.0)
        .align_center()
        .justify_between()
        .gap(px(4.0), px(0.0))
        .overflow_hidden();
    if shown { base } else { base.display_none() }
}

fn summary_root_layout(shown: bool, bar_h: f32) -> LayoutStyle {
    let base = LayoutStyle::default()
        .column()
        .width_percent(1.0)
        .height(px(bar_h + 1.0))
        .flex_shrink(0.0)
        .overflow_hidden();
    if shown { base } else { base.display_none() }
}

fn summary_row_layout(bar_h: f32, sp: ui::theme::SpacingTokens) -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .height(px(bar_h))
        .flex_shrink(0.0)
        .padding(LogicalEdges::xy(sp.xs, px(0.0)))
        .align_center()
        .justify_between()
        .gap(sp.sm, px(0.0))
        .overflow_hidden()
}

fn inline_slot_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default().row().align_center().flex_shrink(0.0);
    if shown { base } else { base.display_none() }
}

fn monitor_group_slot_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .row()
        .align_center()
        .flex_grow(1.0)
        .flex_shrink(1.0)
        .min_width(px(0.0))
        .overflow_hidden();
    if shown { base } else { base.display_none() }
}

fn summary_kpi_slot_layout(shown: bool, gap_x: ui::math::LogicalPx) -> LayoutStyle {
    let base = LayoutStyle::default()
        .row()
        .align_center()
        .gap(gap_x, px(0.0))
        .flex_shrink(0.0);
    if shown { base } else { base.display_none() }
}

fn summary_title_ts(theme: &Theme) -> TextStyle {
    let mut ts = theme.text_style(TextRole::PanelTitle, theme.palette.text_primary);
    ts.align = TextAlign::Start;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

fn summary_kpi_lbl_ts(theme: &Theme) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Meta, theme.palette.text_muted);
    ts.align = TextAlign::Start;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

fn summary_kpi_val_ts(theme: &Theme, color: Color, bold: bool) -> TextStyle {
    let mut ts = theme.text_style(TextRole::NumericCompact, color);
    if bold {
        ts.font_weight = 600;
    }
    ts.align = TextAlign::Start;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

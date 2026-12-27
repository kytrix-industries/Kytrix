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
    controls::{
        button::{
            Button, ButtonHandle, ButtonTone, SegmentedControl, SegmentedControlHandle,
            SegmentedOption,
        },
        feedback::{AlertBanner, AlertBannerHandle, AlertTone, Badge, BadgeHandle, BadgeTone},
        forms::SettingRow,
        input::{SearchInput, SearchInputHandle},
        overlay::{Popover, PopoverHandle},
        pane::PaneToolbar,
        select::{Select, SelectHandle, SelectOption},
        toggle::Switch,
    },
    interaction::{PopupAlign, PopupSide},
    kit::{context::UiContext, icon::IconName, surface::Separator},
    math::{LogicalEdges, px},
    runtime::types::Dispatcher,
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextOverflow, TextStyle, TextWrap},
    theme::{ControlSize, TextRole, Theme},
    tree::NodeId,
};
use widget::services::LanguageState;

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
    view::{
        actions::{ActionSink, ViewAction, push_action, record_toolbar_rebuild},
        text_sync::FixedBoxText,
    },
};

const SUMMARY_STRIP_H_PX: f32 = 28.0;
const RANGE_SELECT_BREAKPOINT_PX: f32 = 680.0;
const CHART_MODE_INLINE_BREAKPOINT_PX: f32 = 500.0;
const WIDE_DOCK_BREAKPOINT_PX: f32 = 840.0;
const SUBPANEL_TOGGLE_BREAKPOINT_PX: f32 = 520.0;
const SCANNER_VENUE_BREAKPOINT_PX: f32 = 520.0;
const SCANNER_SORT_BREAKPOINT_PX: f32 = 580.0;
const SCANNER_CAT_BREAKPOINT_PX: f32 = 680.0;
const SUMMARY_VOL_BREAKPOINT_PX: f32 = 560.0;
const SUMMARY_LIQ_BREAKPOINT_PX: f32 = 680.0;
const SUMMARY_QUANT_BREAKPOINT_PX: f32 = 900.0;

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

#[derive(Clone, Debug, PartialEq, Eq)]
struct OracleBannerSig {
    tone: AlertTone,
    message: SmolStr,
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
}

struct MonitorChrome {
    monitor_bar: NodeId,
    monitor_scanner_btn: ButtonHandle,
    monitor_drill_slot: NodeId,
    monitor_drill_btn: ButtonHandle,
    monitor_group_slot: NodeId,
    monitor_group_select: Option<SelectHandle>,
    monitor_group_keys: Rc<RefCell<Vec<Option<SmolStr>>>>,
    range_seg_slot: NodeId,
    range_seg: SegmentedControlHandle,
    range_select_slot: NodeId,
    range_select: SelectHandle,
    chart_mode_slot: NodeId,
    chart_mode_seg: Option<SegmentedControlHandle>,
    chart_options_btn: ButtonHandle,
    monitor_translate_btn: ButtonHandle,
    dock_slot: NodeId,
    dock_btn: ButtonHandle,
    subpanel_toggle_slot: NodeId,
    subpanel_toggle_btn: ButtonHandle,
    summary_root: NodeId,
    summary_badge: BadgeHandle,
    summary_title: FixedBoxText,
    summary_prob: FixedBoxText,
    summary_wide_slot: NodeId,
    summary_wide_badge: Option<BadgeHandle>,
    summary_wide_shown: bool,
    summary_change: FixedBoxText,
    summary_vol_slot: NodeId,
    summary_vol: FixedBoxText,
    summary_liq_slot: NodeId,
    summary_liq: FixedBoxText,
    summary_countdown_slot: NodeId,
    summary_countdown: FixedBoxText,
    summary_oi_slot: NodeId,
    summary_oi: FixedBoxText,
    summary_overround_slot: NodeId,
    summary_overround: FixedBoxText,
    summary_apy_slot: NodeId,
    summary_apy: FixedBoxText,
    summary_ext_slot: NodeId,
    summary_ext_btn: ButtonHandle,
    summary_rules_btn: ButtonHandle,
    oracle_banner_slot: NodeId,
    oracle_banner: Option<AlertBannerHandle>,
    oracle_banner_visible: bool,
    last_oracle_sig: Option<OracleBannerSig>,
    last_group_sig: Vec<SmolStr>,
    last_drill_shown: bool,
    last_group_shown: bool,
    last_use_range_seg: bool,
    last_chart_mode_shown: bool,
    last_dock_shown: bool,
    last_sub_toggle_shown: bool,
    last_scanner_lbl_shown: bool,
    last_vol_shown: bool,
    last_liq_shown: bool,
    last_cd_shown: bool,
    last_oi_shown: bool,
    last_ov_shown: bool,
    last_apy_shown: bool,
    last_ext_shown: bool,
}

pub struct ChromeView {
    body_root: NodeId,
    toolbar_root: NodeId,
    toolbar_row: NodeId,
    monitor_header_slot: NodeId,
    content_host: NodeId,
    scanner: Option<ScannerChrome>,
    monitor: Option<MonitorChrome>,
    options_popover: Option<PopoverHandle>,
    scanner_overflow_popover: Option<PopoverHandle>,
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
    ) {
        self.ensure_mode_bar(ui, lang, config, config.mode);
        let theme = ui.theme.clone();
        let window = &mut *ui.window;
        let w = if width_px.is_finite() && width_px > 0.0 {
            width_px
        } else {
            self.last_width
        };
        self.last_width = w;

        let mode_changed = self.last_mode != Some(config.mode);
        if mode_changed {
            self.last_mode = Some(config.mode);
            if let Some(s) = &self.scanner {
                let _ = window.set_layout_style(
                    s.scanner_bar,
                    toolbar_mode_layout(config.mode == WidgetMode::Scanner),
                );
            }
            if let Some(m) = &self.monitor {
                let _ = window.set_layout_style(
                    m.monitor_bar,
                    toolbar_mode_layout(config.mode == WidgetMode::Monitor),
                );
                let _ = window.set_layout_style(
                    m.summary_root,
                    summary_root_layout(config.mode == WidgetMode::Monitor),
                );
            }
            let _ = window.set_layout_style(
                self.monitor_header_slot,
                monitor_header_slot_layout(config.mode == WidgetMode::Monitor),
            );
            if config.mode == WidgetMode::Scanner {
                self.hide_oracle_banner(window);
            }
            self.close_popovers(window);
        }

        if config.mode == WidgetMode::Scanner {
            let Some(s) = &mut self.scanner else {
                return;
            };
            let show_back = has_selection;
            let _ = window.set_layout_style(s.scanner_back_slot, inline_slot_layout(show_back));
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
        } else {
            let show_scanner_lbl = w >= 560.0;
            let in_drilldown = config.drilldown_market_id.is_some();
            let groups = collect_groups(detail);
            let has_groups = groups.len() >= 2 && w >= 460.0;
            let use_range_seg = w >= RANGE_SELECT_BREAKPOINT_PX;
            let show_chart_mode = has_distribution && w >= CHART_MODE_INLINE_BREAKPOINT_PX;
            let show_dock = w >= WIDE_DOCK_BREAKPOINT_PX && config.subpanel_open;
            let show_sub_toggle = w >= SUBPANEL_TOGGLE_BREAKPOINT_PX;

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
                    .fit_content(true)
                    .popup_min_width(px(124.0))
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

            if m.last_drill_shown != in_drilldown {
                m.last_drill_shown = in_drilldown;
                let _ =
                    window.set_layout_style(m.monitor_drill_slot, inline_slot_layout(in_drilldown));
            }

            if m.last_group_shown != has_groups {
                m.last_group_shown = has_groups;
                let _ =
                    window.set_layout_style(m.monitor_group_slot, inline_slot_layout(has_groups));
            }
            let group_sig: Vec<SmolStr> = groups.iter().map(|(k, _)| k.clone()).collect();
            if m.last_group_sig != group_sig
                && let Some(sel_h) = &mut m.monitor_group_select
            {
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

            if m.last_dock_shown != show_dock {
                m.last_dock_shown = show_dock;
                let _ = window.set_layout_style(m.dock_slot, inline_slot_layout(show_dock));
            }
            m.dock_btn
                .set_icon(window, dock_icon(config.subpanel_dock), &theme);
            let dock_tip = dock_tooltip(lang, config.subpanel_dock);
            m.dock_btn.set_label(window, dock_tip.clone());
            window.set_tooltip(m.dock_btn.root(), Some(dock_tip));

            if m.last_sub_toggle_shown != show_sub_toggle {
                m.last_sub_toggle_shown = show_sub_toggle;
                let _ = window
                    .set_layout_style(m.subpanel_toggle_slot, inline_slot_layout(show_sub_toggle));
            }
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
        let show_wide = data.headline.is_some_and(|h| h.is_wide_spread) && w >= 480.0;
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

        if show_wide
            && let Some(m) = &mut self.monitor
            && m.summary_wide_badge.is_none()
        {
            let b = Badge::new(lang.text("widget.prediction_market.chart.headline_last_trade"))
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
        m.summary_badge
            .set_content(window, badge_lbl, badge_tone, &theme);

        m.summary_title
            .sync_styled(window, data.title.clone(), summary_title_ts(&theme));
        window.set_tooltip_when_truncated(
            m.summary_title.node(),
            m.summary_title.node(),
            Some(data.title.clone()),
        );

        let prob_txt = data
            .headline
            .map_or_else(|| SmolStr::new_static("--"), |h| format_odds(h.price, unit));
        m.summary_prob
            .sync_styled(window, prob_txt, summary_prob_ts(&theme));

        if m.summary_wide_shown != show_wide {
            m.summary_wide_shown = show_wide;
            let _ = window.set_layout_style(
                m.summary_wide_slot,
                if show_wide {
                    LayoutStyle::default().row().align_center().flex_shrink(0.0)
                } else {
                    LayoutStyle::default().display_none()
                },
            );
        }

        let (chg_txt, chg_col) = match data.change_24h {
            Some(d) => (format_delta_pp(d), theme.market_color(d >= 0.0)),
            None => (SmolStr::new_static("--"), p.text_dim),
        };
        m.summary_change
            .sync_styled(window, chg_txt, summary_kpi_ts(&theme, chg_col));

        let show_vol = w >= SUMMARY_VOL_BREAKPOINT_PX && data.volume_24h.is_some();
        if m.last_vol_shown != show_vol {
            m.last_vol_shown = show_vol;
            let _ = window.set_layout_style(m.summary_vol_slot, inline_slot_layout(show_vol));
        }
        if let Some(vol) = data.volume_24h {
            let txt = format_smolstr!(
                "{} {}",
                lang.text("widget.prediction_market.volume"),
                format_compact_usd(vol)
            );
            m.summary_vol
                .sync_styled(window, txt, summary_kpi_ts(&theme, p.text_secondary));
        }

        let show_liq = w >= SUMMARY_LIQ_BREAKPOINT_PX && data.liquidity.is_some();
        if m.last_liq_shown != show_liq {
            m.last_liq_shown = show_liq;
            let _ = window.set_layout_style(m.summary_liq_slot, inline_slot_layout(show_liq));
        }
        if let Some(liq) = data.liquidity {
            let txt = format_smolstr!(
                "{} {}",
                lang.text("widget.prediction_market.liquidity"),
                format_compact_usd(liq)
            );
            m.summary_liq
                .sync_styled(window, txt, summary_kpi_ts(&theme, p.text_muted));
        }

        let show_cd = w >= SUMMARY_LIQ_BREAKPOINT_PX && data.end_time_ms.is_some();
        if m.last_cd_shown != show_cd {
            m.last_cd_shown = show_cd;
            let _ = window.set_layout_style(m.summary_countdown_slot, inline_slot_layout(show_cd));
        }
        if let Some(end_ms) = data.end_time_ms {
            let cd = format_countdown_localized(now_ms, end_ms, lang);
            m.summary_countdown
                .sync_styled(window, cd, summary_kpi_ts(&theme, p.text_muted));
        }

        let show_oi = w >= SUMMARY_QUANT_BREAKPOINT_PX && data.open_interest.is_some();
        if m.last_oi_shown != show_oi {
            m.last_oi_shown = show_oi;
            let _ = window.set_layout_style(m.summary_oi_slot, inline_slot_layout(show_oi));
        }
        if let Some(oi) = data.open_interest {
            let txt = format_smolstr!(
                "{} {}",
                lang.text("widget.prediction_market.quant.open_interest_short"),
                format_compact_usd(oi)
            );
            m.summary_oi
                .sync_styled(window, txt, summary_kpi_ts(&theme, p.text_muted));
        }

        let show_ov = w >= SUMMARY_QUANT_BREAKPOINT_PX && data.overround.is_some();
        if m.last_ov_shown != show_ov {
            m.last_ov_shown = show_ov;
            let _ = window.set_layout_style(m.summary_overround_slot, inline_slot_layout(show_ov));
        }
        if let Some(ov) = data.overround {
            let sum_pct = format_overround_pct(ov.sum_prob);
            let sum_s = if ov.vig_pp.abs() >= 0.05 {
                let sign = if ov.vig_pp >= 0.0 { "+" } else { "-" };
                let mag = ov.vig_pp.abs();
                format_smolstr!("{sum_pct} ({sign}{mag:.1}%)")
            } else {
                sum_pct
            };
            let txt = lang
                .translate()
                .try_format(
                    "widget.prediction_market.quant.overround_value",
                    &[("sum", &sum_s)],
                )
                .unwrap_or(sum_s);
            let col = if ov.vig_pp.abs() > 5.0 {
                p.warning
            } else {
                p.text_muted
            };
            m.summary_overround
                .sync_styled(window, txt, summary_kpi_ts(&theme, col));
        }

        let show_apy = w >= SUMMARY_QUANT_BREAKPOINT_PX && data.implied_apy.is_some();
        if m.last_apy_shown != show_apy {
            m.last_apy_shown = show_apy;
            let _ = window.set_layout_style(m.summary_apy_slot, inline_slot_layout(show_apy));
        }
        if let Some(apy) = data.implied_apy {
            let apy_s = format_apy(apy.simple_annualized);
            let txt = lang
                .translate()
                .try_format(
                    "widget.prediction_market.quant.implied_apy_value",
                    &[("apy", &apy_s)],
                )
                .unwrap_or(apy_s);
            m.summary_apy
                .sync_styled(window, txt, summary_kpi_ts(&theme, p.accent));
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
            && let Some(end_ms) = end_time_ms
            && self.last_width >= SUMMARY_LIQ_BREAKPOINT_PX
        {
            let cd = format_countdown_localized(now_ms, end_ms, lang);
            m.summary_countdown.sync_styled(
                window,
                cd,
                summary_kpi_ts(theme, theme.palette.text_muted),
            );
        }
    }

    pub fn toggle_chart_options_popover(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        config: &PredictionMarketTabConfig,
        supports_candles: bool,
        supports_vig: bool,
        has_distribution: bool,
    ) {
        if let Some(h) = self.options_popover.take()
            && ui.window.is_alive(h.panel())
        {
            h.dismiss(ui.window);
            return;
        }
        let Some(m) = &self.monitor else {
            return;
        };
        let anchor = m.chart_options_btn.root();
        let a = Rc::clone(&self.actions);
        let d = self.dispatcher.clone();
        let cfg = config.clone();
        let handle = Popover::new()
            .side(PopupSide::Bottom)
            .align(PopupAlign::End)
            .width(px(276.0))
            .a11y_label(lang.text("widget.prediction_market.chart_options"))
            .open_anchored(
                ui,
                anchor,
                move |ctx, panel| {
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
                    SettingRow::new(lang.text("widget.prediction_market.scale_label")).mount_with(
                        ctx,
                        panel,
                        |c, slot| {
                            Select::new(scale_opts, Some(scale_to_idx(cfg.chart_scale)))
                                .size(ControlSize::Xs)
                                .width(px(116.0))
                                .popup_side(PopupSide::Bottom)
                                .popup_align(PopupAlign::End)
                                .mount_with(c, slot, move |idx| {
                                    push_action(
                                        &a_sc,
                                        &d_sc,
                                        ViewAction::SelectChartScale(idx_to_scale(idx)),
                                    );
                                });
                        },
                    );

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
                    SettingRow::new(lang.text("widget.prediction_market.unit_label")).mount_with(
                        ctx,
                        panel,
                        |c, slot| {
                            Select::new(unit_opts, Some(unit_to_idx(cfg.odds_unit)))
                                .size(ControlSize::Xs)
                                .width(px(116.0))
                                .popup_side(PopupSide::Bottom)
                                .popup_align(PopupAlign::End)
                                .mount_with(c, slot, move |idx| {
                                    push_action(
                                        &a_un,
                                        &d_un,
                                        ViewAction::SelectOddsUnit(idx_to_unit(idx)),
                                    );
                                });
                        },
                    );

                    let curve_opts = vec![
                        SelectOption::new(
                            "linear",
                            lang.text("widget.prediction_market.curve_linear"),
                        ),
                        SelectOption::new("step", lang.text("widget.prediction_market.curve_step")),
                    ];
                    let a_cv = Rc::clone(&a);
                    let d_cv = d.clone();
                    SettingRow::new(lang.text("widget.prediction_market.curve_style")).mount_with(
                        ctx,
                        panel,
                        |c, slot| {
                            Select::new(curve_opts, Some(curve_to_idx(cfg.curve_style)))
                                .size(ControlSize::Xs)
                                .width(px(116.0))
                                .popup_side(PopupSide::Bottom)
                                .popup_align(PopupAlign::End)
                                .mount_with(c, slot, move |idx| {
                                    push_action(
                                        &a_cv,
                                        &d_cv,
                                        ViewAction::SelectCurveStyle(idx_to_curve(idx)),
                                    );
                                });
                        },
                    );

                    if has_distribution {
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
                        SettingRow::new(lang.text("widget.prediction_market.chart.mode_label"))
                            .mount_with(ctx, panel, |c, slot| {
                                Select::new(mode_opts, Some(chart_mode_to_idx(cfg.chart_mode)))
                                    .size(ControlSize::Xs)
                                    .width(px(116.0))
                                    .popup_side(PopupSide::Bottom)
                                    .popup_align(PopupAlign::End)
                                    .mount_with(c, slot, move |idx| {
                                        push_action(
                                            &a_cm,
                                            &d_cm,
                                            ViewAction::SelectChartMode(idx_to_chart_mode(idx)),
                                        );
                                    });
                            });
                    }

                    Separator::horizontal().mount(ctx, panel);

                    if supports_candles {
                        mount_switch_row(
                            ctx,
                            panel,
                            lang.text("widget.prediction_market.chart.candles"),
                            cfg.show_candles,
                            &a,
                            &d,
                            ViewAction::ToggleCandles,
                        );
                    }
                    mount_switch_row(
                        ctx,
                        panel,
                        lang.text("widget.prediction_market.chart.volume_bars"),
                        cfg.show_volume,
                        &a,
                        &d,
                        ViewAction::ToggleVolume,
                    );
                    mount_switch_row(
                        ctx,
                        panel,
                        lang.text("widget.prediction_market.area_fill"),
                        cfg.show_area,
                        &a,
                        &d,
                        ViewAction::ToggleArea,
                    );
                    mount_switch_row(
                        ctx,
                        panel,
                        lang.text("widget.prediction_market.midline_50"),
                        cfg.show_midline_50,
                        &a,
                        &d,
                        ViewAction::ToggleMidline50,
                    );
                    mount_switch_row(
                        ctx,
                        panel,
                        lang.text("widget.prediction_market.spread_guides"),
                        cfg.show_bid_ask_guides,
                        &a,
                        &d,
                        ViewAction::ToggleBidAskGuides,
                    );
                    mount_switch_row(
                        ctx,
                        panel,
                        lang.text("widget.prediction_market.chart.future_dimming"),
                        cfg.show_future_dimming,
                        &a,
                        &d,
                        ViewAction::ToggleFutureDimming,
                    );
                    if supports_vig {
                        mount_switch_row(
                            ctx,
                            panel,
                            lang.text("widget.prediction_market.quant.vig_normalize"),
                            cfg.vig_normalized,
                            &a,
                            &d,
                            ViewAction::ToggleVigNormalize,
                        );
                    }
                    mount_switch_row(
                        ctx,
                        panel,
                        lang.text("widget.prediction_market.range_ruler"),
                        cfg.ruler_active,
                        &a,
                        &d,
                        ViewAction::ToggleRuler,
                    );

                    Separator::horizontal().mount(ctx, panel);
                    let a_rz = Rc::clone(&a);
                    let d_rz = d.clone();
                    Button::new(lang.text("widget.prediction_market.reset_zoom"))
                        .tone(ButtonTone::Default)
                        .size(ControlSize::Xs)
                        .full_width(true)
                        .mount_with(ctx, panel, move || {
                            push_action(&a_rz, &d_rz, ViewAction::ResetZoom);
                        });
                },
                None,
            );
        self.options_popover = Some(handle);
    }

    pub fn toggle_scanner_overflow_popover(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        config: &PredictionMarketTabConfig,
        categories: &[PredictionCategory],
    ) {
        if let Some(h) = self.scanner_overflow_popover.take()
            && ui.window.is_alive(h.panel())
        {
            h.dismiss(ui.window);
            return;
        }
        let Some(s) = &self.scanner else {
            return;
        };
        let anchor = s.scanner_overflow_btn.root();
        let a = Rc::clone(&self.actions);
        let d = self.dispatcher.clone();
        let filter = config.scanner.clone();
        let cats: Vec<PredictionCategory> = categories.to_vec();
        let handle = Popover::new()
            .side(PopupSide::Bottom)
            .align(PopupAlign::End)
            .width(px(260.0))
            .a11y_label(lang.text("widget.prediction_market.chart.more_options"))
            .open_anchored(
                ui,
                anchor,
                move |ctx, panel| {
                    let a_vn = Rc::clone(&a);
                    let d_vn = d.clone();
                    SettingRow::new(lang.text("widget.prediction_market.scanner.all_venues"))
                        .mount_with(ctx, panel, |c, slot| {
                            Select::new(
                                build_venue_options(lang),
                                Some(venue_filter_to_idx(filter.venue_filter)),
                            )
                            .size(ControlSize::Xs)
                            .width(px(124.0))
                            .popup_side(PopupSide::Bottom)
                            .popup_align(PopupAlign::End)
                            .mount_with(c, slot, move |idx| {
                                push_action(
                                    &a_vn,
                                    &d_vn,
                                    ViewAction::ScannerSelectVenue(idx_to_venue_filter(idx)),
                                );
                            });
                        });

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
                    SettingRow::new(lang.text("widget.prediction_market.scanner.all_categories"))
                        .mount_with(ctx, panel, |c, slot| {
                            Select::new(cat_opts, Some(cat_sel))
                                .size(ControlSize::Xs)
                                .width(px(124.0))
                                .popup_side(PopupSide::Bottom)
                                .popup_align(PopupAlign::End)
                                .mount_with(c, slot, move |idx| {
                                    let key = cat_keys.get(idx).cloned().flatten();
                                    push_action(
                                        &a_ct,
                                        &d_ct,
                                        ViewAction::ScannerSelectCategory(key),
                                    );
                                });
                        });

                    let a_so = Rc::clone(&a);
                    let d_so = d.clone();
                    SettingRow::new(lang.text("widget.prediction_market.scanner.sort_label"))
                        .mount_with(ctx, panel, |c, slot| {
                            Select::new(build_sort_options(lang), Some(sort_to_idx(filter.sort)))
                                .size(ControlSize::Xs)
                                .width(px(124.0))
                                .popup_side(PopupSide::Bottom)
                                .popup_align(PopupAlign::End)
                                .mount_with(c, slot, move |idx| {
                                    push_action(
                                        &a_so,
                                        &d_so,
                                        ViewAction::ScannerSelectSort(idx_to_sort(idx)),
                                    );
                                });
                        });
                },
                None,
            );
        self.scanner_overflow_popover = Some(handle);
    }

    pub fn close_popovers(&mut self, window: &mut Window) {
        if let Some(h) = self.options_popover.take() {
            h.dismiss(window);
        }
        if let Some(h) = self.scanner_overflow_popover.take() {
            h.dismiss(window);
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

        if let Some(s) = &mut self.scanner {
            s.last_cat_sig.clear();
            s.scanner_back_btn.sync_theme(window, theme);
            s.scanner_overflow_btn.sync_theme(window, theme);
            s.scanner_translate_btn.sync_theme(window, theme);
            s.scanner_refresh_btn.sync_theme(window, theme);

            let back_lbl = lang.text("widget.prediction_market.scanner.open_monitor");
            s.scanner_back_btn.set_label(window, back_lbl.clone());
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
            m.monitor_scanner_btn.sync_theme(window, theme);
            m.monitor_drill_btn.sync_theme(window, theme);
            m.chart_options_btn.sync_theme(window, theme);
            m.monitor_translate_btn.sync_theme(window, theme);
            m.dock_btn.sync_theme(window, theme);
            m.subpanel_toggle_btn.sync_theme(window, theme);
            m.summary_ext_btn.sync_theme(window, theme);
            m.summary_rules_btn.sync_theme(window, theme);

            m.monitor_translate_btn.set_label(window, tr_tip.clone());
            window.set_tooltip(m.monitor_translate_btn.root(), Some(tr_tip));

            let sc_lbl = lang.text("widget.prediction_market.scanner.back_to_scanner");
            m.monitor_scanner_btn.set_label(window, sc_lbl.clone());
            window.set_tooltip(m.monitor_scanner_btn.root(), Some(sc_lbl));

            let drill_lbl = lang.text("widget.prediction_market.back_to_compare");
            m.monitor_drill_btn.set_label(window, drill_lbl.clone());
            window.set_tooltip(m.monitor_drill_btn.root(), Some(drill_lbl));

            let opt_tip = lang.text("widget.prediction_market.chart_options");
            m.chart_options_btn.set_label(window, opt_tip.clone());
            window.set_tooltip(m.chart_options_btn.root(), Some(opt_tip));

            let dock_tip = dock_tooltip(lang, config.subpanel_dock);
            m.dock_btn.set_label(window, dock_tip.clone());
            window.set_tooltip(m.dock_btn.root(), Some(dock_tip));

            let sp_tip = subpanel_toggle_tooltip(lang, config.subpanel_open);
            m.subpanel_toggle_btn.set_label(window, sp_tip.clone());
            window.set_tooltip(m.subpanel_toggle_btn.root(), Some(sp_tip));

            let ext_tip = lang.text("widget.prediction_market.rules.open_external_generic");
            m.summary_ext_btn.set_label(window, ext_tip.clone());
            window.set_tooltip(m.summary_ext_btn.root(), Some(ext_tip));

            let rules_tip = lang.text("widget.prediction_market.rules_button");
            m.summary_rules_btn.set_label(window, rules_tip.clone());
            window.set_tooltip(m.summary_rules_btn.root(), Some(rules_tip));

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
            m.summary_prob.invalidate_style();
            m.summary_change.invalidate_style();
            m.summary_vol.invalidate_style();
            m.summary_liq.invalidate_style();
            m.summary_countdown.invalidate_style();
            m.summary_oi.invalidate_style();
            m.summary_overround.invalidate_style();
            m.summary_apy.invalidate_style();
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
    let back_lbl = lang.text("widget.prediction_market.scanner.open_monitor");
    let a_bk = Rc::clone(actions);
    let d_bk = dispatcher.clone();
    let scanner_back_btn = Button::icon(IconName::ArrowLeft, back_lbl.clone())
        .tone(ButtonTone::Default)
        .size(ControlSize::Xs)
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
        .popup_min_width(px(124.0))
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
    let p = theme.palette;
    let sp = theme.spacing;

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

    let monitor_drill_slot = ui.mount_box(
        monitor_left,
        LayoutStyle::default().display_none(),
        VisualStyle::default(),
    );
    let drill_lbl = lang.text("widget.prediction_market.back_to_compare");
    let a_dr = Rc::clone(actions);
    let d_dr = dispatcher.clone();
    let monitor_drill_btn = Button::icon(IconName::ArrowLeft, drill_lbl.clone())
        .tone(ButtonTone::Default)
        .size(ControlSize::Xs)
        .tooltip(drill_lbl)
        .mount_with(ui, monitor_drill_slot, move || {
            push_action(&a_dr, &d_dr, ViewAction::ExitDrilldown);
        });

    let monitor_group_slot = ui.mount_box(
        monitor_left,
        LayoutStyle::default().display_none(),
        VisualStyle::default(),
    );
    let monitor_group_keys: Rc<RefCell<Vec<Option<SmolStr>>>> = Rc::new(RefCell::new(vec![None]));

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
        .tooltip(tr_tip)
        .mount_with(ui, monitor_right, move || {
            push_action(&a_tr2, &d_tr2, ViewAction::ToggleAiTranslate);
        });

    let dock_slot = ui.mount_box(
        monitor_right,
        LayoutStyle::default().row().align_center().flex_shrink(0.0),
        VisualStyle::default(),
    );
    let dock_tip = dock_tooltip(lang, config.subpanel_dock);
    let a_dk = Rc::clone(actions);
    let d_dk = dispatcher.clone();
    let dock_btn = Button::icon(dock_icon(config.subpanel_dock), dock_tip.clone())
        .tone(ButtonTone::Default)
        .size(ControlSize::Xs)
        .tooltip(dock_tip)
        .mount_with(ui, dock_slot, move || {
            push_action(&a_dk, &d_dk, ViewAction::ToggleSubPanelDock);
        });

    let subpanel_toggle_slot = ui.mount_box(
        monitor_right,
        LayoutStyle::default().row().align_center().flex_shrink(0.0),
        VisualStyle::default(),
    );
    let sp_tip = subpanel_toggle_tooltip(lang, config.subpanel_open);
    let a_sp = Rc::clone(actions);
    let d_sp = dispatcher.clone();
    let subpanel_toggle_btn = Button::icon(IconName::SquareSplitHorizontal, sp_tip.clone())
        .tone(ButtonTone::Default)
        .size(ControlSize::Xs)
        .active(config.subpanel_open)
        .tooltip(sp_tip)
        .mount_with(ui, subpanel_toggle_slot, move || {
            push_action(&a_sp, &d_sp, ViewAction::ToggleSubPanelOpen);
        });

    let summary_root = ui.mount_box(
        monitor_header_slot,
        summary_root_layout(config.mode == WidgetMode::Monitor),
        VisualStyle::default(),
    );
    let summary_row = ui.mount_box(
        summary_root,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .height(px(SUMMARY_STRIP_H_PX))
            .flex_shrink(0.0)
            .padding(LogicalEdges::xy(sp.sm, px(0.0)))
            .align_center()
            .justify_between()
            .gap(sp.sm, px(0.0))
            .overflow_hidden(),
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
    let summary_badge = Badge::new(lang.text("widget.prediction_market.oracle.active"))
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
            .gap(sp.xs, px(0.0)),
        VisualStyle::default(),
    );

    let prob_ts = summary_prob_ts(&theme);
    let sum_prob_n = ui.mount_text_styled(
        sum_right,
        SmolStr::new_static("--"),
        prob_ts.clone(),
        LayoutStyle::default().width(px(52.0)).flex_shrink(0.0),
    );
    let summary_wide_slot = ui.mount_box(
        sum_right,
        LayoutStyle::default().display_none(),
        VisualStyle::default(),
    );

    let chg_ts = summary_kpi_ts(&theme, p.text_secondary);
    let sum_chg_n = ui.mount_text_styled(
        sum_right,
        SmolStr::new_static("--"),
        chg_ts.clone(),
        LayoutStyle::default().width(px(54.0)).flex_shrink(0.0),
    );

    let (summary_vol_slot, summary_vol) = mount_kpi_slot(ui, sum_right, px(76.0), &theme);
    let (summary_liq_slot, summary_liq) = mount_kpi_slot(ui, sum_right, px(72.0), &theme);
    let (summary_countdown_slot, summary_countdown) =
        mount_kpi_slot(ui, sum_right, px(64.0), &theme);
    let (summary_oi_slot, summary_oi) = mount_kpi_slot(ui, sum_right, px(68.0), &theme);
    let (summary_overround_slot, summary_overround) =
        mount_kpi_slot(ui, sum_right, px(132.0), &theme);
    let (summary_apy_slot, summary_apy) = mount_kpi_slot(ui, sum_right, px(66.0), &theme);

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

    let rules_tip = lang.text("widget.prediction_market.rules_button");
    let a_rl = Rc::clone(actions);
    let d_rl = dispatcher.clone();
    let summary_rules_btn = Button::icon(IconName::Article, rules_tip.clone())
        .tone(ButtonTone::Ghost)
        .size(ControlSize::Xs)
        .tooltip(rules_tip)
        .mount_with(ui, sum_right, move || {
            push_action(&a_rl, &d_rl, ViewAction::OpenRulesTab);
        });

    let oracle_banner_slot = ui.mount_box(
        monitor_header_slot,
        LayoutStyle::default().display_none(),
        VisualStyle::default(),
    );

    MonitorChrome {
        monitor_bar,
        monitor_scanner_btn,
        monitor_drill_slot,
        monitor_drill_btn,
        monitor_group_slot,
        monitor_group_select: None,
        monitor_group_keys,
        range_seg_slot,
        range_seg,
        range_select_slot,
        range_select,
        chart_mode_slot,
        chart_mode_seg: None,
        chart_options_btn,
        monitor_translate_btn,
        dock_slot,
        dock_btn,
        subpanel_toggle_slot,
        subpanel_toggle_btn,
        summary_root,
        summary_badge,
        summary_title: FixedBoxText::new(sum_title_n, SmolStr::new_static(""), &title_ts),
        summary_prob: FixedBoxText::new(sum_prob_n, SmolStr::new_static("--"), &prob_ts),
        summary_wide_slot,
        summary_wide_badge: None,
        summary_wide_shown: false,
        summary_change: FixedBoxText::new(sum_chg_n, SmolStr::new_static("--"), &chg_ts),
        summary_vol_slot,
        summary_vol,
        summary_liq_slot,
        summary_liq,
        summary_countdown_slot,
        summary_countdown,
        summary_oi_slot,
        summary_oi,
        summary_overround_slot,
        summary_overround,
        summary_apy_slot,
        summary_apy,
        summary_ext_slot,
        summary_ext_btn,
        summary_rules_btn,
        oracle_banner_slot,
        oracle_banner: None,
        oracle_banner_visible: false,
        last_oracle_sig: None,
        last_group_sig: Vec::new(),
        last_drill_shown: false,
        last_group_shown: false,
        last_use_range_seg: true,
        last_chart_mode_shown: false,
        last_dock_shown: true,
        last_sub_toggle_shown: true,
        last_scanner_lbl_shown: true,
        last_vol_shown: false,
        last_liq_shown: false,
        last_cd_shown: false,
        last_oi_shown: false,
        last_ov_shown: false,
        last_apy_shown: false,
        last_ext_shown: false,
    }
}

fn monitor_header_slot_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .column()
        .width_percent(1.0)
        .flex_shrink(0.0);
    if shown { base } else { base.display_none() }
}

fn mount_switch_row(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    label: SmolStr,
    initial: bool,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
    make_action: fn(bool) -> ViewAction,
) {
    let state = Rc::new(std::cell::Cell::new(initial));
    let a = Rc::clone(actions);
    let d = dispatcher.clone();
    SettingRow::new(label).mount_with(ctx, parent, |c, slot| {
        Switch::new(initial)
            .size(ControlSize::Xs)
            .mount_with(c, slot, move || {
                let next = !state.get();
                state.set(next);
                push_action(&a, &d, make_action(next));
            });
    });
}

fn mount_kpi_slot(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    width: ui::math::LogicalPx,
    theme: &Theme,
) -> (NodeId, FixedBoxText) {
    let slot = ui.mount_box(
        parent,
        LayoutStyle::default().display_none(),
        VisualStyle::default(),
    );
    let ts = summary_kpi_ts(theme, theme.palette.text_muted);
    let n = ui.mount_text_styled(
        slot,
        SmolStr::new_static(""),
        ts.clone(),
        LayoutStyle::default()
            .width(width)
            .flex_shrink(0.0)
            .overflow_hidden(),
    );
    (slot, FixedBoxText::new(n, SmolStr::new_static(""), &ts))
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
        out.push(SelectOption::new(
            v.as_str(),
            lang.text(v.display_name_key()),
        ));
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

const fn dock_icon(dock: SubPanelDock) -> IconName {
    match dock {
        SubPanelDock::Right => IconName::RowsPlusBottom,
        SubPanelDock::Bottom => IconName::ColumnsPlusRight,
    }
}

fn dock_tooltip(lang: &LanguageState, dock: SubPanelDock) -> SmolStr {
    match dock {
        SubPanelDock::Right => lang.text("widget.prediction_market.dock_bottom"),
        SubPanelDock::Bottom => lang.text("widget.prediction_market.dock_right"),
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

fn summary_root_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .column()
        .width_percent(1.0)
        .height(px(SUMMARY_STRIP_H_PX + 1.0))
        .flex_shrink(0.0)
        .overflow_hidden();
    if shown { base } else { base.display_none() }
}

fn inline_slot_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default().row().align_center().flex_shrink(0.0);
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

fn summary_prob_ts(theme: &Theme) -> TextStyle {
    let mut ts = theme
        .text_style(TextRole::Numeric, theme.palette.text_primary)
        .with_weight(600);
    ts.align = TextAlign::End;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

fn summary_kpi_ts(theme: &Theme, color: ui::color::Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::NumericCompact, color);
    ts.align = TextAlign::End;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

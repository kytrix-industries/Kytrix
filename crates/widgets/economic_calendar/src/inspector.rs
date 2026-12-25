use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use data_core::time::UnixMillis;
use i18n::t;
use kytrix_model::domains::{
    CalendarCategory, CalendarImportance, CalendarPolarity, EconomicCalendarDetail,
};
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    app::{LocalLayer, Window},
    chart::ChartContent,
    color::Color,
    controls::{
        button::{
            Button, ButtonHandle, ButtonStyle, ButtonTone, SegmentedControl,
            SegmentedControlHandle, SegmentedOption,
        },
        feedback::{Badge, BadgeHandle, BadgeTone},
        forms::SectionCard,
        navigation::{ScrollArea, ScrollAreaHandle},
        overlay::{HoverCard, ModalHandle, ModalPreset, ModalShell, PersistentHoverCardHandle},
    },
    interaction::{EventPhase, PopupAlign, PopupId, PopupSide, Propagation, RoutedEvent},
    kit::{context::UiContext, icon::IconName, surface::Separator},
    math::{LogicalEdges, LogicalPoint, LogicalPx, clamp_f32, px},
    runtime::types::Dispatcher,
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextOverflow, TextStyle, TextWrap},
    theme::{ControlSize, MarketColorScheme, TextRole, Theme},
    tree::{NodeId, ScrollAxes},
};
use widget::services::LanguageState;

use crate::{
    chart::{CachedChartGeometry, hash_history_data, outcome_color},
    clock::format_calendar_date,
    config::HistoryPeriod,
    engine::{IndexedEvent, compute_surprise},
    format::{
        format_countdown_or_elapsed, format_local_datetime, format_revised_from,
        format_revision_diff, format_utc_datetime, localized_category, localized_country_name,
    },
};

const PAST_TABLE_POOL: usize = 8;
const Y_TICK_POOL_PER_SIDE: usize = 3;
const X_TICK_POOL: usize = 5;
const CHART_HEIGHT_PX: f32 = 184.0;
const Y_AXIS_COL_WIDTH_PX: f32 = 46.0;
const X_AXIS_HEIGHT_PX: f32 = 18.0;
const HOVER_CARD_WIDTH_PX: f32 = 216.0;
const MODAL_WIDTH_PX: f32 = 600.0;

fn ls() -> LayoutStyle {
    LayoutStyle::default()
}

fn bg_vis(bg: Color, r: LogicalPx) -> VisualStyle {
    VisualStyle::default().with_background(bg).with_radius(r)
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

fn col_g(gap: f32) -> LayoutStyle {
    ls().column().gap(px(0.0), px(gap))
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
    ui.mount_box(
        parent,
        layout,
        VisualStyle::default()
            .with_background(bg)
            .with_radius(radius),
    )
}

#[derive(Clone, Debug)]
pub enum InspectorAction {
    TogglePin(SmolStr),
    CopySummary(SmolStr),
    Close,
    SelectPeriod(HistoryPeriod),
    ChartHoverMove(LogicalPoint),
    ChartHoverLeave,
    OpenSourceUrl(SmolStr),
    FilterCountry(SmolStr),
    FilterCategory(CalendarCategory),
    PlotLayoutChanged,
    ModalDismissed(PopupId),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum HistorySectionMode {
    HasHistory,
    Loading,
    Failed,
    Empty,
}

#[derive(Clone, Copy)]
struct PastRowDom {
    row: NodeId,
    date: NodeId,
    actual: NodeId,
    forecast: NodeId,
    previous: NodeId,
    surprise: NodeId,
}

#[derive(Clone, Copy)]
struct ChartHoverCardDom {
    handle: PersistentHoverCardHandle,
    title: NodeId,
    lbl_actual: NodeId,
    lbl_forecast: NodeId,
    lbl_previous: NodeId,
    lbl_surprise: NodeId,
    val_actual: NodeId,
    val_forecast: NodeId,
    val_previous: NodeId,
    val_surprise: NodeId,
}

impl ChartHoverCardDom {
    fn mount(ui: &mut UiContext<'_>, lang: &LanguageState) -> Self {
        let sp = ui.theme.spacing;
        let p = ui.theme.palette;
        let mut nodes: Option<[NodeId; 9]> = None;
        let actual_lbl = lang.text("widget.economic_calendar.actual");
        let forecast_lbl = lang.text("widget.economic_calendar.forecast");
        let previous_lbl = lang.text("widget.economic_calendar.previous");
        let surprise_lbl = lang.text("widget.economic_calendar.surprise");

        let handle = HoverCard::new()
            .side(PopupSide::Right)
            .align(PopupAlign::Start)
            .offset(12.0)
            .margin(8.0)
            .width(px(HOVER_CARD_WIDTH_PX))
            .padding(LogicalEdges::all(sp.sm))
            .animate_enter(false)
            .mount_persistent(ui, |c, root| {
                let title = c.mount_text_styled(
                    root,
                    SmolStr::new_static(""),
                    compact_text_style(
                        &c.theme,
                        TextRole::CompactLabel,
                        p.text_primary,
                        TextAlign::Start,
                    ),
                    LayoutStyle::default().width_percent(1.0),
                );
                c.window.set_pointer_transparent(title, true);
                let div = Separator::horizontal().mount(c, root);
                c.window.set_pointer_transparent(div, true);

                let mk_row = |c: &mut UiContext<'_>, lbl_text: SmolStr| -> (NodeId, NodeId) {
                    let row =
                        mount_box_plain(c, root, row_w(sp.sm.0).justify_between().align_center());
                    c.window.set_pointer_transparent(row, true);
                    let l = c.mount_text_styled(
                        row,
                        lbl_text,
                        compact_text_style(
                            &c.theme,
                            TextRole::Meta,
                            p.text_muted,
                            TextAlign::Start,
                        ),
                        LayoutStyle::default().flex_shrink(0.0),
                    );
                    c.window.set_pointer_transparent(l, true);
                    let v = c.mount_text_styled(
                        row,
                        SmolStr::new_static(""),
                        compact_text_style(
                            &c.theme,
                            TextRole::NumericCompact,
                            p.text_primary,
                            TextAlign::End,
                        ),
                        LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
                    );
                    c.window.set_pointer_transparent(v, true);
                    (l, v)
                };

                let (la, va) = mk_row(c, actual_lbl);
                let (lf, vf) = mk_row(c, forecast_lbl);
                let (lp, vp) = mk_row(c, previous_lbl);
                let (ls_node, vs) = mk_row(c, surprise_lbl);
                nodes = Some([title, la, lf, lp, ls_node, va, vf, vp, vs]);
            });

        let [
            title,
            lbl_actual,
            lbl_forecast,
            lbl_previous,
            lbl_surprise,
            val_actual,
            val_forecast,
            val_previous,
            val_surprise,
        ] = nodes.expect("chart hover card nodes");

        Self {
            handle,
            title,
            lbl_actual,
            lbl_forecast,
            lbl_previous,
            lbl_surprise,
            val_actual,
            val_forecast,
            val_previous,
            val_surprise,
        }
    }

    fn show_point(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        point: &crate::chart::ChartPointGeom,
        screen_pos: LogicalPoint,
    ) {
        let title_str = match &point.reference {
            Some(r) if !r.trim().is_empty() => {
                format_smolstr!("{} ({})", point.date_label, r.trim())
            }
            _ => point.date_label.clone(),
        };
        let p = theme.palette;
        let act_col = outcome_color(point.outcome, theme, p.text_primary);
        let sup_col = outcome_color(point.outcome, theme, p.text_secondary);

        window.set_text_paint_only(self.title, title_str);
        window.set_text_paint_only(self.val_actual, point.actual_display.clone());
        window.set_text_color(self.val_actual, act_col);
        window.set_text_paint_only(self.val_forecast, point.forecast_display.clone());
        window.set_text_paint_only(self.val_previous, point.previous_display.clone());
        window.set_text_paint_only(self.val_surprise, point.surprise_display.clone());
        window.set_text_color(self.val_surprise, sup_col);

        self.handle.show_at_point(window, screen_pos, None, theme);
    }

    fn move_to(&mut self, window: &mut Window, theme: &Theme, screen_pos: LogicalPoint) {
        self.handle.show_at_point(window, screen_pos, None, theme);
    }

    fn hide(&mut self, window: &mut Window, theme: &Theme) {
        self.handle.hide(window, theme);
    }

    fn refresh_theme_and_locale(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
    ) {
        self.handle.apply_theme(window, theme);
        let p = theme.palette;
        window.set_text_color(self.title, p.text_primary);
        window.set_text_color(self.lbl_actual, p.text_muted);
        window.set_text_color(self.lbl_forecast, p.text_muted);
        window.set_text_color(self.lbl_previous, p.text_muted);
        window.set_text_color(self.lbl_surprise, p.text_muted);
        window.set_text_color(self.val_forecast, p.text_secondary);
        window.set_text_color(self.val_previous, p.text_secondary);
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
    }

    fn unmount(&mut self, window: &mut Window) {
        self.handle.unmount(window);
    }
}

pub struct InspectorBodyDom {
    scroll_area: ScrollAreaHandle,
    title_node: NodeId,
    imp_wrap: NodeId,
    meta_text_node: NodeId,
    category_badge: BadgeHandle,
    imp_bars: [NodeId; 3],
    pin_btn: ButtonHandle,
    copy_btn: ButtonHandle,
    close_btn: Option<ButtonHandle>,
    local_time_node: NodeId,
    utc_time_node: NodeId,
    countdown_node: NodeId,
    actual_lbl: NodeId,
    actual_val: NodeId,
    surprise_val: NodeId,
    forecast_lbl: NodeId,
    forecast_val: NodeId,
    previous_lbl: NodeId,
    previous_val: NodeId,
    revised_val: NodeId,
    chart_header_lbl: NodeId,
    period_seg: SegmentedControlHandle,
    chart_legend_row: NodeId,
    legend_surprise_swatch: NodeId,
    legend_surprise_lbl: NodeId,
    legend_actual_swatch: NodeId,
    legend_actual_lbl: NodeId,
    legend_forecast_dashes: [NodeId; 2],
    legend_forecast_lbl: NodeId,
    left_y_axis_col: NodeId,
    left_y_divider: NodeId,
    plot_box: NodeId,
    right_y_divider: NodeId,
    right_y_axis_col: NodeId,
    x_axis_divider: NodeId,
    base_chart_node: NodeId,
    crosshair_chart_node: NodeId,
    left_y_ticks: [NodeId; Y_TICK_POOL_PER_SIDE],
    right_y_ticks: [NodeId; Y_TICK_POOL_PER_SIDE],
    x_ticks: [NodeId; X_TICK_POOL],
    last_left_y: [f32; Y_TICK_POOL_PER_SIDE],
    last_right_y: [f32; Y_TICK_POOL_PER_SIDE],
    last_x: [f32; X_TICK_POOL],
    plot_width_hint: f32,
    detail_status_node: NodeId,
    chart_card: NodeId,
    chart_hover: ChartHoverCardDom,
    chart_geom: CachedChartGeometry,
    hovered_point_idx: Option<usize>,
    last_hover_cursor: Option<LogicalPoint>,
    last_detail_arc: Option<Arc<EconomicCalendarDetail>>,
    last_detail_hash: u64,
    last_past_table_arc: Option<Arc<EconomicCalendarDetail>>,
    last_past_table_polarity: Option<CalendarPolarity>,
    last_past_table_scheme: Option<MarketColorScheme>,
    past_card: NodeId,
    past_header_lbl: NodeId,
    past_col_headers: [NodeId; 5],
    past_rows: [PastRowDom; PAST_TABLE_POOL],
    last_history_mode: Option<HistorySectionMode>,
    last_detail_status_text: SmolStr,
    desc_section: NodeId,
    desc_header_lbl: NodeId,
    desc_body_node: NodeId,
    source_row: NodeId,
    source_label_node: NodeId,
    source_name_node: NodeId,
    source_btn: ButtonHandle,
    quick_country_btn: ButtonHandle,
    quick_category_btn: ButtonHandle,
    active_event_id: Rc<RefCell<Option<SmolStr>>>,
    active_country: Rc<RefCell<Option<SmolStr>>>,
    active_category: Rc<RefCell<Option<CalendarCategory>>>,
    active_source_url: Rc<RefCell<Option<SmolStr>>>,
    last_countdown_text: SmolStr,
}

impl InspectorBodyDom {
    pub fn mount(
        ui: &mut UiContext<'_>,
        parent: NodeId,
        lang: &LanguageState,
        show_close_btn: bool,
        period: HistoryPeriod,
        plot_width_hint: f32,
        dispatcher: Dispatcher,
        actions: Rc<RefCell<Vec<InspectorAction>>>,
    ) -> Self {
        let theme = ui.theme.clone();
        let p = theme.palette;
        let sp = theme.spacing;

        let active_event_id: Rc<RefCell<Option<SmolStr>>> = Rc::new(RefCell::new(None));
        let active_country: Rc<RefCell<Option<SmolStr>>> = Rc::new(RefCell::new(None));
        let active_category: Rc<RefCell<Option<CalendarCategory>>> = Rc::new(RefCell::new(None));
        let active_source_url: Rc<RefCell<Option<SmolStr>>> = Rc::new(RefCell::new(None));

        let scroll_area = ScrollArea::new()
            .axes(ScrollAxes::Vertical)
            .layout(
                ls().column()
                    .fill()
                    .min_size(px(0.0), px(0.0))
                    .overflow_hidden(),
            )
            .mount(ui, parent);

        let content = mount_box_plain(
            ui,
            scroll_area.viewport(),
            col_w(sp.sm.0)
                .padding(LogicalEdges::all(sp.sm))
                .min_width(px(0.0)),
        );

        let hdr_top = mount_box_plain(ui, content, row_w(sp.xs.0).justify_between());
        let mut title_ts = theme.text_style(TextRole::SectionTitle, p.text_primary);
        title_ts.wrap = TextWrap::Word;
        let title_node = ui.mount_text_styled(
            hdr_top,
            SmolStr::new_static(""),
            title_ts,
            ls().flex_grow(1.0).flex_shrink(1.0).min_width(px(0.0)),
        );

        let hdr_btns = mount_box_plain(ui, hdr_top, row_c(sp.xxs.0).flex_shrink(0.0));
        let eid_pin = Rc::clone(&active_event_id);
        let q_pin = Rc::clone(&actions);
        let pin_btn = Button::icon(
            IconName::Star,
            lang.text("widget.economic_calendar.pin_event"),
        )
        .size(ControlSize::Xs)
        .style(ButtonStyle::TintOnly)
        .mount_with(ui, hdr_btns, move || {
            if let Some(eid) = eid_pin.borrow().clone() {
                q_pin.borrow_mut().push(InspectorAction::TogglePin(eid));
            }
        });

        let eid_copy = Rc::clone(&active_event_id);
        let q_copy = Rc::clone(&actions);
        let copy_btn = Button::icon(
            IconName::Copy,
            lang.text("widget.economic_calendar.copy_summary"),
        )
        .size(ControlSize::Xs)
        .style(ButtonStyle::TintOnly)
        .mount_with(ui, hdr_btns, move || {
            if let Some(eid) = eid_copy.borrow().clone() {
                q_copy.borrow_mut().push(InspectorAction::CopySummary(eid));
            }
        });

        let close_btn = show_close_btn.then(|| {
            let q_close = Rc::clone(&actions);
            Button::icon(IconName::Close, lang.text("common.close"))
                .size(ControlSize::Xs)
                .style(ButtonStyle::TintOnly)
                .mount_with(ui, hdr_btns, move || {
                    q_close.borrow_mut().push(InspectorAction::Close);
                })
        });

        let meta_row = mount_box_plain(ui, content, row_w(sp.xs.0).align_center().wrap());
        let imp_wrap = mount_box_plain(ui, meta_row, row_c(2.0).flex_shrink(0.0));
        let imp_bars = std::array::from_fn(|idx| {
            let h = match idx {
                0 => 6.0,
                1 => 9.0,
                _ => 12.0,
            };
            box_bg(
                ui,
                imp_wrap,
                ls().size(px(3.0), px(h)).flex_shrink(0.0),
                p.text_dim,
                theme.radius.none,
            )
        });
        let meta_text_node = ui.mount_text_styled(
            meta_row,
            SmolStr::new_static(""),
            compact_text_style(&theme, TextRole::Meta, p.text_secondary, TextAlign::Start),
            ls().flex_shrink(1.0).min_width(px(0.0)),
        );
        let category_badge = Badge::new("").tone(BadgeTone::Neutral).mount(ui, meta_row);

        let time_row = mount_box_plain(ui, content, row_w(sp.sm.0).align_center().wrap());
        let local_time_node = ui.mount_text_styled(
            time_row,
            SmolStr::new_static(""),
            compact_text_style(
                &theme,
                TextRole::NumericCompact,
                p.text_secondary,
                TextAlign::Start,
            ),
            ls(),
        );
        let utc_time_node = ui.mount_text_styled(
            time_row,
            SmolStr::new_static(""),
            compact_text_style(
                &theme,
                TextRole::NumericCompact,
                p.text_muted,
                TextAlign::Start,
            ),
            ls(),
        );
        let countdown_node = ui.mount_text_styled(
            time_row,
            SmolStr::new_static(""),
            compact_text_style(&theme, TextRole::NumericCompact, p.accent, TextAlign::End),
            ls().flex_grow(1.0),
        );

        let kpi_card = SectionCard::new()
            .padding(LogicalEdges::all(sp.sm))
            .gap(sp.xs)
            .mount(ui, content);
        let kpi_row = mount_box_plain(ui, kpi_card, row_w(sp.sm.0));

        let mk_kpi_col = |ui: &mut UiContext<'_>, label_key: &str| -> (NodeId, NodeId, NodeId) {
            let col = mount_box_plain(
                ui,
                kpi_row,
                col_g(sp.xxs.0)
                    .flex_grow(1.0)
                    .flex_basis(px(0.0))
                    .min_width(px(0.0)),
            );
            let lbl = ui.mount_text_styled(
                col,
                lang.text(label_key),
                compact_text_style(&theme, TextRole::Meta, p.text_muted, TextAlign::Start),
                ls(),
            );
            let val = ui.mount_text_styled(
                col,
                SmolStr::new_static("--"),
                compact_text_style(&theme, TextRole::Numeric, p.text_primary, TextAlign::Start),
                ls(),
            );
            let sub = ui.mount_text_styled(
                col,
                SmolStr::new_static(""),
                compact_text_style(
                    &theme,
                    TextRole::NumericCompact,
                    p.text_muted,
                    TextAlign::Start,
                ),
                ls().display_none(),
            );
            (lbl, val, sub)
        };
        let (actual_lbl, actual_val, surprise_val) =
            mk_kpi_col(ui, "widget.economic_calendar.actual");
        let (forecast_lbl, forecast_val, forecast_sub) =
            mk_kpi_col(ui, "widget.economic_calendar.forecast");
        let _ = forecast_sub;
        let (previous_lbl, previous_val, revised_val) =
            mk_kpi_col(ui, "widget.economic_calendar.previous");

        let detail_status_node = ui.mount_text_styled(
            content,
            SmolStr::new_static(""),
            compact_text_style(&theme, TextRole::Meta, p.text_muted, TextAlign::Start),
            ls().display_none(),
        );

        let chart_card = SectionCard::new()
            .padding(LogicalEdges::all(sp.sm))
            .gap(sp.xs)
            .mount(ui, content);

        let chart_hdr = mount_box_plain(
            ui,
            chart_card,
            row_w(sp.sm.0).align_center().justify_between(),
        );
        let chart_header_lbl = ui.mount_text_styled(
            chart_hdr,
            lang.text("widget.economic_calendar.past_releases"),
            compact_text_style(
                &theme,
                TextRole::ControlLabel,
                p.text_secondary,
                TextAlign::Start,
            ),
            ls(),
        );
        let period_options: Vec<SegmentedOption> = HistoryPeriod::ALL
            .iter()
            .map(|per| SegmentedOption::new(per.label_key(), lang.text(per.label_key())))
            .collect();
        let init_period_idx = HistoryPeriod::ALL
            .iter()
            .position(|&per| per == period)
            .unwrap_or(0);
        let q_period = Rc::clone(&actions);
        let period_seg = SegmentedControl::new(period_options, init_period_idx)
            .size(ControlSize::Xs)
            .mount_with(ui, chart_hdr, move |idx| {
                if let Some(&per) = HistoryPeriod::ALL.get(idx) {
                    q_period
                        .borrow_mut()
                        .push(InspectorAction::SelectPeriod(per));
                }
            });

        let chart_outer = mount_box_plain(
            ui,
            chart_card,
            col_g(4.0).width_percent(1.0).min_width(px(0.0)),
        );
        let chart_legend_row = mount_box_plain(
            ui,
            chart_outer,
            row_w(sp.sm.0).justify_between().align_center().wrap(),
        );
        let legend_left = mount_box_plain(ui, chart_legend_row, row_c(sp.xs.0).flex_shrink(0.0));
        let legend_surprise_swatch = box_bg(
            ui,
            legend_left,
            ls().size(px(8.0), px(8.0)).flex_shrink(0.0),
            p.market_up,
            theme.radius.base,
        );
        let legend_surprise_lbl = ui.mount_text_styled(
            legend_left,
            lang.text("widget.economic_calendar.chart_legend_surprise"),
            compact_text_style(&theme, TextRole::Meta, p.text_secondary, TextAlign::Start),
            ls(),
        );

        let legend_right = mount_box_plain(ui, chart_legend_row, row_c(sp.sm.0).flex_shrink(0.0));
        let legend_actual_grp = mount_box_plain(ui, legend_right, row_c(sp.xs.0).flex_shrink(0.0));
        let legend_actual_swatch = box_bg(
            ui,
            legend_actual_grp,
            ls().size(px(6.0), px(6.0)).flex_shrink(0.0),
            p.chart_series[0],
            theme.radius.pill,
        );
        let legend_actual_lbl = ui.mount_text_styled(
            legend_actual_grp,
            lang.text("widget.economic_calendar.chart_legend_actual"),
            compact_text_style(&theme, TextRole::Meta, p.text_secondary, TextAlign::Start),
            ls(),
        );
        let legend_forecast_grp =
            mount_box_plain(ui, legend_right, row_c(sp.xs.0).flex_shrink(0.0));
        let legend_forecast_dash_row =
            mount_box_plain(ui, legend_forecast_grp, row_c(2.0).flex_shrink(0.0));
        let legend_forecast_dashes = std::array::from_fn(|_| {
            box_bg(
                ui,
                legend_forecast_dash_row,
                ls().size(px(4.0), px(1.5)).flex_shrink(0.0),
                p.text_muted.with_opacity(0.75),
                theme.radius.none,
            )
        });
        let legend_forecast_lbl = ui.mount_text_styled(
            legend_forecast_grp,
            lang.text("widget.economic_calendar.chart_legend_forecast"),
            compact_text_style(&theme, TextRole::Meta, p.text_secondary, TextAlign::Start),
            ls(),
        );

        let plot_row = mount_box_plain(ui, chart_outer, row_w(0.0).height(px(CHART_HEIGHT_PX)));
        let left_y_axis_col = mount_box_plain(
            ui,
            plot_row,
            ls().column()
                .width(px(Y_AXIS_COL_WIDTH_PX))
                .height_percent(1.0)
                .flex_shrink(0.0)
                .relative()
                .overflow_hidden(),
        );
        let left_y_ticks = std::array::from_fn(|_| {
            let n = ui.mount_text_styled(
                left_y_axis_col,
                SmolStr::new_static(""),
                compact_text_style(
                    &theme,
                    TextRole::NumericCompact,
                    p.text_muted,
                    TextAlign::End,
                )
                .tabular(),
                ls().display_none(),
            );
            ui.window.set_pointer_transparent(n, true);
            n
        });
        let left_y_divider = box_bg(
            ui,
            plot_row,
            ls().width(px(1.0)).height_percent(1.0).flex_shrink(0.0),
            p.divider,
            theme.radius.none,
        );

        let plot_box = ui.mount_box(
            plot_row,
            ls().flex_grow(1.0)
                .height_percent(1.0)
                .min_width(px(0.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ui.set_cursor(plot_box, Cursor::Crosshair);

        let base_chart_node = ui.mount_chart(plot_box, ChartContent::default(), ls().fill());
        ui.set_local_layer(base_chart_node, LocalLayer::Base);
        ui.window.set_pointer_transparent(base_chart_node, true);

        let crosshair_chart_node = ui.mount_chart(
            plot_box,
            ChartContent::default(),
            ls().absolute().inset_all(px(0.0)),
        );
        ui.set_local_layer(crosshair_chart_node, LocalLayer::Overlay);
        ui.window
            .set_pointer_transparent(crosshair_chart_node, true);

        let right_y_divider = box_bg(
            ui,
            plot_row,
            ls().width(px(1.0)).height_percent(1.0).flex_shrink(0.0),
            p.divider,
            theme.radius.none,
        );
        let right_y_axis_col = mount_box_plain(
            ui,
            plot_row,
            ls().column()
                .width(px(Y_AXIS_COL_WIDTH_PX))
                .height_percent(1.0)
                .flex_shrink(0.0)
                .relative()
                .overflow_hidden(),
        );
        let right_y_ticks = std::array::from_fn(|_| {
            let n = ui.mount_text_styled(
                right_y_axis_col,
                SmolStr::new_static(""),
                compact_text_style(
                    &theme,
                    TextRole::NumericCompact,
                    p.text_muted,
                    TextAlign::Start,
                )
                .tabular(),
                ls().display_none(),
            );
            ui.window.set_pointer_transparent(n, true);
            n
        });

        let x_axis_divider = box_bg(
            ui,
            chart_outer,
            ls().width_percent(1.0).height(px(1.0)).flex_shrink(0.0),
            p.divider,
            theme.radius.none,
        );
        let x_axis_wrap = mount_box_plain(
            ui,
            chart_outer,
            row_w(0.0)
                .height(px(X_AXIS_HEIGHT_PX))
                .flex_shrink(0.0)
                .overflow_hidden(),
        );
        let _left_x_spacer = mount_box_plain(
            ui,
            x_axis_wrap,
            ls().width(px(Y_AXIS_COL_WIDTH_PX + 1.0))
                .height_percent(1.0)
                .flex_shrink(0.0),
        );
        let x_axis_box = mount_box_plain(
            ui,
            x_axis_wrap,
            ls().row()
                .flex_grow(1.0)
                .height_percent(1.0)
                .min_width(px(0.0))
                .relative()
                .overflow_hidden(),
        );
        let x_ticks = std::array::from_fn(|_| {
            let n = ui.mount_text_styled(
                x_axis_box,
                SmolStr::new_static(""),
                compact_text_style(
                    &theme,
                    TextRole::NumericCompact,
                    p.text_muted,
                    TextAlign::Center,
                )
                .tabular(),
                ls().display_none(),
            );
            ui.window.set_pointer_transparent(n, true);
            n
        });
        let _right_x_spacer = mount_box_plain(
            ui,
            x_axis_wrap,
            ls().width(px(Y_AXIS_COL_WIDTH_PX + 1.0))
                .height_percent(1.0)
                .flex_shrink(0.0),
        );

        let last_reported_size = Rc::new(Cell::new((0.0_f32, 0.0_f32)));
        let q_layout = Rc::clone(&actions);
        let disp_layout = dispatcher.clone();
        ui.window.on_layout_change(plot_box, move |geom, _| {
            let w = geom.world_rect.size.width.value();
            let h = geom.world_rect.size.height.value();
            if !(w.is_finite() && h.is_finite() && w > 24.0 && h > 24.0) {
                return;
            }
            let (pw, ph) = last_reported_size.get();
            if (w - pw).abs() > 0.5 || (h - ph).abs() > 0.5 {
                last_reported_size.set((w, h));
                q_layout
                    .borrow_mut()
                    .push(InspectorAction::PlotLayoutChanged);
                disp_layout.wake();
            }
        });

        let last_scroll_y = Cell::new(0.0_f32);
        let q_scroll_hide = Rc::clone(&actions);
        ui.window
            .on_scroll_change_owned(scroll_area.viewport(), plot_box, move |st, _| {
                let y = st.offset.y.0;
                if y.is_finite() && (y - last_scroll_y.get()).abs() > 0.25 {
                    last_scroll_y.set(y);
                    q_scroll_hide
                        .borrow_mut()
                        .push(InspectorAction::ChartHoverLeave);
                    dispatcher.wake();
                }
            });

        let q_hover = Rc::clone(&actions);
        let q_leave = Rc::clone(&actions);
        ui.window
            .on_event(plot_box, EventPhase::Target, move |ev, _| {
                match ev.event {
                    RoutedEvent::PointerMove { position, .. }
                    | RoutedEvent::PointerEnter { position } => {
                        q_hover
                            .borrow_mut()
                            .push(InspectorAction::ChartHoverMove(position));
                    }
                    RoutedEvent::PointerLeave => {
                        q_leave.borrow_mut().push(InspectorAction::ChartHoverLeave);
                    }
                    _ => {}
                }
                Propagation::Continue
            });

        let chart_hover = ChartHoverCardDom::mount(ui, lang);

        let past_card = SectionCard::new()
            .padding(LogicalEdges::all(sp.sm))
            .gap(sp.xs)
            .mount(ui, content);
        let past_header_lbl = ui.mount_text_styled(
            past_card,
            lang.text("widget.economic_calendar.past_releases"),
            compact_text_style(
                &theme,
                TextRole::ControlLabel,
                p.text_secondary,
                TextAlign::Start,
            ),
            ls(),
        );
        let past_hdr_row = mount_box_plain(
            ui,
            past_card,
            row_w(sp.xs.0).height(px(20.0)).align_center(),
        );
        let past_col_headers = [
            mount_table_cell(
                ui,
                past_hdr_row,
                lang.text("widget.economic_calendar.date"),
                p.text_muted,
                TextRole::Meta,
                TextAlign::Start,
                1.3,
            ),
            mount_table_cell(
                ui,
                past_hdr_row,
                lang.text("widget.economic_calendar.actual"),
                p.text_muted,
                TextRole::Meta,
                TextAlign::End,
                1.0,
            ),
            mount_table_cell(
                ui,
                past_hdr_row,
                lang.text("widget.economic_calendar.forecast"),
                p.text_muted,
                TextRole::Meta,
                TextAlign::End,
                1.0,
            ),
            mount_table_cell(
                ui,
                past_hdr_row,
                lang.text("widget.economic_calendar.previous"),
                p.text_muted,
                TextRole::Meta,
                TextAlign::End,
                1.0,
            ),
            mount_table_cell(
                ui,
                past_hdr_row,
                lang.text("widget.economic_calendar.surprise"),
                p.text_muted,
                TextRole::Meta,
                TextAlign::End,
                1.0,
            ),
        ];
        let past_rows = std::array::from_fn(|_| {
            let row = mount_box_plain(ui, past_card, ls().display_none());
            let date = mount_table_cell(
                ui,
                row,
                SmolStr::new_static(""),
                p.text_secondary,
                TextRole::NumericCompact,
                TextAlign::Start,
                1.3,
            );
            let actual = mount_table_cell(
                ui,
                row,
                SmolStr::new_static(""),
                p.text_primary,
                TextRole::NumericCompact,
                TextAlign::End,
                1.0,
            );
            let forecast = mount_table_cell(
                ui,
                row,
                SmolStr::new_static(""),
                p.text_muted,
                TextRole::NumericCompact,
                TextAlign::End,
                1.0,
            );
            let previous = mount_table_cell(
                ui,
                row,
                SmolStr::new_static(""),
                p.text_muted,
                TextRole::NumericCompact,
                TextAlign::End,
                1.0,
            );
            let surprise = mount_table_cell(
                ui,
                row,
                SmolStr::new_static(""),
                p.text_secondary,
                TextRole::NumericCompact,
                TextAlign::End,
                1.0,
            );
            PastRowDom {
                row,
                date,
                actual,
                forecast,
                previous,
                surprise,
            }
        });

        let desc_section = SectionCard::new()
            .padding(LogicalEdges::all(sp.sm))
            .gap(sp.xs)
            .mount(ui, content);
        let desc_header_lbl = ui.mount_text_styled(
            desc_section,
            lang.text("widget.economic_calendar.description"),
            compact_text_style(
                &theme,
                TextRole::ControlLabel,
                p.text_secondary,
                TextAlign::Start,
            ),
            ls(),
        );
        let mut desc_ts = theme.text_style(TextRole::Body, p.text_secondary);
        desc_ts.wrap = TextWrap::Word;
        let desc_body_node = ui.mount_text_styled(
            desc_section,
            SmolStr::new_static(""),
            desc_ts,
            ls().width_percent(1.0),
        );

        let source_row = mount_box_plain(ui, desc_section, row_w(sp.xs.0).align_center().wrap());
        let source_label_node = ui.mount_text_styled(
            source_row,
            lang.text("widget.economic_calendar.source"),
            compact_text_style(&theme, TextRole::Meta, p.text_muted, TextAlign::Start),
            ls(),
        );
        let source_name_node = ui.mount_text_styled(
            source_row,
            SmolStr::new_static(""),
            compact_text_style(&theme, TextRole::Meta, p.text_primary, TextAlign::Start),
            ls().flex_grow(1.0).min_width(px(0.0)),
        );
        let url_ref = Rc::clone(&active_source_url);
        let q_url = Rc::clone(&actions);
        let source_btn = Button::new(lang.text("widget.economic_calendar.open_source"))
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Xs)
            .trailing_icon(IconName::ExternalLink)
            .mount_with(ui, source_row, move || {
                if let Some(url) = url_ref.borrow().clone() {
                    q_url.borrow_mut().push(InspectorAction::OpenSourceUrl(url));
                }
            });

        let quick_row = mount_box_plain(ui, content, row_w(sp.xs.0).wrap());
        let qc_ref = Rc::clone(&active_country);
        let q_qc = Rc::clone(&actions);
        let quick_country_btn = Button::new("")
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .leading_icon(IconName::Filter)
            .mount_with(ui, quick_row, move || {
                if let Some(cc) = qc_ref.borrow().clone() {
                    q_qc.borrow_mut().push(InspectorAction::FilterCountry(cc));
                }
            });

        let qcat_ref = Rc::clone(&active_category);
        let q_qcat = Rc::clone(&actions);
        let quick_category_btn = Button::new("")
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .leading_icon(IconName::Filter)
            .mount_with(ui, quick_row, move || {
                if let Some(cat) = *qcat_ref.borrow() {
                    q_qcat
                        .borrow_mut()
                        .push(InspectorAction::FilterCategory(cat));
                }
            });

        let plot_width_hint = if plot_width_hint.is_finite() && plot_width_hint > 24.0 {
            plot_width_hint
        } else {
            320.0
        };

        Self {
            scroll_area,
            title_node,
            imp_wrap,
            meta_text_node,
            category_badge,
            imp_bars,
            pin_btn,
            copy_btn,
            close_btn,
            local_time_node,
            utc_time_node,
            countdown_node,
            actual_lbl,
            actual_val,
            surprise_val,
            forecast_lbl,
            forecast_val,
            previous_lbl,
            previous_val,
            revised_val,
            chart_header_lbl,
            period_seg,
            chart_legend_row,
            legend_surprise_swatch,
            legend_surprise_lbl,
            legend_actual_swatch,
            legend_actual_lbl,
            legend_forecast_dashes,
            legend_forecast_lbl,
            left_y_axis_col,
            left_y_divider,
            plot_box,
            right_y_divider,
            right_y_axis_col,
            x_axis_divider,
            base_chart_node,
            crosshair_chart_node,
            left_y_ticks,
            right_y_ticks,
            x_ticks,
            last_left_y: [f32::NAN; Y_TICK_POOL_PER_SIDE],
            last_right_y: [f32::NAN; Y_TICK_POOL_PER_SIDE],
            last_x: [f32::NAN; X_TICK_POOL],
            plot_width_hint,
            detail_status_node,
            chart_card,
            chart_hover,
            chart_geom: CachedChartGeometry::new(),
            hovered_point_idx: None,
            last_hover_cursor: None,
            last_detail_arc: None,
            last_detail_hash: 0,
            last_past_table_arc: None,
            last_past_table_polarity: None,
            last_past_table_scheme: None,
            past_card,
            past_header_lbl,
            past_col_headers,
            past_rows,
            last_history_mode: None,
            last_detail_status_text: SmolStr::new_static(""),
            desc_section,
            desc_header_lbl,
            desc_body_node,
            source_row,
            source_label_node,
            source_name_node,
            source_btn,
            quick_country_btn,
            quick_category_btn,
            active_event_id,
            active_country,
            active_category,
            active_source_url,
            last_countdown_text: SmolStr::new_static(""),
        }
    }

    pub fn sync_event(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        event: &IndexedEvent,
        detail: Option<&Arc<EconomicCalendarDetail>>,
        detail_loading: bool,
        detail_failed: bool,
        pinned: bool,
        period: HistoryPeriod,
        zone: UtcOffset,
        now_ms: UnixMillis,
    ) -> bool {
        let translate = lang.translate();
        let p = theme.palette;

        *self.active_event_id.borrow_mut() = Some(event.raw.event_id.clone());
        *self.active_country.borrow_mut() = Some(event.country_upper.clone());
        *self.active_category.borrow_mut() = Some(event.raw.category);

        let full_title = match &event.raw.reference {
            Some(r) if !r.trim().is_empty() => format_smolstr!("{} ({})", event.raw.name, r.trim()),
            _ => event.raw.name.clone(),
        };
        let _ = window.set_text(self.title_node, full_title);

        let country_name = localized_country_name(event.country_upper.as_str(), translate);
        let meta = match event.currency_upper.as_deref() {
            Some(cur) => format_smolstr!("{} · {} · {}", event.country_upper, country_name, cur),
            None => format_smolstr!("{} · {}", event.country_upper, country_name),
        };
        let _ = window.set_text(self.meta_text_node, meta);

        let cat_label = localized_category(event.raw.category, translate);
        self.category_badge
            .set_content(window, cat_label.clone(), BadgeTone::Neutral, theme);

        let filled_bars = match event.raw.importance {
            CalendarImportance::High => 3,
            CalendarImportance::Medium => 2,
            CalendarImportance::Low => 1,
            CalendarImportance::Unspecified => 0,
        };
        let active_bar_col = match event.raw.importance {
            CalendarImportance::High => p.danger,
            CalendarImportance::Medium => p.warning,
            CalendarImportance::Low => p.info,
            CalendarImportance::Unspecified => p.text_dim,
        };
        for (idx, &bar_node) in self.imp_bars.iter().enumerate() {
            let col = if idx < filled_bars {
                active_bar_col
            } else {
                p.text_dim.with_opacity(0.35)
            };
            let _ = window.set_visual_style(bar_node, bg_vis(col, theme.radius.none));
        }

        self.pin_btn.set_icon(
            window,
            if pinned {
                IconName::StarFill
            } else {
                IconName::Star
            },
            theme,
        );
        self.pin_btn.set_active(window, pinned, theme);
        let pin_tip = if pinned {
            lang.text("widget.economic_calendar.unpin_event")
        } else {
            lang.text("widget.economic_calendar.pin_event")
        };
        window.set_tooltip(self.pin_btn.root(), Some(pin_tip.clone()));
        window.set_a11y_label(self.pin_btn.root(), pin_tip);

        let local_str =
            format_local_datetime(event.raw.date, event.raw.seconds_of_day, zone, translate);
        let utc_str = format_utc_datetime(event.raw.date, event.raw.seconds_of_day, translate);
        let _ = window.set_text(
            self.local_time_node,
            t!(
                translate,
                "widget.economic_calendar.local_time",
                time = local_str
            ),
        );
        let _ = window.set_text(
            self.utc_time_node,
            t!(
                translate,
                "widget.economic_calendar.utc_time",
                time = utc_str
            ),
        );
        self.sync_countdown_only(window, event, now_ms, lang);

        let act_str = event
            .raw
            .actual
            .as_ref()
            .map_or_else(|| SmolStr::new_static("--"), |v| v.display.clone());
        let act_col = outcome_color(event.beat_outcome, theme, p.text_primary);
        let _ = window.set_text(self.actual_val, act_str);
        window.set_text_color(self.actual_val, act_col);

        if let Some(sup) = event.surprise_display.as_ref().filter(|s| !s.is_empty()) {
            let _ = window.set_layout_style(self.surprise_val, ls());
            let _ = window.set_text(self.surprise_val, sup.clone());
            window.set_text_color(self.surprise_val, act_col);
        } else {
            let _ = window.set_layout_style(self.surprise_val, ls().display_none());
        }

        let fc_str = event
            .raw
            .forecast
            .as_ref()
            .map_or_else(|| SmolStr::new_static("--"), |v| v.display.clone());
        let _ = window.set_text(self.forecast_val, fc_str);

        let prev_str = event
            .raw
            .previous
            .as_ref()
            .map_or_else(|| SmolStr::new_static("--"), |v| v.display.clone());
        let _ = window.set_text(self.previous_val, prev_str);

        if let (Some(initial), Some(rev)) = (
            event.raw.revised_previous.as_ref(),
            event.raw.previous.as_ref(),
        ) {
            let _ = window.set_layout_style(self.revised_val, ls());
            let _ = window.set_text(self.revised_val, format_revision_diff(initial, rev));
        } else if let Some(initial) = event.raw.revised_previous.as_ref() {
            let _ = window.set_layout_style(self.revised_val, ls());
            let _ = window.set_text(self.revised_val, format_revised_from(initial, translate));
        } else {
            let _ = window.set_layout_style(self.revised_val, ls().display_none());
        }

        let period_idx = HistoryPeriod::ALL
            .iter()
            .position(|&per| per == period)
            .unwrap_or(0);
        let _ = self.period_seg.set_selected(window, period_idx, theme);

        let history = detail.map_or(&[][..], |d| d.history.as_slice());
        self.period_seg
            .set_disabled(window, history.is_empty(), theme);

        let mode = if !history.is_empty() {
            HistorySectionMode::HasHistory
        } else if detail_loading {
            HistorySectionMode::Loading
        } else if detail_failed {
            HistorySectionMode::Failed
        } else {
            HistorySectionMode::Empty
        };

        let chart_rebuilt = if mode == HistorySectionMode::HasHistory {
            if self.last_history_mode != Some(HistorySectionMode::HasHistory) {
                let _ = window.set_layout_style(self.detail_status_node, ls().display_none());
                let _ = window.set_layout_style(
                    self.chart_card,
                    col_w(theme.spacing.xs.0).padding(LogicalEdges::all(theme.spacing.sm)),
                );
                let _ = window.set_layout_style(
                    self.past_card,
                    col_w(theme.spacing.xs.0).padding(LogicalEdges::all(theme.spacing.sm)),
                );
            }

            let measured_geom = window.node_geometry(self.plot_box);
            let plot_w = measured_geom
                .map(|g| g.world_rect.size.width.value())
                .filter(|&w| w.is_finite() && w > 24.0)
                .unwrap_or(self.plot_width_hint);
            let plot_h = measured_geom
                .map(|g| g.world_rect.size.height.value())
                .filter(|&h| h.is_finite() && h > 24.0)
                .unwrap_or(CHART_HEIGHT_PX);

            let data_hash = if let Some(d) = detail {
                if self
                    .last_detail_arc
                    .as_ref()
                    .is_some_and(|prev| Arc::ptr_eq(prev, d))
                {
                    self.last_detail_hash
                } else {
                    let h = hash_history_data(history);
                    self.last_detail_arc = Some(Arc::clone(d));
                    self.last_detail_hash = h;
                    h
                }
            } else {
                self.last_detail_arc = None;
                self.last_detail_hash = 0;
                hash_history_data(history)
            };

            let rebuilt = self.chart_geom.rebuild_if_needed_with_hash(
                history,
                data_hash,
                period,
                event.raw.polarity,
                plot_w,
                plot_h,
                theme,
            );
            if rebuilt {
                crate::view::bump_chart_base_rebuild();
                self.hovered_point_idx = None;
                self.last_hover_cursor = None;
                window.set_chart(self.base_chart_node, self.chart_geom.take_base_content());
                window.set_chart(self.crosshair_chart_node, ChartContent::default());
                self.chart_hover.hide(window, theme);
                self.sync_chart_ticks(window, theme);
            }

            let past_table_same = detail.is_some_and(|d| {
                self.last_past_table_arc
                    .as_ref()
                    .is_some_and(|prev| Arc::ptr_eq(prev, d))
            }) && self.last_past_table_polarity == Some(event.raw.polarity)
                && self.last_past_table_scheme == Some(theme.config.market_scheme);
            if !past_table_same {
                self.sync_past_table(window, theme, history, event.raw.polarity);
                self.last_past_table_arc = detail.cloned();
                self.last_past_table_polarity = Some(event.raw.polarity);
                self.last_past_table_scheme = Some(theme.config.market_scheme);
            }
            rebuilt
        } else {
            if self.last_history_mode != Some(mode) {
                let _ = window.set_layout_style(self.chart_card, ls().display_none());
                let _ = window.set_layout_style(self.past_card, ls().display_none());
                self.chart_geom.clear();
                self.hovered_point_idx = None;
                self.last_hover_cursor = None;
                self.last_detail_arc = None;
                self.last_detail_hash = 0;
                self.last_past_table_arc = None;
                self.last_past_table_polarity = None;
                self.last_past_table_scheme = None;
                window.set_chart(self.base_chart_node, ChartContent::default());
                window.set_chart(self.crosshair_chart_node, ChartContent::default());
                self.chart_hover.hide(window, theme);
            }
            match mode {
                HistorySectionMode::Loading | HistorySectionMode::Failed => {
                    let msg = if mode == HistorySectionMode::Loading {
                        lang.text("widget.economic_calendar.loading_detail")
                    } else {
                        lang.text("widget.economic_calendar.detail_unavailable")
                    };
                    if self.last_history_mode != Some(mode) {
                        let _ = window
                            .set_layout_style(self.detail_status_node, ls().width_percent(1.0));
                    }
                    if self.last_detail_status_text != msg {
                        self.last_detail_status_text = msg.clone();
                        let _ = window.set_text(self.detail_status_node, msg);
                    }
                }
                HistorySectionMode::Empty => {
                    if self.last_history_mode != Some(HistorySectionMode::Empty) {
                        let _ =
                            window.set_layout_style(self.detail_status_node, ls().display_none());
                        if !self.last_detail_status_text.is_empty() {
                            self.last_detail_status_text = SmolStr::new_static("");
                            let _ =
                                window.set_text(self.detail_status_node, SmolStr::new_static(""));
                        }
                    }
                }
                HistorySectionMode::HasHistory => {}
            }
            false
        };
        self.last_history_mode = Some(mode);

        let desc_text = detail
            .and_then(|d| d.description.as_ref())
            .map(|s| s.trim())
            .filter(|s| !s.is_empty());
        if let Some(desc) = desc_text {
            let _ = window.set_layout_style(self.desc_body_node, ls().width_percent(1.0));
            let _ = window.set_text(self.desc_body_node, SmolStr::new(desc));
        } else {
            let _ = window.set_layout_style(self.desc_body_node, ls().display_none());
        }

        let src_name = detail
            .and_then(|d| d.source.as_ref())
            .map(|s| s.trim())
            .filter(|s| !s.is_empty());
        let src_url = detail
            .and_then(|d| d.source_url.as_ref())
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(SmolStr::new);
        *self.active_source_url.borrow_mut() = src_url.clone();

        if src_name.is_some() || src_url.is_some() {
            let _ = window.set_layout_style(
                self.source_row,
                row_w(theme.spacing.xs.0).align_center().wrap(),
            );
            let _ = window.set_text(
                self.source_name_node,
                src_name.map_or_else(SmolStr::default, SmolStr::new),
            );
            let _ = window.set_layout_style(
                self.source_btn.root(),
                if src_url.is_some() {
                    row_c(theme.spacing.xs.0)
                        .height(ControlSize::Xs.height())
                        .padding(LogicalEdges::xy(ControlSize::Xs.pad_x(), px(0.0)))
                        .justify_center()
                } else {
                    ls().display_none()
                },
            );
        } else {
            let _ = window.set_layout_style(self.source_row, ls().display_none());
        }

        let show_desc_section = desc_text.is_some() || src_name.is_some() || src_url.is_some();
        let _ = window.set_layout_style(
            self.desc_section,
            if show_desc_section {
                col_w(theme.spacing.xs.0).padding(LogicalEdges::all(theme.spacing.sm))
            } else {
                ls().display_none()
            },
        );

        let qc_lbl = t!(
            translate,
            "widget.economic_calendar.only_this_country",
            country = event.country_upper
        );
        let qcat_lbl = t!(
            translate,
            "widget.economic_calendar.only_this_category",
            category = cat_label
        );
        let _ = self.quick_country_btn.set_label(window, qc_lbl);
        let _ = self.quick_category_btn.set_label(window, qcat_lbl);

        chart_rebuilt
    }

    pub fn sync_countdown_only(
        &mut self,
        window: &mut Window,
        event: &IndexedEvent,
        now_ms: UnixMillis,
        lang: &LanguageState,
    ) {
        let next = format_countdown_or_elapsed(event.at_ms, now_ms.as_i64(), lang.translate());
        if next != self.last_countdown_text {
            self.last_countdown_text = next.clone();
            window.set_text_paint_only(self.countdown_node, next);
        }
    }

    pub fn handle_chart_hover(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        screen_pos: LogicalPoint,
    ) {
        if !(screen_pos.x.0.is_finite() && screen_pos.y.0.is_finite()) {
            self.clear_chart_hover(window, theme);
            return;
        }
        let r = window.node_screen_rect(self.plot_box);
        let rw = r.size.width.value();
        let rh = r.size.height.value();
        if !(rw.is_finite() && rh.is_finite() && rw > 1.0 && rh > 1.0) {
            self.clear_chart_hover(window, theme);
            return;
        }
        let lx = screen_pos.x.value() - r.origin.x.value();
        let ly = screen_pos.y.value() - r.origin.y.value();
        let Some(idx) = self.chart_geom.hit_test(lx, ly) else {
            self.clear_chart_hover(window, theme);
            return;
        };
        if self.hovered_point_idx == Some(idx) && self.chart_hover.handle.is_visible() {
            if let Some(prev) = self.last_hover_cursor
                && (screen_pos.x.0 - prev.x.0).abs() < 0.5
                && (screen_pos.y.0 - prev.y.0).abs() < 0.5
            {
                return;
            }
            self.last_hover_cursor = Some(screen_pos);
            self.chart_hover.move_to(window, theme, screen_pos);
            return;
        }
        let Some(point) = self.chart_geom.points.get(idx) else {
            self.clear_chart_hover(window, theme);
            return;
        };
        self.hovered_point_idx = Some(idx);
        self.last_hover_cursor = Some(screen_pos);
        let overlay = self.chart_geom.build_crosshair_overlay(idx, theme);
        window.set_chart(self.crosshair_chart_node, overlay);
        self.chart_hover
            .show_point(window, theme, point, screen_pos);
    }

    pub fn clear_chart_hover(&mut self, window: &mut Window, theme: &Theme) {
        self.last_hover_cursor = None;
        if self.hovered_point_idx.take().is_some() {
            window.set_chart(self.crosshair_chart_node, ChartContent::default());
        }
        self.chart_hover.hide(window, theme);
    }

    pub fn plot_size_changed(&self, window: &Window) -> bool {
        let Some(geom) = window.node_geometry(self.plot_box) else {
            return false;
        };
        let w = geom.world_rect.size.width.value();
        let h = geom.world_rect.size.height.value();
        if !(w.is_finite() && h.is_finite() && w > 24.0 && h > 24.0) {
            return false;
        }
        (w - self.chart_geom.width).abs() > 0.5 || (h - self.chart_geom.height).abs() > 0.5
    }

    pub fn apply_theme_and_locale(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
    ) {
        let p = theme.palette;
        self.scroll_area.sync_theme(window, theme);
        let _ = window.set_visual_style(self.plot_box, VisualStyle::default());
        let period_labels: Vec<SmolStr> = HistoryPeriod::ALL
            .iter()
            .map(|per| lang.text(per.label_key()))
            .collect();
        let _ = self.period_seg.set_labels(window, &period_labels);
        self.period_seg.sync_theme(window, theme);

        let _ = window.set_text(
            self.legend_surprise_lbl,
            lang.text("widget.economic_calendar.chart_legend_surprise"),
        );
        let _ = window.set_text(
            self.legend_actual_lbl,
            lang.text("widget.economic_calendar.chart_legend_actual"),
        );
        let _ = window.set_text(
            self.legend_forecast_lbl,
            lang.text("widget.economic_calendar.chart_legend_forecast"),
        );
        window.set_text_color(self.legend_surprise_lbl, p.text_secondary);
        window.set_text_color(self.legend_actual_lbl, p.text_secondary);
        window.set_text_color(self.legend_forecast_lbl, p.text_secondary);
        let _ = window.set_visual_style(
            self.legend_surprise_swatch,
            bg_vis(p.market_up, theme.radius.base),
        );
        let _ = window.set_visual_style(
            self.legend_actual_swatch,
            bg_vis(p.chart_series[0], theme.radius.pill),
        );
        for &dash in &self.legend_forecast_dashes {
            let _ = window.set_visual_style(
                dash,
                VisualStyle::default().with_background(p.text_muted.with_opacity(0.75)),
            );
        }
        for div in [
            self.left_y_divider,
            self.right_y_divider,
            self.x_axis_divider,
        ] {
            let _ = window.set_visual_style(div, VisualStyle::default().with_background(p.divider));
        }
        window.set_text_color(self.title_node, p.text_primary);
        window.set_text_color(self.meta_text_node, p.text_secondary);
        window.set_text_color(self.local_time_node, p.text_secondary);
        window.set_text_color(self.utc_time_node, p.text_muted);
        window.set_text_color(self.countdown_node, p.accent);
        window.set_text_color(self.actual_lbl, p.text_muted);
        window.set_text_color(self.forecast_lbl, p.text_muted);
        window.set_text_color(self.previous_lbl, p.text_muted);
        window.set_text_color(self.forecast_val, p.text_primary);
        window.set_text_color(self.previous_val, p.text_primary);
        window.set_text_color(self.revised_val, p.text_muted);
        window.set_text_color(self.chart_header_lbl, p.text_secondary);
        window.set_text_color(self.past_header_lbl, p.text_secondary);
        window.set_text_color(self.desc_header_lbl, p.text_secondary);
        window.set_text_color(self.desc_body_node, p.text_secondary);
        window.set_text_color(self.source_label_node, p.text_muted);
        window.set_text_color(self.source_name_node, p.text_primary);
        window.set_text_color(self.detail_status_node, p.text_muted);
        if let Some(mode) = self.last_history_mode
            && matches!(
                mode,
                HistorySectionMode::Loading | HistorySectionMode::Failed
            )
        {
            let msg = if mode == HistorySectionMode::Loading {
                lang.text("widget.economic_calendar.loading_detail")
            } else {
                lang.text("widget.economic_calendar.detail_unavailable")
            };
            self.last_detail_status_text = msg.clone();
            let _ = window.set_text(self.detail_status_node, msg);
        }

        let pin_tip = if self.pin_btn.active() {
            lang.text("widget.economic_calendar.unpin_event")
        } else {
            lang.text("widget.economic_calendar.pin_event")
        };
        window.set_tooltip(self.pin_btn.root(), Some(pin_tip.clone()));
        window.set_a11y_label(self.pin_btn.root(), pin_tip);
        let copy_tip = lang.text("widget.economic_calendar.copy_summary");
        window.set_tooltip(self.copy_btn.root(), Some(copy_tip.clone()));
        window.set_a11y_label(self.copy_btn.root(), copy_tip);
        if let Some(close_btn) = &self.close_btn {
            let close_tip = lang.text("common.close");
            window.set_tooltip(close_btn.root(), Some(close_tip.clone()));
            window.set_a11y_label(close_btn.root(), close_tip);
        }
        let _ = window.set_text(
            self.actual_lbl,
            lang.text("widget.economic_calendar.actual"),
        );
        let _ = window.set_text(
            self.forecast_lbl,
            lang.text("widget.economic_calendar.forecast"),
        );
        let _ = window.set_text(
            self.previous_lbl,
            lang.text("widget.economic_calendar.previous"),
        );
        let _ = window.set_text(
            self.chart_header_lbl,
            lang.text("widget.economic_calendar.past_releases"),
        );
        let _ = window.set_text(
            self.past_header_lbl,
            lang.text("widget.economic_calendar.past_releases"),
        );
        let _ = window.set_text(
            self.desc_header_lbl,
            lang.text("widget.economic_calendar.description"),
        );
        let _ = window.set_text(
            self.source_label_node,
            lang.text("widget.economic_calendar.source"),
        );
        let _ = self
            .source_btn
            .set_label(window, lang.text("widget.economic_calendar.open_source"));

        let col_keys = [
            "widget.economic_calendar.date",
            "widget.economic_calendar.actual",
            "widget.economic_calendar.forecast",
            "widget.economic_calendar.previous",
            "widget.economic_calendar.surprise",
        ];
        for (node, key) in self.past_col_headers.iter().zip(col_keys) {
            let _ = window.set_text(*node, lang.text(key));
            window.set_text_color(*node, p.text_muted);
        }
        for &n in &self.left_y_ticks {
            window.set_text_color(n, p.text_muted);
        }
        for &n in &self.right_y_ticks {
            window.set_text_color(n, p.text_muted);
        }
        for &n in &self.x_ticks {
            window.set_text_color(n, p.text_muted);
        }
        self.chart_hover
            .refresh_theme_and_locale(window, theme, lang);
        self.chart_geom.invalidate();
        self.last_past_table_arc = None;
        self.last_past_table_scheme = None;
    }

    pub fn unmount(&mut self, window: &mut Window) {
        self.chart_hover.unmount(window);
    }

    pub fn plot_box_node(&self) -> NodeId {
        self.plot_box
    }

    pub fn chart_build_count(&self) -> u64 {
        self.chart_geom.build_count
    }

    pub fn base_chart_node(&self) -> NodeId {
        self.base_chart_node
    }

    pub fn crosshair_chart_node(&self) -> NodeId {
        self.crosshair_chart_node
    }

    pub fn chart_hover_card_root(&self) -> Option<NodeId> {
        self.chart_hover
            .handle
            .is_visible()
            .then_some(self.chart_hover.handle.root())
    }

    pub fn chart_points_len(&self) -> usize {
        self.chart_geom.points.len()
    }

    pub fn chart_point_x(&self, index: usize) -> Option<f32> {
        self.chart_geom.points.get(index).map(|pt| pt.x)
    }

    pub fn period_buttons(&self) -> &[NodeId] {
        self.period_seg.buttons()
    }

    pub fn source_btn_node(&self) -> NodeId {
        self.source_btn.root()
    }

    pub fn quick_country_btn_node(&self) -> NodeId {
        self.quick_country_btn.root()
    }

    pub fn quick_category_btn_node(&self) -> NodeId {
        self.quick_category_btn.root()
    }

    pub const fn left_y_axis_node(&self) -> NodeId {
        self.left_y_axis_col
    }

    pub const fn right_y_axis_node(&self) -> NodeId {
        self.right_y_axis_col
    }

    pub const fn left_y_tick_nodes(&self) -> &[NodeId; Y_TICK_POOL_PER_SIDE] {
        &self.left_y_ticks
    }

    pub const fn right_y_tick_nodes(&self) -> &[NodeId; Y_TICK_POOL_PER_SIDE] {
        &self.right_y_ticks
    }

    pub const fn chart_legend_row_node(&self) -> NodeId {
        self.chart_legend_row
    }

    pub const fn imp_bars_node(&self) -> NodeId {
        self.imp_wrap
    }

    pub const fn imp_bar_nodes(&self) -> [NodeId; 3] {
        self.imp_bars
    }

    pub const fn meta_text_node(&self) -> NodeId {
        self.meta_text_node
    }

    pub const fn category_badge_node(&self) -> NodeId {
        self.category_badge.root()
    }

    pub fn pin_btn_node(&self) -> NodeId {
        self.pin_btn.root()
    }

    pub fn copy_btn_node(&self) -> NodeId {
        self.copy_btn.root()
    }

    pub const fn chart_geom(&self) -> &CachedChartGeometry {
        &self.chart_geom
    }

    pub const fn chart_card_node(&self) -> NodeId {
        self.chart_card
    }

    pub const fn past_card_node(&self) -> NodeId {
        self.past_card
    }

    pub const fn detail_status_node(&self) -> NodeId {
        self.detail_status_node
    }

    fn sync_chart_ticks(&mut self, window: &mut Window, _theme: &Theme) {
        let plot_w = if self.chart_geom.width.is_finite() && self.chart_geom.width > 24.0 {
            self.chart_geom.width
        } else {
            self.plot_width_hint
        };
        let plot_h = if self.chart_geom.height.is_finite() && self.chart_geom.height > 24.0 {
            self.chart_geom.height
        } else {
            CHART_HEIGHT_PX
        };
        let max_top = (plot_h - 14.0).max(0.0);

        let mut left_idx = 0usize;
        for &(y, ref label) in &self.chart_geom.left_y_ticks {
            if left_idx >= self.left_y_ticks.len() {
                break;
            }
            if !y.is_finite() {
                continue;
            }
            let top = clamp_f32(y - 7.0, 0.0, max_top);
            let node = self.left_y_ticks[left_idx];
            if !self.last_left_y[left_idx].is_finite()
                || (self.last_left_y[left_idx] - top).abs() > 0.25
            {
                self.last_left_y[left_idx] = top;
                let _ = window.set_layout_style(
                    node,
                    ls().absolute()
                        .inset_xy(px(2.0), px(top))
                        .width(px(Y_AXIS_COL_WIDTH_PX - 6.0)),
                );
            }
            window.set_text_paint_only(node, label.clone());
            left_idx += 1;
        }
        while left_idx < self.left_y_ticks.len() {
            if self.last_left_y[left_idx].is_finite() {
                self.last_left_y[left_idx] = f32::NAN;
                let _ = window.set_layout_style(self.left_y_ticks[left_idx], ls().display_none());
                window.set_text_paint_only(self.left_y_ticks[left_idx], SmolStr::new_static(""));
            }
            left_idx += 1;
        }

        let mut right_idx = 0usize;
        for &(y, ref label) in &self.chart_geom.right_y_ticks {
            if right_idx >= self.right_y_ticks.len() {
                break;
            }
            if !y.is_finite() {
                continue;
            }
            let top = clamp_f32(y - 7.0, 0.0, max_top);
            let node = self.right_y_ticks[right_idx];
            if !self.last_right_y[right_idx].is_finite()
                || (self.last_right_y[right_idx] - top).abs() > 0.25
            {
                self.last_right_y[right_idx] = top;
                let _ = window.set_layout_style(
                    node,
                    ls().absolute()
                        .inset_xy(px(4.0), px(top))
                        .width(px(Y_AXIS_COL_WIDTH_PX - 6.0)),
                );
            }
            window.set_text_paint_only(node, label.clone());
            right_idx += 1;
        }
        while right_idx < self.right_y_ticks.len() {
            if self.last_right_y[right_idx].is_finite() {
                self.last_right_y[right_idx] = f32::NAN;
                let _ = window.set_layout_style(self.right_y_ticks[right_idx], ls().display_none());
                window.set_text_paint_only(self.right_y_ticks[right_idx], SmolStr::new_static(""));
            }
            right_idx += 1;
        }

        let max_left = (plot_w - 72.0).max(0.0);
        let mut x_idx = 0usize;
        for &(x, ref label) in &self.chart_geom.x_ticks {
            if x_idx >= self.x_ticks.len() {
                break;
            }
            if !x.is_finite() {
                continue;
            }
            let left = clamp_f32(x - 36.0, 0.0, max_left);
            let node = self.x_ticks[x_idx];
            if !self.last_x[x_idx].is_finite() || (self.last_x[x_idx] - left).abs() > 0.25 {
                self.last_x[x_idx] = left;
                let _ = window.set_layout_style(
                    node,
                    ls().absolute().inset_xy(px(left), px(2.0)).width(px(72.0)),
                );
            }
            window.set_text_paint_only(node, label.clone());
            x_idx += 1;
        }
        while x_idx < self.x_ticks.len() {
            if self.last_x[x_idx].is_finite() {
                self.last_x[x_idx] = f32::NAN;
                let _ = window.set_layout_style(self.x_ticks[x_idx], ls().display_none());
                window.set_text_paint_only(self.x_ticks[x_idx], SmolStr::new_static(""));
            }
            x_idx += 1;
        }
    }

    fn sync_past_table(
        &self,
        window: &mut Window,
        theme: &Theme,
        history: &[kytrix_model::domains::CalendarHistoryPoint],
        polarity: CalendarPolarity,
    ) {
        let mut sorted = history.to_vec();
        sorted.sort_by_key(|a| std::cmp::Reverse(a.date));
        let p = theme.palette;
        let sp = theme.spacing;

        for (slot_idx, row_dom) in self.past_rows.iter().enumerate() {
            let Some(pt) = sorted.get(slot_idx) else {
                let _ = window.set_layout_style(row_dom.row, ls().display_none());
                continue;
            };
            let _ = window
                .set_layout_style(row_dom.row, row_w(sp.xs.0).height(px(22.0)).align_center());
            window.set_text_paint_only(row_dom.date, format_calendar_date(pt.date));
            let act = pt
                .actual
                .as_ref()
                .map_or_else(|| SmolStr::new_static("--"), |v| v.display.clone());
            let fc = pt
                .forecast
                .as_ref()
                .map_or_else(|| SmolStr::new_static("--"), |v| v.display.clone());
            let prev = pt
                .previous
                .as_ref()
                .map_or_else(|| SmolStr::new_static("--"), |v| v.display.clone());
            let (_, outcome, sup_disp) =
                compute_surprise(pt.actual.as_ref(), pt.forecast.as_ref(), polarity);
            let sup = sup_disp.unwrap_or_else(|| SmolStr::new_static("--"));
            let col = outcome_color(outcome, theme, p.text_primary);

            window.set_text_paint_only(row_dom.actual, act);
            window.set_text_color(row_dom.actual, col);
            window.set_text_paint_only(row_dom.forecast, fc);
            window.set_text_paint_only(row_dom.previous, prev);
            window.set_text_paint_only(row_dom.surprise, sup);
            window.set_text_color(
                row_dom.surprise,
                outcome_color(outcome, theme, p.text_secondary),
            );
        }
    }
}

pub struct ModalInspectorDom {
    pub modal: ModalHandle,
    pub body: InspectorBodyDom,
    last_modal_size: (f32, f32),
}

fn modal_bounds_for_viewport(window: &Window) -> (f32, f32) {
    let vp = window.viewport();
    let modal_w = clamp_f32(vp.width.0 - 32.0, 520.0, MODAL_WIDTH_PX);
    let modal_mh = (vp.height.0 - 48.0).max(320.0);
    (modal_w, modal_mh)
}

impl ModalInspectorDom {
    pub fn open(
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        event: &IndexedEvent,
        detail: Option<&Arc<EconomicCalendarDetail>>,
        detail_loading: bool,
        detail_failed: bool,
        pinned: bool,
        period: HistoryPeriod,
        zone: UtcOffset,
        now_ms: UnixMillis,
        dispatcher: Dispatcher,
        actions: Rc<RefCell<Vec<InspectorAction>>>,
    ) -> Self {
        let (modal_w, modal_mh) = modal_bounds_for_viewport(ui.window);
        let sp = ui.theme.spacing;
        let modal_plot_width_hint =
            (modal_w - 2.0 * (sp.md.0 + sp.sm.0 + sp.sm.0) - 2.0 * (Y_AXIS_COL_WIDTH_PX + 1.0))
                .max(200.0);
        let q_dismiss = Rc::clone(&actions);
        let modal = ModalShell::new(event.raw.name.clone())
            .preset(ModalPreset::Form)
            .width(px(modal_w))
            .max_height(px(modal_mh))
            .animate_enter(false)
            .mount(
                ui,
                Some(Box::new(move |pid, _win| {
                    q_dismiss
                        .borrow_mut()
                        .push(InspectorAction::ModalDismissed(pid));
                })),
            );

        let mut body = InspectorBodyDom::mount(
            ui,
            modal.body(),
            lang,
            false,
            period,
            modal_plot_width_hint,
            dispatcher,
            actions,
        );
        let theme = ui.theme.clone();
        body.sync_event(
            ui.window,
            &theme,
            lang,
            event,
            detail,
            detail_loading,
            detail_failed,
            pinned,
            period,
            zone,
            now_ms,
        );
        Self {
            modal,
            body,
            last_modal_size: (modal_w, modal_mh),
        }
    }

    pub fn sync_viewport(&mut self, window: &mut Window) {
        if !window.is_alive(self.modal.panel()) {
            return;
        }
        let (modal_w, modal_mh) = modal_bounds_for_viewport(window);
        let (last_w, last_h) = self.last_modal_size;
        if (modal_w - last_w).abs() > 0.5 || (modal_mh - last_h).abs() > 0.5 {
            self.last_modal_size = (modal_w, modal_mh);
            let _ = window.set_layout_style(
                self.modal.panel(),
                ls().column()
                    .width(px(modal_w))
                    .max_size(px(modal_w), px(modal_mh))
                    .overflow_hidden(),
            );
        }
    }

    pub fn modal_chart_hover_root(&self) -> Option<NodeId> {
        self.body.chart_hover_card_root()
    }

    pub fn modal_plot_box_node(&self) -> NodeId {
        self.body.plot_box_node()
    }

    pub fn unmount(&mut self, window: &mut Window) {
        self.body.unmount(window);
        if window.is_alive(self.modal.panel()) {
            let _ = window.close_overlay_immediately(self.modal.id());
        }
    }
}

fn compact_text_style(theme: &Theme, role: TextRole, color: Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(role, color);
    ts.align = align;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

fn mount_table_cell(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    text: SmolStr,
    color: Color,
    role: TextRole,
    align: TextAlign,
    grow: f32,
) -> NodeId {
    ui.mount_text_styled(
        parent,
        text,
        compact_text_style(&ui.theme, role, color, align),
        ls().flex_grow(grow).flex_basis(px(0.0)).min_width(px(0.0)),
    )
}

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    animation::PropertyKind,
    app::{LocalLayer, Window},
    color::Color,
    context::UiContext,
    controls::{
        feedback::{
            Badge, BadgeHandle, BadgeTone, ProgressBar, ProgressBarHandle, RatioBar, RatioBarHandle,
        },
        gauge::{ArcGauge, ArcGaugeHandle, ArcGaugeState, GaugeBand},
        overlay::{HoverCard, PersistentHoverCardHandle},
        plot::frame::{PlotFrame, PlotFrameConfig, PlotFrameHandle},
        scroll_area::{ScrollArea, ScrollAreaHandle},
        text::{RetainedTextHandle, RetainedTextMode},
        treemap::{TreemapCallbacks, TreemapPool},
    },
    event::PointerButton,
    interaction::{EventPhase, PopupAlign, PopupSide, Propagation, RoutedEvent},
    math::{LogicalEdges, LogicalPoint, LogicalSize, clamp_f32, px},
    runtime::types::Dispatcher,
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextContent},
    theme::{SurfaceRole, TextRole, Theme},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::{
    analytics::{ExposureRiskSummary, PortfolioAnalyticsOutput},
    config::AnalyticsSeriesMode,
    engine::OverviewWalletRow,
    format::{
        PrivacyMask, format_date_short, format_leverage, format_pct, format_profit_factor,
        format_signed_pct,
    },
    scene::{
        ChartBuildOutput, CoinBarHitBox, SceneScratch, build_coin_net_pnl_chart,
        build_daily_net_pnl_chart, build_drawdown_chart, build_equity_pnl_chart,
        build_exposure_chart_data, hit_test_bar_index, hit_test_coin_bar, snap_hover_timestamp,
    },
    view::{
        actions::{ActionSink, ViewAction, bump_counter, push_action},
        overview::sync_axis_ticks,
        shell::single_line_ts,
    },
    viewport::WidthTier,
};

const CHART_MAIN_H_PX: f32 = 176.0;
const CHART_DD_H_PX: f32 = 84.0;
const CHART_BAR_H_PX: f32 = 164.0;
const TREEMAP_H_PX: f32 = 140.0;
const MAX_Y_TICKS: usize = 6;
const MAX_X_TICKS: usize = 6;
const MAX_DD_Y_TICKS: usize = 4;
const MAX_DD_X_TICKS: usize = 5;
const MAX_COIN_BARS: usize = 12;
const COMPARE_ROWS_CAP: usize = 8;
const NARROW_EXP_ROWS_CAP: usize = 6;

pub struct AnalyticsSyncInput<'a> {
    pub is_single_wallet: bool,
    pub series_mode: AnalyticsSeriesMode,
    pub show_drawdown: bool,
    pub width_tier: WidthTier,
    pub privacy: bool,
    pub output: &'a PortfolioAnalyticsOutput,
    pub exposure: &'a ExposureRiskSummary,
    pub wallet_rows: &'a [OverviewWalletRow],
    pub tz: UtcOffset,
    pub lang: &'a LanguageState,
}

struct CompareRowSlot {
    root: NodeId,
    name: RetainedTextHandle,
    equity: RetainedTextHandle,
    upnl: RetainedTextHandle,
    margin: RetainedTextHandle,
    visible: bool,
}

struct NarrowExposureRowSlot {
    root: NodeId,
    coin: RetainedTextHandle,
    notional: RetainedTextHandle,
    roe: RetainedTextHandle,
    visible: bool,
}

struct AnalyticsHoverRow {
    row: NodeId,
    label: RetainedTextHandle,
    value: RetainedTextHandle,
    visible: bool,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum ActiveHoverChart {
    None,
    Equity,
    Daily,
    Coin,
}

pub struct AnalyticsView {
    scroll: ScrollAreaHandle,
    compare_card: NodeId,
    compare_title: RetainedTextHandle,
    compare_slots: Vec<CompareRowSlot>,
    compare_visible: bool,
    row_top: NodeId,
    row_bottom: NodeId,
    chart1_card: NodeId,
    chart2_card: NodeId,
    chart3_card: NodeId,
    chart4_card: NodeId,
    eq_title: RetainedTextHandle,
    eq_notice_badge_wrap: NodeId,
    eq_notice_badge: BadgeHandle,
    eq_notice_visible: bool,
    eq_frame: PlotFrameHandle,
    eq_crosshair_v: NodeId,
    eq_hover_dot: NodeId,
    eq_empty: NodeId,
    eq_y_ticks: [RetainedTextHandle; MAX_Y_TICKS],
    eq_x_ticks: [RetainedTextHandle; MAX_X_TICKS],
    eq_y_shown: [bool; MAX_Y_TICKS],
    eq_x_shown: [bool; MAX_X_TICKS],
    dd_wrap: NodeId,
    dd_label: RetainedTextHandle,
    dd_frame: PlotFrameHandle,
    dd_crosshair_v: NodeId,
    dd_y_ticks: [RetainedTextHandle; MAX_DD_Y_TICKS],
    dd_x_ticks: [RetainedTextHandle; MAX_DD_X_TICKS],
    dd_y_shown: [bool; MAX_DD_Y_TICKS],
    dd_x_shown: [bool; MAX_DD_X_TICKS],
    dd_visible: bool,
    exp_title: RetainedTextHandle,
    exp_ratio_bar: RatioBarHandle,
    exp_long_txt: RetainedTextHandle,
    exp_short_txt: RetainedTextHandle,
    exp_net_txt: RetainedTextHandle,
    exp_gauge_wrap: NodeId,
    exp_gauge: ArcGaugeHandle,
    exp_bar_wrap: NodeId,
    exp_bar: ProgressBarHandle,
    exp_bar_val: RetainedTextHandle,
    exp_treemap_wrap: NodeId,
    exp_treemap: TreemapPool,
    exp_treemap_empty: NodeId,
    exp_narrow_list: NodeId,
    exp_narrow_rows: Vec<NarrowExposureRowSlot>,
    exp_narrow_mode: Option<bool>,
    daily_title: RetainedTextHandle,
    sc_net_val: RetainedTextHandle,
    sc_trading_val: RetainedTextHandle,
    sc_funding_val: RetainedTextHandle,
    sc_fees_val: RetainedTextHandle,
    sc_winrate_val: RetainedTextHandle,
    sc_pf_val: RetainedTextHandle,
    sc_dd_val: RetainedTextHandle,
    sc_ls_val: RetainedTextHandle,
    sc_labels: [RetainedTextHandle; 8],
    daily_frame: PlotFrameHandle,
    daily_crosshair_v: NodeId,
    daily_empty: NodeId,
    daily_y_ticks: [RetainedTextHandle; MAX_Y_TICKS],
    daily_x_ticks: [RetainedTextHandle; MAX_X_TICKS],
    daily_y_shown: [bool; MAX_Y_TICKS],
    daily_x_shown: [bool; MAX_X_TICKS],
    coin_title: RetainedTextHandle,
    coin_hint: RetainedTextHandle,
    coin_frame: PlotFrameHandle,
    coin_crosshair_v: NodeId,
    coin_empty: NodeId,
    coin_y_ticks: [RetainedTextHandle; MAX_Y_TICKS],
    coin_x_ticks: [RetainedTextHandle; MAX_X_TICKS],
    coin_y_shown: [bool; MAX_Y_TICKS],
    coin_x_shown: [bool; MAX_X_TICKS],
    hover_card: PersistentHoverCardHandle,
    hc_title: RetainedTextHandle,
    hc_rows: [AnalyticsHoverRow; 5],
    eq_build: ChartBuildOutput,
    dd_build: ChartBuildOutput,
    daily_build: ChartBuildOutput,
    coin_build: ChartBuildOutput,
    coin_hit_boxes: Vec<CoinBarHitBox>,
    cached_eq_series: Vec<(i64, f64)>,
    cached_dd_series: Vec<crate::analytics::DrawdownPoint>,
    cached_daily: Vec<crate::analytics::DailyPnlBucket>,
    cached_coins: Vec<crate::analytics::CoinPnlAttribution>,
    cached_treemap_coins: Vec<SmolStr>,
    active_hover: ActiveHoverChart,
    last_hover_idx: Option<usize>,
    last_hover_cursor: Option<(f32, f32)>,
    hovered_treemap: Option<usize>,
    viewport_w: f32,
    last_wide: Option<bool>,
    last_chart1_sig: u64,
    last_chart1_privacy: Option<bool>,
    last_chart1_cw: f32,
    last_chart3_sig: u64,
    last_chart3_privacy: Option<bool>,
    last_chart3_cw: f32,
    last_chart4_sig: u64,
    last_chart4_privacy: Option<bool>,
    last_chart4_cw: f32,
    last_gauge_sig: u64,
    last_treemap_struct_sig: u64,
    last_treemap_privacy: Option<bool>,
    eq_empty_shown: Option<bool>,
    exp_treemap_empty_shown: Option<bool>,
    daily_empty_shown: Option<bool>,
    coin_empty_shown: Option<bool>,
    scratch: SceneScratch,
}

impl AnalyticsView {
    pub fn mount(
        parent: NodeId,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        actions: ActionSink,
        dispatcher: Dispatcher,
    ) -> Self {
        let theme = ctx.theme.clone();
        let (p, sp) = (theme.palette, theme.spacing);
        let tr = lang.translate();

        let scroll = ScrollArea::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .fill()
                    .padding(LogicalEdges::all(sp.sm)),
            )
            .mount(ctx, parent);

        let a_vr = Rc::clone(&actions);
        let d_vr = dispatcher.clone();
        ctx.window.on_layout_change(scroll.outer(), move |geom, _| {
            let w = geom.world_rect.size.width.0;
            let h = geom.world_rect.size.height.0;
            if w.is_finite() && h.is_finite() && w > 1.0 && h > 1.0 {
                push_action(
                    &a_vr,
                    &d_vr,
                    ViewAction::AnalyticsViewportResized {
                        width: w,
                        height: h,
                    },
                );
            }
        });

        let root_col = ctx.mount_box(
            scroll.viewport(),
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .gap(px(0.0), sp.sm),
            VisualStyle::default(),
        );

        let title_ts = single_line_ts(
            &theme,
            TextRole::SectionTitle,
            p.text_primary,
            TextAlign::Start,
        );
        let meta_ts = single_line_ts(&theme, TextRole::Meta, p.text_muted, TextAlign::Start);
        let tick_y_ts =
            single_line_ts(&theme, TextRole::NumericCompact, p.text_dim, TextAlign::End);
        let tick_x_ts = single_line_ts(
            &theme,
            TextRole::NumericCompact,
            p.text_dim,
            TextAlign::Center,
        );

        let compare_card = ctx.mount_surface(
            root_col,
            SurfaceRole::SectionCard,
            LayoutStyle::default().display_none(),
        );
        let cmp_txt = tr.text("widget.hyperliquid_wallet.analytics.bundle_comparison_title");
        let cmp_tn = ctx.mount_text_styled(
            compare_card,
            cmp_txt.clone(),
            title_ts.clone(),
            LayoutStyle::default().width_percent(1.0),
        );
        let compare_title = RetainedTextHandle::adopt(
            cmp_tn,
            RetainedTextMode::FixedBox,
            TextRole::SectionTitle,
            cmp_txt,
            title_ts.clone(),
        );
        let mut compare_slots = Vec::with_capacity(COMPARE_ROWS_CAP);
        for _ in 0..COMPARE_ROWS_CAP {
            compare_slots.push(mount_compare_row(ctx, compare_card));
        }

        let row_top = ctx.mount_box(
            root_col,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .gap(sp.sm, sp.sm),
            VisualStyle::default(),
        );
        let row_bottom = ctx.mount_box(
            root_col,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .gap(sp.sm, sp.sm),
            VisualStyle::default(),
        );

        let chart1_card = ctx.mount_surface(
            row_top,
            SurfaceRole::SectionCard,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .flex_basis(px(0.0))
                .min_width(px(0.0))
                .padding(LogicalEdges::all(sp.sm))
                .gap(px(0.0), sp.xs),
        );
        let eq_hdr = ctx.mount_box(
            chart1_card,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .justify_between()
                .gap(sp.xs, px(0.0)),
            VisualStyle::default(),
        );
        let eq_t_txt = tr.text("widget.hyperliquid_wallet.analytics.chart_equity_pnl");
        let eq_tn = ctx.mount_text_styled(
            eq_hdr,
            eq_t_txt.clone(),
            title_ts.clone(),
            LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
        );
        let eq_title = RetainedTextHandle::adopt(
            eq_tn,
            RetainedTextMode::FixedBox,
            TextRole::SectionTitle,
            eq_t_txt.clone(),
            title_ts.clone(),
        );
        let eq_notice_badge_wrap = ctx.mount_box(
            eq_hdr,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let eq_notice_badge = Badge::new("")
            .tone(BadgeTone::Info)
            .mount(ctx, eq_notice_badge_wrap);

        let eq_frame = mount_analytics_plot_frame(ctx, chart1_card, eq_t_txt, CHART_MAIN_H_PX);
        let eq_host = eq_frame.plot_host();
        wire_chart_host_resize(ctx, eq_host, &actions, &dispatcher);

        let eq_crosshair_v = mount_gpu_crosshair(ctx, eq_host, CHART_MAIN_H_PX);
        let eq_hover_dot = mount_gpu_hover_dot(ctx, eq_host);
        let eq_y_ticks = mount_y_ticks(ctx, eq_host, &tick_y_ts);
        let eq_x_ticks = mount_x_ticks(ctx, eq_host, &tick_x_ts);
        let eq_empty = ctx.mount_text(
            eq_host,
            tr.text("widget.hyperliquid_wallet.analytics.no_data"),
            TextRole::Meta,
            p.text_muted,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(12.0), px(74.0)),
        );
        ctx.window.set_pointer_transparent(eq_empty, true);
        wire_chart_hover(
            ctx,
            eq_host,
            &actions,
            &dispatcher,
            |lx, ly, pos| ViewAction::EquityChartHover {
                local_x: lx,
                local_y: ly,
                screen_pos: pos,
            },
            ViewAction::EquityChartLeave,
        );

        let dd_wrap = ctx.mount_box(
            chart1_card,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let dd_t_txt = tr.text("widget.hyperliquid_wallet.analytics.chart_drawdown_label");
        let dd_tn = ctx.mount_text_styled(
            dd_wrap,
            dd_t_txt.clone(),
            meta_ts.clone(),
            LayoutStyle::default().width_percent(1.0),
        );
        let dd_label = RetainedTextHandle::adopt(
            dd_tn,
            RetainedTextMode::FixedBox,
            TextRole::Meta,
            dd_t_txt.clone(),
            meta_ts.clone(),
        );
        let dd_frame = mount_analytics_plot_frame(ctx, dd_wrap, dd_t_txt, CHART_DD_H_PX);
        let dd_host = dd_frame.plot_host();
        let dd_crosshair_v = mount_gpu_crosshair(ctx, dd_host, CHART_DD_H_PX);
        let dd_y_ticks = mount_y_ticks(ctx, dd_host, &tick_y_ts);
        let dd_x_ticks = mount_x_ticks(ctx, dd_host, &tick_x_ts);
        wire_chart_hover(
            ctx,
            dd_host,
            &actions,
            &dispatcher,
            |lx, ly, pos| ViewAction::DrawdownChartHover {
                local_x: lx,
                local_y: ly,
                screen_pos: pos,
            },
            ViewAction::DrawdownChartLeave,
        );

        let chart2_card = ctx.mount_surface(
            row_top,
            SurfaceRole::SectionCard,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .flex_basis(px(0.0))
                .min_width(px(0.0))
                .padding(LogicalEdges::all(sp.sm))
                .gap(px(0.0), sp.xs),
        );
        let exp_t_txt = tr.text("widget.hyperliquid_wallet.analytics.chart_exposure_risk");
        let exp_tn = ctx.mount_text_styled(
            chart2_card,
            exp_t_txt.clone(),
            title_ts.clone(),
            LayoutStyle::default().width_percent(1.0),
        );
        let exp_title = RetainedTextHandle::adopt(
            exp_tn,
            RetainedTextMode::FixedBox,
            TextRole::SectionTitle,
            exp_t_txt,
            title_ts.clone(),
        );

        let exp_top_row = ctx.mount_box(
            chart2_card,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .gap(sp.sm, px(0.0)),
            VisualStyle::default(),
        );
        let exp_bias_col = ctx.mount_box(
            exp_top_row,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .min_width(px(0.0))
                .gap(px(0.0), sp.xs),
            VisualStyle::default(),
        );
        let exp_ratio_bar = RatioBar::new(0.5)
            .height(px(6.0))
            .colors(p.market_up, p.market_down)
            .mount(ctx, exp_bias_col);
        let exp_nums_row = ctx.mount_box(
            exp_bias_col,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .justify_between()
                .gap(sp.xs, px(0.0)),
            VisualStyle::default(),
        );
        let num_l = single_line_ts(
            &theme,
            TextRole::NumericCompact,
            p.market_up,
            TextAlign::Start,
        );
        let num_c = single_line_ts(
            &theme,
            TextRole::NumericCompact,
            p.text_secondary,
            TextAlign::Center,
        );
        let num_r = single_line_ts(
            &theme,
            TextRole::NumericCompact,
            p.market_down,
            TextAlign::End,
        );
        let el_n = ctx.mount_text_styled(
            exp_nums_row,
            SmolStr::new_static(""),
            num_l.clone(),
            LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
        );
        let en_n = ctx.mount_text_styled(
            exp_nums_row,
            SmolStr::new_static(""),
            num_c.clone(),
            LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
        );
        let es_n = ctx.mount_text_styled(
            exp_nums_row,
            SmolStr::new_static(""),
            num_r.clone(),
            LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
        );
        let exp_long_txt = RetainedTextHandle::adopt(
            el_n,
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            SmolStr::new_static(""),
            num_l,
        );
        let exp_net_txt = RetainedTextHandle::adopt(
            en_n,
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            SmolStr::new_static(""),
            num_c,
        );
        let exp_short_txt = RetainedTextHandle::adopt(
            es_n,
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            SmolStr::new_static(""),
            num_r,
        );

        let exp_gauge_wrap = ctx.mount_box(
            exp_top_row,
            LayoutStyle::default().row().align_center().flex_shrink(0.0),
            VisualStyle::default(),
        );
        let exp_gauge = ArcGauge::new(0.0, tr.text("widget.hyperliquid_wallet.kpi.margin_usage"))
            .size(px(132.0), px(84.0))
            .range(0.0, 100.0)
            .bands(exposure_gauge_bands(&theme))
            .mount(ctx, exp_gauge_wrap);

        let exp_bar_wrap = ctx.mount_box(
            chart2_card,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let exp_bar = ProgressBar::new(0.0)
            .height(px(6.0))
            .tone(BadgeTone::Accent)
            .mount(ctx, exp_bar_wrap);
        let exp_bv_n = ctx.mount_text_styled(
            exp_bar_wrap,
            SmolStr::new_static("0.00%"),
            meta_ts.clone(),
            LayoutStyle::default().width_percent(1.0),
        );
        let exp_bar_val = RetainedTextHandle::adopt(
            exp_bv_n,
            RetainedTextMode::FixedBox,
            TextRole::Meta,
            SmolStr::new_static("0.00%"),
            meta_ts.clone(),
        );

        let exp_treemap_wrap = ctx.mount_box(
            chart2_card,
            LayoutStyle::default()
                .relative()
                .width_percent(1.0)
                .height(px(TREEMAP_H_PX))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        wire_chart_host_resize(ctx, exp_treemap_wrap, &actions, &dispatcher);
        let a_tmh = Rc::clone(&actions);
        let d_tmh = dispatcher.clone();
        let a_tmc = Rc::clone(&actions);
        let d_tmc = dispatcher.clone();
        let exp_treemap = TreemapPool::mount(
            ctx,
            exp_treemap_wrap,
            TreemapCallbacks {
                on_hover: Some(Rc::new(RefCell::new(move |idx| {
                    push_action(&a_tmh, &d_tmh, ViewAction::TreemapTileHover(idx));
                }))),
                on_click: Some(Rc::new(RefCell::new(move |idx| {
                    push_action(&a_tmc, &d_tmc, ViewAction::TreemapTileClick(idx));
                }))),
                on_context_menu: None,
                on_group_click: None,
            },
        );
        let exp_treemap_empty = ctx.mount_text(
            exp_treemap_wrap,
            tr.text("widget.hyperliquid_wallet.empty.no_positions"),
            TextRole::Meta,
            p.text_muted,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(12.0), px(58.0)),
        );
        ctx.window.set_pointer_transparent(exp_treemap_empty, true);

        let exp_narrow_list = ctx.mount_box(
            chart2_card,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let mut exp_narrow_rows = Vec::with_capacity(NARROW_EXP_ROWS_CAP);
        for _ in 0..NARROW_EXP_ROWS_CAP {
            exp_narrow_rows.push(mount_narrow_exp_row(ctx, exp_narrow_list));
        }

        let chart3_card = ctx.mount_surface(
            row_bottom,
            SurfaceRole::SectionCard,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .flex_basis(px(0.0))
                .min_width(px(0.0))
                .padding(LogicalEdges::all(sp.sm))
                .gap(px(0.0), sp.xs),
        );
        let daily_t_txt = tr.text("widget.hyperliquid_wallet.analytics.chart_net_pnl_daily");
        let daily_tn = ctx.mount_text_styled(
            chart3_card,
            daily_t_txt.clone(),
            title_ts.clone(),
            LayoutStyle::default().width_percent(1.0),
        );
        let daily_title = RetainedTextHandle::adopt(
            daily_tn,
            RetainedTextMode::FixedBox,
            TextRole::SectionTitle,
            daily_t_txt.clone(),
            title_ts.clone(),
        );

        let sc_row1 = ctx.mount_box(
            chart3_card,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .justify_between()
                .gap(sp.xs, px(0.0)),
            VisualStyle::default(),
        );
        let sc_row2 = ctx.mount_box(
            chart3_card,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .justify_between()
                .gap(sp.xs, px(0.0)),
            VisualStyle::default(),
        );
        let (sc_l0, sc_net_val) = mount_scorecard_cell(
            ctx,
            sc_row1,
            tr.text("widget.hyperliquid_wallet.analytics.net_pnl"),
        );
        let (sc_l1, sc_trading_val) = mount_scorecard_cell(
            ctx,
            sc_row1,
            tr.text("widget.hyperliquid_wallet.analytics.realized_trading_pnl"),
        );
        let (sc_l2, sc_funding_val) = mount_scorecard_cell(
            ctx,
            sc_row1,
            tr.text("widget.hyperliquid_wallet.analytics.funding_pnl"),
        );
        let (sc_l3, sc_fees_val) = mount_scorecard_cell(
            ctx,
            sc_row1,
            tr.text("widget.hyperliquid_wallet.analytics.fees"),
        );
        let (sc_l4, sc_winrate_val) = mount_scorecard_cell(
            ctx,
            sc_row2,
            tr.text("widget.hyperliquid_wallet.analytics.win_rate"),
        );
        let (sc_l5, sc_pf_val) = mount_scorecard_cell(
            ctx,
            sc_row2,
            tr.text("widget.hyperliquid_wallet.analytics.profit_factor"),
        );
        let (sc_l6, sc_dd_val) = mount_scorecard_cell(
            ctx,
            sc_row2,
            tr.text("widget.hyperliquid_wallet.analytics.max_drawdown"),
        );
        let (sc_l7, sc_ls_val) = mount_scorecard_cell(
            ctx,
            sc_row2,
            tr.text("widget.hyperliquid_wallet.analytics.long_pnl"),
        );
        let sc_labels = [sc_l0, sc_l1, sc_l2, sc_l3, sc_l4, sc_l5, sc_l6, sc_l7];

        let daily_frame = mount_analytics_plot_frame(ctx, chart3_card, daily_t_txt, CHART_BAR_H_PX);
        let daily_host = daily_frame.plot_host();
        wire_chart_host_resize(ctx, daily_host, &actions, &dispatcher);
        let daily_crosshair_v = mount_gpu_crosshair(ctx, daily_host, CHART_BAR_H_PX);
        let daily_y_ticks = mount_y_ticks(ctx, daily_host, &tick_y_ts);
        let daily_x_ticks = mount_x_ticks(ctx, daily_host, &tick_x_ts);
        let daily_empty = ctx.mount_text(
            daily_host,
            tr.text("widget.hyperliquid_wallet.analytics.no_data"),
            TextRole::Meta,
            p.text_muted,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(12.0), px(70.0)),
        );
        ctx.window.set_pointer_transparent(daily_empty, true);
        wire_chart_hover(
            ctx,
            daily_host,
            &actions,
            &dispatcher,
            |lx, ly, pos| ViewAction::DailyPnlChartHover {
                local_x: lx,
                local_y: ly,
                screen_pos: pos,
            },
            ViewAction::DailyPnlChartLeave,
        );

        let chart4_card = ctx.mount_surface(
            row_bottom,
            SurfaceRole::SectionCard,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .flex_basis(px(0.0))
                .min_width(px(0.0))
                .padding(LogicalEdges::all(sp.sm))
                .gap(px(0.0), sp.xs),
        );
        let coin_hdr = ctx.mount_box(
            chart4_card,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .justify_between()
                .gap(sp.xs, px(0.0)),
            VisualStyle::default(),
        );
        let coin_t_txt = tr.text("widget.hyperliquid_wallet.analytics.chart_coin_net_pnl");
        let coin_tn = ctx.mount_text_styled(
            coin_hdr,
            coin_t_txt.clone(),
            title_ts.clone(),
            LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
        );
        let coin_title = RetainedTextHandle::adopt(
            coin_tn,
            RetainedTextMode::FixedBox,
            TextRole::SectionTitle,
            coin_t_txt.clone(),
            title_ts,
        );
        let coin_h_txt = tr.text("widget.hyperliquid_wallet.analytics.click_bar_filter");
        let coin_hn = ctx.mount_text_styled(
            coin_hdr,
            coin_h_txt.clone(),
            meta_ts.clone(),
            LayoutStyle::default().flex_shrink(0.0),
        );
        let coin_hint = RetainedTextHandle::adopt(
            coin_hn,
            RetainedTextMode::FixedBox,
            TextRole::Meta,
            coin_h_txt,
            meta_ts,
        );

        let coin_frame = mount_analytics_plot_frame(ctx, chart4_card, coin_t_txt, CHART_BAR_H_PX);
        let coin_host = coin_frame.plot_host();
        wire_chart_host_resize(ctx, coin_host, &actions, &dispatcher);
        ctx.set_cursor(coin_host, Cursor::Pointer);
        let coin_crosshair_v = mount_gpu_crosshair(ctx, coin_host, CHART_BAR_H_PX);
        let coin_y_ticks = mount_y_ticks(ctx, coin_host, &tick_y_ts);
        let coin_x_ticks = mount_x_ticks(ctx, coin_host, &tick_x_ts);
        let coin_empty = ctx.mount_text(
            coin_host,
            tr.text("widget.hyperliquid_wallet.analytics.no_data"),
            TextRole::Meta,
            p.text_muted,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(12.0), px(70.0)),
        );
        ctx.window.set_pointer_transparent(coin_empty, true);
        let a_ch = Rc::clone(&actions);
        let d_ch = dispatcher.clone();
        ctx.window
            .on_event(coin_host, EventPhase::Target, move |ev, _| {
                match ev.event {
                    RoutedEvent::PointerMove { position, .. } => {
                        let lx = position.x.0 - ev.current_rect.origin.x.0;
                        let ly = position.y.0 - ev.current_rect.origin.y.0;
                        push_action(
                            &a_ch,
                            &d_ch,
                            ViewAction::CoinPnlChartHover {
                                local_x: lx,
                                local_y: ly,
                                screen_pos: position,
                            },
                        );
                    }
                    RoutedEvent::PointerLeave => {
                        push_action(&a_ch, &d_ch, ViewAction::CoinPnlChartLeave);
                    }
                    RoutedEvent::PointerDown {
                        button: PointerButton::Primary,
                        position,
                        ..
                    } => {
                        let lx = position.x.0 - ev.current_rect.origin.x.0;
                        push_action(&a_ch, &d_ch, ViewAction::CoinPnlBarClick(lx));
                        return Propagation::Stop;
                    }
                    _ => {}
                }
                Propagation::Continue
            });

        let hc_title_cell: Rc<RefCell<Option<RetainedTextHandle>>> = Rc::new(RefCell::new(None));
        let hc_rows_cell: Rc<RefCell<Option<[AnalyticsHoverRow; 5]>>> = Rc::new(RefCell::new(None));
        let ht_ref = Rc::clone(&hc_title_cell);
        let hr_ref = Rc::clone(&hc_rows_cell);
        let hover_card = HoverCard::new()
            .side(PopupSide::Top)
            .align(PopupAlign::Center)
            .width(px(212.0))
            .animate_enter(false)
            .mount_persistent(ctx, move |c, root| {
                let t_ts = single_line_ts(
                    &c.theme,
                    TextRole::ControlLabel,
                    c.theme.palette.text_primary,
                    TextAlign::Start,
                );
                let tn = c.mount_text_styled(
                    root,
                    SmolStr::new_static(" "),
                    t_ts.clone(),
                    LayoutStyle::default().width(px(204.0)).height(px(16.0)),
                );
                c.window.set_pointer_transparent(tn, true);
                *ht_ref.borrow_mut() = Some(RetainedTextHandle::adopt(
                    tn,
                    RetainedTextMode::FixedBox,
                    TextRole::ControlLabel,
                    SmolStr::new_static(" "),
                    t_ts,
                ));
                let l_ts = single_line_ts(
                    &c.theme,
                    TextRole::Meta,
                    c.theme.palette.text_muted,
                    TextAlign::Start,
                );
                let v_ts = single_line_ts(
                    &c.theme,
                    TextRole::NumericCompact,
                    c.theme.palette.text_primary,
                    TextAlign::End,
                );
                let rows: [AnalyticsHoverRow; 5] = std::array::from_fn(|_| {
                    let r = c.mount_box(
                        root,
                        LayoutStyle::default()
                            .row()
                            .width_percent(1.0)
                            .height(px(16.0))
                            .align_center()
                            .justify_between()
                            .gap(c.theme.spacing.xs, px(0.0)),
                        VisualStyle::default(),
                    );
                    c.window.set_pointer_transparent(r, true);
                    let ln = c.mount_text_styled(
                        r,
                        SmolStr::new_static(" "),
                        l_ts.clone(),
                        LayoutStyle::default()
                            .width(px(108.0))
                            .height(px(15.0))
                            .flex_shrink(0.0),
                    );
                    c.window.set_pointer_transparent(ln, true);
                    let vn = c.mount_text_styled(
                        r,
                        SmolStr::new_static(" "),
                        v_ts.clone(),
                        LayoutStyle::default()
                            .width(px(92.0))
                            .height(px(15.0))
                            .flex_shrink(0.0),
                    );
                    c.window.set_pointer_transparent(vn, true);
                    AnalyticsHoverRow {
                        row: r,
                        label: RetainedTextHandle::adopt(
                            ln,
                            RetainedTextMode::FixedBox,
                            TextRole::Meta,
                            SmolStr::new_static(" "),
                            l_ts.clone(),
                        ),
                        value: RetainedTextHandle::adopt(
                            vn,
                            RetainedTextMode::FixedBox,
                            TextRole::NumericCompact,
                            SmolStr::new_static(" "),
                            v_ts.clone(),
                        ),
                        visible: true,
                    }
                });
                *hr_ref.borrow_mut() = Some(rows);
            });
        let hc_title = hc_title_cell
            .borrow_mut()
            .take()
            .expect("analytics hover title");
        let hc_rows = hc_rows_cell
            .borrow_mut()
            .take()
            .expect("analytics hover rows");

        Self {
            scroll,
            compare_card,
            compare_title,
            compare_slots,
            compare_visible: false,
            row_top,
            row_bottom,
            chart1_card,
            chart2_card,
            chart3_card,
            chart4_card,
            eq_title,
            eq_notice_badge_wrap,
            eq_notice_badge,
            eq_notice_visible: false,
            eq_frame,
            eq_crosshair_v,
            eq_hover_dot,
            eq_empty,
            eq_y_ticks,
            eq_x_ticks,
            eq_y_shown: [false; MAX_Y_TICKS],
            eq_x_shown: [false; MAX_X_TICKS],
            dd_wrap,
            dd_label,
            dd_frame,
            dd_crosshair_v,
            dd_y_ticks,
            dd_x_ticks,
            dd_y_shown: [false; MAX_DD_Y_TICKS],
            dd_x_shown: [false; MAX_DD_X_TICKS],
            dd_visible: false,
            exp_title,
            exp_ratio_bar,
            exp_long_txt,
            exp_short_txt,
            exp_net_txt,
            exp_gauge_wrap,
            exp_gauge,
            exp_bar_wrap,
            exp_bar,
            exp_bar_val,
            exp_treemap_wrap,
            exp_treemap,
            exp_treemap_empty,
            exp_narrow_list,
            exp_narrow_rows,
            exp_narrow_mode: None,
            daily_title,
            sc_net_val,
            sc_trading_val,
            sc_funding_val,
            sc_fees_val,
            sc_winrate_val,
            sc_pf_val,
            sc_dd_val,
            sc_ls_val,
            sc_labels,
            daily_frame,
            daily_crosshair_v,
            daily_empty,
            daily_y_ticks,
            daily_x_ticks,
            daily_y_shown: [false; MAX_Y_TICKS],
            daily_x_shown: [false; MAX_X_TICKS],
            coin_title,
            coin_hint,
            coin_frame,
            coin_crosshair_v,
            coin_empty,
            coin_y_ticks,
            coin_x_ticks,
            coin_y_shown: [false; MAX_Y_TICKS],
            coin_x_shown: [false; MAX_X_TICKS],
            hover_card,
            hc_title,
            hc_rows,
            eq_build: ChartBuildOutput::default(),
            dd_build: ChartBuildOutput::default(),
            daily_build: ChartBuildOutput::default(),
            coin_build: ChartBuildOutput::default(),
            coin_hit_boxes: Vec::new(),
            cached_eq_series: Vec::new(),
            cached_dd_series: Vec::new(),
            cached_daily: Vec::new(),
            cached_coins: Vec::new(),
            cached_treemap_coins: Vec::new(),
            active_hover: ActiveHoverChart::None,
            last_hover_idx: None,
            last_hover_cursor: None,
            hovered_treemap: None,
            viewport_w: 880.0,
            last_wide: None,
            last_chart1_sig: 0,
            last_chart1_privacy: None,
            last_chart1_cw: 200.0,
            last_chart3_sig: 0,
            last_chart3_privacy: None,
            last_chart3_cw: 200.0,
            last_chart4_sig: 0,
            last_chart4_privacy: None,
            last_chart4_cw: 200.0,
            last_gauge_sig: 0,
            last_treemap_struct_sig: 0,
            last_treemap_privacy: None,
            eq_empty_shown: None,
            exp_treemap_empty_shown: None,
            daily_empty_shown: None,
            coin_empty_shown: None,
            scratch: SceneScratch::default(),
        }
    }

    pub const fn eq_host(&self) -> NodeId {
        self.eq_frame.plot_host()
    }

    pub const fn dd_host(&self) -> NodeId {
        self.dd_frame.plot_host()
    }

    pub const fn daily_host(&self) -> NodeId {
        self.daily_frame.plot_host()
    }

    pub const fn coin_host(&self) -> NodeId {
        self.coin_frame.plot_host()
    }

    pub fn set_viewport_w(&mut self, width: f32) {
        if width.is_finite() && width > 1.0 {
            self.viewport_w = width;
        }
    }

    pub fn set_treemap_hover(&mut self, idx: Option<usize>) {
        self.hovered_treemap = idx;
    }

    pub fn treemap_coin_at(&self, idx: usize) -> Option<SmolStr> {
        self.cached_treemap_coins.get(idx).cloned()
    }

    pub fn coin_bar_at(&self, local_x: f32) -> Option<SmolStr> {
        let idx = hit_test_coin_bar(&self.coin_hit_boxes, local_x)?;
        self.coin_hit_boxes.get(idx).map(|b| b.coin.clone())
    }

    pub fn sync_all(&mut self, ctx: &mut UiContext<'_>, input: &AnalyticsSyncInput<'_>) {
        let theme = ctx.theme.clone();
        let (p, sp) = (theme.palette, theme.spacing);
        let tr = input.lang.translate();
        let mask = PrivacyMask::new(input.privacy);

        let is_wide = input.width_tier == WidthTier::Wide;
        if self.last_wide != Some(is_wide) {
            self.last_wide = Some(is_wide);
            let row_lay = if is_wide {
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .gap(sp.sm, sp.sm)
            } else {
                LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .gap(sp.sm, sp.sm)
            };
            ctx.set_layout_style(self.row_top, row_lay.clone());
            ctx.set_layout_style(self.row_bottom, row_lay);
            let card_lay = if is_wide {
                LayoutStyle::default()
                    .column()
                    .flex_grow(1.0)
                    .flex_shrink(1.0)
                    .flex_basis(px(0.0))
                    .min_width(px(0.0))
                    .padding(LogicalEdges::all(sp.sm))
                    .gap(px(0.0), sp.xs)
            } else {
                LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .min_width(px(0.0))
                    .padding(LogicalEdges::all(sp.sm))
                    .gap(px(0.0), sp.xs)
            };
            ctx.set_layout_style(self.chart1_card, card_lay.clone());
            ctx.set_layout_style(self.chart2_card, card_lay.clone());
            ctx.set_layout_style(self.chart3_card, card_lay.clone());
            ctx.set_layout_style(self.chart4_card, card_lay);
        }

        let show_compare = !input.is_single_wallet && input.wallet_rows.len() > 1;
        if self.compare_visible != show_compare {
            self.compare_visible = show_compare;
            ctx.set_layout_style(
                self.compare_card,
                if show_compare {
                    LayoutStyle::default()
                        .column()
                        .width_percent(1.0)
                        .padding(LogicalEdges::all(sp.sm))
                        .gap(px(0.0), sp.xs)
                } else {
                    LayoutStyle::default().display_none()
                },
            );
        }
        if show_compare {
            for (idx, slot) in self.compare_slots.iter_mut().enumerate() {
                if let Some(row) = input.wallet_rows.get(idx) {
                    if !slot.visible {
                        slot.visible = true;
                        ctx.set_layout_style(
                            slot.root,
                            LayoutStyle::default()
                                .row()
                                .width_percent(1.0)
                                .height(px(24.0))
                                .align_center()
                                .gap(sp.sm, px(0.0)),
                        );
                    }
                    slot.name.set_text_content(
                        ctx.window,
                        TextContent::styled(
                            row.display_name.clone(),
                            single_line_ts(
                                &theme,
                                TextRole::CompactLabel,
                                p.text_primary,
                                TextAlign::Start,
                            ),
                        ),
                    );
                    slot.equity.set_text_content(
                        ctx.window,
                        TextContent::styled(
                            mask.compact_usd(row.metrics.total_equity),
                            single_line_ts(
                                &theme,
                                TextRole::NumericCompact,
                                p.text_primary,
                                TextAlign::End,
                            ),
                        ),
                    );
                    let u_col = if row.metrics.total_upnl >= 0.0 {
                        p.market_up
                    } else {
                        p.market_down
                    };
                    slot.upnl.set_text_content(
                        ctx.window,
                        TextContent::styled(
                            mask.signed_compact_usd(row.metrics.total_upnl),
                            single_line_ts(&theme, TextRole::NumericCompact, u_col, TextAlign::End),
                        ),
                    );
                    slot.margin.set_text_content(
                        ctx.window,
                        TextContent::styled(
                            format_pct(row.metrics.margin_usage_pct),
                            single_line_ts(
                                &theme,
                                TextRole::NumericCompact,
                                p.text_muted,
                                TextAlign::End,
                            ),
                        ),
                    );
                } else if slot.visible {
                    slot.visible = false;
                    ctx.set_layout_style(slot.root, LayoutStyle::default().display_none());
                }
            }
        }

        self.sync_chart1_equity(ctx, input);
        self.sync_chart2_exposure(ctx, input);
        self.sync_chart3_daily(ctx, input);
        self.sync_chart4_coins(ctx, input);
        let _ = tr;
    }

    fn sync_chart1_equity(&mut self, ctx: &mut UiContext<'_>, input: &AnalyticsSyncInput<'_>) {
        let theme_arc = std::sync::Arc::clone(&ctx.theme);
        let theme: &Theme = &theme_arc;
        let tr = input.lang.translate();

        let show_notice = input.output.scorecard.has_cashflow_distortion
            || input.output.scorecard.fills_truncated;
        if self.eq_notice_visible != show_notice {
            self.eq_notice_visible = show_notice;
            let _ = ctx.window.set_layout_style(
                self.eq_notice_badge_wrap,
                if show_notice {
                    LayoutStyle::default().row().align_center().flex_shrink(0.0)
                } else {
                    LayoutStyle::default().display_none()
                },
            );
        }
        if show_notice {
            let (txt, tone) = if input.output.scorecard.fills_truncated {
                (
                    tr.text("widget.hyperliquid_wallet.activity.fills_truncated_10k"),
                    BadgeTone::Warning,
                )
            } else {
                (
                    tr.text("widget.hyperliquid_wallet.analytics.scope_total"),
                    BadgeTone::Info,
                )
            };
            self.eq_notice_badge
                .set_content(ctx.window, txt, tone, theme);
            ctx.window.set_tooltip(
                self.eq_notice_badge.root(),
                Some(tr.text("widget.hyperliquid_wallet.activity.roi_cashflow_notice")),
            );
        }

        if self.dd_visible != input.show_drawdown {
            self.dd_visible = input.show_drawdown;
            let _ = ctx.window.set_layout_style(
                self.dd_wrap,
                if input.show_drawdown {
                    LayoutStyle::default()
                        .column()
                        .width_percent(1.0)
                        .gap(px(0.0), px(2.0))
                } else {
                    LayoutStyle::default().display_none()
                },
            );
        }

        let rect = ctx.window.node_screen_rect(self.eq_frame.plot_host());
        let cw = if rect.size.width.0 > 1.0 {
            rect.size.width.0
        } else {
            let fallback = if input.width_tier == WidthTier::Wide {
                (self.viewport_w - 48.0) * 0.5
            } else {
                self.viewport_w - 36.0
            };
            fallback.max(200.0)
        };
        let is_pnl = input.series_mode == AnalyticsSeriesMode::CumulativePnl;
        let pts = if is_pnl {
            &input.output.cum_pnl_series
        } else if !input.output.equity_series.is_empty() {
            &input.output.equity_series
        } else {
            &input.output.cum_pnl_series
        };
        let mut sig = (cw.round() as u64)
            ^ ((pts.len() as u64) << 16)
            ^ (u64::from(is_pnl) << 33)
            ^ (u64::from(input.show_drawdown) << 35)
            ^ ((theme.config.market_scheme as u64) << 36);
        if let Some(&(ts, v)) = pts.last() {
            sig ^= (ts as u64).wrapping_mul(17) ^ v.to_bits();
        }
        if self.last_chart1_sig == sig {
            if self.last_chart1_privacy != Some(input.privacy) {
                self.last_chart1_privacy = Some(input.privacy);
                sync_axis_ticks(
                    ctx.window,
                    &mut self.eq_y_ticks,
                    &mut self.eq_y_shown,
                    &self.eq_build.axes.y_ticks,
                    true,
                    input.privacy,
                    self.eq_build.plot,
                    self.last_chart1_cw,
                    CHART_MAIN_H_PX,
                );
            }
            return;
        }
        self.last_chart1_sig = sig;
        self.last_chart1_privacy = Some(input.privacy);
        self.last_chart1_cw = cw;
        bump_counter(|c| c.chart_base_rebuilds += 1);

        self.cached_eq_series.clear();
        self.cached_eq_series.extend_from_slice(pts);
        self.cached_dd_series.clear();
        self.cached_dd_series
            .extend_from_slice(&input.output.underwater_series);

        self.eq_build = build_equity_pnl_chart(
            &self.cached_eq_series,
            cw,
            CHART_MAIN_H_PX,
            &theme.palette,
            is_pnl,
            false,
            input.tz,
            &mut self.scratch,
        );
        self.eq_frame
            .set_base_canvas(ctx.window, self.eq_build.content.clone());
        let show_eq_empty = self.cached_eq_series.is_empty();
        if self.eq_empty_shown != Some(show_eq_empty) {
            self.eq_empty_shown = Some(show_eq_empty);
            let _ = ctx.window.set_layout_style(
                self.eq_empty,
                if show_eq_empty {
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(12.0), px(74.0))
                } else {
                    LayoutStyle::default().display_none()
                },
            );
        }
        sync_axis_ticks(
            ctx.window,
            &mut self.eq_y_ticks,
            &mut self.eq_y_shown,
            &self.eq_build.axes.y_ticks,
            true,
            input.privacy,
            self.eq_build.plot,
            cw,
            CHART_MAIN_H_PX,
        );
        sync_axis_ticks(
            ctx.window,
            &mut self.eq_x_ticks,
            &mut self.eq_x_shown,
            &self.eq_build.axes.x_ticks,
            false,
            false,
            self.eq_build.plot,
            cw,
            CHART_MAIN_H_PX,
        );

        if input.show_drawdown {
            self.dd_build = build_drawdown_chart(
                &self.cached_dd_series,
                cw,
                CHART_DD_H_PX,
                &theme.palette,
                input.tz,
                &mut self.scratch,
            );
            self.dd_frame
                .set_base_canvas(ctx.window, self.dd_build.content.clone());
            sync_axis_ticks(
                ctx.window,
                &mut self.dd_y_ticks,
                &mut self.dd_y_shown,
                &self.dd_build.axes.y_ticks,
                true,
                false,
                self.dd_build.plot,
                cw,
                CHART_DD_H_PX,
            );
            sync_axis_ticks(
                ctx.window,
                &mut self.dd_x_ticks,
                &mut self.dd_x_shown,
                &self.dd_build.axes.x_ticks,
                false,
                false,
                self.dd_build.plot,
                cw,
                CHART_DD_H_PX,
            );
        }
    }

    fn sync_chart2_exposure(&mut self, ctx: &mut UiContext<'_>, input: &AnalyticsSyncInput<'_>) {
        let theme = ctx.theme.clone();
        let p = theme.palette;
        let tr = input.lang.translate();
        let mask = PrivacyMask::new(input.privacy);
        let exp = input.exposure;

        let is_narrow = input.width_tier == WidthTier::Narrow;
        if self.exp_narrow_mode != Some(is_narrow) {
            self.exp_narrow_mode = Some(is_narrow);
            ctx.set_layout_style(
                self.exp_gauge_wrap,
                if is_narrow {
                    LayoutStyle::default().display_none()
                } else {
                    LayoutStyle::default().row().align_center().flex_shrink(0.0)
                },
            );
            ctx.set_layout_style(
                self.exp_bar_wrap,
                if is_narrow {
                    LayoutStyle::default()
                        .column()
                        .width_percent(1.0)
                        .gap(px(0.0), px(2.0))
                } else {
                    LayoutStyle::default().display_none()
                },
            );
            ctx.set_layout_style(
                self.exp_treemap_wrap,
                if is_narrow {
                    LayoutStyle::default().display_none()
                } else {
                    LayoutStyle::default()
                        .relative()
                        .width_percent(1.0)
                        .height(px(TREEMAP_H_PX))
                        .overflow_hidden()
                },
            );
            ctx.set_layout_style(
                self.exp_narrow_list,
                if is_narrow {
                    LayoutStyle::default()
                        .column()
                        .width_percent(1.0)
                        .gap(px(0.0), px(2.0))
                } else {
                    LayoutStyle::default().display_none()
                },
            );
        }

        let chart_data = build_exposure_chart_data(exp, input.privacy);
        self.exp_ratio_bar
            .set_colors(ctx.window, p.market_up, p.market_down);
        self.exp_ratio_bar
            .set_ratio(ctx.window, chart_data.long_ratio);
        self.exp_long_txt.set_text_content(
            ctx.window,
            TextContent::styled(
                format_smolstr!(
                    "{}: {}",
                    tr.text("widget.hyperliquid_wallet.analytics.long_exposure"),
                    mask.compact_usd(exp.long_notional)
                ),
                single_line_ts(
                    &theme,
                    TextRole::NumericCompact,
                    p.market_up,
                    TextAlign::Start,
                ),
            ),
        );
        self.exp_net_txt.set_text_content(
            ctx.window,
            TextContent::styled(
                format_smolstr!(
                    "{}: {}",
                    tr.text("widget.hyperliquid_wallet.analytics.net_exposure"),
                    mask.signed_compact_usd(exp.net_notional)
                ),
                single_line_ts(
                    &theme,
                    TextRole::NumericCompact,
                    p.text_secondary,
                    TextAlign::Center,
                ),
            ),
        );
        self.exp_short_txt.set_text_content(
            ctx.window,
            TextContent::styled(
                format_smolstr!(
                    "{}: {}",
                    tr.text("widget.hyperliquid_wallet.analytics.short_exposure"),
                    mask.compact_usd(exp.short_notional)
                ),
                single_line_ts(
                    &theme,
                    TextRole::NumericCompact,
                    p.market_down,
                    TextAlign::End,
                ),
            ),
        );

        let gauge_score = clamp_f32(
            exp.ltv_pct.unwrap_or(exp.margin_usage_pct) as f32,
            0.0,
            100.0,
        );
        let gauge_lbl = if exp.ltv_pct.is_some() {
            tr.text("widget.hyperliquid_wallet.kpi.ltv")
        } else {
            tr.text("widget.hyperliquid_wallet.kpi.margin_usage")
        };
        if !is_narrow {
            let gauge_sig = (u64::from(gauge_score.to_bits()))
                ^ (u64::from(exp.ltv_pct.is_some()) << 33)
                ^ ((theme.config.market_scheme as u64) << 35)
                ^ (u64::from(input.lang.current() as u8) << 40);
            if self.last_gauge_sig != gauge_sig {
                self.last_gauge_sig = gauge_sig;
                self.exp_gauge.set_state(
                    ctx.window,
                    ArcGaugeState::new(gauge_score, gauge_lbl)
                        .range(0.0, 100.0)
                        .bands(exposure_gauge_bands(&theme)),
                    &theme,
                );
            }
        } else {
            self.exp_bar.set_value(ctx.window, gauge_score / 100.0);
            let bar_txt = format_smolstr!(
                "{}: {} · {}",
                gauge_lbl,
                format_pct(f64::from(gauge_score)),
                format_leverage(exp.eff_leverage)
            );
            self.exp_bar_val.set_text(ctx.window, bar_txt.as_str());
        }

        self.cached_treemap_coins.clear();
        for tile in &exp.treemap_tiles {
            self.cached_treemap_coins.push(tile.coin.clone());
        }

        if !is_narrow {
            let tm_rect = ctx.window.node_screen_rect(self.exp_treemap_wrap);
            let tm_w = if tm_rect.size.width.0 > 1.0 {
                tm_rect.size.width.0
            } else {
                ((self.viewport_w - 48.0) * 0.5).max(180.0)
            };
            let show_tm_empty = chart_data.treemap_items.is_empty();
            if self.exp_treemap_empty_shown != Some(show_tm_empty) {
                self.exp_treemap_empty_shown = Some(show_tm_empty);
                ctx.set_layout_style(
                    self.exp_treemap_empty,
                    if show_tm_empty {
                        LayoutStyle::default()
                            .absolute()
                            .inset_xy(px(12.0), px(58.0))
                    } else {
                        LayoutStyle::default().display_none()
                    },
                );
            }
            let mut tm_sig = (tm_w.round() as u64)
                ^ ((chart_data.treemap_items.len() as u64) << 16)
                ^ (self
                    .hovered_treemap
                    .map_or(u64::MAX, |h| h as u64)
                    .rotate_left(7))
                ^ ((theme.config.market_scheme as u64) << 36)
                ^ 0x9e37_79b9_7f4a_7c15;
            for item in chart_data.treemap_items.iter().take(16) {
                tm_sig = tm_sig.rotate_left(5) ^ item.weight.to_bits() ^ (item.title.len() as u64);
                for b in item.title.bytes() {
                    tm_sig = tm_sig.wrapping_mul(31).wrapping_add(u64::from(b));
                }
                for b in item.subtitle.bytes() {
                    tm_sig = tm_sig.wrapping_mul(31).wrapping_add(u64::from(b));
                }
            }
            if self.last_treemap_struct_sig == tm_sig {
                if self.last_treemap_privacy != Some(input.privacy) {
                    self.last_treemap_privacy = Some(input.privacy);
                    let tile_nodes = ctx.window.children(self.exp_treemap.tiles_layer());
                    for (slot_idx, ft) in self.exp_treemap.fitted().iter().enumerate() {
                        if let (Some(&tile_node), Some(item)) = (
                            tile_nodes.get(slot_idx),
                            chart_data.treemap_items.get(ft.index),
                        ) {
                            let children = ctx.window.children(tile_node);
                            if let Some(&detail_node) = children.get(2) {
                                let _ = ctx
                                    .window
                                    .set_text_paint_only(detail_node, item.detail.clone());
                            }
                        }
                    }
                }
            } else {
                self.last_treemap_struct_sig = tm_sig;
                self.last_treemap_privacy = Some(input.privacy);
                self.exp_treemap.sync(
                    ctx,
                    &chart_data.treemap_items,
                    LogicalSize::new(px(tm_w), px(TREEMAP_H_PX)),
                    16,
                    self.hovered_treemap,
                );
            }
        } else {
            for (idx, slot) in self.exp_narrow_rows.iter_mut().enumerate() {
                if let Some(tile) = exp.treemap_tiles.get(idx) {
                    if !slot.visible {
                        slot.visible = true;
                        ctx.set_layout_style(
                            slot.root,
                            LayoutStyle::default()
                                .row()
                                .width_percent(1.0)
                                .height(px(22.0))
                                .align_center()
                                .justify_between(),
                        );
                    }
                    slot.coin.set_text_content(
                        ctx.window,
                        TextContent::styled(
                            tile.coin.clone(),
                            single_line_ts(
                                &theme,
                                TextRole::CompactLabel,
                                p.text_primary,
                                TextAlign::Start,
                            ),
                        ),
                    );
                    slot.notional.set_text_content(
                        ctx.window,
                        TextContent::styled(
                            mask.compact_usd(tile.notional_usd),
                            single_line_ts(
                                &theme,
                                TextRole::NumericCompact,
                                p.text_secondary,
                                TextAlign::End,
                            ),
                        ),
                    );
                    let r_col = if tile.roe_pct >= 0.0 {
                        p.market_up
                    } else {
                        p.market_down
                    };
                    slot.roe.set_text_content(
                        ctx.window,
                        TextContent::styled(
                            format_signed_pct(tile.roe_pct),
                            single_line_ts(&theme, TextRole::NumericCompact, r_col, TextAlign::End),
                        ),
                    );
                } else if slot.visible {
                    slot.visible = false;
                    ctx.set_layout_style(slot.root, LayoutStyle::default().display_none());
                }
            }
        }
    }

    fn sync_chart3_daily(&mut self, ctx: &mut UiContext<'_>, input: &AnalyticsSyncInput<'_>) {
        let theme_arc = std::sync::Arc::clone(&ctx.theme);
        let theme: &Theme = &theme_arc;
        let p = theme.palette;
        let tr = input.lang.translate();
        let mask = PrivacyMask::new(input.privacy);
        let sc = &input.output.scorecard;

        let num_ts =
            |col: Color| single_line_ts(theme, TextRole::NumericCompact, col, TextAlign::Start);
        let pnl_col = |v: f64| {
            if v > 0.0 {
                p.market_up
            } else if v < 0.0 {
                p.market_down
            } else {
                p.text_secondary
            }
        };
        self.sc_net_val.set_text_content(
            ctx.window,
            TextContent::styled(
                mask.signed_compact_usd(sc.net_pnl),
                num_ts(pnl_col(sc.net_pnl)),
            ),
        );
        self.sc_trading_val.set_text_content(
            ctx.window,
            TextContent::styled(
                mask.signed_compact_usd(sc.realized_trading_pnl),
                num_ts(pnl_col(sc.realized_trading_pnl)),
            ),
        );
        self.sc_funding_val.set_text_content(
            ctx.window,
            TextContent::styled(
                mask.signed_compact_usd(sc.funding_pnl),
                num_ts(pnl_col(sc.funding_pnl)),
            ),
        );
        self.sc_fees_val.set_text_content(
            ctx.window,
            TextContent::styled(mask.compact_usd(sc.fees), num_ts(p.text_secondary)),
        );
        let wl = tr.format(
            "widget.hyperliquid_wallet.analytics.wins_losses",
            &[("wins", &sc.win_count), ("losses", &sc.loss_count)],
        );
        self.sc_winrate_val.set_text_content(
            ctx.window,
            TextContent::styled(
                format_smolstr!("{} ({wl})", format_pct(sc.win_rate_pct)),
                num_ts(p.text_primary),
            ),
        );
        self.sc_pf_val.set_text_content(
            ctx.window,
            TextContent::styled(
                format_profit_factor(sc.profit_factor, sc.win_count > 0),
                num_ts(p.text_primary),
            ),
        );
        self.sc_dd_val.set_text_content(
            ctx.window,
            TextContent::styled(format_pct(-sc.max_drawdown_pct), num_ts(p.market_down)),
        );
        self.sc_ls_val.set_text_content(
            ctx.window,
            TextContent::styled(
                format_smolstr!(
                    "{} / {}",
                    mask.signed_compact_usd(sc.long_pnl),
                    mask.signed_compact_usd(sc.short_pnl)
                ),
                num_ts(p.text_secondary),
            ),
        );

        let rect = ctx.window.node_screen_rect(self.daily_frame.plot_host());
        let cw = if rect.size.width.0 > 1.0 {
            rect.size.width.0
        } else {
            let fallback = if input.width_tier == WidthTier::Wide {
                (self.viewport_w - 48.0) * 0.5
            } else {
                self.viewport_w - 36.0
            };
            fallback.max(200.0)
        };
        let mut sig = (cw.round() as u64)
            ^ ((input.output.daily_pnl.len() as u64) << 16)
            ^ ((theme.config.market_scheme as u64) << 36);
        if let Some(last) = input.output.daily_pnl.last() {
            sig ^= (last.day_start_ms as u64) ^ last.net_pnl.to_bits();
        }
        if self.last_chart3_sig == sig {
            if self.last_chart3_privacy != Some(input.privacy) {
                self.last_chart3_privacy = Some(input.privacy);
                sync_axis_ticks(
                    ctx.window,
                    &mut self.daily_y_ticks,
                    &mut self.daily_y_shown,
                    &self.daily_build.axes.y_ticks,
                    true,
                    input.privacy,
                    self.daily_build.plot,
                    self.last_chart3_cw,
                    CHART_BAR_H_PX,
                );
            }
            return;
        }
        self.last_chart3_sig = sig;
        self.last_chart3_privacy = Some(input.privacy);
        self.last_chart3_cw = cw;
        bump_counter(|c| c.chart_base_rebuilds += 1);

        self.cached_daily.clear();
        self.cached_daily.extend_from_slice(&input.output.daily_pnl);
        self.daily_build = build_daily_net_pnl_chart(
            &self.cached_daily,
            cw,
            CHART_BAR_H_PX,
            &theme.palette,
            false,
            input.tz,
            &mut self.scratch,
        );
        self.daily_frame
            .set_base_canvas(ctx.window, self.daily_build.content.clone());
        let show_daily_empty = self.cached_daily.is_empty();
        if self.daily_empty_shown != Some(show_daily_empty) {
            self.daily_empty_shown = Some(show_daily_empty);
            let _ = ctx.window.set_layout_style(
                self.daily_empty,
                if show_daily_empty {
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(12.0), px(70.0))
                } else {
                    LayoutStyle::default().display_none()
                },
            );
        }
        sync_axis_ticks(
            ctx.window,
            &mut self.daily_y_ticks,
            &mut self.daily_y_shown,
            &self.daily_build.axes.y_ticks,
            true,
            input.privacy,
            self.daily_build.plot,
            cw,
            CHART_BAR_H_PX,
        );
        sync_axis_ticks(
            ctx.window,
            &mut self.daily_x_ticks,
            &mut self.daily_x_shown,
            &self.daily_build.axes.x_ticks,
            false,
            false,
            self.daily_build.plot,
            cw,
            CHART_BAR_H_PX,
        );
    }

    fn sync_chart4_coins(&mut self, ctx: &mut UiContext<'_>, input: &AnalyticsSyncInput<'_>) {
        let theme_arc = std::sync::Arc::clone(&ctx.theme);
        let theme: &Theme = &theme_arc;
        let rect = ctx.window.node_screen_rect(self.coin_frame.plot_host());
        let cw = if rect.size.width.0 > 1.0 {
            rect.size.width.0
        } else {
            let fallback = if input.width_tier == WidthTier::Wide {
                (self.viewport_w - 48.0) * 0.5
            } else {
                self.viewport_w - 36.0
            };
            fallback.max(200.0)
        };
        let mut sig = (cw.round() as u64)
            ^ ((input.output.coin_attribution.len() as u64) << 16)
            ^ ((theme.config.market_scheme as u64) << 36);
        if let Some(first) = input.output.coin_attribution.first() {
            sig ^= first.net_pnl.to_bits();
        }
        if self.last_chart4_sig == sig {
            if self.last_chart4_privacy != Some(input.privacy) {
                self.last_chart4_privacy = Some(input.privacy);
                sync_axis_ticks(
                    ctx.window,
                    &mut self.coin_y_ticks,
                    &mut self.coin_y_shown,
                    &self.coin_build.axes.y_ticks,
                    true,
                    input.privacy,
                    self.coin_build.plot,
                    self.last_chart4_cw,
                    CHART_BAR_H_PX,
                );
            }
            return;
        }
        self.last_chart4_sig = sig;
        self.last_chart4_privacy = Some(input.privacy);
        self.last_chart4_cw = cw;
        bump_counter(|c| c.chart_base_rebuilds += 1);

        self.cached_coins.clear();
        self.cached_coins
            .extend_from_slice(&input.output.coin_attribution);
        let (output, hit_boxes) = build_coin_net_pnl_chart(
            &self.cached_coins,
            MAX_COIN_BARS,
            cw,
            CHART_BAR_H_PX,
            &theme.palette,
            false,
            &mut self.scratch,
        );
        self.coin_build = output;
        self.coin_hit_boxes = hit_boxes;
        self.coin_frame
            .set_base_canvas(ctx.window, self.coin_build.content.clone());
        let show_coin_empty = self.coin_hit_boxes.is_empty();
        if self.coin_empty_shown != Some(show_coin_empty) {
            self.coin_empty_shown = Some(show_coin_empty);
            let _ = ctx.window.set_layout_style(
                self.coin_empty,
                if show_coin_empty {
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(12.0), px(70.0))
                } else {
                    LayoutStyle::default().display_none()
                },
            );
        }
        sync_axis_ticks(
            ctx.window,
            &mut self.coin_y_ticks,
            &mut self.coin_y_shown,
            &self.coin_build.axes.y_ticks,
            true,
            input.privacy,
            self.coin_build.plot,
            cw,
            CHART_BAR_H_PX,
        );
        sync_axis_ticks(
            ctx.window,
            &mut self.coin_x_ticks,
            &mut self.coin_x_shown,
            &self.coin_build.axes.x_ticks,
            false,
            false,
            self.coin_build.plot,
            cw,
            CHART_BAR_H_PX,
        );
    }

    pub fn handle_equity_hover(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        local_x: f32,
        local_y: f32,
        screen_pos: LogicalPoint,
        series_mode: AnalyticsSeriesMode,
        privacy: bool,
        tz: UtcOffset,
        lang: &LanguageState,
    ) {
        if let Some((px_x, px_y)) = self.last_hover_cursor
            && self.active_hover == ActiveHoverChart::Equity
            && (local_x - px_x).abs() < 0.5
            && (local_y - px_y).abs() < 0.5
        {
            return;
        }
        let Some((idx, sx, sy)) = snap_hover_timestamp(
            &self.cached_eq_series,
            self.eq_build.plot,
            self.eq_build.y_min,
            self.eq_build.y_max,
            local_x,
        ) else {
            self.handle_hover_leave(window, theme);
            return;
        };
        self.last_hover_cursor = Some((local_x, local_y));

        if self.active_hover == ActiveHoverChart::Equity && self.last_hover_idx == Some(idx) {
            self.hover_card
                .show_at_point(window, screen_pos, None, theme);
            return;
        }

        self.hide_other_crosshairs(window, ActiveHoverChart::Equity);
        self.active_hover = ActiveHoverChart::Equity;
        self.last_hover_idx = Some(idx);

        window.set_motion_scalar(self.eq_crosshair_v, PropertyKind::TranslateX, sx);
        window.set_motion_scalar(self.eq_crosshair_v, PropertyKind::Opacity, 1.0);
        window.set_motion_scalar(self.eq_hover_dot, PropertyKind::TranslateX, sx - 3.5);
        window.set_motion_scalar(self.eq_hover_dot, PropertyKind::TranslateY, sy - 3.5);
        window.set_motion_scalar(self.eq_hover_dot, PropertyKind::Opacity, 1.0);
        if self.dd_visible {
            window.set_motion_scalar(self.dd_crosshair_v, PropertyKind::TranslateX, sx);
            window.set_motion_scalar(self.dd_crosshair_v, PropertyKind::Opacity, 1.0);
        }

        let (ts, val) = self.cached_eq_series[idx];
        let dd_val = self.cached_dd_series.get(idx).map(|d| d.drawdown_pct);
        let mask = PrivacyMask::new(privacy);
        let tr = lang.translate();
        let val_lbl = if series_mode == AnalyticsSeriesMode::CumulativePnl {
            tr.text("widget.hyperliquid_wallet.analytics.hover_pnl")
        } else {
            tr.text("widget.hyperliquid_wallet.analytics.hover_equity")
        };
        let mut rows: [(SmolStr, SmolStr); 5] = Default::default();
        rows[0] = (
            val_lbl,
            if series_mode == AnalyticsSeriesMode::CumulativePnl {
                mask.signed_compact_usd(val)
            } else {
                mask.compact_usd(val)
            },
        );
        if let Some(dd) = dd_val {
            rows[1] = (
                tr.text("widget.hyperliquid_wallet.analytics.hover_drawdown"),
                format_pct(dd),
            );
        }
        self.sync_hover_card_fields(window, theme, format_date_short(ts, tz), &rows);
        self.hover_card
            .show_at_point(window, screen_pos, None, theme);
    }

    pub fn handle_daily_hover(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        local_x: f32,
        local_y: f32,
        screen_pos: LogicalPoint,
        privacy: bool,
        tz: UtcOffset,
        lang: &LanguageState,
    ) {
        if let Some((px_x, px_y)) = self.last_hover_cursor
            && self.active_hover == ActiveHoverChart::Daily
            && (local_x - px_x).abs() < 0.5
            && (local_y - px_y).abs() < 0.5
        {
            return;
        }
        let Some(idx) = hit_test_bar_index(self.cached_daily.len(), self.daily_build.plot, local_x)
        else {
            self.handle_hover_leave(window, theme);
            return;
        };
        self.last_hover_cursor = Some((local_x, local_y));
        if self.active_hover == ActiveHoverChart::Daily && self.last_hover_idx == Some(idx) {
            self.hover_card
                .show_at_point(window, screen_pos, None, theme);
            return;
        }
        self.hide_other_crosshairs(window, ActiveHoverChart::Daily);
        self.active_hover = ActiveHoverChart::Daily;
        self.last_hover_idx = Some(idx);

        let sx = self
            .daily_build
            .plot
            .index_to_x(idx, self.cached_daily.len());
        window.set_motion_scalar(self.daily_crosshair_v, PropertyKind::TranslateX, sx);
        window.set_motion_scalar(self.daily_crosshair_v, PropertyKind::Opacity, 1.0);

        let b = self.cached_daily[idx];
        let mask = PrivacyMask::new(privacy);
        let tr = lang.translate();
        let rows = [
            (
                tr.text("widget.hyperliquid_wallet.analytics.hover_net_pnl"),
                mask.signed_compact_usd(b.net_pnl),
            ),
            (
                tr.text("widget.hyperliquid_wallet.analytics.realized_trading_pnl"),
                mask.signed_compact_usd(b.realized_trading_pnl),
            ),
            (
                tr.text("widget.hyperliquid_wallet.analytics.funding_pnl"),
                mask.signed_compact_usd(b.funding_pnl),
            ),
            (
                tr.text("widget.hyperliquid_wallet.analytics.fees"),
                mask.compact_usd(b.fees),
            ),
            (
                tr.text("widget.hyperliquid_wallet.analytics.hover_fills"),
                format_smolstr!("{}", b.fill_count),
            ),
        ];
        self.sync_hover_card_fields(window, theme, format_date_short(b.day_start_ms, tz), &rows);
        self.hover_card
            .show_at_point(window, screen_pos, None, theme);
    }

    pub fn handle_coin_hover(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        local_x: f32,
        local_y: f32,
        screen_pos: LogicalPoint,
        privacy: bool,
        lang: &LanguageState,
    ) {
        if let Some((px_x, px_y)) = self.last_hover_cursor
            && self.active_hover == ActiveHoverChart::Coin
            && (local_x - px_x).abs() < 0.5
            && (local_y - px_y).abs() < 0.5
        {
            return;
        }
        let Some(idx) = hit_test_coin_bar(&self.coin_hit_boxes, local_x) else {
            self.handle_hover_leave(window, theme);
            return;
        };
        self.last_hover_cursor = Some((local_x, local_y));
        if self.active_hover == ActiveHoverChart::Coin && self.last_hover_idx == Some(idx) {
            self.hover_card
                .show_at_point(window, screen_pos, None, theme);
            return;
        }
        self.hide_other_crosshairs(window, ActiveHoverChart::Coin);
        self.active_hover = ActiveHoverChart::Coin;
        self.last_hover_idx = Some(idx);

        let hb = &self.coin_hit_boxes[idx];
        let sx = (hb.x_min + hb.x_max) * 0.5;
        window.set_motion_scalar(self.coin_crosshair_v, PropertyKind::TranslateX, sx);
        window.set_motion_scalar(self.coin_crosshair_v, PropertyKind::Opacity, 1.0);

        if let Some(c) = self.cached_coins.get(idx) {
            let mask = PrivacyMask::new(privacy);
            let tr = lang.translate();
            let rows = [
                (
                    tr.text("widget.hyperliquid_wallet.analytics.hover_net_pnl"),
                    mask.signed_compact_usd(c.net_pnl),
                ),
                (
                    tr.text("widget.hyperliquid_wallet.analytics.realized_trading_pnl"),
                    mask.signed_compact_usd(c.realized_trading_pnl),
                ),
                (
                    tr.text("widget.hyperliquid_wallet.analytics.funding_pnl"),
                    mask.signed_compact_usd(c.funding_pnl),
                ),
                (
                    tr.text("widget.hyperliquid_wallet.analytics.fees"),
                    mask.compact_usd(c.fees),
                ),
                (
                    tr.text("widget.hyperliquid_wallet.analytics.hover_fills"),
                    format_smolstr!("{}", c.fill_count),
                ),
            ];
            self.sync_hover_card_fields(window, theme, c.coin.clone(), &rows);
            self.hover_card
                .show_at_point(window, screen_pos, None, theme);
        }
    }

    pub fn handle_hover_leave(&mut self, window: &mut Window, theme: &Theme) {
        if self.active_hover != ActiveHoverChart::None {
            self.hide_other_crosshairs(window, ActiveHoverChart::None);
            self.active_hover = ActiveHoverChart::None;
            self.last_hover_idx = None;
            self.last_hover_cursor = None;
        }
        self.hover_card.hide(window, theme);
    }

    fn hide_other_crosshairs(&self, window: &mut Window, keep: ActiveHoverChart) {
        if keep != ActiveHoverChart::Equity {
            window.set_motion_scalar(self.eq_crosshair_v, PropertyKind::Opacity, 0.0);
            window.set_motion_scalar(self.eq_hover_dot, PropertyKind::Opacity, 0.0);
            window.set_motion_scalar(self.dd_crosshair_v, PropertyKind::Opacity, 0.0);
        }
        if keep != ActiveHoverChart::Daily {
            window.set_motion_scalar(self.daily_crosshair_v, PropertyKind::Opacity, 0.0);
        }
        if keep != ActiveHoverChart::Coin {
            window.set_motion_scalar(self.coin_crosshair_v, PropertyKind::Opacity, 0.0);
        }
    }

    fn sync_hover_card_fields(
        &mut self,
        window: &mut Window,
        _theme: &Theme,
        title: SmolStr,
        rows: &[(SmolStr, SmolStr); 5],
    ) {
        self.hc_title.set_text(window, title.as_str());
        for (slot, (lbl, val)) in self.hc_rows.iter_mut().zip(rows.iter()) {
            let show = !lbl.is_empty();
            if slot.visible != show {
                slot.visible = show;
                window.set_motion_scalar(
                    slot.row,
                    PropertyKind::Opacity,
                    if show { 1.0 } else { 0.0 },
                );
            }
            if show {
                slot.label.set_text(window, lbl.as_str());
                slot.value.set_text(window, val.as_str());
            } else {
                slot.label.set_text(window, "");
                slot.value.set_text(window, "");
            }
        }
    }

    pub fn on_theme_or_locale(&mut self, window: &mut Window, theme: &Theme, lang: &LanguageState) {
        let p = theme.palette;
        let tr = lang.translate();
        let title_ts = single_line_ts(
            theme,
            TextRole::SectionTitle,
            p.text_primary,
            TextAlign::Start,
        );
        let meta_ts = single_line_ts(theme, TextRole::Meta, p.text_muted, TextAlign::Start);

        self.scroll.sync_theme(window, theme);
        self.hover_card.apply_theme(window, theme);
        self.eq_frame.sync_theme(window, theme);
        self.dd_frame.sync_theme(window, theme);
        self.daily_frame.sync_theme(window, theme);
        self.coin_frame.sync_theme(window, theme);
        self.compare_title.set_text_content(
            window,
            TextContent::styled(
                tr.text("widget.hyperliquid_wallet.analytics.bundle_comparison_title"),
                title_ts.clone(),
            ),
        );
        self.eq_title.set_text_content(
            window,
            TextContent::styled(
                tr.text("widget.hyperliquid_wallet.analytics.chart_equity_pnl"),
                title_ts.clone(),
            ),
        );
        self.dd_label.set_text_content(
            window,
            TextContent::styled(
                tr.text("widget.hyperliquid_wallet.analytics.chart_drawdown_label"),
                meta_ts.clone(),
            ),
        );
        self.exp_title.set_text_content(
            window,
            TextContent::styled(
                tr.text("widget.hyperliquid_wallet.analytics.chart_exposure_risk"),
                title_ts.clone(),
            ),
        );
        self.daily_title.set_text_content(
            window,
            TextContent::styled(
                tr.text("widget.hyperliquid_wallet.analytics.chart_net_pnl_daily"),
                title_ts.clone(),
            ),
        );
        self.coin_title.set_text_content(
            window,
            TextContent::styled(
                tr.text("widget.hyperliquid_wallet.analytics.chart_coin_net_pnl"),
                title_ts,
            ),
        );
        self.coin_hint.set_text_content(
            window,
            TextContent::styled(
                tr.text("widget.hyperliquid_wallet.analytics.click_bar_filter"),
                meta_ts.clone(),
            ),
        );

        let sc_keys = [
            "widget.hyperliquid_wallet.analytics.net_pnl",
            "widget.hyperliquid_wallet.analytics.realized_trading_pnl",
            "widget.hyperliquid_wallet.analytics.funding_pnl",
            "widget.hyperliquid_wallet.analytics.fees",
            "widget.hyperliquid_wallet.analytics.win_rate",
            "widget.hyperliquid_wallet.analytics.profit_factor",
            "widget.hyperliquid_wallet.analytics.max_drawdown",
            "widget.hyperliquid_wallet.analytics.long_pnl",
        ];
        for (lbl, key) in self.sc_labels.iter_mut().zip(sc_keys.iter()) {
            lbl.set_text_content(window, TextContent::styled(tr.text(key), meta_ts.clone()));
        }
        let no_data = tr.text("widget.hyperliquid_wallet.analytics.no_data");
        let _ = window.set_text(self.eq_empty, no_data.clone());
        let _ = window.set_text(self.daily_empty, no_data.clone());
        let _ = window.set_text(self.coin_empty, no_data);
        let _ = window.set_text(
            self.exp_treemap_empty,
            tr.text("widget.hyperliquid_wallet.empty.no_positions"),
        );
        self.last_chart1_sig = 0;
        self.last_chart3_sig = 0;
        self.last_chart4_sig = 0;
        self.last_gauge_sig = 0;
        self.last_treemap_struct_sig = 0;
        self.last_treemap_privacy = None;
    }

    pub fn unmount(&mut self, window: &mut Window) {
        self.hover_card.unmount(window);
    }
}

fn exposure_gauge_bands(theme: &Theme) -> Vec<GaugeBand> {
    let p = theme.palette;
    vec![
        GaugeBand::new(35.0, p.success),
        GaugeBand::new(60.0, p.info),
        GaugeBand::new(75.0, p.warning),
        GaugeBand::new(90.0, p.warning),
        GaugeBand::new(100.0, p.danger),
    ]
}

fn mount_analytics_plot_frame(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    a11y_label: SmolStr,
    height_px: f32,
) -> PlotFrameHandle {
    let frame = PlotFrame::mount(
        ctx,
        parent,
        PlotFrameConfig::new(a11y_label)
            .left_axis_width(None)
            .right_axis_width(None)
            .x_axis_height(0.0)
            .enable_zoom_pan(false)
            .show_back_to_latest(false),
    );
    ctx.set_layout_style(
        frame.root(),
        LayoutStyle::default()
            .column()
            .relative()
            .width_percent(1.0)
            .height(px(height_px))
            .flex_shrink(0.0)
            .overflow_hidden(),
    );
    frame
}

fn mount_gpu_crosshair(ctx: &mut UiContext<'_>, parent: NodeId, height: f32) -> NodeId {
    let n = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .absolute()
            .inset_xy(px(0.0), px(8.0))
            .width(px(1.0))
            .height(px((height - 28.0).max(16.0))),
        VisualStyle::default().with_background(ctx.theme.palette.text_muted.with_opacity(0.45)),
    );
    ctx.set_local_layer(n, LocalLayer::Overlay);
    ctx.window.set_pointer_transparent(n, true);
    ctx.set_a11y_hidden(n, true);
    ctx.window.set_motion_scalar(n, PropertyKind::Opacity, 0.0);
    n
}

fn mount_gpu_hover_dot(ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
    let n = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .absolute()
            .inset_xy(px(0.0), px(0.0))
            .size(px(7.0), px(7.0)),
        VisualStyle::default()
            .with_background(ctx.theme.palette.accent)
            .with_radius(ctx.theme.radius.pill),
    );
    ctx.set_local_layer(n, LocalLayer::Overlay);
    ctx.window.set_pointer_transparent(n, true);
    ctx.set_a11y_hidden(n, true);
    ctx.window.set_motion_scalar(n, PropertyKind::Opacity, 0.0);
    n
}

fn mount_y_ticks<const N: usize>(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    ts: &ui::text::shaper::TextStyle,
) -> [RetainedTextHandle; N] {
    std::array::from_fn(|_| {
        let n = ctx.mount_text_styled(
            parent,
            SmolStr::new_static(""),
            ts.clone(),
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(2.0), px(0.0))
                .width(px(52.0)),
        );
        ctx.window.set_pointer_transparent(n, true);
        ctx.window.set_motion_scalar(n, PropertyKind::Opacity, 0.0);
        RetainedTextHandle::adopt(
            n,
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            SmolStr::new_static(""),
            ts.clone(),
        )
    })
}

fn mount_x_ticks<const N: usize>(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    ts: &ui::text::shaper::TextStyle,
) -> [RetainedTextHandle; N] {
    std::array::from_fn(|_| {
        let n = ctx.mount_text_styled(
            parent,
            SmolStr::new_static(""),
            ts.clone(),
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .width(px(56.0)),
        );
        ctx.window.set_pointer_transparent(n, true);
        ctx.window.set_motion_scalar(n, PropertyKind::Opacity, 0.0);
        RetainedTextHandle::adopt(
            n,
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            SmolStr::new_static(""),
            ts.clone(),
        )
    })
}

fn wire_chart_host_resize(
    ctx: &mut UiContext<'_>,
    host: NodeId,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
) {
    let a = Rc::clone(actions);
    let d = dispatcher.clone();
    let last_w = Rc::new(Cell::new(0.0f32));
    ctx.window.on_layout_change(host, move |geom, _| {
        let w = geom.world_rect.size.width.0;
        if w.is_finite() && w > 1.0 && (w - last_w.get()).abs() > 0.5 {
            last_w.set(w);
            push_action(&a, &d, ViewAction::AnalyticsChartHostResized);
        }
    });
}

fn wire_chart_hover(
    ctx: &mut UiContext<'_>,
    host: NodeId,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
    make_hover: fn(f32, f32, LogicalPoint) -> ViewAction,
    leave_action: ViewAction,
) {
    let a = Rc::clone(actions);
    let d = dispatcher.clone();
    let last_pos: Rc<Cell<Option<(f32, f32)>>> = Rc::new(Cell::new(None));
    ctx.window.on_event(host, EventPhase::Target, move |ev, _| {
        match ev.event {
            RoutedEvent::PointerMove { position, .. } => {
                let lx = position.x.0 - ev.current_rect.origin.x.0;
                let ly = position.y.0 - ev.current_rect.origin.y.0;
                let moved = match last_pos.get() {
                    None => true,
                    Some((px0, py0)) => (lx - px0).abs() >= 0.5 || (ly - py0).abs() >= 0.5,
                };
                if moved {
                    last_pos.set(Some((lx, ly)));
                    push_action(&a, &d, make_hover(lx, ly, position));
                }
            }
            RoutedEvent::PointerLeave => {
                last_pos.set(None);
                push_action(&a, &d, leave_action.clone());
            }
            _ => {}
        }
        Propagation::Continue
    });
}

fn mount_scorecard_cell(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    label: SmolStr,
) -> (RetainedTextHandle, RetainedTextHandle) {
    let theme_arc = std::sync::Arc::clone(&ctx.theme);
    let theme: &Theme = &theme_arc;
    let p = theme.palette;
    let cell = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .column()
            .flex_grow(1.0)
            .flex_shrink(1.0)
            .min_width(px(0.0))
            .gap(px(0.0), px(1.0)),
        VisualStyle::default(),
    );
    let l_ts = single_line_ts(theme, TextRole::Meta, p.text_muted, TextAlign::Start);
    let ln = ctx.mount_text_styled(
        cell,
        label.clone(),
        l_ts.clone(),
        LayoutStyle::default().width_percent(1.0),
    );
    let v_ts = single_line_ts(
        theme,
        TextRole::NumericCompact,
        p.text_primary,
        TextAlign::Start,
    );
    let vn = ctx.mount_text_styled(
        cell,
        SmolStr::new_static("—"),
        v_ts.clone(),
        LayoutStyle::default().width_percent(1.0),
    );
    (
        RetainedTextHandle::adopt(ln, RetainedTextMode::FixedBox, TextRole::Meta, label, l_ts),
        RetainedTextHandle::adopt(
            vn,
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            SmolStr::new_static("—"),
            v_ts,
        ),
    )
}

fn mount_compare_row(ctx: &mut UiContext<'_>, parent: NodeId) -> CompareRowSlot {
    let theme_arc = std::sync::Arc::clone(&ctx.theme);
    let theme: &Theme = &theme_arc;
    let p = theme.palette;
    let root = ctx.mount_box(
        parent,
        LayoutStyle::default().display_none(),
        VisualStyle::default(),
    );
    let l_ts = single_line_ts(
        theme,
        TextRole::CompactLabel,
        p.text_primary,
        TextAlign::Start,
    );
    let n_ts = single_line_ts(
        theme,
        TextRole::NumericCompact,
        p.text_primary,
        TextAlign::End,
    );
    let nn = ctx.mount_text_styled(
        root,
        SmolStr::new_static(""),
        l_ts.clone(),
        LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
    );
    let en = ctx.mount_text_styled(
        root,
        SmolStr::new_static(""),
        n_ts.clone(),
        LayoutStyle::default().width(px(88.0)).flex_shrink(0.0),
    );
    let un = ctx.mount_text_styled(
        root,
        SmolStr::new_static(""),
        n_ts.clone(),
        LayoutStyle::default().width(px(88.0)).flex_shrink(0.0),
    );
    let mn = ctx.mount_text_styled(
        root,
        SmolStr::new_static(""),
        n_ts.clone(),
        LayoutStyle::default().width(px(64.0)).flex_shrink(0.0),
    );
    CompareRowSlot {
        root,
        name: RetainedTextHandle::adopt(
            nn,
            RetainedTextMode::FixedBox,
            TextRole::CompactLabel,
            SmolStr::new_static(""),
            l_ts,
        ),
        equity: RetainedTextHandle::adopt(
            en,
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            SmolStr::new_static(""),
            n_ts.clone(),
        ),
        upnl: RetainedTextHandle::adopt(
            un,
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            SmolStr::new_static(""),
            n_ts.clone(),
        ),
        margin: RetainedTextHandle::adopt(
            mn,
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            SmolStr::new_static(""),
            n_ts,
        ),
        visible: false,
    }
}

fn mount_narrow_exp_row(ctx: &mut UiContext<'_>, parent: NodeId) -> NarrowExposureRowSlot {
    let theme_arc = std::sync::Arc::clone(&ctx.theme);
    let theme: &Theme = &theme_arc;
    let p = theme.palette;
    let root = ctx.mount_box(
        parent,
        LayoutStyle::default().display_none(),
        VisualStyle::default(),
    );
    let l_ts = single_line_ts(
        theme,
        TextRole::CompactLabel,
        p.text_primary,
        TextAlign::Start,
    );
    let n_ts = single_line_ts(
        theme,
        TextRole::NumericCompact,
        p.text_secondary,
        TextAlign::End,
    );
    let cn = ctx.mount_text_styled(
        root,
        SmolStr::new_static(""),
        l_ts.clone(),
        LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
    );
    let nn = ctx.mount_text_styled(
        root,
        SmolStr::new_static(""),
        n_ts.clone(),
        LayoutStyle::default().width(px(76.0)).flex_shrink(0.0),
    );
    let rn = ctx.mount_text_styled(
        root,
        SmolStr::new_static(""),
        n_ts.clone(),
        LayoutStyle::default().width(px(64.0)).flex_shrink(0.0),
    );
    NarrowExposureRowSlot {
        root,
        coin: RetainedTextHandle::adopt(
            cn,
            RetainedTextMode::FixedBox,
            TextRole::CompactLabel,
            SmolStr::new_static(""),
            l_ts,
        ),
        notional: RetainedTextHandle::adopt(
            nn,
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            SmolStr::new_static(""),
            n_ts.clone(),
        ),
        roe: RetainedTextHandle::adopt(
            rn,
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            SmolStr::new_static(""),
            n_ts,
        ),
        visible: false,
    }
}

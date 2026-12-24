use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use data_core::{address::EvmAddress, decimal::Decimal};
use i18n::t;
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    animation::PropertyKind,
    app::{LocalLayer, Window},
    chart::ChartContent,
    color::Color,
    controls::{
        button::{SegmentedControl, SegmentedControlHandle, SegmentedOption},
        feedback::{Badge, BadgeHandle, BadgeTone},
        overlay::{HoverCard, PersistentHoverCardHandle},
        scrollbar::{OverlayScrollbar, OverlayScrollbarHandle},
    },
    event::PointerButton,
    finance::{
        gauge::{ArcGauge, ArcGaugeHandle, ArcGaugeState},
        plot_frame::PlotTooltipLine,
        treemap::{TreemapCallbacks, TreemapItem, TreemapPool},
    },
    interaction::{EventPhase, PopupAlign, PopupSide, Propagation, RoutedEvent},
    kit::context::UiContext,
    math::{LogicalEdges, LogicalPoint, LogicalSize, clamp_f32, px},
    runtime::types::Dispatcher,
    style::{Cursor, VisualStyle},
    text::shaper::TextAlign,
    theme::{ControlSize, SurfaceRole, TextRole, Theme},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::{
    analytics::ExecutionTimelineModel,
    charts::{
        BuiltCoinBarScene, BuiltSeriesScene, BuiltTimelineScene, EquityChartMode, HudSnapshot,
        SceneScratch, TimelineHoverParams, build_coin_pnl_base, build_coin_pnl_hover,
        build_daily_pnl_base, build_daily_pnl_hover, build_drawdown_base, build_drawdown_hover,
        build_drawdown_hover_at_index, build_equity_pnl_base, build_equity_pnl_hover,
        build_exposure_treemap_items, build_timeline_base, build_timeline_hover, coin_hit_slot,
        timeline_hit_bucket,
    },
    config::{
        HistoryWindow, HyperliquidWalletConfig, PortfolioRange, PortfolioScope, TimelineMetric,
        TimelineWindow,
    },
    engine::{FastPriceBook, WalletAccountState},
    format::{PrivacyMask, format_pct},
    view::types::{
        GpuRatioBar, LayoutMode, ViewAction, bump_analytics_rebuild, bump_chart_base_rebuild,
        bump_hover_card_rebuild, bump_slot_update, col_g, col_w, ls, row_c, row_w, single_line_ts,
        update_text_diff,
    },
};

const EQ_CARD_H_PX: f32 = 136.0;
const DD_CARD_H_PX: f32 = 82.0;
const MID_CARD_H_PX: f32 = 196.0;
const BOT_CARD_H_PX: f32 = 156.0;
const SECTION_GAP_PX: f32 = 6.0;
const MAX_COIN_BAR_LABELS: usize = 12;
const HOVER_CARD_WIDTH_PX: f32 = 244.0;

struct AnalyticsHoverCardDom {
    handle: PersistentHoverCardHandle,
    surface_painted: bool,
    last_anchor: Option<NodeId>,
    title: NodeId,
    lines: [(NodeId, NodeId); 4],
    last_title: SmolStr,
    last_lines: [(SmolStr, SmolStr, Color); 4],
}

impl AnalyticsHoverCardDom {
    fn mount(ctx: &mut UiContext<'_>) -> Self {
        bump_hover_card_rebuild();
        let theme = ctx.theme.clone();
        let p = theme.palette;
        let sp = theme.spacing;
        let mut nodes_out: Option<(NodeId, [(NodeId, NodeId); 4])> = None;

        let handle = HoverCard::new()
            .side(PopupSide::Top)
            .align(PopupAlign::Center)
            .offset(8.0)
            .margin(8.0)
            .width(px(HOVER_CARD_WIDTH_PX))
            .padding(LogicalEdges::all(sp.sm))
            .animate_enter(false)
            .mount_persistent(ctx, |c, root| {
                let title = c.mount_text_styled(
                    root,
                    SmolStr::new_static(""),
                    single_line_ts(
                        &c.theme,
                        TextRole::CompactLabel,
                        p.text_primary,
                        TextAlign::Start,
                    ),
                    ls().width_percent(1.0),
                );
                c.window.set_pointer_transparent(title, true);

                let mut mk_line = || -> (NodeId, NodeId) {
                    let row = c.mount_box(
                        root,
                        row_w(sp.sm.0).justify_between(),
                        VisualStyle::default(),
                    );
                    c.window.set_pointer_transparent(row, true);
                    let l = c.mount_text_styled(
                        row,
                        SmolStr::new_static(""),
                        single_line_ts(&c.theme, TextRole::Meta, p.text_muted, TextAlign::Start),
                        ls().flex_shrink(0.0),
                    );
                    c.window.set_pointer_transparent(l, true);
                    let v = c.mount_text_styled(
                        row,
                        SmolStr::new_static(""),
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

                let lines = [mk_line(), mk_line(), mk_line(), mk_line()];
                nodes_out = Some((title, lines));
            });

        let (title, lines) = nodes_out.expect("analytics hover nodes");
        Self {
            handle,
            surface_painted: false,
            last_anchor: None,
            title,
            lines,
            last_title: SmolStr::new_static(""),
            last_lines: std::array::from_fn(|_| {
                (
                    SmolStr::new_static(""),
                    SmolStr::new_static(""),
                    p.text_primary,
                )
            }),
        }
    }

    fn show(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        anchor: NodeId,
        title: SmolStr,
        lines: &[PlotTooltipLine],
    ) {
        let p = theme.palette;
        if !self.surface_painted {
            self.surface_painted = true;
            self.handle.apply_theme(window, theme);
        }
        if self.last_title != title {
            self.last_title = title.clone();
            window.set_text_paint_only(self.title, title);
        }
        for (idx, &(ln, vn)) in self.lines.iter().enumerate() {
            if let Some(line) = lines.get(idx) {
                if self.last_lines[idx].0 != line.label {
                    self.last_lines[idx].0 = line.label.clone();
                    window.set_text_paint_only(ln, line.label.clone());
                }
                if self.last_lines[idx].1 != line.value {
                    self.last_lines[idx].1 = line.value.clone();
                    window.set_text_paint_only(vn, line.value.clone());
                }
                if self.last_lines[idx].2 != line.color {
                    self.last_lines[idx].2 = line.color;
                    window.set_text_color(vn, line.color);
                }
            } else {
                if !self.last_lines[idx].0.is_empty() {
                    self.last_lines[idx].0 = SmolStr::new_static("");
                    window.set_text_paint_only(ln, SmolStr::new_static(""));
                }
                if !self.last_lines[idx].1.is_empty() {
                    self.last_lines[idx].1 = SmolStr::new_static("");
                    window.set_text_paint_only(vn, SmolStr::new_static(""));
                }
                if self.last_lines[idx].2 != p.text_primary {
                    self.last_lines[idx].2 = p.text_primary;
                    window.set_text_color(vn, p.text_primary);
                }
            }
        }
        if !self.handle.is_visible() || self.last_anchor != Some(anchor) {
            self.last_anchor = Some(anchor);
            self.handle.show_anchored(window, anchor, theme);
        }
    }

    fn hide(&mut self, window: &mut Window, theme: &Theme) {
        self.last_anchor = None;
        self.handle.hide(window, theme);
    }
}

pub struct AnalyticsView {
    root: NodeId,
    viewport: NodeId,
    content_layer: NodeId,
    scrollbar: OverlayScrollbarHandle,

    eq_card: NodeId,
    eq_title: NodeId,
    eq_hud_val: NodeId,
    eq_hud_sub: NodeId,
    eq_mode_seg: SegmentedControlHandle,
    eq_chart_box: NodeId,
    eq_base_chart: NodeId,
    eq_hover_chart: NodeId,
    eq_empty: NodeId,
    eq_scene: Option<BuiltSeriesScene>,
    eq_base_sig: Option<(EvmAddress, u64, u8, u8, u8, i32, bool, u32, u32)>,
    last_eq_hud_val: (SmolStr, Color),
    last_eq_hud_sub: (SmolStr, Color),

    dd_card: NodeId,
    dd_title: NodeId,
    dd_hud_val: NodeId,
    dd_hud_sub: NodeId,
    dd_chart_box: NodeId,
    dd_base_chart: NodeId,
    dd_hover_chart: NodeId,
    dd_scene: Option<BuiltSeriesScene>,
    dd_base_sig: Option<(EvmAddress, u64, u8, u8, i32, u32, u32)>,
    last_dd_hud_val: (SmolStr, Color),
    last_dd_hud_sub: (SmolStr, Color),

    mid_row: NodeId,
    exp_card: NodeId,
    exp_title: NodeId,
    risk_badge: BadgeHandle,
    treemap_host: NodeId,
    treemap: TreemapPool,
    treemap_items: Vec<TreemapItem>,
    treemap_sig: Option<(EvmAddress, u64, u64, bool, u32, u32)>,
    treemap_struct_sig: Option<(EvmAddress, u64, bool, u32, u32)>,
    exp_kpi_sig: Option<(EvmAddress, u64, u64, u64, bool, i18n::locale::Locale)>,
    margin_gauge: ArcGaugeHandle,
    last_gauge_sig: Option<(u8, u8)>,
    ls_bar: GpuRatioBar,
    ls_label: NodeId,
    last_ls_text: (SmolStr, Color),

    alpha_card: NodeId,
    alpha_title: NodeId,
    daily_hud_val: NodeId,
    last_daily_hud_val: (SmolStr, Color),
    alpha_cells: [NodeId; 10],
    last_alpha_vals: [(SmolStr, Color); 10],
    alpha_cells_sig: Option<(EvmAddress, u64, u64, u8, i64, bool, i18n::locale::Locale)>,
    daily_chart_box: NodeId,
    daily_base_chart: NodeId,
    daily_hover_chart: NodeId,
    daily_scene: Option<BuiltSeriesScene>,
    daily_base_sig: Option<(EvmAddress, u64, u64, u8, i32, bool, u32, u32)>,

    bot_row: NodeId,
    coin_card: NodeId,
    coin_title: NodeId,
    coin_chart_box: NodeId,
    coin_base_chart: NodeId,
    coin_hover_chart: NodeId,
    coin_labels: [NodeId; MAX_COIN_BAR_LABELS],
    last_coin_labels: [(SmolStr, f32, bool); MAX_COIN_BAR_LABELS],
    coin_scene: Option<BuiltCoinBarScene>,
    coin_base_sig: Option<(EvmAddress, u64, u64, u8, bool, u32, u32)>,

    tl_card: NodeId,
    tl_title: NodeId,
    tl_hint: NodeId,
    tl_win_seg: SegmentedControlHandle,
    tl_metric_seg: SegmentedControlHandle,
    tl_chart_box: NodeId,
    tl_base_chart: NodeId,
    tl_hover_chart: NodeId,
    tl_scene: Option<BuiltTimelineScene>,
    tl_base_sig: Option<(EvmAddress, u64, u8, u8, bool, i32, u32, u32)>,
    last_eq_hover_sig: Option<(usize, bool)>,
    last_dd_hover_hud: Option<(usize, bool)>,
    last_daily_hover_sig: Option<(usize, bool)>,
    last_coin_hover_sig: Option<(usize, bool)>,
    last_tl_hover_sig: Option<(usize, bool)>,

    hover_card: AnalyticsHoverCardDom,
    visible: bool,
    scroll_y: f32,
    scroll_y_ref: Rc<Cell<f32>>,
    last_translate_y: f32,
    last_vp_h: f32,
    last_sb_state: (f32, f32, f32),
    row_opacity: [bool; 4],
    last_mode: Option<LayoutMode>,
    last_locale: Option<i18n::locale::Locale>,
    last_risk_sig: Option<u8>,
    scratch: SceneScratch,
}

impl AnalyticsView {
    pub fn mount(
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        config: &HyperliquidWalletConfig,
        actions: Rc<RefCell<Vec<ViewAction>>>,
        dispatcher: Dispatcher,
        lang: &LanguageState,
    ) -> Self {
        bump_analytics_rebuild();
        let theme = ctx.theme.clone();
        let p = theme.palette;
        let sp = theme.spacing;

        let root = ctx.mount_box(
            parent,
            ls().column()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let viewport = ctx.mount_box(
            root,
            ls().column()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let content_layer = ctx.mount_box(
            viewport,
            col_w(SECTION_GAP_PX)
                .padding(LogicalEdges::all(sp.sm))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );

        let eq_card = ctx.mount_surface(
            content_layer,
            SurfaceRole::SectionCard,
            col_w(sp.xs.0)
                .height(px(EQ_CARD_H_PX))
                .flex_shrink(0.0)
                .padding(LogicalEdges::all(sp.sm))
                .overflow_hidden(),
        );
        let eq_hdr = ctx.mount_box(
            eq_card,
            row_w(sp.xs.0).align_center().flex_shrink(0.0),
            VisualStyle::default(),
        );
        let eq_title = ctx.mount_text_styled(
            eq_hdr,
            lang.text("widget.hyperliquid_wallet.chart_equity_pnl"),
            single_line_ts(
                &theme,
                TextRole::PanelTitle,
                p.text_primary,
                TextAlign::Start,
            ),
            ls().flex_shrink(0.0),
        );
        let eq_hud_val = ctx.mount_text_styled(
            eq_hdr,
            SmolStr::new_static("--"),
            single_line_ts(
                &theme,
                TextRole::NumericCompact,
                p.text_primary,
                TextAlign::Start,
            ),
            ls().flex_shrink(1.0).min_width(px(0.0)),
        );
        let eq_hud_sub = ctx.mount_text_styled(
            eq_hdr,
            SmolStr::new_static(""),
            single_line_ts(&theme, TextRole::Meta, p.text_muted, TextAlign::Start),
            ls().flex_grow(1.0).min_width(px(0.0)),
        );

        let q = Rc::clone(&actions);
        let d = dispatcher.clone();
        let eq_mode_seg = SegmentedControl::new(
            vec![
                SegmentedOption::new(
                    "equity",
                    lang.text("widget.hyperliquid_wallet.chart_mode_equity"),
                ),
                SegmentedOption::new("pnl", lang.text("widget.hyperliquid_wallet.chart_mode_pnl")),
            ],
            0,
        )
        .size(ControlSize::Xs)
        .mount_with(ctx, eq_hdr, move |idx| {
            let mode = if idx == 1 {
                EquityChartMode::CumulativePnl
            } else {
                EquityChartMode::Equity
            };
            q.borrow_mut().push(ViewAction::SetEquityChartMode(mode));
            d.wake();
        });

        let eq_chart_box = ctx.mount_box(
            eq_card,
            ls().width_percent(1.0)
                .flex_grow(1.0)
                .min_size(px(0.0), px(40.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.set_cursor(eq_chart_box, Cursor::Crosshair);
        let eq_base_chart = ctx.mount_chart(eq_chart_box, ChartContent::default(), ls().fill());
        ctx.set_local_layer(eq_base_chart, LocalLayer::Base);
        ctx.window.set_pointer_transparent(eq_base_chart, true);
        let eq_hover_chart = ctx.mount_chart(
            eq_chart_box,
            ChartContent::default(),
            ls().absolute().inset_all(px(0.0)),
        );
        ctx.set_local_layer(eq_hover_chart, LocalLayer::Overlay);
        ctx.window.set_pointer_transparent(eq_hover_chart, true);
        let eq_empty = ctx.mount_text_styled(
            eq_chart_box,
            lang.text("widget.hyperliquid_wallet.chart_no_data"),
            single_line_ts(&theme, TextRole::Meta, p.text_muted, TextAlign::Center),
            ls().absolute().inset_xy(px(12.0), px(36.0)),
        );
        ctx.window.set_pointer_transparent(eq_empty, true);
        ctx.window
            .set_motion_scalar(eq_empty, PropertyKind::Opacity, 0.0);

        let q = Rc::clone(&actions);
        let d = dispatcher.clone();
        ctx.window
            .on_event(eq_chart_box, EventPhase::Target, move |ev, _| {
                match ev.event {
                    RoutedEvent::PointerMove { position, .. } => {
                        q.borrow_mut().push(ViewAction::EquityChartHover(position));
                        d.wake();
                        Propagation::Continue
                    }
                    RoutedEvent::PointerLeave => {
                        q.borrow_mut().push(ViewAction::EquityChartLeave);
                        d.wake();
                        Propagation::Continue
                    }
                    _ => Propagation::Continue,
                }
            });

        let dd_card = ctx.mount_surface(
            content_layer,
            SurfaceRole::SectionCard,
            col_w(sp.xs.0)
                .height(px(DD_CARD_H_PX))
                .flex_shrink(0.0)
                .padding(LogicalEdges::all(sp.sm))
                .overflow_hidden(),
        );
        let dd_hdr = ctx.mount_box(
            dd_card,
            row_w(sp.xs.0).align_center().flex_shrink(0.0),
            VisualStyle::default(),
        );
        let dd_title = ctx.mount_text_styled(
            dd_hdr,
            lang.text("widget.hyperliquid_wallet.chart_drawdown"),
            single_line_ts(
                &theme,
                TextRole::PanelTitle,
                p.text_primary,
                TextAlign::Start,
            ),
            ls().flex_shrink(0.0),
        );
        let dd_hud_val = ctx.mount_text_styled(
            dd_hdr,
            SmolStr::new_static("--"),
            single_line_ts(
                &theme,
                TextRole::NumericCompact,
                p.text_primary,
                TextAlign::Start,
            ),
            ls().flex_shrink(1.0).min_width(px(0.0)),
        );
        let dd_hud_sub = ctx.mount_text_styled(
            dd_hdr,
            SmolStr::new_static(""),
            single_line_ts(&theme, TextRole::Meta, p.text_muted, TextAlign::Start),
            ls().flex_grow(1.0).min_width(px(0.0)),
        );

        let dd_chart_box = ctx.mount_box(
            dd_card,
            ls().width_percent(1.0)
                .flex_grow(1.0)
                .min_size(px(0.0), px(32.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.set_cursor(dd_chart_box, Cursor::Crosshair);
        let dd_base_chart = ctx.mount_chart(dd_chart_box, ChartContent::default(), ls().fill());
        ctx.set_local_layer(dd_base_chart, LocalLayer::Base);
        ctx.window.set_pointer_transparent(dd_base_chart, true);
        let dd_hover_chart = ctx.mount_chart(
            dd_chart_box,
            ChartContent::default(),
            ls().absolute().inset_all(px(0.0)),
        );
        ctx.set_local_layer(dd_hover_chart, LocalLayer::Overlay);
        ctx.window.set_pointer_transparent(dd_hover_chart, true);

        let q = Rc::clone(&actions);
        let d = dispatcher.clone();
        ctx.window
            .on_event(dd_chart_box, EventPhase::Target, move |ev, _| {
                match ev.event {
                    RoutedEvent::PointerMove { position, .. } => {
                        q.borrow_mut()
                            .push(ViewAction::DrawdownChartHover(position));
                        d.wake();
                        Propagation::Continue
                    }
                    RoutedEvent::PointerLeave => {
                        q.borrow_mut().push(ViewAction::DrawdownChartLeave);
                        d.wake();
                        Propagation::Continue
                    }
                    _ => Propagation::Continue,
                }
            });

        let mid_row = ctx.mount_box(
            content_layer,
            row_w(SECTION_GAP_PX).flex_shrink(0.0),
            VisualStyle::default(),
        );

        let exp_card = ctx.mount_surface(
            mid_row,
            SurfaceRole::SectionCard,
            col_w(sp.xs.0)
                .flex_grow(1.1)
                .flex_basis(px(0.0))
                .min_width(px(0.0))
                .height(px(MID_CARD_H_PX))
                .padding(LogicalEdges::all(sp.sm))
                .overflow_hidden(),
        );
        let exp_hdr = ctx.mount_box(
            exp_card,
            row_w(sp.xs.0)
                .align_center()
                .justify_between()
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let exp_title = ctx.mount_text_styled(
            exp_hdr,
            lang.text("widget.hyperliquid_wallet.chart_exposure_allocation"),
            single_line_ts(
                &theme,
                TextRole::PanelTitle,
                p.text_primary,
                TextAlign::Start,
            ),
            ls().flex_shrink(1.0).min_width(px(0.0)),
        );
        let risk_badge = Badge::new(lang.text("widget.hyperliquid_wallet.margin_risk_low"))
            .tone(BadgeTone::Success)
            .mount(ctx, exp_hdr);

        let exp_body = ctx.mount_box(
            exp_card,
            row_w(sp.sm.0)
                .flex_grow(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let treemap_host = ctx.mount_box(
            exp_body,
            ls().flex_grow(1.0)
                .height_percent(1.0)
                .min_size(px(80.0), px(80.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let q_tm = Rc::clone(&actions);
        let d_tm = dispatcher.clone();
        let treemap = TreemapPool::mount(
            ctx,
            treemap_host,
            TreemapCallbacks {
                on_hover: Some(Rc::new(RefCell::new(move |opt_idx| {
                    q_tm.borrow_mut().push(ViewAction::TreemapHover(opt_idx));
                    d_tm.wake();
                }))),
                ..Default::default()
            },
        );

        let gauge_col = ctx.mount_box(
            exp_body,
            col_g(sp.xs.0)
                .width(px(124.0))
                .flex_shrink(0.0)
                .align_center()
                .justify_center(),
            VisualStyle::default(),
        );
        let gauge_bands = [
            p.success,
            p.severity_scale[0],
            p.severity_scale[1],
            p.severity_scale[2],
            p.severity_scale[3],
        ];
        let margin_gauge = ArcGauge::new(
            0.0,
            lang.text("widget.hyperliquid_wallet.margin_health"),
            px(116.0),
            px(76.0),
        )
        .band_colors(gauge_bands)
        .mount(ctx, gauge_col);
        let ls_bar = GpuRatioBar::mount(ctx, gauge_col, 4.0);
        let ls_label = ctx.mount_text_styled(
            gauge_col,
            SmolStr::new_static("--"),
            single_line_ts(&theme, TextRole::Meta, p.text_muted, TextAlign::Center),
            ls().width_percent(1.0),
        );

        let alpha_card = ctx.mount_surface(
            mid_row,
            SurfaceRole::SectionCard,
            col_w(sp.xs.0)
                .flex_grow(1.0)
                .flex_basis(px(0.0))
                .min_width(px(0.0))
                .height(px(MID_CARD_H_PX))
                .padding(LogicalEdges::all(sp.sm))
                .overflow_hidden(),
        );
        let alpha_hdr = ctx.mount_box(
            alpha_card,
            row_w(sp.xs.0)
                .align_center()
                .justify_between()
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let alpha_title = ctx.mount_text_styled(
            alpha_hdr,
            lang.text("widget.hyperliquid_wallet.alpha_profile"),
            single_line_ts(
                &theme,
                TextRole::PanelTitle,
                p.text_primary,
                TextAlign::Start,
            ),
            ls().flex_shrink(0.0),
        );
        let daily_hud_val = ctx.mount_text_styled(
            alpha_hdr,
            SmolStr::new_static("--"),
            single_line_ts(
                &theme,
                TextRole::NumericCompact,
                p.text_primary,
                TextAlign::End,
            ),
            ls().flex_grow(1.0).min_width(px(0.0)),
        );

        let alpha_grid = ctx.mount_box(
            alpha_card,
            row_w(sp.xs.0).wrap().flex_shrink(0.0),
            VisualStyle::default(),
        );
        let label_keys = [
            "widget.hyperliquid_wallet.alpha_win_rate",
            "widget.hyperliquid_wallet.alpha_profit_factor",
            "widget.hyperliquid_wallet.alpha_avg_win",
            "widget.hyperliquid_wallet.alpha_avg_loss",
            "widget.hyperliquid_wallet.alpha_realized_pnl",
            "widget.hyperliquid_wallet.alpha_funding_pnl",
            "widget.hyperliquid_wallet.alpha_fees",
            "widget.hyperliquid_wallet.alpha_net_pnl",
            "widget.hyperliquid_wallet.alpha_long_pnl",
            "widget.hyperliquid_wallet.alpha_short_pnl",
        ];
        let mut cell_nodes = Vec::with_capacity(10);
        for key in label_keys {
            cell_nodes.push(ctx.mount_text_styled(
                alpha_grid,
                lang.text(key),
                single_line_ts(
                    &theme,
                    TextRole::CompactLabel,
                    p.text_primary,
                    TextAlign::Start,
                ),
                ls().width_percent(0.31).min_width(px(120.0)).flex_grow(1.0),
            ));
        }
        let alpha_cells: [NodeId; 10] = cell_nodes.try_into().expect("10 alpha cells");

        let daily_chart_box = ctx.mount_box(
            alpha_card,
            ls().width_percent(1.0)
                .flex_grow(1.0)
                .min_size(px(0.0), px(40.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.set_cursor(daily_chart_box, Cursor::Crosshair);
        let daily_base_chart =
            ctx.mount_chart(daily_chart_box, ChartContent::default(), ls().fill());
        ctx.set_local_layer(daily_base_chart, LocalLayer::Base);
        ctx.window.set_pointer_transparent(daily_base_chart, true);
        let daily_hover_chart = ctx.mount_chart(
            daily_chart_box,
            ChartContent::default(),
            ls().absolute().inset_all(px(0.0)),
        );
        ctx.set_local_layer(daily_hover_chart, LocalLayer::Overlay);
        ctx.window.set_pointer_transparent(daily_hover_chart, true);

        let q = Rc::clone(&actions);
        let d = dispatcher.clone();
        ctx.window
            .on_event(daily_chart_box, EventPhase::Target, move |ev, _| {
                match ev.event {
                    RoutedEvent::PointerMove { position, .. } => {
                        q.borrow_mut().push(ViewAction::DailyChartHover(position));
                        d.wake();
                        Propagation::Continue
                    }
                    RoutedEvent::PointerLeave => {
                        q.borrow_mut().push(ViewAction::DailyChartLeave);
                        d.wake();
                        Propagation::Continue
                    }
                    _ => Propagation::Continue,
                }
            });

        let bot_row = ctx.mount_box(
            content_layer,
            row_w(SECTION_GAP_PX).flex_shrink(0.0),
            VisualStyle::default(),
        );

        let coin_card = ctx.mount_surface(
            bot_row,
            SurfaceRole::SectionCard,
            col_w(sp.xs.0)
                .flex_grow(1.0)
                .flex_basis(px(0.0))
                .min_width(px(0.0))
                .height(px(BOT_CARD_H_PX))
                .padding(LogicalEdges::all(sp.sm))
                .overflow_hidden(),
        );
        let coin_title = ctx.mount_text_styled(
            coin_card,
            lang.text("widget.hyperliquid_wallet.chart_coin_pnl"),
            single_line_ts(
                &theme,
                TextRole::PanelTitle,
                p.text_primary,
                TextAlign::Start,
            ),
            ls().width_percent(1.0).flex_shrink(0.0),
        );
        let coin_chart_box = ctx.mount_box(
            coin_card,
            ls().width_percent(1.0)
                .flex_grow(1.0)
                .min_size(px(0.0), px(48.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.set_cursor(coin_chart_box, Cursor::Crosshair);
        let coin_labels: [NodeId; MAX_COIN_BAR_LABELS] = std::array::from_fn(|_| {
            let lbl = ctx.mount_text_styled(
                coin_chart_box,
                SmolStr::new_static(""),
                single_line_ts(&theme, TextRole::Meta, p.text_secondary, TextAlign::Start),
                ls().display_none(),
            );
            ctx.window.set_pointer_transparent(lbl, true);
            lbl
        });
        let coin_base_chart = ctx.mount_chart(coin_chart_box, ChartContent::default(), ls().fill());
        ctx.set_local_layer(coin_base_chart, LocalLayer::Base);
        ctx.window.set_pointer_transparent(coin_base_chart, true);
        let coin_hover_chart = ctx.mount_chart(
            coin_chart_box,
            ChartContent::default(),
            ls().absolute().inset_all(px(0.0)),
        );
        ctx.set_local_layer(coin_hover_chart, LocalLayer::Overlay);
        ctx.window.set_pointer_transparent(coin_hover_chart, true);

        let q = Rc::clone(&actions);
        let d = dispatcher.clone();
        ctx.window
            .on_event(coin_chart_box, EventPhase::Target, move |ev, _| {
                match ev.event {
                    RoutedEvent::PointerMove { position, .. } => {
                        q.borrow_mut().push(ViewAction::CoinChartHover(position));
                        d.wake();
                        Propagation::Continue
                    }
                    RoutedEvent::PointerLeave => {
                        q.borrow_mut().push(ViewAction::CoinChartLeave);
                        d.wake();
                        Propagation::Continue
                    }
                    _ => Propagation::Continue,
                }
            });

        let tl_card = ctx.mount_surface(
            bot_row,
            SurfaceRole::SectionCard,
            col_w(sp.xs.0)
                .flex_grow(1.15)
                .flex_basis(px(0.0))
                .min_width(px(0.0))
                .height(px(BOT_CARD_H_PX))
                .padding(LogicalEdges::all(sp.sm))
                .overflow_hidden(),
        );
        let tl_hdr = ctx.mount_box(
            tl_card,
            row_w(sp.xs.0)
                .align_center()
                .justify_between()
                .wrap()
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let tl_title = ctx.mount_text_styled(
            tl_hdr,
            lang.text("widget.hyperliquid_wallet.chart_execution_timeline"),
            single_line_ts(
                &theme,
                TextRole::PanelTitle,
                p.text_primary,
                TextAlign::Start,
            ),
            ls().flex_shrink(0.0),
        );
        let tl_ctrls = ctx.mount_box(tl_hdr, row_c(sp.xs.0), VisualStyle::default());
        let q = Rc::clone(&actions);
        let d = dispatcher.clone();
        let tl_win_idx = TimelineWindow::ALL
            .iter()
            .position(|&w| w == config.timeline_window)
            .unwrap_or(1);
        let tl_win_seg = SegmentedControl::new(
            TimelineWindow::ALL
                .iter()
                .map(|w| {
                    let lbl = lang.text(w.label_key());
                    SegmentedOption::new(lbl.clone(), lbl)
                })
                .collect(),
            tl_win_idx,
        )
        .size(ControlSize::Xs)
        .mount_with(ctx, tl_ctrls, move |idx| {
            if let Some(&w) = TimelineWindow::ALL.get(idx) {
                q.borrow_mut().push(ViewAction::SetTimelineWindow(w));
                d.wake();
            }
        });

        let q = Rc::clone(&actions);
        let d = dispatcher.clone();
        let tl_metric_idx = TimelineMetric::ALL
            .iter()
            .position(|&m| m == config.timeline_metric)
            .unwrap_or(0);
        let tl_metric_seg = SegmentedControl::new(
            TimelineMetric::ALL
                .iter()
                .map(|m| {
                    let lbl = lang.text(m.label_key());
                    SegmentedOption::new(lbl.clone(), lbl)
                })
                .collect(),
            tl_metric_idx,
        )
        .size(ControlSize::Xs)
        .mount_with(ctx, tl_ctrls, move |idx| {
            if let Some(&m) = TimelineMetric::ALL.get(idx) {
                q.borrow_mut().push(ViewAction::SetTimelineMetric(m));
                d.wake();
            }
        });

        let tl_hint = ctx.mount_text_styled(
            tl_card,
            lang.text("widget.hyperliquid_wallet.chart_click_filter_fills"),
            single_line_ts(&theme, TextRole::Meta, p.text_muted, TextAlign::Start),
            ls().width_percent(1.0).flex_shrink(0.0),
        );

        let tl_chart_box = ctx.mount_box(
            tl_card,
            ls().width_percent(1.0)
                .flex_grow(1.0)
                .min_size(px(0.0), px(40.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.set_cursor(tl_chart_box, Cursor::Pointer);
        let tl_base_chart = ctx.mount_chart(tl_chart_box, ChartContent::default(), ls().fill());
        ctx.set_local_layer(tl_base_chart, LocalLayer::Base);
        ctx.window.set_pointer_transparent(tl_base_chart, true);
        let tl_hover_chart = ctx.mount_chart(
            tl_chart_box,
            ChartContent::default(),
            ls().absolute().inset_all(px(0.0)),
        );
        ctx.set_local_layer(tl_hover_chart, LocalLayer::Overlay);
        ctx.window.set_pointer_transparent(tl_hover_chart, true);

        let q = Rc::clone(&actions);
        let d = dispatcher.clone();
        ctx.window
            .on_event(tl_chart_box, EventPhase::Target, move |ev, _| {
                match ev.event {
                    RoutedEvent::PointerMove { position, .. } => {
                        q.borrow_mut()
                            .push(ViewAction::TimelineChartHover(position));
                        d.wake();
                        Propagation::Continue
                    }
                    RoutedEvent::PointerLeave => {
                        q.borrow_mut().push(ViewAction::TimelineChartLeave);
                        d.wake();
                        Propagation::Continue
                    }
                    RoutedEvent::PointerDown {
                        position,
                        button: PointerButton::Primary,
                        ..
                    } => {
                        q.borrow_mut()
                            .push(ViewAction::TimelineChartClick(position));
                        d.wake();
                        Propagation::Stop
                    }
                    _ => Propagation::Continue,
                }
            });

        for phase in [EventPhase::Target, EventPhase::Bubble] {
            let q_wheel = Rc::clone(&actions);
            let d_wheel = dispatcher.clone();
            ctx.window.on_event(viewport, phase, move |ev, _| {
                if let RoutedEvent::Scroll { delta_y, .. } = ev.event {
                    let dy = -delta_y;
                    if dy.abs() > 0.1 {
                        q_wheel.borrow_mut().push(ViewAction::ScrollAnalytics(dy));
                        d_wheel.wake();
                    }
                    Propagation::Stop
                } else {
                    Propagation::Continue
                }
            });
        }

        let scroll_y_ref = Rc::new(Cell::new(0.0f32));
        let q_sb = actions;
        let d_sb = dispatcher;
        let scrollbar = OverlayScrollbar::vertical().mount(ctx, viewport, move |next_y| {
            q_sb.borrow_mut()
                .push(ViewAction::SetAnalyticsScroll(next_y));
            d_sb.wake();
        });

        let hover_card = AnalyticsHoverCardDom::mount(ctx);

        Self {
            root,
            viewport,
            content_layer,
            scrollbar,
            eq_card,
            eq_title,
            eq_hud_val,
            eq_hud_sub,
            eq_mode_seg,
            eq_chart_box,
            eq_base_chart,
            eq_hover_chart,
            eq_empty,
            eq_scene: None,
            eq_base_sig: None,
            last_eq_hud_val: (SmolStr::new_static(""), p.text_primary),
            last_eq_hud_sub: (SmolStr::new_static(""), p.text_muted),
            dd_card,
            dd_title,
            dd_hud_val,
            dd_hud_sub,
            dd_chart_box,
            dd_base_chart,
            dd_hover_chart,
            dd_scene: None,
            dd_base_sig: None,
            last_dd_hud_val: (SmolStr::new_static(""), p.text_primary),
            last_dd_hud_sub: (SmolStr::new_static(""), p.text_muted),
            mid_row,
            exp_card,
            exp_title,
            risk_badge,
            treemap_host,
            treemap,
            treemap_items: Vec::new(),
            treemap_sig: None,
            treemap_struct_sig: None,
            exp_kpi_sig: None,
            margin_gauge,
            last_gauge_sig: None,
            ls_bar,
            ls_label,
            last_ls_text: (SmolStr::new_static(""), p.text_muted),
            alpha_card,
            alpha_title,
            daily_hud_val,
            last_daily_hud_val: (SmolStr::new_static(""), p.text_primary),
            alpha_cells,
            last_alpha_vals: std::array::from_fn(|_| (SmolStr::new_static(""), p.text_primary)),
            alpha_cells_sig: None,
            daily_chart_box,
            daily_base_chart,
            daily_hover_chart,
            daily_scene: None,
            daily_base_sig: None,
            bot_row,
            coin_card,
            coin_title,
            coin_chart_box,
            coin_base_chart,
            coin_hover_chart,
            coin_labels,
            last_coin_labels: std::array::from_fn(|_| (SmolStr::new_static(""), 0.0, false)),
            coin_scene: None,
            coin_base_sig: None,
            tl_card,
            tl_title,
            tl_hint,
            tl_win_seg,
            tl_metric_seg,
            tl_chart_box,
            tl_base_chart,
            tl_hover_chart,
            tl_scene: None,
            tl_base_sig: None,
            last_eq_hover_sig: None,
            last_dd_hover_hud: None,
            last_daily_hover_sig: None,
            last_coin_hover_sig: None,
            last_tl_hover_sig: None,
            hover_card,
            visible: true,
            scroll_y: 0.0,
            scroll_y_ref,
            last_translate_y: 0.0,
            last_vp_h: 560.0,
            last_sb_state: (0.0, 0.0, 0.0),
            row_opacity: [true; 4],
            last_mode: None,
            last_locale: None,
            last_risk_sig: None,
            scratch: SceneScratch::default(),
        }
    }

    pub const fn scroll_y(&self) -> f32 {
        self.scroll_y
    }

    pub fn set_visible(&mut self, window: &mut Window, theme: &Theme, visible: bool) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        let style = if visible {
            ls().column()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden()
        } else {
            ls().display_none()
        };
        let _ = window.set_layout_style(self.root, style);
        if !visible {
            self.clear_all_hover(window, theme);
        }
    }

    pub fn scroll_by(&mut self, window: &mut Window, delta_y: f32) {
        let next = self.scroll_y + delta_y;
        self.set_scroll(window, next);
    }

    pub fn set_scroll(&mut self, window: &mut Window, next_y: f32) {
        let vp_h = self.measured_viewport_height(window);
        let content_h = self.total_content_height();
        let max_scroll = (content_h - vp_h).max(0.0);
        let target = if next_y.is_finite() {
            next_y
        } else {
            self.scroll_y
        };
        self.scroll_y = clamp_f32(target, 0.0, max_scroll);
        self.scroll_y_ref.set(self.scroll_y);

        let ty = -self.scroll_y;
        if (self.last_translate_y - ty).abs() > 0.05 {
            self.last_translate_y = ty;
            window.set_motion_scalar(self.content_layer, PropertyKind::TranslateY, ty);
        }
        self.sync_culling(window, vp_h);
        self.sync_scrollbar(window, vp_h, content_h);
    }

    pub fn clear_all_hover(&mut self, window: &mut Window, theme: &Theme) {
        if self.last_eq_hover_sig.take().is_some() || self.last_dd_hover_hud.take().is_some() {
            window.set_chart(self.eq_hover_chart, ChartContent::default());
            window.set_chart(self.dd_hover_chart, ChartContent::default());
        }
        if self.last_daily_hover_sig.take().is_some() {
            window.set_chart(self.daily_hover_chart, ChartContent::default());
        }
        if self.last_coin_hover_sig.take().is_some() {
            window.set_chart(self.coin_hover_chart, ChartContent::default());
        }
        if self.last_tl_hover_sig.take().is_some() {
            window.set_chart(self.tl_hover_chart, ChartContent::default());
        }
        self.hover_card.hide(window, theme);
    }

    pub fn handle_equity_hover(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        wallet: &mut WalletAccountState,
        eq_mode: EquityChartMode,
        range: PortfolioRange,
        scope: PortfolioScope,
        privacy_mode: bool,
        time_zone: UtcOffset,
        lang: &LanguageState,
        position: LogicalPoint,
    ) {
        let Some(geom) = window.node_geometry(self.eq_chart_box) else {
            return;
        };
        let Some(eq_base) = self.eq_scene.as_ref() else {
            return;
        };
        let lx = position.x.0 - geom.world_rect.origin.x.0;
        let ly = position.y.0 - geom.world_rect.origin.y.0;
        let Some(probe_idx) = eq_base.plot.x_to_index(lx, eq_base.point_count) else {
            return;
        };
        let sig = (probe_idx, privacy_mode);
        if self.last_eq_hover_sig == Some(sig) {
            return;
        }
        let pa = wallet.portfolio_analytics(range, scope);
        if let Some(frame) = build_equity_pnl_hover(
            pa,
            eq_mode,
            eq_base,
            lx,
            ly,
            time_zone,
            privacy_mode,
            theme,
            lang,
        ) {
            self.last_eq_hover_sig = Some((frame.hovered_index, privacy_mode));
            self.last_dd_hover_hud = Some((frame.hovered_index, privacy_mode));
            window.set_chart(self.eq_hover_chart, frame.hover_content);
            apply_hud_diff(
                window,
                theme,
                self.eq_hud_val,
                self.eq_hud_sub,
                &mut self.last_eq_hud_val,
                &mut self.last_eq_hud_sub,
                &frame.hud,
            );
            if let Some(dd_base) = self.dd_scene.as_ref()
                && let Some(dd_frame) = build_drawdown_hover_at_index(
                    pa,
                    dd_base,
                    frame.hovered_index,
                    f32::NAN,
                    time_zone,
                    theme,
                    lang,
                )
            {
                window.set_chart(self.dd_hover_chart, dd_frame.hover_content);
                apply_hud_diff(
                    window,
                    theme,
                    self.dd_hud_val,
                    self.dd_hud_sub,
                    &mut self.last_dd_hud_val,
                    &mut self.last_dd_hud_sub,
                    &dd_frame.hud,
                );
            }
            self.hover_card.show(
                window,
                theme,
                self.eq_chart_box,
                frame.tooltip_title,
                &frame.tooltip_lines,
            );
        }
    }

    pub fn handle_drawdown_hover(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        wallet: &mut WalletAccountState,
        eq_mode: EquityChartMode,
        range: PortfolioRange,
        scope: PortfolioScope,
        privacy_mode: bool,
        time_zone: UtcOffset,
        lang: &LanguageState,
        position: LogicalPoint,
    ) {
        let Some(geom) = window.node_geometry(self.dd_chart_box) else {
            return;
        };
        let Some(dd_base) = self.dd_scene.as_ref() else {
            return;
        };
        let lx = position.x.0 - geom.world_rect.origin.x.0;
        let ly = position.y.0 - geom.world_rect.origin.y.0;
        let Some(probe_idx) = dd_base.plot.x_to_index(lx, dd_base.point_count) else {
            return;
        };
        let sig = (probe_idx, privacy_mode);
        if self.last_dd_hover_hud == Some(sig) {
            return;
        }
        let pa = wallet.portfolio_analytics(range, scope);
        if let Some(dd_frame) = build_drawdown_hover(pa, dd_base, lx, ly, time_zone, theme, lang) {
            self.last_dd_hover_hud = Some((dd_frame.hovered_index, privacy_mode));
            self.last_eq_hover_sig = Some((dd_frame.hovered_index, privacy_mode));
            window.set_chart(self.dd_hover_chart, dd_frame.hover_content);
            apply_hud_diff(
                window,
                theme,
                self.dd_hud_val,
                self.dd_hud_sub,
                &mut self.last_dd_hud_val,
                &mut self.last_dd_hud_sub,
                &dd_frame.hud,
            );
            if let Some(eq_base) = self.eq_scene.as_ref()
                && let Some(eq_frame) = build_equity_pnl_hover(
                    pa,
                    eq_mode,
                    eq_base,
                    lx,
                    eq_base.plot.y + eq_base.plot.height * 0.5,
                    time_zone,
                    privacy_mode,
                    theme,
                    lang,
                )
            {
                window.set_chart(self.eq_hover_chart, eq_frame.hover_content);
                apply_hud_diff(
                    window,
                    theme,
                    self.eq_hud_val,
                    self.eq_hud_sub,
                    &mut self.last_eq_hud_val,
                    &mut self.last_eq_hud_sub,
                    &eq_frame.hud,
                );
            }
            self.hover_card.show(
                window,
                theme,
                self.dd_chart_box,
                dd_frame.tooltip_title,
                &dd_frame.tooltip_lines,
            );
        }
    }

    pub fn clear_linked_equity_hover(&mut self, window: &mut Window, theme: &Theme) {
        let had = self.last_eq_hover_sig.take().is_some() | self.last_dd_hover_hud.take().is_some();
        if had {
            window.set_chart(self.eq_hover_chart, ChartContent::default());
            window.set_chart(self.dd_hover_chart, ChartContent::default());
        }
        if let Some(eq_base) = self.eq_scene.as_ref() {
            apply_hud_diff(
                window,
                theme,
                self.eq_hud_val,
                self.eq_hud_sub,
                &mut self.last_eq_hud_val,
                &mut self.last_eq_hud_sub,
                &eq_base.rest_hud,
            );
        }
        if let Some(dd_base) = self.dd_scene.as_ref() {
            apply_hud_diff(
                window,
                theme,
                self.dd_hud_val,
                self.dd_hud_sub,
                &mut self.last_dd_hud_val,
                &mut self.last_dd_hud_sub,
                &dd_base.rest_hud,
            );
        }
        self.hover_card.hide(window, theme);
    }

    pub fn handle_daily_hover(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        wallet: &mut WalletAccountState,
        history_window: HistoryWindow,
        now_ms: i64,
        privacy_mode: bool,
        time_zone: UtcOffset,
        lang: &LanguageState,
        position: LogicalPoint,
    ) {
        let Some(geom) = window.node_geometry(self.daily_chart_box) else {
            return;
        };
        let Some(base) = self.daily_scene.as_ref() else {
            return;
        };
        let lx = position.x.0 - geom.world_rect.origin.x.0;
        let ly = position.y.0 - geom.world_rect.origin.y.0;
        let Some(probe_idx) = base.plot.x_to_index(lx, base.point_count) else {
            return;
        };
        let sig = (probe_idx, privacy_mode);
        if self.last_daily_hover_sig == Some(sig) {
            return;
        }
        let (alpha, _) = wallet.alpha_and_coins(history_window, now_ms);
        if let Some(frame) = build_daily_pnl_hover(
            &alpha.daily_bars,
            base,
            lx,
            ly,
            time_zone,
            privacy_mode,
            theme,
            lang,
        ) {
            self.last_daily_hover_sig = Some((frame.hovered_index, privacy_mode));
            window.set_chart(self.daily_hover_chart, frame.hover_content);
            self.hover_card.show(
                window,
                theme,
                self.daily_chart_box,
                frame.tooltip_title,
                &frame.tooltip_lines,
            );
        }
    }

    pub fn clear_daily_hover(&mut self, window: &mut Window, theme: &Theme) {
        if self.last_daily_hover_sig.take().is_some() {
            window.set_chart(self.daily_hover_chart, ChartContent::default());
        }
        self.hover_card.hide(window, theme);
    }

    pub fn handle_coin_hover(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        wallet: &mut WalletAccountState,
        history_window: HistoryWindow,
        now_ms: i64,
        privacy_mode: bool,
        lang: &LanguageState,
        position: LogicalPoint,
    ) {
        let Some(geom) = window.node_geometry(self.coin_chart_box) else {
            return;
        };
        let Some(base) = self.coin_scene.as_ref() else {
            return;
        };
        let ly = position.y.0 - geom.world_rect.origin.y.0;
        let Some(slot_idx) = coin_hit_slot(base, ly) else {
            return;
        };
        let sig = (slot_idx, privacy_mode);
        if self.last_coin_hover_sig == Some(sig) {
            return;
        }
        let (_, coins) = wallet.alpha_and_coins(history_window, now_ms);
        if let Some((idx, content, title, lines)) =
            build_coin_pnl_hover(coins, base, ly, privacy_mode, theme, lang)
        {
            self.last_coin_hover_sig = Some((idx, privacy_mode));
            window.set_chart(self.coin_hover_chart, content);
            self.hover_card
                .show(window, theme, self.coin_chart_box, title, &lines);
        }
    }

    pub fn clear_coin_hover(&mut self, window: &mut Window, theme: &Theme) {
        if self.last_coin_hover_sig.take().is_some() {
            window.set_chart(self.coin_hover_chart, ChartContent::default());
        }
        self.hover_card.hide(window, theme);
    }

    pub fn handle_timeline_hover(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        timeline: &ExecutionTimelineModel,
        metric: TimelineMetric,
        privacy_mode: bool,
        time_zone: UtcOffset,
        lang: &LanguageState,
        position: LogicalPoint,
    ) {
        let Some(geom) = window.node_geometry(self.tl_chart_box) else {
            return;
        };
        let Some(base) = self.tl_scene.as_ref() else {
            return;
        };
        let lx = position.x.0 - geom.world_rect.origin.x.0;
        let ly = position.y.0 - geom.world_rect.origin.y.0;
        let Some((bucket_idx, _, _)) = timeline_hit_bucket(base, lx) else {
            return;
        };
        let tl_sig = (bucket_idx, privacy_mode);
        if self.last_tl_hover_sig == Some(tl_sig) {
            return;
        }
        if let Some(frame) = build_timeline_hover(TimelineHoverParams {
            timeline,
            metric,
            base,
            local_x: lx,
            local_y: ly,
            time_zone,
            privacy_mode,
            theme,
            lang,
        }) {
            self.last_tl_hover_sig = Some((frame.hovered_index, privacy_mode));
            window.set_chart(self.tl_hover_chart, frame.hover_content);
            self.hover_card.show(
                window,
                theme,
                self.tl_chart_box,
                frame.tooltip_title,
                &frame.tooltip_lines,
            );
        }
    }

    pub fn clear_timeline_hover(&mut self, window: &mut Window, theme: &Theme) {
        if self.last_tl_hover_sig.take().is_some() {
            window.set_chart(self.tl_hover_chart, ChartContent::default());
        }
        self.hover_card.hide(window, theme);
    }

    pub fn hit_test_timeline_bucket(
        &self,
        window: &Window,
        position: LogicalPoint,
    ) -> Option<(i64, i64)> {
        let geom = window.node_geometry(self.tl_chart_box)?;
        let base = self.tl_scene.as_ref()?;
        let lx = position.x.0 - geom.world_rect.origin.x.0;
        let (_, start, end) = timeline_hit_bucket(base, lx)?;
        Some((start, end))
    }

    pub fn handle_treemap_hover(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        hovered: Option<usize>,
    ) {
        self.treemap
            .set_hovered(window, theme, &self.treemap_items, hovered);
        if let Some(idx) = hovered
            && let Some(item) = self.treemap_items.get(idx)
        {
            let lines = [PlotTooltipLine {
                label: lang.text("widget.hyperliquid_wallet.equity_share"),
                value: item.subtitle.clone(),
                color: theme.palette.text_primary,
            }];
            self.hover_card.show(
                window,
                theme,
                self.treemap.root(),
                item.title.clone(),
                &lines,
            );
        } else {
            self.hover_card.hide(window, theme);
        }
    }

    pub fn sync(
        &mut self,
        ctx: &mut UiContext<'_>,
        wallet: &mut WalletAccountState,
        oracle: &FastPriceBook,
        config: &HyperliquidWalletConfig,
        eq_mode: EquityChartMode,
        now_ms: i64,
        mode: LayoutMode,
        time_zone: UtcOffset,
        lang: &LanguageState,
    ) {
        let theme = ctx.theme.clone();
        let p = theme.palette;
        let locale = lang.current();

        let locale_changed = self.last_locale != Some(locale);
        if self.last_mode != Some(mode) || locale_changed {
            self.last_mode = Some(mode);
            self.last_locale = Some(locale);
            bump_analytics_rebuild();

            let narrow = matches!(mode, LayoutMode::CompactNarrow);
            let row_style = if narrow {
                col_w(SECTION_GAP_PX).flex_shrink(0.0)
            } else {
                row_w(SECTION_GAP_PX).flex_shrink(0.0)
            };
            let _ = ctx.window.set_layout_style(self.mid_row, row_style.clone());
            let _ = ctx.window.set_layout_style(self.bot_row, row_style);

            let sp = theme.spacing;
            let card_style = |grow: f32, h: f32| {
                let mut s = col_w(sp.xs.0)
                    .height(px(h))
                    .flex_shrink(0.0)
                    .padding(LogicalEdges::all(sp.sm))
                    .overflow_hidden();
                if !narrow {
                    s = s.flex_grow(grow).flex_basis(px(0.0)).min_width(px(0.0));
                }
                s
            };
            let _ = ctx
                .window
                .set_layout_style(self.exp_card, card_style(1.1, MID_CARD_H_PX));
            let _ = ctx
                .window
                .set_layout_style(self.alpha_card, card_style(1.0, MID_CARD_H_PX));
            let _ = ctx
                .window
                .set_layout_style(self.coin_card, card_style(1.0, BOT_CARD_H_PX));
            let _ = ctx
                .window
                .set_layout_style(self.tl_card, card_style(1.15, BOT_CARD_H_PX));

            ctx.window.set_text_paint_only(
                self.eq_title,
                lang.text("widget.hyperliquid_wallet.chart_equity_pnl"),
            );
            ctx.window.set_text_paint_only(
                self.dd_title,
                lang.text("widget.hyperliquid_wallet.chart_drawdown"),
            );
            ctx.window.set_text_paint_only(
                self.exp_title,
                lang.text("widget.hyperliquid_wallet.chart_exposure_allocation"),
            );
            ctx.window.set_text_paint_only(
                self.alpha_title,
                lang.text("widget.hyperliquid_wallet.alpha_profile"),
            );
            ctx.window.set_text_paint_only(
                self.coin_title,
                lang.text("widget.hyperliquid_wallet.chart_coin_pnl"),
            );
            ctx.window.set_text_paint_only(
                self.tl_title,
                lang.text("widget.hyperliquid_wallet.chart_execution_timeline"),
            );
            ctx.window.set_text_paint_only(
                self.tl_hint,
                lang.text("widget.hyperliquid_wallet.chart_click_filter_fills"),
            );
            ctx.window.set_text_paint_only(
                self.eq_empty,
                lang.text("widget.hyperliquid_wallet.chart_no_data"),
            );
        }

        let eq_idx = match eq_mode {
            EquityChartMode::Equity => 0,
            EquityChartMode::CumulativePnl => 1,
        };
        self.eq_mode_seg.set_selected(ctx.window, eq_idx, &theme);

        let tl_win_idx = TimelineWindow::ALL
            .iter()
            .position(|&w| w == config.timeline_window)
            .unwrap_or(1);
        self.tl_win_seg.set_selected(ctx.window, tl_win_idx, &theme);

        let tl_metric_idx = TimelineMetric::ALL
            .iter()
            .position(|&m| m == config.timeline_metric)
            .unwrap_or(0);
        self.tl_metric_seg
            .set_selected(ctx.window, tl_metric_idx, &theme);

        let tz_secs = time_zone.whole_seconds();
        let portfolio_rev = wallet.portfolio_rev;
        let (eq_w, eq_h) = measure_box(ctx.window, self.eq_chart_box, 520.0, 124.0);
        let eq_sig = (
            wallet.address,
            portfolio_rev,
            eq_idx as u8,
            config.portfolio_range as u8,
            config.portfolio_scope as u8,
            tz_secs,
            config.privacy_mode,
            eq_w as u32,
            eq_h as u32,
        );
        let eq_dirty = self.eq_base_sig != Some(eq_sig);

        let (dd_w, dd_h) = measure_box(ctx.window, self.dd_chart_box, 520.0, 56.0);
        let dd_sig = (
            wallet.address,
            portfolio_rev,
            config.portfolio_range as u8,
            config.portfolio_scope as u8,
            tz_secs,
            dd_w as u32,
            dd_h as u32,
        );
        let dd_dirty = self.dd_base_sig != Some(dd_sig);

        if eq_dirty || dd_dirty {
            let pa = wallet.portfolio_analytics(config.portfolio_range, config.portfolio_scope);
            if eq_dirty {
                self.eq_base_sig = Some(eq_sig);
                self.last_eq_hover_sig = None;
                bump_chart_base_rebuild();
                let mut built = build_equity_pnl_base(
                    pa,
                    eq_mode,
                    eq_w,
                    eq_h,
                    time_zone,
                    config.privacy_mode,
                    &theme,
                    lang,
                    &mut self.scratch,
                );
                let empty_op = if built.point_count == 0 { 1.0 } else { 0.0 };
                ctx.window
                    .set_motion_scalar(self.eq_empty, PropertyKind::Opacity, empty_op);
                ctx.window
                    .set_chart(self.eq_base_chart, std::mem::take(&mut built.content));
                apply_hud_diff(
                    ctx.window,
                    &theme,
                    self.eq_hud_val,
                    self.eq_hud_sub,
                    &mut self.last_eq_hud_val,
                    &mut self.last_eq_hud_sub,
                    &built.rest_hud,
                );
                self.eq_scene = Some(built);
            }

            if dd_dirty {
                self.dd_base_sig = Some(dd_sig);
                self.last_dd_hover_hud = None;
                bump_chart_base_rebuild();
                let mut built =
                    build_drawdown_base(pa, dd_w, dd_h, time_zone, &theme, lang, &mut self.scratch);
                ctx.window
                    .set_chart(self.dd_base_chart, std::mem::take(&mut built.content));
                apply_hud_diff(
                    ctx.window,
                    &theme,
                    self.dd_hud_val,
                    self.dd_hud_sub,
                    &mut self.last_dd_hud_val,
                    &mut self.last_dd_hud_sub,
                    &built.rest_hud,
                );
                self.dd_scene = Some(built);
            }
        }

        let (tm_w, tm_h) = measure_box(ctx.window, self.treemap_host, 240.0, 150.0);
        let exp_kpi_sig = (
            wallet.address,
            wallet.core_rev,
            wallet.vaults_rev,
            wallet.price_rev,
            config.privacy_mode,
            locale,
        );
        let tm_sig = (
            wallet.address,
            wallet.core_rev.wrapping_add(wallet.vaults_rev),
            wallet.price_rev,
            config.privacy_mode,
            tm_w as u32,
            tm_h as u32,
        );
        let exp_kpi_dirty = locale_changed || self.exp_kpi_sig != Some(exp_kpi_sig);
        let tm_dirty = self.treemap_sig != Some(tm_sig);

        if exp_kpi_dirty || tm_dirty {
            let exposure = wallet.exposure_arc(oracle);
            if exp_kpi_dirty {
                self.exp_kpi_sig = Some(exp_kpi_sig);
                let risk_score = exposure.risk_score;
                let risk_tier = if risk_score >= 80 {
                    2u8
                } else if risk_score >= 50 {
                    1u8
                } else {
                    0u8
                };
                if locale_changed || self.last_risk_sig != Some(risk_tier) {
                    self.last_risk_sig = Some(risk_tier);
                    let (lbl, tone) = match risk_tier {
                        2 => (
                            lang.text("widget.hyperliquid_wallet.margin_risk_high"),
                            BadgeTone::Danger,
                        ),
                        1 => (
                            lang.text("widget.hyperliquid_wallet.margin_risk_medium"),
                            BadgeTone::Warning,
                        ),
                        _ => (
                            lang.text("widget.hyperliquid_wallet.margin_risk_low"),
                            BadgeTone::Success,
                        ),
                    };
                    self.risk_badge.set_content(ctx.window, lbl, tone, &theme);
                }

                if locale_changed || self.last_gauge_sig != Some((risk_score, risk_tier)) {
                    self.last_gauge_sig = Some((risk_score, risk_tier));
                    self.margin_gauge.set_state(
                        ctx.window,
                        ArcGaugeState::new(
                            f32::from(risk_score),
                            lang.text("widget.hyperliquid_wallet.margin_risk_score"),
                        ),
                        &theme,
                    );
                }

                let ls_ratio = exposure.long_ratio as f32;
                self.ls_bar.set_ratio(ctx.window, ls_ratio, 116.0);
                let ls_txt = format_smolstr!(
                    "{} / {}",
                    PrivacyMask::compact_usd(exposure.long_notional, config.privacy_mode),
                    PrivacyMask::compact_usd(exposure.short_notional, config.privacy_mode)
                );
                if update_text_diff(
                    ctx.window,
                    self.ls_label,
                    &mut self.last_ls_text,
                    ls_txt,
                    p.text_muted,
                ) {
                    bump_slot_update();
                }
            }

            if tm_dirty {
                self.treemap_sig = Some(tm_sig);
                let tm_struct_sig = (
                    wallet.address,
                    wallet.core_rev.wrapping_add(wallet.vaults_rev),
                    config.privacy_mode,
                    tm_w as u32,
                    tm_h as u32,
                );
                let struct_changed = self.treemap_struct_sig != Some(tm_struct_sig);
                let next_items = build_exposure_treemap_items(
                    &wallet.perp,
                    &wallet.spot,
                    exposure.as_ref(),
                    config.privacy_mode,
                );
                let should_sync = struct_changed
                    || !treemap_items_effectively_equal(&self.treemap_items, &next_items);
                if should_sync {
                    self.treemap_struct_sig = Some(tm_struct_sig);
                    self.treemap_items = next_items;
                    self.treemap.sync(
                        ctx,
                        &self.treemap_items,
                        LogicalSize::new(px(tm_w), px(tm_h)),
                        6,
                        None,
                    );
                }
            }
        }

        let minute_bucket = now_ms / 60_000;
        let alpha_sig = (
            wallet.address,
            wallet.fills_rev,
            wallet.fundings_rev,
            config.history_window as u8,
            minute_bucket,
            config.privacy_mode,
            locale,
        );
        let alpha_dirty = locale_changed || self.alpha_cells_sig != Some(alpha_sig);

        let (dy_w, dy_h) = measure_box(ctx.window, self.daily_chart_box, 280.0, 92.0);
        let daily_sig = (
            wallet.address,
            wallet.fills_rev,
            wallet.fundings_rev,
            config.history_window as u8,
            tz_secs,
            config.privacy_mode,
            dy_w as u32,
            dy_h as u32,
        );
        let daily_dirty = self.daily_base_sig != Some(daily_sig);

        let (cn_w, cn_h) = measure_box(ctx.window, self.coin_chart_box, 280.0, 140.0);
        let coin_sig = (
            wallet.address,
            wallet.fills_rev,
            wallet.fundings_rev,
            config.history_window as u8,
            config.privacy_mode,
            cn_w as u32,
            cn_h as u32,
        );
        let coin_dirty = self.coin_base_sig != Some(coin_sig);

        if alpha_dirty || daily_dirty || coin_dirty {
            let (alpha, coins) = wallet.alpha_and_coins(config.history_window, now_ms);
            if alpha_dirty {
                self.alpha_cells_sig = Some(alpha_sig);
                let tr = lang.translate();
                let win_txt = if alpha.win_count + alpha.loss_count > 0 {
                    format_smolstr!(
                        "{} ({})",
                        format_pct(alpha.win_rate_pct),
                        t!(
                            tr,
                            "widget.hyperliquid_wallet.alpha_wins_losses",
                            wins = alpha.win_count,
                            losses = alpha.loss_count
                        )
                    )
                } else {
                    SmolStr::new_static("--")
                };
                let pf_txt = alpha.profit_factor.map_or_else(
                    || SmolStr::new_static("--"),
                    |pf| format_smolstr!("{pf:.2}"),
                );
                let alpha_entries = [
                    (
                        format_smolstr!(
                            "{}: {win_txt}",
                            lang.text("widget.hyperliquid_wallet.alpha_win_rate")
                        ),
                        p.text_primary,
                    ),
                    (
                        format_smolstr!(
                            "{}: {pf_txt}",
                            lang.text("widget.hyperliquid_wallet.alpha_profit_factor")
                        ),
                        p.text_primary,
                    ),
                    (
                        format_smolstr!(
                            "{}: {}",
                            lang.text("widget.hyperliquid_wallet.alpha_avg_win"),
                            PrivacyMask::compact_usd(alpha.avg_win, config.privacy_mode)
                        ),
                        p.market_up,
                    ),
                    (
                        format_smolstr!(
                            "{}: {}",
                            lang.text("widget.hyperliquid_wallet.alpha_avg_loss"),
                            PrivacyMask::compact_usd(alpha.avg_loss, config.privacy_mode)
                        ),
                        p.market_down,
                    ),
                    (
                        format_smolstr!(
                            "{}: {}",
                            lang.text("widget.hyperliquid_wallet.alpha_realized_pnl"),
                            PrivacyMask::signed_compact_usd(
                                alpha.total_realized_pnl,
                                config.privacy_mode
                            )
                        ),
                        signed_col(&theme, alpha.total_realized_pnl),
                    ),
                    (
                        format_smolstr!(
                            "{}: {}",
                            lang.text("widget.hyperliquid_wallet.alpha_funding_pnl"),
                            PrivacyMask::signed_compact_usd(
                                alpha.total_funding_pnl,
                                config.privacy_mode
                            )
                        ),
                        signed_col(&theme, alpha.total_funding_pnl),
                    ),
                    (
                        format_smolstr!(
                            "{}: {}",
                            lang.text("widget.hyperliquid_wallet.alpha_fees"),
                            PrivacyMask::compact_usd(alpha.total_fees, config.privacy_mode)
                        ),
                        p.text_secondary,
                    ),
                    (
                        format_smolstr!(
                            "{}: {}",
                            lang.text("widget.hyperliquid_wallet.alpha_net_pnl"),
                            PrivacyMask::signed_compact_usd(alpha.net_pnl, config.privacy_mode)
                        ),
                        signed_col(&theme, alpha.net_pnl),
                    ),
                    (
                        format_smolstr!(
                            "{}: {}",
                            lang.text("widget.hyperliquid_wallet.alpha_long_pnl"),
                            PrivacyMask::signed_compact_usd(alpha.long_pnl, config.privacy_mode)
                        ),
                        signed_col(&theme, alpha.long_pnl),
                    ),
                    (
                        format_smolstr!(
                            "{}: {}",
                            lang.text("widget.hyperliquid_wallet.alpha_short_pnl"),
                            PrivacyMask::signed_compact_usd(alpha.short_pnl, config.privacy_mode)
                        ),
                        signed_col(&theme, alpha.short_pnl),
                    ),
                ];
                for (i, (txt, col)) in alpha_entries.into_iter().enumerate() {
                    if update_text_diff(
                        ctx.window,
                        self.alpha_cells[i],
                        &mut self.last_alpha_vals[i],
                        txt,
                        col,
                    ) {
                        bump_slot_update();
                    }
                }
            }

            if daily_dirty {
                self.daily_base_sig = Some(daily_sig);
                self.last_daily_hover_sig = None;
                bump_chart_base_rebuild();
                let mut built = build_daily_pnl_base(
                    &alpha.daily_bars,
                    dy_w,
                    dy_h,
                    time_zone,
                    config.privacy_mode,
                    &theme,
                    lang,
                    &mut self.scratch,
                );
                ctx.window
                    .set_chart(self.daily_base_chart, std::mem::take(&mut built.content));
                if let Some(tok) = built.rest_hud.as_slice().first() {
                    update_text_diff(
                        ctx.window,
                        self.daily_hud_val,
                        &mut self.last_daily_hud_val,
                        tok.value.clone(),
                        tok.color,
                    );
                }
                self.daily_scene = Some(built);
            }

            if coin_dirty {
                self.coin_base_sig = Some(coin_sig);
                self.last_coin_hover_sig = None;
                bump_chart_base_rebuild();
                let mut built = build_coin_pnl_base(coins, cn_w, cn_h, &theme, &mut self.scratch);
                ctx.window
                    .set_chart(self.coin_base_chart, std::mem::take(&mut built.content));
                for (idx, &node) in self.coin_labels.iter().enumerate() {
                    if let Some((y_center, coin)) = built.row_labels.get(idx) {
                        let top = (y_center - 7.0).max(0.0);
                        let prev = &mut self.last_coin_labels[idx];
                        if !prev.2 || (prev.1 - top).abs() > 0.5 {
                            let _ = ctx.window.set_layout_style(
                                node,
                                ls().absolute().inset_xy(px(4.0), px(top)).width(px(52.0)),
                            );
                        }
                        if prev.0 != *coin {
                            ctx.window.set_text_paint_only(node, coin.clone());
                        }
                        *prev = (coin.clone(), top, true);
                    } else if self.last_coin_labels[idx].2 {
                        self.last_coin_labels[idx].2 = false;
                        let _ = ctx.window.set_layout_style(node, ls().display_none());
                        ctx.window
                            .set_text_paint_only(node, SmolStr::new_static(""));
                    }
                }
                self.coin_scene = Some(built);
            }
        }

        let (tl_w, tl_h) = measure_box(ctx.window, self.tl_chart_box, 320.0, 112.0);
        let tl_sig = (
            wallet.address,
            wallet.fills_rev.wrapping_add(wallet.ledger_rev),
            tl_win_idx as u8,
            tl_metric_idx as u8,
            config.privacy_mode,
            tz_secs,
            tl_w as u32,
            tl_h as u32,
        );
        if self.tl_base_sig != Some(tl_sig) {
            self.tl_base_sig = Some(tl_sig);
            self.last_tl_hover_sig = None;
            bump_chart_base_rebuild();
            let tl = wallet.execution_timeline(config.timeline_window, now_ms, 24);
            let mut built = build_timeline_base(
                tl,
                config.timeline_metric,
                tl_w,
                tl_h,
                time_zone,
                config.privacy_mode,
                &theme,
                &mut self.scratch,
            );
            ctx.window
                .set_chart(self.tl_base_chart, std::mem::take(&mut built.content));
            self.tl_scene = Some(built);
        }

        self.set_scroll(ctx.window, self.scroll_y);
    }

    fn measured_viewport_height(&mut self, window: &Window) -> f32 {
        if let Some(geom) = window.node_geometry(self.viewport) {
            let h = geom.world_rect.size.height.value();
            if h > 24.0 {
                self.last_vp_h = h;
                return h;
            }
        }
        self.last_vp_h
    }

    fn total_content_height(&self) -> f32 {
        let narrow = matches!(self.last_mode, Some(LayoutMode::CompactNarrow));
        let mid_h = if narrow {
            MID_CARD_H_PX * 2.0 + SECTION_GAP_PX
        } else {
            MID_CARD_H_PX
        };
        let bot_h = if narrow {
            BOT_CARD_H_PX * 2.0 + SECTION_GAP_PX
        } else {
            BOT_CARD_H_PX
        };
        16.0 + EQ_CARD_H_PX + DD_CARD_H_PX + mid_h + bot_h + SECTION_GAP_PX * 3.0
    }

    fn sync_culling(&mut self, window: &mut Window, vp_h: f32) {
        let narrow = matches!(self.last_mode, Some(LayoutMode::CompactNarrow));
        let mid_h = if narrow {
            MID_CARD_H_PX * 2.0 + SECTION_GAP_PX
        } else {
            MID_CARD_H_PX
        };
        let bot_h = if narrow {
            BOT_CARD_H_PX * 2.0 + SECTION_GAP_PX
        } else {
            BOT_CARD_H_PX
        };
        let y0 = 8.0;
        let y1 = y0 + EQ_CARD_H_PX + SECTION_GAP_PX;
        let y2 = y1 + DD_CARD_H_PX + SECTION_GAP_PX;
        let y3 = y2 + mid_h + SECTION_GAP_PX;
        let spans = [
            (self.eq_card, y0, y0 + EQ_CARD_H_PX),
            (self.dd_card, y1, y1 + DD_CARD_H_PX),
            (self.mid_row, y2, y2 + mid_h),
            (self.bot_row, y3, y3 + bot_h),
        ];
        for (idx, (node, top, bot)) in spans.into_iter().enumerate() {
            let visible = bot >= self.scroll_y - 4.0 && top <= self.scroll_y + vp_h + 4.0;
            if self.row_opacity[idx] != visible {
                self.row_opacity[idx] = visible;
                window.set_motion_scalar(
                    node,
                    PropertyKind::Opacity,
                    if visible { 1.0 } else { 0.0 },
                );
            }
        }
    }

    fn sync_scrollbar(&mut self, window: &mut Window, vp_h: f32, content_h: f32) {
        let next = (vp_h, content_h, self.scroll_y);
        if (next.0 - self.last_sb_state.0).abs() > 0.25
            || (next.1 - self.last_sb_state.1).abs() > 0.25
            || (next.2 - self.last_sb_state.2).abs() > 0.25
        {
            self.last_sb_state = next;
            self.scrollbar.sync(window, vp_h, content_h, self.scroll_y);
        }
    }
}

fn treemap_items_effectively_equal(prev: &[TreemapItem], next: &[TreemapItem]) -> bool {
    let prev_n = prev.len().min(6);
    let next_n = next.len().min(6);
    if prev_n != next_n {
        return false;
    }
    if prev_n == 0 {
        return true;
    }
    let prev_total: f64 = prev[..prev_n].iter().map(|i| i.weight.max(0.0)).sum();
    let next_total: f64 = next[..next_n].iter().map(|i| i.weight.max(0.0)).sum();
    if !(prev_total.is_finite() && prev_total > 0.0 && next_total.is_finite() && next_total > 0.0) {
        return false;
    }
    for (a, b) in prev[..prev_n].iter().zip(&next[..next_n]) {
        if a.id != b.id
            || a.title != b.title
            || a.subtitle != b.subtitle
            || a.detail != b.detail
            || a.color != b.color
            || a.highlighted != b.highlighted
            || a.dimmed != b.dimmed
        {
            return false;
        }
        let na = a.weight / prev_total;
        let nb = b.weight / next_total;
        if (na - nb).abs() > 0.0025 {
            return false;
        }
    }
    true
}

fn measure_box(window: &Window, node: NodeId, def_w: f32, def_h: f32) -> (f32, f32) {
    window
        .node_geometry(node)
        .map(|g| {
            (
                g.world_rect.size.width.value().max(120.0),
                g.world_rect.size.height.value().max(40.0),
            )
        })
        .unwrap_or((def_w, def_h))
}

fn signed_col(theme: &Theme, val: Decimal) -> Color {
    if val.is_zero() {
        theme.palette.text_primary
    } else {
        theme.market_color(val > Decimal::ZERO)
    }
}

fn apply_hud_diff(
    window: &mut Window,
    theme: &Theme,
    val_node: NodeId,
    sub_node: NodeId,
    val_cache: &mut (SmolStr, Color),
    sub_cache: &mut (SmolStr, Color),
    hud: &HudSnapshot,
) {
    let slice = hud.as_slice();
    let (v_txt, v_col) = match slice.first() {
        Some(tok) => (format_smolstr!("{} {}", tok.label, tok.value), tok.color),
        None => (SmolStr::new_static("--"), theme.palette.text_primary),
    };
    let (sub_txt, s_col) = match slice.len() {
        0 | 1 if !hud.has_time || hud.time_label.is_empty() => {
            (SmolStr::new_static(""), theme.palette.text_muted)
        }
        1 => (hud.time_label.clone(), theme.palette.text_muted),
        2 if !hud.has_time || hud.time_label.is_empty() => {
            let t = &slice[1];
            (format_smolstr!("{} {}", t.label, t.value), t.color)
        }
        _ => {
            let mut sub_parts = String::new();
            for tok in slice.iter().skip(1) {
                if !sub_parts.is_empty() {
                    sub_parts.push_str("  ·  ");
                }
                sub_parts.push_str(tok.label.as_str());
                sub_parts.push(' ');
                sub_parts.push_str(tok.value.as_str());
            }
            if hud.has_time && !hud.time_label.is_empty() {
                if !sub_parts.is_empty() {
                    sub_parts.push_str("  ·  ");
                }
                sub_parts.push_str(hud.time_label.as_str());
            }
            (
                SmolStr::new(sub_parts),
                slice.get(1).map_or(theme.palette.text_muted, |t| t.color),
            )
        }
    };
    let _ = update_text_diff(window, val_node, val_cache, v_txt, v_col);
    let _ = update_text_diff(window, sub_node, sub_cache, sub_txt, s_col);
}

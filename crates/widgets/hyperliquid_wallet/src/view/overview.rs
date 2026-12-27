use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use data_core::{address::EvmAddress, decimal::Decimal};
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    animation::PropertyKind,
    app::{LocalLayer, Window},
    chart::ChartContent,
    color::Color,
    controls::{
        button::{
            Button, ButtonHandle, ButtonTone, SegmentedControl, SegmentedControlHandle,
            SegmentedOption,
        },
        overlay::{HoverCard, PersistentHoverCardHandle},
        scrollbar::{OverlayScrollbar, OverlayScrollbarHandle},
        select::{Select, SelectHandle, SelectOption},
    },
    event::PointerButton,
    interaction::{EventPhase, PopupAlign, PopupSide, Propagation, RoutedEvent},
    kit::{context::UiContext, icon::IconName},
    math::{LogicalEdges, LogicalPoint, clamp_f32, px},
    runtime::types::Dispatcher,
    style::{Cursor, VisualStyle},
    text::shaper::TextAlign,
    theme::{SurfaceRole, TextRole, Theme},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::{
    analytics::PortfolioAnalytics,
    charts::{
        BuiltSeriesScene, BuiltTimelineScene, EquityChartMode, SceneScratch, SeriesHoverFrame,
        TimelineHoverParams, build_equity_pnl_base, build_equity_pnl_hover, build_timeline_base,
        build_timeline_hover, timeline_hit_bucket,
    },
    config::{
        ExplorerProvider, HyperliquidWalletConfig, MAX_WALLET_ADDRESSES, OverviewChartMode,
        PortfolioRange, SortDirection, TimelineMetric, TimelineWindow, WalletSortKey,
        clamp_color_index,
    },
    engine::WalletEngine,
    format::{PrivacyMask, format_leverage, format_pct, format_signed_pct},
    view::types::{
        GpuRatioBar, LayoutMode, TOOLBAR_HEIGHT_PX, ViewAction, bg_vis, bump_hover_card_rebuild,
        bump_overview_rebuild, bump_slot_update, bump_toolbar_rebuild, col_g, ls, mount_divider_h,
        row_c, row_w, single_line_ts, update_text_diff,
    },
};

const CARD_HEIGHT_PX: f32 = 188.0;
const CARD_GAP_PX: f32 = 8.0;
const CARD_STRIDE_PX: f32 = CARD_HEIGHT_PX + CARD_GAP_PX;
const CARD_CHART_HEIGHT_PX: f32 = 78.0;
const CARD_CHART_MAX_POINTS: usize = 96;
const HOVER_CARD_WIDTH_PX: f32 = 236.0;
const SUMMARY_BAR_HEIGHT_PX: f32 = 48.0;

enum CardSceneCache {
    None,
    Equity(BuiltSeriesScene, PortfolioAnalytics),
    Timeline(BuiltTimelineScene),
}

struct OverviewCardDom {
    root: NodeId,
    color_dot: NodeId,
    name_node: NodeId,
    tags_node: NodeId,
    status_node: NodeId,
    equity_val: NodeId,
    equity_sub: NodeId,
    upnl_val: NodeId,
    period_pnl_val: NodeId,
    margin_val: NodeId,
    lev_val: NodeId,
    ls_bar: GpuRatioBar,
    chart_box: NodeId,
    base_chart: NodeId,
    hover_chart: NodeId,
    bound_addr: Rc<RefCell<Option<EvmAddress>>>,
    active: bool,
    in_view: bool,
    has_opacity_motion: bool,
    data_stale: bool,
    last_dot_color: Color,
    last_name: (SmolStr, Color),
    last_tags: (SmolStr, Color),
    last_status: (SmolStr, Color),
    last_equity: (SmolStr, Color),
    last_equity_sub: (SmolStr, Color),
    last_upnl: (SmolStr, Color),
    last_period_pnl: (SmolStr, Color),
    last_margin: (SmolStr, Color),
    last_lev: (SmolStr, Color),
    last_raw_tags: Vec<SmolStr>,
    last_exp_sig: Option<(u64, u64, u64, bool)>,
    last_pa_sig: Option<(u64, u8, u8, bool)>,
    last_chart_sig: Option<(u64, u8, u8, u8, bool, u32, u32)>,
    scene_cache: CardSceneCache,
}

struct OverviewHoverCardDom {
    handle: PersistentHoverCardHandle,
    surface_painted: bool,
    title: NodeId,
    lines: [(NodeId, NodeId); 3],
    last_title: SmolStr,
    last_lines: [(SmolStr, SmolStr, Color); 3],
}

impl OverviewHoverCardDom {
    fn mount(ctx: &mut UiContext<'_>) -> Self {
        bump_hover_card_rebuild();
        let theme = ctx.theme.clone();
        let p = theme.palette;
        let sp = theme.spacing;
        let mut nodes_out: Option<(NodeId, [(NodeId, NodeId); 3])> = None;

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

                let lines = [mk_line(), mk_line(), mk_line()];
                nodes_out = Some((title, lines));
            });

        let (title, lines) = nodes_out.expect("overview hover nodes");
        Self {
            handle,
            surface_painted: false,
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

    fn show_frame(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        frame: &SeriesHoverFrame,
        screen_pos: LogicalPoint,
    ) {
        if !self.surface_painted {
            self.surface_painted = true;
            self.handle.apply_theme(window, theme);
        }
        if self.last_title != frame.tooltip_title {
            self.last_title = frame.tooltip_title.clone();
            window.set_text_paint_only(self.title, frame.tooltip_title.clone());
        }
        for (i, (lbl_node, val_node)) in self.lines.iter().enumerate() {
            if let Some(line) = frame.tooltip_lines.get(i) {
                if self.last_lines[i].0 != line.label {
                    self.last_lines[i].0 = line.label.clone();
                    window.set_text_paint_only(*lbl_node, line.label.clone());
                }
                if self.last_lines[i].1 != line.value {
                    self.last_lines[i].1 = line.value.clone();
                    window.set_text_paint_only(*val_node, line.value.clone());
                }
                if self.last_lines[i].2 != line.color {
                    self.last_lines[i].2 = line.color;
                    window.set_text_color(*val_node, line.color);
                }
            } else {
                if !self.last_lines[i].0.is_empty() {
                    self.last_lines[i].0 = SmolStr::new_static("");
                    window.set_text_paint_only(*lbl_node, SmolStr::new_static(""));
                }
                if !self.last_lines[i].1.is_empty() {
                    self.last_lines[i].1 = SmolStr::new_static("");
                    window.set_text_paint_only(*val_node, SmolStr::new_static(""));
                }
            }
        }
        self.handle.show_at_point(window, screen_pos, None, theme);
    }

    fn hide(&mut self, window: &mut Window, theme: &Theme) {
        self.handle.hide(window, theme);
    }
}

pub struct OverviewSyncParams<'a> {
    pub lang: &'a LanguageState,
    pub config: &'a HyperliquidWalletConfig,
    pub ordered_wallets: &'a [EvmAddress],
    pub mode: LayoutMode,
    pub time_zone: UtcOffset,
    pub now_ms: i64,
    pub sync_toolbar: bool,
}

pub struct OverviewView {
    root: NodeId,
    sum_equity_lbl: NodeId,
    sum_equity_val: NodeId,
    sum_upnl_lbl: NodeId,
    sum_upnl_val: NodeId,
    sum_period_lbl: NodeId,
    sum_period_val: NodeId,
    sum_ls_lbl: NodeId,
    sum_ls_bar: GpuRatioBar,
    sum_ls_val: NodeId,
    last_sum_equity: (SmolStr, Color),
    last_sum_upnl: (SmolStr, Color),
    last_sum_period: (SmolStr, Color),
    last_sum_ls: (SmolStr, Color),

    range_seg_host: NodeId,
    range_seg: SegmentedControlHandle,
    sort_select: SelectHandle,
    sort_dir_btn: ButtonHandle,
    tag_select: SelectHandle,
    tags_cb_state: Rc<RefCell<Vec<SmolStr>>>,
    chart_mode_host: NodeId,
    chart_mode_seg: SegmentedControlHandle,
    privacy_btn: ButtonHandle,
    alerts_btn: ButtonHandle,
    explorer_select: SelectHandle,
    refresh_btn: ButtonHandle,
    manage_btn: ButtonHandle,
    live_feed_btn: ButtonHandle,

    cards_viewport: NodeId,
    cards_layer: NodeId,
    cards: [OverviewCardDom; MAX_WALLET_ADDRESSES],
    empty_notice: NodeId,
    empty_visible: bool,
    last_empty_text: SmolStr,
    scrollbar: OverlayScrollbarHandle,
    hover_card: OverviewHoverCardDom,
    last_hover_sig: Option<(usize, EvmAddress, usize, bool)>,
    last_hover_pos: Option<LogicalPoint>,

    visible: bool,
    scroll_y: f32,
    scroll_y_ref: Rc<Cell<f32>>,
    last_translate_y: f32,
    has_translate_y: bool,
    last_vp_h: f32,
    last_wallet_count: usize,
    last_sb_state: (f32, f32, f32),
    last_tags_sig: Vec<SmolStr>,
    last_range_sig: Option<u8>,
    last_sort_sig: Option<(u8, u8)>,
    last_tag_sel: Option<Option<SmolStr>>,
    last_chart_mode_sig: Option<u8>,
    last_privacy_btn_sig: Option<bool>,
    last_alerts_btn_sig: Option<bool>,
    last_explorer_sig: Option<u8>,
    last_locale: Option<i18n::locale::Locale>,
    last_mode: Option<LayoutMode>,
    scratch: SceneScratch,
}

impl OverviewView {
    pub fn mount(
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        config: &HyperliquidWalletConfig,
        actions: Rc<RefCell<Vec<ViewAction>>>,
        dispatcher: Dispatcher,
        lang: &LanguageState,
    ) -> Self {
        bump_overview_rebuild();
        bump_toolbar_rebuild();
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

        let top_band = ctx.mount_box(
            root,
            ls().column_reverse().width_percent(1.0).flex_shrink(0.0),
            VisualStyle::default(),
        );

        let toolbar_row = ctx.mount_surface(
            top_band,
            SurfaceRole::FlatRow,
            row_w(sp.xs.0)
                .min_height(px(TOOLBAR_HEIGHT_PX))
                .flex_shrink(0.0)
                .wrap()
                .padding(LogicalEdges::all(sp.xs))
                .align_center()
                .justify_between(),
        );

        let tb_left = ctx.mount_box(
            toolbar_row,
            row_c(sp.xs.0).wrap().flex_grow(1.0).min_width(px(0.0)),
            VisualStyle::default(),
        );

        let range_seg_host = ctx.mount_box(tb_left, ls().flex_shrink(0.0), VisualStyle::default());
        let range_seg = mount_range_seg(
            ctx,
            range_seg_host,
            config.portfolio_range,
            Rc::clone(&actions),
            dispatcher.clone(),
            lang,
        );

        let sort_opts = build_sort_options(lang);
        let sort_idx = WalletSortKey::ALL
            .iter()
            .position(|&k| k == config.wallet_sort_key)
            .unwrap_or(0);
        let q_sort = Rc::clone(&actions);
        let w_sort = dispatcher.clone();
        let sort_select = Select::new(sort_opts, Some(sort_idx))
            .size(ui::theme::ControlSize::Xs)
            .width(px(116.0))
            .mount_with(ctx, tb_left, move |idx| {
                if let Some(&k) = WalletSortKey::ALL.get(idx) {
                    q_sort.borrow_mut().push(ViewAction::SetWalletSortKey(k));
                    w_sort.wake();
                }
            });

        let q_dir = Rc::clone(&actions);
        let w_dir = dispatcher.clone();
        let sort_dir_btn = Button::icon(
            match config.wallet_sort_dir {
                SortDirection::Asc => IconName::SortAsc,
                SortDirection::Desc => IconName::SortDesc,
            },
            lang.text("widget.hyperliquid_wallet.sort_by"),
        )
        .tone(ButtonTone::Default)
        .size(ui::theme::ControlSize::Xs)
        .mount_with(ctx, tb_left, move || {
            q_dir.borrow_mut().push(ViewAction::FlipWalletSortDir);
            w_dir.wake();
        });

        let initial_tags = config.all_tags();
        let tag_opts = build_tag_options(&initial_tags, lang);
        let tag_idx = config
            .tag_filter
            .as_ref()
            .and_then(|tf| {
                initial_tags
                    .iter()
                    .position(|t| t.eq_ignore_ascii_case(tf.as_str()))
            })
            .map_or(0, |i| i + 1);
        let tags_cb_state = Rc::new(RefCell::new(initial_tags.clone()));
        let tags_cb = Rc::clone(&tags_cb_state);
        let q_tag = Rc::clone(&actions);
        let w_tag = dispatcher.clone();
        let tag_select = Select::new(tag_opts, Some(tag_idx))
            .size(ui::theme::ControlSize::Xs)
            .width(px(104.0))
            .mount_with(ctx, tb_left, move |idx| {
                let tag = if idx == 0 {
                    None
                } else {
                    tags_cb.borrow().get(idx - 1).cloned()
                };
                q_tag.borrow_mut().push(ViewAction::SetTagFilter(tag));
                w_tag.wake();
            });

        let chart_mode_host = ctx.mount_box(tb_left, ls().flex_shrink(0.0), VisualStyle::default());
        let chart_mode_seg = mount_chart_mode_seg(
            ctx,
            chart_mode_host,
            config.overview_chart_mode,
            Rc::clone(&actions),
            dispatcher.clone(),
            lang,
        );

        let tb_right = ctx.mount_box(
            toolbar_row,
            row_c(sp.xs.0).flex_shrink(0.0),
            VisualStyle::default(),
        );

        let q_feed = Rc::clone(&actions);
        let w_feed = dispatcher.clone();
        let live_feed_btn = Button::new(lang.text("widget.hyperliquid_wallet.nav_live_feed"))
            .tone(ButtonTone::Default)
            .size(ui::theme::ControlSize::Xs)
            .leading_icon(IconName::Activity)
            .mount_with(ctx, tb_right, move || {
                q_feed.borrow_mut().push(ViewAction::OpenLiveFeed);
                w_feed.wake();
            });

        let q_priv = Rc::clone(&actions);
        let w_priv = dispatcher.clone();
        let privacy_btn = Button::icon(
            if config.privacy_mode {
                IconName::EyeOff
            } else {
                IconName::Eye
            },
            lang.text(if config.privacy_mode {
                "widget.hyperliquid_wallet.privacy_show"
            } else {
                "widget.hyperliquid_wallet.privacy_hide"
            }),
        )
        .tone(ButtonTone::Default)
        .size(ui::theme::ControlSize::Xs)
        .active(config.privacy_mode)
        .mount_with(ctx, tb_right, move || {
            q_priv.borrow_mut().push(ViewAction::TogglePrivacy);
            w_priv.wake();
        });

        let q_al = Rc::clone(&actions);
        let w_al = dispatcher.clone();
        let alerts_anchor_slot: Rc<Cell<Option<NodeId>>> = Rc::new(Cell::new(None));
        let alerts_anchor_cb = Rc::clone(&alerts_anchor_slot);
        let alerts_btn = Button::new(lang.text("widget.hyperliquid_wallet.alerts_button"))
            .tone(ButtonTone::Default)
            .size(ui::theme::ControlSize::Xs)
            .leading_icon(IconName::Bell)
            .active(config.alerts.enabled)
            .mount_with(ctx, tb_right, move || {
                if let Some(anchor) = alerts_anchor_cb.get() {
                    q_al.borrow_mut()
                        .push(ViewAction::ToggleAlertsPopover(anchor));
                    w_al.wake();
                }
            });
        alerts_anchor_slot.set(Some(alerts_btn.root()));

        let exp_opts = build_explorer_options(lang);
        let exp_idx = ExplorerProvider::ALL
            .iter()
            .position(|&e| e == config.explorer)
            .unwrap_or(0);
        let q_exp = Rc::clone(&actions);
        let w_exp = dispatcher.clone();
        let explorer_select = Select::new(exp_opts, Some(exp_idx))
            .size(ui::theme::ControlSize::Xs)
            .width(px(120.0))
            .mount_with(ctx, tb_right, move |idx| {
                if let Some(&e) = ExplorerProvider::ALL.get(idx) {
                    q_exp.borrow_mut().push(ViewAction::SetExplorer(e));
                    w_exp.wake();
                }
            });

        let q_ref = Rc::clone(&actions);
        let w_ref = dispatcher.clone();
        let refresh_btn = Button::icon(
            IconName::Refresh,
            lang.text("widget.hyperliquid_wallet.refresh_all"),
        )
        .tone(ButtonTone::Default)
        .size(ui::theme::ControlSize::Xs)
        .mount_with(ctx, tb_right, move || {
            q_ref.borrow_mut().push(ViewAction::RefreshAll);
            w_ref.wake();
        });

        let q_mgr = Rc::clone(&actions);
        let w_mgr = dispatcher.clone();
        let manage_btn = Button::new(lang.text("widget.hyperliquid_wallet.manage_wallets"))
            .tone(ButtonTone::Primary)
            .size(ui::theme::ControlSize::Xs)
            .leading_icon(IconName::Wallet)
            .mount_with(ctx, tb_right, move || {
                q_mgr.borrow_mut().push(ViewAction::OpenManageWallets);
                w_mgr.wake();
            });

        mount_divider_h(ctx, top_band, p.divider);

        let summary_bar = ctx.mount_surface(
            top_band,
            SurfaceRole::SectionCard,
            row_w(sp.sm.0)
                .height(px(SUMMARY_BAR_HEIGHT_PX))
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(sp.md, sp.xs))
                .align_center()
                .overflow_hidden(),
        );

        let mk_sum_kpi = |c: &mut UiContext<'_>, lbl_key: &str| -> (NodeId, NodeId) {
            let box_n = c.mount_box(
                summary_bar,
                col_g(2.0)
                    .flex_grow(1.0)
                    .flex_basis(px(0.0))
                    .min_width(px(0.0)),
                VisualStyle::default(),
            );
            let l = c.mount_text_styled(
                box_n,
                lang.text(lbl_key),
                single_line_ts(&theme, TextRole::Meta, p.text_muted, TextAlign::Start),
                ls().width_percent(1.0).min_width(px(0.0)),
            );
            let v = c.mount_text_styled(
                box_n,
                SmolStr::new_static("--"),
                single_line_ts(&theme, TextRole::Numeric, p.text_primary, TextAlign::Start),
                ls().width_percent(1.0).min_width(px(0.0)),
            );
            (l, v)
        };

        let (sum_equity_lbl, sum_equity_val) =
            mk_sum_kpi(ctx, "widget.hyperliquid_wallet.total_equity");
        let (sum_upnl_lbl, sum_upnl_val) =
            mk_sum_kpi(ctx, "widget.hyperliquid_wallet.unrealized_pnl");
        let (sum_period_lbl, sum_period_val) =
            mk_sum_kpi(ctx, "widget.hyperliquid_wallet.period_pnl");

        let ls_box = ctx.mount_box(
            summary_bar,
            col_g(2.0)
                .flex_grow(1.1)
                .flex_basis(px(0.0))
                .min_width(px(0.0)),
            VisualStyle::default(),
        );
        let ls_top = ctx.mount_box(
            ls_box,
            row_w(sp.xs.0)
                .justify_between()
                .align_center()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let sum_ls_lbl = ctx.mount_text_styled(
            ls_top,
            lang.text("widget.hyperliquid_wallet.long_short_ratio"),
            single_line_ts(&theme, TextRole::Meta, p.text_muted, TextAlign::Start),
            ls().flex_shrink(1.0).min_width(px(0.0)).overflow_hidden(),
        );
        let sum_ls_val = ctx.mount_text_styled(
            ls_top,
            SmolStr::new_static("50% / 50%"),
            single_line_ts(
                &theme,
                TextRole::NumericCompact,
                p.text_secondary,
                TextAlign::End,
            ),
            ls().flex_shrink(0.0),
        );
        let sum_ls_bar = GpuRatioBar::mount(ctx, ls_box, 4.0);

        mount_divider_h(ctx, root, p.divider);

        let cards_viewport = ctx.mount_box(
            root,
            ls().column()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .padding(LogicalEdges::all(sp.sm))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let cards_layer = ctx.mount_box(
            cards_viewport,
            ls().width_percent(1.0)
                .height(px(MAX_WALLET_ADDRESSES as f32 * CARD_STRIDE_PX))
                .flex_shrink(0.0)
                .relative(),
            VisualStyle::default(),
        );

        let cards = std::array::from_fn(|slot_idx| {
            mount_overview_card(
                ctx,
                cards_layer,
                slot_idx,
                &theme,
                lang,
                Rc::clone(&actions),
                dispatcher.clone(),
            )
        });

        let empty_notice = ctx.mount_text_styled(
            cards_viewport,
            SmolStr::new_static(""),
            single_line_ts(&theme, TextRole::Meta, p.text_muted, TextAlign::Center),
            ls().absolute()
                .inset_xy(px(16.0), px(48.0))
                .width_percent(0.9),
        );
        ctx.window.set_pointer_transparent(empty_notice, true);
        ctx.window
            .set_motion_scalar(empty_notice, PropertyKind::Opacity, 0.0);

        let q_wheel = Rc::clone(&actions);
        let w_wheel = dispatcher.clone();
        ctx.window
            .on_event(cards_viewport, EventPhase::Bubble, move |ev, _| {
                if let RoutedEvent::Scroll { delta_y, .. } = ev.event {
                    let dy = -delta_y;
                    if dy.abs() > 0.1 {
                        q_wheel.borrow_mut().push(ViewAction::ScrollOverview(dy));
                        w_wheel.wake();
                    }
                    Propagation::Stop
                } else {
                    Propagation::Continue
                }
            });

        let q_sb = Rc::clone(&actions);
        let w_sb = dispatcher;
        let scrollbar = OverlayScrollbar::vertical().mount(ctx, cards_viewport, move |next_y| {
            q_sb.borrow_mut()
                .push(ViewAction::SetOverviewScroll(next_y));
            w_sb.wake();
        });

        let hover_card = OverviewHoverCardDom::mount(ctx);

        Self {
            root,
            sum_equity_lbl,
            sum_equity_val,
            sum_upnl_lbl,
            sum_upnl_val,
            sum_period_lbl,
            sum_period_val,
            sum_ls_lbl,
            sum_ls_bar,
            sum_ls_val,
            last_sum_equity: (SmolStr::new_static(""), p.text_primary),
            last_sum_upnl: (SmolStr::new_static(""), p.text_primary),
            last_sum_period: (SmolStr::new_static(""), p.text_primary),
            last_sum_ls: (SmolStr::new_static(""), p.text_secondary),
            range_seg_host,
            range_seg,
            sort_select,
            sort_dir_btn,
            tag_select,
            tags_cb_state,
            chart_mode_host,
            chart_mode_seg,
            privacy_btn,
            alerts_btn,
            explorer_select,
            refresh_btn,
            manage_btn,
            live_feed_btn,
            cards_viewport,
            cards_layer,
            cards,
            empty_notice,
            empty_visible: false,
            last_empty_text: SmolStr::new_static(""),
            scrollbar,
            hover_card,
            last_hover_sig: None,
            last_hover_pos: None,
            visible: true,
            scroll_y: 0.0,
            scroll_y_ref: Rc::new(Cell::new(0.0)),
            last_translate_y: 0.0,
            has_translate_y: false,
            last_vp_h: 480.0,
            last_wallet_count: 0,
            last_sb_state: (0.0, 0.0, 0.0),
            last_tags_sig: initial_tags,
            last_range_sig: None,
            last_sort_sig: None,
            last_tag_sel: None,
            last_chart_mode_sig: None,
            last_privacy_btn_sig: None,
            last_alerts_btn_sig: None,
            last_explorer_sig: None,
            last_locale: Some(lang.current()),
            last_mode: None,
            scratch: SceneScratch::default(),
        }
    }

    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn scroll_y(&self) -> f32 {
        self.scroll_y
    }

    pub fn set_scroll_y(&mut self, next_y: f32) {
        self.scroll_y = next_y.max(0.0);
        self.scroll_y_ref.set(self.scroll_y);
    }

    pub fn scroll_by(&mut self, delta_y: f32, count: usize) {
        let content_h = count as f32 * CARD_STRIDE_PX;
        let max_scroll = (content_h - self.last_vp_h).max(0.0);
        let dy = if delta_y.is_finite() { delta_y } else { 0.0 };
        self.scroll_y = clamp_f32(self.scroll_y + dy, 0.0, max_scroll);
        self.scroll_y_ref.set(self.scroll_y);
    }

    pub fn scroll_only(&mut self, window: &mut Window, next_y: f32) -> bool {
        if let Some(geom) = window.node_geometry(self.cards_viewport) {
            let h = geom.world_rect.size.height.value();
            if h > 24.0 {
                self.last_vp_h = h;
            }
        }
        let vp_h = self.last_vp_h;
        let count = self.last_wallet_count;
        let content_h = count as f32 * CARD_STRIDE_PX;
        let max_scroll = (content_h - vp_h).max(0.0);
        let clamped = if next_y.is_finite() {
            clamp_f32(next_y, 0.0, max_scroll)
        } else {
            self.scroll_y
        };
        if (self.scroll_y - clamped).abs() <= 0.05 {
            return false;
        }
        self.scroll_y = clamped;
        self.scroll_y_ref.set(clamped);

        let next_ty = -clamped;
        if (self.last_translate_y - next_ty).abs() > 0.05 {
            if next_ty.abs() <= 0.05 {
                self.last_translate_y = 0.0;
                if self.has_translate_y {
                    self.has_translate_y = false;
                    window.clear_motion_property(self.cards_layer, PropertyKind::TranslateY);
                }
            } else {
                self.last_translate_y = next_ty;
                self.has_translate_y = true;
                window.set_motion_scalar(self.cards_layer, PropertyKind::TranslateY, next_ty);
            }
        }

        let mut needs_sync = false;
        for (slot_idx, card) in self.cards.iter_mut().enumerate().take(count) {
            let card_top = slot_idx as f32 * CARD_STRIDE_PX;
            let card_bot = card_top + CARD_HEIGHT_PX;
            let in_view = card_bot >= clamped - 4.0 && card_top <= clamped + vp_h + 4.0;
            if !card.active {
                if in_view {
                    needs_sync = true;
                }
                continue;
            }
            if card.in_view != in_view {
                card.in_view = in_view;
                if in_view {
                    if card.has_opacity_motion {
                        card.has_opacity_motion = false;
                        window.clear_motion_property(card.root, PropertyKind::Opacity);
                    }
                } else {
                    card.has_opacity_motion = true;
                    window.set_motion_scalar(card.root, PropertyKind::Opacity, 0.0);
                }
                window.set_pointer_transparent(card.root, !in_view);
                window.set_a11y_hidden(card.root, !in_view);
                if in_view && card.data_stale {
                    needs_sync = true;
                }
            }
        }

        let sb_state = (vp_h, content_h, clamped);
        if (sb_state.0 - self.last_sb_state.0).abs() > 0.25
            || (sb_state.1 - self.last_sb_state.1).abs() > 0.25
            || (sb_state.2 - self.last_sb_state.2).abs() > 0.25
        {
            self.last_sb_state = sb_state;
            self.scrollbar.sync(window, vp_h, content_h, clamped);
        }

        needs_sync
    }

    pub fn set_visible(&mut self, window: &mut Window, theme: &Theme, visible: bool) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        if !visible {
            self.hide_hover(window, theme);
        }
        let lay = if visible {
            ls().column()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden()
        } else {
            ls().display_none()
        };
        let _ = window.set_layout_style(self.root, lay);
    }

    pub fn hide_hover(&mut self, window: &mut Window, theme: &Theme) {
        if let Some((prev_slot, _, _, _)) = self.last_hover_sig.take()
            && let Some(card) = self.cards.get(prev_slot)
        {
            window.set_chart(card.hover_chart, ChartContent::new());
        }
        self.last_hover_pos = None;
        self.hover_card.hide(window, theme);
    }

    pub fn handle_chart_hover(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        config: &HyperliquidWalletConfig,
        engine: &mut WalletEngine,
        time_zone: UtcOffset,
        now_ms: i64,
        slot: usize,
        screen_pos: LogicalPoint,
    ) {
        let Some(card) = self.cards.get(slot) else {
            return;
        };
        if !card.active || !card.in_view {
            return;
        }
        let Some(addr) = *card.bound_addr.borrow() else {
            return;
        };
        let rect = window.node_screen_rect(card.chart_box);
        let local_x = screen_pos.x.0 - rect.origin.x.0;
        let local_y = screen_pos.y.0 - rect.origin.y.0;

        let snapped_idx = match &card.scene_cache {
            CardSceneCache::Equity(base, _) => base.plot.x_to_index(local_x, base.point_count),
            CardSceneCache::Timeline(base) => {
                timeline_hit_bucket(base, local_x).map(|(idx, _, _)| idx)
            }
            CardSceneCache::None => None,
        };

        let Some(idx) = snapped_idx else {
            self.hide_hover(window, theme);
            return;
        };

        let sig = (slot, addr, idx, config.privacy_mode);
        if self.last_hover_sig == Some(sig) {
            let moved_enough = self.last_hover_pos.is_none_or(|prev| {
                (screen_pos.x.0 - prev.x.0).abs() >= 4.0 || (screen_pos.y.0 - prev.y.0).abs() >= 4.0
            });
            if moved_enough {
                self.last_hover_pos = Some(screen_pos);
                self.hover_card
                    .handle
                    .show_at_point(window, screen_pos, None, theme);
            }
            return;
        }

        if let Some((prev_slot, _, _, _)) = self.last_hover_sig
            && prev_slot != slot
            && let Some(prev_card) = self.cards.get(prev_slot)
        {
            window.set_chart(prev_card.hover_chart, ChartContent::new());
        }

        let Some(wallet) = engine.wallets.get_mut(&addr) else {
            return;
        };

        let hover_frame = match &card.scene_cache {
            CardSceneCache::Equity(base, pa) => build_equity_pnl_hover(
                pa,
                EquityChartMode::Equity,
                base,
                local_x,
                local_y,
                time_zone,
                config.privacy_mode,
                theme,
                lang,
            ),
            CardSceneCache::Timeline(base) => {
                let tl = wallet.execution_timeline(TimelineWindow::H24, now_ms, 24);
                build_timeline_hover(TimelineHoverParams {
                    timeline: tl,
                    metric: TimelineMetric::Notional,
                    base,
                    local_x,
                    local_y,
                    time_zone,
                    privacy_mode: config.privacy_mode,
                    theme,
                    lang,
                })
            }
            CardSceneCache::None => None,
        };

        if let Some(frame) = hover_frame {
            self.last_hover_sig = Some(sig);
            self.last_hover_pos = Some(screen_pos);
            self.hover_card
                .show_frame(window, theme, &frame, screen_pos);
            window.set_chart(card.hover_chart, frame.hover_content);
        } else {
            self.hide_hover(window, theme);
        }
    }

    pub fn handle_chart_leave(&mut self, window: &mut Window, theme: &Theme, slot: usize) {
        if let Some((prev_slot, _, _, _)) = self.last_hover_sig
            && prev_slot == slot
        {
            self.hide_hover(window, theme);
        }
    }

    pub fn sync_privacy_button(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        privacy_mode: bool,
    ) {
        if self.last_privacy_btn_sig == Some(privacy_mode) {
            return;
        }
        self.last_privacy_btn_sig = Some(privacy_mode);
        self.privacy_btn.set_icon(
            window,
            if privacy_mode {
                IconName::EyeOff
            } else {
                IconName::Eye
            },
            theme,
        );
        self.privacy_btn.set_active(window, privacy_mode, theme);
        window.set_a11y_label(
            self.privacy_btn.root(),
            lang.text(if privacy_mode {
                "widget.hyperliquid_wallet.privacy_show"
            } else {
                "widget.hyperliquid_wallet.privacy_hide"
            }),
        );
    }

    pub fn sync(
        &mut self,
        ctx: &mut UiContext<'_>,
        params: OverviewSyncParams<'_>,
        engine: &mut WalletEngine,
        actions: &Rc<RefCell<Vec<ViewAction>>>,
        dispatcher: &Dispatcher,
    ) {
        if !self.visible {
            return;
        }
        let OverviewSyncParams {
            lang,
            config,
            ordered_wallets,
            mode,
            time_zone,
            now_ms,
            sync_toolbar,
        } = params;
        let theme = ctx.theme.clone();
        let p = theme.palette;
        let window = &mut *ctx.window;

        if self.last_mode != Some(mode) {
            self.last_mode = Some(mode);
            let show_narrow_feed = matches!(mode, LayoutMode::CompactNarrow);
            let _ = window.set_layout_style(
                self.live_feed_btn.root(),
                if show_narrow_feed {
                    row_c(4.0)
                        .height(ui::theme::ControlSize::Xs.height())
                        .padding(LogicalEdges::xy(
                            ui::theme::ControlSize::Xs.pad_x(),
                            px(0.0),
                        ))
                        .justify_center()
                } else {
                    ls().display_none()
                },
            );
            let _ = window.set_layout_style(
                self.explorer_select.root(),
                if show_narrow_feed {
                    ls().display_none()
                } else {
                    row_c(4.0)
                        .height(ui::theme::ControlSize::Xs.height())
                        .width(px(120.0))
                        .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                        .justify_between()
                        .overflow_hidden()
                },
            );
            let _ = window.set_layout_style(
                self.sum_ls_lbl,
                if show_narrow_feed {
                    ls().display_none()
                } else {
                    ls().flex_shrink(1.0).min_width(px(0.0)).overflow_hidden()
                },
            );
        }

        let locale_changed = self.last_locale != Some(lang.current());
        if locale_changed {
            self.last_locale = Some(lang.current());
            ctx.window.set_text(
                self.sum_equity_lbl,
                lang.text("widget.hyperliquid_wallet.total_equity"),
            );
            ctx.window.set_text(
                self.sum_upnl_lbl,
                lang.text("widget.hyperliquid_wallet.unrealized_pnl"),
            );
            ctx.window.set_text(
                self.sum_period_lbl,
                lang.text("widget.hyperliquid_wallet.period_pnl"),
            );
            ctx.window.set_text(
                self.sum_ls_lbl,
                lang.text("widget.hyperliquid_wallet.long_short_ratio"),
            );
            self.alerts_btn.set_label(
                ctx.window,
                lang.text("widget.hyperliquid_wallet.alerts_button"),
            );
            self.manage_btn.set_label(
                ctx.window,
                lang.text("widget.hyperliquid_wallet.manage_wallets"),
            );
            self.live_feed_btn.set_label(
                ctx.window,
                lang.text("widget.hyperliquid_wallet.nav_live_feed"),
            );
            ctx.window.set_a11y_label(
                self.sort_dir_btn.root(),
                lang.text("widget.hyperliquid_wallet.sort_by"),
            );
            ctx.window.set_a11y_label(
                self.refresh_btn.root(),
                lang.text("widget.hyperliquid_wallet.refresh_all"),
            );
            ctx.window.set_a11y_label(
                self.privacy_btn.root(),
                lang.text(if config.privacy_mode {
                    "widget.hyperliquid_wallet.privacy_show"
                } else {
                    "widget.hyperliquid_wallet.privacy_hide"
                }),
            );
            ctx.window.clear_children(self.range_seg_host);
            self.range_seg = mount_range_seg(
                ctx,
                self.range_seg_host,
                config.portfolio_range,
                Rc::clone(actions),
                dispatcher.clone(),
                lang,
            );
            ctx.window.clear_children(self.chart_mode_host);
            self.chart_mode_seg = mount_chart_mode_seg(
                ctx,
                self.chart_mode_host,
                config.overview_chart_mode,
                Rc::clone(actions),
                dispatcher.clone(),
                lang,
            );
        }

        if sync_toolbar {
            let range_sig = config.portfolio_range as u8;
            if self.last_range_sig != Some(range_sig) {
                self.last_range_sig = Some(range_sig);
                let range_idx = PortfolioRange::ALL
                    .iter()
                    .position(|&r| r == config.portfolio_range)
                    .unwrap_or(1);
                self.range_seg.set_selected(ctx.window, range_idx, &theme);
            }

            let sort_sig = (config.wallet_sort_key as u8, config.wallet_sort_dir as u8);
            if locale_changed || self.last_sort_sig != Some(sort_sig) {
                self.last_sort_sig = Some(sort_sig);
                let sort_idx = WalletSortKey::ALL
                    .iter()
                    .position(|&k| k == config.wallet_sort_key)
                    .unwrap_or(0);
                if locale_changed {
                    self.sort_select.set_options(
                        ctx.window,
                        build_sort_options(lang),
                        Some(sort_idx),
                        &theme,
                    );
                } else {
                    self.sort_select
                        .set_selected(ctx.window, Some(sort_idx), &theme);
                }
                self.sort_dir_btn.set_icon(
                    ctx.window,
                    match config.wallet_sort_dir {
                        SortDirection::Asc => IconName::SortAsc,
                        SortDirection::Desc => IconName::SortDesc,
                    },
                    &theme,
                );
            }

            let all_tags = config.all_tags();
            let tags_changed = all_tags != self.last_tags_sig;
            if locale_changed
                || tags_changed
                || self.last_tag_sel.as_ref() != Some(&config.tag_filter)
            {
                self.last_tag_sel = Some(config.tag_filter.clone());
                let sel_idx = config
                    .tag_filter
                    .as_ref()
                    .and_then(|tf| {
                        all_tags
                            .iter()
                            .position(|t| t.eq_ignore_ascii_case(tf.as_str()))
                    })
                    .map_or(0, |i| i + 1);
                if tags_changed || locale_changed {
                    *self.tags_cb_state.borrow_mut() = all_tags.clone();
                    self.last_tags_sig = all_tags;
                    let opts = build_tag_options(&self.last_tags_sig, lang);
                    self.tag_select
                        .set_options(ctx.window, opts, Some(sel_idx), &theme);
                } else {
                    self.tag_select
                        .set_selected(ctx.window, Some(sel_idx), &theme);
                }
            }

            let cm_sig = config.overview_chart_mode as u8;
            if self.last_chart_mode_sig != Some(cm_sig) {
                self.last_chart_mode_sig = Some(cm_sig);
                let cm_idx = OverviewChartMode::ALL
                    .iter()
                    .position(|&m| m == config.overview_chart_mode)
                    .unwrap_or(0);
                self.chart_mode_seg.set_selected(ctx.window, cm_idx, &theme);
            }

            self.sync_privacy_button(ctx.window, &theme, lang, config.privacy_mode);

            if locale_changed || self.last_alerts_btn_sig != Some(config.alerts.enabled) {
                self.last_alerts_btn_sig = Some(config.alerts.enabled);
                self.alerts_btn
                    .set_active(ctx.window, config.alerts.enabled, &theme);
            }

            let exp_sig = config.explorer as u8;
            if locale_changed || self.last_explorer_sig != Some(exp_sig) {
                self.last_explorer_sig = Some(exp_sig);
                let exp_idx = ExplorerProvider::ALL
                    .iter()
                    .position(|&e| e == config.explorer)
                    .unwrap_or(0);
                if locale_changed {
                    self.explorer_select.set_options(
                        ctx.window,
                        build_explorer_options(lang),
                        Some(exp_idx),
                        &theme,
                    );
                } else {
                    self.explorer_select
                        .set_selected(ctx.window, Some(exp_idx), &theme);
                }
            }
        }
        let window = &mut *ctx.window;

        let summary = engine.aggregate_summary(config);
        let eq_txt = PrivacyMask::compact_usd(summary.total_equity, config.privacy_mode);
        let up_txt = PrivacyMask::signed_compact_usd(summary.total_upnl, config.privacy_mode);
        let up_col = if summary.total_upnl.is_zero() {
            p.text_primary
        } else {
            theme.market_color(summary.total_upnl > Decimal::ZERO)
        };
        let pp_txt = PrivacyMask::signed_compact_usd(summary.total_period_pnl, config.privacy_mode);
        let pp_col = if summary.total_period_pnl.is_zero() {
            p.text_primary
        } else {
            theme.market_color(summary.total_period_pnl > Decimal::ZERO)
        };
        let long_pct = (summary.long_ratio * 100.0).round();
        let short_pct = (100.0 - long_pct).max(0.0);
        let ls_txt = format_smolstr!("{long_pct:.0}% / {short_pct:.0}%");

        update_text_diff(
            window,
            self.sum_equity_val,
            &mut self.last_sum_equity,
            eq_txt,
            p.text_primary,
        );
        update_text_diff(
            window,
            self.sum_upnl_val,
            &mut self.last_sum_upnl,
            up_txt,
            up_col,
        );
        update_text_diff(
            window,
            self.sum_period_val,
            &mut self.last_sum_period,
            pp_txt,
            pp_col,
        );
        update_text_diff(
            window,
            self.sum_ls_val,
            &mut self.last_sum_ls,
            ls_txt,
            p.text_secondary,
        );
        self.sum_ls_bar
            .set_ratio(window, summary.long_ratio as f32, 120.0);

        if let Some(geom) = window.node_geometry(self.cards_viewport) {
            let h = geom.world_rect.size.height.value();
            if h > 24.0 {
                self.last_vp_h = h;
            }
        }
        let vp_h = self.last_vp_h;
        self.last_wallet_count = ordered_wallets.len();
        let content_h = ordered_wallets.len() as f32 * CARD_STRIDE_PX;
        let max_scroll = (content_h - vp_h).max(0.0);
        self.scroll_y = clamp_f32(self.scroll_y, 0.0, max_scroll);
        self.scroll_y_ref.set(self.scroll_y);

        let next_ty = -self.scroll_y;
        if (self.last_translate_y - next_ty).abs() > 0.05 {
            if next_ty.abs() <= 0.05 {
                self.last_translate_y = 0.0;
                if self.has_translate_y {
                    self.has_translate_y = false;
                    window.clear_motion_property(self.cards_layer, PropertyKind::TranslateY);
                }
            } else {
                self.last_translate_y = next_ty;
                self.has_translate_y = true;
                window.set_motion_scalar(self.cards_layer, PropertyKind::TranslateY, next_ty);
            }
        }

        if ordered_wallets.is_empty() && !config.wallets.is_empty() {
            let msg = lang.text("widget.hyperliquid_wallet.empty_filtered_wallets");
            if !self.empty_visible || self.last_empty_text != msg {
                self.empty_visible = true;
                self.last_empty_text = msg.clone();
                window.set_text_paint_only(self.empty_notice, msg);
                window.set_motion_scalar(self.empty_notice, PropertyKind::Opacity, 1.0);
            }
        } else if self.empty_visible {
            self.empty_visible = false;
            self.last_empty_text = SmolStr::new_static("");
            window.set_text_paint_only(self.empty_notice, SmolStr::new_static(""));
            window.set_motion_scalar(self.empty_notice, PropertyKind::Opacity, 0.0);
        }

        let sp = theme.spacing;
        for (slot_idx, card) in self.cards.iter_mut().enumerate() {
            let Some(&addr) = ordered_wallets.get(slot_idx) else {
                if card.active {
                    card.active = false;
                    card.in_view = false;
                    card.data_stale = false;
                    if card.has_opacity_motion {
                        card.has_opacity_motion = false;
                        window.clear_motion_property(card.root, PropertyKind::Opacity);
                    }
                    let _ = window.set_layout_style(card.root, ls().display_none());
                    window.set_pointer_transparent(card.root, true);
                    window.set_a11y_hidden(card.root, true);
                }
                *card.bound_addr.borrow_mut() = None;
                continue;
            };

            let card_top = slot_idx as f32 * CARD_STRIDE_PX;
            let card_bot = card_top + CARD_HEIGHT_PX;
            let in_view = card_bot >= self.scroll_y - 4.0 && card_top <= self.scroll_y + vp_h + 4.0;
            let addr_changed = *card.bound_addr.borrow() != Some(addr);
            if addr_changed {
                *card.bound_addr.borrow_mut() = Some(addr);
            }

            if !card.active {
                if !in_view {
                    card.data_stale = true;
                    continue;
                }
                card.active = true;
                card.in_view = true;
                if card.has_opacity_motion {
                    card.has_opacity_motion = false;
                    window.clear_motion_property(card.root, PropertyKind::Opacity);
                }
                let _ = window.set_layout_style(
                    card.root,
                    ls().absolute()
                        .inset_xy(px(0.0), px(card_top))
                        .column()
                        .width_percent(1.0)
                        .height(px(CARD_HEIGHT_PX))
                        .padding(LogicalEdges::all(sp.sm))
                        .gap(px(0.0), sp.xs)
                        .overflow_hidden(),
                );
                window.set_pointer_transparent(card.root, false);
                window.set_a11y_hidden(card.root, false);
            } else if card.in_view != in_view {
                card.in_view = in_view;
                if in_view {
                    if card.has_opacity_motion {
                        card.has_opacity_motion = false;
                        window.clear_motion_property(card.root, PropertyKind::Opacity);
                    }
                } else {
                    card.has_opacity_motion = true;
                    window.set_motion_scalar(card.root, PropertyKind::Opacity, 0.0);
                }
                window.set_pointer_transparent(card.root, !in_view);
                window.set_a11y_hidden(card.root, !in_view);
            }

            if !in_view {
                card.data_stale = true;
                continue;
            }
            card.data_stale = false;

            let entry = config.entry(addr);
            let color_idx = entry.map_or(0, |e| clamp_color_index(e.color_index));
            let dot_col = p.follow_groups[color_idx as usize].dot;
            if card.last_dot_color != dot_col {
                card.last_dot_color = dot_col;
                let _ = window.set_visual_style(card.color_dot, bg_vis(dot_col, theme.radius.pill));
            }

            let alias = entry.map_or("", |e| e.alias.as_str());
            let name_txt = PrivacyMask::wallet_label(alias, addr, config.privacy_mode);
            let raw_tags: &[SmolStr] = entry.map_or(&[], |e| e.tags.as_slice());
            let tags_txt = if !addr_changed && card.last_raw_tags.as_slice() == raw_tags {
                card.last_tags.0.clone()
            } else {
                card.last_raw_tags.clear();
                card.last_raw_tags.extend_from_slice(raw_tags);
                if raw_tags.is_empty() {
                    SmolStr::new_static("")
                } else {
                    SmolStr::new(
                        raw_tags
                            .iter()
                            .map(SmolStr::as_str)
                            .collect::<Vec<_>>()
                            .join(" · "),
                    )
                }
            };

            let (chart_w, chart_h) = window
                .node_geometry(card.chart_box)
                .map(|g| {
                    (
                        g.world_rect.size.width.value().max(120.0),
                        g.world_rect.size.height.value().max(48.0),
                    )
                })
                .unwrap_or((360.0, CARD_CHART_HEIGHT_PX));

            if let Some(state) = engine.wallets.get_mut(&addr) {
                let (st_txt, st_col) = if state.error.is_some() {
                    (
                        lang.text("widget.hyperliquid_wallet.status_degraded"),
                        p.danger,
                    )
                } else if state.degraded {
                    (
                        lang.text("widget.hyperliquid_wallet.status_reconnecting"),
                        p.warning,
                    )
                } else if state.initial_loaded {
                    (
                        lang.text("widget.hyperliquid_wallet.status_live"),
                        p.success,
                    )
                } else {
                    (
                        lang.text("widget.hyperliquid_wallet.loading_wallet"),
                        p.text_muted,
                    )
                };

                let mut changed = false;
                changed |= update_text_diff(
                    window,
                    card.name_node,
                    &mut card.last_name,
                    name_txt,
                    p.text_primary,
                );
                changed |= update_text_diff(
                    window,
                    card.tags_node,
                    &mut card.last_tags,
                    tags_txt,
                    p.text_muted,
                );
                changed |= update_text_diff(
                    window,
                    card.status_node,
                    &mut card.last_status,
                    st_txt,
                    st_col,
                );

                let exp_sig = (
                    state.price_rev,
                    state.core_rev,
                    state.vaults_rev,
                    config.privacy_mode,
                );
                if addr_changed || card.last_exp_sig != Some(exp_sig) {
                    card.last_exp_sig = Some(exp_sig);
                    let (
                        total_equity,
                        live_perp_equity,
                        live_spot_value,
                        total_vault_equity,
                        perp_upnl,
                        margin_usage_pct,
                        effective_leverage,
                        long_ratio_f64,
                    ) = {
                        let exp = state.exposure(&engine.price_book);
                        (
                            exp.total_equity,
                            exp.live_perp_equity,
                            exp.live_spot_value,
                            exp.total_vault_equity,
                            exp.perp_upnl,
                            exp.margin_usage_pct,
                            exp.effective_leverage,
                            exp.long_ratio,
                        )
                    };
                    let eq_s = PrivacyMask::compact_usd(total_equity, config.privacy_mode);
                    let sub_s = format_smolstr!(
                        "P {} · S {} · V {}",
                        PrivacyMask::compact_usd(live_perp_equity, config.privacy_mode),
                        PrivacyMask::compact_usd(live_spot_value, config.privacy_mode),
                        PrivacyMask::compact_usd(total_vault_equity, config.privacy_mode),
                    );
                    let up_s = PrivacyMask::signed_compact_usd(perp_upnl, config.privacy_mode);
                    let up_c = if perp_upnl.is_zero() {
                        p.text_primary
                    } else {
                        theme.market_color(perp_upnl > Decimal::ZERO)
                    };
                    let m_s = format_pct(margin_usage_pct);
                    let m_c = if margin_usage_pct >= 80.0 {
                        p.danger
                    } else if margin_usage_pct >= 50.0 {
                        p.warning
                    } else {
                        p.text_primary
                    };
                    let lev_s = format_leverage(effective_leverage);
                    let ls_ratio = long_ratio_f64 as f32;

                    changed |= update_text_diff(
                        window,
                        card.equity_val,
                        &mut card.last_equity,
                        eq_s,
                        p.text_primary,
                    );
                    changed |= update_text_diff(
                        window,
                        card.equity_sub,
                        &mut card.last_equity_sub,
                        sub_s,
                        p.text_muted,
                    );
                    changed |=
                        update_text_diff(window, card.upnl_val, &mut card.last_upnl, up_s, up_c);
                    changed |=
                        update_text_diff(window, card.margin_val, &mut card.last_margin, m_s, m_c);
                    changed |= update_text_diff(
                        window,
                        card.lev_val,
                        &mut card.last_lev,
                        lev_s,
                        p.text_primary,
                    );
                    card.ls_bar.set_ratio(window, ls_ratio, 84.0);
                }

                let pa_key = (
                    state.portfolio_rev,
                    config.portfolio_range as u8,
                    config.portfolio_scope as u8,
                    config.privacy_mode,
                );
                if addr_changed || card.last_pa_sig != Some(pa_key) {
                    card.last_pa_sig = Some(pa_key);
                    let pa =
                        state.portfolio_analytics(config.portfolio_range, config.portfolio_scope);
                    let period_pnl = pa.period_pnl;
                    let period_roi_pct = pa.period_roi_pct;
                    let pp_s = match period_roi_pct {
                        Some(roi) => format_smolstr!(
                            "{} ({})",
                            PrivacyMask::signed_compact_usd(period_pnl, config.privacy_mode),
                            format_signed_pct(roi)
                        ),
                        None => PrivacyMask::signed_compact_usd(period_pnl, config.privacy_mode),
                    };
                    let pp_c = if period_pnl.is_zero() {
                        p.text_primary
                    } else {
                        theme.market_color(period_pnl > Decimal::ZERO)
                    };
                    changed |= update_text_diff(
                        window,
                        card.period_pnl_val,
                        &mut card.last_period_pnl,
                        pp_s,
                        pp_c,
                    );
                }
                if changed {
                    bump_slot_update();
                }

                let rev = match config.overview_chart_mode {
                    OverviewChartMode::EquityCurve => state.portfolio_rev,
                    OverviewChartMode::ActivityTimeline => state.fills_rev,
                };
                let chart_sig = (
                    rev,
                    config.overview_chart_mode as u8,
                    config.portfolio_range as u8,
                    config.portfolio_scope as u8,
                    config.privacy_mode,
                    chart_w.round() as u32,
                    chart_h.round() as u32,
                );
                if addr_changed || card.last_chart_sig != Some(chart_sig) {
                    card.last_chart_sig = Some(chart_sig);
                    if self
                        .last_hover_sig
                        .is_some_and(|(h_slot, _, _, _)| h_slot == slot_idx)
                    {
                        self.last_hover_sig = None;
                        self.last_hover_pos = None;
                    }
                    match config.overview_chart_mode {
                        OverviewChartMode::EquityCurve => {
                            let pa = downsample_card_portfolio(state.portfolio_analytics(
                                config.portfolio_range,
                                config.portfolio_scope,
                            ));
                            let mut built = build_equity_pnl_base(
                                &pa,
                                EquityChartMode::Equity,
                                chart_w,
                                chart_h,
                                time_zone,
                                config.privacy_mode,
                                &theme,
                                lang,
                                &mut self.scratch,
                            );
                            for layer in &mut built.content.layers {
                                if let ui::chart::ChartLayer::Polyline(poly) = layer {
                                    poly.glow = None;
                                }
                            }
                            window.set_chart(card.base_chart, std::mem::take(&mut built.content));
                            card.scene_cache = CardSceneCache::Equity(built, pa);
                        }
                        OverviewChartMode::ActivityTimeline => {
                            let tl = state.execution_timeline(TimelineWindow::H24, now_ms, 24);
                            let mut built = build_timeline_base(
                                tl,
                                TimelineMetric::Notional,
                                chart_w,
                                chart_h,
                                time_zone,
                                config.privacy_mode,
                                &theme,
                                &mut self.scratch,
                            );
                            window.set_chart(card.base_chart, std::mem::take(&mut built.content));
                            card.scene_cache = CardSceneCache::Timeline(built);
                        }
                    }
                }
            }
        }

        let sb_state = (vp_h, content_h, self.scroll_y);
        if (sb_state.0 - self.last_sb_state.0).abs() > 0.25
            || (sb_state.1 - self.last_sb_state.1).abs() > 0.25
            || (sb_state.2 - self.last_sb_state.2).abs() > 0.25
        {
            self.last_sb_state = sb_state;
            self.scrollbar.sync(window, vp_h, content_h, self.scroll_y);
        }
    }
}

fn mount_range_seg(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    active: PortfolioRange,
    actions: Rc<RefCell<Vec<ViewAction>>>,
    dispatcher: Dispatcher,
    lang: &LanguageState,
) -> SegmentedControlHandle {
    let range_opts: Vec<SegmentedOption> = PortfolioRange::ALL
        .iter()
        .map(|r| {
            let lbl = lang.text(r.label_key());
            SegmentedOption::new(lbl.clone(), lbl)
        })
        .collect();
    let range_idx = PortfolioRange::ALL
        .iter()
        .position(|&r| r == active)
        .unwrap_or(1);
    SegmentedControl::new(range_opts, range_idx)
        .size(ui::theme::ControlSize::Xs)
        .mount_with(ctx, parent, move |idx| {
            if let Some(&r) = PortfolioRange::ALL.get(idx) {
                actions.borrow_mut().push(ViewAction::SetPortfolioRange(r));
                dispatcher.wake();
            }
        })
}

fn mount_chart_mode_seg(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    active: OverviewChartMode,
    actions: Rc<RefCell<Vec<ViewAction>>>,
    dispatcher: Dispatcher,
    lang: &LanguageState,
) -> SegmentedControlHandle {
    let mode_opts: Vec<SegmentedOption> = OverviewChartMode::ALL
        .iter()
        .map(|m| {
            let lbl = lang.text(m.label_key());
            SegmentedOption::new(lbl.clone(), lbl)
        })
        .collect();
    let mode_idx = OverviewChartMode::ALL
        .iter()
        .position(|&m| m == active)
        .unwrap_or(0);
    SegmentedControl::new(mode_opts, mode_idx)
        .size(ui::theme::ControlSize::Xs)
        .mount_with(ctx, parent, move |idx| {
            if let Some(&m) = OverviewChartMode::ALL.get(idx) {
                actions
                    .borrow_mut()
                    .push(ViewAction::SetOverviewChartMode(m));
                dispatcher.wake();
            }
        })
}

fn build_sort_options(lang: &LanguageState) -> Vec<SelectOption> {
    WalletSortKey::ALL
        .iter()
        .map(|k| SelectOption::new(lang.text(k.label_key()), lang.text(k.label_key())))
        .collect()
}

fn build_explorer_options(lang: &LanguageState) -> Vec<SelectOption> {
    ExplorerProvider::ALL
        .iter()
        .map(|e| SelectOption::new(lang.text(e.label_key()), lang.text(e.label_key())))
        .collect()
}

fn downsample_card_portfolio(pa: &PortfolioAnalytics) -> PortfolioAnalytics {
    let n = pa.account_value_points.len();
    if n <= CARD_CHART_MAX_POINTS {
        return pa.clone();
    }
    let mut av = Vec::with_capacity(CARD_CHART_MAX_POINTS);
    let mut pnl = Vec::with_capacity(CARD_CHART_MAX_POINTS);
    let last = n - 1;
    let denom = (CARD_CHART_MAX_POINTS - 1) as f64;
    for i in 0..CARD_CHART_MAX_POINTS {
        let idx = ((i as f64 / denom) * last as f64).round() as usize;
        let idx = idx.min(last);
        av.push(pa.account_value_points[idx]);
        if let Some(p) = pa.pnl_points.get(idx) {
            pnl.push(*p);
        }
    }
    PortfolioAnalytics {
        account_value_points: av,
        pnl_points: pnl,
        drawdown_points: Vec::new(),
        period_pnl: pa.period_pnl,
        period_roi_pct: pa.period_roi_pct,
        volume: pa.volume,
        max_drawdown_pct: pa.max_drawdown_pct,
    }
}

fn build_tag_options(tags: &[SmolStr], lang: &LanguageState) -> Vec<SelectOption> {
    let mut opts = Vec::with_capacity(tags.len() + 1);
    let all_lbl = lang.text("widget.hyperliquid_wallet.filter_all_tags");
    opts.push(SelectOption::new(all_lbl.clone(), all_lbl));
    for tag in tags {
        opts.push(SelectOption::new(tag.clone(), tag.clone()));
    }
    opts
}

fn mount_overview_card(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    slot_idx: usize,
    theme: &Theme,
    lang: &LanguageState,
    actions: Rc<RefCell<Vec<ViewAction>>>,
    dispatcher: Dispatcher,
) -> OverviewCardDom {
    let p = theme.palette;
    let sp = theme.spacing;

    let root = ctx.mount_surface(parent, SurfaceRole::SectionCard, ls().display_none());
    let bound_addr: Rc<RefCell<Option<EvmAddress>>> = Rc::new(RefCell::new(None));

    let header_row = ctx.mount_box(
        root,
        row_w(sp.xs.0)
            .align_center()
            .justify_between()
            .flex_shrink(0.0),
        VisualStyle::default(),
    );
    ctx.set_cursor(header_row, Cursor::Pointer);

    let left_hdr = ctx.mount_box(
        header_row,
        row_c(sp.xs.0).flex_grow(1.0).min_width(px(0.0)),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(left_hdr, true);

    let color_dot = ctx.mount_box(
        left_hdr,
        ls().size(px(8.0), px(8.0)).flex_shrink(0.0),
        bg_vis(p.follow_groups[0].dot, theme.radius.pill),
    );
    ctx.window.set_pointer_transparent(color_dot, true);

    let name_node = ctx.mount_text_styled(
        left_hdr,
        SmolStr::new_static(""),
        single_line_ts(
            theme,
            TextRole::SectionTitle,
            p.text_primary,
            TextAlign::Start,
        ),
        ls().flex_shrink(1.0).min_width(px(0.0)),
    );
    ctx.window.set_pointer_transparent(name_node, true);

    let tags_node = ctx.mount_text_styled(
        left_hdr,
        SmolStr::new_static(""),
        single_line_ts(theme, TextRole::Meta, p.text_muted, TextAlign::Start),
        ls().flex_shrink(1.0).min_width(px(0.0)),
    );
    ctx.window.set_pointer_transparent(tags_node, true);

    let status_node = ctx.mount_text_styled(
        header_row,
        SmolStr::new_static(""),
        single_line_ts(theme, TextRole::CompactLabel, p.text_muted, TextAlign::End),
        ls().flex_shrink(0.0),
    );
    ctx.window.set_pointer_transparent(status_node, true);

    let kpi_row = ctx.mount_box(
        root,
        row_w(sp.sm.0).align_center().flex_shrink(0.0),
        VisualStyle::default(),
    );
    ctx.set_cursor(kpi_row, Cursor::Pointer);

    let eq_box = ctx.mount_box(
        kpi_row,
        col_g(1.0)
            .flex_grow(1.3)
            .flex_basis(px(0.0))
            .min_width(px(0.0)),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(eq_box, true);
    ctx.mount_text_styled(
        eq_box,
        lang.text("widget.hyperliquid_wallet.total_equity"),
        single_line_ts(theme, TextRole::Meta, p.text_muted, TextAlign::Start),
        ls().width_percent(1.0),
    );
    let equity_val = ctx.mount_text_styled(
        eq_box,
        SmolStr::new_static("--"),
        single_line_ts(theme, TextRole::Numeric, p.text_primary, TextAlign::Start),
        ls().width_percent(1.0),
    );
    let equity_sub = ctx.mount_text_styled(
        eq_box,
        SmolStr::new_static(""),
        single_line_ts(theme, TextRole::Meta, p.text_muted, TextAlign::Start),
        ls().width_percent(1.0),
    );

    let mk_kpi = |c: &mut UiContext<'_>, key: &str, grow: f32| -> NodeId {
        let b = c.mount_box(
            kpi_row,
            col_g(1.0)
                .flex_grow(grow)
                .flex_basis(px(0.0))
                .min_width(px(0.0)),
            VisualStyle::default(),
        );
        c.window.set_pointer_transparent(b, true);
        c.mount_text_styled(
            b,
            lang.text(key),
            single_line_ts(theme, TextRole::Meta, p.text_muted, TextAlign::Start),
            ls().width_percent(1.0),
        );
        c.mount_text_styled(
            b,
            SmolStr::new_static("--"),
            single_line_ts(
                theme,
                TextRole::NumericCompact,
                p.text_primary,
                TextAlign::Start,
            ),
            ls().width_percent(1.0),
        )
    };

    let upnl_val = mk_kpi(ctx, "widget.hyperliquid_wallet.unrealized_pnl", 1.0);
    let period_pnl_val = mk_kpi(ctx, "widget.hyperliquid_wallet.period_pnl", 1.1);
    let margin_val = mk_kpi(ctx, "widget.hyperliquid_wallet.margin_usage", 0.8);
    let lev_val = mk_kpi(ctx, "widget.hyperliquid_wallet.effective_leverage", 0.8);

    let ls_box = ctx.mount_box(
        kpi_row,
        col_g(3.0)
            .flex_grow(0.9)
            .flex_basis(px(0.0))
            .min_width(px(0.0)),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(ls_box, true);
    ctx.mount_text_styled(
        ls_box,
        lang.text("widget.hyperliquid_wallet.long_short_ratio"),
        single_line_ts(theme, TextRole::Meta, p.text_muted, TextAlign::Start),
        ls().width_percent(1.0),
    );
    let ls_bar = GpuRatioBar::mount(ctx, ls_box, 4.0);

    let chart_box = ctx.mount_box(
        root,
        ls().width_percent(1.0)
            .height(px(CARD_CHART_HEIGHT_PX))
            .flex_shrink(0.0)
            .relative()
            .overflow_hidden(),
        VisualStyle::default(),
    );
    ctx.set_cursor(chart_box, Cursor::Crosshair);

    let base_chart = ctx.mount_chart(chart_box, ChartContent::default(), ls().fill());
    ctx.set_local_layer(base_chart, LocalLayer::Base);
    ctx.window.set_pointer_transparent(base_chart, true);

    let hover_chart = ctx.mount_chart(
        chart_box,
        ChartContent::default(),
        ls().absolute().inset_all(px(0.0)),
    );
    ctx.set_local_layer(hover_chart, LocalLayer::Overlay);
    ctx.window.set_pointer_transparent(hover_chart, true);

    for click_target in [header_row, kpi_row] {
        let ba = Rc::clone(&bound_addr);
        let q = Rc::clone(&actions);
        let w = dispatcher.clone();
        ctx.window
            .on_event(click_target, EventPhase::Target, move |ev, _| {
                if matches!(
                    ev.event,
                    RoutedEvent::PointerDown {
                        button: PointerButton::Primary,
                        ..
                    }
                ) {
                    if let Some(addr) = *ba.borrow() {
                        q.borrow_mut().push(ViewAction::SelectWallet(addr));
                        w.wake();
                    }
                    Propagation::Stop
                } else {
                    Propagation::Continue
                }
            });
    }

    let q_hv = Rc::clone(&actions);
    let w_hv = dispatcher;
    ctx.window
        .on_event(chart_box, EventPhase::Target, move |ev, _| match ev.event {
            RoutedEvent::PointerMove { position, .. } => {
                q_hv.borrow_mut().push(ViewAction::OverviewChartHover {
                    slot: slot_idx,
                    position,
                });
                w_hv.wake();
                Propagation::Continue
            }
            RoutedEvent::PointerLeave => {
                q_hv.borrow_mut()
                    .push(ViewAction::OverviewChartLeave(slot_idx));
                w_hv.wake();
                Propagation::Continue
            }
            _ => Propagation::Continue,
        });

    OverviewCardDom {
        root,
        color_dot,
        name_node,
        tags_node,
        status_node,
        equity_val,
        equity_sub,
        upnl_val,
        period_pnl_val,
        margin_val,
        lev_val,
        ls_bar,
        chart_box,
        base_chart,
        hover_chart,
        bound_addr,
        active: false,
        in_view: false,
        has_opacity_motion: false,
        data_stale: false,
        last_dot_color: p.follow_groups[0].dot,
        last_name: (SmolStr::new_static(""), p.text_primary),
        last_tags: (SmolStr::new_static(""), p.text_muted),
        last_status: (SmolStr::new_static(""), p.text_muted),
        last_equity: (SmolStr::new_static(""), p.text_primary),
        last_equity_sub: (SmolStr::new_static(""), p.text_muted),
        last_upnl: (SmolStr::new_static(""), p.text_primary),
        last_period_pnl: (SmolStr::new_static(""), p.text_primary),
        last_margin: (SmolStr::new_static(""), p.text_primary),
        last_lev: (SmolStr::new_static(""), p.text_primary),
        last_raw_tags: Vec::new(),
        last_exp_sig: None,
        last_pa_sig: None,
        last_chart_sig: None,
        scene_cache: CardSceneCache::None,
    }
}

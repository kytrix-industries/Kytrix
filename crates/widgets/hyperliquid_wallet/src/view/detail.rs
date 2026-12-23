use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use data_core::{address::EvmAddress, decimal::Decimal};
use i18n::t;
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    app::Window,
    color::Color,
    controls::{
        button::{
            Button, ButtonHandle, ButtonTone, SegmentedControl, SegmentedControlHandle,
            SegmentedOption,
        },
        feedback::{Badge, BadgeHandle, BadgeTone},
        input::{SearchInput, SearchInputHandle},
        select::{Select, SelectHandle, SelectOption},
        tabs::{TabBar, TabBarHandle, TabItem},
        toggle::{Switch, SwitchHandle},
    },
    kit::{context::UiContext, icon::IconName},
    math::{LogicalEdges, px},
    runtime::types::Dispatcher,
    style::VisualStyle,
    text::shaper::TextAlign,
    theme::{ControlSize, SurfaceRole, TextRole, Theme},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::{
    charts::EquityChartMode,
    config::{
        ExplorerProvider, HistoryWindow, HyperliquidWalletConfig, PortfolioRange, PortfolioScope,
        SortDirection, clamp_color_index,
    },
    engine::{FastPriceBook, TableKind, TableQuery, TableSortColumn, WalletAccountState},
    format::{DisplayPrecision, PrivacyMask, explorer_address_url, format_clock_time, format_pct},
    view::{
        analytics::AnalyticsView,
        table_pool::{TablePool, TableSyncContext},
        types::{
            DETAIL_KPI_HEIGHT_PX, LayoutMode, LedgerSubTab, OrdersSubTab, PositionsSubTab,
            PrimaryDetailTab, TOOLBAR_HEIGHT_PX, ViewAction, bg_vis, bump_slot_update,
            bump_toolbar_rebuild, col_g, ls, mount_divider_h, row_c, row_w, single_line_ts,
            update_text_diff,
        },
    },
};

pub struct DetailSyncParams<'a> {
    pub config: &'a HyperliquidWalletConfig,
    pub wallet_addr: EvmAddress,
    pub wallet: &'a mut WalletAccountState,
    pub oracle: &'a FastPriceBook,
    pub tab: PrimaryDetailTab,
    pub pos_sub: PositionsSubTab,
    pub ord_sub: OrdersSubTab,
    pub led_sub: LedgerSubTab,
    pub eq_mode: EquityChartMode,
    pub query: &'a TableQuery,
    pub table_indices: &'a [usize],
    pub sort_col: TableSortColumn,
    pub sort_dir: SortDirection,
    pub table_scroll_y: f32,
    pub available_dexes: &'a [SmolStr],
    pub mode: LayoutMode,
    pub lang: &'a LanguageState,
    pub time_zone: UtcOffset,
    pub now_ms: i64,
    pub precision: &'a DisplayPrecision,
    pub explorer: ExplorerProvider,
}

pub struct DetailView {
    root: NodeId,
    back_btn: ButtonHandle,
    wallet_select: SelectHandle,
    wallets_cb_state: Rc<RefCell<Vec<EvmAddress>>>,
    color_dot: NodeId,
    name_node: NodeId,
    status_badge: BadgeHandle,
    kpi_eq_lbl: NodeId,
    kpi_eq_val: NodeId,
    kpi_eq_sub: NodeId,
    kpi_upnl_lbl: NodeId,
    kpi_upnl_val: NodeId,
    kpi_margin_lbl: NodeId,
    kpi_margin_val: NodeId,
    kpi_margin_sub: NodeId,
    kpi_withdraw_box: NodeId,
    kpi_withdraw_lbl: NodeId,
    kpi_withdraw_val: NodeId,
    kpi_net_box: NodeId,
    kpi_net_lbl: NodeId,
    kpi_net_val: NodeId,
    copy_btn: ButtonHandle,
    explorer_btn: ButtonHandle,
    refresh_btn: ButtonHandle,
    edit_btn: ButtonHandle,
    privacy_btn: ButtonHandle,
    bound_addr_ref: Rc<RefCell<Option<EvmAddress>>>,
    explorer_ref: Rc<Cell<ExplorerProvider>>,

    tab_host: NodeId,
    tab_bar: TabBarHandle,
    range_seg_host: NodeId,
    range_seg: SegmentedControlHandle,
    scope_seg_host: NodeId,
    scope_seg: SegmentedControlHandle,
    pos_seg_host: NodeId,
    pos_seg: SegmentedControlHandle,
    ord_seg_host: NodeId,
    ord_seg: SegmentedControlHandle,
    led_seg_host: NodeId,
    led_seg: SegmentedControlHandle,
    history_select: SelectHandle,
    dex_select: SelectHandle,
    dexes_cb_state: Rc<RefCell<Vec<SmolStr>>>,
    hide_dust_host: NodeId,
    hide_dust_switch: SwitchHandle,
    hide_dust_cb_state: Rc<Cell<bool>>,
    coin_search: SearchInputHandle,
    bucket_chip: NodeId,
    clear_bucket_btn: ButtonHandle,

    analytics: AnalyticsView,
    table: TablePool,
    visible: bool,

    last_mode: Option<LayoutMode>,
    last_locale: Option<i18n::locale::Locale>,
    last_tab_sig: Option<(PrimaryDetailTab, PositionsSubTab, OrdersSubTab, bool)>,
    last_wallet_sig: Vec<(EvmAddress, SmolStr)>,
    last_dex_sig: Vec<SmolStr>,
    last_dot_color: Color,
    last_name: (SmolStr, Color),
    last_status: Option<u8>,
    last_eq: (SmolStr, Color),
    last_eq_sub: (SmolStr, Color),
    last_upnl: (SmolStr, Color),
    last_margin: (SmolStr, Color),
    last_margin_sub: (SmolStr, Color),
    last_withdraw: (SmolStr, Color),
    last_net: (SmolStr, Color),
    last_bucket_txt: SmolStr,
    last_privacy: Option<bool>,
    last_explorer: Option<ExplorerProvider>,
    last_kpi_sig: Option<(EvmAddress, u64, u64, u64, bool, i18n::locale::Locale)>,
}

impl DetailView {
    pub fn mount(
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        config: &HyperliquidWalletConfig,
        actions: Rc<RefCell<Vec<ViewAction>>>,
        dispatcher: Dispatcher,
        lang: &LanguageState,
    ) -> Self {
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

        let bound_addr_ref: Rc<RefCell<Option<EvmAddress>>> = Rc::new(RefCell::new(None));
        let explorer_ref = Rc::new(Cell::new(config.explorer));

        let kpi_bar = ctx.mount_surface(
            root,
            SurfaceRole::SectionCard,
            row_w(sp.sm.0)
                .height(px(DETAIL_KPI_HEIGHT_PX))
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(sp.md, sp.xs))
                .align_center()
                .overflow_hidden(),
        );

        let q = Rc::clone(&actions);
        let d = dispatcher.clone();
        let back_btn = Button::new(lang.text("widget.hyperliquid_wallet.back"))
            .leading_icon(IconName::ArrowLeft)
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Xs)
            .mount_with(ctx, kpi_bar, move || {
                q.borrow_mut().push(ViewAction::BackFromDetail);
                d.wake();
            });

        let initial_wallets: Vec<EvmAddress> = config.wallets.iter().map(|w| w.address).collect();
        let wallets_cb_state = Rc::new(RefCell::new(initial_wallets));
        let w_cb = Rc::clone(&wallets_cb_state);
        let q = Rc::clone(&actions);
        let d = dispatcher.clone();
        let wallet_select = Select::new(build_wallet_options(config), Some(0))
            .size(ControlSize::Xs)
            .width(px(110.0))
            .mount_with(ctx, kpi_bar, move |idx| {
                if let Some(&addr) = w_cb.borrow().get(idx) {
                    q.borrow_mut().push(ViewAction::SelectWallet(addr));
                    d.wake();
                }
            });

        let id_box = ctx.mount_box(
            kpi_bar,
            row_c(sp.xs.0).flex_shrink(1.0).min_width(px(0.0)),
            VisualStyle::default(),
        );
        let color_dot = ctx.mount_box(
            id_box,
            ls().size(px(8.0), px(8.0)).flex_shrink(0.0),
            bg_vis(p.follow_groups[0].dot, theme.radius.pill),
        );
        let name_node = ctx.mount_text_styled(
            id_box,
            SmolStr::new_static("--"),
            single_line_ts(
                &theme,
                TextRole::PanelTitle,
                p.text_primary,
                TextAlign::Start,
            ),
            ls().flex_shrink(1.0).min_width(px(0.0)),
        );
        let status_badge = Badge::new(lang.text("widget.hyperliquid_wallet.status_live"))
            .tone(BadgeTone::Success)
            .mount(ctx, id_box);

        let mk_kpi = |c: &mut UiContext<'_>, key: &str, grow: f32| -> (NodeId, NodeId, NodeId) {
            let b = c.mount_box(
                kpi_bar,
                col_g(1.0)
                    .flex_grow(grow)
                    .flex_basis(px(0.0))
                    .min_width(px(0.0))
                    .overflow_hidden(),
                VisualStyle::default(),
            );
            let l = c.mount_text_styled(
                b,
                lang.text(key),
                single_line_ts(&theme, TextRole::Meta, p.text_muted, TextAlign::Start),
                ls().width_percent(1.0),
            );
            let v = c.mount_text_styled(
                b,
                SmolStr::new_static("--"),
                single_line_ts(
                    &theme,
                    TextRole::NumericCompact,
                    p.text_primary,
                    TextAlign::Start,
                ),
                ls().width_percent(1.0),
            );
            (b, l, v)
        };

        let mk_kpi_pair =
            |c: &mut UiContext<'_>, key: &str, grow: f32| -> (NodeId, NodeId, NodeId) {
                let b = c.mount_box(
                    kpi_bar,
                    col_g(1.0)
                        .flex_grow(grow)
                        .flex_basis(px(0.0))
                        .min_width(px(0.0))
                        .overflow_hidden(),
                    VisualStyle::default(),
                );
                let l = c.mount_text_styled(
                    b,
                    lang.text(key),
                    single_line_ts(&theme, TextRole::Meta, p.text_muted, TextAlign::Start),
                    ls().width_percent(1.0),
                );
                let val_row = c.mount_box(
                    b,
                    row_c(4.0)
                        .width_percent(1.0)
                        .min_width(px(0.0))
                        .overflow_hidden(),
                    VisualStyle::default(),
                );
                let v = c.mount_text_styled(
                    val_row,
                    SmolStr::new_static("--"),
                    single_line_ts(
                        &theme,
                        TextRole::NumericCompact,
                        p.text_primary,
                        TextAlign::Start,
                    ),
                    ls().flex_shrink(1.0).min_width(px(0.0)),
                );
                let sub = c.mount_text_styled(
                    val_row,
                    SmolStr::new_static(""),
                    single_line_ts(&theme, TextRole::Meta, p.text_muted, TextAlign::Start),
                    ls().flex_shrink(1.0).min_width(px(0.0)),
                );
                (l, v, sub)
            };

        let (kpi_eq_lbl, kpi_eq_val, kpi_eq_sub) =
            mk_kpi_pair(ctx, "widget.hyperliquid_wallet.total_equity", 1.45);
        let (_, kpi_upnl_lbl, kpi_upnl_val) =
            mk_kpi(ctx, "widget.hyperliquid_wallet.unrealized_pnl", 0.95);
        let (kpi_margin_lbl, kpi_margin_val, kpi_margin_sub) =
            mk_kpi_pair(ctx, "widget.hyperliquid_wallet.margin_usage", 1.25);
        let (kpi_withdraw_box, kpi_withdraw_lbl, kpi_withdraw_val) =
            mk_kpi(ctx, "widget.hyperliquid_wallet.withdrawable", 0.85);
        let (kpi_net_box, kpi_net_lbl, kpi_net_val) =
            mk_kpi(ctx, "widget.hyperliquid_wallet.net_exposure", 0.85);

        let actions_row = ctx.mount_box(
            kpi_bar,
            row_c(sp.xxs.0).flex_shrink(0.0),
            VisualStyle::default(),
        );

        let addr_copy = Rc::clone(&bound_addr_ref);
        let q = Rc::clone(&actions);
        let d = dispatcher.clone();
        let copy_btn = Button::icon(
            IconName::Copy,
            lang.text("widget.hyperliquid_wallet.copy_address"),
        )
        .tone(ButtonTone::Ghost)
        .size(ControlSize::Xs)
        .mount_with(ctx, actions_row, move || {
            if let Some(addr) = *addr_copy.borrow() {
                q.borrow_mut().push(ViewAction::CopyText(addr.to_hex()));
                d.wake();
            }
        });

        let addr_exp = Rc::clone(&bound_addr_ref);
        let exp_cb = Rc::clone(&explorer_ref);
        let q = Rc::clone(&actions);
        let d = dispatcher.clone();
        let explorer_label = t!(
            lang.translate(),
            "widget.hyperliquid_wallet.open_in_explorer",
            explorer = lang.text(config.explorer.label_key())
        );
        let explorer_btn = Button::icon(IconName::ExternalLink, explorer_label)
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Xs)
            .mount_with(ctx, actions_row, move || {
                if let Some(addr) = *addr_exp.borrow() {
                    q.borrow_mut()
                        .push(ViewAction::OpenUrl(explorer_address_url(
                            exp_cb.get(),
                            addr,
                        )));
                    d.wake();
                }
            });

        let addr_ref = Rc::clone(&bound_addr_ref);
        let q = Rc::clone(&actions);
        let d = dispatcher.clone();
        let refresh_btn = Button::icon(
            IconName::Refresh,
            lang.text("widget.hyperliquid_wallet.refresh"),
        )
        .tone(ButtonTone::Ghost)
        .size(ControlSize::Xs)
        .mount_with(ctx, actions_row, move || {
            if let Some(addr) = *addr_ref.borrow() {
                q.borrow_mut().push(ViewAction::RefreshWallet(addr));
                d.wake();
            }
        });

        let addr_edit = Rc::clone(&bound_addr_ref);
        let q = Rc::clone(&actions);
        let d = dispatcher.clone();
        let edit_btn = Button::icon(
            IconName::PencilSimpleLine,
            lang.text("widget.hyperliquid_wallet.edit_wallet"),
        )
        .tone(ButtonTone::Ghost)
        .size(ControlSize::Xs)
        .mount_with(ctx, actions_row, move || {
            if let Some(addr) = *addr_edit.borrow() {
                q.borrow_mut().push(ViewAction::EditWallet(addr));
                d.wake();
            }
        });

        let q = Rc::clone(&actions);
        let d = dispatcher.clone();
        let privacy_btn = Button::icon(
            IconName::Eye,
            lang.text("widget.hyperliquid_wallet.privacy_hide"),
        )
        .tone(ButtonTone::Ghost)
        .size(ControlSize::Xs)
        .mount_with(ctx, actions_row, move || {
            q.borrow_mut().push(ViewAction::TogglePrivacy);
            d.wake();
        });

        mount_divider_h(ctx, root, p.divider);

        let tab_host = ctx.mount_box(
            root,
            row_w(0.0)
                .height(px(32.0))
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(sp.md, px(0.0)))
                .align_center(),
            VisualStyle::default(),
        );
        let tab_bar = mount_detail_tab_bar(
            ctx,
            tab_host,
            PrimaryDetailTab::Analytics,
            Rc::clone(&actions),
            dispatcher.clone(),
            lang,
        );

        mount_divider_h(ctx, root, p.divider);

        let sub_toolbar = ctx.mount_box(
            root,
            row_w(sp.xs.0)
                .min_height(px(TOOLBAR_HEIGHT_PX))
                .flex_shrink(0.0)
                .wrap()
                .padding(LogicalEdges::xy(sp.md, sp.xs))
                .align_center(),
            VisualStyle::default(),
        );

        let range_seg_host =
            ctx.mount_box(sub_toolbar, ls().flex_shrink(0.0), VisualStyle::default());
        let range_seg = mount_range_seg(
            ctx,
            range_seg_host,
            config.portfolio_range,
            Rc::clone(&actions),
            dispatcher.clone(),
            lang,
        );

        let scope_seg_host =
            ctx.mount_box(sub_toolbar, ls().flex_shrink(0.0), VisualStyle::default());
        let scope_seg = mount_scope_seg(
            ctx,
            scope_seg_host,
            config.portfolio_scope,
            Rc::clone(&actions),
            dispatcher.clone(),
            lang,
        );

        let pos_seg_host =
            ctx.mount_box(sub_toolbar, ls().flex_shrink(0.0), VisualStyle::default());
        let pos_seg = mount_pos_seg(
            ctx,
            pos_seg_host,
            PositionsSubTab::Perps,
            Rc::clone(&actions),
            dispatcher.clone(),
            lang,
        );

        let ord_seg_host =
            ctx.mount_box(sub_toolbar, ls().flex_shrink(0.0), VisualStyle::default());
        let ord_seg = mount_ord_seg(
            ctx,
            ord_seg_host,
            OrdersSubTab::Open,
            Rc::clone(&actions),
            dispatcher.clone(),
            lang,
        );

        let led_seg_host =
            ctx.mount_box(sub_toolbar, ls().flex_shrink(0.0), VisualStyle::default());
        let led_seg = mount_led_seg(
            ctx,
            led_seg_host,
            LedgerSubTab::Transfers,
            Rc::clone(&actions),
            dispatcher.clone(),
            lang,
        );

        let hist_idx = HistoryWindow::ALL
            .iter()
            .position(|&h| h == config.history_window)
            .unwrap_or(1);
        let q = Rc::clone(&actions);
        let d = dispatcher.clone();
        let history_select = Select::new(build_history_options(lang), Some(hist_idx))
            .size(ControlSize::Xs)
            .width(px(88.0))
            .mount_with(ctx, sub_toolbar, move |idx| {
                if let Some(&h) = HistoryWindow::ALL.get(idx) {
                    q.borrow_mut().push(ViewAction::SetHistoryWindow(h));
                    d.wake();
                }
            });

        let dexes_cb_state = Rc::new(RefCell::new(Vec::<SmolStr>::new()));
        let d_cb = Rc::clone(&dexes_cb_state);
        let q = Rc::clone(&actions);
        let d = dispatcher.clone();
        let dex_select = Select::new(build_dex_options(&[], lang), Some(0))
            .size(ControlSize::Xs)
            .width(px(108.0))
            .mount_with(ctx, sub_toolbar, move |idx| {
                let dex = if idx == 0 {
                    None
                } else {
                    d_cb.borrow().get(idx - 1).cloned()
                };
                q.borrow_mut().push(ViewAction::SetDexFilter(dex));
                d.wake();
            });

        let hide_dust_cb_state = Rc::new(Cell::new(config.hide_spot_dust));
        let hide_dust_host =
            ctx.mount_box(sub_toolbar, ls().flex_shrink(0.0), VisualStyle::default());
        let hide_dust_switch = mount_hide_dust_switch(
            ctx,
            hide_dust_host,
            config.hide_spot_dust,
            Rc::clone(&hide_dust_cb_state),
            Rc::clone(&actions),
            dispatcher.clone(),
            lang,
        );

        let q_chg = Rc::clone(&actions);
        let d_chg = dispatcher.clone();
        let q_sub = Rc::clone(&actions);
        let d_sub = dispatcher.clone();
        let coin_search = SearchInput::new("")
            .placeholder(lang.text("widget.hyperliquid_wallet.search_coin"))
            .size(ControlSize::Xs)
            .width(px(116.0))
            .mount_with(
                ctx,
                sub_toolbar,
                move |text| {
                    q_chg.borrow_mut().push(ViewAction::SetSearchCoin(text));
                    d_chg.wake();
                },
                move |text| {
                    q_sub.borrow_mut().push(ViewAction::SetSearchCoin(text));
                    d_sub.wake();
                },
            );

        let bucket_chip = ctx.mount_text_styled(
            sub_toolbar,
            SmolStr::new_static(""),
            single_line_ts(&theme, TextRole::Meta, p.accent, TextAlign::Start),
            ls().flex_shrink(0.0),
        );
        let q = Rc::clone(&actions);
        let d = dispatcher.clone();
        let clear_bucket_btn =
            Button::new(lang.text("widget.hyperliquid_wallet.clear_time_filter"))
                .tone(ButtonTone::Ghost)
                .size(ControlSize::Xs)
                .mount_with(ctx, sub_toolbar, move || {
                    q.borrow_mut().push(ViewAction::ClearTimeBucketFilter);
                    d.wake();
                });

        mount_divider_h(ctx, root, p.divider);

        let analytics = AnalyticsView::mount(
            ctx,
            root,
            config,
            Rc::clone(&actions),
            dispatcher.clone(),
            lang,
        );
        let table = TablePool::mount(ctx, root, actions, dispatcher);
        table.set_visible(ctx.window, false);

        Self {
            root,
            back_btn,
            wallet_select,
            wallets_cb_state,
            color_dot,
            name_node,
            status_badge,
            kpi_eq_lbl,
            kpi_eq_val,
            kpi_eq_sub,
            kpi_upnl_lbl,
            kpi_upnl_val,
            kpi_margin_lbl,
            kpi_margin_val,
            kpi_margin_sub,
            kpi_withdraw_box,
            kpi_withdraw_lbl,
            kpi_withdraw_val,
            kpi_net_box,
            kpi_net_lbl,
            kpi_net_val,
            copy_btn,
            explorer_btn,
            refresh_btn,
            edit_btn,
            privacy_btn,
            bound_addr_ref,
            explorer_ref,
            tab_host,
            tab_bar,
            range_seg_host,
            range_seg,
            scope_seg_host,
            scope_seg,
            pos_seg_host,
            pos_seg,
            ord_seg_host,
            ord_seg,
            led_seg_host,
            led_seg,
            history_select,
            dex_select,
            dexes_cb_state,
            hide_dust_host,
            hide_dust_switch,
            hide_dust_cb_state,
            coin_search,
            bucket_chip,
            clear_bucket_btn,
            analytics,
            table,
            visible: true,
            last_mode: None,
            last_locale: Some(lang.current()),
            last_tab_sig: None,
            last_wallet_sig: Vec::new(),
            last_dex_sig: Vec::new(),
            last_dot_color: p.follow_groups[0].dot,
            last_name: (SmolStr::new_static(""), p.text_primary),
            last_status: None,
            last_eq: (SmolStr::new_static(""), p.text_primary),
            last_eq_sub: (SmolStr::new_static(""), p.text_muted),
            last_upnl: (SmolStr::new_static(""), p.text_primary),
            last_margin: (SmolStr::new_static(""), p.text_primary),
            last_margin_sub: (SmolStr::new_static(""), p.text_muted),
            last_withdraw: (SmolStr::new_static(""), p.text_primary),
            last_net: (SmolStr::new_static(""), p.text_primary),
            last_bucket_txt: SmolStr::new_static(""),
            last_privacy: None,
            last_explorer: Some(config.explorer),
            last_kpi_sig: None,
        }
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
            self.analytics.clear_all_hover(window, theme);
            self.table.close_context_menu(window);
        }
    }

    pub fn analytics(&self) -> &AnalyticsView {
        &self.analytics
    }

    pub fn analytics_mut(&mut self) -> &mut AnalyticsView {
        &mut self.analytics
    }

    pub fn table(&self) -> &TablePool {
        &self.table
    }

    pub fn table_mut(&mut self) -> &mut TablePool {
        &mut self.table
    }

    pub fn sync(
        &mut self,
        ctx: &mut UiContext<'_>,
        params: DetailSyncParams<'_>,
        actions: &Rc<RefCell<Vec<ViewAction>>>,
        dispatcher: &Dispatcher,
    ) {
        let theme = ctx.theme.clone();
        let p = theme.palette;
        let locale = params.lang.current();

        *self.bound_addr_ref.borrow_mut() = Some(params.wallet_addr);
        self.explorer_ref.set(params.explorer);

        let locale_changed = self.last_locale != Some(locale);
        if locale_changed || self.last_explorer != Some(params.explorer) {
            self.last_explorer = Some(params.explorer);
            let lbl = t!(
                params.lang.translate(),
                "widget.hyperliquid_wallet.open_in_explorer",
                explorer = params.lang.text(params.explorer.label_key())
            );
            ctx.window.set_a11y_label(self.explorer_btn.root(), lbl);
        }
        let mode_changed = self.last_mode != Some(params.mode);
        let has_bucket = params.query.time_bucket_filter.is_some();
        let tab_sig = (params.tab, params.pos_sub, params.ord_sub, has_bucket);
        let tab_changed = self.last_tab_sig != Some(tab_sig);

        let wallets_changed = self.last_wallet_sig.len() != params.config.wallets.len()
            || self
                .last_wallet_sig
                .iter()
                .zip(params.config.wallets.iter())
                .any(|((pa, pl), w)| {
                    *pa != w.address
                        || *pl
                            != PrivacyMask::wallet_label(
                                w.alias.as_str(),
                                w.address,
                                params.config.privacy_mode,
                            )
                });
        let wallet_idx = params
            .config
            .wallets
            .iter()
            .position(|w| w.address == params.wallet_addr)
            .unwrap_or(0);

        if locale_changed || mode_changed {
            self.last_mode = Some(params.mode);
            bump_toolbar_rebuild();

            let narrow = matches!(params.mode, LayoutMode::CompactNarrow);
            let _ = ctx.window.set_layout_style(
                self.back_btn.root(),
                if narrow {
                    ls().flex_shrink(0.0)
                } else {
                    ls().display_none()
                },
            );
            let _ = ctx.window.set_layout_style(
                self.wallet_select.root(),
                if narrow {
                    ls().flex_shrink(0.0).width(px(110.0))
                } else {
                    ls().display_none()
                },
            );
            let sub_lay = if narrow {
                ls().display_none()
            } else {
                ls().flex_shrink(1.0).min_width(px(0.0))
            };
            let _ = ctx
                .window
                .set_layout_style(self.kpi_eq_sub, sub_lay.clone());
            let _ = ctx.window.set_layout_style(self.kpi_margin_sub, sub_lay);
            let hide_opt = if narrow {
                ls().display_none()
            } else {
                col_g(1.0)
                    .flex_grow(0.85)
                    .flex_basis(px(0.0))
                    .min_width(px(0.0))
                    .overflow_hidden()
            };
            let _ = ctx
                .window
                .set_layout_style(self.kpi_withdraw_box, hide_opt.clone());
            let _ = ctx.window.set_layout_style(self.kpi_net_box, hide_opt);
            let _ = ctx.window.set_layout_style(
                self.copy_btn.root(),
                if narrow {
                    ls().display_none()
                } else {
                    ls().flex_shrink(0.0)
                },
            );
            let _ = ctx.window.set_layout_style(
                self.explorer_btn.root(),
                if narrow {
                    ls().display_none()
                } else {
                    ls().flex_shrink(0.0)
                },
            );
        }

        if locale_changed {
            self.last_locale = Some(locale);
            self.back_btn.set_label(
                ctx.window,
                params.lang.text("widget.hyperliquid_wallet.back"),
            );
            ctx.window.set_text_paint_only(
                self.kpi_eq_lbl,
                params.lang.text("widget.hyperliquid_wallet.total_equity"),
            );
            ctx.window.set_text_paint_only(
                self.kpi_upnl_lbl,
                params.lang.text("widget.hyperliquid_wallet.unrealized_pnl"),
            );
            ctx.window.set_text_paint_only(
                self.kpi_margin_lbl,
                params.lang.text("widget.hyperliquid_wallet.margin_usage"),
            );
            ctx.window.set_text_paint_only(
                self.kpi_withdraw_lbl,
                params.lang.text("widget.hyperliquid_wallet.withdrawable"),
            );
            ctx.window.set_text_paint_only(
                self.kpi_net_lbl,
                params.lang.text("widget.hyperliquid_wallet.net_exposure"),
            );
            ctx.window.set_a11y_label(
                self.copy_btn.root(),
                params.lang.text("widget.hyperliquid_wallet.copy_address"),
            );
            ctx.window.set_a11y_label(
                self.refresh_btn.root(),
                params.lang.text("widget.hyperliquid_wallet.refresh"),
            );
            ctx.window.set_a11y_label(
                self.edit_btn.root(),
                params.lang.text("widget.hyperliquid_wallet.edit_wallet"),
            );
            self.clear_bucket_btn.set_label(
                ctx.window,
                params
                    .lang
                    .text("widget.hyperliquid_wallet.clear_time_filter"),
            );
            let hist_idx = HistoryWindow::ALL
                .iter()
                .position(|&h| h == params.config.history_window)
                .unwrap_or(1);
            self.history_select.set_options(
                ctx.window,
                build_history_options(params.lang),
                Some(hist_idx),
                &theme,
            );
            ctx.window.clear_children(self.tab_host);
            self.tab_bar = mount_detail_tab_bar(
                ctx,
                self.tab_host,
                params.tab,
                Rc::clone(actions),
                dispatcher.clone(),
                params.lang,
            );
            ctx.window.clear_children(self.range_seg_host);
            self.range_seg = mount_range_seg(
                ctx,
                self.range_seg_host,
                params.config.portfolio_range,
                Rc::clone(actions),
                dispatcher.clone(),
                params.lang,
            );
            ctx.window.clear_children(self.scope_seg_host);
            self.scope_seg = mount_scope_seg(
                ctx,
                self.scope_seg_host,
                params.config.portfolio_scope,
                Rc::clone(actions),
                dispatcher.clone(),
                params.lang,
            );
            ctx.window.clear_children(self.pos_seg_host);
            self.pos_seg = mount_pos_seg(
                ctx,
                self.pos_seg_host,
                params.pos_sub,
                Rc::clone(actions),
                dispatcher.clone(),
                params.lang,
            );
            ctx.window.clear_children(self.ord_seg_host);
            self.ord_seg = mount_ord_seg(
                ctx,
                self.ord_seg_host,
                params.ord_sub,
                Rc::clone(actions),
                dispatcher.clone(),
                params.lang,
            );
            ctx.window.clear_children(self.led_seg_host);
            self.led_seg = mount_led_seg(
                ctx,
                self.led_seg_host,
                params.led_sub,
                Rc::clone(actions),
                dispatcher.clone(),
                params.lang,
            );
            ctx.window.clear_children(self.hide_dust_host);
            self.hide_dust_switch = mount_hide_dust_switch(
                ctx,
                self.hide_dust_host,
                params.config.hide_spot_dust,
                Rc::clone(&self.hide_dust_cb_state),
                Rc::clone(actions),
                dispatcher.clone(),
                params.lang,
            );
        }

        if tab_changed || locale_changed {
            self.last_tab_sig = Some(tab_sig);
            let _ = ctx.window.set_layout_style(
                self.range_seg_host,
                vis_ctrl(matches!(params.tab, PrimaryDetailTab::Analytics)),
            );
            let _ = ctx.window.set_layout_style(
                self.scope_seg_host,
                vis_ctrl(matches!(params.tab, PrimaryDetailTab::Analytics)),
            );
            let _ = ctx.window.set_layout_style(
                self.pos_seg_host,
                vis_ctrl(matches!(params.tab, PrimaryDetailTab::Positions)),
            );
            let _ = ctx.window.set_layout_style(
                self.ord_seg_host,
                vis_ctrl(matches!(params.tab, PrimaryDetailTab::Orders)),
            );
            let _ = ctx.window.set_layout_style(
                self.led_seg_host,
                vis_ctrl(matches!(params.tab, PrimaryDetailTab::Ledger)),
            );
            let show_hist = matches!(
                params.tab,
                PrimaryDetailTab::Analytics | PrimaryDetailTab::Fills | PrimaryDetailTab::Ledger
            );
            let _ = ctx.window.set_layout_style(
                self.history_select.root(),
                if show_hist {
                    ls().flex_shrink(0.0).width(px(88.0))
                } else {
                    ls().display_none()
                },
            );
            let show_dex = matches!(params.tab, PrimaryDetailTab::Positions)
                && matches!(params.pos_sub, PositionsSubTab::Perps);
            let _ = ctx.window.set_layout_style(
                self.dex_select.root(),
                if show_dex {
                    ls().flex_shrink(0.0).width(px(108.0))
                } else {
                    ls().display_none()
                },
            );
            let show_dust = matches!(params.tab, PrimaryDetailTab::Positions)
                && matches!(params.pos_sub, PositionsSubTab::Spot);
            let _ = ctx
                .window
                .set_layout_style(self.hide_dust_host, vis_ctrl(show_dust));
            let show_search = !matches!(params.tab, PrimaryDetailTab::Analytics);
            let _ = ctx.window.set_layout_style(
                self.coin_search.root(),
                if show_search {
                    ls().flex_shrink(0.0).width(px(116.0))
                } else {
                    ls().display_none()
                },
            );
            let show_bucket = matches!(params.tab, PrimaryDetailTab::Fills) && has_bucket;
            let _ = ctx
                .window
                .set_layout_style(self.bucket_chip, vis_ctrl(show_bucket));
            let _ = ctx
                .window
                .set_layout_style(self.clear_bucket_btn.root(), vis_ctrl(show_bucket));

            let is_analytics = matches!(params.tab, PrimaryDetailTab::Analytics);
            self.analytics.set_visible(ctx.window, &theme, is_analytics);
            self.table.set_visible(ctx.window, !is_analytics);
        }

        if locale_changed || wallets_changed {
            let wallet_sig: Vec<(EvmAddress, SmolStr)> = params
                .config
                .wallets
                .iter()
                .map(|w| {
                    (
                        w.address,
                        PrivacyMask::wallet_label(
                            w.alias.as_str(),
                            w.address,
                            params.config.privacy_mode,
                        ),
                    )
                })
                .collect();
            *self.wallets_cb_state.borrow_mut() = wallet_sig.iter().map(|(a, _)| *a).collect();
            self.last_wallet_sig = wallet_sig;
            self.wallet_select.set_options(
                ctx.window,
                build_wallet_options(params.config),
                Some(wallet_idx),
                &theme,
            );
        } else {
            self.wallet_select
                .set_selected(ctx.window, Some(wallet_idx), &theme);
        }

        let show_dex = matches!(params.tab, PrimaryDetailTab::Positions)
            && matches!(params.pos_sub, PositionsSubTab::Perps);
        if show_dex {
            let dex_idx = params
                .query
                .dex_filter
                .as_ref()
                .and_then(|d| params.available_dexes.iter().position(|x| x == d))
                .map_or(0, |i| i + 1);
            if locale_changed || self.last_dex_sig.as_slice() != params.available_dexes {
                self.last_dex_sig.clear();
                self.last_dex_sig.extend_from_slice(params.available_dexes);
                *self.dexes_cb_state.borrow_mut() = self.last_dex_sig.clone();
                self.dex_select.set_options(
                    ctx.window,
                    build_dex_options(&self.last_dex_sig, params.lang),
                    Some(dex_idx),
                    &theme,
                );
            } else {
                self.dex_select
                    .set_selected(ctx.window, Some(dex_idx), &theme);
            }
        }

        self.tab_bar
            .set_active(ctx.window, params.tab.index(), &theme);
        let range_idx = PortfolioRange::ALL
            .iter()
            .position(|&r| r == params.config.portfolio_range)
            .unwrap_or(1);
        self.range_seg.set_selected(ctx.window, range_idx, &theme);
        let scope_idx = PortfolioScope::ALL
            .iter()
            .position(|&s| s == params.config.portfolio_scope)
            .unwrap_or(0);
        self.scope_seg.set_selected(ctx.window, scope_idx, &theme);
        self.pos_seg
            .set_selected(ctx.window, params.pos_sub.index(), &theme);
        self.ord_seg
            .set_selected(ctx.window, params.ord_sub.index(), &theme);
        self.led_seg
            .set_selected(ctx.window, params.led_sub.index(), &theme);
        let hist_idx = HistoryWindow::ALL
            .iter()
            .position(|&h| h == params.config.history_window)
            .unwrap_or(1);
        self.history_select
            .set_selected(ctx.window, Some(hist_idx), &theme);
        self.hide_dust_cb_state.set(params.config.hide_spot_dust);
        self.hide_dust_switch
            .set_checked(ctx.window, params.config.hide_spot_dust, &theme);

        if locale_changed || self.last_privacy != Some(params.config.privacy_mode) {
            self.last_privacy = Some(params.config.privacy_mode);
            self.privacy_btn.set_icon(
                ctx.window,
                if params.config.privacy_mode {
                    IconName::EyeOff
                } else {
                    IconName::Eye
                },
                &theme,
            );
            self.privacy_btn
                .set_active(ctx.window, params.config.privacy_mode, &theme);
            ctx.window.set_a11y_label(
                self.privacy_btn.root(),
                params.lang.text(if params.config.privacy_mode {
                    "widget.hyperliquid_wallet.privacy_show"
                } else {
                    "widget.hyperliquid_wallet.privacy_hide"
                }),
            );
        }
        if self.coin_search.value(ctx.window).as_str() != params.query.search_coin.as_str() {
            self.coin_search
                .set_value(ctx.window, params.query.search_coin.as_str(), false);
        }

        let bucket_txt = match params.query.time_bucket_filter {
            Some((start_ms, end_ms)) => {
                let tr = params.lang.translate();
                let s = format_clock_time(start_ms, params.time_zone);
                let e = format_clock_time(end_ms, params.time_zone);
                t!(
                    tr,
                    "widget.hyperliquid_wallet.timeline_bucket_filtered",
                    range = format_smolstr!("{s}..{e}")
                )
            }
            None => SmolStr::new_static(""),
        };
        if self.last_bucket_txt != bucket_txt {
            self.last_bucket_txt = bucket_txt.clone();
            ctx.window.set_text_paint_only(self.bucket_chip, bucket_txt);
        }

        let entry = params.config.entry(params.wallet_addr);
        let color_idx = entry.map_or(0, |e| clamp_color_index(e.color_index));
        let dot_col = p.follow_groups[color_idx as usize].dot;
        if self.last_dot_color != dot_col {
            self.last_dot_color = dot_col;
            let _ = ctx
                .window
                .set_visual_style(self.color_dot, bg_vis(dot_col, theme.radius.pill));
        }

        let alias = entry.map_or("", |e| e.alias.as_str());
        let name_txt =
            PrivacyMask::wallet_label(alias, params.wallet_addr, params.config.privacy_mode);
        let _ = update_text_diff(
            ctx.window,
            self.name_node,
            &mut self.last_name,
            name_txt,
            p.text_primary,
        );

        let st_code = if params.wallet.error.is_some() {
            2u8
        } else if params.wallet.degraded {
            1u8
        } else {
            0u8
        };
        if locale_changed || self.last_status != Some(st_code) {
            self.last_status = Some(st_code);
            let (st_lbl, st_tone) = match st_code {
                2 => (
                    params
                        .lang
                        .text("widget.hyperliquid_wallet.status_degraded"),
                    BadgeTone::Danger,
                ),
                1 => (
                    params
                        .lang
                        .text("widget.hyperliquid_wallet.status_reconnecting"),
                    BadgeTone::Warning,
                ),
                _ => (
                    params.lang.text("widget.hyperliquid_wallet.status_live"),
                    BadgeTone::Success,
                ),
            };
            self.status_badge
                .set_content(ctx.window, st_lbl, st_tone, &theme);
        }

        let kpi_sig = (
            params.wallet_addr,
            params.wallet.core_rev,
            params.wallet.vaults_rev,
            params.wallet.price_rev,
            params.config.privacy_mode,
            locale,
        );
        if self.last_kpi_sig != Some(kpi_sig) {
            self.last_kpi_sig = Some(kpi_sig);
            let exp = params.wallet.exposure(params.oracle);
            let eq_s = PrivacyMask::compact_usd(exp.total_equity, params.config.privacy_mode);
            let eq_sub_s = format_smolstr!(
                "P {} · S {} · V {}",
                PrivacyMask::compact_usd(exp.live_perp_equity, params.config.privacy_mode),
                PrivacyMask::compact_usd(exp.live_spot_value, params.config.privacy_mode),
                PrivacyMask::compact_usd(exp.total_vault_equity, params.config.privacy_mode),
            );
            let up_s = PrivacyMask::signed_compact_usd(exp.perp_upnl, params.config.privacy_mode);
            let up_c = if exp.perp_upnl.is_zero() {
                p.text_primary
            } else {
                theme.market_color(exp.perp_upnl > Decimal::ZERO)
            };
            let m_s = format_pct(exp.margin_usage_pct);
            let m_c = if exp.risk_score >= 80 {
                p.danger
            } else if exp.risk_score >= 50 {
                p.warning
            } else {
                p.text_primary
            };
            let risk_lbl = if exp.risk_score >= 80 {
                params
                    .lang
                    .text("widget.hyperliquid_wallet.margin_risk_high")
            } else if exp.risk_score >= 50 {
                params
                    .lang
                    .text("widget.hyperliquid_wallet.margin_risk_medium")
            } else {
                params
                    .lang
                    .text("widget.hyperliquid_wallet.margin_risk_low")
            };
            let m_sub_s = format_smolstr!(
                "{} {} · {}",
                params.lang.text("widget.hyperliquid_wallet.maint_margin"),
                format_pct(exp.maint_ratio_pct),
                risk_lbl
            );
            let m_sub_c = if exp.risk_score >= 80 {
                p.danger
            } else if exp.risk_score >= 50 {
                p.warning
            } else {
                p.text_muted
            };
            let w_s = PrivacyMask::compact_usd(exp.withdrawable, params.config.privacy_mode);
            let net_s =
                PrivacyMask::signed_compact_usd(exp.net_exposure, params.config.privacy_mode);
            let net_c = if exp.net_exposure.is_zero() {
                p.text_primary
            } else {
                theme.market_color(exp.net_exposure > Decimal::ZERO)
            };

            let mut changed = false;
            changed |= update_text_diff(
                ctx.window,
                self.kpi_eq_val,
                &mut self.last_eq,
                eq_s,
                p.text_primary,
            );
            changed |= update_text_diff(
                ctx.window,
                self.kpi_eq_sub,
                &mut self.last_eq_sub,
                eq_sub_s,
                p.text_muted,
            );
            changed |= update_text_diff(
                ctx.window,
                self.kpi_upnl_val,
                &mut self.last_upnl,
                up_s,
                up_c,
            );
            changed |= update_text_diff(
                ctx.window,
                self.kpi_margin_val,
                &mut self.last_margin,
                m_s,
                m_c,
            );
            changed |= update_text_diff(
                ctx.window,
                self.kpi_margin_sub,
                &mut self.last_margin_sub,
                m_sub_s,
                m_sub_c,
            );
            changed |= update_text_diff(
                ctx.window,
                self.kpi_withdraw_val,
                &mut self.last_withdraw,
                w_s,
                p.text_primary,
            );
            changed |= update_text_diff(
                ctx.window,
                self.kpi_net_val,
                &mut self.last_net,
                net_s,
                net_c,
            );
            if changed {
                bump_slot_update();
            }
        }

        match params.tab {
            PrimaryDetailTab::Analytics => {
                self.analytics.sync(
                    ctx,
                    params.wallet,
                    params.oracle,
                    params.config,
                    params.eq_mode,
                    params.now_ms,
                    params.mode,
                    params.time_zone,
                    params.lang,
                );
            }
            _ => {
                let kind =
                    detail_table_kind(params.tab, params.pos_sub, params.ord_sub, params.led_sub);
                let sync = TableSyncContext {
                    theme: &theme,
                    lang: params.lang,
                    time_zone: params.time_zone,
                    now_ms: params.now_ms,
                    precision: params.precision,
                    privacy_mode: params.config.privacy_mode,
                    explorer: params.explorer,
                    kind,
                    mode: params.mode,
                    sort_col: params.sort_col,
                    sort_dir: params.sort_dir,
                    scroll_y: params.table_scroll_y,
                };
                self.table.sync_wallet_table(
                    ctx,
                    &sync,
                    params.wallet,
                    params.oracle,
                    params.query,
                    params.table_indices,
                );
            }
        }
    }
}

pub fn detail_table_kind(
    tab: PrimaryDetailTab,
    pos_sub: PositionsSubTab,
    ord_sub: OrdersSubTab,
    led_sub: LedgerSubTab,
) -> TableKind {
    match tab {
        PrimaryDetailTab::Analytics | PrimaryDetailTab::Positions => match pos_sub {
            PositionsSubTab::Perps => TableKind::PerpPositions,
            PositionsSubTab::Spot => TableKind::SpotBalances,
            PositionsSubTab::Vaults => TableKind::VaultEquities,
        },
        PrimaryDetailTab::Orders => match ord_sub {
            OrdersSubTab::Open => TableKind::OpenOrders,
            OrdersSubTab::Historical => TableKind::HistoricalOrders,
            OrdersSubTab::Twap => TableKind::TwapFills,
        },
        PrimaryDetailTab::Fills => TableKind::Fills,
        PrimaryDetailTab::Ledger => match led_sub {
            LedgerSubTab::Transfers => TableKind::LedgerTransfers,
            LedgerSubTab::Funding => TableKind::FundingHistory,
        },
    }
}

fn vis_ctrl(show: bool) -> ui::style::LayoutStyle {
    if show {
        ls().flex_shrink(0.0)
    } else {
        ls().display_none()
    }
}

fn mount_detail_tab_bar(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    active: PrimaryDetailTab,
    actions: Rc<RefCell<Vec<ViewAction>>>,
    dispatcher: Dispatcher,
    lang: &LanguageState,
) -> TabBarHandle {
    let tab_items: Vec<TabItem> = PrimaryDetailTab::ALL
        .iter()
        .map(|t| {
            TabItem::new(
                format_smolstr!("tab_{}", t.index()),
                lang.text(t.label_key()),
            )
        })
        .collect();
    TabBar::new(tab_items, active.index())
        .size(ControlSize::Xs)
        .flush_bottom(true)
        .mount_with(ctx, parent, move |idx| {
            actions
                .borrow_mut()
                .push(ViewAction::SelectDetailTab(PrimaryDetailTab::from_index(
                    idx,
                )));
            dispatcher.wake();
        })
}

fn mount_range_seg(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    active: PortfolioRange,
    actions: Rc<RefCell<Vec<ViewAction>>>,
    dispatcher: Dispatcher,
    lang: &LanguageState,
) -> SegmentedControlHandle {
    let range_idx = PortfolioRange::ALL
        .iter()
        .position(|&r| r == active)
        .unwrap_or(1);
    SegmentedControl::new(
        PortfolioRange::ALL
            .iter()
            .map(|r| {
                let lbl = lang.text(r.label_key());
                SegmentedOption::new(lbl.clone(), lbl)
            })
            .collect(),
        range_idx,
    )
    .size(ControlSize::Xs)
    .mount_with(ctx, parent, move |idx| {
        if let Some(&r) = PortfolioRange::ALL.get(idx) {
            actions.borrow_mut().push(ViewAction::SetPortfolioRange(r));
            dispatcher.wake();
        }
    })
}

fn mount_scope_seg(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    active: PortfolioScope,
    actions: Rc<RefCell<Vec<ViewAction>>>,
    dispatcher: Dispatcher,
    lang: &LanguageState,
) -> SegmentedControlHandle {
    let scope_idx = PortfolioScope::ALL
        .iter()
        .position(|&s| s == active)
        .unwrap_or(0);
    SegmentedControl::new(
        PortfolioScope::ALL
            .iter()
            .map(|s| {
                let lbl = lang.text(s.label_key());
                SegmentedOption::new(lbl.clone(), lbl)
            })
            .collect(),
        scope_idx,
    )
    .size(ControlSize::Xs)
    .mount_with(ctx, parent, move |idx| {
        if let Some(&s) = PortfolioScope::ALL.get(idx) {
            actions.borrow_mut().push(ViewAction::SetPortfolioScope(s));
            dispatcher.wake();
        }
    })
}

fn mount_pos_seg(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    active: PositionsSubTab,
    actions: Rc<RefCell<Vec<ViewAction>>>,
    dispatcher: Dispatcher,
    lang: &LanguageState,
) -> SegmentedControlHandle {
    SegmentedControl::new(
        PositionsSubTab::ALL
            .iter()
            .map(|s| {
                let lbl = lang.text(s.label_key());
                SegmentedOption::new(lbl.clone(), lbl)
            })
            .collect(),
        active.index(),
    )
    .size(ControlSize::Xs)
    .mount_with(ctx, parent, move |idx| {
        actions.borrow_mut().push(ViewAction::SelectPositionsSubTab(
            PositionsSubTab::from_index(idx),
        ));
        dispatcher.wake();
    })
}

fn mount_ord_seg(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    active: OrdersSubTab,
    actions: Rc<RefCell<Vec<ViewAction>>>,
    dispatcher: Dispatcher,
    lang: &LanguageState,
) -> SegmentedControlHandle {
    SegmentedControl::new(
        OrdersSubTab::ALL
            .iter()
            .map(|s| {
                let lbl = lang.text(s.label_key());
                SegmentedOption::new(lbl.clone(), lbl)
            })
            .collect(),
        active.index(),
    )
    .size(ControlSize::Xs)
    .mount_with(ctx, parent, move |idx| {
        actions
            .borrow_mut()
            .push(ViewAction::SelectOrdersSubTab(OrdersSubTab::from_index(
                idx,
            )));
        dispatcher.wake();
    })
}

fn mount_led_seg(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    active: LedgerSubTab,
    actions: Rc<RefCell<Vec<ViewAction>>>,
    dispatcher: Dispatcher,
    lang: &LanguageState,
) -> SegmentedControlHandle {
    SegmentedControl::new(
        LedgerSubTab::ALL
            .iter()
            .map(|s| {
                let lbl = lang.text(s.label_key());
                SegmentedOption::new(lbl.clone(), lbl)
            })
            .collect(),
        active.index(),
    )
    .size(ControlSize::Xs)
    .mount_with(ctx, parent, move |idx| {
        actions
            .borrow_mut()
            .push(ViewAction::SelectLedgerSubTab(LedgerSubTab::from_index(
                idx,
            )));
        dispatcher.wake();
    })
}

fn mount_hide_dust_switch(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    checked: bool,
    cb_state: Rc<Cell<bool>>,
    actions: Rc<RefCell<Vec<ViewAction>>>,
    dispatcher: Dispatcher,
    lang: &LanguageState,
) -> SwitchHandle {
    Switch::new(checked)
        .size(ControlSize::Xs)
        .label(lang.text("widget.hyperliquid_wallet.hide_dust"))
        .mount_with(ctx, parent, move || {
            let next = !cb_state.get();
            cb_state.set(next);
            actions
                .borrow_mut()
                .push(ViewAction::ToggleHideSpotDust(next));
            dispatcher.wake();
        })
}

fn build_wallet_options(config: &HyperliquidWalletConfig) -> Vec<SelectOption> {
    config
        .wallets
        .iter()
        .map(|w| {
            let lbl = PrivacyMask::wallet_label(w.alias.as_str(), w.address, config.privacy_mode);
            SelectOption::new(w.address.to_hex(), lbl)
        })
        .collect()
}

fn build_history_options(lang: &LanguageState) -> Vec<SelectOption> {
    HistoryWindow::ALL
        .iter()
        .map(|h| {
            let lbl = lang.text(h.label_key());
            SelectOption::new(lbl.clone(), lbl)
        })
        .collect()
}

fn build_dex_options(dexes: &[SmolStr], lang: &LanguageState) -> Vec<SelectOption> {
    let mut opts = Vec::with_capacity(dexes.len() + 1);
    let all_lbl = lang.text("widget.hyperliquid_wallet.filter_all_dexes");
    opts.push(SelectOption::new(all_lbl.clone(), all_lbl));
    for dex in dexes {
        opts.push(SelectOption::new(dex.clone(), dex.clone()));
    }
    opts
}

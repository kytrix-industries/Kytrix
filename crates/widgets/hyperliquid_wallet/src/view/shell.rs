use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use ahash::AHashSet;
use data_core::address::EvmAddress;
use i18n::locale::Locale;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    app::Window,
    color::Color,
    context::UiContext,
    controls::{
        button::{
            Button, ButtonHandle, ButtonStyle, ButtonTone, SegmentedControl,
            SegmentedControlHandle, SegmentedOption,
        },
        feedback::{AlertBanner, AlertBannerHandle, AlertTone},
        forms::SettingRow,
        icon::IconName,
        input::{SearchInput, SearchInputHandle},
        overlay::{Popover, PopoverHandle},
        pane::{PaneHeader, PaneToolbar},
        select::{Combobox, ComboboxHandle, Select, SelectHandle, SelectOption},
        surface::Separator,
        tabs::{
            TabBar, TabBarHandle, TabItem, underline_tab_indicator_visual,
            underline_tab_state_style, underline_tab_visual,
        },
        text::{RetainedTextHandle, RetainedTextMode},
        toggle::Switch,
    },
    interaction::{PopupAlign, PopupSide},
    math::{LogicalEdges, px},
    runtime::types::Dispatcher,
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextContent, TextOverflow, TextStyle, TextWrap},
    theme::{ControlSize, SpacingTokens, TextRole, Theme},
    tree::NodeId,
};
use widget::{header::mount_leading_header, services::LanguageState};

use crate::{
    address_book::AddressBookDocument,
    config::{
        ActivitySubTab, AnalyticsRange, AnalyticsScopeMode, AnalyticsSeriesMode, DomainTab,
        DustFilter, HistoryWindow, HyperliquidWalletConfig, OrdersSubTab, OverviewViewMode,
        PositionsSubTab,
    },
    engine::WalletEngine,
    format::format_short_address,
    model::{DetailTarget, MasterSortColumn},
    view::actions::{ActionSink, ViewAction, bump_counter, push_action},
    viewport::{LEFT_LIST_WIDTH_PX, ToolbarTier, ViewportLayout},
};

const TARGET_COMBO_W_PX: f32 = 180.0;
const SUBTAB_SELECT_W_PX: f32 = 108.0;
const DETAIL_SEARCH_W_PX: f32 = 112.0;
const MASTER_TAG_SELECT_W_PX: f32 = 88.0;
const MASTER_SORT_SELECT_W_PX: f32 = 104.0;
const OVERFLOW_POPOVER_W_PX: f32 = 276.0;

pub struct ShellSyncInput<'a> {
    pub config: &'a HyperliquidWalletConfig,
    pub book: &'a AddressBookDocument,
    pub book_gen: u64,
    pub engine: &'a WalletEngine,
    pub detail_target: Option<&'a DetailTarget>,
    pub detail_tab: DomainTab,
    pub expanded_sub_wallets: &'a AHashSet<EvmAddress>,
    pub viewport: ViewportLayout,
    pub master_search: &'a str,
    pub dex_filter: Option<&'a str>,
    pub dex_options: &'a [SmolStr],
    pub coin_search: &'a str,
    pub feed_category: u8,
    pub venue_loaded: bool,
    pub failed_wallet_count: usize,
    pub focused_first_fault: Option<(SmolStr, SmolStr)>,
    pub lang: &'a LanguageState,
}

pub struct ShellDom {
    narrow_target_slot: NodeId,
    target_combobox: ComboboxHandle,
    target_combo_items: Rc<RefCell<Vec<DetailTarget>>>,
    body_root: NodeId,
    banner_slot: NodeId,
    fault_banner: AlertBannerHandle,
    banner_connect_btn_slot: NodeId,
    banner_connect_btn: ButtonHandle,
    banner_conns_btn_slot: NodeId,
    banner_conns_btn: ButtonHandle,
    banner_retry_btn_slot: NodeId,
    banner_retry_btn: ButtonHandle,
    empty_state_slot: NodeId,
    empty_title: RetainedTextHandle,
    empty_desc: RetainedTextHandle,
    empty_add_btn: ButtonHandle,
    master_root: NodeId,
    master_toolbar_root: NodeId,
    master_add_full_slot: NodeId,
    master_add_full_btn: ButtonHandle,
    master_add_compact_slot: NodeId,
    master_add_compact_btn: ButtonHandle,
    master_tag_slot: NodeId,
    master_tag_select: SelectHandle,
    master_tag_values: Rc<RefCell<Vec<Option<SmolStr>>>>,
    master_sort_slot: NodeId,
    master_sort_select: SelectHandle,
    master_search_input: SearchInputHandle,
    master_filter_btn_slot: NodeId,
    master_filter_btn: ButtonHandle,
    master_filter_popover: Option<PopoverHandle>,
    overview_view_seg: SegmentedControlHandle,
    alerts_btn: ButtonHandle,
    master_table_host: NodeId,
    master_cards_host: NodeId,
    detail_root: NodeId,
    left_list_host: NodeId,
    left_list_divider: NodeId,
    detail_header_root: NodeId,
    detail_tab_bar: TabBarHandle,
    detail_close_btn: ButtonHandle,
    detail_subtoolbar_root: NodeId,
    positions_slot: NodeId,
    positions_sub_seg_slot: NodeId,
    positions_sub_seg: SegmentedControlHandle,
    positions_sub_sel_slot: NodeId,
    positions_sub_sel: SelectHandle,
    dex_sel_slot: NodeId,
    dex_select: SelectHandle,
    dex_values: Rc<RefCell<Vec<Option<SmolStr>>>>,
    dust_sel_slot: NodeId,
    dust_select: SelectHandle,
    positions_search_slot: NodeId,
    positions_search: SearchInputHandle,
    orders_slot: NodeId,
    orders_sub_seg_slot: NodeId,
    orders_sub_seg: SegmentedControlHandle,
    orders_sub_sel_slot: NodeId,
    orders_sub_sel: SelectHandle,
    orders_search_slot: NodeId,
    orders_search: SearchInputHandle,
    activity_slot: NodeId,
    activity_sub_seg_slot: NodeId,
    activity_sub_seg: SegmentedControlHandle,
    activity_sub_sel_slot: NodeId,
    activity_sub_sel: SelectHandle,
    window_sel_slot: NodeId,
    window_select: SelectHandle,
    feed_cat_sel_slot: NodeId,
    feed_cat_select: SelectHandle,
    analytics_slot: NodeId,
    analytics_range_seg_slot: NodeId,
    analytics_range_seg: SegmentedControlHandle,
    analytics_range_sel_slot: NodeId,
    analytics_range_sel: SelectHandle,
    analytics_series_seg_slot: NodeId,
    analytics_series_seg: SegmentedControlHandle,
    analytics_scope_seg_slot: NodeId,
    analytics_scope_seg: SegmentedControlHandle,
    analytics_dd_slot: NodeId,
    analytics_dd_btn: ButtonHandle,
    overflow_btn_slot: NodeId,
    overflow_btn: ButtonHandle,
    overflow_popover: Option<PopoverHandle>,
    detail_empty_bundle_slot: NodeId,
    detail_empty_bundle_title: RetainedTextHandle,
    detail_empty_bundle_desc: RetainedTextHandle,
    table_host: NodeId,
    analytics_host: NodeId,
    actions: ActionSink,
    dispatcher: Dispatcher,
    last_narrow_combo_visible: Option<bool>,
    last_empty_shown: Option<bool>,
    last_master_visible: Option<bool>,
    last_detail_visible: Option<bool>,
    last_left_list_visible: Option<bool>,
    last_overview_mode: Option<OverviewViewMode>,
    last_master_compact: Option<bool>,
    last_detail_tab: Option<DomainTab>,
    last_detail_empty_bundle: Option<bool>,
    last_toolbar_tier: Option<ToolbarTier>,
    last_single_account: Option<bool>,
    last_positions_sub: Option<PositionsSubTab>,
    last_activity_sub: Option<ActivitySubTab>,
    last_dex_count: Option<usize>,
    last_banner_key: SmolStr,
    last_locale: Locale,
    last_combo_fp: u64,
    last_combo_book_gen: u64,
    last_combo_had_subs: bool,
    last_tags_fp: u64,
    last_tags_book_gen: u64,
    last_dex_fp: u64,
    master_table_in_layout: bool,
    master_cards_in_layout: bool,
}

impl ShellDom {
    pub fn mount(
        header_slot: NodeId,
        body_slot: NodeId,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        config: &HyperliquidWalletConfig,
        actions: ActionSink,
        dispatcher: Dispatcher,
    ) -> Self {
        let theme = ctx.theme.clone();
        let (p, sp) = (theme.palette, theme.spacing);
        let tr = lang.translate();

        let leading_header = mount_leading_header(ctx, header_slot);
        let narrow_target_slot = ctx.mount_box(
            leading_header,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let target_combo_items: Rc<RefCell<Vec<DetailTarget>>> = Rc::new(RefCell::new(Vec::new()));
        let a_tc = Rc::clone(&actions);
        let d_tc = dispatcher.clone();
        let target_combobox = Combobox::new(Vec::new(), None)
            .size(ControlSize::Xs)
            .width(px(TARGET_COMBO_W_PX))
            .clearable(false)
            .placeholder(tr.text("widget.hyperliquid_wallet.detail.target_placeholder"))
            .search_placeholder(tr.text("widget.hyperliquid_wallet.overview.search_placeholder"))
            .mount_with(ctx, narrow_target_slot, move |idx| {
                push_action(&a_tc, &d_tc, ViewAction::SelectTargetCombobox(Some(idx)));
            });

        ctx.clear_children(body_slot);
        let body_root = ctx.mount_box(
            body_slot,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let last_body_size = Rc::new(Cell::new((0.0f32, 0.0f32)));
        let lbs = Rc::clone(&last_body_size);
        let a_br = Rc::clone(&actions);
        let d_br = dispatcher.clone();
        ctx.window.on_layout_change(body_root, move |geom, _| {
            let w = geom.world_rect.size.width.0;
            let h = geom.world_rect.size.height.0;
            let (pw, ph) = lbs.get();
            if (w - pw).abs() > 0.5 || (h - ph).abs() > 0.5 {
                lbs.set((w, h));
                push_action(
                    &a_br,
                    &d_br,
                    ViewAction::BodyResized {
                        width: w,
                        height: h,
                    },
                );
            }
        });

        let banner_slot = ctx.mount_box(
            body_root,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let fault_banner = AlertBanner::new("", AlertTone::Warning).mount(ctx, banner_slot);
        let banner_actions_row = ctx.mount_box(
            banner_slot,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .gap(sp.xs, px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let banner_connect_btn_slot = ctx.mount_box(
            banner_actions_row,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let a_conn = Rc::clone(&actions);
        let d_conn = dispatcher.clone();
        let banner_connect_btn =
            Button::new(tr.text("widget.hyperliquid_wallet.error.connect_hyperliquid"))
                .tone(ButtonTone::Primary)
                .size(ControlSize::Xs)
                .mount_with(ctx, banner_connect_btn_slot, move || {
                    push_action(&a_conn, &d_conn, ViewAction::ConnectHyperliquid);
                });

        let banner_conns_btn_slot = ctx.mount_box(
            banner_actions_row,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let a_conns = Rc::clone(&actions);
        let d_conns = dispatcher.clone();
        let banner_conns_btn =
            Button::new(tr.text("widget.hyperliquid_wallet.error.open_connections"))
                .tone(ButtonTone::Default)
                .size(ControlSize::Xs)
                .mount_with(ctx, banner_conns_btn_slot, move || {
                    push_action(&a_conns, &d_conns, ViewAction::OpenConnections);
                });

        let banner_retry_btn_slot = ctx.mount_box(
            banner_actions_row,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let a_rty = Rc::clone(&actions);
        let d_rty = dispatcher.clone();
        let banner_retry_btn = Button::new(tr.text("widget.hyperliquid_wallet.error.retry_wallet"))
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .mount_with(ctx, banner_retry_btn_slot, move || {
                push_action(&a_rty, &d_rty, ViewAction::RetryAllFailed);
            });

        let empty_state_slot = ctx.mount_box(
            body_root,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let empty_title_ts = single_line_ts(
            &theme,
            TextRole::SectionTitle,
            p.text_primary,
            TextAlign::Center,
        );
        let empty_desc_ts = single_line_ts(&theme, TextRole::Body, p.text_muted, TextAlign::Center);
        let et_txt = tr.text("widget.hyperliquid_wallet.empty.no_wallets_title");
        let et_node = ctx.mount_text_styled(
            empty_state_slot,
            et_txt.clone(),
            empty_title_ts.clone(),
            LayoutStyle::default(),
        );
        let empty_title = RetainedTextHandle::adopt(
            et_node,
            RetainedTextMode::FixedBox,
            TextRole::SectionTitle,
            et_txt,
            empty_title_ts,
        );
        let ed_txt = tr.text("widget.hyperliquid_wallet.empty.no_wallets_desc");
        let ed_node = ctx.mount_text_styled(
            empty_state_slot,
            ed_txt.clone(),
            empty_desc_ts.clone(),
            LayoutStyle::default(),
        );
        let empty_desc = RetainedTextHandle::adopt(
            ed_node,
            RetainedTextMode::FixedBox,
            TextRole::Body,
            ed_txt,
            empty_desc_ts,
        );
        let a_ea = Rc::clone(&actions);
        let d_ea = dispatcher.clone();
        let empty_add_btn = Button::new(tr.text("widget.hyperliquid_wallet.empty.add_wallet_cta"))
            .leading_icon(IconName::Plus)
            .tone(ButtonTone::Primary)
            .size(ControlSize::Sm)
            .mount_with(ctx, empty_state_slot, move || {
                push_action(&a_ea, &d_ea, ViewAction::OpenManageModal);
            });

        let master_root = ctx.mount_box(body_root, fill_column_layout(), VisualStyle::default());
        let (master_toolbar_root, master_tb_row) = PaneToolbar::new().mount(ctx, master_root);

        let master_add_full_slot =
            ctx.mount_box(master_tb_row, inline_slot_layout(), VisualStyle::default());
        let a_maf = Rc::clone(&actions);
        let d_maf = dispatcher.clone();
        let master_add_full_btn =
            Button::new(tr.text("widget.hyperliquid_wallet.overview.add_manage"))
                .leading_icon(IconName::Plus)
                .tone(ButtonTone::Default)
                .size(ControlSize::Xs)
                .mount_with(ctx, master_add_full_slot, move || {
                    push_action(&a_maf, &d_maf, ViewAction::OpenManageModal);
                });

        let master_add_compact_slot = ctx.mount_box(
            master_tb_row,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let a_mac = Rc::clone(&actions);
        let d_mac = dispatcher.clone();
        let add_tip = tr.text("widget.hyperliquid_wallet.overview.add_manage");
        let master_add_compact_btn = Button::icon(IconName::Plus, add_tip.clone())
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .tooltip(add_tip)
            .mount_with(ctx, master_add_compact_slot, move || {
                push_action(&a_mac, &d_mac, ViewAction::OpenManageModal);
            });

        let master_tag_slot =
            ctx.mount_box(master_tb_row, inline_slot_layout(), VisualStyle::default());
        let master_tag_values: Rc<RefCell<Vec<Option<SmolStr>>>> =
            Rc::new(RefCell::new(vec![None]));
        let mtv = Rc::clone(&master_tag_values);
        let a_tag = Rc::clone(&actions);
        let d_tag = dispatcher.clone();
        let master_tag_select = Select::new(
            vec![SelectOption::new(
                "all",
                tr.text("widget.hyperliquid_wallet.toolbar.filter_all_tags"),
            )],
            Some(0),
        )
        .size(ControlSize::Xs)
        .width(px(MASTER_TAG_SELECT_W_PX))
        .mount_with(ctx, master_tag_slot, move |idx| {
            let tag = mtv.borrow().get(idx).cloned().flatten();
            push_action(&a_tag, &d_tag, ViewAction::SetTagFilter(tag));
        });

        let master_sort_slot =
            ctx.mount_box(master_tb_row, inline_slot_layout(), VisualStyle::default());
        let a_sort = Rc::clone(&actions);
        let d_sort = dispatcher.clone();
        let master_sort_select = Select::new(
            master_sort_options(lang),
            Some(master_sort_to_index(config.master_sort_column)),
        )
        .size(ControlSize::Xs)
        .width(px(MASTER_SORT_SELECT_W_PX))
        .mount_with(ctx, master_sort_slot, move |idx| {
            push_action(
                &a_sort,
                &d_sort,
                ViewAction::SetMasterSort(index_to_master_sort(idx)),
            );
        });

        let master_search_wrap = ctx.mount_box(
            master_tb_row,
            LayoutStyle::default()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_width(px(64.0)),
            VisualStyle::default(),
        );
        let a_ms = Rc::clone(&actions);
        let d_ms = dispatcher.clone();
        let master_search_input = SearchInput::new("")
            .size(ControlSize::Xs)
            .placeholder(tr.text("widget.hyperliquid_wallet.overview.search_placeholder"))
            .mount_with(
                ctx,
                master_search_wrap,
                move |q| {
                    push_action(&a_ms, &d_ms, ViewAction::MasterSearchChanged(q));
                },
                |_| {},
            );

        let master_filter_btn_slot = ctx.mount_box(
            master_tb_row,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let a_mf = Rc::clone(&actions);
        let d_mf = dispatcher.clone();
        let mf_tip = tr.text("widget.hyperliquid_wallet.toolbar.more_actions");
        let master_filter_btn = Button::icon(IconName::Sliders, mf_tip.clone())
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .tooltip(mf_tip)
            .mount_with(ctx, master_filter_btn_slot, move || {
                push_action(&a_mf, &d_mf, ViewAction::ToggleMasterFilterPopover);
            });

        let a_vm = Rc::clone(&actions);
        let d_vm = dispatcher.clone();
        let overview_view_seg = SegmentedControl::new(
            vec![
                SegmentedOption::icon(
                    "table",
                    IconName::Rows,
                    tr.text("widget.hyperliquid_wallet.toolbar.view_table"),
                ),
                SegmentedOption::icon(
                    "cards",
                    IconName::Grid,
                    tr.text("widget.hyperliquid_wallet.toolbar.view_cards"),
                ),
            ],
            usize::from(config.overview_view_mode == OverviewViewMode::Cards),
        )
        .size(ControlSize::Xs)
        .mount_with(ctx, master_tb_row, move |idx| {
            let mode = if idx == 1 {
                OverviewViewMode::Cards
            } else {
                OverviewViewMode::Table
            };
            push_action(&a_vm, &d_vm, ViewAction::SetOverviewViewMode(mode));
        });

        let a_al = Rc::clone(&actions);
        let d_al = dispatcher.clone();
        let al_tip = tr.text("widget.hyperliquid_wallet.toolbar.alerts");
        let alerts_btn = Button::icon(
            if config.alerts.enabled {
                IconName::Bell
            } else {
                IconName::BellSlash
            },
            al_tip.clone(),
        )
        .tone(ButtonTone::Default)
        .size(ControlSize::Xs)
        .active(config.alerts.enabled)
        .tooltip(al_tip)
        .mount_with(ctx, master_tb_row, move || {
            push_action(&a_al, &d_al, ViewAction::ToggleAlertsPopover);
        });

        let master_stage = ctx.mount_box(
            master_root,
            LayoutStyle::default()
                .column()
                .fill()
                .relative()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let stage_layer_layout = LayoutStyle::default()
            .column()
            .absolute()
            .inset_all(px(0.0))
            .overflow_hidden();
        let master_table_host = ctx.mount_box(
            master_stage,
            stage_layer_layout.clone(),
            VisualStyle::default(),
        );
        let master_cards_host =
            ctx.mount_box(master_stage, stage_layer_layout, VisualStyle::default());
        let init_show_cards = config.overview_view_mode == OverviewViewMode::Cards;
        set_stage_layer_visible(ctx.window, master_table_host, !init_show_cards);
        set_stage_layer_visible(ctx.window, master_cards_host, init_show_cards);

        let detail_root = ctx.mount_box(
            body_root,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let left_list_host =
            ctx.mount_box(detail_root, left_list_host_layout(), VisualStyle::default());
        let left_list_divider = Separator::vertical().mount(ctx, detail_root);

        let detail_main = ctx.mount_box(
            detail_root,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_size(px(0.0), px(0.0))
                .height_percent(1.0)
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let (detail_header_root, detail_hdr_left, detail_hdr_right) =
            PaneHeader::new().mount(ctx, detail_main);

        let a_dt = Rc::clone(&actions);
        let d_dt = dispatcher.clone();
        let detail_tab_bar = TabBar::new(detail_tab_items(lang), DomainTab::Positions.index())
            .size(ControlSize::Xs)
            .flush_bottom(true)
            .fit_content(true)
            .mount_with(ctx, detail_hdr_left, move |idx| {
                if let Some(tab) = DomainTab::from_index(idx) {
                    push_action(&a_dt, &d_dt, ViewAction::SelectDomainTab(tab));
                }
            });

        let a_cls = Rc::clone(&actions);
        let d_cls = dispatcher.clone();
        let close_tip = tr.text("widget.hyperliquid_wallet.detail.close_tooltip");
        let detail_close_btn = Button::icon(IconName::Close, close_tip.clone())
            .style(ButtonStyle::TintOnly)
            .size(ControlSize::Xs)
            .tooltip(close_tip)
            .mount_with(ctx, detail_hdr_right, move || {
                push_action(&a_cls, &d_cls, ViewAction::CloseDetail);
            });

        let (detail_subtoolbar_root, sub_tb_row) = PaneToolbar::new()
            .justify_between(true)
            .mount(ctx, detail_main);

        let sub_left = ctx.mount_box(
            sub_tb_row,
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
        let sub_right = ctx.mount_box(
            sub_tb_row,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(sp.xs, px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );

        let positions_slot =
            ctx.mount_box(sub_left, inline_group_layout(sp.xs), VisualStyle::default());
        let positions_sub_seg_slot =
            ctx.mount_box(positions_slot, inline_slot_layout(), VisualStyle::default());
        let a_ps = Rc::clone(&actions);
        let d_ps = dispatcher.clone();
        let positions_sub_seg = SegmentedControl::new(
            positions_sub_seg_options(lang),
            PositionsSubTab::ALL
                .iter()
                .position(|&s| s == config.positions_subtab)
                .unwrap_or(0),
        )
        .size(ControlSize::Xs)
        .mount_with(ctx, positions_sub_seg_slot, move |idx| {
            if let Some(&sub) = PositionsSubTab::ALL.get(idx) {
                push_action(&a_ps, &d_ps, ViewAction::SetPositionsSubTab(sub));
            }
        });

        let positions_sub_sel_slot = ctx.mount_box(
            positions_slot,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let a_pss = Rc::clone(&actions);
        let d_pss = dispatcher.clone();
        let positions_sub_sel = Select::new(
            positions_sub_select_options(lang),
            PositionsSubTab::ALL
                .iter()
                .position(|&s| s == config.positions_subtab),
        )
        .size(ControlSize::Xs)
        .width(px(SUBTAB_SELECT_W_PX))
        .mount_with(ctx, positions_sub_sel_slot, move |idx| {
            if let Some(&sub) = PositionsSubTab::ALL.get(idx) {
                push_action(&a_pss, &d_pss, ViewAction::SetPositionsSubTab(sub));
            }
        });

        let dex_sel_slot = ctx.mount_box(
            positions_slot,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let dex_values: Rc<RefCell<Vec<Option<SmolStr>>>> = Rc::new(RefCell::new(vec![None]));
        let dv_cb = Rc::clone(&dex_values);
        let a_dex = Rc::clone(&actions);
        let d_dex = dispatcher.clone();
        let dex_select = Select::new(
            vec![SelectOption::new(
                "all",
                tr.text("widget.hyperliquid_wallet.toolbar.filter_all_dexes"),
            )],
            Some(0),
        )
        .size(ControlSize::Xs)
        .width(px(92.0))
        .mount_with(ctx, dex_sel_slot, move |idx| {
            let dex = dv_cb.borrow().get(idx).cloned().flatten();
            push_action(&a_dex, &d_dex, ViewAction::SetDexFilter(dex));
        });

        let dust_sel_slot = ctx.mount_box(
            positions_slot,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let a_du = Rc::clone(&actions);
        let d_du = dispatcher.clone();
        let dust_select = Select::new(
            dust_select_options(lang),
            DustFilter::ALL
                .iter()
                .position(|&d| d == config.dust_filter),
        )
        .size(ControlSize::Xs)
        .width(px(86.0))
        .mount_with(ctx, dust_sel_slot, move |idx| {
            if let Some(&d) = DustFilter::ALL.get(idx) {
                push_action(&a_du, &d_du, ViewAction::SetDustFilter(d));
            }
        });

        let positions_search_slot = ctx.mount_box(
            positions_slot,
            LayoutStyle::default()
                .width(px(DETAIL_SEARCH_W_PX))
                .flex_shrink(1.0)
                .min_width(px(64.0)),
            VisualStyle::default(),
        );
        let a_psr = Rc::clone(&actions);
        let d_psr = dispatcher.clone();
        let positions_search = SearchInput::new("")
            .size(ControlSize::Xs)
            .placeholder(tr.text("widget.hyperliquid_wallet.toolbar.search_coin"))
            .mount_with(
                ctx,
                positions_search_slot,
                move |q| {
                    push_action(&a_psr, &d_psr, ViewAction::SetCoinSearch(q));
                },
                |_| {},
            );

        let orders_slot = ctx.mount_box(
            sub_left,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let orders_sub_seg_slot =
            ctx.mount_box(orders_slot, inline_slot_layout(), VisualStyle::default());
        let a_os = Rc::clone(&actions);
        let d_os = dispatcher.clone();
        let orders_sub_seg = SegmentedControl::new(
            orders_sub_seg_options(lang),
            OrdersSubTab::ALL
                .iter()
                .position(|&s| s == config.orders_subtab)
                .unwrap_or(0),
        )
        .size(ControlSize::Xs)
        .mount_with(ctx, orders_sub_seg_slot, move |idx| {
            if let Some(&sub) = OrdersSubTab::ALL.get(idx) {
                push_action(&a_os, &d_os, ViewAction::SetOrdersSubTab(sub));
            }
        });

        let orders_sub_sel_slot = ctx.mount_box(
            orders_slot,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let a_oss = Rc::clone(&actions);
        let d_oss = dispatcher.clone();
        let orders_sub_sel = Select::new(
            orders_sub_select_options(lang),
            OrdersSubTab::ALL
                .iter()
                .position(|&s| s == config.orders_subtab),
        )
        .size(ControlSize::Xs)
        .width(px(SUBTAB_SELECT_W_PX))
        .mount_with(ctx, orders_sub_sel_slot, move |idx| {
            if let Some(&sub) = OrdersSubTab::ALL.get(idx) {
                push_action(&a_oss, &d_oss, ViewAction::SetOrdersSubTab(sub));
            }
        });

        let orders_search_slot = ctx.mount_box(
            orders_slot,
            LayoutStyle::default()
                .width(px(DETAIL_SEARCH_W_PX))
                .flex_shrink(1.0)
                .min_width(px(64.0)),
            VisualStyle::default(),
        );
        let a_osr = Rc::clone(&actions);
        let d_osr = dispatcher.clone();
        let orders_search = SearchInput::new("")
            .size(ControlSize::Xs)
            .placeholder(tr.text("widget.hyperliquid_wallet.toolbar.search_coin"))
            .mount_with(
                ctx,
                orders_search_slot,
                move |q| {
                    push_action(&a_osr, &d_osr, ViewAction::SetCoinSearch(q));
                },
                |_| {},
            );

        let activity_slot = ctx.mount_box(
            sub_left,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let activity_sub_seg_slot =
            ctx.mount_box(activity_slot, inline_slot_layout(), VisualStyle::default());
        let a_as = Rc::clone(&actions);
        let d_as = dispatcher.clone();
        let activity_sub_seg = SegmentedControl::new(
            activity_sub_seg_options(lang),
            ActivitySubTab::ALL
                .iter()
                .position(|&s| s == config.activity_subtab)
                .unwrap_or(0),
        )
        .size(ControlSize::Xs)
        .mount_with(ctx, activity_sub_seg_slot, move |idx| {
            if let Some(&sub) = ActivitySubTab::ALL.get(idx) {
                push_action(&a_as, &d_as, ViewAction::SetActivitySubTab(sub));
            }
        });

        let activity_sub_sel_slot = ctx.mount_box(
            activity_slot,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let a_ass = Rc::clone(&actions);
        let d_ass = dispatcher.clone();
        let activity_sub_sel = Select::new(
            activity_sub_select_options(lang),
            ActivitySubTab::ALL
                .iter()
                .position(|&s| s == config.activity_subtab),
        )
        .size(ControlSize::Xs)
        .width(px(SUBTAB_SELECT_W_PX))
        .mount_with(ctx, activity_sub_sel_slot, move |idx| {
            if let Some(&sub) = ActivitySubTab::ALL.get(idx) {
                push_action(&a_ass, &d_ass, ViewAction::SetActivitySubTab(sub));
            }
        });

        let window_sel_slot = ctx.mount_box(
            activity_slot,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let a_win = Rc::clone(&actions);
        let d_win = dispatcher.clone();
        let window_select = Select::new(
            history_window_options(lang),
            HistoryWindow::ALL
                .iter()
                .position(|&w| w == config.history_window),
        )
        .size(ControlSize::Xs)
        .width(px(74.0))
        .mount_with(ctx, window_sel_slot, move |idx| {
            if let Some(&w) = HistoryWindow::ALL.get(idx) {
                push_action(&a_win, &d_win, ViewAction::SetHistoryWindow(w));
            }
        });

        let feed_cat_sel_slot =
            ctx.mount_box(activity_slot, inline_slot_layout(), VisualStyle::default());
        let a_fc = Rc::clone(&actions);
        let d_fc = dispatcher.clone();
        let feed_cat_select = Select::new(feed_category_options(lang), Some(0))
            .size(ControlSize::Xs)
            .width(px(96.0))
            .mount_with(ctx, feed_cat_sel_slot, move |idx| {
                push_action(&a_fc, &d_fc, ViewAction::SetFeedCategory(idx as u8));
            });

        let analytics_slot = ctx.mount_box(
            sub_left,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let analytics_range_seg_slot =
            ctx.mount_box(analytics_slot, inline_slot_layout(), VisualStyle::default());
        let a_ar = Rc::clone(&actions);
        let d_ar = dispatcher.clone();
        let analytics_range_seg = SegmentedControl::new(
            analytics_range_seg_options(lang),
            AnalyticsRange::ALL
                .iter()
                .position(|&r| r == config.analytics_range)
                .unwrap_or(2),
        )
        .size(ControlSize::Xs)
        .mount_with(ctx, analytics_range_seg_slot, move |idx| {
            if let Some(&r) = AnalyticsRange::ALL.get(idx) {
                push_action(&a_ar, &d_ar, ViewAction::SetAnalyticsRange(r));
            }
        });

        let analytics_range_sel_slot = ctx.mount_box(
            analytics_slot,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let a_ars = Rc::clone(&actions);
        let d_ars = dispatcher.clone();
        let analytics_range_sel = Select::new(
            analytics_range_select_options(lang),
            AnalyticsRange::ALL
                .iter()
                .position(|&r| r == config.analytics_range),
        )
        .size(ControlSize::Xs)
        .width(px(86.0))
        .mount_with(ctx, analytics_range_sel_slot, move |idx| {
            if let Some(&r) = AnalyticsRange::ALL.get(idx) {
                push_action(&a_ars, &d_ars, ViewAction::SetAnalyticsRange(r));
            }
        });

        let analytics_series_seg_slot =
            ctx.mount_box(analytics_slot, inline_slot_layout(), VisualStyle::default());
        let a_aser = Rc::clone(&actions);
        let d_aser = dispatcher.clone();
        let analytics_series_seg = SegmentedControl::new(
            analytics_series_options(lang),
            usize::from(config.analytics_series == AnalyticsSeriesMode::CumulativePnl),
        )
        .size(ControlSize::Xs)
        .mount_with(ctx, analytics_series_seg_slot, move |idx| {
            let mode = if idx == 1 {
                AnalyticsSeriesMode::CumulativePnl
            } else {
                AnalyticsSeriesMode::Equity
            };
            push_action(&a_aser, &d_aser, ViewAction::SetAnalyticsSeries(mode));
        });

        let analytics_scope_seg_slot =
            ctx.mount_box(analytics_slot, inline_slot_layout(), VisualStyle::default());
        let a_asc = Rc::clone(&actions);
        let d_asc = dispatcher.clone();
        let analytics_scope_seg = SegmentedControl::new(
            analytics_scope_options(lang),
            usize::from(config.analytics_scope == AnalyticsScopeMode::PerpOnly),
        )
        .size(ControlSize::Xs)
        .mount_with(ctx, analytics_scope_seg_slot, move |idx| {
            let mode = if idx == 1 {
                AnalyticsScopeMode::PerpOnly
            } else {
                AnalyticsScopeMode::TotalAccount
            };
            push_action(&a_asc, &d_asc, ViewAction::SetAnalyticsScope(mode));
        });

        let analytics_dd_slot =
            ctx.mount_box(analytics_slot, inline_slot_layout(), VisualStyle::default());
        let a_dd = Rc::clone(&actions);
        let d_dd = dispatcher.clone();
        let analytics_dd_btn =
            Button::new(tr.text("widget.hyperliquid_wallet.analytics.chart_drawdown_toggle"))
                .tone(ButtonTone::Default)
                .size(ControlSize::Xs)
                .active(config.analytics_show_drawdown)
                .mount_with(ctx, analytics_dd_slot, move || {
                    push_action(&a_dd, &d_dd, ViewAction::ToggleAnalyticsDrawdown);
                });

        let overflow_btn_slot = ctx.mount_box(
            sub_right,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let a_ov = Rc::clone(&actions);
        let d_ov = dispatcher.clone();
        let ov_tip = tr.text("widget.hyperliquid_wallet.toolbar.more_actions");
        let overflow_btn = Button::icon(IconName::Sliders, ov_tip.clone())
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .tooltip(ov_tip)
            .mount_with(ctx, overflow_btn_slot, move || {
                push_action(&a_ov, &d_ov, ViewAction::ToggleOverflowPopover);
            });

        let detail_empty_bundle_slot = ctx.mount_box(
            detail_main,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let eb_title_ts = single_line_ts(
            &theme,
            TextRole::SectionTitle,
            p.text_primary,
            TextAlign::Center,
        );
        let eb_desc_ts = single_line_ts(&theme, TextRole::Body, p.text_muted, TextAlign::Center);
        let ebt = tr.text("widget.hyperliquid_wallet.detail.empty_bundle_title");
        let ebt_n = ctx.mount_text_styled(
            detail_empty_bundle_slot,
            ebt.clone(),
            eb_title_ts.clone(),
            LayoutStyle::default(),
        );
        let detail_empty_bundle_title = RetainedTextHandle::adopt(
            ebt_n,
            RetainedTextMode::FixedBox,
            TextRole::SectionTitle,
            ebt,
            eb_title_ts,
        );
        let ebd = tr.text("widget.hyperliquid_wallet.detail.empty_bundle_desc");
        let ebd_n = ctx.mount_text_styled(
            detail_empty_bundle_slot,
            ebd.clone(),
            eb_desc_ts.clone(),
            LayoutStyle::default(),
        );
        let detail_empty_bundle_desc = RetainedTextHandle::adopt(
            ebd_n,
            RetainedTextMode::FixedBox,
            TextRole::Body,
            ebd,
            eb_desc_ts,
        );

        let table_host = ctx.mount_box(detail_main, fill_column_layout(), VisualStyle::default());
        let analytics_host = ctx.mount_box(
            detail_main,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );

        Self {
            narrow_target_slot,
            target_combobox,
            target_combo_items,
            body_root,
            banner_slot,
            fault_banner,
            banner_connect_btn_slot,
            banner_connect_btn,
            banner_conns_btn_slot,
            banner_conns_btn,
            banner_retry_btn_slot,
            banner_retry_btn,
            empty_state_slot,
            empty_title,
            empty_desc,
            empty_add_btn,
            master_root,
            master_toolbar_root,
            master_add_full_slot,
            master_add_full_btn,
            master_add_compact_slot,
            master_add_compact_btn,
            master_tag_slot,
            master_tag_select,
            master_tag_values,
            master_sort_slot,
            master_sort_select,
            master_search_input,
            master_filter_btn_slot,
            master_filter_btn,
            master_filter_popover: None,
            overview_view_seg,
            alerts_btn,
            master_table_host,
            master_cards_host,
            detail_root,
            left_list_host,
            left_list_divider,
            detail_header_root,
            detail_tab_bar,
            detail_close_btn,
            detail_subtoolbar_root,
            positions_slot,
            positions_sub_seg_slot,
            positions_sub_seg,
            positions_sub_sel_slot,
            positions_sub_sel,
            dex_sel_slot,
            dex_select,
            dex_values,
            dust_sel_slot,
            dust_select,
            positions_search_slot,
            positions_search,
            orders_slot,
            orders_sub_seg_slot,
            orders_sub_seg,
            orders_sub_sel_slot,
            orders_sub_sel,
            orders_search_slot,
            orders_search,
            activity_slot,
            activity_sub_seg_slot,
            activity_sub_seg,
            activity_sub_sel_slot,
            activity_sub_sel,
            window_sel_slot,
            window_select,
            feed_cat_sel_slot,
            feed_cat_select,
            analytics_slot,
            analytics_range_seg_slot,
            analytics_range_seg,
            analytics_range_sel_slot,
            analytics_range_sel,
            analytics_series_seg_slot,
            analytics_series_seg,
            analytics_scope_seg_slot,
            analytics_scope_seg,
            analytics_dd_slot,
            analytics_dd_btn,
            overflow_btn_slot,
            overflow_btn,
            overflow_popover: None,
            detail_empty_bundle_slot,
            detail_empty_bundle_title,
            detail_empty_bundle_desc,
            table_host,
            analytics_host,
            actions,
            dispatcher,
            last_narrow_combo_visible: None,
            last_empty_shown: None,
            last_master_visible: None,
            last_detail_visible: None,
            last_left_list_visible: None,
            last_overview_mode: Some(config.overview_view_mode),
            last_master_compact: None,
            last_detail_tab: None,
            last_detail_empty_bundle: None,
            last_toolbar_tier: None,
            last_single_account: None,
            last_positions_sub: None,
            last_activity_sub: None,
            last_dex_count: None,
            last_banner_key: SmolStr::default(),
            last_locale: lang.current(),
            last_combo_fp: 0,
            last_combo_book_gen: u64::MAX,
            last_combo_had_subs: false,
            last_tags_fp: 0,
            last_tags_book_gen: u64::MAX,
            last_dex_fp: 0,
            master_table_in_layout: true,
            master_cards_in_layout: true,
        }
    }

    pub const fn body_root(&self) -> NodeId {
        self.body_root
    }

    pub const fn master_table_host(&self) -> NodeId {
        self.master_table_host
    }

    pub const fn master_cards_host(&self) -> NodeId {
        self.master_cards_host
    }

    pub const fn left_list_host(&self) -> NodeId {
        self.left_list_host
    }

    pub const fn table_host(&self) -> NodeId {
        self.table_host
    }

    pub const fn analytics_host(&self) -> NodeId {
        self.analytics_host
    }

    pub const fn alerts_btn_node(&self) -> NodeId {
        self.alerts_btn.root()
    }

    pub const fn detail_close_btn_node(&self) -> NodeId {
        self.detail_close_btn.root()
    }

    pub const fn detail_tab_bar_node(&self) -> NodeId {
        self.detail_tab_bar.root()
    }

    pub fn target_combobox_node(&self) -> NodeId {
        self.target_combobox.root()
    }

    pub const fn master_toolbar_root(&self) -> NodeId {
        self.master_toolbar_root
    }

    pub const fn master_root(&self) -> NodeId {
        self.master_root
    }

    pub const fn detail_root(&self) -> NodeId {
        self.detail_root
    }

    pub fn master_search_input(&self) -> &SearchInputHandle {
        &self.master_search_input
    }

    pub fn positions_search_input(&self) -> &SearchInputHandle {
        &self.positions_search
    }

    pub const fn master_filter_btn_node(&self) -> NodeId {
        self.master_filter_btn.root()
    }

    pub const fn overflow_btn_node(&self) -> NodeId {
        self.overflow_btn.root()
    }

    pub const fn detail_header_root(&self) -> NodeId {
        self.detail_header_root
    }

    pub const fn detail_subtoolbar_root(&self) -> NodeId {
        self.detail_subtoolbar_root
    }

    pub fn resolve_target_combo(&self, idx: usize) -> Option<DetailTarget> {
        self.target_combo_items.borrow().get(idx).cloned()
    }

    pub fn sync_alerts_button(&mut self, window: &mut Window, enabled: bool, theme: &Theme) {
        self.alerts_btn.set_active(window, enabled, theme);
        self.alerts_btn.set_icon(
            window,
            if enabled {
                IconName::Bell
            } else {
                IconName::BellSlash
            },
            theme,
        );
    }

    pub fn sync_master_search_value(&mut self, window: &mut Window, value: &str) {
        if self.master_search_input.value(window).as_str() != value {
            self.master_search_input.set_value(window, value, false);
        }
    }

    pub fn sync_tab_search_value(&mut self, window: &mut Window, tab: DomainTab, value: &str) {
        match tab {
            DomainTab::Positions => {
                if self.positions_search.value(window).as_str() != value {
                    self.positions_search.set_value(window, value, false);
                }
            }
            DomainTab::Orders => {
                if self.orders_search.value(window).as_str() != value {
                    self.orders_search.set_value(window, value, false);
                }
            }
            DomainTab::Activity | DomainTab::Analytics => {}
        }
    }

    pub fn sync_layout_and_chrome(&mut self, ctx: &mut UiContext<'_>, input: &ShellSyncInput<'_>) {
        let theme_arc = Arc::clone(&ctx.theme);
        let theme: &Theme = &theme_arc;
        let sp = theme.spacing;

        let detail_open = input.detail_target.is_some();
        let show_empty = !detail_open && input.book.wallets.is_empty();
        let show_master = !detail_open && !show_empty;
        let show_left_list = detail_open && input.viewport.left_list_visible;
        let show_narrow_combo = detail_open && !input.viewport.left_list_visible;

        if self.last_narrow_combo_visible != Some(show_narrow_combo) {
            self.last_narrow_combo_visible = Some(show_narrow_combo);
            bump_counter(|c| c.header_rebuilds += 1);
            set_inline_slot_visible(ctx.window, self.narrow_target_slot, show_narrow_combo);
        }
        if show_narrow_combo {
            self.sync_target_combobox(ctx.window, theme, input);
        }

        if self.last_empty_shown != Some(show_empty) {
            self.last_empty_shown = Some(show_empty);
            let _ = ctx.window.set_layout_style(
                self.empty_state_slot,
                if show_empty {
                    LayoutStyle::default()
                        .column()
                        .fill()
                        .align_center()
                        .justify_center()
                        .gap(px(0.0), sp.sm)
                        .padding(LogicalEdges::all(sp.lg))
                } else {
                    LayoutStyle::default().display_none()
                },
            );
        }

        if self.last_master_visible != Some(show_master) {
            let became_visible = show_master && self.last_master_visible == Some(false);
            self.last_master_visible = Some(show_master);
            set_host_visible(ctx.window, self.master_root, show_master);
            if became_visible {
                ctx.window.request_post_layout_sync();
            }
            if !show_master {
                self.dismiss_master_filter(ctx.window);
            }
        }

        if self.last_detail_visible != Some(detail_open) {
            self.last_detail_visible = Some(detail_open);
            let _ = ctx.window.set_layout_style(
                self.detail_root,
                if detail_open {
                    LayoutStyle::default()
                        .row()
                        .fill()
                        .min_size(px(0.0), px(0.0))
                        .overflow_hidden()
                } else {
                    LayoutStyle::default().display_none()
                },
            );
            if detail_open {
                let show_cards = input.config.overview_view_mode == OverviewViewMode::Cards;
                if show_cards && self.master_table_in_layout {
                    self.master_table_in_layout = false;
                    let _ = ctx.window.set_layout_style(
                        self.master_table_host,
                        LayoutStyle::default().display_none(),
                    );
                } else if !show_cards && self.master_cards_in_layout {
                    self.master_cards_in_layout = false;
                    let _ = ctx.window.set_layout_style(
                        self.master_cards_host,
                        LayoutStyle::default().display_none(),
                    );
                }
            } else {
                self.dismiss_overflow(ctx.window);
            }
        }

        if show_master {
            self.sync_master_toolbar(ctx.window, theme, input);
            let show_cards = input.config.overview_view_mode == OverviewViewMode::Cards;
            if show_cards && !self.master_cards_in_layout {
                self.master_cards_in_layout = true;
                let _ = ctx
                    .window
                    .set_layout_style(self.master_cards_host, stage_layer_layout());
                ctx.window.request_post_layout_sync();
            } else if !show_cards && !self.master_table_in_layout {
                self.master_table_in_layout = true;
                let _ = ctx
                    .window
                    .set_layout_style(self.master_table_host, stage_layer_layout());
                ctx.window.request_post_layout_sync();
            }
            if self.last_overview_mode != Some(input.config.overview_view_mode) {
                self.last_overview_mode = Some(input.config.overview_view_mode);
                set_stage_layer_visible(ctx.window, self.master_table_host, !show_cards);
                set_stage_layer_visible(ctx.window, self.master_cards_host, show_cards);
            }
        }

        if detail_open {
            if self.last_left_list_visible != Some(show_left_list) {
                self.last_left_list_visible = Some(show_left_list);
                let _ = ctx.window.set_layout_style(
                    self.left_list_host,
                    if show_left_list {
                        left_list_host_layout()
                    } else {
                        LayoutStyle::default().display_none()
                    },
                );
                let _ = ctx.window.set_layout_style(
                    self.left_list_divider,
                    if show_left_list {
                        LayoutStyle::default()
                            .width(px(1.0))
                            .height_percent(1.0)
                            .flex_shrink(0.0)
                    } else {
                        LayoutStyle::default().display_none()
                    },
                );
            }

            let detail_tab_changed = self.last_detail_tab != Some(input.detail_tab);
            self.detail_tab_bar
                .set_active(ctx.window, input.detail_tab.index(), theme);
            self.sync_detail_subtoolbar(ctx.window, theme, input);

            let is_empty_bundle = matches!(
                input.detail_target,
                Some(DetailTarget::Bundle(bid))
                    if input.book.bundle(bid).is_some_and(|b| b.members.is_empty())
            );
            let show_analytics = !is_empty_bundle && input.detail_tab == DomainTab::Analytics;
            let show_table = !is_empty_bundle && !show_analytics;
            if self.last_detail_empty_bundle != Some(is_empty_bundle) || detail_tab_changed {
                self.last_detail_empty_bundle = Some(is_empty_bundle);
                let _ = ctx.window.set_layout_style(
                    self.detail_empty_bundle_slot,
                    if is_empty_bundle {
                        LayoutStyle::default()
                            .column()
                            .fill()
                            .align_center()
                            .justify_center()
                            .gap(px(0.0), sp.sm)
                            .padding(LogicalEdges::all(sp.lg))
                    } else {
                        LayoutStyle::default().display_none()
                    },
                );
                set_host_visible(ctx.window, self.table_host, show_table);
                set_host_visible(ctx.window, self.analytics_host, show_analytics);
            }
        }
    }

    fn sync_target_combobox(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        input: &ShellSyncInput<'_>,
    ) {
        let has_subs = !input.expanded_sub_wallets.is_empty();
        if self.last_combo_book_gen == input.book_gen
            && !has_subs
            && !self.last_combo_had_subs
            && self.last_locale == input.lang.current()
        {
            let selected = input
                .detail_target
                .and_then(|t| self.target_combo_items.borrow().iter().position(|x| x == t));
            self.target_combobox.set_selected(window, selected, theme);
            return;
        }
        self.last_combo_book_gen = input.book_gen;
        self.last_combo_had_subs = has_subs;

        let tr = input.lang.translate();
        let mut fp: u64 = 14_695_981_039_346_656_037 ^ (input.lang.current() as u64);
        for b in input.book.ordered_bundles() {
            fp = hash_u64_str(fp, b.id.as_str());
            fp = hash_u64_str(fp, b.name.as_str());
            fp = fp.wrapping_mul(1_099_511_628_211) ^ u64::from(b.pinned);
        }
        for w in input.book.ordered_wallets() {
            fp = hash_u64_bytes(fp, w.address.as_bytes());
            fp = hash_u64_str(fp, w.alias.as_str());
            let exp = input.expanded_sub_wallets.contains(&w.address);
            fp = fp.wrapping_mul(1_099_511_628_211) ^ (u64::from(w.pinned) | (u64::from(exp) << 1));
            if exp && let Some(st) = input.engine.state(w.address) {
                for sub in &st.sub_accounts {
                    fp = hash_u64_bytes(fp, sub.sub_account_user.as_bytes());
                    fp = hash_u64_str(fp, sub.name.as_str());
                }
            }
        }

        if self.last_combo_fp != fp {
            self.last_combo_fp = fp;
            let mut opts = Vec::new();
            let mut items = Vec::new();
            let sec_bundles = tr.text("widget.hyperliquid_wallet.overview.section_bundles");

            for b in input.book.ordered_bundles() {
                let mut opt = SelectOption::new(format_smolstr!("b:{}", b.id), b.name.clone())
                    .meta(sec_bundles.clone());
                if b.pinned {
                    opt = opt.icon(IconName::PinFill);
                }
                opts.push(opt);
                items.push(DetailTarget::Bundle(b.id.clone()));
            }
            for w in input.book.ordered_wallets() {
                let mut opt = SelectOption::new(
                    format_smolstr!("w:{}", w.address.to_hex()),
                    w.display_name(),
                )
                .meta(format_short_address(w.address));
                if w.pinned {
                    opt = opt.icon(IconName::PinFill);
                }
                opts.push(opt);
                items.push(DetailTarget::Wallet { address: w.address });

                if input.expanded_sub_wallets.contains(&w.address)
                    && let Some(st) = input.engine.state(w.address)
                {
                    let parent_lbl = w.display_name();
                    for sub in &st.sub_accounts {
                        let sub_name = if sub.name.is_empty() {
                            format_short_address(sub.sub_account_user)
                        } else {
                            sub.name.clone()
                        };
                        opts.push(
                            SelectOption::new(
                                format_smolstr!("s:{}", sub.sub_account_user.to_hex()),
                                format_smolstr!("↳ {sub_name}"),
                            )
                            .meta(parent_lbl.clone()),
                        );
                        items.push(DetailTarget::SubAccount {
                            parent: w.address,
                            sub: sub.sub_account_user,
                        });
                    }
                }
            }

            let selected = input
                .detail_target
                .and_then(|t| items.iter().position(|x| x == t));
            *self.target_combo_items.borrow_mut() = items;
            self.target_combobox
                .set_options(window, opts, selected, theme);
        } else {
            let selected = input
                .detail_target
                .and_then(|t| self.target_combo_items.borrow().iter().position(|x| x == t));
            self.target_combobox.set_selected(window, selected, theme);
        }
    }

    fn sync_master_toolbar(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        input: &ShellSyncInput<'_>,
    ) {
        let compact = input.viewport.master_toolbar_compact;
        if self.last_master_compact != Some(compact) {
            self.last_master_compact = Some(compact);
            bump_counter(|c| c.toolbar_rebuilds += 1);
            set_inline_slot_visible(window, self.master_add_full_slot, !compact);
            set_inline_slot_visible(window, self.master_add_compact_slot, compact);
            set_inline_slot_visible(window, self.master_tag_slot, !compact);
            set_inline_slot_visible(window, self.master_sort_slot, !compact);
            set_inline_slot_visible(window, self.master_filter_btn_slot, compact);
            if !compact {
                self.dismiss_master_filter(window);
            }
        }

        let tag_gen_changed =
            self.last_tags_book_gen != input.book_gen || self.last_locale != input.lang.current();
        if tag_gen_changed {
            self.last_tags_book_gen = input.book_gen;
            let tags = input.book.all_tags();
            let mut tags_fp = 14_695_981_039_346_656_037u64 ^ (input.lang.current() as u64);
            for t in &tags {
                tags_fp = hash_u64_str(tags_fp, t.as_str());
            }
            if self.last_tags_fp != tags_fp {
                self.last_tags_fp = tags_fp;
                let (opts, vals, sel) = build_tag_select_options(
                    input.lang,
                    &tags,
                    input.config.master_tag_filter.as_deref(),
                );
                *self.master_tag_values.borrow_mut() = vals;
                self.master_tag_select
                    .set_options(window, opts, Some(sel), theme);
            }
        }
        let sel = input
            .config
            .master_tag_filter
            .as_deref()
            .and_then(|cur| {
                self.master_tag_values
                    .borrow()
                    .iter()
                    .position(|v| v.as_deref() == Some(cur))
            })
            .unwrap_or(0);
        self.master_tag_select
            .set_selected(window, Some(sel), theme);

        self.master_sort_select.set_selected(
            window,
            Some(master_sort_to_index(input.config.master_sort_column)),
            theme,
        );
        self.overview_view_seg.set_selected(
            window,
            usize::from(input.config.overview_view_mode == OverviewViewMode::Cards),
            theme,
        );
        self.sync_master_search_value(window, input.master_search);
        self.sync_alerts_button(window, input.config.alerts.enabled, theme);
    }

    fn sync_detail_subtoolbar(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        input: &ShellSyncInput<'_>,
    ) {
        let sp = theme.spacing;
        let tab = input.detail_tab;
        let tier = input.viewport.toolbar_tier;
        let is_single = input
            .detail_target
            .is_some_and(DetailTarget::is_single_account);
        let pos_sub = input.config.positions_subtab;
        let act_sub = input.config.activity_subtab;
        let dex_count = input.dex_options.len();

        let layout_changed = self.last_detail_tab != Some(tab)
            || self.last_toolbar_tier != Some(tier)
            || self.last_single_account != Some(is_single)
            || self.last_positions_sub != Some(pos_sub)
            || self.last_activity_sub != Some(act_sub)
            || self.last_dex_count != Some(dex_count);

        if layout_changed {
            bump_counter(|c| c.toolbar_rebuilds += 1);
            self.last_detail_tab = Some(tab);
            self.last_toolbar_tier = Some(tier);
            self.last_single_account = Some(is_single);
            self.last_positions_sub = Some(pos_sub);
            self.last_activity_sub = Some(act_sub);
            self.last_dex_count = Some(dex_count);

            set_group_visible(
                window,
                self.positions_slot,
                tab == DomainTab::Positions,
                sp.xs,
            );
            set_group_visible(window, self.orders_slot, tab == DomainTab::Orders, sp.xs);
            set_group_visible(
                window,
                self.activity_slot,
                tab == DomainTab::Activity,
                sp.xs,
            );
            set_group_visible(
                window,
                self.analytics_slot,
                tab == DomainTab::Analytics,
                sp.xs,
            );

            let ultra = tier == ToolbarTier::UltraNarrow;
            let full = tier == ToolbarTier::Full;
            let mut has_overflow = false;

            match tab {
                DomainTab::Positions => {
                    set_inline_slot_visible(window, self.positions_sub_seg_slot, !ultra);
                    set_inline_slot_visible(window, self.positions_sub_sel_slot, ultra);
                    let show_dex = pos_sub == PositionsSubTab::Perps && dex_count > 0;
                    let show_dust = pos_sub == PositionsSubTab::Spot;
                    set_inline_slot_visible(window, self.dex_sel_slot, show_dex && full);
                    set_inline_slot_visible(window, self.dust_sel_slot, show_dust && full);
                    let show_search =
                        matches!(pos_sub, PositionsSubTab::Perps | PositionsSubTab::Spot);
                    set_search_slot_visible(window, self.positions_search_slot, show_search);
                    has_overflow = !full && (show_dex || show_dust);
                }
                DomainTab::Orders => {
                    set_inline_slot_visible(window, self.orders_sub_seg_slot, !ultra);
                    set_inline_slot_visible(window, self.orders_sub_sel_slot, ultra);
                    set_search_slot_visible(window, self.orders_search_slot, true);
                }
                DomainTab::Activity => {
                    set_inline_slot_visible(window, self.activity_sub_seg_slot, !ultra);
                    set_inline_slot_visible(window, self.activity_sub_sel_slot, ultra);
                    let is_live = act_sub == ActivitySubTab::LiveFeed;
                    set_inline_slot_visible(window, self.window_sel_slot, !is_live);
                    set_inline_slot_visible(window, self.feed_cat_sel_slot, is_live);
                }
                DomainTab::Analytics => {
                    set_inline_slot_visible(window, self.analytics_range_seg_slot, !ultra);
                    set_inline_slot_visible(window, self.analytics_range_sel_slot, ultra);
                    set_inline_slot_visible(
                        window,
                        self.analytics_series_seg_slot,
                        is_single && full,
                    );
                    set_inline_slot_visible(window, self.analytics_scope_seg_slot, full);
                    set_inline_slot_visible(window, self.analytics_dd_slot, !ultra);
                    has_overflow = !full;
                }
            }
            set_inline_slot_visible(window, self.overflow_btn_slot, has_overflow);
            if !has_overflow {
                self.dismiss_overflow(window);
            }
        }

        match tab {
            DomainTab::Positions => {
                let p_idx = PositionsSubTab::ALL
                    .iter()
                    .position(|&s| s == pos_sub)
                    .unwrap_or(0);
                self.positions_sub_seg.set_selected(window, p_idx, theme);
                self.positions_sub_sel
                    .set_selected(window, Some(p_idx), theme);

                let mut dex_fp = 14_695_981_039_346_656_037u64 ^ (input.lang.current() as u64);
                for d in input.dex_options {
                    dex_fp = hash_u64_str(dex_fp, d.as_str());
                }
                if self.last_dex_fp != dex_fp {
                    self.last_dex_fp = dex_fp;
                    let (opts, vals, sel) =
                        build_dex_select_options(input.lang, input.dex_options, input.dex_filter);
                    *self.dex_values.borrow_mut() = vals;
                    self.dex_select.set_options(window, opts, Some(sel), theme);
                } else {
                    let sel = input
                        .dex_filter
                        .and_then(|cur| {
                            self.dex_values
                                .borrow()
                                .iter()
                                .position(|v| v.as_deref() == Some(cur))
                        })
                        .unwrap_or(0);
                    self.dex_select.set_selected(window, Some(sel), theme);
                }

                let dust_idx = DustFilter::ALL
                    .iter()
                    .position(|&d| d == input.config.dust_filter)
                    .unwrap_or(1);
                self.dust_select.set_selected(window, Some(dust_idx), theme);
                self.sync_tab_search_value(window, DomainTab::Positions, input.coin_search);
            }
            DomainTab::Orders => {
                let o_idx = OrdersSubTab::ALL
                    .iter()
                    .position(|&s| s == input.config.orders_subtab)
                    .unwrap_or(0);
                self.orders_sub_seg.set_selected(window, o_idx, theme);
                self.orders_sub_sel.set_selected(window, Some(o_idx), theme);
                self.sync_tab_search_value(window, DomainTab::Orders, input.coin_search);
            }
            DomainTab::Activity => {
                let a_idx = ActivitySubTab::ALL
                    .iter()
                    .position(|&s| s == act_sub)
                    .unwrap_or(0);
                self.activity_sub_seg.set_selected(window, a_idx, theme);
                self.activity_sub_sel
                    .set_selected(window, Some(a_idx), theme);
                let w_idx = HistoryWindow::ALL
                    .iter()
                    .position(|&w| w == input.config.history_window)
                    .unwrap_or(1);
                self.window_select.set_selected(window, Some(w_idx), theme);
                self.feed_cat_select.set_selected(
                    window,
                    Some(usize::from(input.feed_category)),
                    theme,
                );
            }
            DomainTab::Analytics => {
                let r_idx = AnalyticsRange::ALL
                    .iter()
                    .position(|&r| r == input.config.analytics_range)
                    .unwrap_or(2);
                self.analytics_range_seg.set_selected(window, r_idx, theme);
                self.analytics_range_sel
                    .set_selected(window, Some(r_idx), theme);
                self.analytics_series_seg.set_selected(
                    window,
                    usize::from(
                        input.config.analytics_series == AnalyticsSeriesMode::CumulativePnl,
                    ),
                    theme,
                );
                self.analytics_scope_seg.set_selected(
                    window,
                    usize::from(input.config.analytics_scope == AnalyticsScopeMode::PerpOnly),
                    theme,
                );
                self.analytics_dd_btn.set_active(
                    window,
                    input.config.analytics_show_drawdown,
                    theme,
                );
            }
        }
    }

    pub fn sync_fault_banners(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        input: &ShellSyncInput<'_>,
    ) {
        let sp = theme.spacing;
        let tr = input.lang.translate();

        if input.book.wallets.is_empty() {
            if !self.last_banner_key.is_empty() {
                self.last_banner_key = SmolStr::default();
                let _ = window
                    .set_layout_style(self.banner_slot, LayoutStyle::default().display_none());
            }
            return;
        }

        if !input.venue_loaded {
            let key = format_smolstr!("disc:{}", input.lang.current() as u8);
            if self.last_banner_key != key {
                self.last_banner_key = key;
                let _ = window.set_layout_style(self.banner_slot, banner_slot_visible_layout(sp));
                self.fault_banner.set_content(
                    window,
                    AlertTone::Warning,
                    tr.text("widget.hyperliquid_wallet.error.disconnected_title"),
                    Some(tr.text("widget.hyperliquid_wallet.error.disconnected_desc")),
                    theme,
                );
                set_inline_slot_visible(window, self.banner_connect_btn_slot, true);
                set_inline_slot_visible(window, self.banner_conns_btn_slot, true);
                set_inline_slot_visible(window, self.banner_retry_btn_slot, false);
            }
            return;
        }

        if let Some((endpoint, cause)) = &input.focused_first_fault {
            let key = format_smolstr!("fault:{endpoint}:{cause}:{}", input.lang.current() as u8);
            if self.last_banner_key != key {
                self.last_banner_key = key;
                let _ = window.set_layout_style(self.banner_slot, banner_slot_visible_layout(sp));
                let msg = tr.format(
                    "widget.hyperliquid_wallet.error.endpoint_failed",
                    &[("endpoint", &endpoint.as_str()), ("cause", &cause.as_str())],
                );
                self.fault_banner
                    .set_content(window, AlertTone::Warning, msg, None, theme);
                self.banner_retry_btn.set_label(
                    window,
                    tr.text("widget.hyperliquid_wallet.error.retry_wallet"),
                );
                set_inline_slot_visible(window, self.banner_connect_btn_slot, false);
                set_inline_slot_visible(window, self.banner_conns_btn_slot, false);
                set_inline_slot_visible(window, self.banner_retry_btn_slot, true);
            }
            return;
        }

        if input.failed_wallet_count > 0 {
            let count = input.failed_wallet_count;
            let key = format_smolstr!("bulk:{count}:{}", input.lang.current() as u8);
            if self.last_banner_key != key {
                self.last_banner_key = key;
                let _ = window.set_layout_style(self.banner_slot, banner_slot_visible_layout(sp));
                let retry_lbl = if count == 1 {
                    tr.format(
                        "widget.hyperliquid_wallet.error.retry_failed_count_one",
                        &[("count", &count)],
                    )
                } else {
                    tr.format(
                        "widget.hyperliquid_wallet.error.retry_failed_count",
                        &[("count", &count)],
                    )
                };
                self.fault_banner.set_content(
                    window,
                    AlertTone::Warning,
                    retry_lbl.clone(),
                    None,
                    theme,
                );
                self.banner_retry_btn.set_label(window, retry_lbl);
                set_inline_slot_visible(window, self.banner_connect_btn_slot, false);
                set_inline_slot_visible(window, self.banner_conns_btn_slot, false);
                set_inline_slot_visible(window, self.banner_retry_btn_slot, true);
            }
            return;
        }

        if !self.last_banner_key.is_empty() {
            self.last_banner_key = SmolStr::default();
            let _ =
                window.set_layout_style(self.banner_slot, LayoutStyle::default().display_none());
        }
    }

    pub fn toggle_master_filter_popover(
        &mut self,
        ctx: &mut UiContext<'_>,
        config: &HyperliquidWalletConfig,
        book: &AddressBookDocument,
        lang: &LanguageState,
    ) {
        if let Some(pop) = self.master_filter_popover.take() {
            pop.dismiss(ctx.window);
            return;
        }
        let anchor = self.master_filter_btn.root();
        let tr = lang.translate();
        let tags = book.all_tags();
        let (tag_opts, tag_vals, tag_sel) =
            build_tag_select_options(lang, &tags, config.master_tag_filter.as_deref());
        let sort_opts = master_sort_options(lang);
        let sort_sel = master_sort_to_index(config.master_sort_column);

        let actions = Rc::clone(&self.actions);
        let dispatcher = self.dispatcher.clone();
        let a_dis = Rc::clone(&self.actions);
        let d_dis = self.dispatcher.clone();

        let handle = Popover::new()
            .side(PopupSide::Bottom)
            .align(PopupAlign::End)
            .width(px(OVERFLOW_POPOVER_W_PX))
            .a11y_label(tr.text("widget.hyperliquid_wallet.toolbar.more_actions"))
            .open_anchored(
                ctx,
                anchor,
                move |c, panel| {
                    let a_t = Rc::clone(&actions);
                    let d_t = dispatcher.clone();
                    let vals = tag_vals;
                    SettingRow::new(tr.text("widget.hyperliquid_wallet.toolbar.filter_tag"))
                        .mount_with(c, panel, |c2, slot| {
                            Select::new(tag_opts, Some(tag_sel))
                                .size(ControlSize::Xs)
                                .width(px(124.0))
                                .mount_with(c2, slot, move |idx| {
                                    let tag = vals.get(idx).cloned().flatten();
                                    push_action(&a_t, &d_t, ViewAction::SetTagFilter(tag));
                                });
                        });

                    let a_s = Rc::clone(&actions);
                    let d_s = dispatcher.clone();
                    SettingRow::new(tr.text("widget.hyperliquid_wallet.overview.sort_manual"))
                        .mount_with(c, panel, |c2, slot| {
                            Select::new(sort_opts, Some(sort_sel))
                                .size(ControlSize::Xs)
                                .width(px(124.0))
                                .mount_with(c2, slot, move |idx| {
                                    push_action(
                                        &a_s,
                                        &d_s,
                                        ViewAction::SetMasterSort(index_to_master_sort(idx)),
                                    );
                                });
                        });
                },
                Some(Box::new(move |_, _| {
                    push_action(&a_dis, &d_dis, ViewAction::MasterFilterPopoverDismissed);
                })),
            );
        self.master_filter_popover = Some(handle);
    }

    pub fn on_master_filter_dismissed(&mut self) {
        self.master_filter_popover = None;
    }

    pub fn dismiss_master_filter(&mut self, window: &mut Window) {
        if let Some(pop) = self.master_filter_popover.take() {
            pop.dismiss(window);
        }
    }

    pub fn toggle_overflow_popover(
        &mut self,
        ctx: &mut UiContext<'_>,
        detail_tab: DomainTab,
        config: &HyperliquidWalletConfig,
        dex_filter: Option<&str>,
        dex_options: &[SmolStr],
        is_single_account: bool,
        lang: &LanguageState,
    ) {
        if let Some(pop) = self.overflow_popover.take() {
            pop.dismiss(ctx.window);
            return;
        }
        let anchor = self.overflow_btn.root();
        let tr = lang.translate();
        let a_dis = Rc::clone(&self.actions);
        let d_dis = self.dispatcher.clone();
        let config = config.clone();
        let actions = Rc::clone(&self.actions);
        let dispatcher = self.dispatcher.clone();
        let dust_opts = dust_select_options(lang);
        let (dex_opts, dex_vals, dex_sel) = build_dex_select_options(lang, dex_options, dex_filter);
        let has_dex = !dex_options.is_empty();
        let series_opts = analytics_series_options(lang);
        let scope_opts = analytics_scope_options(lang);

        let handle = Popover::new()
            .side(PopupSide::Bottom)
            .align(PopupAlign::End)
            .width(px(OVERFLOW_POPOVER_W_PX))
            .a11y_label(tr.text("widget.hyperliquid_wallet.toolbar.more_actions"))
            .open_anchored(
                ctx,
                anchor,
                move |c, panel| {
                    if detail_tab == DomainTab::Positions
                        && config.positions_subtab == PositionsSubTab::Perps
                        && has_dex
                    {
                        let a_dx = Rc::clone(&actions);
                        let d_dx = dispatcher.clone();
                        SettingRow::new(tr.text("widget.hyperliquid_wallet.toolbar.filter_dex"))
                            .mount_with(c, panel, |c2, slot| {
                                Select::new(dex_opts, Some(dex_sel))
                                    .size(ControlSize::Xs)
                                    .width(px(116.0))
                                    .mount_with(c2, slot, move |idx| {
                                        let dex = dex_vals.get(idx).cloned().flatten();
                                        push_action(&a_dx, &d_dx, ViewAction::SetDexFilter(dex));
                                    });
                            });
                    }

                    if detail_tab == DomainTab::Positions
                        && config.positions_subtab == PositionsSubTab::Spot
                    {
                        let a_d = Rc::clone(&actions);
                        let d_d = dispatcher.clone();
                        SettingRow::new(tr.text("widget.hyperliquid_wallet.toolbar.dust_label"))
                            .mount_with(c, panel, |c2, slot| {
                                Select::new(
                                    dust_opts,
                                    DustFilter::ALL
                                        .iter()
                                        .position(|&x| x == config.dust_filter),
                                )
                                .size(ControlSize::Xs)
                                .width(px(116.0))
                                .mount_with(c2, slot, move |idx| {
                                    if let Some(&d) = DustFilter::ALL.get(idx) {
                                        push_action(&a_d, &d_d, ViewAction::SetDustFilter(d));
                                    }
                                });
                            });
                    }

                    if detail_tab == DomainTab::Analytics {
                        if is_single_account {
                            let a_sr = Rc::clone(&actions);
                            let d_sr = dispatcher.clone();
                            SettingRow::new(
                                tr.text("widget.hyperliquid_wallet.analytics.mode_equity"),
                            )
                            .mount_with(c, panel, |c2, slot| {
                                SegmentedControl::new(
                                    series_opts,
                                    usize::from(
                                        config.analytics_series
                                            == AnalyticsSeriesMode::CumulativePnl,
                                    ),
                                )
                                .size(ControlSize::Xs)
                                .mount_with(c2, slot, move |idx| {
                                    let mode = if idx == 1 {
                                        AnalyticsSeriesMode::CumulativePnl
                                    } else {
                                        AnalyticsSeriesMode::Equity
                                    };
                                    push_action(&a_sr, &d_sr, ViewAction::SetAnalyticsSeries(mode));
                                });
                            });
                        }

                        let a_sc = Rc::clone(&actions);
                        let d_sc = dispatcher.clone();
                        SettingRow::new(tr.text("widget.hyperliquid_wallet.analytics.scope_total"))
                            .mount_with(c, panel, |c2, slot| {
                                SegmentedControl::new(
                                    scope_opts,
                                    usize::from(
                                        config.analytics_scope == AnalyticsScopeMode::PerpOnly,
                                    ),
                                )
                                .size(ControlSize::Xs)
                                .mount_with(c2, slot, move |idx| {
                                    let mode = if idx == 1 {
                                        AnalyticsScopeMode::PerpOnly
                                    } else {
                                        AnalyticsScopeMode::TotalAccount
                                    };
                                    push_action(&a_sc, &d_sc, ViewAction::SetAnalyticsScope(mode));
                                });
                            });

                        let a_dd = Rc::clone(&actions);
                        let d_dd = dispatcher.clone();
                        SettingRow::new(
                            tr.text("widget.hyperliquid_wallet.analytics.chart_drawdown_toggle"),
                        )
                        .mount_with(c, panel, |c2, slot| {
                            Switch::new(config.analytics_show_drawdown)
                                .size(ControlSize::Xs)
                                .mount_with(c2, slot, move || {
                                    push_action(&a_dd, &d_dd, ViewAction::ToggleAnalyticsDrawdown);
                                });
                        });
                    }
                },
                Some(Box::new(move |_, _| {
                    push_action(&a_dis, &d_dis, ViewAction::OverflowPopoverDismissed);
                })),
            );
        self.overflow_popover = Some(handle);
    }

    pub fn on_overflow_dismissed(&mut self) {
        self.overflow_popover = None;
    }

    pub fn dismiss_overflow(&mut self, window: &mut Window) {
        if let Some(pop) = self.overflow_popover.take() {
            pop.dismiss(window);
        }
    }

    pub fn on_theme_or_locale(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        detail_tab: DomainTab,
        config: &HyperliquidWalletConfig,
    ) {
        let theme_arc = Arc::clone(&ctx.theme);
        let theme: &Theme = &theme_arc;
        let p = theme.palette;
        let tr = lang.translate();
        self.last_locale = lang.current();

        self.target_combobox.sync_theme(ctx.window, theme);
        self.target_combobox.set_placeholder(
            ctx.window,
            tr.text("widget.hyperliquid_wallet.detail.target_placeholder"),
        );

        self.banner_connect_btn.sync_theme(ctx.window, theme);
        self.banner_connect_btn.set_label(
            ctx.window,
            tr.text("widget.hyperliquid_wallet.error.connect_hyperliquid"),
        );
        self.banner_conns_btn.sync_theme(ctx.window, theme);
        self.banner_conns_btn.set_label(
            ctx.window,
            tr.text("widget.hyperliquid_wallet.error.open_connections"),
        );
        self.banner_retry_btn.sync_theme(ctx.window, theme);

        let title_ts = single_line_ts(
            theme,
            TextRole::SectionTitle,
            p.text_primary,
            TextAlign::Center,
        );
        let desc_ts = single_line_ts(theme, TextRole::Body, p.text_muted, TextAlign::Center);
        self.empty_title.set_text_content(
            ctx.window,
            TextContent::styled(
                tr.text("widget.hyperliquid_wallet.empty.no_wallets_title"),
                title_ts.clone(),
            ),
        );
        self.empty_desc.set_text_content(
            ctx.window,
            TextContent::styled(
                tr.text("widget.hyperliquid_wallet.empty.no_wallets_desc"),
                desc_ts.clone(),
            ),
        );
        self.empty_add_btn.sync_theme(ctx.window, theme);
        self.empty_add_btn.set_label(
            ctx.window,
            tr.text("widget.hyperliquid_wallet.empty.add_wallet_cta"),
        );

        let add_lbl = tr.text("widget.hyperliquid_wallet.overview.add_manage");
        self.master_add_full_btn.sync_theme(ctx.window, theme);
        self.master_add_full_btn
            .set_label(ctx.window, add_lbl.clone());
        self.master_add_compact_btn.sync_theme(ctx.window, theme);
        self.master_add_compact_btn
            .set_label(ctx.window, add_lbl.clone());
        ctx.window
            .set_tooltip(self.master_add_compact_btn.root(), Some(add_lbl));

        self.master_sort_select.set_options(
            ctx.window,
            master_sort_options(lang),
            Some(master_sort_to_index(config.master_sort_column)),
            theme,
        );
        self.master_search_input.set_placeholder(
            ctx.window,
            tr.text("widget.hyperliquid_wallet.overview.search_placeholder"),
            theme,
        );
        self.master_filter_btn.sync_theme(ctx.window, theme);
        let more_tip = tr.text("widget.hyperliquid_wallet.toolbar.more_actions");
        ctx.window
            .set_tooltip(self.master_filter_btn.root(), Some(more_tip.clone()));
        self.overview_view_seg.sync_theme(ctx.window, theme);
        self.overview_view_seg.set_labels(
            ctx.window,
            &[
                tr.text("widget.hyperliquid_wallet.toolbar.view_table"),
                tr.text("widget.hyperliquid_wallet.toolbar.view_cards"),
            ],
        );
        self.alerts_btn.sync_theme(ctx.window, theme);
        let al_tip = tr.text("widget.hyperliquid_wallet.toolbar.alerts");
        self.alerts_btn.set_label(ctx.window, al_tip.clone());
        ctx.window.set_tooltip(self.alerts_btn.root(), Some(al_tip));

        let active_idx = detail_tab.index();
        for (idx, (&tab_node, &tab)) in self
            .detail_tab_bar
            .tabs()
            .iter()
            .zip(DomainTab::ALL.iter())
            .enumerate()
        {
            let active = idx == active_idx;
            let label = tr.text(tab.label_key());
            let (vis, fg) = underline_tab_visual(theme, active, false);
            let _ = ctx.window.set_visual_style(tab_node, vis);
            ctx.window
                .set_state_style(tab_node, underline_tab_state_style(theme, active));
            ctx.window.set_a11y_label(tab_node, label.clone());
            ctx.window.set_a11y_selected(tab_node, Some(active));
            let tab_children = ctx.window.children(tab_node);
            if let Some(&row_node) = tab_children.first()
                && let Some(&lbl_node) = ctx.window.children(row_node).first()
            {
                let ts = theme.text_style(ControlSize::Xs.text_role(), fg);
                ctx.window
                    .set_text_content(lbl_node, TextContent::styled(label, ts));
            }
            if let Some(&ind_node) = tab_children.get(1) {
                let _ = ctx
                    .window
                    .set_visual_style(ind_node, underline_tab_indicator_visual(theme, active));
            }
        }
        self.detail_tab_bar
            .set_active(ctx.window, active_idx, theme);
        self.detail_close_btn.sync_theme(ctx.window, theme);
        let close_tip = tr.text("widget.hyperliquid_wallet.detail.close_tooltip");
        self.detail_close_btn
            .set_label(ctx.window, close_tip.clone());
        ctx.window
            .set_tooltip(self.detail_close_btn.root(), Some(close_tip));

        let pos_labels: Vec<SmolStr> = PositionsSubTab::ALL
            .iter()
            .map(|s| tr.text(s.label_key()))
            .collect();
        self.positions_sub_seg.sync_theme(ctx.window, theme);
        self.positions_sub_seg.set_labels(ctx.window, &pos_labels);
        self.positions_sub_sel.set_options(
            ctx.window,
            positions_sub_select_options(lang),
            PositionsSubTab::ALL
                .iter()
                .position(|&s| s == config.positions_subtab),
            theme,
        );
        self.dust_select.set_options(
            ctx.window,
            dust_select_options(lang),
            DustFilter::ALL
                .iter()
                .position(|&d| d == config.dust_filter),
            theme,
        );
        let search_coin_ph = tr.text("widget.hyperliquid_wallet.toolbar.search_coin");
        self.positions_search
            .set_placeholder(ctx.window, search_coin_ph.clone(), theme);

        let ord_labels: Vec<SmolStr> = OrdersSubTab::ALL
            .iter()
            .map(|s| tr.text(s.label_key()))
            .collect();
        self.orders_sub_seg.sync_theme(ctx.window, theme);
        self.orders_sub_seg.set_labels(ctx.window, &ord_labels);
        self.orders_sub_sel.set_options(
            ctx.window,
            orders_sub_select_options(lang),
            OrdersSubTab::ALL
                .iter()
                .position(|&s| s == config.orders_subtab),
            theme,
        );
        self.orders_search
            .set_placeholder(ctx.window, search_coin_ph, theme);

        let act_labels: Vec<SmolStr> = ActivitySubTab::ALL
            .iter()
            .map(|s| tr.text(s.label_key()))
            .collect();
        self.activity_sub_seg.sync_theme(ctx.window, theme);
        self.activity_sub_seg.set_labels(ctx.window, &act_labels);
        self.activity_sub_sel.set_options(
            ctx.window,
            activity_sub_select_options(lang),
            ActivitySubTab::ALL
                .iter()
                .position(|&s| s == config.activity_subtab),
            theme,
        );
        self.window_select.set_options(
            ctx.window,
            history_window_options(lang),
            HistoryWindow::ALL
                .iter()
                .position(|&w| w == config.history_window),
            theme,
        );
        self.feed_cat_select
            .set_options(ctx.window, feed_category_options(lang), Some(0), theme);

        let range_labels: Vec<SmolStr> = AnalyticsRange::ALL
            .iter()
            .map(|r| tr.text(r.label_key()))
            .collect();
        self.analytics_range_seg.sync_theme(ctx.window, theme);
        self.analytics_range_seg
            .set_labels(ctx.window, &range_labels);
        self.analytics_range_sel.set_options(
            ctx.window,
            analytics_range_select_options(lang),
            AnalyticsRange::ALL
                .iter()
                .position(|&r| r == config.analytics_range),
            theme,
        );
        self.analytics_series_seg.sync_theme(ctx.window, theme);
        self.analytics_series_seg.set_labels(
            ctx.window,
            &[
                tr.text("widget.hyperliquid_wallet.analytics.mode_equity"),
                tr.text("widget.hyperliquid_wallet.analytics.mode_cum_pnl"),
            ],
        );
        self.analytics_scope_seg.sync_theme(ctx.window, theme);
        self.analytics_scope_seg.set_labels(
            ctx.window,
            &[
                tr.text("widget.hyperliquid_wallet.analytics.scope_total"),
                tr.text("widget.hyperliquid_wallet.analytics.scope_perp"),
            ],
        );
        self.analytics_dd_btn.sync_theme(ctx.window, theme);
        self.analytics_dd_btn.set_label(
            ctx.window,
            tr.text("widget.hyperliquid_wallet.analytics.chart_drawdown_toggle"),
        );

        self.overflow_btn.sync_theme(ctx.window, theme);
        ctx.window
            .set_tooltip(self.overflow_btn.root(), Some(more_tip));

        self.detail_empty_bundle_title.set_text_content(
            ctx.window,
            TextContent::styled(
                tr.text("widget.hyperliquid_wallet.detail.empty_bundle_title"),
                title_ts,
            ),
        );
        self.detail_empty_bundle_desc.set_text_content(
            ctx.window,
            TextContent::styled(
                tr.text("widget.hyperliquid_wallet.detail.empty_bundle_desc"),
                desc_ts,
            ),
        );

        self.last_combo_fp = 0;
        self.last_combo_book_gen = u64::MAX;
        self.last_combo_had_subs = false;
        self.last_tags_fp = 0;
        self.last_tags_book_gen = u64::MAX;
        self.last_dex_fp = 0;
        self.last_banner_key = SmolStr::default();
    }
}

fn banner_slot_visible_layout(sp: SpacingTokens) -> LayoutStyle {
    LayoutStyle::default()
        .column()
        .width_percent(1.0)
        .padding(LogicalEdges::new(sp.xs, sp.xs, px(0.0), sp.xs))
        .gap(px(0.0), sp.xs)
        .flex_shrink(0.0)
}

fn fill_column_layout() -> LayoutStyle {
    LayoutStyle::default()
        .column()
        .fill()
        .min_size(px(0.0), px(0.0))
        .overflow_hidden()
}

fn left_list_host_layout() -> LayoutStyle {
    LayoutStyle::default()
        .column()
        .width(px(LEFT_LIST_WIDTH_PX))
        .height_percent(1.0)
        .flex_shrink(0.0)
        .overflow_hidden()
}

fn inline_slot_layout() -> LayoutStyle {
    LayoutStyle::default().row().align_center().flex_shrink(0.0)
}

fn inline_group_layout(gap: ui::math::LogicalPx) -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .flex_grow(1.0)
        .flex_shrink(1.0)
        .min_width(px(0.0))
        .align_center()
        .gap(gap, px(0.0))
        .overflow_hidden()
}

fn set_inline_slot_visible(window: &mut Window, node: NodeId, visible: bool) {
    let _ = window.set_layout_style(
        node,
        if visible {
            inline_slot_layout()
        } else {
            LayoutStyle::default().display_none()
        },
    );
}

fn set_group_visible(window: &mut Window, node: NodeId, visible: bool, gap: ui::math::LogicalPx) {
    let _ = window.set_layout_style(
        node,
        if visible {
            inline_group_layout(gap)
        } else {
            LayoutStyle::default().display_none()
        },
    );
}

fn set_search_slot_visible(window: &mut Window, node: NodeId, visible: bool) {
    let _ = window.set_layout_style(
        node,
        if visible {
            LayoutStyle::default()
                .width(px(DETAIL_SEARCH_W_PX))
                .flex_shrink(1.0)
                .min_width(px(64.0))
        } else {
            LayoutStyle::default().display_none()
        },
    );
}

fn set_host_visible(window: &mut Window, node: NodeId, visible: bool) {
    let _ = window.set_layout_style(
        node,
        if visible {
            fill_column_layout()
        } else {
            LayoutStyle::default().display_none()
        },
    );
}

fn stage_layer_layout() -> LayoutStyle {
    LayoutStyle::default()
        .column()
        .absolute()
        .inset_all(px(0.0))
        .overflow_hidden()
}

fn set_stage_layer_visible(window: &mut Window, node: NodeId, visible: bool) {
    let _ = window.set_node_opacity_paint_only(node, if visible { 1.0 } else { 0.0 });
    window.set_pointer_transparent(node, !visible);
    window.set_a11y_hidden(node, !visible);
    if !visible && let Some(mut cur) = window.focused_node() {
        loop {
            if cur == node {
                window.blur_focus();
                break;
            }
            let Some(p) = window.parent(cur) else {
                break;
            };
            cur = p;
        }
    }
}

pub(crate) fn single_line_ts(
    theme: &Theme,
    role: TextRole,
    color: Color,
    align: TextAlign,
) -> TextStyle {
    let mut ts = theme.text_style(role, color);
    ts.align = align;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

fn detail_tab_items(lang: &LanguageState) -> Vec<TabItem> {
    DomainTab::ALL
        .iter()
        .map(|tab| TabItem::new(tab.label_key(), lang.text(tab.label_key())))
        .collect()
}

fn master_sort_options(lang: &LanguageState) -> Vec<SelectOption> {
    let mut out = Vec::with_capacity(1 + MasterSortColumn::ALL.len());
    out.push(SelectOption::new(
        "manual",
        lang.text("widget.hyperliquid_wallet.overview.sort_manual"),
    ));
    for col in MasterSortColumn::ALL {
        out.push(SelectOption::new(
            col.label_key(),
            lang.text(col.label_key()),
        ));
    }
    out
}

const fn master_sort_to_index(col: Option<MasterSortColumn>) -> usize {
    match col {
        None => 0,
        Some(MasterSortColumn::Name) => 1,
        Some(MasterSortColumn::Equity) => 2,
        Some(MasterSortColumn::Upnl) => 3,
        Some(MasterSortColumn::MarginUsage) => 4,
        Some(MasterSortColumn::Positions) => 5,
        Some(MasterSortColumn::Carry24h) => 6,
    }
}

const fn index_to_master_sort(idx: usize) -> Option<MasterSortColumn> {
    match idx {
        1 => Some(MasterSortColumn::Name),
        2 => Some(MasterSortColumn::Equity),
        3 => Some(MasterSortColumn::Upnl),
        4 => Some(MasterSortColumn::MarginUsage),
        5 => Some(MasterSortColumn::Positions),
        6 => Some(MasterSortColumn::Carry24h),
        _ => None,
    }
}

fn build_tag_select_options(
    lang: &LanguageState,
    tags: &[SmolStr],
    current: Option<&str>,
) -> (Vec<SelectOption>, Vec<Option<SmolStr>>, usize) {
    let mut opts = Vec::with_capacity(tags.len() + 1);
    let mut vals = Vec::with_capacity(tags.len() + 1);
    opts.push(SelectOption::new(
        "all",
        lang.text("widget.hyperliquid_wallet.toolbar.filter_all_tags"),
    ));
    vals.push(None);
    let mut sel = 0usize;
    for tag in tags {
        if current.is_some_and(|c| c.eq_ignore_ascii_case(tag.as_str())) {
            sel = vals.len();
        }
        opts.push(SelectOption::new(tag.clone(), tag.clone()));
        vals.push(Some(tag.clone()));
    }
    (opts, vals, sel)
}

fn build_dex_select_options(
    lang: &LanguageState,
    dex_options: &[SmolStr],
    current: Option<&str>,
) -> (Vec<SelectOption>, Vec<Option<SmolStr>>, usize) {
    let mut opts = Vec::with_capacity(dex_options.len() + 2);
    let mut vals = Vec::with_capacity(dex_options.len() + 2);
    opts.push(SelectOption::new(
        "all",
        lang.text("widget.hyperliquid_wallet.toolbar.filter_all_dexes"),
    ));
    vals.push(None);
    let mut sel = 0usize;
    if !dex_options.is_empty() && !dex_options.iter().any(|d| d.as_str() == "core") {
        if current == Some("core") {
            sel = vals.len();
        }
        opts.push(SelectOption::new(
            "core",
            lang.text("widget.hyperliquid_wallet.positions.dex_core"),
        ));
        vals.push(Some(SmolStr::new_static("core")));
    }
    for dex in dex_options {
        if current == Some(dex.as_str()) {
            sel = vals.len();
        }
        let lbl = if dex.as_str() == "core" {
            lang.text("widget.hyperliquid_wallet.positions.dex_core")
        } else {
            dex.clone()
        };
        opts.push(SelectOption::new(dex.clone(), lbl));
        vals.push(Some(dex.clone()));
    }
    (opts, vals, sel)
}

fn positions_sub_seg_options(lang: &LanguageState) -> Vec<SegmentedOption> {
    PositionsSubTab::ALL
        .iter()
        .map(|s| SegmentedOption::new(s.label_key(), lang.text(s.label_key())))
        .collect()
}

fn positions_sub_select_options(lang: &LanguageState) -> Vec<SelectOption> {
    PositionsSubTab::ALL
        .iter()
        .map(|s| SelectOption::new(s.label_key(), lang.text(s.label_key())))
        .collect()
}

fn dust_select_options(lang: &LanguageState) -> Vec<SelectOption> {
    DustFilter::ALL
        .iter()
        .map(|d| SelectOption::new(d.label_key(), lang.text(d.label_key())))
        .collect()
}

fn orders_sub_seg_options(lang: &LanguageState) -> Vec<SegmentedOption> {
    OrdersSubTab::ALL
        .iter()
        .map(|s| SegmentedOption::new(s.label_key(), lang.text(s.label_key())))
        .collect()
}

fn orders_sub_select_options(lang: &LanguageState) -> Vec<SelectOption> {
    OrdersSubTab::ALL
        .iter()
        .map(|s| SelectOption::new(s.label_key(), lang.text(s.label_key())))
        .collect()
}

fn activity_sub_seg_options(lang: &LanguageState) -> Vec<SegmentedOption> {
    ActivitySubTab::ALL
        .iter()
        .map(|s| SegmentedOption::new(s.label_key(), lang.text(s.label_key())))
        .collect()
}

fn activity_sub_select_options(lang: &LanguageState) -> Vec<SelectOption> {
    ActivitySubTab::ALL
        .iter()
        .map(|s| SelectOption::new(s.label_key(), lang.text(s.label_key())))
        .collect()
}

fn history_window_options(lang: &LanguageState) -> Vec<SelectOption> {
    HistoryWindow::ALL
        .iter()
        .map(|w| SelectOption::new(w.label_key(), lang.text(w.label_key())))
        .collect()
}

fn feed_category_options(lang: &LanguageState) -> Vec<SelectOption> {
    vec![
        SelectOption::new(
            "all",
            lang.text("widget.hyperliquid_wallet.activity.cat_all"),
        ),
        SelectOption::new(
            "fills",
            lang.text("widget.hyperliquid_wallet.activity.cat_fills"),
        ),
        SelectOption::new(
            "liq_flips",
            lang.text("widget.hyperliquid_wallet.activity.cat_liq_flips"),
        ),
        SelectOption::new(
            "twap",
            lang.text("widget.hyperliquid_wallet.activity.cat_twap"),
        ),
        SelectOption::new(
            "transfers",
            lang.text("widget.hyperliquid_wallet.activity.cat_transfers"),
        ),
    ]
}

fn analytics_range_seg_options(lang: &LanguageState) -> Vec<SegmentedOption> {
    AnalyticsRange::ALL
        .iter()
        .map(|r| SegmentedOption::new(r.label_key(), lang.text(r.label_key())))
        .collect()
}

fn analytics_range_select_options(lang: &LanguageState) -> Vec<SelectOption> {
    AnalyticsRange::ALL
        .iter()
        .map(|r| SelectOption::new(r.label_key(), lang.text(r.label_key())))
        .collect()
}

fn analytics_series_options(lang: &LanguageState) -> Vec<SegmentedOption> {
    vec![
        SegmentedOption::new(
            "equity",
            lang.text("widget.hyperliquid_wallet.analytics.mode_equity"),
        ),
        SegmentedOption::new(
            "pnl",
            lang.text("widget.hyperliquid_wallet.analytics.mode_cum_pnl"),
        ),
    ]
}

fn analytics_scope_options(lang: &LanguageState) -> Vec<SegmentedOption> {
    vec![
        SegmentedOption::new(
            "total",
            lang.text("widget.hyperliquid_wallet.analytics.scope_total"),
        ),
        SegmentedOption::new(
            "perp",
            lang.text("widget.hyperliquid_wallet.analytics.scope_perp"),
        ),
    ]
}

fn hash_u64_str(h: u64, s: &str) -> u64 {
    hash_u64_bytes(h, s.as_bytes())
}

fn hash_u64_bytes(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(1_099_511_628_211);
    }
    h ^= 0xff;
    h.wrapping_mul(1_099_511_628_211)
}

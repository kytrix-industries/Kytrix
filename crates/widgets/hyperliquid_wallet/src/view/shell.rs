use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use data_core::address::EvmAddress;
use i18n::locale::Locale;
use market_model::hyperliquid::{HyperliquidUserAbstraction, HyperliquidUserRole};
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
        icon::{Icon, IconName},
        input::{SearchInput, SearchInputHandle},
        overlay::{Popover, PopoverHandle},
        pane::PaneToolbar,
        select::{Combobox, ComboboxHandle, Select, SelectHandle, SelectOption},
        surface::Separator,
        tabs::{
            TabBar, TabBarHandle, TabItem, underline_tab_indicator_visual,
            underline_tab_state_style, underline_tab_visual,
        },
        text::{RetainedTextHandle, RetainedTextMode},
        toggle::{Switch, SwitchHandle},
        virtual_list::{
            RowBindMeta, RowClickKind, RowExtent, RowSlot, RowSlotHost, VirtualList,
            VirtualListConfig, VirtualListHandle,
        },
    },
    event::{KeyCode, PointerButton},
    interaction::{EventPhase, PopupAlign, PopupSide, Propagation, RoutedEvent},
    math::{LogicalEdges, clamp_f32, px},
    runtime::types::Dispatcher,
    style::{Cursor, LayoutStyle, NodeStateStyle, StateStyleTarget, VisualStyle},
    text::shaper::{TextAlign, TextContent, TextOverflow, TextStyle, TextWrap},
    theme::{ControlSize, IconSize, TextRole, Theme},
    tree::NodeId,
};
use widget::{header::mount_leading_header, services::LanguageState};

use crate::{
    address_book::{AddressBookDocument, BundleId, MAX_REALTIME_WS_SLOTS, MAX_WALLETS},
    config::{
        ActiveScope, ActivitySubTab, AnalyticsRange, AnalyticsScopeMode, AnalyticsSeriesMode,
        DomainTab, DustFilter, HistoryWindow, HyperliquidWalletConfig, OrdersSubTab,
        OverviewViewMode, PositionsSubTab,
    },
    coordinator::WsSlotAllocationSnapshot,
    engine::{WalletEngine, ascii_contains_ignore_case},
    format::{PrivacyMask, format_leverage, format_pct, format_short_address},
    model::{
        EffectiveStreamKind, ScopeAggregateSnapshot, WalletAccountState, WalletStreamStatus,
        dec_to_f64,
    },
    view::{
        actions::{ActionSink, ViewAction, push_action},
        badge_sync::StreamBadge,
    },
    viewport::{SIDEBAR_WIDTH_PX, ToolbarTier, ViewportLayout, WidthTier},
};

pub const SIDEBAR_ROW_H_PX: f32 = 42.0;
const SIDEBAR_SECTION_H_PX: f32 = 22.0;
const SIDEBAR_OVERSCAN: usize = 2;
const SIDEBAR_WARM_EXTENT_PX: f32 = 34.0;
const SCOPE_COMBO_W_PX: f32 = 128.0;
const SUBTAB_SELECT_W_PX: f32 = 108.0;
const SEARCH_INPUT_W_PX: f32 = 108.0;
const OVERFLOW_POPOVER_W_PX: f32 = 280.0;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum ScopeComboTarget {
    Bundle(BundleId),
    Wallet(EvmAddress),
    SubAccount { master: EvmAddress, sub: EvmAddress },
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
enum SidebarEntryKey {
    BundlesHeader,
    WalletsHeader,
    Bundle(BundleId),
    Wallet(EvmAddress),
    SubAccount { master: EvmAddress, sub: EvmAddress },
}

#[derive(Clone, Debug)]
enum SidebarEntryKind {
    SectionHeader {
        label: SmolStr,
    },
    Bundle {
        id: BundleId,
        name: SmolStr,
        sub_meta: SmolStr,
        color_slot: u8,
        pinned: bool,
        nav_usd: f64,
        selected: bool,
    },
    Wallet {
        address: EvmAddress,
        label: SmolStr,
        sub_meta: SmolStr,
        color_slot: u8,
        pinned: bool,
        nav_usd: f64,
        has_subs: bool,
        subs_expanded: bool,
        selected: bool,
        stream: WalletStreamStatus,
    },
    SubAccount {
        label: SmolStr,
        sub_meta: SmolStr,
        nav_usd: f64,
        selected: bool,
    },
}

struct SidebarBindCtx<'a> {
    actions: &'a ActionSink,
    dispatcher: &'a Dispatcher,
    mask: PrivacyMask,
    now_ms: i64,
    lang: &'a LanguageState,
    deselect_hint: SmolStr,
}

struct SidebarRowSlot {
    row_node: NodeId,
    section_inner: NodeId,
    section_text: RetainedTextHandle,
    item_inner: NodeId,
    color_stripe: NodeId,
    chevron_btn: NodeId,
    chevron_icon: NodeId,
    pin_icon: NodeId,
    label: RetainedTextHandle,
    sub_meta: RetainedTextHandle,
    nav: RetainedTextHandle,
    badge_wrap: NodeId,
    stream_badge: StreamBadge,
    bound_chevron_wallet: Rc<Cell<Option<EvmAddress>>>,
    action_ctx: Rc<RefCell<Option<(ActionSink, Dispatcher)>>>,
    last_is_header: Option<bool>,
    last_selected: Option<bool>,
    last_has_chevron: bool,
    last_subs_expanded: bool,
    last_has_pin: bool,
    last_has_badge: bool,
    last_is_sub: bool,
    last_color: Option<Color>,
    last_tip: SmolStr,
    last_a11y_label: SmolStr,
    last_row_index: Option<usize>,
}

impl RowSlot for SidebarRowSlot {
    type Item<'a> = &'a SidebarEntryKind;
    type Context<'a> = SidebarBindCtx<'a>;

    fn mount_slot(ctx: &mut UiContext<'_>, host: RowSlotHost) -> Self {
        mount_sidebar_slot(ctx, host.row_node)
    }

    fn bind_slot(
        &mut self,
        ctx: &mut UiContext<'_>,
        meta: &RowBindMeta,
        item: Self::Item<'_>,
        user: &mut Self::Context<'_>,
    ) {
        if self.action_ctx.borrow().is_none() {
            *self.action_ctx.borrow_mut() =
                Some((Rc::clone(user.actions), user.dispatcher.clone()));
        }
        let theme_arc = Arc::clone(&ctx.theme);
        let theme: &Theme = &theme_arc;
        let p = theme.palette;
        let tr = user.lang.translate();

        if let SidebarEntryKind::SectionHeader { label } = item {
            if self.last_is_header != Some(true) {
                self.last_is_header = Some(true);
                self.last_selected = None;
                self.bound_chevron_wallet.set(None);
                let _ = ctx.window.set_layout_style(
                    self.section_inner,
                    sidebar_section_inner_layout(theme.spacing.sm),
                );
                let _ = ctx
                    .window
                    .set_layout_style(self.item_inner, LayoutStyle::default().display_none());
                let _ = ctx
                    .window
                    .set_visual_style(self.row_node, VisualStyle::default());
                ctx.window
                    .set_state_style(self.row_node, NodeStateStyle::default());
                ctx.set_cursor(self.row_node, Cursor::Default);
                ctx.window.set_a11y_selected(self.row_node, None);
                if !self.last_tip.is_empty() {
                    self.last_tip = SmolStr::default();
                    ctx.window.clear_tooltip(self.row_node);
                }
            }
            let sec_ts = single_line_ts(theme, TextRole::Meta, p.text_dim, TextAlign::Start);
            self.section_text
                .set_text_content(ctx.window, TextContent::styled(label.clone(), sec_ts));
            if !meta.slot_reused
                || self.last_row_index != Some(meta.row_index)
                || self.last_a11y_label != *label
            {
                self.last_row_index = Some(meta.row_index);
                self.last_a11y_label = label.clone();
                ctx.window
                    .set_a11y(self.row_node, accesskit::Role::Heading, label.clone(), None);
            }
            return;
        }

        if self.last_is_header != Some(false) {
            self.last_is_header = Some(false);
            self.last_selected = None;
            let _ = ctx
                .window
                .set_layout_style(self.section_inner, LayoutStyle::default().display_none());
            let _ = ctx
                .window
                .set_layout_style(self.item_inner, sidebar_item_inner_layout(self.last_is_sub));
            ctx.set_cursor(self.row_node, Cursor::Pointer);
        }
        let window = &mut *ctx.window;

        let (
            chevron_wallet,
            label_txt,
            sub_meta_txt,
            nav_txt,
            stripe_color,
            pinned,
            has_subs,
            subs_expanded,
            is_sub,
            selected,
            stream_opt,
        ) = match item {
            SidebarEntryKind::SectionHeader { .. } => unreachable!(),
            SidebarEntryKind::Bundle {
                name,
                sub_meta,
                color_slot,
                pinned,
                nav_usd,
                selected,
                ..
            } => (
                None,
                name.clone(),
                sub_meta.clone(),
                user.mask.compact_usd(*nav_usd),
                Some(p.follow_groups[(*color_slot as usize) % p.follow_groups.len()].dot),
                *pinned,
                false,
                false,
                false,
                *selected,
                None,
            ),
            SidebarEntryKind::Wallet {
                address,
                label,
                sub_meta,
                color_slot,
                pinned,
                nav_usd,
                has_subs,
                subs_expanded,
                selected,
                stream,
            } => (
                has_subs.then_some(*address),
                label.clone(),
                sub_meta.clone(),
                user.mask.compact_usd(*nav_usd),
                Some(p.follow_groups[(*color_slot as usize) % p.follow_groups.len()].dot),
                *pinned,
                *has_subs,
                *subs_expanded,
                false,
                *selected,
                Some(stream),
            ),
            SidebarEntryKind::SubAccount {
                label,
                sub_meta,
                nav_usd,
                selected,
            } => (
                None,
                format_smolstr!("↳ {label}"),
                sub_meta.clone(),
                user.mask.compact_usd(*nav_usd),
                None,
                false,
                false,
                false,
                true,
                *selected,
                None,
            ),
        };

        self.bound_chevron_wallet.set(chevron_wallet);

        if self.last_selected != Some(selected) {
            self.last_selected = Some(selected);
            window.set_a11y_selected(self.row_node, Some(selected));
            let bg = if selected {
                p.accent_soft
            } else {
                Color::TRANSPARENT
            };
            let _ = window.set_visual_style(
                self.row_node,
                VisualStyle::default()
                    .with_background(bg)
                    .with_radius(theme.radius.base),
            );
            let hover = if selected {
                p.accent_soft_hover
            } else {
                p.hover_veil
            };
            let press = if selected {
                p.accent_soft_press
            } else {
                p.active_veil
            };
            window.set_state_style(
                self.row_node,
                NodeStateStyle::default()
                    .with_rest(StateStyleTarget::default().with_fill(bg))
                    .with_hover(StateStyleTarget::default().with_fill(hover))
                    .with_pressed(StateStyleTarget::default().with_fill(press))
                    .with_focus_ring(theme.focus_ring()),
            );
        }

        let next_tip = if selected {
            user.deselect_hint.clone()
        } else {
            SmolStr::default()
        };
        if self.last_tip != next_tip {
            self.last_tip = next_tip.clone();
            if next_tip.is_empty() {
                window.clear_tooltip(self.row_node);
            } else {
                window.set_tooltip(self.row_node, Some(next_tip));
            }
        }

        if self.last_is_sub != is_sub {
            self.last_is_sub = is_sub;
            let _ = window.set_layout_style(self.item_inner, sidebar_item_inner_layout(is_sub));
            let _ = window.set_layout_style(
                self.color_stripe,
                if is_sub {
                    LayoutStyle::default().display_none()
                } else {
                    sidebar_color_stripe_layout()
                },
            );
        }
        if let Some(col) = stripe_color
            && self.last_color != Some(col)
        {
            self.last_color = Some(col);
            let _ = window.set_visual_style(
                self.color_stripe,
                VisualStyle::default()
                    .with_background(col)
                    .with_radius(theme.radius.pill),
            );
        }
        if self.last_has_chevron != has_subs {
            self.last_has_chevron = has_subs;
            let _ = window.set_layout_style(
                self.chevron_btn,
                if has_subs {
                    sidebar_chevron_layout()
                } else {
                    LayoutStyle::default().display_none()
                },
            );
            window.set_pointer_transparent(self.chevron_btn, !has_subs);
            if has_subs {
                self.last_subs_expanded = subs_expanded;
                let ic = if subs_expanded {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                };
                Icon::new(ic)
                    .icon_size(IconSize::Xs)
                    .color(p.text_muted)
                    .update_node(window, self.chevron_icon, p.text_muted);
            }
        } else if has_subs && self.last_subs_expanded != subs_expanded {
            self.last_subs_expanded = subs_expanded;
            let ic = if subs_expanded {
                IconName::ChevronDown
            } else {
                IconName::ChevronRight
            };
            Icon::new(ic)
                .icon_size(IconSize::Xs)
                .color(p.text_muted)
                .update_node(window, self.chevron_icon, p.text_muted);
        }
        if self.last_has_pin != pinned {
            self.last_has_pin = pinned;
            let _ = window.set_layout_style(
                self.pin_icon,
                if pinned {
                    LayoutStyle::default()
                        .size(px(10.0), px(10.0))
                        .flex_shrink(0.0)
                } else {
                    LayoutStyle::default().display_none()
                },
            );
        }

        let has_badge = stream_opt.is_some();
        if self.last_has_badge != has_badge {
            self.last_has_badge = has_badge;
            let _ = window.set_layout_style(
                self.badge_wrap,
                if has_badge {
                    LayoutStyle::default().row().align_center().flex_shrink(0.0)
                } else {
                    LayoutStyle::default().display_none()
                },
            );
            window.set_pointer_transparent(self.badge_wrap, !has_badge);
        }
        if let Some(st) = stream_opt {
            self.stream_badge.sync(window, theme, st, user.now_ms, tr);
        }

        let lbl_col = if selected {
            p.accent
        } else if is_sub {
            p.text_secondary
        } else {
            p.text_primary
        };
        let lbl_ts = single_line_ts(theme, TextRole::CompactLabel, lbl_col, TextAlign::Start);
        self.label
            .set_text_content(window, TextContent::styled(label_txt.clone(), lbl_ts));
        if !meta.slot_reused
            || self.last_row_index != Some(meta.row_index)
            || self.last_a11y_label != label_txt
        {
            self.last_row_index = Some(meta.row_index);
            self.last_a11y_label = label_txt.clone();
            window.set_a11y(self.row_node, accesskit::Role::ListItem, label_txt, None);
            window.set_a11y_selected(self.row_node, Some(selected));
        }

        let meta_ts = single_line_ts(theme, TextRole::Meta, p.text_muted, TextAlign::Start);
        self.sub_meta
            .set_text_content(window, TextContent::styled(sub_meta_txt, meta_ts));

        let nav_ts = single_line_ts(
            theme,
            TextRole::NumericCompact,
            p.text_secondary,
            TextAlign::End,
        );
        self.nav
            .set_text_content(window, TextContent::styled(nav_txt, nav_ts));
    }

    fn deactivate_slot(&mut self, _window: &mut Window) {
        self.bound_chevron_wallet.set(None);
        self.last_row_index = None;
    }

    fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        let p = theme.palette;
        self.stream_badge.sync_theme(window, theme);
        self.section_text.invalidate_style();
        self.label.invalidate_style();
        self.sub_meta.invalidate_style();
        self.nav.invalidate_style();
        self.last_color = None;
        self.last_selected = None;
        Icon::new(IconName::PinFill)
            .size(px(10.0))
            .color(p.accent)
            .update_node(window, self.pin_icon, p.accent);
        let ch_icon = if self.last_subs_expanded {
            IconName::ChevronDown
        } else {
            IconName::ChevronRight
        };
        Icon::new(ch_icon)
            .icon_size(IconSize::Xs)
            .color(p.text_muted)
            .update_node(window, self.chevron_icon, p.text_muted);
    }
}

struct OverflowPopoverDom {
    handle: PopoverHandle,
    privacy_switch: Option<SwitchHandle>,
}

pub struct ShellSyncInput<'a> {
    pub config: &'a HyperliquidWalletConfig,
    pub book: &'a AddressBookDocument,
    pub engine: &'a WalletEngine,
    pub agg: ScopeAggregateSnapshot,
    pub focused_wallet_state: Option<&'a WalletAccountState>,
    pub focused_stream: Option<&'a WalletStreamStatus>,
    pub stream_lookup: &'a dyn Fn(EvmAddress) -> WalletStreamStatus,
    pub slot_snapshot: &'a WsSlotAllocationSnapshot,
    pub viewport: ViewportLayout,
    pub sidebar_search: &'a str,
    pub tag_filter: Option<&'a str>,
    pub dex_filter: Option<&'a str>,
    pub dex_options: &'a [SmolStr],
    pub coin_search: &'a str,
    pub feed_category: u8,
    pub expanded_subs: &'a [EvmAddress],
    pub venue_loaded: bool,
    pub failed_wallet_count: usize,
    pub focused_first_fault: Option<(SmolStr, SmolStr)>,
    pub now_ms: i64,
    pub lang: &'a LanguageState,
}

pub struct ShellDom {
    header_slot: NodeId,
    tab_bar: TabBarHandle,
    body_root: NodeId,
    sidebar_root: NodeId,
    sidebar_divider: NodeId,
    sidebar_top_bar: NodeId,
    sidebar_top_row: NodeId,
    sidebar_add_btn: ButtonHandle,
    sidebar_collapse_btn: ButtonHandle,
    sidebar_search_input: SearchInputHandle,
    sidebar_list_host: NodeId,
    sidebar_list: VirtualListHandle<SidebarEntryKey, SidebarRowSlot>,
    sidebar_empty_search: NodeId,
    sidebar_quota_text: RetainedTextHandle,
    sidebar_scroll_y: f32,
    sidebar_viewport_h: f32,
    sidebar_content_h: f32,
    sidebar_warmed_h: f32,
    sidebar_keys: Vec<SidebarEntryKey>,
    sidebar_heights: Vec<f32>,
    sidebar_entries: Vec<SidebarEntryKind>,
    toolbar_root: NodeId,
    toolbar_row: NodeId,
    collapsed_scope_slot: NodeId,
    expand_btn_slot: NodeId,
    expand_btn: ButtonHandle,
    scope_combobox: ComboboxHandle,
    scope_combo_targets: Rc<RefCell<Vec<ScopeComboTarget>>>,
    toolbar_add_btn: ButtonHandle,
    overview_slot: NodeId,
    overview_view_seg_slot: NodeId,
    overview_view_seg: SegmentedControlHandle,
    overview_tag_slot: NodeId,
    overview_tag_select: SelectHandle,
    overview_tag_values: Rc<RefCell<Vec<Option<SmolStr>>>>,
    overview_sort_slot: NodeId,
    overview_sort_select: SelectHandle,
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
    csv_btn_slot: NodeId,
    csv_btn: ButtonHandle,
    overflow_btn_slot: NodeId,
    overflow_btn: ButtonHandle,
    overflow_popover: Option<OverflowPopoverDom>,
    alerts_btn_slot: NodeId,
    alerts_btn: ButtonHandle,
    privacy_btn_slot: NodeId,
    privacy_btn: ButtonHandle,
    kpi_strip: NodeId,
    kpi_divider: NodeId,
    kpi_equity_card: NodeId,
    kpi_equity_label: RetainedTextHandle,
    kpi_equity_val: RetainedTextHandle,
    kpi_upnl_card: NodeId,
    kpi_upnl_label: RetainedTextHandle,
    kpi_upnl_val: RetainedTextHandle,
    kpi_margin_card: NodeId,
    kpi_margin_label: RetainedTextHandle,
    kpi_margin_val: RetainedTextHandle,
    kpi_lev_card: NodeId,
    kpi_lev_label: RetainedTextHandle,
    kpi_lev_val: RetainedTextHandle,
    kpi_carry_card: NodeId,
    kpi_carry_label: RetainedTextHandle,
    kpi_carry_val: RetainedTextHandle,
    kpi_stream_wrap: NodeId,
    kpi_stream_badge: StreamBadge,
    kpi_upgrade_ws_slot: NodeId,
    kpi_upgrade_ws_btn: ButtonHandle,
    kpi_mode_slot: NodeId,
    kpi_mode_badge: BadgeHandle,
    kpi_role_slot: NodeId,
    kpi_role_badge: BadgeHandle,
    kpi_merge_subs_slot: NodeId,
    kpi_merge_subs_btn: ButtonHandle,
    kpi_trunc_slot: NodeId,
    kpi_trunc_badge: BadgeHandle,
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
    overview_host: NodeId,
    table_host: NodeId,
    analytics_host: NodeId,
    actions: ActionSink,
    dispatcher: Dispatcher,
    last_sidebar_visible: Option<bool>,
    last_expand_visible: Option<bool>,
    last_tab: Option<DomainTab>,
    last_toolbar_tier: Option<ToolbarTier>,
    last_width_tier: Option<WidthTier>,
    last_single_wallet: Option<bool>,
    last_positions_sub: Option<PositionsSubTab>,
    last_activity_sub: Option<ActivitySubTab>,
    last_dex_count: Option<usize>,
    last_empty_shown: Option<bool>,
    last_sidebar_empty_search: bool,
    kpi_stream_shown: bool,
    kpi_upgrade_shown: bool,
    kpi_mode_shown: bool,
    kpi_role_shown: bool,
    kpi_merge_shown: bool,
    kpi_trunc_shown: bool,
    last_banner_key: SmolStr,
    last_locale: Locale,
    last_equity_tip: SmolStr,
    last_upnl_tip: SmolStr,
    last_combo_fp: u64,
    last_tags_fp: u64,
    last_dex_fp: u64,
    bound_kpi_wallet: Rc<Cell<Option<EvmAddress>>>,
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
        let leading_header = mount_leading_header(ctx, header_slot);
        let tab_bar = mount_header_tab_bar(
            leading_header,
            ctx,
            lang,
            config.active_tab,
            &actions,
            &dispatcher,
        );

        ctx.clear_children(body_slot);
        let theme = ctx.theme.clone();
        let (p, sp, ch) = (theme.palette, theme.spacing, theme.chrome);

        let body_root = ctx.mount_box(
            body_slot,
            LayoutStyle::default()
                .row()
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

        let sidebar_root = ctx.mount_box(
            body_root,
            LayoutStyle::default()
                .column()
                .width(px(SIDEBAR_WIDTH_PX))
                .height_percent(1.0)
                .flex_shrink(0.0)
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.set_a11y(
            sidebar_root,
            accesskit::Role::Navigation,
            lang.text("widget.hyperliquid_wallet.sidebar.section_wallets"),
            None,
        );

        let sidebar_top_bar = ctx.mount_box(
            sidebar_root,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .height(px(ch.pane_toolbar.0 + 1.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let sidebar_top_row = ctx.mount_box(
            sidebar_top_bar,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(ch.pane_toolbar)
                .flex_shrink(0.0)
                .align_center()
                .padding(LogicalEdges::xy(sp.xs, px(0.0)))
                .gap(sp.xs, px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let add_btn_wrap = ctx.mount_box(
            sidebar_top_row,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_width(px(0.0)),
            VisualStyle::default(),
        );
        let add_lbl = lang.text("widget.hyperliquid_wallet.sidebar.add_manage");
        let a_add = Rc::clone(&actions);
        let d_add = dispatcher.clone();
        let sidebar_add_btn = Button::new(add_lbl.clone())
            .leading_icon(IconName::Plus)
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .full_width(true)
            .mount_with(ctx, add_btn_wrap, move || {
                push_action(&a_add, &d_add, ViewAction::OpenManageModal);
            });

        let collapse_lbl = lang.text("widget.hyperliquid_wallet.sidebar.collapse");
        let a_col = Rc::clone(&actions);
        let d_col = dispatcher.clone();
        let sidebar_collapse_btn = Button::icon(IconName::ChevronLeft, collapse_lbl.clone())
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .tooltip(collapse_lbl)
            .mount_with(ctx, sidebar_top_row, move || {
                push_action(&a_col, &d_col, ViewAction::ToggleSidebarCollapsed);
            });
        Separator::horizontal().mount(ctx, sidebar_top_bar);

        let sidebar_search_wrap = ctx.mount_box(
            sidebar_root,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .padding(LogicalEdges::all(sp.xs))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let sb_search_ph = lang.text("widget.hyperliquid_wallet.sidebar.search_placeholder");
        let a_sq = Rc::clone(&actions);
        let d_sq = dispatcher.clone();
        let a_sq2 = Rc::clone(&actions);
        let d_sq2 = dispatcher.clone();
        let sidebar_search_input = SearchInput::new("")
            .placeholder(sb_search_ph.clone())
            .size(ControlSize::Xs)
            .a11y_label(sb_search_ph)
            .mount_with(
                ctx,
                sidebar_search_wrap,
                move |q| push_action(&a_sq, &d_sq, ViewAction::SidebarSearchChanged(q)),
                move |q| push_action(&a_sq2, &d_sq2, ViewAction::SidebarSearchChanged(q)),
            );

        let sidebar_list_host = ctx.mount_box(
            sidebar_root,
            LayoutStyle::default()
                .relative()
                .column()
                .width_percent(1.0)
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_height(px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let last_sb_h = Cell::new(0.0_f32);
        let a_sl = Rc::clone(&actions);
        let d_sl = dispatcher.clone();
        ctx.window
            .on_layout_change(sidebar_list_host, move |geom, _| {
                let h = geom.world_rect.size.height.0;
                if h.is_finite() && h > 0.5 && (h - last_sb_h.get()).abs() > 0.5 {
                    last_sb_h.set(h);
                    push_action(
                        &a_sl,
                        &d_sl,
                        ViewAction::SidebarViewportResized { height: h },
                    );
                }
            });

        let a_ssb = Rc::clone(&actions);
        let d_ssb = dispatcher.clone();
        let a_sc = Rc::clone(&actions);
        let d_sc = dispatcher.clone();
        let a_sa = Rc::clone(&actions);
        let d_sa = dispatcher.clone();
        let a_scm = Rc::clone(&actions);
        let d_scm = dispatcher.clone();
        let sb_cfg = VirtualListConfig::<SidebarEntryKey>::new(
            lang.text("widget.hyperliquid_wallet.sidebar.section_wallets"),
        )
        .extent(RowExtent::Variable)
        .overscan(SIDEBAR_OVERSCAN)
        .on_scroll(move |off| {
            push_action(&a_ssb, &d_ssb, ViewAction::SidebarScrollTo(off));
        })
        .on_click(move |key, _, kind| {
            if matches!(kind, RowClickKind::Primary | RowClickKind::DoubleClick) {
                dispatch_sidebar_activate(key, &a_sc, &d_sc);
            }
        })
        .on_activate(move |key, _| {
            dispatch_sidebar_activate(key, &a_sa, &d_sa);
        })
        .on_context_menu(move |key, _, pos| match key {
            SidebarEntryKey::Wallet(address) => {
                push_action(
                    &a_scm,
                    &d_scm,
                    ViewAction::OpenSidebarWalletMenu {
                        address: *address,
                        pos,
                    },
                );
            }
            SidebarEntryKey::Bundle(bundle_id) => {
                push_action(
                    &a_scm,
                    &d_scm,
                    ViewAction::OpenSidebarBundleMenu {
                        bundle_id: bundle_id.clone(),
                        pos,
                    },
                );
            }
            SidebarEntryKey::BundlesHeader
            | SidebarEntryKey::WalletsHeader
            | SidebarEntryKey::SubAccount { .. } => {}
        });
        let sidebar_list =
            VirtualList::<SidebarEntryKey, SidebarRowSlot>::mount(ctx, sidebar_list_host, sb_cfg);

        let sidebar_empty_search = ctx.mount_text(
            sidebar_list_host,
            lang.text("widget.hyperliquid_wallet.sidebar.empty_search"),
            TextRole::Meta,
            p.text_muted,
            LayoutStyle::default()
                .display_none()
                .padding(LogicalEdges::all(sp.sm)),
        );

        let sidebar_footer = ctx.mount_box(
            sidebar_root,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .height(px(25.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        Separator::horizontal().mount(ctx, sidebar_footer);
        let sidebar_footer_row = ctx.mount_box(
            sidebar_footer,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(24.0))
                .align_center()
                .padding(LogicalEdges::xy(sp.sm, px(0.0)))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let quota_ts = single_line_ts(
            &theme,
            TextRole::NumericCompact,
            p.text_muted,
            TextAlign::Start,
        );
        let quota_node = ctx.mount_text_styled(
            sidebar_footer_row,
            SmolStr::new_static("WS 0/8"),
            quota_ts.clone(),
            LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
        );
        let sidebar_quota_text = RetainedTextHandle::adopt(
            quota_node,
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            SmolStr::new_static("WS 0/8"),
            quota_ts,
        );

        let sidebar_divider = Separator::vertical().mount(ctx, body_root);

        let main_col = ctx.mount_box(
            body_root,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_size(px(0.0), px(0.0))
                .height_percent(1.0)
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let (toolbar_root, toolbar_row) = PaneToolbar::new()
            .justify_between(true)
            .mount(ctx, main_col);
        ctx.set_a11y(
            toolbar_row,
            accesskit::Role::Toolbar,
            lang.text("widget.names.hyperliquid_wallet"),
            None,
        );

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

        let collapsed_scope_slot = ctx.mount_box(
            toolbar_left,
            LayoutStyle::default()
                .display_none()
                .row()
                .align_center()
                .gap(sp.xs, px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let expand_btn_slot = ctx.mount_box(
            collapsed_scope_slot,
            LayoutStyle::default().row().align_center().flex_shrink(0.0),
            VisualStyle::default(),
        );
        let expand_lbl = lang.text("widget.hyperliquid_wallet.sidebar.expand");
        let a_exp = Rc::clone(&actions);
        let d_exp = dispatcher.clone();
        let expand_btn = Button::icon(IconName::SquareSplitHorizontal, expand_lbl.clone())
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .tooltip(expand_lbl)
            .mount_with(ctx, expand_btn_slot, move || {
                push_action(&a_exp, &d_exp, ViewAction::ToggleSidebarCollapsed);
            });

        let scope_combo_targets: Rc<RefCell<Vec<ScopeComboTarget>>> =
            Rc::new(RefCell::new(Vec::new()));
        let a_cb = Rc::clone(&actions);
        let d_cb = dispatcher.clone();
        let scope_combobox = Combobox::new(Vec::new(), None)
            .size(ControlSize::Xs)
            .width(px(SCOPE_COMBO_W_PX))
            .popup_min_width(px(220.0))
            .clearable(true)
            .placeholder(lang.text("widget.hyperliquid_wallet.sidebar.all_wallets_placeholder"))
            .search_placeholder(lang.text("widget.hyperliquid_wallet.sidebar.search_placeholder"))
            .empty_label(lang.text("widget.hyperliquid_wallet.sidebar.empty_search"))
            .mount_clearable_with(ctx, collapsed_scope_slot, move |opt| {
                push_action(&a_cb, &d_cb, ViewAction::SelectScopeCombobox(opt));
            });

        let a_tadd = Rc::clone(&actions);
        let d_tadd = dispatcher.clone();
        let toolbar_add_btn = Button::icon(IconName::Plus, add_lbl.clone())
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .tooltip(add_lbl)
            .mount_with(ctx, collapsed_scope_slot, move || {
                push_action(&a_tadd, &d_tadd, ViewAction::OpenManageModal);
            });

        let overview_slot = ctx.mount_box(
            toolbar_left,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(sp.xs, px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let overview_view_seg_slot = ctx.mount_box(
            overview_slot,
            LayoutStyle::default().row().align_center().flex_shrink(0.0),
            VisualStyle::default(),
        );
        let a_ovm = Rc::clone(&actions);
        let d_ovm = dispatcher.clone();
        let overview_view_seg = SegmentedControl::new(
            vec![
                SegmentedOption::icon(
                    "table",
                    IconName::Rows,
                    lang.text("widget.hyperliquid_wallet.toolbar.view_table"),
                )
                .tooltip(lang.text("widget.hyperliquid_wallet.toolbar.view_table")),
                SegmentedOption::icon(
                    "cards",
                    IconName::Cards,
                    lang.text("widget.hyperliquid_wallet.toolbar.view_cards"),
                )
                .tooltip(lang.text("widget.hyperliquid_wallet.toolbar.view_cards")),
            ],
            usize::from(config.overview_view_mode == OverviewViewMode::Cards),
        )
        .size(ControlSize::Xs)
        .mount_with(ctx, overview_view_seg_slot, move |idx| {
            let mode = if idx == 1 {
                OverviewViewMode::Cards
            } else {
                OverviewViewMode::Table
            };
            push_action(&a_ovm, &d_ovm, ViewAction::SetOverviewViewMode(mode));
        });

        let overview_tag_slot = ctx.mount_box(
            overview_slot,
            LayoutStyle::default().row().align_center().flex_shrink(0.0),
            VisualStyle::default(),
        );
        let overview_tag_values: Rc<RefCell<Vec<Option<SmolStr>>>> =
            Rc::new(RefCell::new(vec![None]));
        let tv_cb = Rc::clone(&overview_tag_values);
        let a_tag = Rc::clone(&actions);
        let d_tag = dispatcher.clone();
        let overview_tag_select = Select::new(
            vec![SelectOption::new(
                "all",
                lang.text("widget.hyperliquid_wallet.toolbar.filter_all_tags"),
            )],
            Some(0),
        )
        .size(ControlSize::Xs)
        .width(px(96.0))
        .popup_min_width(px(140.0))
        .mount_with(ctx, overview_tag_slot, move |idx| {
            let tag = tv_cb.borrow().get(idx).cloned().flatten();
            push_action(&a_tag, &d_tag, ViewAction::SetTagFilter(tag));
        });

        let overview_sort_slot = ctx.mount_box(
            overview_slot,
            LayoutStyle::default().row().align_center().flex_shrink(0.0),
            VisualStyle::default(),
        );
        let a_osort = Rc::clone(&actions);
        let d_osort = dispatcher.clone();
        let overview_sort_select = Select::new(overview_sort_options(lang), Some(0))
            .size(ControlSize::Xs)
            .width(px(116.0))
            .popup_min_width(px(150.0))
            .mount_with(ctx, overview_sort_slot, move |idx| {
                push_action(&a_osort, &d_osort, ViewAction::SetOverviewSort(idx as u8));
            });

        let positions_slot = ctx.mount_box(
            toolbar_left,
            LayoutStyle::default()
                .display_none()
                .row()
                .align_center()
                .gap(sp.xs, px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let positions_sub_seg_slot = ctx.mount_box(
            positions_slot,
            LayoutStyle::default().row().align_center().flex_shrink(0.0),
            VisualStyle::default(),
        );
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
            LayoutStyle::default()
                .display_none()
                .row()
                .align_center()
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let a_psel = Rc::clone(&actions);
        let d_psel = dispatcher.clone();
        let positions_sub_sel = Select::new(
            positions_sub_select_options(lang),
            PositionsSubTab::ALL
                .iter()
                .position(|&s| s == config.positions_subtab),
        )
        .size(ControlSize::Xs)
        .width(px(SUBTAB_SELECT_W_PX))
        .popup_min_width(px(150.0))
        .mount_with(ctx, positions_sub_sel_slot, move |idx| {
            if let Some(&sub) = PositionsSubTab::ALL.get(idx) {
                push_action(&a_psel, &d_psel, ViewAction::SetPositionsSubTab(sub));
            }
        });

        let dex_sel_slot = ctx.mount_box(
            positions_slot,
            LayoutStyle::default()
                .display_none()
                .row()
                .align_center()
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let dex_values: Rc<RefCell<Vec<Option<SmolStr>>>> = Rc::new(RefCell::new(vec![None]));
        let dv_cb = Rc::clone(&dex_values);
        let a_dex = Rc::clone(&actions);
        let d_dex = dispatcher.clone();
        let dex_select = Select::new(
            vec![SelectOption::new(
                "all",
                lang.text("widget.hyperliquid_wallet.toolbar.filter_all_dexes"),
            )],
            Some(0),
        )
        .size(ControlSize::Xs)
        .width(px(88.0))
        .popup_min_width(px(136.0))
        .mount_with(ctx, dex_sel_slot, move |idx| {
            let dex = dv_cb.borrow().get(idx).cloned().flatten();
            push_action(&a_dex, &d_dex, ViewAction::SetDexFilter(dex));
        });

        let dust_sel_slot = ctx.mount_box(
            positions_slot,
            LayoutStyle::default()
                .display_none()
                .row()
                .align_center()
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let a_dust = Rc::clone(&actions);
        let d_dust = dispatcher.clone();
        let dust_select = Select::new(
            dust_select_options(lang),
            DustFilter::ALL
                .iter()
                .position(|&d| d == config.dust_filter),
        )
        .size(ControlSize::Xs)
        .width(px(96.0))
        .popup_min_width(px(132.0))
        .mount_with(ctx, dust_sel_slot, move |idx| {
            if let Some(&d) = DustFilter::ALL.get(idx) {
                push_action(&a_dust, &d_dust, ViewAction::SetDustFilter(d));
            }
        });

        let positions_search_slot = ctx.mount_box(
            positions_slot,
            LayoutStyle::default().row().align_center().flex_shrink(0.0),
            VisualStyle::default(),
        );
        let coin_ph = lang.text("widget.hyperliquid_wallet.toolbar.search_coin");
        let a_pcs = Rc::clone(&actions);
        let d_pcs = dispatcher.clone();
        let a_pcs2 = Rc::clone(&actions);
        let d_pcs2 = dispatcher.clone();
        let positions_search = SearchInput::new("")
            .placeholder(coin_ph.clone())
            .size(ControlSize::Xs)
            .width(px(SEARCH_INPUT_W_PX))
            .a11y_label(coin_ph.clone())
            .mount_with(
                ctx,
                positions_search_slot,
                move |q| push_action(&a_pcs, &d_pcs, ViewAction::SetCoinSearch(q)),
                move |q| push_action(&a_pcs2, &d_pcs2, ViewAction::SetCoinSearch(q)),
            );

        let orders_slot = ctx.mount_box(
            toolbar_left,
            LayoutStyle::default()
                .display_none()
                .row()
                .align_center()
                .gap(sp.xs, px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let orders_sub_seg_slot = ctx.mount_box(
            orders_slot,
            LayoutStyle::default().row().align_center().flex_shrink(0.0),
            VisualStyle::default(),
        );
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
            LayoutStyle::default()
                .display_none()
                .row()
                .align_center()
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let a_osel = Rc::clone(&actions);
        let d_osel = dispatcher.clone();
        let orders_sub_sel = Select::new(
            orders_sub_select_options(lang),
            OrdersSubTab::ALL
                .iter()
                .position(|&s| s == config.orders_subtab),
        )
        .size(ControlSize::Xs)
        .width(px(SUBTAB_SELECT_W_PX))
        .popup_min_width(px(140.0))
        .mount_with(ctx, orders_sub_sel_slot, move |idx| {
            if let Some(&sub) = OrdersSubTab::ALL.get(idx) {
                push_action(&a_osel, &d_osel, ViewAction::SetOrdersSubTab(sub));
            }
        });

        let orders_search_slot = ctx.mount_box(
            orders_slot,
            LayoutStyle::default().row().align_center().flex_shrink(0.0),
            VisualStyle::default(),
        );
        let a_ocs = Rc::clone(&actions);
        let d_ocs = dispatcher.clone();
        let a_ocs2 = Rc::clone(&actions);
        let d_ocs2 = dispatcher.clone();
        let orders_search = SearchInput::new("")
            .placeholder(coin_ph.clone())
            .size(ControlSize::Xs)
            .width(px(SEARCH_INPUT_W_PX))
            .a11y_label(coin_ph)
            .mount_with(
                ctx,
                orders_search_slot,
                move |q| push_action(&a_ocs, &d_ocs, ViewAction::SetCoinSearch(q)),
                move |q| push_action(&a_ocs2, &d_ocs2, ViewAction::SetCoinSearch(q)),
            );

        let activity_slot = ctx.mount_box(
            toolbar_left,
            LayoutStyle::default()
                .display_none()
                .row()
                .align_center()
                .gap(sp.xs, px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let activity_sub_seg_slot = ctx.mount_box(
            activity_slot,
            LayoutStyle::default().row().align_center().flex_shrink(0.0),
            VisualStyle::default(),
        );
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
            LayoutStyle::default()
                .display_none()
                .row()
                .align_center()
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let a_asel = Rc::clone(&actions);
        let d_asel = dispatcher.clone();
        let activity_sub_sel = Select::new(
            activity_sub_select_options(lang),
            ActivitySubTab::ALL
                .iter()
                .position(|&s| s == config.activity_subtab),
        )
        .size(ControlSize::Xs)
        .width(px(SUBTAB_SELECT_W_PX))
        .popup_min_width(px(150.0))
        .mount_with(ctx, activity_sub_sel_slot, move |idx| {
            if let Some(&sub) = ActivitySubTab::ALL.get(idx) {
                push_action(&a_asel, &d_asel, ViewAction::SetActivitySubTab(sub));
            }
        });

        let window_sel_slot = ctx.mount_box(
            activity_slot,
            LayoutStyle::default()
                .display_none()
                .row()
                .align_center()
                .flex_shrink(0.0),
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
        .width(px(68.0))
        .popup_min_width(px(96.0))
        .mount_with(ctx, window_sel_slot, move |idx| {
            if let Some(&w) = HistoryWindow::ALL.get(idx) {
                push_action(&a_win, &d_win, ViewAction::SetHistoryWindow(w));
            }
        });

        let feed_cat_sel_slot = ctx.mount_box(
            activity_slot,
            LayoutStyle::default().row().align_center().flex_shrink(0.0),
            VisualStyle::default(),
        );
        let a_fcat = Rc::clone(&actions);
        let d_fcat = dispatcher.clone();
        let feed_cat_select = Select::new(feed_category_options(lang), Some(0))
            .size(ControlSize::Xs)
            .width(px(112.0))
            .popup_min_width(px(156.0))
            .mount_with(ctx, feed_cat_sel_slot, move |idx| {
                push_action(&a_fcat, &d_fcat, ViewAction::SetFeedCategory(idx as u8));
            });

        let analytics_slot = ctx.mount_box(
            toolbar_left,
            LayoutStyle::default()
                .display_none()
                .row()
                .align_center()
                .gap(sp.xs, px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let analytics_range_seg_slot = ctx.mount_box(
            analytics_slot,
            LayoutStyle::default().row().align_center().flex_shrink(0.0),
            VisualStyle::default(),
        );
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
            LayoutStyle::default()
                .display_none()
                .row()
                .align_center()
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let a_arsel = Rc::clone(&actions);
        let d_arsel = dispatcher.clone();
        let analytics_range_sel = Select::new(
            analytics_range_select_options(lang),
            AnalyticsRange::ALL
                .iter()
                .position(|&r| r == config.analytics_range),
        )
        .size(ControlSize::Xs)
        .width(px(76.0))
        .popup_min_width(px(108.0))
        .mount_with(ctx, analytics_range_sel_slot, move |idx| {
            if let Some(&r) = AnalyticsRange::ALL.get(idx) {
                push_action(&a_arsel, &d_arsel, ViewAction::SetAnalyticsRange(r));
            }
        });

        let analytics_series_seg_slot = ctx.mount_box(
            analytics_slot,
            LayoutStyle::default().row().align_center().flex_shrink(0.0),
            VisualStyle::default(),
        );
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

        let analytics_scope_seg_slot = ctx.mount_box(
            analytics_slot,
            LayoutStyle::default().row().align_center().flex_shrink(0.0),
            VisualStyle::default(),
        );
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

        let analytics_dd_slot = ctx.mount_box(
            analytics_slot,
            LayoutStyle::default().row().align_center().flex_shrink(0.0),
            VisualStyle::default(),
        );
        let a_dd = Rc::clone(&actions);
        let d_dd = dispatcher.clone();
        let analytics_dd_btn =
            Button::new(lang.text("widget.hyperliquid_wallet.analytics.chart_drawdown_toggle"))
                .tone(ButtonTone::Default)
                .size(ControlSize::Xs)
                .active(config.analytics_show_drawdown)
                .mount_with(ctx, analytics_dd_slot, move || {
                    push_action(&a_dd, &d_dd, ViewAction::ToggleAnalyticsDrawdown);
                });

        let toolbar_right = ctx.mount_box(
            toolbar_row,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(sp.xs, px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );

        let csv_btn_slot = ctx.mount_box(
            toolbar_right,
            LayoutStyle::default().row().align_center().flex_shrink(0.0),
            VisualStyle::default(),
        );
        let csv_lbl = lang.text("widget.hyperliquid_wallet.toolbar.export_csv");
        let a_csv = Rc::clone(&actions);
        let d_csv = dispatcher.clone();
        let csv_btn = Button::icon(IconName::Copy, csv_lbl.clone())
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .tooltip(csv_lbl)
            .mount_with(ctx, csv_btn_slot, move || {
                push_action(&a_csv, &d_csv, ViewAction::ExportCsv);
            });

        let overflow_btn_slot = ctx.mount_box(
            toolbar_right,
            LayoutStyle::default()
                .display_none()
                .row()
                .align_center()
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let more_lbl = lang.text("widget.hyperliquid_wallet.toolbar.more_actions");
        let a_ovf = Rc::clone(&actions);
        let d_ovf = dispatcher.clone();
        let overflow_btn = Button::icon(IconName::Sliders, more_lbl.clone())
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .tooltip(more_lbl)
            .mount_with(ctx, overflow_btn_slot, move || {
                push_action(&a_ovf, &d_ovf, ViewAction::ToggleOverflowPopover);
            });

        let alerts_btn_slot = ctx.mount_box(
            toolbar_right,
            LayoutStyle::default().row().align_center().flex_shrink(0.0),
            VisualStyle::default(),
        );
        let alerts_lbl = lang.text("widget.hyperliquid_wallet.toolbar.alerts");
        let a_al = Rc::clone(&actions);
        let d_al = dispatcher.clone();
        let alerts_btn = Button::icon(
            if config.alerts.enabled {
                IconName::Bell
            } else {
                IconName::BellSlash
            },
            alerts_lbl.clone(),
        )
        .tone(ButtonTone::Default)
        .size(ControlSize::Xs)
        .active(config.alerts.enabled)
        .tooltip(alerts_lbl)
        .mount_with(ctx, alerts_btn_slot, move || {
            push_action(&a_al, &d_al, ViewAction::ToggleAlertsPopover);
        });

        let privacy_btn_slot = ctx.mount_box(
            toolbar_right,
            LayoutStyle::default().row().align_center().flex_shrink(0.0),
            VisualStyle::default(),
        );
        let priv_lbl = if config.privacy_mode {
            lang.text("widget.hyperliquid_wallet.toolbar.privacy_show")
        } else {
            lang.text("widget.hyperliquid_wallet.toolbar.privacy_hide")
        };
        let a_pr = Rc::clone(&actions);
        let d_pr = dispatcher.clone();
        let privacy_btn = Button::icon(
            if config.privacy_mode {
                IconName::EyeOff
            } else {
                IconName::Eye
            },
            priv_lbl.clone(),
        )
        .tone(ButtonTone::Default)
        .size(ControlSize::Xs)
        .active(config.privacy_mode)
        .tooltip(priv_lbl)
        .mount_with(ctx, privacy_btn_slot, move || {
            push_action(&a_pr, &d_pr, ViewAction::TogglePrivacy);
        });

        let kpi_strip = ctx.mount_box(
            main_col,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .justify_between()
                .padding(LogicalEdges::xy(sp.sm, sp.xs))
                .gap(sp.md, sp.xs)
                .flex_shrink(0.0)
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let kpi_metrics_row = ctx.mount_box(
            kpi_strip,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(sp.md, px(0.0))
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_width(px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let (kpi_equity_card, kpi_equity_label, kpi_equity_val) = mount_kpi_metric(
            ctx,
            kpi_metrics_row,
            lang.text("widget.hyperliquid_wallet.kpi.total_equity"),
            SmolStr::new_static("$0.00"),
            px(108.0),
        );
        let (kpi_upnl_card, kpi_upnl_label, kpi_upnl_val) = mount_kpi_metric(
            ctx,
            kpi_metrics_row,
            lang.text("widget.hyperliquid_wallet.kpi.total_upnl"),
            SmolStr::new_static("$0.00"),
            px(96.0),
        );
        let (kpi_margin_card, kpi_margin_label, kpi_margin_val) = mount_kpi_metric(
            ctx,
            kpi_metrics_row,
            lang.text("widget.hyperliquid_wallet.kpi.margin_usage"),
            SmolStr::new_static("0.00%"),
            px(72.0),
        );
        let (kpi_lev_card, kpi_lev_label, kpi_lev_val) = mount_kpi_metric(
            ctx,
            kpi_metrics_row,
            lang.text("widget.hyperliquid_wallet.kpi.eff_leverage"),
            SmolStr::new_static("0.00x"),
            px(64.0),
        );
        let (kpi_carry_card, kpi_carry_label, kpi_carry_val) = mount_kpi_metric(
            ctx,
            kpi_metrics_row,
            lang.text("widget.hyperliquid_wallet.kpi.funding_carry_24h"),
            SmolStr::new_static("$0.00"),
            px(84.0),
        );

        let kpi_badges_row = ctx.mount_box(
            kpi_strip,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(sp.xs, px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let kpi_stream_wrap = ctx.mount_box(
            kpi_badges_row,
            LayoutStyle::default()
                .display_none()
                .row()
                .align_center()
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let kpi_stream_badge = StreamBadge::mount(ctx, kpi_stream_wrap);

        let bound_kpi_wallet: Rc<Cell<Option<EvmAddress>>> = Rc::new(Cell::new(None));
        let kpi_upgrade_ws_slot = ctx.mount_box(
            kpi_badges_row,
            LayoutStyle::default()
                .display_none()
                .row()
                .align_center()
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let bw_up = Rc::clone(&bound_kpi_wallet);
        let a_up = Rc::clone(&actions);
        let d_up = dispatcher.clone();
        let kpi_upgrade_ws_btn =
            Button::new(lang.text("widget.hyperliquid_wallet.stream.upgrade_ws"))
                .tone(ButtonTone::Default)
                .size(ControlSize::Xs)
                .mount_with(ctx, kpi_upgrade_ws_slot, move || {
                    if let Some(addr) = bw_up.get() {
                        push_action(&a_up, &d_up, ViewAction::RequestUpgradeWs(addr));
                    }
                });

        let kpi_mode_slot = ctx.mount_box(
            kpi_badges_row,
            LayoutStyle::default()
                .display_none()
                .row()
                .align_center()
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let kpi_mode_badge = Badge::new(lang.text("widget.hyperliquid_wallet.kpi.mode_unified"))
            .tone(BadgeTone::Accent)
            .mount(ctx, kpi_mode_slot);

        let kpi_role_slot = ctx.mount_box(
            kpi_badges_row,
            LayoutStyle::default()
                .display_none()
                .row()
                .align_center()
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let kpi_role_badge = Badge::new("")
            .tone(BadgeTone::Neutral)
            .mount(ctx, kpi_role_slot);

        let kpi_merge_subs_slot = ctx.mount_box(
            kpi_badges_row,
            LayoutStyle::default()
                .display_none()
                .row()
                .align_center()
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let bw_ms = Rc::clone(&bound_kpi_wallet);
        let a_ms = Rc::clone(&actions);
        let d_ms = dispatcher.clone();
        let kpi_merge_subs_btn =
            Button::new(lang.text("widget.hyperliquid_wallet.sidebar.merge_subaccounts"))
                .tone(ButtonTone::Default)
                .size(ControlSize::Xs)
                .mount_with(ctx, kpi_merge_subs_slot, move || {
                    if let Some(addr) = bw_ms.get() {
                        push_action(&a_ms, &d_ms, ViewAction::ToggleMergeSubAccounts(addr));
                    }
                });

        let kpi_trunc_slot = ctx.mount_box(
            kpi_badges_row,
            LayoutStyle::default()
                .display_none()
                .row()
                .align_center()
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let kpi_trunc_badge =
            Badge::new(lang.text("widget.hyperliquid_wallet.activity.fills_truncated_10k"))
                .tone(BadgeTone::Warning)
                .mount(ctx, kpi_trunc_slot);

        let kpi_divider = Separator::horizontal().mount(ctx, main_col);

        let banner_slot = ctx.mount_box(
            main_col,
            LayoutStyle::default()
                .display_none()
                .column()
                .width_percent(1.0)
                .padding(LogicalEdges::xy(sp.sm, sp.xs))
                .gap(px(0.0), sp.xs)
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let fault_banner = AlertBanner::new("", AlertTone::Warning).mount(ctx, banner_slot);
        let banner_actions_row = ctx.mount_box(
            banner_slot,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(sp.xs, px(0.0)),
            VisualStyle::default(),
        );
        let banner_connect_btn_slot = ctx.mount_box(
            banner_actions_row,
            LayoutStyle::default().display_none().row().align_center(),
            VisualStyle::default(),
        );
        let a_conn = Rc::clone(&actions);
        let d_conn = dispatcher.clone();
        let banner_connect_btn =
            Button::new(lang.text("widget.hyperliquid_wallet.error.connect_hyperliquid"))
                .tone(ButtonTone::Primary)
                .size(ControlSize::Xs)
                .mount_with(ctx, banner_connect_btn_slot, move || {
                    push_action(&a_conn, &d_conn, ViewAction::ConnectHyperliquid);
                });

        let banner_conns_btn_slot = ctx.mount_box(
            banner_actions_row,
            LayoutStyle::default().display_none().row().align_center(),
            VisualStyle::default(),
        );
        let a_oc = Rc::clone(&actions);
        let d_oc = dispatcher.clone();
        let banner_conns_btn =
            Button::new(lang.text("widget.hyperliquid_wallet.error.open_connections"))
                .tone(ButtonTone::Default)
                .size(ControlSize::Xs)
                .mount_with(ctx, banner_conns_btn_slot, move || {
                    push_action(&a_oc, &d_oc, ViewAction::OpenConnections);
                });

        let banner_retry_btn_slot = ctx.mount_box(
            banner_actions_row,
            LayoutStyle::default().display_none().row().align_center(),
            VisualStyle::default(),
        );
        let bw_ret = Rc::clone(&bound_kpi_wallet);
        let a_ret = Rc::clone(&actions);
        let d_ret = dispatcher.clone();
        let banner_retry_btn =
            Button::new(lang.text("widget.hyperliquid_wallet.error.retry_wallet"))
                .leading_icon(IconName::Refresh)
                .tone(ButtonTone::Default)
                .size(ControlSize::Xs)
                .mount_with(ctx, banner_retry_btn_slot, move || {
                    if let Some(addr) = bw_ret.get() {
                        push_action(&a_ret, &d_ret, ViewAction::RetryWallet(addr));
                    } else {
                        push_action(&a_ret, &d_ret, ViewAction::RetryAllFailed);
                    }
                });

        let content_host = ctx.mount_box(
            main_col,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_size(px(0.0), px(0.0))
                .width_percent(1.0)
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let empty_state_slot = ctx.mount_box(
            content_host,
            LayoutStyle::default()
                .column()
                .fill()
                .align_center()
                .justify_center()
                .padding(LogicalEdges::all(sp.lg))
                .gap(px(0.0), sp.sm),
            VisualStyle::default(),
        );
        let empty_icon = Icon::new(IconName::BrandHyperliquid)
            .size(IconSize::Lg.px())
            .color(p.text_muted)
            .mount(ctx, empty_state_slot);
        ctx.window.set_pointer_transparent(empty_icon, true);
        let mut et_ts = theme.text_style(TextRole::SectionTitle, p.text_primary);
        et_ts.align = TextAlign::Center;
        let et_text = lang.text("widget.hyperliquid_wallet.empty.no_wallets_title");
        let et_node = ctx.mount_text_styled(
            empty_state_slot,
            et_text.clone(),
            et_ts.clone(),
            LayoutStyle::default(),
        );
        let empty_title = RetainedTextHandle::adopt(
            et_node,
            RetainedTextMode::FixedBox,
            TextRole::SectionTitle,
            et_text,
            et_ts,
        );

        let mut ed_ts = theme.text_style(TextRole::Body, p.text_muted);
        ed_ts.align = TextAlign::Center;
        ed_ts.wrap = TextWrap::Word;
        let ed_text = lang.text("widget.hyperliquid_wallet.empty.no_wallets_desc");
        let ed_node = ctx.mount_text_styled(
            empty_state_slot,
            ed_text.clone(),
            ed_ts.clone(),
            LayoutStyle::default().max_size(px(380.0), px(120.0)),
        );
        let empty_desc = RetainedTextHandle::adopt(
            ed_node,
            RetainedTextMode::FixedBox,
            TextRole::Body,
            ed_text,
            ed_ts,
        );

        let a_eadd = Rc::clone(&actions);
        let d_eadd = dispatcher.clone();
        let empty_add_btn =
            Button::new(lang.text("widget.hyperliquid_wallet.empty.add_wallet_cta"))
                .leading_icon(IconName::Plus)
                .tone(ButtonTone::Primary)
                .size(ControlSize::Sm)
                .mount_with(ctx, empty_state_slot, move || {
                    push_action(&a_eadd, &d_eadd, ViewAction::OpenManageModal);
                });

        let overview_host = ctx.mount_box(
            content_host,
            LayoutStyle::default()
                .display_none()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let table_host = ctx.mount_box(
            content_host,
            LayoutStyle::default()
                .display_none()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let analytics_host = ctx.mount_box(
            content_host,
            LayoutStyle::default()
                .display_none()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        Self {
            header_slot: leading_header,
            tab_bar,
            body_root,
            sidebar_root,
            sidebar_divider,
            sidebar_top_bar,
            sidebar_top_row,
            sidebar_add_btn,
            sidebar_collapse_btn,
            sidebar_search_input,
            sidebar_list_host,
            sidebar_list,
            sidebar_empty_search,
            sidebar_quota_text,
            sidebar_scroll_y: 0.0,
            sidebar_viewport_h: 0.0,
            sidebar_content_h: 0.0,
            sidebar_warmed_h: 0.0,
            sidebar_keys: Vec::new(),
            sidebar_heights: Vec::new(),
            sidebar_entries: Vec::new(),
            toolbar_root,
            toolbar_row,
            collapsed_scope_slot,
            expand_btn_slot,
            expand_btn,
            scope_combobox,
            scope_combo_targets,
            toolbar_add_btn,
            overview_slot,
            overview_view_seg_slot,
            overview_view_seg,
            overview_tag_slot,
            overview_tag_select,
            overview_tag_values,
            overview_sort_slot,
            overview_sort_select,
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
            csv_btn_slot,
            csv_btn,
            overflow_btn_slot,
            overflow_btn,
            overflow_popover: None,
            alerts_btn_slot,
            alerts_btn,
            privacy_btn_slot,
            privacy_btn,
            kpi_strip,
            kpi_divider,
            kpi_equity_card,
            kpi_equity_label,
            kpi_equity_val,
            kpi_upnl_card,
            kpi_upnl_label,
            kpi_upnl_val,
            kpi_margin_card,
            kpi_margin_label,
            kpi_margin_val,
            kpi_lev_card,
            kpi_lev_label,
            kpi_lev_val,
            kpi_carry_card,
            kpi_carry_label,
            kpi_carry_val,
            kpi_stream_wrap,
            kpi_stream_badge,
            kpi_upgrade_ws_slot,
            kpi_upgrade_ws_btn,
            kpi_mode_slot,
            kpi_mode_badge,
            kpi_role_slot,
            kpi_role_badge,
            kpi_merge_subs_slot,
            kpi_merge_subs_btn,
            kpi_trunc_slot,
            kpi_trunc_badge,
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
            overview_host,
            table_host,
            analytics_host,
            actions,
            dispatcher,
            last_sidebar_visible: None,
            last_expand_visible: None,
            last_tab: None,
            last_toolbar_tier: None,
            last_width_tier: None,
            last_single_wallet: None,
            last_positions_sub: None,
            last_activity_sub: None,
            last_dex_count: None,
            last_empty_shown: None,
            last_sidebar_empty_search: false,
            kpi_stream_shown: false,
            kpi_upgrade_shown: false,
            kpi_mode_shown: false,
            kpi_role_shown: false,
            kpi_merge_shown: false,
            kpi_trunc_shown: false,
            last_banner_key: SmolStr::default(),
            last_locale: lang.current(),
            last_equity_tip: SmolStr::default(),
            last_upnl_tip: SmolStr::default(),
            last_combo_fp: 0,
            last_tags_fp: 0,
            last_dex_fp: 0,
            bound_kpi_wallet,
        }
    }

    pub const fn header_slot(&self) -> NodeId {
        self.header_slot
    }

    pub const fn header_tab_bar(&self) -> &TabBarHandle {
        &self.tab_bar
    }

    pub const fn body_root(&self) -> NodeId {
        self.body_root
    }

    pub const fn sidebar_root(&self) -> NodeId {
        self.sidebar_root
    }

    pub const fn sidebar_top_bar(&self) -> NodeId {
        self.sidebar_top_bar
    }

    pub const fn sidebar_top_row(&self) -> NodeId {
        self.sidebar_top_row
    }

    pub const fn sidebar_search_input(&self) -> &SearchInputHandle {
        &self.sidebar_search_input
    }

    pub const fn sidebar_list_host(&self) -> NodeId {
        self.sidebar_list_host
    }

    pub const fn toolbar_root(&self) -> NodeId {
        self.toolbar_root
    }

    pub const fn toolbar_row(&self) -> NodeId {
        self.toolbar_row
    }

    pub const fn scope_combobox(&self) -> &ComboboxHandle {
        &self.scope_combobox
    }

    pub const fn alerts_btn(&self) -> &ButtonHandle {
        &self.alerts_btn
    }

    pub const fn privacy_btn(&self) -> &ButtonHandle {
        &self.privacy_btn
    }

    pub const fn overflow_btn(&self) -> &ButtonHandle {
        &self.overflow_btn
    }

    pub const fn kpi_strip(&self) -> NodeId {
        self.kpi_strip
    }

    pub const fn kpi_stream_badge(&self) -> &StreamBadge {
        &self.kpi_stream_badge
    }

    pub const fn empty_state_slot(&self) -> NodeId {
        self.empty_state_slot
    }

    pub const fn overview_host(&self) -> NodeId {
        self.overview_host
    }

    pub const fn table_host(&self) -> NodeId {
        self.table_host
    }

    pub const fn analytics_host(&self) -> NodeId {
        self.analytics_host
    }

    pub const fn sidebar_scroll_y(&self) -> f32 {
        self.sidebar_scroll_y
    }

    pub fn set_sidebar_scroll_y(&mut self, y: f32) {
        let max_scroll = (self.sidebar_content_h - self.sidebar_viewport_h).max(0.0);
        self.sidebar_scroll_y = clamp_f32(y, 0.0, max_scroll);
    }

    pub fn scroll_sidebar_by(&mut self, delta: f32) {
        if delta.is_finite() {
            self.set_sidebar_scroll_y(self.sidebar_scroll_y + delta);
        }
    }

    pub fn set_sidebar_viewport_h(&mut self, height: f32) {
        if height.is_finite() && height > 0.5 {
            self.sidebar_viewport_h = height;
        }
    }

    pub fn resolve_scope_combo_target(&self, idx: usize) -> Option<ScopeComboTarget> {
        self.scope_combo_targets.borrow().get(idx).cloned()
    }

    pub fn set_active_tab(&mut self, window: &mut Window, tab: DomainTab, theme: &Theme) {
        self.tab_bar.set_active(window, tab.index(), theme);
    }

    pub fn sync_tab_search_value(&mut self, window: &mut Window, tab: DomainTab, value: &str) {
        match tab {
            DomainTab::Positions => {
                let _ = self.positions_search.set_value(window, value, false);
            }
            DomainTab::Orders => {
                let _ = self.orders_search.set_value(window, value, false);
            }
            DomainTab::Overview | DomainTab::Activity | DomainTab::Analytics => {}
        }
    }

    pub fn sync_privacy_button(
        &mut self,
        window: &mut Window,
        privacy: bool,
        theme: &Theme,
        lang: &LanguageState,
    ) {
        let icon = if privacy {
            IconName::EyeOff
        } else {
            IconName::Eye
        };
        let tip = if privacy {
            lang.text("widget.hyperliquid_wallet.toolbar.privacy_show")
        } else {
            lang.text("widget.hyperliquid_wallet.toolbar.privacy_hide")
        };
        self.privacy_btn.set_icon(window, icon, theme);
        self.privacy_btn.set_active(window, privacy, theme);
        window.set_tooltip(self.privacy_btn.root(), Some(tip.clone()));
        window.set_a11y_label(self.privacy_btn.root(), tip);
        if let Some(ovf) = &mut self.overflow_popover
            && let Some(sw) = &mut ovf.privacy_switch
        {
            sw.set_checked(window, privacy, theme);
        }
    }

    pub fn sync_alerts_button(&mut self, window: &mut Window, enabled: bool, theme: &Theme) {
        let icon = if enabled {
            IconName::Bell
        } else {
            IconName::BellSlash
        };
        self.alerts_btn.set_icon(window, icon, theme);
        self.alerts_btn.set_active(window, enabled, theme);
    }

    pub fn sync_shell_visibility(&mut self, ctx: &mut UiContext<'_>, input: &ShellSyncInput<'_>) {
        let sp = ctx.theme.spacing;
        let show_empty = input.book.wallets.is_empty();

        if self.last_sidebar_visible != Some(input.viewport.sidebar_visible) {
            self.last_sidebar_visible = Some(input.viewport.sidebar_visible);
            if input.viewport.sidebar_visible {
                ctx.set_layout_style(
                    self.sidebar_root,
                    LayoutStyle::default()
                        .column()
                        .width(px(SIDEBAR_WIDTH_PX))
                        .height_percent(1.0)
                        .flex_shrink(0.0)
                        .overflow_hidden(),
                );
                ctx.set_layout_style(
                    self.sidebar_divider,
                    LayoutStyle::default()
                        .width(px(1.0))
                        .height_percent(1.0)
                        .flex_shrink(0.0),
                );
                ctx.set_layout_style(
                    self.collapsed_scope_slot,
                    LayoutStyle::default().display_none(),
                );
            } else {
                ctx.set_layout_style(self.sidebar_root, LayoutStyle::default().display_none());
                ctx.set_layout_style(self.sidebar_divider, LayoutStyle::default().display_none());
                ctx.set_layout_style(
                    self.collapsed_scope_slot,
                    LayoutStyle::default()
                        .row()
                        .align_center()
                        .gap(sp.xs, px(0.0))
                        .flex_shrink(0.0),
                );
            }
        }

        let show_expand = !input.viewport.sidebar_visible && input.viewport.sidebar_auto_visible;
        if self.last_expand_visible != Some(show_expand) {
            self.last_expand_visible = Some(show_expand);
            ctx.set_layout_style(
                self.expand_btn_slot,
                if show_expand {
                    LayoutStyle::default().row().align_center().flex_shrink(0.0)
                } else {
                    LayoutStyle::default().display_none()
                },
            );
        }

        let show_tab_content = !show_empty;
        if self.last_empty_shown != Some(show_empty)
            || self.last_tab != Some(input.config.active_tab)
        {
            self.last_empty_shown = Some(show_empty);
            ctx.set_layout_style(
                self.empty_state_slot,
                if show_empty {
                    LayoutStyle::default()
                        .column()
                        .fill()
                        .align_center()
                        .justify_center()
                        .padding(LogicalEdges::all(sp.lg))
                        .gap(px(0.0), sp.sm)
                } else {
                    LayoutStyle::default().display_none()
                },
            );
            ctx.set_layout_style(
                self.kpi_strip,
                if show_tab_content {
                    LayoutStyle::default()
                        .row()
                        .width_percent(1.0)
                        .align_center()
                        .justify_between()
                        .padding(LogicalEdges::xy(sp.sm, sp.xs))
                        .gap(sp.md, sp.xs)
                        .flex_shrink(0.0)
                        .overflow_hidden()
                } else {
                    LayoutStyle::default().display_none()
                },
            );
            ctx.set_layout_style(
                self.kpi_divider,
                if show_tab_content {
                    LayoutStyle::default()
                        .width_percent(1.0)
                        .height(px(1.0))
                        .flex_shrink(0.0)
                } else {
                    LayoutStyle::default().display_none()
                },
            );
            let show_overview = show_tab_content && input.config.active_tab == DomainTab::Overview;
            let show_table = show_tab_content
                && matches!(
                    input.config.active_tab,
                    DomainTab::Positions | DomainTab::Orders | DomainTab::Activity
                );
            let show_analytics =
                show_tab_content && input.config.active_tab == DomainTab::Analytics;

            set_host_visible(ctx.window, self.overview_host, show_overview);
            set_host_visible(ctx.window, self.table_host, show_table);
            set_host_visible(ctx.window, self.analytics_host, show_analytics);
        }

        self.sync_toolbar_state(ctx, input);
    }

    pub fn sync_toolbar_state(&mut self, ctx: &mut UiContext<'_>, input: &ShellSyncInput<'_>) {
        let sp = ctx.theme.spacing;
        let tab = input.config.active_tab;
        let tier = input.viewport.toolbar_tier;
        let is_single = input.config.scope.is_single_wallet();
        let dex_count = input.dex_options.len();

        let layout_changed = self.last_tab != Some(tab)
            || self.last_toolbar_tier != Some(tier)
            || self.last_single_wallet != Some(is_single)
            || self.last_positions_sub != Some(input.config.positions_subtab)
            || self.last_activity_sub != Some(input.config.activity_subtab)
            || self.last_dex_count != Some(dex_count);

        if layout_changed {
            self.last_tab = Some(tab);
            self.last_toolbar_tier = Some(tier);
            self.last_single_wallet = Some(is_single);
            self.last_positions_sub = Some(input.config.positions_subtab);
            self.last_activity_sub = Some(input.config.activity_subtab);
            self.last_dex_count = Some(dex_count);

            let is_full = tier == ToolbarTier::Full;
            let is_ultra = tier == ToolbarTier::UltraNarrow;
            let row_vis = |show: bool| {
                if show {
                    LayoutStyle::default()
                        .row()
                        .align_center()
                        .gap(sp.xs, px(0.0))
                        .flex_shrink(0.0)
                } else {
                    LayoutStyle::default().display_none()
                }
            };

            ctx.set_layout_style(self.overview_slot, row_vis(tab == DomainTab::Overview));
            ctx.set_layout_style(self.overview_view_seg_slot, row_vis(!is_single));
            ctx.set_layout_style(self.overview_tag_slot, row_vis(!is_single && is_full));
            ctx.set_layout_style(self.overview_sort_slot, row_vis(!is_single && is_full));

            ctx.set_layout_style(self.positions_slot, row_vis(tab == DomainTab::Positions));
            ctx.set_layout_style(self.positions_sub_seg_slot, row_vis(is_full));
            ctx.set_layout_style(self.positions_sub_sel_slot, row_vis(!is_full));
            ctx.set_layout_style(
                self.dex_sel_slot,
                row_vis(
                    is_full
                        && input.config.positions_subtab == PositionsSubTab::Perps
                        && dex_count > 0,
                ),
            );
            ctx.set_layout_style(
                self.dust_sel_slot,
                row_vis(is_full && input.config.positions_subtab == PositionsSubTab::Spot),
            );
            ctx.set_layout_style(
                self.positions_search_slot,
                row_vis(
                    is_full
                        && matches!(
                            input.config.positions_subtab,
                            PositionsSubTab::Perps | PositionsSubTab::Spot
                        ),
                ),
            );

            ctx.set_layout_style(self.orders_slot, row_vis(tab == DomainTab::Orders));
            ctx.set_layout_style(self.orders_sub_seg_slot, row_vis(is_full));
            ctx.set_layout_style(self.orders_sub_sel_slot, row_vis(!is_full));
            ctx.set_layout_style(self.orders_search_slot, row_vis(is_full));

            ctx.set_layout_style(self.activity_slot, row_vis(tab == DomainTab::Activity));
            ctx.set_layout_style(self.activity_sub_seg_slot, row_vis(is_full));
            ctx.set_layout_style(self.activity_sub_sel_slot, row_vis(!is_full));
            ctx.set_layout_style(
                self.window_sel_slot,
                row_vis(is_full && input.config.activity_subtab != ActivitySubTab::LiveFeed),
            );
            ctx.set_layout_style(
                self.feed_cat_sel_slot,
                row_vis(is_full && input.config.activity_subtab == ActivitySubTab::LiveFeed),
            );

            ctx.set_layout_style(self.analytics_slot, row_vis(tab == DomainTab::Analytics));
            ctx.set_layout_style(self.analytics_range_seg_slot, row_vis(is_full));
            ctx.set_layout_style(self.analytics_range_sel_slot, row_vis(!is_full));
            ctx.set_layout_style(self.analytics_series_seg_slot, row_vis(is_full));
            ctx.set_layout_style(self.analytics_scope_seg_slot, row_vis(is_full));
            ctx.set_layout_style(self.analytics_dd_slot, row_vis(is_full));

            ctx.set_layout_style(self.csv_btn_slot, row_vis(is_full));
            ctx.set_layout_style(self.overflow_btn_slot, row_vis(!is_full));
            ctx.set_layout_style(self.alerts_btn_slot, row_vis(!is_ultra));
            ctx.set_layout_style(self.privacy_btn_slot, row_vis(!is_ultra));
        }

        let theme_arc = std::sync::Arc::clone(&ctx.theme);
        let theme: &Theme = &theme_arc;
        self.overview_view_seg.set_selected(
            ctx.window,
            usize::from(input.config.overview_view_mode == OverviewViewMode::Cards),
            theme,
        );
        let pos_idx = PositionsSubTab::ALL
            .iter()
            .position(|&s| s == input.config.positions_subtab)
            .unwrap_or(0);
        self.positions_sub_seg
            .set_selected(ctx.window, pos_idx, theme);
        self.positions_sub_sel
            .set_selected(ctx.window, Some(pos_idx), theme);
        let ord_idx = OrdersSubTab::ALL
            .iter()
            .position(|&s| s == input.config.orders_subtab)
            .unwrap_or(0);
        self.orders_sub_seg.set_selected(ctx.window, ord_idx, theme);
        self.orders_sub_sel
            .set_selected(ctx.window, Some(ord_idx), theme);
        let act_idx = ActivitySubTab::ALL
            .iter()
            .position(|&s| s == input.config.activity_subtab)
            .unwrap_or(0);
        self.activity_sub_seg
            .set_selected(ctx.window, act_idx, theme);
        self.activity_sub_sel
            .set_selected(ctx.window, Some(act_idx), theme);
        let win_idx = HistoryWindow::ALL
            .iter()
            .position(|&w| w == input.config.history_window)
            .unwrap_or(1);
        self.window_select
            .set_selected(ctx.window, Some(win_idx), theme);
        self.feed_cat_select
            .set_selected(ctx.window, Some(input.feed_category as usize), theme);
        let dust_idx = DustFilter::ALL
            .iter()
            .position(|&d| d == input.config.dust_filter)
            .unwrap_or(1);
        self.dust_select
            .set_selected(ctx.window, Some(dust_idx), theme);
        let ar_idx = AnalyticsRange::ALL
            .iter()
            .position(|&r| r == input.config.analytics_range)
            .unwrap_or(2);
        self.analytics_range_seg
            .set_selected(ctx.window, ar_idx, theme);
        self.analytics_range_sel
            .set_selected(ctx.window, Some(ar_idx), theme);
        self.analytics_series_seg.set_selected(
            ctx.window,
            usize::from(input.config.analytics_series == AnalyticsSeriesMode::CumulativePnl),
            theme,
        );
        self.analytics_scope_seg.set_selected(
            ctx.window,
            usize::from(input.config.analytics_scope == AnalyticsScopeMode::PerpOnly),
            theme,
        );
        self.analytics_dd_btn
            .set_active(ctx.window, input.config.analytics_show_drawdown, theme);

        self.sync_scope_combobox(ctx.window, theme, input);
        self.sync_dynamic_filter_selects(ctx.window, theme, input);
    }

    fn sync_scope_combobox(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        input: &ShellSyncInput<'_>,
    ) {
        let mut fp: u64 = 14_695_981_039_346_656_037;
        for b in input.book.sorted_bundles_for_sidebar() {
            fp = hash_u64_str(fp, b.id.as_str());
            fp = hash_u64_str(fp, b.name.as_str());
        }
        for w in input.book.sorted_wallets_for_sidebar() {
            fp = hash_u64_bytes(fp, w.address.as_bytes());
            fp = hash_u64_str(fp, w.alias.as_str());
            if let Some(st) = input.engine.state(w.address) {
                for sub in &st.sub_accounts {
                    fp = hash_u64_bytes(fp, sub.sub_account_user.as_bytes());
                    fp = hash_u64_str(fp, sub.name.as_str());
                }
            }
        }
        fp = fp.wrapping_mul(1_099_511_628_211) ^ (input.lang.current() as u64);

        if self.last_combo_fp != fp {
            self.last_combo_fp = fp;
            let mut opts = Vec::new();
            let mut targets = Vec::new();
            for b in input.book.sorted_bundles_for_sidebar() {
                let count = b.members.len();
                let meta = if count == 1 {
                    input.lang.translate().format(
                        "widget.hyperliquid_wallet.sidebar.wallets_count_one",
                        &[("count", &count)],
                    )
                } else {
                    input.lang.translate().format(
                        "widget.hyperliquid_wallet.sidebar.wallets_count",
                        &[("count", &count)],
                    )
                };
                opts.push(
                    SelectOption::new(format_smolstr!("b:{}", b.id), b.name.clone())
                        .icon(IconName::Layers)
                        .meta(meta),
                );
                targets.push(ScopeComboTarget::Bundle(b.id.clone()));
            }
            for w in input.book.sorted_wallets_for_sidebar() {
                let addr_short = format_short_address(w.address);
                opts.push(
                    SelectOption::new(format_smolstr!("w:{}", w.address), w.display_name())
                        .icon(IconName::Wallet)
                        .meta(addr_short),
                );
                targets.push(ScopeComboTarget::Wallet(w.address));
                if let Some(st) = input.engine.state(w.address) {
                    for sub in &st.sub_accounts {
                        let sub_lbl = if sub.name.trim().is_empty() {
                            format_short_address(sub.sub_account_user)
                        } else {
                            sub.name.clone()
                        };
                        opts.push(
                            SelectOption::new(
                                format_smolstr!("s:{}", sub.sub_account_user),
                                format_smolstr!("  ↳ {sub_lbl}"),
                            )
                            .meta(format_short_address(sub.sub_account_user)),
                        );
                        targets.push(ScopeComboTarget::SubAccount {
                            master: w.address,
                            sub: sub.sub_account_user,
                        });
                    }
                }
            }
            *self.scope_combo_targets.borrow_mut() = targets;
            let sel = self.find_scope_combo_index(&input.config.scope);
            self.scope_combobox.set_options(window, opts, sel, theme);
        } else {
            let sel = self.find_scope_combo_index(&input.config.scope);
            self.scope_combobox.set_selected(window, sel, theme);
        }
    }

    fn find_scope_combo_index(&self, scope: &ActiveScope) -> Option<usize> {
        let targets = self.scope_combo_targets.borrow();
        match scope {
            ActiveScope::AllWallets => None,
            ActiveScope::Bundle { bundle_id } => targets.iter().position(
                |t| matches!(t, ScopeComboTarget::Bundle(id) if id == bundle_id),
            ),
            ActiveScope::Wallet {
                address,
                sub_account: Some(sub),
                ..
            } => targets.iter().position(
                |t| matches!(t, ScopeComboTarget::SubAccount { master, sub: s } if master == address && s == sub),
            ),
            ActiveScope::Wallet {
                address,
                sub_account: None,
                ..
            } => targets
                .iter()
                .position(|t| matches!(t, ScopeComboTarget::Wallet(a) if a == address)),
        }
    }

    fn sync_dynamic_filter_selects(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        input: &ShellSyncInput<'_>,
    ) {
        let tags = input.book.all_tags();
        let mut tags_fp = 14_695_981_039_346_656_037u64 ^ (input.lang.current() as u64);
        for t in &tags {
            tags_fp = hash_u64_str(tags_fp, t.as_str());
        }
        if self.last_tags_fp != tags_fp {
            self.last_tags_fp = tags_fp;
            let mut opts = vec![SelectOption::new(
                "all",
                input
                    .lang
                    .text("widget.hyperliquid_wallet.toolbar.filter_all_tags"),
            )];
            let mut vals = vec![None];
            for t in tags {
                opts.push(SelectOption::new(t.clone(), t.clone()));
                vals.push(Some(t));
            }
            let sel = input
                .tag_filter
                .and_then(|tf| {
                    vals.iter()
                        .position(|v| v.as_deref().is_some_and(|x| x.eq_ignore_ascii_case(tf)))
                })
                .or(Some(0));
            *self.overview_tag_values.borrow_mut() = vals;
            self.overview_tag_select
                .set_options(window, opts, sel, theme);
        }

        let mut dex_fp = 14_695_981_039_346_656_037u64 ^ (input.lang.current() as u64);
        for d in input.dex_options {
            dex_fp = hash_u64_str(dex_fp, d.as_str());
        }
        if self.last_dex_fp != dex_fp {
            self.last_dex_fp = dex_fp;
            let mut opts = vec![
                SelectOption::new(
                    "all",
                    input
                        .lang
                        .text("widget.hyperliquid_wallet.toolbar.filter_all_dexes"),
                ),
                SelectOption::new(
                    "core",
                    input
                        .lang
                        .text("widget.hyperliquid_wallet.positions.dex_core"),
                ),
            ];
            let mut vals = vec![None, Some(SmolStr::new_static("core"))];
            for d in input.dex_options {
                opts.push(SelectOption::new(d.clone(), d.clone()));
                vals.push(Some(d.clone()));
            }
            let sel = input
                .dex_filter
                .and_then(|df| vals.iter().position(|v| v.as_deref() == Some(df)))
                .or(Some(0));
            *self.dex_values.borrow_mut() = vals;
            self.dex_select.set_options(window, opts, sel, theme);
        }
    }

    pub fn sync_sidebar_list(&mut self, ctx: &mut UiContext<'_>, input: &ShellSyncInput<'_>) {
        if !input.viewport.sidebar_visible {
            return;
        }
        let needle: Vec<u8> = input
            .sidebar_search
            .trim()
            .bytes()
            .map(|b| b.to_ascii_lowercase())
            .collect();

        self.sidebar_keys.clear();
        self.sidebar_heights.clear();
        self.sidebar_entries.clear();

        let tr = input.lang.translate();
        let bundles = input.book.sorted_bundles_for_sidebar();
        let matching_bundles: Vec<_> = bundles
            .into_iter()
            .filter(|b| needle.is_empty() || ascii_contains_ignore_case(b.name.as_str(), &needle))
            .collect();
        if !matching_bundles.is_empty() {
            let b_hdr_label = input
                .lang
                .text("widget.hyperliquid_wallet.sidebar.section_bundles");
            self.sidebar_keys.push(SidebarEntryKey::BundlesHeader);
            self.sidebar_heights.push(SIDEBAR_SECTION_H_PX);
            self.sidebar_entries
                .push(SidebarEntryKind::SectionHeader { label: b_hdr_label });
            for b in matching_bundles {
                let nav_usd = input
                    .engine
                    .bundle_aggregate(&b.id)
                    .map_or(0.0, |a| a.total_equity);
                let selected = matches!(
                    &input.config.scope,
                    ActiveScope::Bundle { bundle_id } if bundle_id == &b.id
                );
                let cnt = b.members.len();
                let sub_meta = if cnt == 1 {
                    tr.format(
                        "widget.hyperliquid_wallet.sidebar.wallets_count_one",
                        &[("count", &cnt)],
                    )
                } else {
                    tr.format(
                        "widget.hyperliquid_wallet.sidebar.wallets_count",
                        &[("count", &cnt)],
                    )
                };
                self.sidebar_keys
                    .push(SidebarEntryKey::Bundle(b.id.clone()));
                self.sidebar_heights.push(SIDEBAR_ROW_H_PX);
                self.sidebar_entries.push(SidebarEntryKind::Bundle {
                    id: b.id.clone(),
                    name: b.name.clone(),
                    sub_meta,
                    color_slot: b.color_slot,
                    pinned: b.pinned,
                    nav_usd,
                    selected,
                });
            }
        }

        let wallets = input.book.sorted_wallets_for_sidebar();
        let mut matching_wallets = Vec::new();
        for w in wallets {
            let addr_hex = w.address.to_hex();
            let subs = input
                .engine
                .state(w.address)
                .map(|s| s.sub_accounts.as_slice())
                .unwrap_or(&[]);
            let matches = needle.is_empty()
                || ascii_contains_ignore_case(w.alias.as_str(), &needle)
                || ascii_contains_ignore_case(addr_hex.as_str(), &needle)
                || w.tags
                    .iter()
                    .any(|t| ascii_contains_ignore_case(t.as_str(), &needle))
                || subs.iter().any(|sub| {
                    ascii_contains_ignore_case(sub.name.as_str(), &needle)
                        || ascii_contains_ignore_case(
                            sub.sub_account_user.to_hex().as_str(),
                            &needle,
                        )
                });
            if matches {
                matching_wallets.push((w, subs));
            }
        }
        if !matching_wallets.is_empty() {
            let w_hdr_label = tr.format(
                "widget.hyperliquid_wallet.sidebar.section_wallets",
                &[
                    ("count", &input.book.wallets.len()),
                    ("limit", &MAX_WALLETS),
                ],
            );
            self.sidebar_keys.push(SidebarEntryKey::WalletsHeader);
            self.sidebar_heights.push(SIDEBAR_SECTION_H_PX);
            self.sidebar_entries
                .push(SidebarEntryKind::SectionHeader { label: w_hdr_label });
            for (w, subs) in matching_wallets {
                let nav_usd = input
                    .engine
                    .state(w.address)
                    .map_or(0.0, |s| s.metrics.total_equity);
                let has_subs = !subs.is_empty();
                let subs_expanded = has_subs && input.expanded_subs.contains(&w.address);
                let selected = matches!(
                    &input.config.scope,
                    ActiveScope::Wallet { address, sub_account: None, .. } if *address == w.address
                );
                let sub_meta = if !w.alias.trim().is_empty() {
                    format_short_address(w.address)
                } else if let Some(first_tag) = w.tags.first() {
                    first_tag.clone()
                } else if has_subs {
                    let sub_cnt = subs.len();
                    if sub_cnt == 1 {
                        tr.format(
                            "widget.hyperliquid_wallet.sidebar.subaccounts_count_one",
                            &[("count", &sub_cnt)],
                        )
                    } else {
                        tr.format(
                            "widget.hyperliquid_wallet.sidebar.subaccounts_count",
                            &[("count", &sub_cnt)],
                        )
                    }
                } else {
                    SmolStr::default()
                };
                let stream = (input.stream_lookup)(w.address);
                self.sidebar_keys.push(SidebarEntryKey::Wallet(w.address));
                self.sidebar_heights.push(SIDEBAR_ROW_H_PX);
                self.sidebar_entries.push(SidebarEntryKind::Wallet {
                    address: w.address,
                    label: w.display_name(),
                    sub_meta,
                    color_slot: w.color_slot,
                    pinned: w.pinned,
                    nav_usd,
                    has_subs,
                    subs_expanded,
                    selected,
                    stream,
                });

                if subs_expanded {
                    for sub in subs {
                        let short_sub = format_short_address(sub.sub_account_user);
                        let sub_label = if sub.name.trim().is_empty() {
                            short_sub.clone()
                        } else {
                            sub.name.clone()
                        };
                        let sub_nav =
                            dec_to_f64(sub.clearinghouse_state.margin_summary.account_value);
                        let sub_sel = matches!(
                            &input.config.scope,
                            ActiveScope::Wallet {
                                address,
                                sub_account: Some(s),
                                ..
                            } if *address == w.address && *s == sub.sub_account_user
                        );
                        self.sidebar_keys.push(SidebarEntryKey::SubAccount {
                            master: w.address,
                            sub: sub.sub_account_user,
                        });
                        self.sidebar_heights.push(SIDEBAR_ROW_H_PX);
                        self.sidebar_entries.push(SidebarEntryKind::SubAccount {
                            label: sub_label,
                            sub_meta: short_sub,
                            nav_usd: sub_nav,
                            selected: sub_sel,
                        });
                    }
                }
            }
        }

        let show_empty_search =
            !input.book.wallets.is_empty() && !needle.is_empty() && self.sidebar_entries.is_empty();
        if self.last_sidebar_empty_search != show_empty_search {
            self.last_sidebar_empty_search = show_empty_search;
            ctx.set_layout_style(
                self.sidebar_empty_search,
                if show_empty_search {
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(0.0), px(0.0))
                        .padding(LogicalEdges::all(ctx.theme.spacing.sm))
                } else {
                    LayoutStyle::default().display_none()
                },
            );
        }

        let theme = Arc::clone(&ctx.theme);
        self.sync_sidebar_values(ctx.window, &theme, input);
    }

    pub fn sync_sidebar_values(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        input: &ShellSyncInput<'_>,
    ) {
        if !input.viewport.sidebar_visible {
            return;
        }
        for entry in &mut self.sidebar_entries {
            match entry {
                SidebarEntryKind::Wallet {
                    address,
                    nav_usd,
                    stream,
                    ..
                } => {
                    *nav_usd = input
                        .engine
                        .state(*address)
                        .map_or(0.0, |s| s.metrics.total_equity);
                    *stream = (input.stream_lookup)(*address);
                }
                SidebarEntryKind::Bundle { id, nav_usd, .. } => {
                    *nav_usd = input
                        .engine
                        .bundle_aggregate(id)
                        .map_or(0.0, |a| a.total_equity);
                }
                SidebarEntryKind::SectionHeader { .. } | SidebarEntryKind::SubAccount { .. } => {}
            }
        }

        let tr = input.lang.translate();
        let mut bind_ctx = SidebarBindCtx {
            actions: &self.actions,
            dispatcher: &self.dispatcher,
            mask: PrivacyMask::new(input.config.privacy_mode),
            now_ms: input.now_ms,
            lang: input.lang,
            deselect_hint: tr.text("widget.hyperliquid_wallet.sidebar.click_again_all_hint"),
        };
        let mut ui_ctx = UiContext::new(window, Arc::clone(theme));

        let measured_h = ui_ctx
            .window
            .node_screen_rect(self.sidebar_list.root())
            .size
            .height
            .0;
        let entries = &self.sidebar_entries;
        if measured_h.is_finite()
            && measured_h > 1.0
            && measured_h > self.sidebar_warmed_h + 0.5
            && !self.sidebar_keys.is_empty()
        {
            self.sidebar_warmed_h = measured_h;
            self.sidebar_list.set_row_extent(
                RowExtent::Uniform(SIDEBAR_WARM_EXTENT_PX),
                ui_ctx.window.scale().value(),
            );
            self.sidebar_list.sync_uniform(
                &mut ui_ctx,
                &self.sidebar_keys,
                |i| &entries[i],
                &mut bind_ctx,
            );
        }

        if (self.sidebar_list.scroll_y() - self.sidebar_scroll_y).abs() > 0.01 {
            self.sidebar_list
                .set_scroll_y(ui_ctx.window, self.sidebar_scroll_y);
        }
        self.sidebar_list.sync_variable(
            &mut ui_ctx,
            &self.sidebar_keys,
            &self.sidebar_heights,
            &[],
            |i| &entries[i],
            &mut bind_ctx,
        );
        self.sidebar_scroll_y = self.sidebar_list.scroll_y();
        self.sidebar_content_h = self.sidebar_list.total_height();
        if measured_h.is_finite() && measured_h > 1.0 {
            self.sidebar_viewport_h = measured_h;
        }

        let used = input.slot_snapshot.active_ws_count;
        let max = input.slot_snapshot.max_ws_slots.max(MAX_REALTIME_WS_SLOTS);
        let ws_part = tr.format(
            "widget.hyperliquid_wallet.stream.quota_label",
            &[("used", &used), ("max", &max)],
        );
        let wcount = input.book.wallets.len();
        let w_part = if wcount == 1 {
            tr.format(
                "widget.hyperliquid_wallet.sidebar.wallets_count_one",
                &[("count", &wcount)],
            )
        } else {
            tr.format(
                "widget.hyperliquid_wallet.sidebar.wallets_count",
                &[("count", &wcount)],
            )
        };
        let footer_txt = format_smolstr!("{ws_part} · {w_part}");
        self.sidebar_quota_text
            .set_text(ui_ctx.window, footer_txt.as_str());
    }

    pub fn sync_sidebar_privacy(
        &mut self,
        window: &mut Window,
        sidebar_visible: bool,
        privacy: bool,
    ) {
        if !sidebar_visible {
            return;
        }
        let mask = PrivacyMask::new(privacy);
        for (key, entry) in self.sidebar_keys.iter().zip(self.sidebar_entries.iter()) {
            let nav_usd = match entry {
                SidebarEntryKind::Bundle { nav_usd, .. }
                | SidebarEntryKind::Wallet { nav_usd, .. }
                | SidebarEntryKind::SubAccount { nav_usd, .. } => *nav_usd,
                SidebarEntryKind::SectionHeader { .. } => continue,
            };
            if let Some(slot) = self.sidebar_list.slot_for_key_mut(key) {
                let nav_s = mask.compact_usd(nav_usd);
                slot.nav.set_text(window, nav_s.as_str());
            }
        }
    }

    pub fn sync_kpi_privacy(
        &mut self,
        window: &mut Window,
        agg: ScopeAggregateSnapshot,
        privacy: bool,
        lang: &LanguageState,
    ) {
        let tr = lang.translate();
        let mask = PrivacyMask::new(privacy);
        let eq_s = mask.compact_usd(agg.total_equity);
        self.kpi_equity_val.set_text(window, eq_s.as_str());
        let eq_tip = format_smolstr!(
            "{}: {} · {}: {} · {}: {} · {}: {}",
            tr.text("widget.hyperliquid_wallet.kpi.perp_equity"),
            mask.compact_usd(agg.perp_equity),
            tr.text("widget.hyperliquid_wallet.kpi.spot_equity"),
            mask.compact_usd(agg.spot_equity),
            tr.text("widget.hyperliquid_wallet.kpi.vault_equity"),
            mask.compact_usd(agg.vault_equity),
            tr.text("widget.hyperliquid_wallet.kpi.staked_equity"),
            mask.compact_usd(agg.staked_equity),
        );
        if self.last_equity_tip != eq_tip {
            self.last_equity_tip = eq_tip.clone();
            window.set_tooltip(self.kpi_equity_card, Some(eq_tip));
        }
        let upnl_s = mask.signed_compact_usd(agg.total_upnl);
        self.kpi_upnl_val.set_text(window, upnl_s.as_str());
        let upnl_tip = format_smolstr!(
            "{}: {} · {}: {}",
            tr.text("widget.hyperliquid_wallet.kpi.perp_upnl"),
            mask.signed_compact_usd(agg.perp_upnl),
            tr.text("widget.hyperliquid_wallet.kpi.spot_upnl"),
            mask.signed_compact_usd(agg.spot_upnl),
        );
        if self.last_upnl_tip != upnl_tip {
            self.last_upnl_tip = upnl_tip.clone();
            window.set_tooltip(self.kpi_upnl_card, Some(upnl_tip));
        }
        let carry_s = mask.signed_compact_usd(agg.carry_24h_usd);
        self.kpi_carry_val.set_text(window, carry_s.as_str());
    }

    pub fn sync_kpi_strip(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        input: &ShellSyncInput<'_>,
    ) {
        if input.book.wallets.is_empty() {
            return;
        }
        let p = theme.palette;
        let tr = input.lang.translate();
        let mask = PrivacyMask::new(input.config.privacy_mode);
        let agg = input.agg;

        let is_narrow = input.viewport.width_tier == WidthTier::Narrow;
        if self.last_width_tier != Some(input.viewport.width_tier) {
            self.last_width_tier = Some(input.viewport.width_tier);
            let show_secondary = !is_narrow;
            set_kpi_metric_visible(window, self.kpi_margin_card, show_secondary, px(72.0));
            set_kpi_metric_visible(window, self.kpi_lev_card, show_secondary, px(64.0));
            set_kpi_metric_visible(window, self.kpi_carry_card, show_secondary, px(84.0));
        }

        let val_ts = |col: Color| single_line_ts(theme, TextRole::Numeric, col, TextAlign::Start);

        self.kpi_equity_val.set_text_content(
            window,
            TextContent::styled(mask.compact_usd(agg.total_equity), val_ts(p.text_primary)),
        );
        let eq_tip = format_smolstr!(
            "{}: {} · {}: {} · {}: {} · {}: {}",
            tr.text("widget.hyperliquid_wallet.kpi.perp_equity"),
            mask.compact_usd(agg.perp_equity),
            tr.text("widget.hyperliquid_wallet.kpi.spot_equity"),
            mask.compact_usd(agg.spot_equity),
            tr.text("widget.hyperliquid_wallet.kpi.vault_equity"),
            mask.compact_usd(agg.vault_equity),
            tr.text("widget.hyperliquid_wallet.kpi.staked_equity"),
            mask.compact_usd(agg.staked_equity),
        );
        if self.last_equity_tip != eq_tip {
            self.last_equity_tip = eq_tip.clone();
            window.set_tooltip(self.kpi_equity_card, Some(eq_tip));
        }

        let upnl_col = if agg.total_upnl > 0.0 {
            p.market_up
        } else if agg.total_upnl < 0.0 {
            p.market_down
        } else {
            p.text_secondary
        };
        self.kpi_upnl_val.set_text_content(
            window,
            TextContent::styled(mask.signed_compact_usd(agg.total_upnl), val_ts(upnl_col)),
        );
        let upnl_tip = format_smolstr!(
            "{}: {} · {}: {}",
            tr.text("widget.hyperliquid_wallet.kpi.perp_upnl"),
            mask.signed_compact_usd(agg.perp_upnl),
            tr.text("widget.hyperliquid_wallet.kpi.spot_upnl"),
            mask.signed_compact_usd(agg.spot_upnl),
        );
        if self.last_upnl_tip != upnl_tip {
            self.last_upnl_tip = upnl_tip.clone();
            window.set_tooltip(self.kpi_upnl_card, Some(upnl_tip));
        }

        let margin_col = if agg.margin_usage_pct >= 80.0 {
            p.danger
        } else if agg.margin_usage_pct >= 60.0 {
            p.warning
        } else {
            p.text_primary
        };
        self.kpi_margin_val.set_text_content(
            window,
            TextContent::styled(format_pct(agg.margin_usage_pct), val_ts(margin_col)),
        );
        self.kpi_lev_val.set_text_content(
            window,
            TextContent::styled(format_leverage(agg.eff_leverage), val_ts(p.text_primary)),
        );
        let carry_col = if agg.carry_24h_usd > 0.0 {
            p.market_up
        } else if agg.carry_24h_usd < 0.0 {
            p.market_down
        } else {
            p.text_secondary
        };
        self.kpi_carry_val.set_text_content(
            window,
            TextContent::styled(
                mask.signed_compact_usd(agg.carry_24h_usd),
                val_ts(carry_col),
            ),
        );

        let focused_addr = input.config.scope.focused_wallet();
        self.bound_kpi_wallet.set(focused_addr);

        match input.focused_stream {
            Some(stream) => {
                sync_inline_slot_visible(
                    window,
                    self.kpi_stream_wrap,
                    &mut self.kpi_stream_shown,
                    true,
                );
                self.kpi_stream_badge
                    .sync(window, theme, stream, input.now_ms, tr);
                let show_upgrade = !is_narrow
                    && stream.effective == EffectiveStreamKind::RestFocused
                    && input.slot_snapshot.active_ws_count >= input.slot_snapshot.max_ws_slots;
                sync_inline_slot_visible(
                    window,
                    self.kpi_upgrade_ws_slot,
                    &mut self.kpi_upgrade_shown,
                    show_upgrade,
                );
            }
            None => {
                sync_inline_slot_visible(
                    window,
                    self.kpi_stream_wrap,
                    &mut self.kpi_stream_shown,
                    false,
                );
                sync_inline_slot_visible(
                    window,
                    self.kpi_upgrade_ws_slot,
                    &mut self.kpi_upgrade_shown,
                    false,
                );
            }
        }

        if let Some(st) = input.focused_wallet_state {
            let mode_key = match st.abstraction {
                HyperliquidUserAbstraction::UnifiedAccount => {
                    Some("widget.hyperliquid_wallet.kpi.mode_unified")
                }
                HyperliquidUserAbstraction::PortfolioMargin => {
                    Some("widget.hyperliquid_wallet.kpi.mode_portfolio_margin")
                }
                _ if st
                    .spot_state
                    .as_ref()
                    .is_some_and(|s| s.portfolio_margin_enabled) =>
                {
                    Some("widget.hyperliquid_wallet.kpi.mode_portfolio_margin")
                }
                _ => None,
            };
            match mode_key {
                Some(key) if !is_narrow => {
                    sync_inline_slot_visible(
                        window,
                        self.kpi_mode_slot,
                        &mut self.kpi_mode_shown,
                        true,
                    );
                    self.kpi_mode_badge
                        .set_content(window, tr.text(key), BadgeTone::Accent, theme);
                }
                _ => sync_inline_slot_visible(
                    window,
                    self.kpi_mode_slot,
                    &mut self.kpi_mode_shown,
                    false,
                ),
            }

            let role_badge = match st.role {
                Some(HyperliquidUserRole::Agent { .. }) => Some((
                    tr.text("widget.hyperliquid_wallet.kpi.role_agent"),
                    BadgeTone::Warning,
                )),
                Some(HyperliquidUserRole::Vault) => Some((
                    tr.text("widget.hyperliquid_wallet.kpi.role_vault"),
                    BadgeTone::Info,
                )),
                Some(HyperliquidUserRole::SubAccount { .. }) => Some((
                    tr.text("widget.hyperliquid_wallet.kpi.role_subaccount"),
                    BadgeTone::Neutral,
                )),
                Some(HyperliquidUserRole::Missing) => Some((
                    tr.text("widget.hyperliquid_wallet.kpi.role_missing"),
                    BadgeTone::Warning,
                )),
                _ => st.fees.as_ref().map(|f| {
                    let taker_bps = dec_to_f64(f.user_cross_rate) * 10_000.0;
                    (format_smolstr!("{taker_bps:.1}bp"), BadgeTone::Neutral)
                }),
            };
            match role_badge {
                Some((txt, tone)) if !is_narrow => {
                    sync_inline_slot_visible(
                        window,
                        self.kpi_role_slot,
                        &mut self.kpi_role_shown,
                        true,
                    );
                    self.kpi_role_badge.set_content(window, txt, tone, theme);
                }
                _ => sync_inline_slot_visible(
                    window,
                    self.kpi_role_slot,
                    &mut self.kpi_role_shown,
                    false,
                ),
            }

            let can_merge = !is_narrow
                && matches!(
                    &input.config.scope,
                    ActiveScope::Wallet {
                        sub_account: None,
                        ..
                    }
                )
                && !st.sub_accounts.is_empty();
            sync_inline_slot_visible(
                window,
                self.kpi_merge_subs_slot,
                &mut self.kpi_merge_shown,
                can_merge,
            );
            if can_merge {
                let merged = matches!(
                    &input.config.scope,
                    ActiveScope::Wallet {
                        merge_sub_accounts: true,
                        ..
                    }
                );
                self.kpi_merge_subs_btn.set_active(window, merged, theme);
            }
        } else {
            sync_inline_slot_visible(window, self.kpi_mode_slot, &mut self.kpi_mode_shown, false);
            sync_inline_slot_visible(window, self.kpi_role_slot, &mut self.kpi_role_shown, false);
            sync_inline_slot_visible(
                window,
                self.kpi_merge_subs_slot,
                &mut self.kpi_merge_shown,
                false,
            );
        }

        let show_trunc = !is_narrow && (agg.any_fills_truncated || agg.any_orders_truncated);
        sync_inline_slot_visible(
            window,
            self.kpi_trunc_slot,
            &mut self.kpi_trunc_shown,
            show_trunc,
        );
        if show_trunc {
            let txt = if agg.any_fills_truncated {
                tr.text("widget.hyperliquid_wallet.activity.fills_truncated_10k")
            } else {
                tr.text("widget.hyperliquid_wallet.activity.orders_truncated_2k")
            };
            self.kpi_trunc_badge
                .set_content(window, txt, BadgeTone::Warning, theme);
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
                let _ = window.set_layout_style(
                    self.banner_slot,
                    LayoutStyle::default()
                        .column()
                        .width_percent(1.0)
                        .padding(LogicalEdges::xy(sp.sm, sp.xs))
                        .gap(px(0.0), sp.xs)
                        .flex_shrink(0.0),
                );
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
                let _ = window.set_layout_style(
                    self.banner_slot,
                    LayoutStyle::default()
                        .column()
                        .width_percent(1.0)
                        .padding(LogicalEdges::xy(sp.sm, sp.xs))
                        .gap(px(0.0), sp.xs)
                        .flex_shrink(0.0),
                );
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
                let _ = window.set_layout_style(
                    self.banner_slot,
                    LayoutStyle::default()
                        .column()
                        .width_percent(1.0)
                        .padding(LogicalEdges::xy(sp.sm, sp.xs))
                        .gap(px(0.0), sp.xs)
                        .flex_shrink(0.0),
                );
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

    pub fn toggle_overflow_popover(
        &mut self,
        ctx: &mut UiContext<'_>,
        config: &HyperliquidWalletConfig,
        tier: ToolbarTier,
        lang: &LanguageState,
    ) {
        if let Some(pop) = self.overflow_popover.take() {
            pop.handle.dismiss(ctx.window);
            return;
        }
        let anchor = self.overflow_btn.root();
        let tr = lang.translate();
        let a_dis = Rc::clone(&self.actions);
        let d_dis = self.dispatcher.clone();
        let config = config.clone();
        let actions = Rc::clone(&self.actions);
        let dispatcher = self.dispatcher.clone();
        let privacy_sw_cell: Rc<RefCell<Option<SwitchHandle>>> = Rc::new(RefCell::new(None));
        let psw_ref = Rc::clone(&privacy_sw_cell);
        let dust_opts = dust_select_options(lang);
        let win_opts = history_window_options(lang);

        let handle = Popover::new()
            .side(PopupSide::Bottom)
            .align(PopupAlign::End)
            .width(px(OVERFLOW_POPOVER_W_PX))
            .a11y_label(tr.text("widget.hyperliquid_wallet.toolbar.more_actions"))
            .open_anchored(
                ctx,
                anchor,
                move |c, panel| {
                    let a_csv = Rc::clone(&actions);
                    let d_csv = dispatcher.clone();
                    SettingRow::new(tr.text("widget.hyperliquid_wallet.toolbar.export_csv"))
                        .mount_with(c, panel, |c2, slot| {
                            Button::new(tr.text("widget.hyperliquid_wallet.toolbar.export_csv"))
                                .leading_icon(IconName::Copy)
                                .tone(ButtonTone::Default)
                                .size(ControlSize::Xs)
                                .mount_with(c2, slot, move || {
                                    push_action(&a_csv, &d_csv, ViewAction::ExportCsv);
                                });
                        });

                    if config.active_tab == DomainTab::Positions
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

                    if config.active_tab == DomainTab::Activity
                        && config.activity_subtab != ActivitySubTab::LiveFeed
                    {
                        let a_w = Rc::clone(&actions);
                        let d_w = dispatcher.clone();
                        SettingRow::new(tr.text("widget.hyperliquid_wallet.toolbar.window_label"))
                            .mount_with(c, panel, |c2, slot| {
                                Select::new(
                                    win_opts,
                                    HistoryWindow::ALL
                                        .iter()
                                        .position(|&w| w == config.history_window),
                                )
                                .size(ControlSize::Xs)
                                .width(px(96.0))
                                .mount_with(c2, slot, move |idx| {
                                    if let Some(&w) = HistoryWindow::ALL.get(idx) {
                                        push_action(&a_w, &d_w, ViewAction::SetHistoryWindow(w));
                                    }
                                });
                            });
                    }

                    if config.active_tab == DomainTab::Analytics {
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

                    if tier == ToolbarTier::UltraNarrow {
                        Separator::horizontal().mount(c, panel);
                        let a_al = Rc::clone(&actions);
                        let d_al = dispatcher.clone();
                        SettingRow::new(tr.text("widget.hyperliquid_wallet.toolbar.alerts"))
                            .mount_with(c, panel, |c2, slot| {
                                Button::new(tr.text("widget.hyperliquid_wallet.alerts.title"))
                                    .leading_icon(if config.alerts.enabled {
                                        IconName::Bell
                                    } else {
                                        IconName::BellSlash
                                    })
                                    .tone(ButtonTone::Default)
                                    .size(ControlSize::Xs)
                                    .active(config.alerts.enabled)
                                    .mount_with(c2, slot, move || {
                                        push_action(&a_al, &d_al, ViewAction::ToggleAlertsPopover);
                                    });
                            });

                        let a_pr = Rc::clone(&actions);
                        let d_pr = dispatcher.clone();
                        let (_, sw) = SettingRow::new(
                            tr.text("widget.hyperliquid_wallet.toolbar.privacy_hide"),
                        )
                        .mount_with(c, panel, |c2, slot| {
                            Switch::new(config.privacy_mode)
                                .size(ControlSize::Xs)
                                .mount_with(c2, slot, move || {
                                    push_action(&a_pr, &d_pr, ViewAction::TogglePrivacy);
                                })
                        });
                        *psw_ref.borrow_mut() = Some(sw);
                    }
                },
                Some(Box::new(move |_, _| {
                    push_action(&a_dis, &d_dis, ViewAction::OverflowPopoverDismissed);
                })),
            );
        self.overflow_popover = Some(OverflowPopoverDom {
            handle,
            privacy_switch: privacy_sw_cell.borrow_mut().take(),
        });
    }

    pub fn on_overflow_dismissed(&mut self) {
        self.overflow_popover = None;
    }

    pub fn dismiss_overflow(&mut self, window: &mut Window) {
        if let Some(pop) = self.overflow_popover.take() {
            pop.handle.dismiss(window);
        }
    }

    pub fn on_theme_or_locale(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        config: &HyperliquidWalletConfig,
    ) {
        let theme_arc = std::sync::Arc::clone(&ctx.theme);
        let theme: &Theme = &theme_arc;
        let p = theme.palette;
        let tr = lang.translate();
        self.last_locale = lang.current();

        let active_idx = config.active_tab.index();
        for (idx, (&tab_node, &domain_tab)) in self
            .tab_bar
            .tabs()
            .iter()
            .zip(DomainTab::ALL.iter())
            .enumerate()
        {
            let active = idx == active_idx;
            let label = tr.text(domain_tab.label_key());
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

        self.sidebar_add_btn.sync_theme(ctx.window, theme);
        self.sidebar_add_btn.set_label(
            ctx.window,
            tr.text("widget.hyperliquid_wallet.sidebar.add_manage"),
        );
        self.sidebar_collapse_btn.sync_theme(ctx.window, theme);
        let col_tip = tr.text("widget.hyperliquid_wallet.sidebar.collapse");
        ctx.window
            .set_tooltip(self.sidebar_collapse_btn.root(), Some(col_tip.clone()));
        ctx.window
            .set_a11y_label(self.sidebar_collapse_btn.root(), col_tip);

        self.sidebar_search_input.set_placeholder(
            ctx.window,
            tr.text("widget.hyperliquid_wallet.sidebar.search_placeholder"),
            theme,
        );
        self.sidebar_list.sync_theme(ctx.window, &theme_arc);
        let _ = ctx.window.set_text(
            self.sidebar_empty_search,
            tr.text("widget.hyperliquid_wallet.sidebar.empty_search"),
        );
        ctx.window
            .set_text_color(self.sidebar_empty_search, p.text_muted);

        self.sidebar_quota_text.invalidate_style();

        self.expand_btn.sync_theme(ctx.window, theme);
        self.scope_combobox.sync_theme(ctx.window, theme);
        self.scope_combobox.set_placeholder(
            ctx.window,
            tr.text("widget.hyperliquid_wallet.sidebar.all_wallets_placeholder"),
        );
        self.toolbar_add_btn.sync_theme(ctx.window, theme);
        self.overview_view_seg.sync_theme(ctx.window, theme);
        self.overview_sort_select.set_options(
            ctx.window,
            overview_sort_options(lang),
            self.overview_sort_select.selected(),
            theme,
        );
        self.positions_sub_seg.sync_theme(ctx.window, theme);
        let pos_labels: Vec<SmolStr> = PositionsSubTab::ALL
            .iter()
            .map(|s| tr.text(s.label_key()))
            .collect();
        self.positions_sub_seg.set_labels(ctx.window, &pos_labels);
        self.positions_sub_sel.set_options(
            ctx.window,
            positions_sub_select_options(lang),
            self.positions_sub_sel.selected(),
            theme,
        );
        self.dust_select.set_options(
            ctx.window,
            dust_select_options(lang),
            self.dust_select.selected(),
            theme,
        );
        self.orders_sub_seg.sync_theme(ctx.window, theme);
        let ord_labels: Vec<SmolStr> = OrdersSubTab::ALL
            .iter()
            .map(|s| tr.text(s.label_key()))
            .collect();
        self.orders_sub_seg.set_labels(ctx.window, &ord_labels);
        self.orders_sub_sel.set_options(
            ctx.window,
            orders_sub_select_options(lang),
            self.orders_sub_sel.selected(),
            theme,
        );
        self.activity_sub_seg.sync_theme(ctx.window, theme);
        let act_labels: Vec<SmolStr> = ActivitySubTab::ALL
            .iter()
            .map(|s| tr.text(s.label_key()))
            .collect();
        self.activity_sub_seg.set_labels(ctx.window, &act_labels);
        self.activity_sub_sel.set_options(
            ctx.window,
            activity_sub_select_options(lang),
            self.activity_sub_sel.selected(),
            theme,
        );
        self.window_select.set_options(
            ctx.window,
            history_window_options(lang),
            self.window_select.selected(),
            theme,
        );
        self.feed_cat_select.set_options(
            ctx.window,
            feed_category_options(lang),
            self.feed_cat_select.selected(),
            theme,
        );
        self.analytics_range_seg.sync_theme(ctx.window, theme);
        let ar_labels: Vec<SmolStr> = AnalyticsRange::ALL
            .iter()
            .map(|r| tr.text(r.label_key()))
            .collect();
        self.analytics_range_seg.set_labels(ctx.window, &ar_labels);
        self.analytics_range_sel.set_options(
            ctx.window,
            analytics_range_select_options(lang),
            self.analytics_range_sel.selected(),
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

        let coin_ph = tr.text("widget.hyperliquid_wallet.toolbar.search_coin");
        self.positions_search
            .set_placeholder(ctx.window, coin_ph.clone(), theme);
        self.orders_search
            .set_placeholder(ctx.window, coin_ph, theme);

        self.csv_btn.sync_theme(ctx.window, theme);
        self.overflow_btn.sync_theme(ctx.window, theme);
        self.alerts_btn.sync_theme(ctx.window, theme);
        self.privacy_btn.sync_theme(ctx.window, theme);
        self.sync_privacy_button(ctx.window, config.privacy_mode, theme, lang);

        let meta_ts = single_line_ts(theme, TextRole::Meta, p.text_muted, TextAlign::Start);
        self.kpi_equity_label.set_text_content(
            ctx.window,
            TextContent::styled(
                tr.text("widget.hyperliquid_wallet.kpi.total_equity"),
                meta_ts.clone(),
            ),
        );
        self.kpi_upnl_label.set_text_content(
            ctx.window,
            TextContent::styled(
                tr.text("widget.hyperliquid_wallet.kpi.total_upnl"),
                meta_ts.clone(),
            ),
        );
        self.kpi_margin_label.set_text_content(
            ctx.window,
            TextContent::styled(
                tr.text("widget.hyperliquid_wallet.kpi.margin_usage"),
                meta_ts.clone(),
            ),
        );
        self.kpi_lev_label.set_text_content(
            ctx.window,
            TextContent::styled(
                tr.text("widget.hyperliquid_wallet.kpi.eff_leverage"),
                meta_ts.clone(),
            ),
        );
        self.kpi_carry_label.set_text_content(
            ctx.window,
            TextContent::styled(
                tr.text("widget.hyperliquid_wallet.kpi.funding_carry_24h"),
                meta_ts,
            ),
        );
        self.kpi_equity_val.invalidate_style();
        self.kpi_upnl_val.invalidate_style();
        self.kpi_margin_val.invalidate_style();
        self.kpi_lev_val.invalidate_style();
        self.kpi_carry_val.invalidate_style();
        self.kpi_stream_badge.sync_theme(ctx.window, theme);
        self.kpi_upgrade_ws_btn.sync_theme(ctx.window, theme);
        self.kpi_upgrade_ws_btn.set_label(
            ctx.window,
            tr.text("widget.hyperliquid_wallet.stream.upgrade_ws"),
        );
        self.kpi_merge_subs_btn.sync_theme(ctx.window, theme);
        self.kpi_merge_subs_btn.set_label(
            ctx.window,
            tr.text("widget.hyperliquid_wallet.sidebar.merge_subaccounts"),
        );

        let mut et_ts = theme.text_style(TextRole::SectionTitle, p.text_primary);
        et_ts.align = TextAlign::Center;
        self.empty_title.set_text_content(
            ctx.window,
            TextContent::styled(
                tr.text("widget.hyperliquid_wallet.empty.no_wallets_title"),
                et_ts,
            ),
        );
        let mut ed_ts = theme.text_style(TextRole::Body, p.text_muted);
        ed_ts.align = TextAlign::Center;
        ed_ts.wrap = TextWrap::Word;
        self.empty_desc.set_text_content(
            ctx.window,
            TextContent::styled(
                tr.text("widget.hyperliquid_wallet.empty.no_wallets_desc"),
                ed_ts,
            ),
        );
        self.empty_add_btn.sync_theme(ctx.window, theme);
        self.empty_add_btn.set_label(
            ctx.window,
            tr.text("widget.hyperliquid_wallet.empty.add_wallet_cta"),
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

        let _ = ctx.window.set_visual_style(
            self.sidebar_divider,
            VisualStyle::default().with_background(p.divider),
        );
        let _ = ctx.window.set_visual_style(
            self.kpi_divider,
            VisualStyle::default().with_background(p.divider),
        );
        self.last_banner_key = SmolStr::default();
        self.last_combo_fp = 0;
        self.last_tags_fp = 0;
        self.last_dex_fp = 0;
        self.dismiss_overflow(ctx.window);
    }
}

fn mount_header_tab_bar(
    header_slot: NodeId,
    ctx: &mut UiContext<'_>,
    lang: &LanguageState,
    active_tab: DomainTab,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
) -> TabBarHandle {
    let items: Vec<TabItem> = DomainTab::ALL
        .iter()
        .map(|tab| TabItem::new(tab.label_key(), lang.text(tab.label_key())))
        .collect();
    let a = Rc::clone(actions);
    let d = dispatcher.clone();
    TabBar::new(items, active_tab.index())
        .size(ControlSize::Xs)
        .flush_bottom(true)
        .fit_content(true)
        .mount_with(ctx, header_slot, move |idx| {
            if let Some(tab) = DomainTab::from_index(idx) {
                push_action(&a, &d, ViewAction::SelectDomainTab(tab));
            }
        })
}

fn dispatch_sidebar_activate(key: &SidebarEntryKey, actions: &ActionSink, dispatcher: &Dispatcher) {
    match key {
        SidebarEntryKey::Bundle(id) => {
            push_action(
                actions,
                dispatcher,
                ViewAction::ClickSidebarBundle(id.clone()),
            );
        }
        SidebarEntryKey::Wallet(addr) => {
            push_action(actions, dispatcher, ViewAction::ClickSidebarWallet(*addr));
        }
        SidebarEntryKey::SubAccount { master, sub } => {
            push_action(
                actions,
                dispatcher,
                ViewAction::ClickSidebarSubAccount {
                    master: *master,
                    sub: *sub,
                },
            );
        }
        SidebarEntryKey::BundlesHeader | SidebarEntryKey::WalletsHeader => {}
    }
}

fn sidebar_section_inner_layout(pad_x: ui::math::LogicalPx) -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .fill()
        .align_center()
        .padding(LogicalEdges::xy(pad_x, px(0.0)))
        .overflow_hidden()
}

fn sidebar_item_inner_layout(is_sub: bool) -> LayoutStyle {
    let left_pad = if is_sub { px(18.0) } else { px(8.0) };
    LayoutStyle::default()
        .column()
        .fill()
        .relative()
        .justify_between()
        .padding(LogicalEdges::new(left_pad, px(4.0), px(6.0), px(4.0)))
        .overflow_hidden()
}

fn sidebar_color_stripe_layout() -> LayoutStyle {
    LayoutStyle::default()
        .absolute()
        .inset_xy(px(0.0), px(9.0))
        .size(px(2.0), px(24.0))
}

fn sidebar_chevron_layout() -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .size(px(14.0), px(14.0))
        .align_center()
        .justify_center()
        .flex_shrink(0.0)
}

fn mount_sidebar_slot(ctx: &mut UiContext<'_>, row_node: NodeId) -> SidebarRowSlot {
    let theme_arc = Arc::clone(&ctx.theme);
    let theme: &Theme = &theme_arc;
    let (p, sp) = (theme.palette, theme.spacing);

    let bound_chevron_wallet: Rc<Cell<Option<EvmAddress>>> = Rc::new(Cell::new(None));
    let action_ctx: Rc<RefCell<Option<(ActionSink, Dispatcher)>>> = Rc::new(RefCell::new(None));

    let section_inner = ctx.mount_box(
        row_node,
        LayoutStyle::default().display_none(),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(section_inner, true);
    let sec_ts = single_line_ts(theme, TextRole::Meta, p.text_dim, TextAlign::Start);
    let sec_text_node = ctx.mount_text_styled(
        section_inner,
        SmolStr::new_static(""),
        sec_ts.clone(),
        LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
    );
    ctx.window.set_pointer_transparent(sec_text_node, true);

    let item_inner = ctx.mount_box(
        row_node,
        sidebar_item_inner_layout(false),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(item_inner, true);

    let color_stripe = ctx.mount_box(
        item_inner,
        sidebar_color_stripe_layout(),
        VisualStyle::default()
            .with_background(p.follow_groups[0].dot)
            .with_radius(theme.radius.pill),
    );
    ctx.window.set_pointer_transparent(color_stripe, true);
    ctx.set_a11y_hidden(color_stripe, true);

    let line1 = ctx.mount_box(
        item_inner,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .height(px(20.0))
            .align_center()
            .gap(sp.xs, px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(line1, true);

    let chevron_btn = ctx.mount_box(
        line1,
        LayoutStyle::default().display_none(),
        VisualStyle::default().with_radius(theme.radius.base),
    );
    ctx.set_cursor(chevron_btn, Cursor::Pointer);
    ctx.window.set_pointer_transparent(chevron_btn, true);
    let chevron_icon = Icon::new(IconName::ChevronRight)
        .size(IconSize::Xs.px())
        .color(p.text_muted)
        .mount(ctx, chevron_btn);
    ctx.window.set_pointer_transparent(chevron_icon, true);

    let bc_ev = Rc::clone(&bound_chevron_wallet);
    let act_ch = Rc::clone(&action_ctx);
    ctx.window
        .on_event(chevron_btn, EventPhase::Target, move |ev, _| {
            if matches!(
                ev.event,
                RoutedEvent::Click {
                    button: PointerButton::Primary,
                    ..
                } | RoutedEvent::KeyDown {
                    key: KeyCode::Enter | KeyCode::Space,
                    repeat: false,
                    ..
                }
            ) {
                if let Some(addr) = bc_ev.get()
                    && let Some((actions, dispatcher)) = act_ch.borrow().as_ref()
                {
                    push_action(
                        actions,
                        dispatcher,
                        ViewAction::ToggleSubAccountsExpand(addr),
                    );
                }
                Propagation::Stop
            } else {
                Propagation::Continue
            }
        });

    let lbl_ts = single_line_ts(
        theme,
        TextRole::CompactLabel,
        p.text_primary,
        TextAlign::Start,
    );
    let lbl_node = ctx.mount_text_styled(
        line1,
        SmolStr::new_static(""),
        lbl_ts.clone(),
        LayoutStyle::default()
            .flex_grow(1.0)
            .flex_shrink(1.0)
            .min_width(px(0.0)),
    );
    ctx.window.set_pointer_transparent(lbl_node, true);

    let pin_icon = Icon::new(IconName::PinFill)
        .size(px(10.0))
        .color(p.accent)
        .mount(ctx, line1);
    ctx.set_layout_style(pin_icon, LayoutStyle::default().display_none());
    ctx.window.set_pointer_transparent(pin_icon, true);

    let badge_wrap = ctx.mount_box(
        line1,
        LayoutStyle::default().row().align_center().flex_shrink(0.0),
        VisualStyle::default(),
    );
    for phase in [EventPhase::Target, EventPhase::Bubble] {
        ctx.window.on_event(badge_wrap, phase, |ev, _| {
            if matches!(
                ev.event,
                RoutedEvent::Click { .. }
                    | RoutedEvent::PointerDown {
                        button: PointerButton::Primary,
                        ..
                    }
            ) {
                Propagation::Stop
            } else {
                Propagation::Continue
            }
        });
    }
    let stream_badge = StreamBadge::mount(ctx, badge_wrap);

    let line2 = ctx.mount_box(
        item_inner,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .justify_between()
            .gap(sp.xs, px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(line2, true);

    let meta_ts = single_line_ts(theme, TextRole::Meta, p.text_muted, TextAlign::Start);
    let sub_meta_node = ctx.mount_text_styled(
        line2,
        SmolStr::new_static(""),
        meta_ts.clone(),
        LayoutStyle::default()
            .flex_grow(1.0)
            .flex_shrink(1.0)
            .min_width(px(0.0)),
    );
    ctx.window.set_pointer_transparent(sub_meta_node, true);

    let nav_ts = single_line_ts(
        theme,
        TextRole::NumericCompact,
        p.text_secondary,
        TextAlign::End,
    );
    let nav_node = ctx.mount_text_styled(
        line2,
        SmolStr::new_static(""),
        nav_ts.clone(),
        LayoutStyle::default().width(px(64.0)).flex_shrink(0.0),
    );
    ctx.window.set_pointer_transparent(nav_node, true);

    SidebarRowSlot {
        row_node,
        section_inner,
        section_text: RetainedTextHandle::adopt(
            sec_text_node,
            RetainedTextMode::FixedBox,
            TextRole::Meta,
            SmolStr::new_static(""),
            sec_ts,
        ),
        item_inner,
        color_stripe,
        chevron_btn,
        chevron_icon,
        pin_icon,
        label: RetainedTextHandle::adopt(
            lbl_node,
            RetainedTextMode::FixedBox,
            TextRole::CompactLabel,
            SmolStr::new_static(""),
            lbl_ts,
        ),
        sub_meta: RetainedTextHandle::adopt(
            sub_meta_node,
            RetainedTextMode::FixedBox,
            TextRole::Meta,
            SmolStr::new_static(""),
            meta_ts,
        ),
        nav: RetainedTextHandle::adopt(
            nav_node,
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            SmolStr::new_static(""),
            nav_ts,
        ),
        badge_wrap,
        stream_badge,
        bound_chevron_wallet,
        action_ctx,
        last_is_header: None,
        last_selected: None,
        last_has_chevron: false,
        last_subs_expanded: false,
        last_has_pin: false,
        last_has_badge: true,
        last_is_sub: false,
        last_color: None,
        last_tip: SmolStr::default(),
        last_a11y_label: SmolStr::default(),
        last_row_index: None,
    }
}

fn mount_kpi_metric(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    label: SmolStr,
    initial_val: SmolStr,
    min_w: ui::math::LogicalPx,
) -> (NodeId, RetainedTextHandle, RetainedTextHandle) {
    let theme_arc = std::sync::Arc::clone(&ctx.theme);
    let theme: &Theme = &theme_arc;
    let p = theme.palette;
    let card = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .column()
            .min_width(min_w)
            .flex_shrink(0.0)
            .gap(px(0.0), px(1.0)),
        VisualStyle::default(),
    );
    let lbl_ts = single_line_ts(theme, TextRole::Meta, p.text_muted, TextAlign::Start);
    let lbl_node = ctx.mount_text_styled(
        card,
        label.clone(),
        lbl_ts.clone(),
        LayoutStyle::default().width_percent(1.0),
    );
    let val_ts = single_line_ts(theme, TextRole::Numeric, p.text_primary, TextAlign::Start);
    let val_node = ctx.mount_text_styled(
        card,
        initial_val.clone(),
        val_ts.clone(),
        LayoutStyle::default().width_percent(1.0),
    );
    (
        card,
        RetainedTextHandle::adopt(
            lbl_node,
            RetainedTextMode::FixedBox,
            TextRole::Meta,
            label,
            lbl_ts,
        ),
        RetainedTextHandle::adopt(
            val_node,
            RetainedTextMode::FixedBox,
            TextRole::Numeric,
            initial_val,
            val_ts,
        ),
    )
}

fn set_kpi_metric_visible(
    window: &mut Window,
    node: NodeId,
    visible: bool,
    min_w: ui::math::LogicalPx,
) {
    let _ = window.set_layout_style(
        node,
        if visible {
            LayoutStyle::default()
                .column()
                .min_width(min_w)
                .flex_shrink(0.0)
                .gap(px(0.0), px(1.0))
        } else {
            LayoutStyle::default().display_none()
        },
    );
}

fn set_inline_slot_visible(window: &mut Window, node: NodeId, visible: bool) {
    let _ = window.set_layout_style(
        node,
        if visible {
            LayoutStyle::default().row().align_center().flex_shrink(0.0)
        } else {
            LayoutStyle::default().display_none()
        },
    );
}

fn sync_inline_slot_visible(window: &mut Window, node: NodeId, cached: &mut bool, visible: bool) {
    if *cached != visible {
        *cached = visible;
        set_inline_slot_visible(window, node, visible);
    }
}

fn set_host_visible(window: &mut Window, node: NodeId, visible: bool) {
    let _ = window.set_layout_style(
        node,
        if visible {
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden()
        } else {
            LayoutStyle::default().display_none()
        },
    );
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

fn overview_sort_options(lang: &LanguageState) -> Vec<SelectOption> {
    vec![
        SelectOption::new(
            "manual",
            lang.text("widget.hyperliquid_wallet.overview.sort_manual"),
        ),
        SelectOption::new(
            "equity",
            lang.text("widget.hyperliquid_wallet.overview.sort_equity"),
        ),
        SelectOption::new(
            "upnl",
            lang.text("widget.hyperliquid_wallet.overview.sort_upnl"),
        ),
        SelectOption::new(
            "pnl",
            lang.text("widget.hyperliquid_wallet.overview.sort_period_pnl"),
        ),
    ]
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

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use data_core::address::EvmAddress;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    animation::PropertyKind,
    app::Window,
    color::Color,
    controls::{
        button::{
            Button, ButtonHandle, ButtonTone, SegmentedControl, SegmentedControlHandle,
            SegmentedOption,
        },
        feedback::{AlertBanner, AlertBannerHandle, AlertTone, Badge, BadgeHandle, BadgeTone},
        forms::{FormField, SettingRow},
        input::{
            NumberInput, NumberInputHandle, SearchInput, SearchInputHandle, TextInput,
            TextInputHandle,
        },
        navigation::{ScrollArea, ScrollAreaHandle},
        overlay::{ConfirmDialog, ModalHandle, ModalPreset, ModalShell, Popover, PopoverHandle},
        scrollbar::{OverlayScrollbar, OverlayScrollbarHandle},
        tabs::{
            TabBar, TabBarHandle, TabItem, underline_tab_indicator_visual,
            underline_tab_state_style, underline_tab_visual,
        },
        toggle::{CheckState, Checkbox, CheckboxHandle, Switch, SwitchHandle},
        virtual_list::KeyedSlotPool,
    },
    interaction::{EventPhase, PopupAlign, PopupSide, Propagation, RoutedEvent},
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        surface::Separator,
    },
    math::{LogicalEdges, clamp_f32, clamp_f64, px},
    runtime::types::Dispatcher,
    style::{Cursor, LayoutStyle, NodeStateStyle, StateStyleTarget, VisualStyle},
    text::shaper::{TextAlign, TextContent},
    theme::{ControlSize, SurfaceRole, TextRole, Theme},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::{
    address_book::{
        AddressBookDocument, BundleId, COLOR_SLOT_COUNT, MAX_BUNDLES, MAX_REALTIME_WS_SLOTS,
        MAX_WALLETS, WalletStreamMode,
    },
    config::{
        AlertConfig, MAX_ALERT_NOTIONAL_USD, MAX_LIQ_DISTANCE_THRESHOLD_PCT,
        MIN_ALERT_NOTIONAL_USD, MIN_LIQ_DISTANCE_THRESHOLD_PCT,
    },
    coordinator::WsSlotAllocationSnapshot,
    engine::{WalletEngine, ascii_contains_ignore_case},
    format::{PrivacyMask, format_short_address},
    model::WalletStreamStatus,
    view::{
        actions::{ActionSink, ViewAction, bump_counter, push_action},
        badge_sync::build_stream_tooltip,
        shell::single_line_ts,
        text_sync::{
            FixedBoxText, IntrinsicText, compute_visible_pool_count, configure_interactive,
            effective_row_height, is_activate, mount_box_plain, mount_icon_px, mount_text_plain,
            set_pointer_transparent,
        },
    },
};

const MANAGE_MODAL_W_PX: f32 = 640.0;
const MANAGE_MODAL_MAX_H_PX: f32 = 580.0;
const MANAGE_ROW_H_PX: f32 = 38.0;
const MANAGE_LIST_H_PX: f32 = 380.0;
const MANAGE_POOL_INIT_ROWS: usize = 12;
const BUNDLE_ROW_H_PX: f32 = 40.0;
const STACKED_MODAL_W_PX: f32 = 520.0;
const BUNDLE_MODAL_MAX_H_PX: f32 = 580.0;
const BUNDLE_MEMBERS_LIST_H_PX: f32 = 180.0;
const ALERTS_POPOVER_W_PX: f32 = 316.0;

#[derive(Clone, Debug)]
pub enum PendingDeleteTarget {
    Wallet { address: EvmAddress, label: SmolStr },
    Bundle { id: BundleId, name: SmolStr },
}

#[derive(Clone, Debug, Default)]
pub struct ManageModalDraft {
    pub active_tab: usize,
    pub add_input: SmolStr,
    pub notice: Option<(AlertTone, SmolStr)>,
    pub editing_wallet: Option<EvmAddress>,
    pub edit_alias: SmolStr,
    pub edit_tags: SmolStr,
    pub edit_note: SmolStr,
    pub edit_color: u8,
    pub edit_alerts: bool,
    pub editing_bundle: Option<Option<BundleId>>,
    pub bundle_name: SmolStr,
    pub bundle_color: u8,
    pub bundle_include_subs: bool,
    pub bundle_members: Vec<EvmAddress>,
    pub bundle_search: SmolStr,
    pub bundle_error: Option<(AlertTone, SmolStr)>,
    pub list_scroll_y: f32,
}

struct ColorSwatchSlot {
    container: NodeId,
    dot: NodeId,
    check_icon: NodeId,
}

struct ManageWalletRowSlot {
    root: NodeId,
    color_stripe: NodeId,
    pin_btn: ButtonHandle,
    name: FixedBoxText,
    addr: FixedBoxText,
    bell_btn: ButtonHandle,
    mode_seg: SegmentedControlHandle,
    edit_btn: ButtonHandle,
    delete_btn: ButtonHandle,
    bound_addr: Rc<Cell<Option<EvmAddress>>>,
    bound_ws: Rc<Cell<bool>>,
    syncing_seg: Rc<Cell<bool>>,
    visible: bool,
    last_y: f32,
    last_color: Option<Color>,
    last_pinned: Option<bool>,
    last_alerts_enabled: Option<bool>,
    last_ws_tip: SmolStr,
    last_rest_tip: SmolStr,
}

struct MountedManageModal {
    seq: u64,
    handle: ModalHandle,
    tab_bar: TabBarHandle,
    wallets_tab_root: NodeId,
    ws_quota_badge: BadgeHandle,
    rest_quota_badge: BadgeHandle,
    add_input: TextInputHandle,
    add_btn: ButtonHandle,
    notice_wrap: NodeId,
    notice_banner: AlertBannerHandle,
    notice_shown: bool,
    list_host: NodeId,
    list_viewport_h: f32,
    wallet_rows: Vec<ManageWalletRowSlot>,
    wallet_pool: KeyedSlotPool<EvmAddress>,
    wallet_scrollbar: OverlayScrollbarHandle,
    wallet_empty_lbl: NodeId,
    empty_shown: bool,
    bundles_tab_root: NodeId,
    bundles_count_text: FixedBoxText,
    new_bundle_btn: ButtonHandle,
    bundles_scroll: ScrollAreaHandle,
    bundles_body: NodeId,
    last_bundles_fp: u64,
    last_tab: usize,
}

struct MountedEditWalletModal {
    seq: u64,
    handle: ModalHandle,
    color_swatches: Vec<ColorSwatchSlot>,
    alerts_switch: SwitchHandle,
    cancel_btn: ButtonHandle,
    save_btn: ButtonHandle,
}

struct BundleMemberRow {
    root: NodeId,
    checkbox: CheckboxHandle,
    address: EvmAddress,
    haystack: SmolStr,
    visible: bool,
}

struct MountedBundleModal {
    seq: u64,
    handle: ModalHandle,
    error_wrap: NodeId,
    error_banner: AlertBannerHandle,
    error_shown: bool,
    color_swatches: Vec<ColorSwatchSlot>,
    include_subs_switch: SwitchHandle,
    selected_count_text: IntrinsicText,
    members_search: SearchInputHandle,
    members_scroll: ScrollAreaHandle,
    member_rows: Vec<BundleMemberRow>,
    cancel_btn: ButtonHandle,
    submit_btn: ButtonHandle,
}

struct MountedSwapModal {
    seq: u64,
    handle: ModalHandle,
}

struct AlertsPopoverControls {
    master_sw: SwitchHandle,
    toast_sw: SwitchHandle,
    sound_sw: SwitchHandle,
    fill_sw: SwitchHandle,
    flip_sw: SwitchHandle,
    liq_sw: SwitchHandle,
    liq_dist_sw: SwitchHandle,
    twap_sw: SwitchHandle,
    transfer_sw: SwitchHandle,
    min_notional_in: NumberInputHandle,
    liq_dist_in: NumberInputHandle,
}

struct MountedAlertsPopover {
    handle: PopoverHandle,
    controls: AlertsPopoverControls,
}

pub struct ModalsHost {
    pub draft: ManageModalDraft,
    next_seq: u64,
    manage: Option<MountedManageModal>,
    edit_wallet_modal: Option<MountedEditWalletModal>,
    bundle_modal: Option<MountedBundleModal>,
    swap_modal: Option<MountedSwapModal>,
    confirm_modal: Option<(ModalHandle, PendingDeleteTarget)>,
    alerts_popover: Option<MountedAlertsPopover>,
    actions: ActionSink,
    dispatcher: Dispatcher,
}

impl ModalsHost {
    pub fn new(actions: ActionSink, dispatcher: Dispatcher) -> Self {
        Self {
            draft: ManageModalDraft::default(),
            next_seq: 1,
            manage: None,
            edit_wallet_modal: None,
            bundle_modal: None,
            swap_modal: None,
            confirm_modal: None,
            alerts_popover: None,
            actions,
            dispatcher,
        }
    }

    fn alloc_seq(&mut self) -> u64 {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        seq
    }

    pub fn is_manage_open(&self) -> bool {
        self.manage.is_some()
    }

    pub fn is_edit_wallet_open(&self) -> bool {
        self.edit_wallet_modal.is_some()
    }

    pub fn is_bundle_modal_open(&self) -> bool {
        self.bundle_modal.is_some()
    }

    pub fn is_swap_open(&self) -> bool {
        self.swap_modal.is_some()
    }

    pub fn is_confirm_open(&self) -> bool {
        self.confirm_modal.is_some()
    }

    pub fn is_alerts_open(&self) -> bool {
        self.alerts_popover.is_some()
    }

    pub fn manage_modal_root(&self) -> Option<NodeId> {
        self.manage.as_ref().map(|m| m.handle.panel())
    }

    pub fn manage_add_input_node(&self) -> Option<NodeId> {
        self.manage.as_ref().map(|m| m.add_input.text_node())
    }

    pub fn edit_wallet_modal_root(&self) -> Option<NodeId> {
        self.edit_wallet_modal.as_ref().map(|m| m.handle.panel())
    }

    pub fn bundle_modal_root(&self) -> Option<NodeId> {
        self.bundle_modal.as_ref().map(|m| m.handle.panel())
    }

    pub fn swap_modal_root(&self) -> Option<NodeId> {
        self.swap_modal.as_ref().map(|m| m.handle.panel())
    }

    pub fn confirm_modal_root(&self) -> Option<NodeId> {
        self.confirm_modal.as_ref().map(|(h, _)| h.panel())
    }

    pub fn pending_delete(&self) -> Option<&PendingDeleteTarget> {
        self.confirm_modal.as_ref().map(|(_, t)| t)
    }

    pub fn set_manage_list_viewport_h(&mut self, height: f32) {
        if height.is_finite()
            && height > 1.0
            && let Some(m) = self.manage.as_mut()
        {
            m.list_viewport_h = height;
        }
    }

    pub fn scroll_manage_by(&mut self, delta_y: f32, total_wallets: usize, dpr: f32) {
        if !delta_y.is_finite() || total_wallets == 0 {
            return;
        }
        let vp_h = self
            .manage
            .as_ref()
            .map_or(MANAGE_LIST_H_PX, |m| m.list_viewport_h);
        let row_h = effective_row_height(MANAGE_ROW_H_PX, dpr);
        let max_scroll = ((total_wallets as f32) * row_h - vp_h).max(0.0);
        self.draft.list_scroll_y = clamp_f32(self.draft.list_scroll_y + delta_y, 0.0, max_scroll);
    }

    pub fn set_manage_scroll_px(&mut self, px_off: f32, total_wallets: usize, dpr: f32) {
        if !px_off.is_finite() {
            return;
        }
        let vp_h = self
            .manage
            .as_ref()
            .map_or(MANAGE_LIST_H_PX, |m| m.list_viewport_h);
        let row_h = effective_row_height(MANAGE_ROW_H_PX, dpr);
        let max_scroll = ((total_wallets as f32) * row_h - vp_h).max(0.0);
        self.draft.list_scroll_y = clamp_f32(px_off, 0.0, max_scroll);
    }

    pub fn open_manage_modal(
        &mut self,
        ctx: &mut UiContext<'_>,
        book: &AddressBookDocument,
        slots: &WsSlotAllocationSnapshot,
        stream_lookup: &dyn Fn(EvmAddress) -> WalletStreamStatus,
        now_ms: i64,
        lang: &LanguageState,
    ) {
        if self.manage.is_some() {
            self.sync_manage_modal(ctx, book, slots, stream_lookup, now_ms, lang);
            return;
        }
        bump_counter(|c| c.modal_rebuilds += 1);

        let seq = self.alloc_seq();
        let tr = lang.translate();
        let theme = ctx.theme.clone();
        let (p, sp, ch) = (theme.palette, theme.spacing, theme.chrome);

        let a_dis = Rc::clone(&self.actions);
        let d_dis = self.dispatcher.clone();
        let handle = ModalShell::new(tr.text("widget.hyperliquid_wallet.manage.title"))
            .preset(ModalPreset::Form)
            .width(px(MANAGE_MODAL_W_PX))
            .max_height(px(MANAGE_MODAL_MAX_H_PX))
            .flush_body(true)
            .show_footer(false)
            .animate_enter(false)
            .mount(
                ctx,
                Some(Box::new(move |_, _| {
                    push_action(&a_dis, &d_dis, ViewAction::CloseManageModal(seq));
                })),
            );
        let body = handle.body();

        let tab_bar_root = mount_box_plain(
            ctx,
            body,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .height(px(ch.pane_toolbar.0 + 1.0))
                .flex_shrink(0.0)
                .overflow_hidden(),
        );
        let tab_bar_row = mount_box_plain(
            ctx,
            tab_bar_root,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(ch.pane_toolbar)
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(sp.xs, px(0.0)))
                .align_center()
                .overflow_hidden(),
        );
        let a_tab = Rc::clone(&self.actions);
        let d_tab = self.dispatcher.clone();
        let tab_bar = TabBar::new(
            vec![
                TabItem::new(
                    "wallets",
                    tr.text("widget.hyperliquid_wallet.manage.tab_wallets"),
                ),
                TabItem::new(
                    "bundles",
                    tr.text("widget.hyperliquid_wallet.manage.tab_bundles"),
                ),
            ],
            self.draft.active_tab,
        )
        .size(ControlSize::Xs)
        .flush_bottom(true)
        .fit_content(true)
        .mount_with(ctx, tab_bar_row, move |idx| {
            push_action(&a_tab, &d_tab, ViewAction::ManageModalTab(idx));
        });
        Separator::horizontal().mount(ctx, tab_bar_root);

        let padded_body = mount_box_plain(
            ctx,
            body,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_height(px(0.0))
                .padding(LogicalEdges::all(sp.md))
                .overflow_hidden(),
        );

        let show_wallets = self.draft.active_tab == 0;
        let wallets_tab_root = mount_box_plain(
            ctx,
            padded_body,
            if show_wallets {
                manage_tab_root_layout(sp.sm)
            } else {
                LayoutStyle::default().display_none()
            },
        );

        let top_bar = mount_box_plain(
            ctx,
            wallets_tab_root,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .gap(sp.xs, px(0.0))
                .flex_shrink(0.0),
        );
        let ws_used = book.permanent_ws_count();
        let ws_txt = tr.format(
            "widget.hyperliquid_wallet.manage.ws_quota_badge",
            &[("used", &ws_used), ("limit", &MAX_REALTIME_WS_SLOTS)],
        );
        let ws_quota_badge = Badge::new(ws_txt)
            .tone(if ws_used >= MAX_REALTIME_WS_SLOTS {
                BadgeTone::Warning
            } else {
                BadgeTone::Success
            })
            .mount(ctx, top_bar);

        let rest_used = book.rest_wallet_count();
        let rest_limit = book.rest_capacity();
        let rest_txt = tr.format(
            "widget.hyperliquid_wallet.manage.rest_quota_badge",
            &[("used", &rest_used), ("limit", &rest_limit)],
        );
        let rest_quota_badge = Badge::new(rest_txt)
            .tone(if book.wallets.len() >= MAX_WALLETS {
                BadgeTone::Warning
            } else {
                BadgeTone::Info
            })
            .mount(ctx, top_bar);

        let add_wrap = mount_box_plain(
            ctx,
            top_bar,
            LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
        );
        let a_ac = Rc::clone(&self.actions);
        let d_ac = self.dispatcher.clone();
        let a_as = Rc::clone(&self.actions);
        let d_as = self.dispatcher.clone();
        let add_input = TextInput::new(self.draft.add_input.clone())
            .placeholder(tr.text("widget.hyperliquid_wallet.manage.addr_placeholder"))
            .size(ControlSize::Xs)
            .a11y_label(tr.text("widget.hyperliquid_wallet.manage.address_label"))
            .mount_with(
                ctx,
                add_wrap,
                move |v| push_action(&a_ac, &d_ac, ViewAction::ManageAddDraftChanged(v)),
                move |_| push_action(&a_as, &d_as, ViewAction::ManageAddWalletSubmit),
            );
        let a_ab = Rc::clone(&self.actions);
        let d_ab = self.dispatcher.clone();
        let add_btn = Button::new(tr.text("widget.hyperliquid_wallet.manage.add_btn"))
            .leading_icon(IconName::Plus)
            .tone(ButtonTone::Primary)
            .size(ControlSize::Xs)
            .mount_with(ctx, top_bar, move || {
                push_action(&a_ab, &d_ab, ViewAction::ManageAddWalletSubmit);
            });

        let notice_wrap =
            mount_box_plain(ctx, wallets_tab_root, LayoutStyle::default().display_none());
        let notice_banner = AlertBanner::new("", AlertTone::Info).mount(ctx, notice_wrap);

        let list_host = mount_box_plain(
            ctx,
            wallets_tab_root,
            LayoutStyle::default()
                .relative()
                .column()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_height(px(MANAGE_LIST_H_PX))
                .overflow_hidden(),
        );
        let last_lh = Rc::new(Cell::new(0.0f32));
        let a_lr = Rc::clone(&self.actions);
        let d_lr = self.dispatcher.clone();
        ctx.window.on_layout_change(list_host, move |geom, _| {
            let h = geom.world_rect.size.height.0;
            if h.is_finite() && h > 1.0 && (h - last_lh.get()).abs() > 0.5 {
                last_lh.set(h);
                push_action(
                    &a_lr,
                    &d_lr,
                    ViewAction::ManageListViewportResized { height: h },
                );
            }
        });
        for phase in [EventPhase::Target, EventPhase::Bubble] {
            let a_lw = Rc::clone(&self.actions);
            let d_lw = self.dispatcher.clone();
            ctx.window.on_event(list_host, phase, move |ev, _| {
                if let RoutedEvent::Scroll { delta_y, .. } = ev.event
                    && delta_y.is_finite()
                    && delta_y != 0.0
                {
                    push_action(&a_lw, &d_lw, ViewAction::ManageListScrollDelta(delta_y));
                    return Propagation::Stop;
                }
                Propagation::Continue
            });
        }
        let wallet_empty_lbl = ctx.mount_text(
            list_host,
            tr.text("widget.hyperliquid_wallet.empty.no_wallets_title"),
            TextRole::Meta,
            p.text_muted,
            LayoutStyle::default()
                .display_none()
                .padding(LogicalEdges::all(sp.md)),
        );
        let mut wallet_rows = Vec::with_capacity(MANAGE_POOL_INIT_ROWS);
        for _ in 0..MANAGE_POOL_INIT_ROWS {
            wallet_rows.push(mount_manage_wallet_row(
                ctx,
                list_host,
                lang,
                &self.actions,
                &self.dispatcher,
            ));
        }
        let a_lsb = Rc::clone(&self.actions);
        let d_lsb = self.dispatcher.clone();
        let wallet_scrollbar = OverlayScrollbar::vertical().mount(ctx, list_host, move |off| {
            push_action(&a_lsb, &d_lsb, ViewAction::ManageListScrollTo(off));
        });

        let bundles_tab_root = mount_box_plain(
            ctx,
            padded_body,
            if show_wallets {
                LayoutStyle::default().display_none()
            } else {
                manage_tab_root_layout(sp.sm)
            },
        );
        let b_hdr = mount_box_plain(
            ctx,
            bundles_tab_root,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .justify_between()
                .gap(sp.xs, px(0.0))
                .flex_shrink(0.0),
        );
        let b_cnt_ts = single_line_ts(&theme, TextRole::Meta, p.text_muted, TextAlign::Start);
        let b_cnt_txt = format_smolstr!(
            "{} · {}/{}",
            tr.text("widget.hyperliquid_wallet.manage.tab_bundles"),
            book.bundles.len(),
            MAX_BUNDLES
        );
        let b_cnt_node = ctx.mount_text_styled(
            b_hdr,
            b_cnt_txt.clone(),
            b_cnt_ts.clone(),
            LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
        );
        let bundles_count_text = FixedBoxText::new(b_cnt_node, b_cnt_txt, &b_cnt_ts);
        let a_bn = Rc::clone(&self.actions);
        let d_bn = self.dispatcher.clone();
        let new_bundle_btn = Button::new(tr.text("widget.hyperliquid_wallet.manage.bundle_new"))
            .leading_icon(IconName::Plus)
            .tone(ButtonTone::Primary)
            .size(ControlSize::Xs)
            .mount_with(ctx, b_hdr, move || {
                push_action(&a_bn, &d_bn, ViewAction::OpenCreateBundleModal);
            });
        let bundles_scroll = ScrollArea::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .flex_grow(1.0)
                    .min_height(px(MANAGE_LIST_H_PX))
                    .height(px(MANAGE_LIST_H_PX)),
            )
            .mount(ctx, bundles_tab_root);
        let bundles_body = mount_box_plain(
            ctx,
            bundles_scroll.viewport(),
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .gap(px(0.0), sp.xxs),
        );

        self.manage = Some(MountedManageModal {
            seq,
            handle,
            tab_bar,
            wallets_tab_root,
            ws_quota_badge,
            rest_quota_badge,
            add_input,
            add_btn,
            notice_wrap,
            notice_banner,
            notice_shown: false,
            list_host,
            list_viewport_h: MANAGE_LIST_H_PX,
            wallet_rows,
            wallet_pool: KeyedSlotPool::with_capacity(MANAGE_POOL_INIT_ROWS),
            wallet_scrollbar,
            wallet_empty_lbl,
            empty_shown: false,
            bundles_tab_root,
            bundles_count_text,
            new_bundle_btn,
            bundles_scroll,
            bundles_body,
            last_bundles_fp: 0,
            last_tab: self.draft.active_tab,
        });
        self.sync_manage_modal(ctx, book, slots, stream_lookup, now_ms, lang);
    }

    pub fn sync_manage_modal(
        &mut self,
        ctx: &mut UiContext<'_>,
        book: &AddressBookDocument,
        _slots: &WsSlotAllocationSnapshot,
        stream_lookup: &dyn Fn(EvmAddress) -> WalletStreamStatus,
        now_ms: i64,
        lang: &LanguageState,
    ) {
        let Some(m) = self.manage.as_mut() else {
            return;
        };
        let theme = ctx.theme.clone();
        let (p, sp) = (theme.palette, theme.spacing);
        let tr = lang.translate();

        let ws_used = book.permanent_ws_count();
        let ws_txt = tr.format(
            "widget.hyperliquid_wallet.manage.ws_quota_badge",
            &[("used", &ws_used), ("limit", &MAX_REALTIME_WS_SLOTS)],
        );
        m.ws_quota_badge.set_content(
            ctx.window,
            ws_txt,
            if ws_used >= MAX_REALTIME_WS_SLOTS {
                BadgeTone::Warning
            } else {
                BadgeTone::Success
            },
            &theme,
        );

        let rest_used = book.rest_wallet_count();
        let rest_limit = book.rest_capacity();
        let rest_txt = tr.format(
            "widget.hyperliquid_wallet.manage.rest_quota_badge",
            &[("used", &rest_used), ("limit", &rest_limit)],
        );
        m.rest_quota_badge.set_content(
            ctx.window,
            rest_txt,
            if book.wallets.len() >= MAX_WALLETS {
                BadgeTone::Warning
            } else {
                BadgeTone::Info
            },
            &theme,
        );

        m.tab_bar
            .set_active(ctx.window, self.draft.active_tab, &theme);

        if m.last_tab != self.draft.active_tab {
            m.last_tab = self.draft.active_tab;
            let show_wallets = self.draft.active_tab == 0;
            ctx.set_layout_style(
                m.wallets_tab_root,
                if show_wallets {
                    manage_tab_root_layout(sp.sm)
                } else {
                    LayoutStyle::default().display_none()
                },
            );
            ctx.set_layout_style(
                m.bundles_tab_root,
                if show_wallets {
                    LayoutStyle::default().display_none()
                } else {
                    manage_tab_root_layout(sp.sm)
                },
            );
        }

        match &self.draft.notice {
            Some((tone, msg)) => {
                if !m.notice_shown {
                    m.notice_shown = true;
                    ctx.set_layout_style(
                        m.notice_wrap,
                        LayoutStyle::default().width_percent(1.0).flex_shrink(0.0),
                    );
                }
                m.notice_banner
                    .set_content(ctx.window, *tone, msg.clone(), None, &theme);
            }
            None => {
                if m.notice_shown {
                    m.notice_shown = false;
                    ctx.set_layout_style(m.notice_wrap, LayoutStyle::default().display_none());
                }
            }
        }

        let sorted_wallets = book.sorted_wallets_for_sidebar();
        let total = sorted_wallets.len();
        let show_empty = total == 0;
        if m.empty_shown != show_empty {
            m.empty_shown = show_empty;
            ctx.set_layout_style(
                m.wallet_empty_lbl,
                if show_empty {
                    LayoutStyle::default().padding(LogicalEdges::all(sp.md))
                } else {
                    LayoutStyle::default().display_none()
                },
            );
        }

        let dpr = ctx.window.scale().value();
        let row_h = effective_row_height(MANAGE_ROW_H_PX, dpr);
        let vp_rect = ctx.window.node_screen_rect(m.list_host);
        let vp_h = if vp_rect.size.height.0 > 1.0 {
            vp_rect.size.height.0
        } else {
            m.list_viewport_h.max(MANAGE_LIST_H_PX)
        };
        let content_h = (total as f32) * row_h;
        let max_scroll = (content_h - vp_h).max(0.0);
        self.draft.list_scroll_y = clamp_f32(self.draft.list_scroll_y, 0.0, max_scroll);
        let scroll_y = self.draft.list_scroll_y;
        m.wallet_scrollbar
            .sync(ctx.window, vp_h, content_h, scroll_y);

        let needed = compute_visible_pool_count(vp_h, row_h, 2, MANAGE_POOL_INIT_ROWS);
        if m.wallet_rows.len() < needed {
            while m.wallet_rows.len() < needed {
                m.wallet_rows.push(mount_manage_wallet_row(
                    ctx,
                    m.list_host,
                    lang,
                    &self.actions,
                    &self.dispatcher,
                ));
            }
            m.wallet_pool.ensure_capacity(m.wallet_rows.len());
        }

        let first = ((scroll_y / row_h).floor().max(0.0) as usize).min(total.saturating_sub(1));
        let vis_count = ((vp_h / row_h).ceil() as usize + 2).min(m.wallet_rows.len());
        let visible_end = (first + vis_count).min(total);
        let visible_slice = if first < visible_end {
            &sorted_wallets[first..visible_end]
        } else {
            &[]
        };
        if visible_slice.is_empty() {
            m.wallet_pool.clear();
        } else {
            m.wallet_pool
                .reconcile(visible_slice.iter().map(|e| e.address));
        }

        for &vac in m.wallet_pool.vacated() {
            let slot = &mut m.wallet_rows[vac];
            if slot.visible {
                slot.visible = false;
                slot.last_y = -10_000.0;
                slot.bound_addr.set(None);
                ctx.window
                    .set_motion_scalar(slot.root, PropertyKind::TranslateY, -10_000.0);
                ctx.window
                    .set_motion_scalar(slot.root, PropertyKind::Opacity, 0.0);
                ctx.window.set_pointer_transparent(slot.root, true);
                ctx.window.set_a11y_hidden(slot.root, true);
            }
        }

        let ws_full = ws_used >= MAX_REALTIME_WS_SLOTS;
        let pin_tip_on = tr.text("widget.hyperliquid_wallet.sidebar.unpin");
        let pin_tip_off = tr.text("widget.hyperliquid_wallet.sidebar.pin");
        let bell_tip_on = tr.text("widget.hyperliquid_wallet.manage.bell_enabled_tip");
        let bell_tip_off = tr.text("widget.hyperliquid_wallet.manage.bell_disabled_tip");
        let ws_tip_normal = tr.text("widget.hyperliquid_wallet.manage.ws_segment_tip");
        let ws_tip_full = tr.text("widget.hyperliquid_wallet.manage.ws_segment_full_tip");
        let rest_tip_base = tr.text("widget.hyperliquid_wallet.manage.rest_segment_tip");

        for binding in m.wallet_pool.bindings() {
            let item_idx = first + binding.visible_index;
            let entry = visible_slice[binding.visible_index];
            let slot = &mut m.wallet_rows[binding.slot];
            let y = (item_idx as f32) * row_h - scroll_y;
            if !slot.visible || (slot.last_y - y).abs() > 0.05 {
                ctx.window
                    .set_motion_scalar(slot.root, PropertyKind::TranslateY, y);
                slot.last_y = y;
            }
            if !slot.visible {
                slot.visible = true;
                ctx.window
                    .set_motion_scalar(slot.root, PropertyKind::Opacity, 1.0);
                ctx.window.set_pointer_transparent(slot.root, false);
                ctx.window.set_a11y_hidden(slot.root, false);
            }
            let rebound = slot.bound_addr.get() != Some(entry.address);
            let is_ws = entry.stream_mode == WalletStreamMode::RealtimeWs;
            slot.bound_addr.set(Some(entry.address));
            slot.bound_ws.set(is_ws);

            let stripe_col =
                p.follow_groups[(entry.color_slot as usize) % p.follow_groups.len()].dot;
            if slot.last_color != Some(stripe_col) {
                slot.last_color = Some(stripe_col);
                let _ = ctx.window.set_visual_style(
                    slot.color_stripe,
                    VisualStyle::default()
                        .with_background(stripe_col)
                        .with_radius(theme.radius.pill),
                );
            }

            if slot.last_pinned != Some(entry.pinned) {
                slot.last_pinned = Some(entry.pinned);
                slot.pin_btn.set_icon(
                    ctx.window,
                    if entry.pinned {
                        IconName::PinFill
                    } else {
                        IconName::Pin
                    },
                    &theme,
                );
                slot.pin_btn.set_active(ctx.window, entry.pinned, &theme);
                let tip = if entry.pinned {
                    pin_tip_on.clone()
                } else {
                    pin_tip_off.clone()
                };
                ctx.window
                    .set_tooltip(slot.pin_btn.root(), Some(tip.clone()));
                ctx.window.set_a11y_label(slot.pin_btn.root(), tip);
            }

            slot.name.sync_text(ctx.window, entry.display_name());
            slot.addr
                .sync_text(ctx.window, format_short_address(entry.address));

            if slot.last_alerts_enabled != Some(entry.alerts_enabled) {
                slot.last_alerts_enabled = Some(entry.alerts_enabled);
                slot.bell_btn.set_icon(
                    ctx.window,
                    if entry.alerts_enabled {
                        IconName::Bell
                    } else {
                        IconName::BellSlash
                    },
                    &theme,
                );
                let tip = if entry.alerts_enabled {
                    bell_tip_on.clone()
                } else {
                    bell_tip_off.clone()
                };
                ctx.window
                    .set_tooltip(slot.bell_btn.root(), Some(tip.clone()));
                ctx.window.set_a11y_label(slot.bell_btn.root(), tip);
            }

            slot.syncing_seg.set(true);
            slot.mode_seg
                .set_selected(ctx.window, usize::from(!is_ws), &theme);
            slot.syncing_seg.set(false);

            let stream = stream_lookup(entry.address);
            let live_note = build_stream_tooltip(&stream, now_ms, tr);
            let ws_base = if ws_full && !is_ws {
                ws_tip_full.as_str()
            } else {
                ws_tip_normal.as_str()
            };
            let ws_tip = format_smolstr!("{ws_base} · {live_note}");
            let rest_tip = format_smolstr!("{rest_tip_base} · {live_note}");
            let seg_btns = slot.mode_seg.buttons();
            if let Some(&ws_btn) = seg_btns.first()
                && slot.last_ws_tip != ws_tip
            {
                slot.last_ws_tip = ws_tip.clone();
                ctx.window.set_tooltip(ws_btn, Some(ws_tip));
            }
            if let Some(&rest_btn) = seg_btns.get(1)
                && slot.last_rest_tip != rest_tip
            {
                slot.last_rest_tip = rest_tip.clone();
                ctx.window.set_tooltip(rest_btn, Some(rest_tip));
            }

            if rebound {
                ctx.window.cancel_node_animations(slot.pin_btn.root());
                ctx.window.cancel_node_animations(slot.bell_btn.root());
            }
        }

        let b_cnt_txt = format_smolstr!(
            "{} · {}/{}",
            tr.text("widget.hyperliquid_wallet.manage.tab_bundles"),
            book.bundles.len(),
            MAX_BUNDLES
        );
        m.bundles_count_text.sync_text(ctx.window, b_cnt_txt);

        if self.draft.active_tab == 1 {
            let mut bfp: u64 = 14_695_981_039_346_656_037 ^ (lang.current() as u64);
            bfp = bfp.wrapping_mul(1_099_511_628_211) ^ (book.bundles.len() as u64);
            for b in book.sorted_bundles_for_sidebar() {
                bfp = hash_str(bfp, b.id.as_str());
                bfp = hash_str(bfp, b.name.as_str());
                bfp = bfp.wrapping_mul(1_099_511_628_211)
                    ^ ((b.color_slot as u64)
                        | ((b.pinned as u64) << 8)
                        | ((b.include_sub_accounts as u64) << 9)
                        | ((b.members.len() as u64) << 16));
            }
            if m.last_bundles_fp != bfp {
                m.last_bundles_fp = bfp;
                rebuild_bundles_body(
                    ctx,
                    m.bundles_body,
                    book,
                    lang,
                    &self.actions,
                    &self.dispatcher,
                );
            }
        }
    }

    pub fn clear_add_input(&mut self, window: &mut Window) {
        self.draft.add_input = SmolStr::default();
        if let Some(m) = self.manage.as_mut() {
            m.add_input.set_value(window, "", false);
        }
    }

    pub fn close_manage_modal(&mut self, window: &mut Window) {
        if let Some(m) = self.manage.take() {
            m.handle.dismiss(window);
        }
    }

    pub fn on_manage_dismissed(&mut self, seq: u64) {
        if self.manage.as_ref().is_some_and(|m| m.seq == seq) {
            self.manage = None;
        }
    }

    pub fn open_edit_wallet_modal(
        &mut self,
        ctx: &mut UiContext<'_>,
        address: EvmAddress,
        lang: &LanguageState,
    ) {
        if let Some(prev) = self.edit_wallet_modal.take() {
            prev.handle.dismiss(ctx.window);
        }
        bump_counter(|c| c.modal_rebuilds += 1);

        let seq = self.alloc_seq();
        let tr = lang.translate();
        let theme = ctx.theme.clone();
        let (p, sp) = (theme.palette, theme.spacing);

        let a_dis = Rc::clone(&self.actions);
        let d_dis = self.dispatcher.clone();
        let handle = ModalShell::new(tr.text("widget.hyperliquid_wallet.manage.edit_wallet_title"))
            .preset(ModalPreset::Form)
            .width(px(STACKED_MODAL_W_PX))
            .show_footer(true)
            .animate_enter(false)
            .mount(
                ctx,
                Some(Box::new(move |_, _| {
                    push_action(&a_dis, &d_dis, ViewAction::CloseEditWalletModal(seq));
                })),
            );
        let body = handle.body();

        let addr_block = mount_box_plain(
            ctx,
            body,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .gap(px(0.0), sp.xxs),
        );
        mount_text_plain(
            ctx,
            addr_block,
            tr.text("widget.hyperliquid_wallet.manage.address_label"),
            TextRole::Meta,
            p.text_muted,
        );
        let code_ts = single_line_ts(&theme, TextRole::Code, p.text_muted, TextAlign::Start);
        ctx.mount_text_styled(
            addr_block,
            SmolStr::new(address.to_hex()),
            code_ts,
            LayoutStyle::default().width_percent(1.0),
        );

        let a_ea = Rc::clone(&self.actions);
        let d_ea = self.dispatcher.clone();
        let a_eas = Rc::clone(&self.actions);
        let d_eas = self.dispatcher.clone();
        let edit_alias = self.draft.edit_alias.clone();
        FormField::new(tr.text("widget.hyperliquid_wallet.manage.alias_label")).mount_with(
            ctx,
            body,
            move |c, slot| {
                TextInput::new(edit_alias)
                    .placeholder(tr.text("widget.hyperliquid_wallet.manage.alias_placeholder"))
                    .size(ControlSize::Sm)
                    .a11y_label(tr.text("widget.hyperliquid_wallet.manage.alias_label"))
                    .mount_with(
                        c,
                        slot,
                        move |v| push_action(&a_ea, &d_ea, ViewAction::ManageEditDraftAlias(v)),
                        move |_| push_action(&a_eas, &d_eas, ViewAction::ManageEditSave),
                    )
            },
        );

        let a_et = Rc::clone(&self.actions);
        let d_et = self.dispatcher.clone();
        let a_ets = Rc::clone(&self.actions);
        let d_ets = self.dispatcher.clone();
        let edit_tags = self.draft.edit_tags.clone();
        FormField::new(tr.text("widget.hyperliquid_wallet.manage.tags_label")).mount_with(
            ctx,
            body,
            move |c, slot| {
                TextInput::new(edit_tags)
                    .placeholder(tr.text("widget.hyperliquid_wallet.manage.tags_placeholder"))
                    .size(ControlSize::Sm)
                    .a11y_label(tr.text("widget.hyperliquid_wallet.manage.tags_label"))
                    .mount_with(
                        c,
                        slot,
                        move |v| push_action(&a_et, &d_et, ViewAction::ManageEditDraftTags(v)),
                        move |_| push_action(&a_ets, &d_ets, ViewAction::ManageEditSave),
                    )
            },
        );

        let a_en = Rc::clone(&self.actions);
        let d_en = self.dispatcher.clone();
        let a_ens = Rc::clone(&self.actions);
        let d_ens = self.dispatcher.clone();
        let edit_note = self.draft.edit_note.clone();
        FormField::new(tr.text("widget.hyperliquid_wallet.manage.note_label")).mount_with(
            ctx,
            body,
            move |c, slot| {
                TextInput::new(edit_note)
                    .placeholder(tr.text("widget.hyperliquid_wallet.manage.note_placeholder"))
                    .size(ControlSize::Sm)
                    .a11y_label(tr.text("widget.hyperliquid_wallet.manage.note_label"))
                    .mount_with(
                        c,
                        slot,
                        move |v| push_action(&a_en, &d_en, ViewAction::ManageEditDraftNote(v)),
                        move |_| push_action(&a_ens, &d_ens, ViewAction::ManageEditSave),
                    )
            },
        );

        let color_swatches = mount_color_swatch_picker(
            ctx,
            body,
            tr.text("widget.hyperliquid_wallet.manage.color_label"),
            self.draft.edit_color,
            &self.actions,
            &self.dispatcher,
            ViewAction::ManageEditDraftColor,
        );

        let a_eal = Rc::clone(&self.actions);
        let d_eal = self.dispatcher.clone();
        let cur_alerts = self.draft.edit_alerts;
        let (_, alerts_switch) =
            SettingRow::new(tr.text("widget.hyperliquid_wallet.manage.alerts_wallet_toggle"))
                .mount_with(ctx, body, move |c, slot| {
                    Switch::new(cur_alerts)
                        .size(ControlSize::Xs)
                        .mount_with(c, slot, move || {
                            push_action(&a_eal, &d_eal, ViewAction::ManageEditToggleAlerts);
                        })
                });

        let footer = handle.footer().expect("edit wallet modal footer");
        let a_ec = Rc::clone(&self.actions);
        let d_ec = self.dispatcher.clone();
        let cancel_btn = Button::new(tr.text("widget.hyperliquid_wallet.manage.cancel_btn"))
            .tone(ButtonTone::Default)
            .size(ControlSize::Sm)
            .mount_with(ctx, footer, move || {
                push_action(&a_ec, &d_ec, ViewAction::ManageEditCancel);
            });
        let a_es = Rc::clone(&self.actions);
        let d_es = self.dispatcher.clone();
        let save_btn = Button::new(tr.text("widget.hyperliquid_wallet.manage.save_btn"))
            .tone(ButtonTone::Primary)
            .size(ControlSize::Sm)
            .mount_with(ctx, footer, move || {
                push_action(&a_es, &d_es, ViewAction::ManageEditSave);
            });

        self.edit_wallet_modal = Some(MountedEditWalletModal {
            seq,
            handle,
            color_swatches,
            alerts_switch,
            cancel_btn,
            save_btn,
        });
    }

    pub fn sync_edit_wallet_color(&mut self, window: &mut Window, theme: &Theme) {
        if let Some(m) = self.edit_wallet_modal.as_mut() {
            sync_color_swatches(window, &mut m.color_swatches, self.draft.edit_color, theme);
        }
    }

    pub fn sync_edit_wallet_alerts(&mut self, window: &mut Window, theme: &Theme) {
        if let Some(m) = self.edit_wallet_modal.as_mut() {
            m.alerts_switch
                .set_checked(window, self.draft.edit_alerts, theme);
        }
    }

    pub fn close_edit_wallet_modal(&mut self, window: &mut Window) {
        if let Some(m) = self.edit_wallet_modal.take() {
            m.handle.dismiss(window);
        }
        self.draft.editing_wallet = None;
    }

    pub fn on_edit_wallet_dismissed(&mut self, seq: u64) {
        if self
            .edit_wallet_modal
            .as_ref()
            .is_some_and(|m| m.seq == seq)
        {
            self.edit_wallet_modal = None;
            self.draft.editing_wallet = None;
        }
    }

    pub fn open_bundle_modal(
        &mut self,
        ctx: &mut UiContext<'_>,
        book: &AddressBookDocument,
        lang: &LanguageState,
    ) {
        if let Some(prev) = self.bundle_modal.take() {
            prev.handle.dismiss(ctx.window);
        }
        bump_counter(|c| c.modal_rebuilds += 1);

        let seq = self.alloc_seq();
        let tr = lang.translate();
        let theme = ctx.theme.clone();
        let (p, sp) = (theme.palette, theme.spacing);
        let is_edit = matches!(self.draft.editing_bundle, Some(Some(_)));
        let title = if is_edit {
            tr.text("widget.hyperliquid_wallet.manage.edit_bundle_title")
        } else {
            tr.text("widget.hyperliquid_wallet.manage.create_bundle_title")
        };

        let a_dis = Rc::clone(&self.actions);
        let d_dis = self.dispatcher.clone();
        let handle = ModalShell::new(title)
            .preset(ModalPreset::Form)
            .width(px(STACKED_MODAL_W_PX))
            .max_height(px(BUNDLE_MODAL_MAX_H_PX))
            .show_footer(true)
            .animate_enter(false)
            .mount(
                ctx,
                Some(Box::new(move |_, _| {
                    push_action(&a_dis, &d_dis, ViewAction::CloseBundleModal(seq));
                })),
            );
        let body = handle.body();

        let error_wrap = mount_box_plain(ctx, body, LayoutStyle::default().display_none());
        let error_banner = AlertBanner::new("", AlertTone::Danger).mount(ctx, error_wrap);

        let a_bn = Rc::clone(&self.actions);
        let d_bn = self.dispatcher.clone();
        let a_bns = Rc::clone(&self.actions);
        let d_bns = self.dispatcher.clone();
        let b_name = self.draft.bundle_name.clone();
        FormField::new(tr.text("widget.hyperliquid_wallet.manage.bundle_name_label"))
            .required(true)
            .mount_with(ctx, body, move |c, slot| {
                TextInput::new(b_name)
                    .placeholder(
                        tr.text("widget.hyperliquid_wallet.manage.bundle_name_placeholder"),
                    )
                    .size(ControlSize::Sm)
                    .a11y_label(tr.text("widget.hyperliquid_wallet.manage.bundle_name_label"))
                    .mount_with(
                        c,
                        slot,
                        move |v| push_action(&a_bn, &d_bn, ViewAction::BundleDraftName(v)),
                        move |_| push_action(&a_bns, &d_bns, ViewAction::BundleDraftSave),
                    )
            });

        let color_swatches = mount_color_swatch_picker(
            ctx,
            body,
            tr.text("widget.hyperliquid_wallet.manage.bundle_color_label"),
            self.draft.bundle_color,
            &self.actions,
            &self.dispatcher,
            ViewAction::BundleDraftColor,
        );

        let a_bs = Rc::clone(&self.actions);
        let d_bs = self.dispatcher.clone();
        let cur_subs = self.draft.bundle_include_subs;
        let (_, include_subs_switch) =
            SettingRow::new(tr.text("widget.hyperliquid_wallet.manage.bundle_include_subs"))
                .mount_with(ctx, body, move |c, slot| {
                    Switch::new(cur_subs)
                        .size(ControlSize::Xs)
                        .mount_with(c, slot, move || {
                            push_action(&a_bs, &d_bs, ViewAction::BundleDraftToggleIncludeSubs);
                        })
                });

        let members_section = mount_box_plain(
            ctx,
            body,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .gap(px(0.0), sp.xs),
        );
        let members_hdr = mount_box_plain(
            ctx,
            members_section,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .justify_between()
                .gap(sp.xs, px(0.0)),
        );
        mount_text_plain(
            ctx,
            members_hdr,
            tr.text("widget.hyperliquid_wallet.manage.bundle_members_label"),
            TextRole::ControlLabel,
            p.text_secondary,
        );
        let cnt = self.draft.bundle_members.len();
        let sel_cnt_txt = tr.format(
            "widget.hyperliquid_wallet.manage.bundle_selected_count",
            &[("count", &cnt)],
        );
        let cnt_ts = single_line_ts(&theme, TextRole::Meta, p.text_muted, TextAlign::End);
        let cnt_node = ctx.mount_text_styled(
            members_hdr,
            sel_cnt_txt.clone(),
            cnt_ts.clone(),
            LayoutStyle::default().flex_shrink(0.0),
        );
        let selected_count_text = IntrinsicText::new(cnt_node, sel_cnt_txt, &cnt_ts);

        let search_ph = tr.text("widget.hyperliquid_wallet.manage.bundle_members_search");
        let a_ms = Rc::clone(&self.actions);
        let d_ms = self.dispatcher.clone();
        let a_ms2 = Rc::clone(&self.actions);
        let d_ms2 = self.dispatcher.clone();
        let members_search = SearchInput::new(self.draft.bundle_search.clone())
            .placeholder(search_ph.clone())
            .size(ControlSize::Xs)
            .a11y_label(search_ph)
            .mount_with(
                ctx,
                members_section,
                move |q| push_action(&a_ms, &d_ms, ViewAction::BundleDraftSearchChanged(q)),
                move |q| push_action(&a_ms2, &d_ms2, ViewAction::BundleDraftSearchChanged(q)),
            );

        let members_scroll = ScrollArea::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .height(px(BUNDLE_MEMBERS_LIST_H_PX)),
            )
            .mount(ctx, members_section);
        let members_list = mount_box_plain(
            ctx,
            members_scroll.viewport(),
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .gap(px(0.0), sp.xxs),
        );

        let mut member_rows = Vec::with_capacity(book.wallets.len());
        if book.wallets.is_empty() {
            mount_text_plain(
                ctx,
                members_list,
                tr.text("widget.hyperliquid_wallet.empty.no_wallets_title"),
                TextRole::Meta,
                p.text_muted,
            );
        } else {
            for w in book.sorted_wallets_for_sidebar() {
                let checked = self.draft.bundle_members.contains(&w.address);
                let addr = w.address;
                let short_addr = format_short_address(addr);
                let label = if w.alias.trim().is_empty() {
                    short_addr
                } else {
                    format_smolstr!("{} ({})", w.alias.trim(), short_addr)
                };
                let haystack = format_smolstr!(
                    "{} {} {}",
                    w.alias.as_str(),
                    addr.to_hex(),
                    w.tags.join(" ")
                );
                let row_wrap = mount_box_plain(ctx, members_list, bundle_member_row_layout(sp.xs));
                let a_m = Rc::clone(&self.actions);
                let d_m = self.dispatcher.clone();
                let checkbox = Checkbox::new(
                    label,
                    if checked {
                        CheckState::Checked
                    } else {
                        CheckState::Unchecked
                    },
                )
                .size(ControlSize::Xs)
                .mount_with(ctx, row_wrap, move || {
                    push_action(&a_m, &d_m, ViewAction::BundleDraftToggleMember(addr));
                });
                member_rows.push(BundleMemberRow {
                    root: row_wrap,
                    checkbox,
                    address: addr,
                    haystack,
                    visible: true,
                });
            }
        }

        let footer = handle.footer().expect("bundle modal footer");
        let a_bc = Rc::clone(&self.actions);
        let d_bc = self.dispatcher.clone();
        let cancel_btn = Button::new(tr.text("widget.hyperliquid_wallet.manage.cancel_btn"))
            .tone(ButtonTone::Default)
            .size(ControlSize::Sm)
            .mount_with(ctx, footer, move || {
                push_action(&a_bc, &d_bc, ViewAction::BundleDraftCancel);
            });
        let submit_lbl = if is_edit {
            tr.text("widget.hyperliquid_wallet.manage.save_btn")
        } else {
            tr.text("widget.hyperliquid_wallet.manage.create_btn")
        };
        let a_bsv = Rc::clone(&self.actions);
        let d_bsv = self.dispatcher.clone();
        let submit_btn = Button::new(submit_lbl)
            .tone(ButtonTone::Primary)
            .size(ControlSize::Sm)
            .mount_with(ctx, footer, move || {
                push_action(&a_bsv, &d_bsv, ViewAction::BundleDraftSave);
            });

        self.bundle_modal = Some(MountedBundleModal {
            seq,
            handle,
            error_wrap,
            error_banner,
            error_shown: false,
            color_swatches,
            include_subs_switch,
            selected_count_text,
            members_search,
            members_scroll,
            member_rows,
            cancel_btn,
            submit_btn,
        });
        self.sync_bundle_modal_error(ctx.window, &theme);
        self.sync_bundle_members_filter(ctx.window, &theme);
    }

    pub fn sync_bundle_color(&mut self, window: &mut Window, theme: &Theme) {
        if let Some(m) = self.bundle_modal.as_mut() {
            sync_color_swatches(
                window,
                &mut m.color_swatches,
                self.draft.bundle_color,
                theme,
            );
        }
    }

    pub fn sync_bundle_include_subs(&mut self, window: &mut Window, theme: &Theme) {
        if let Some(m) = self.bundle_modal.as_mut() {
            m.include_subs_switch
                .set_checked(window, self.draft.bundle_include_subs, theme);
        }
    }

    pub fn sync_bundle_member_toggle(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        address: EvmAddress,
        lang: &LanguageState,
    ) {
        let Some(m) = self.bundle_modal.as_mut() else {
            return;
        };
        let checked = self.draft.bundle_members.contains(&address);
        if let Some(row) = m.member_rows.iter_mut().find(|r| r.address == address) {
            row.checkbox.set_state(
                window,
                if checked {
                    CheckState::Checked
                } else {
                    CheckState::Unchecked
                },
                theme,
            );
        }
        let cnt = self.draft.bundle_members.len();
        let txt = lang.translate().format(
            "widget.hyperliquid_wallet.manage.bundle_selected_count",
            &[("count", &cnt)],
        );
        m.selected_count_text.sync_text(window, txt);
    }

    pub fn sync_bundle_members_filter(&mut self, window: &mut Window, theme: &Theme) {
        let Some(m) = self.bundle_modal.as_mut() else {
            return;
        };
        let needle: Vec<u8> = self
            .draft
            .bundle_search
            .trim()
            .bytes()
            .map(|b| b.to_ascii_lowercase())
            .collect();
        let pad_x = theme.spacing.xs;
        for row in &mut m.member_rows {
            let show =
                needle.is_empty() || ascii_contains_ignore_case(row.haystack.as_str(), &needle);
            if row.visible != show {
                row.visible = show;
                let _ = window.set_layout_style(
                    row.root,
                    if show {
                        bundle_member_row_layout(pad_x)
                    } else {
                        LayoutStyle::default().display_none()
                    },
                );
            }
        }
    }

    pub fn sync_bundle_modal_error(&mut self, window: &mut Window, theme: &Theme) {
        let Some(m) = self.bundle_modal.as_mut() else {
            return;
        };
        match &self.draft.bundle_error {
            Some((tone, msg)) => {
                if !m.error_shown {
                    m.error_shown = true;
                    let _ = window.set_layout_style(
                        m.error_wrap,
                        LayoutStyle::default().width_percent(1.0).flex_shrink(0.0),
                    );
                }
                m.error_banner
                    .set_content(window, *tone, msg.clone(), None, theme);
            }
            None => {
                if m.error_shown {
                    m.error_shown = false;
                    let _ = window
                        .set_layout_style(m.error_wrap, LayoutStyle::default().display_none());
                }
            }
        }
    }

    pub fn close_bundle_modal(&mut self, window: &mut Window) {
        if let Some(m) = self.bundle_modal.take() {
            m.handle.dismiss(window);
        }
        self.draft.editing_bundle = None;
        self.draft.bundle_error = None;
        self.draft.bundle_search = SmolStr::default();
    }

    pub fn on_bundle_modal_dismissed(&mut self, seq: u64) {
        if self.bundle_modal.as_ref().is_some_and(|m| m.seq == seq) {
            self.bundle_modal = None;
            self.draft.editing_bundle = None;
            self.draft.bundle_error = None;
            self.draft.bundle_search = SmolStr::default();
        }
    }

    pub fn open_swap_picker(
        &mut self,
        ctx: &mut UiContext<'_>,
        upgrade_addr: EvmAddress,
        book: &AddressBookDocument,
        engine: &WalletEngine,
        privacy: bool,
        lang: &LanguageState,
    ) {
        if let Some(prev) = self.swap_modal.take() {
            prev.handle.dismiss(ctx.window);
        }
        bump_counter(|c| c.modal_rebuilds += 1);
        let seq = self.alloc_seq();
        let tr = lang.translate();
        let (p, sp) = (ctx.theme.palette, ctx.theme.spacing);
        let target_label = book
            .wallet(upgrade_addr)
            .map(|w| w.display_name())
            .unwrap_or_else(|| format_short_address(upgrade_addr));
        let a_dis = Rc::clone(&self.actions);
        let d_dis = self.dispatcher.clone();
        let handle = ModalShell::new(tr.text("widget.hyperliquid_wallet.stream.swap_title"))
            .preset(ModalPreset::Form)
            .width(px(STACKED_MODAL_W_PX))
            .show_footer(true)
            .animate_enter(false)
            .mount(
                ctx,
                Some(Box::new(move |_, _| {
                    push_action(&a_dis, &d_dis, ViewAction::CloseSwapModal(seq));
                })),
            );
        let body = handle.body();
        let desc = tr.format(
            "widget.hyperliquid_wallet.stream.swap_description",
            &[("max", &MAX_REALTIME_WS_SLOTS), ("wallet", &target_label)],
        );
        mount_text_plain(ctx, body, desc, TextRole::Body, p.text_secondary);

        let mask = PrivacyMask::new(privacy);
        for w in book
            .wallets
            .iter()
            .filter(|w| w.stream_mode == WalletStreamMode::RealtimeWs)
        {
            let row = ctx.mount_surface(
                body,
                SurfaceRole::SectionCard,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .align_center()
                    .justify_between()
                    .padding(LogicalEdges::xy(sp.sm, sp.xs))
                    .gap(sp.sm, px(0.0)),
            );
            let info_col = mount_box_plain(
                ctx,
                row,
                LayoutStyle::default()
                    .column()
                    .flex_grow(1.0)
                    .min_width(px(0.0)),
            );
            mount_text_plain(
                ctx,
                info_col,
                w.display_name(),
                TextRole::ControlLabel,
                p.text_primary,
            );
            let nav = engine
                .state(w.address)
                .map_or(0.0, |s| s.metrics.total_equity);
            mount_text_plain(
                ctx,
                info_col,
                format_smolstr!(
                    "{} · {}",
                    format_short_address(w.address),
                    mask.compact_usd(nav)
                ),
                TextRole::Meta,
                p.text_muted,
            );

            let downgrade_addr = w.address;
            let a_sw = Rc::clone(&self.actions);
            let d_sw = self.dispatcher.clone();
            Button::new(tr.text("widget.hyperliquid_wallet.stream.swap_confirm"))
                .tone(ButtonTone::Primary)
                .size(ControlSize::Xs)
                .mount_with(ctx, row, move || {
                    push_action(
                        &a_sw,
                        &d_sw,
                        ViewAction::ConfirmSwapWsSlot {
                            upgrade: upgrade_addr,
                            downgrade: downgrade_addr,
                        },
                    );
                });
        }

        if let Some(footer) = handle.footer() {
            let a_c = Rc::clone(&self.actions);
            let d_c = self.dispatcher.clone();
            Button::new(tr.text("widget.hyperliquid_wallet.manage.cancel_btn"))
                .tone(ButtonTone::Default)
                .size(ControlSize::Sm)
                .mount_with(ctx, footer, move || {
                    push_action(&a_c, &d_c, ViewAction::CancelSwapModal);
                });
        }

        self.swap_modal = Some(MountedSwapModal { seq, handle });
    }

    pub fn close_swap_picker(&mut self, window: &mut Window) {
        if let Some(m) = self.swap_modal.take() {
            m.handle.dismiss(window);
        }
    }

    pub fn on_swap_dismissed(&mut self, seq: u64) {
        if self.swap_modal.as_ref().is_some_and(|m| m.seq == seq) {
            self.swap_modal = None;
        }
    }

    pub fn open_delete_confirm(
        &mut self,
        ctx: &mut UiContext<'_>,
        target: PendingDeleteTarget,
        lang: &LanguageState,
    ) {
        if let Some((prev, _)) = self.confirm_modal.take() {
            prev.dismiss(ctx.window);
        }
        bump_counter(|c| c.modal_rebuilds += 1);
        let tr = lang.translate();
        let (title, body) = match &target {
            PendingDeleteTarget::Wallet { label, .. } => (
                tr.text("widget.hyperliquid_wallet.manage.confirm_delete_wallet_title"),
                tr.format(
                    "widget.hyperliquid_wallet.manage.confirm_delete_wallet_body",
                    &[("wallet", &label.as_str())],
                ),
            ),
            PendingDeleteTarget::Bundle { name, .. } => (
                tr.text("widget.hyperliquid_wallet.manage.confirm_delete_bundle_title"),
                tr.format(
                    "widget.hyperliquid_wallet.manage.confirm_delete_bundle_body",
                    &[("name", &name.as_str())],
                ),
            ),
        };
        let a_ok = Rc::clone(&self.actions);
        let d_ok = self.dispatcher.clone();
        let target_ok = target.clone();
        let a_no = Rc::clone(&self.actions);
        let d_no = self.dispatcher.clone();
        let a_dis = Rc::clone(&self.actions);
        let d_dis = self.dispatcher.clone();
        let handle = ConfirmDialog::new(title)
            .description(body)
            .confirm_label(
                tr.text("widget.hyperliquid_wallet.manage.delete"),
                ButtonTone::Danger,
            )
            .cancel_label(tr.text("widget.hyperliquid_wallet.manage.cancel_btn"))
            .animate_enter(false)
            .mount_with(
                ctx,
                move || push_action(&a_ok, &d_ok, ViewAction::ConfirmDelete(target_ok.clone())),
                move || push_action(&a_no, &d_no, ViewAction::CancelDelete),
                Some(Box::new(move |_, _| {
                    push_action(&a_dis, &d_dis, ViewAction::CancelDelete);
                })),
            );
        self.confirm_modal = Some((handle, target));
    }

    pub fn close_delete_confirm(&mut self, window: &mut Window) {
        if let Some((h, _)) = self.confirm_modal.take() {
            h.dismiss(window);
        }
    }

    pub fn toggle_alerts_popover(
        &mut self,
        ctx: &mut UiContext<'_>,
        anchor: NodeId,
        cfg: &AlertConfig,
        lang: &LanguageState,
    ) {
        if let Some(pop) = self.alerts_popover.take() {
            pop.handle.dismiss(ctx.window);
            return;
        }
        bump_counter(|c| c.modal_rebuilds += 1);
        let tr = lang.translate();
        let cfg_copy = cfg.clone();
        let actions = Rc::clone(&self.actions);
        let dispatcher = self.dispatcher.clone();
        let a_dis = Rc::clone(&self.actions);
        let d_dis = self.dispatcher.clone();

        let mounted_cell: Rc<RefCell<Option<AlertsPopoverControls>>> = Rc::new(RefCell::new(None));
        let mc_ref = Rc::clone(&mounted_cell);

        let handle = Popover::new()
            .side(PopupSide::Bottom)
            .align(PopupAlign::End)
            .width(px(ALERTS_POPOVER_W_PX))
            .animate_enter(false)
            .a11y_label(tr.text("widget.hyperliquid_wallet.alerts.title"))
            .open_anchored(
                ctx,
                anchor,
                move |c, panel| {
                    let p = c.theme.palette;
                    mount_text_plain(
                        c,
                        panel,
                        tr.text("widget.hyperliquid_wallet.alerts.title"),
                        TextRole::SectionTitle,
                        p.text_primary,
                    );
                    let a0 = Rc::clone(&actions);
                    let d0 = dispatcher.clone();
                    let (_, master_sw) =
                        SettingRow::new(tr.text("widget.hyperliquid_wallet.alerts.master_enable"))
                            .description(tr.text("widget.hyperliquid_wallet.alerts.master_hint"))
                            .mount_with(c, panel, |c2, slot| {
                                Switch::new(cfg_copy.enabled)
                                    .size(ControlSize::Xs)
                                    .mount_with(c2, slot, move || {
                                        push_action(&a0, &d0, ViewAction::AlertToggleMaster);
                                    })
                            });
                    Separator::horizontal().mount(c, panel);
                    let a1 = Rc::clone(&actions);
                    let d1 = dispatcher.clone();
                    let (_, toast_sw) =
                        SettingRow::new(tr.text("widget.hyperliquid_wallet.alerts.toast_toggle"))
                            .mount_with(c, panel, |c2, slot| {
                                Switch::new(cfg_copy.toast_enabled)
                                    .size(ControlSize::Xs)
                                    .mount_with(c2, slot, move || {
                                        push_action(&a1, &d1, ViewAction::AlertToggleToast);
                                    })
                            });
                    let a2 = Rc::clone(&actions);
                    let d2 = dispatcher.clone();
                    let (_, sound_sw) =
                        SettingRow::new(tr.text("widget.hyperliquid_wallet.alerts.sound_toggle"))
                            .mount_with(c, panel, |c2, slot| {
                                Switch::new(cfg_copy.sound_enabled)
                                    .size(ControlSize::Xs)
                                    .mount_with(c2, slot, move || {
                                        push_action(&a2, &d2, ViewAction::AlertToggleSound);
                                    })
                            });
                    Separator::horizontal().mount(c, panel);

                    let a3 = Rc::clone(&actions);
                    let d3 = dispatcher.clone();
                    let (_, fill_sw) = SettingRow::new(
                        tr.text("widget.hyperliquid_wallet.alerts.rule_large_fill"),
                    )
                    .mount_with(c, panel, |c2, slot| {
                        Switch::new(cfg_copy.large_fill)
                            .size(ControlSize::Xs)
                            .mount_with(c2, slot, move || {
                                push_action(&a3, &d3, ViewAction::AlertToggleLargeFill);
                            })
                    });
                    let a4 = Rc::clone(&actions);
                    let d4 = dispatcher.clone();
                    let (_, flip_sw) = SettingRow::new(
                        tr.text("widget.hyperliquid_wallet.alerts.rule_position_flip"),
                    )
                    .mount_with(c, panel, |c2, slot| {
                        Switch::new(cfg_copy.position_flip)
                            .size(ControlSize::Xs)
                            .mount_with(c2, slot, move || {
                                push_action(&a4, &d4, ViewAction::AlertTogglePositionFlip);
                            })
                    });
                    let a5 = Rc::clone(&actions);
                    let d5 = dispatcher.clone();
                    let (_, liq_sw) = SettingRow::new(
                        tr.text("widget.hyperliquid_wallet.alerts.rule_liquidation"),
                    )
                    .mount_with(c, panel, |c2, slot| {
                        Switch::new(cfg_copy.liquidation)
                            .size(ControlSize::Xs)
                            .mount_with(c2, slot, move || {
                                push_action(&a5, &d5, ViewAction::AlertToggleLiquidation);
                            })
                    });
                    let a6 = Rc::clone(&actions);
                    let d6 = dispatcher.clone();
                    let (_, liq_dist_sw) = SettingRow::new(
                        tr.text("widget.hyperliquid_wallet.alerts.rule_liq_distance"),
                    )
                    .mount_with(c, panel, |c2, slot| {
                        Switch::new(cfg_copy.liq_distance_warning)
                            .size(ControlSize::Xs)
                            .mount_with(c2, slot, move || {
                                push_action(&a6, &d6, ViewAction::AlertToggleLiqDistance);
                            })
                    });
                    let a7 = Rc::clone(&actions);
                    let d7 = dispatcher.clone();
                    let (_, twap_sw) =
                        SettingRow::new(tr.text("widget.hyperliquid_wallet.alerts.rule_twap"))
                            .mount_with(c, panel, |c2, slot| {
                                Switch::new(cfg_copy.twap_lifecycle)
                                    .size(ControlSize::Xs)
                                    .mount_with(c2, slot, move || {
                                        push_action(&a7, &d7, ViewAction::AlertToggleTwap);
                                    })
                            });
                    let a8 = Rc::clone(&actions);
                    let d8 = dispatcher.clone();
                    let (_, transfer_sw) = SettingRow::new(
                        tr.text("widget.hyperliquid_wallet.alerts.rule_large_transfer"),
                    )
                    .mount_with(c, panel, |c2, slot| {
                        Switch::new(cfg_copy.large_transfer)
                            .size(ControlSize::Xs)
                            .mount_with(c2, slot, move || {
                                push_action(&a8, &d8, ViewAction::AlertToggleLargeTransfer);
                            })
                    });

                    Separator::horizontal().mount(c, panel);
                    let a9 = Rc::clone(&actions);
                    let d9 = dispatcher.clone();
                    let a9s = Rc::clone(&actions);
                    let d9s = dispatcher.clone();
                    let (_, min_notional_in) = SettingRow::new(
                        tr.text("widget.hyperliquid_wallet.alerts.min_notional_label"),
                    )
                    .mount_with(c, panel, |c2, slot| {
                        NumberInput::new(cfg_copy.min_notional_usd as f64)
                            .min(MIN_ALERT_NOTIONAL_USD as f64)
                            .max(MAX_ALERT_NOTIONAL_USD as f64)
                            .step(5_000.0)
                            .precision(0)
                            .size(ControlSize::Xs)
                            .width(px(116.0))
                            .mount_with(
                                c2,
                                slot,
                                move |v| {
                                    if let Some(n) = v {
                                        push_action(
                                            &a9,
                                            &d9,
                                            ViewAction::AlertSetMinNotional(
                                                n.round().max(0.0) as u64
                                            ),
                                        );
                                    }
                                },
                                move |v| {
                                    if let Some(n) = v {
                                        push_action(
                                            &a9s,
                                            &d9s,
                                            ViewAction::AlertSetMinNotional(
                                                n.round().max(0.0) as u64
                                            ),
                                        );
                                    }
                                },
                            )
                    });

                    let a10 = Rc::clone(&actions);
                    let d10 = dispatcher.clone();
                    let a10s = Rc::clone(&actions);
                    let d10s = dispatcher.clone();
                    let (_, liq_dist_in) = SettingRow::new(
                        tr.text("widget.hyperliquid_wallet.alerts.liq_distance_pct_label"),
                    )
                    .mount_with(c, panel, |c2, slot| {
                        NumberInput::new(f64::from(cfg_copy.liq_distance_threshold_pct))
                            .min(f64::from(MIN_LIQ_DISTANCE_THRESHOLD_PCT))
                            .max(f64::from(MAX_LIQ_DISTANCE_THRESHOLD_PCT))
                            .step(1.0)
                            .precision(0)
                            .size(ControlSize::Xs)
                            .width(px(84.0))
                            .mount_with(
                                c2,
                                slot,
                                move |v| {
                                    if let Some(n) = v {
                                        push_action(
                                            &a10,
                                            &d10,
                                            ViewAction::AlertSetLiqDistancePct(clamp_f64(
                                                n.round(),
                                                1.0,
                                                50.0,
                                            )
                                                as u8),
                                        );
                                    }
                                },
                                move |v| {
                                    if let Some(n) = v {
                                        push_action(
                                            &a10s,
                                            &d10s,
                                            ViewAction::AlertSetLiqDistancePct(clamp_f64(
                                                n.round(),
                                                1.0,
                                                50.0,
                                            )
                                                as u8),
                                        );
                                    }
                                },
                            )
                    });

                    *mc_ref.borrow_mut() = Some(AlertsPopoverControls {
                        master_sw,
                        toast_sw,
                        sound_sw,
                        fill_sw,
                        flip_sw,
                        liq_sw,
                        liq_dist_sw,
                        twap_sw,
                        transfer_sw,
                        min_notional_in,
                        liq_dist_in,
                    });
                },
                Some(Box::new(move |_, _| {
                    push_action(&a_dis, &d_dis, ViewAction::AlertsPopoverDismissed);
                })),
            );
        if let Some(controls) = mounted_cell.borrow_mut().take() {
            self.alerts_popover = Some(MountedAlertsPopover { handle, controls });
        }
    }

    pub fn sync_alerts_popover(&mut self, window: &mut Window, theme: &Theme, cfg: &AlertConfig) {
        let Some(pop) = self.alerts_popover.as_mut() else {
            return;
        };
        let c = &mut pop.controls;
        c.master_sw.set_checked(window, cfg.enabled, theme);
        c.toast_sw.set_checked(window, cfg.toast_enabled, theme);
        c.sound_sw.set_checked(window, cfg.sound_enabled, theme);
        c.fill_sw.set_checked(window, cfg.large_fill, theme);
        c.flip_sw.set_checked(window, cfg.position_flip, theme);
        c.liq_sw.set_checked(window, cfg.liquidation, theme);
        c.liq_dist_sw
            .set_checked(window, cfg.liq_distance_warning, theme);
        c.twap_sw.set_checked(window, cfg.twap_lifecycle, theme);
        c.transfer_sw.set_checked(window, cfg.large_transfer, theme);
        let _ = (&c.min_notional_in, &c.liq_dist_in);
    }

    pub fn on_alerts_dismissed(&mut self) {
        self.alerts_popover = None;
    }

    pub fn on_theme_or_locale(&mut self, window: &mut Window, theme: &Theme, lang: &LanguageState) {
        let tr = lang.translate();
        if let Some(m) = self.manage.as_mut() {
            let tab_keys = [
                "widget.hyperliquid_wallet.manage.tab_wallets",
                "widget.hyperliquid_wallet.manage.tab_bundles",
            ];
            let active_idx = self.draft.active_tab.min(1);
            for (idx, (&tab_node, &key)) in m.tab_bar.tabs().iter().zip(tab_keys.iter()).enumerate()
            {
                let active = idx == active_idx;
                let label = tr.text(key);
                let (vis, fg) = underline_tab_visual(theme, active, false);
                let _ = window.set_visual_style(tab_node, vis);
                window.set_state_style(tab_node, underline_tab_state_style(theme, active));
                window.set_a11y_label(tab_node, label.clone());
                window.set_a11y_selected(tab_node, Some(active));
                let tab_children = window.children(tab_node);
                if let Some(&row_node) = tab_children.first()
                    && let Some(&lbl_node) = window.children(row_node).first()
                {
                    let ts = theme.text_style(ControlSize::Xs.text_role(), fg);
                    window.set_text_content(lbl_node, TextContent::styled(label, ts));
                }
                if let Some(&ind_node) = tab_children.get(1) {
                    let _ = window
                        .set_visual_style(ind_node, underline_tab_indicator_visual(theme, active));
                }
            }
            m.add_input.set_placeholder(
                window,
                tr.text("widget.hyperliquid_wallet.manage.addr_placeholder"),
                theme,
            );
            m.add_btn.sync_theme(window, theme);
            m.add_btn
                .set_label(window, tr.text("widget.hyperliquid_wallet.manage.add_btn"));
            let _ = window.set_text(
                m.wallet_empty_lbl,
                tr.text("widget.hyperliquid_wallet.empty.no_wallets_title"),
            );
            window.set_text_color(m.wallet_empty_lbl, theme.palette.text_muted);
            m.new_bundle_btn.sync_theme(window, theme);
            m.new_bundle_btn.set_label(
                window,
                tr.text("widget.hyperliquid_wallet.manage.bundle_new"),
            );
            m.wallet_scrollbar.sync_theme(window, theme);
            m.bundles_scroll.sync_theme(window, theme);
            m.bundles_count_text.invalidate_style();
            m.last_bundles_fp = 0;
            let seg_labels = [
                tr.text("widget.hyperliquid_wallet.manage.ws_segment"),
                tr.text("widget.hyperliquid_wallet.manage.rest_segment"),
            ];
            let edit_lbl = tr.text("widget.hyperliquid_wallet.context.edit_wallet");
            let del_lbl = tr.text("widget.hyperliquid_wallet.context.delete_wallet");
            for slot in &mut m.wallet_rows {
                slot.pin_btn.sync_theme(window, theme);
                slot.bell_btn.sync_theme(window, theme);
                slot.mode_seg.sync_theme(window, theme);
                slot.mode_seg.set_labels(window, &seg_labels);
                slot.edit_btn.sync_theme(window, theme);
                window.set_tooltip(slot.edit_btn.root(), Some(edit_lbl.clone()));
                window.set_a11y_label(slot.edit_btn.root(), edit_lbl.clone());
                slot.delete_btn.sync_theme(window, theme);
                window.set_tooltip(slot.delete_btn.root(), Some(del_lbl.clone()));
                window.set_a11y_label(slot.delete_btn.root(), del_lbl.clone());
                slot.name.invalidate_style();
                slot.addr.invalidate_style();
                slot.last_color = None;
                slot.last_pinned = None;
                slot.last_alerts_enabled = None;
                slot.last_ws_tip = SmolStr::default();
                slot.last_rest_tip = SmolStr::default();
            }
        }
        if let Some(m) = self.edit_wallet_modal.as_mut() {
            m.cancel_btn.sync_theme(window, theme);
            m.save_btn.sync_theme(window, theme);
            sync_color_swatches(window, &mut m.color_swatches, self.draft.edit_color, theme);
        }
        if let Some(m) = self.bundle_modal.as_mut() {
            m.members_search.set_placeholder(
                window,
                tr.text("widget.hyperliquid_wallet.manage.bundle_members_search"),
                theme,
            );
            m.members_scroll.sync_theme(window, theme);
            m.cancel_btn.sync_theme(window, theme);
            m.submit_btn.sync_theme(window, theme);
            m.selected_count_text.invalidate_style();
            sync_color_swatches(
                window,
                &mut m.color_swatches,
                self.draft.bundle_color,
                theme,
            );
        }
    }

    pub fn close_all(&mut self, window: &mut Window) {
        self.close_edit_wallet_modal(window);
        self.close_bundle_modal(window);
        self.close_swap_picker(window);
        self.close_delete_confirm(window);
        self.close_manage_modal(window);
        if let Some(pop) = self.alerts_popover.take() {
            pop.handle.dismiss(window);
        }
    }
}

fn manage_tab_root_layout(gap_y: ui::math::LogicalPx) -> LayoutStyle {
    LayoutStyle::default()
        .column()
        .width_percent(1.0)
        .gap(px(0.0), gap_y)
        .flex_grow(1.0)
        .min_height(px(0.0))
        .overflow_hidden()
}

fn bundle_member_row_layout(pad_x: ui::math::LogicalPx) -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .height(px(26.0))
        .align_center()
        .padding(LogicalEdges::xy(pad_x, px(0.0)))
        .flex_shrink(0.0)
}

fn mount_color_swatch_picker(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    label: SmolStr,
    active_slot: u8,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
    make_action: fn(u8) -> ViewAction,
) -> Vec<ColorSwatchSlot> {
    let theme_arc = std::sync::Arc::clone(&ctx.theme);
    let theme: &Theme = &theme_arc;
    let (p, sp) = (theme.palette, theme.spacing);
    let active = active_slot % COLOR_SLOT_COUNT;

    let wrap = mount_box_plain(
        ctx,
        parent,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .gap(px(0.0), sp.xs),
    );
    mount_text_plain(ctx, wrap, label, TextRole::ControlLabel, p.text_secondary);

    let row = mount_box_plain(
        ctx,
        wrap,
        LayoutStyle::default()
            .row()
            .align_center()
            .gap(sp.xs, px(0.0)),
    );
    let mut swatches = Vec::with_capacity(usize::from(COLOR_SLOT_COUNT));
    for slot_i in 0..COLOR_SLOT_COUNT {
        let is_selected = slot_i == active;
        let bg = if is_selected {
            p.accent_soft
        } else {
            Color::TRANSPARENT
        };
        let container = ctx.mount_box(
            row,
            LayoutStyle::default()
                .row()
                .size(px(24.0), px(24.0))
                .align_center()
                .justify_center()
                .flex_shrink(0.0),
            VisualStyle::default()
                .with_background(bg)
                .with_radius(theme.radius.base),
        );
        configure_interactive(
            ctx,
            container,
            accesskit::Role::RadioButton,
            format_smolstr!("Color {}", slot_i + 1),
            None,
            false,
            Cursor::Pointer,
        );
        ctx.window.set_a11y_selected(container, Some(is_selected));
        ctx.window
            .set_state_style(container, swatch_container_state_style(theme, is_selected));
        let a_c = Rc::clone(actions);
        let d_c = dispatcher.clone();
        ctx.window
            .on_event(container, EventPhase::Target, move |ev, _| {
                if is_activate(&ev.event) {
                    push_action(&a_c, &d_c, make_action(slot_i));
                    return Propagation::Stop;
                }
                Propagation::Continue
            });

        let dot_color = p.follow_groups[(slot_i as usize) % p.follow_groups.len()].dot;
        let dot = ctx.mount_box(
            container,
            LayoutStyle::default()
                .row()
                .size(px(16.0), px(16.0))
                .align_center()
                .justify_center(),
            VisualStyle::default()
                .with_background(dot_color)
                .with_radius(theme.radius.pill),
        );
        set_pointer_transparent(ctx, dot);
        ctx.set_a11y_hidden(dot, true);

        let check_icon = mount_icon_px(ctx, dot, IconName::Check, px(10.0).0, p.on_accent);
        set_pointer_transparent(ctx, check_icon);
        ctx.set_a11y_hidden(check_icon, true);
        ctx.window.set_motion_scalar(
            check_icon,
            PropertyKind::Opacity,
            if is_selected { 1.0 } else { 0.0 },
        );

        swatches.push(ColorSwatchSlot {
            container,
            dot,
            check_icon,
        });
    }
    swatches
}

fn swatch_container_state_style(theme: &Theme, selected: bool) -> NodeStateStyle {
    let p = theme.palette;
    let rest = if selected {
        p.accent_soft
    } else {
        Color::TRANSPARENT
    };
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
    NodeStateStyle::default()
        .with_rest(StateStyleTarget::default().with_fill(rest))
        .with_hover(StateStyleTarget::default().with_fill(hover))
        .with_pressed(StateStyleTarget::default().with_fill(press))
        .with_focus_ring(theme.focus_ring())
}

fn sync_color_swatches(
    window: &mut Window,
    swatches: &mut [ColorSwatchSlot],
    active_slot: u8,
    theme: &Theme,
) {
    let p = theme.palette;
    let active = active_slot % COLOR_SLOT_COUNT;
    for (idx, sw) in swatches.iter_mut().enumerate() {
        let is_selected = idx as u8 == active;
        let bg = if is_selected {
            p.accent_soft
        } else {
            Color::TRANSPARENT
        };
        let _ = window.set_visual_style(
            sw.container,
            VisualStyle::default()
                .with_background(bg)
                .with_radius(theme.radius.base),
        );
        window.set_state_style(
            sw.container,
            swatch_container_state_style(theme, is_selected),
        );
        window.set_a11y_selected(sw.container, Some(is_selected));
        let dot_color = p.follow_groups[idx % p.follow_groups.len()].dot;
        let _ = window.set_visual_style(
            sw.dot,
            VisualStyle::default()
                .with_background(dot_color)
                .with_radius(theme.radius.pill),
        );
        Icon::new(IconName::Check)
            .size(px(10.0))
            .color(p.on_accent)
            .update_node(window, sw.check_icon, p.on_accent);
        window.set_motion_scalar(
            sw.check_icon,
            PropertyKind::Opacity,
            if is_selected { 1.0 } else { 0.0 },
        );
    }
}

fn mount_manage_wallet_row(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    lang: &LanguageState,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
) -> ManageWalletRowSlot {
    let theme_arc = std::sync::Arc::clone(&ctx.theme);
    let theme: &Theme = &theme_arc;
    let (p, sp) = (theme.palette, theme.spacing);
    let tr = lang.translate();

    let root = ctx.mount_surface(
        parent,
        SurfaceRole::FlatRow,
        LayoutStyle::default()
            .absolute()
            .inset_xy(px(0.0), px(0.0))
            .row()
            .width_percent(1.0)
            .height(px(MANAGE_ROW_H_PX))
            .align_center()
            .padding(LogicalEdges::new(px(10.0), px(0.0), px(6.0), px(0.0)))
            .gap(sp.xs, px(0.0))
            .overflow_hidden(),
    );
    ctx.window.set_state_style(
        root,
        NodeStateStyle::default()
            .with_rest(StateStyleTarget::default().with_fill(Color::TRANSPARENT))
            .with_hover(StateStyleTarget::default().with_fill(p.hover_veil))
            .with_pressed(StateStyleTarget::default().with_fill(p.active_veil)),
    );
    set_pointer_transparent(ctx, root);
    ctx.set_a11y_hidden(root, true);
    ctx.window
        .set_motion_scalar(root, PropertyKind::TranslateY, -10_000.0);
    ctx.window
        .set_motion_scalar(root, PropertyKind::Opacity, 0.0);

    let color_stripe = ctx.mount_box(
        root,
        LayoutStyle::default()
            .absolute()
            .inset_xy(px(0.0), px(8.0))
            .size(px(2.0), px(22.0)),
        VisualStyle::default()
            .with_background(p.follow_groups[0].dot)
            .with_radius(theme.radius.pill),
    );
    set_pointer_transparent(ctx, color_stripe);
    ctx.set_a11y_hidden(color_stripe, true);

    let bound_addr: Rc<Cell<Option<EvmAddress>>> = Rc::new(Cell::new(None));
    let bound_ws: Rc<Cell<bool>> = Rc::new(Cell::new(false));
    let syncing_seg: Rc<Cell<bool>> = Rc::new(Cell::new(false));

    let ba_pin = Rc::clone(&bound_addr);
    let a_pin = Rc::clone(actions);
    let d_pin = dispatcher.clone();
    let pin_btn = Button::icon(
        IconName::Pin,
        tr.text("widget.hyperliquid_wallet.sidebar.pin"),
    )
    .tone(ButtonTone::Ghost)
    .size(ControlSize::Xs)
    .mount_with(ctx, root, move || {
        if let Some(addr) = ba_pin.get() {
            push_action(&a_pin, &d_pin, ViewAction::TogglePinWallet(addr));
        }
    });

    let info_col = mount_box_plain(
        ctx,
        root,
        LayoutStyle::default()
            .column()
            .flex_grow(1.0)
            .flex_shrink(1.0)
            .min_width(px(0.0))
            .overflow_hidden(),
    );
    set_pointer_transparent(ctx, info_col);
    let n_ts = single_line_ts(
        theme,
        TextRole::CompactLabel,
        p.text_primary,
        TextAlign::Start,
    );
    let nn = ctx.mount_text_styled(
        info_col,
        SmolStr::new_static(""),
        n_ts.clone(),
        LayoutStyle::default().width_percent(1.0),
    );
    set_pointer_transparent(ctx, nn);
    let a_ts = single_line_ts(theme, TextRole::Meta, p.text_dim, TextAlign::Start);
    let an = ctx.mount_text_styled(
        info_col,
        SmolStr::new_static(""),
        a_ts.clone(),
        LayoutStyle::default().width_percent(1.0),
    );
    set_pointer_transparent(ctx, an);

    let ba_bell = Rc::clone(&bound_addr);
    let a_bell = Rc::clone(actions);
    let d_bell = dispatcher.clone();
    let bell_btn = Button::icon(
        IconName::Bell,
        tr.text("widget.hyperliquid_wallet.manage.bell_enabled_tip"),
    )
    .tone(ButtonTone::Ghost)
    .size(ControlSize::Xs)
    .mount_with(ctx, root, move || {
        if let Some(addr) = ba_bell.get() {
            push_action(&a_bell, &d_bell, ViewAction::ToggleWalletAlerts(addr));
        }
    });

    let ba_seg = Rc::clone(&bound_addr);
    let bws_seg = Rc::clone(&bound_ws);
    let sync_ev = Rc::clone(&syncing_seg);
    let a_seg = Rc::clone(actions);
    let d_seg = dispatcher.clone();
    let mode_seg = SegmentedControl::new(
        vec![
            SegmentedOption::new("ws", tr.text("widget.hyperliquid_wallet.manage.ws_segment")),
            SegmentedOption::new(
                "rest",
                tr.text("widget.hyperliquid_wallet.manage.rest_segment"),
            ),
        ],
        1,
    )
    .size(ControlSize::Xs)
    .mount_with(ctx, root, move |idx| {
        if sync_ev.get() {
            return;
        }
        if let Some(addr) = ba_seg.get() {
            let cur_ws = bws_seg.get();
            if idx == 0 && !cur_ws {
                push_action(&a_seg, &d_seg, ViewAction::RequestUpgradeWs(addr));
            } else if idx == 1 && cur_ws {
                push_action(&a_seg, &d_seg, ViewAction::RequestDowngradeRest(addr));
            }
        }
    });

    let ba_ed = Rc::clone(&bound_addr);
    let a_ed = Rc::clone(actions);
    let d_ed = dispatcher.clone();
    let edit_lbl = tr.text("widget.hyperliquid_wallet.context.edit_wallet");
    let edit_btn = Button::icon(IconName::PencilSimpleLine, edit_lbl.clone())
        .tone(ButtonTone::Ghost)
        .size(ControlSize::Xs)
        .tooltip(edit_lbl)
        .mount_with(ctx, root, move || {
            if let Some(addr) = ba_ed.get() {
                push_action(&a_ed, &d_ed, ViewAction::OpenManageModalEditWallet(addr));
            }
        });

    let ba_del = Rc::clone(&bound_addr);
    let a_del = Rc::clone(actions);
    let d_del = dispatcher.clone();
    let del_lbl = tr.text("widget.hyperliquid_wallet.context.delete_wallet");
    let delete_btn = Button::icon(IconName::Trash, del_lbl.clone())
        .tone(ButtonTone::Ghost)
        .size(ControlSize::Xs)
        .tooltip(del_lbl)
        .mount_with(ctx, root, move || {
            if let Some(addr) = ba_del.get() {
                push_action(&a_del, &d_del, ViewAction::RequestDeleteWallet(addr));
            }
        });

    ManageWalletRowSlot {
        root,
        color_stripe,
        pin_btn,
        name: FixedBoxText::new(nn, SmolStr::new_static(""), &n_ts),
        addr: FixedBoxText::new(an, SmolStr::new_static(""), &a_ts),
        bell_btn,
        mode_seg,
        edit_btn,
        delete_btn,
        bound_addr,
        bound_ws,
        syncing_seg,
        visible: false,
        last_y: -10_000.0,
        last_color: None,
        last_pinned: None,
        last_alerts_enabled: None,
        last_ws_tip: SmolStr::default(),
        last_rest_tip: SmolStr::default(),
    }
}

fn rebuild_bundles_body(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    book: &AddressBookDocument,
    lang: &LanguageState,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
) {
    ctx.clear_children(parent);
    let theme_arc = std::sync::Arc::clone(&ctx.theme);
    let theme: &Theme = &theme_arc;
    let (p, sp) = (theme.palette, theme.spacing);
    let tr = lang.translate();

    if book.bundles.is_empty() {
        mount_text_plain(
            ctx,
            parent,
            tr.text("widget.hyperliquid_wallet.empty.no_bundles"),
            TextRole::Meta,
            p.text_muted,
        );
        return;
    }

    let name_ts = single_line_ts(
        theme,
        TextRole::CompactLabel,
        p.text_primary,
        TextAlign::Start,
    );
    let meta_ts = single_line_ts(theme, TextRole::Meta, p.text_muted, TextAlign::Start);

    for b in book.sorted_bundles_for_sidebar() {
        let row = ctx.mount_surface(
            parent,
            SurfaceRole::FlatRow,
            LayoutStyle::default()
                .relative()
                .row()
                .width_percent(1.0)
                .height(px(BUNDLE_ROW_H_PX))
                .align_center()
                .padding(LogicalEdges::new(px(10.0), px(0.0), px(6.0), px(0.0)))
                .gap(sp.xs, px(0.0))
                .flex_shrink(0.0)
                .overflow_hidden(),
        );
        ctx.window.set_state_style(
            row,
            NodeStateStyle::default()
                .with_rest(StateStyleTarget::default().with_fill(Color::TRANSPARENT))
                .with_hover(StateStyleTarget::default().with_fill(p.hover_veil))
                .with_pressed(StateStyleTarget::default().with_fill(p.active_veil)),
        );

        let stripe_col = p.follow_groups[(b.color_slot as usize) % p.follow_groups.len()].dot;
        let stripe = ctx.mount_box(
            row,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(9.0))
                .size(px(2.0), px(22.0)),
            VisualStyle::default()
                .with_background(stripe_col)
                .with_radius(theme.radius.pill),
        );
        set_pointer_transparent(ctx, stripe);
        ctx.set_a11y_hidden(stripe, true);

        let bid_pin = b.id.clone();
        let a_p = Rc::clone(actions);
        let d_p = dispatcher.clone();
        let pin_lbl = if b.pinned {
            tr.text("widget.hyperliquid_wallet.sidebar.unpin")
        } else {
            tr.text("widget.hyperliquid_wallet.sidebar.pin")
        };
        Button::icon(
            if b.pinned {
                IconName::PinFill
            } else {
                IconName::Pin
            },
            pin_lbl.clone(),
        )
        .tone(ButtonTone::Ghost)
        .size(ControlSize::Xs)
        .active(b.pinned)
        .tooltip(pin_lbl)
        .mount_with(ctx, row, move || {
            push_action(&a_p, &d_p, ViewAction::TogglePinBundle(bid_pin.clone()));
        });

        let info = mount_box_plain(
            ctx,
            row,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_width(px(0.0))
                .overflow_hidden(),
        );
        set_pointer_transparent(ctx, info);
        let n_node = ctx.mount_text_styled(
            info,
            b.name.clone(),
            name_ts.clone(),
            LayoutStyle::default().width_percent(1.0),
        );
        set_pointer_transparent(ctx, n_node);
        let cnt = b.members.len();
        let cnt_txt = if cnt == 1 {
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
        let sub_txt = if b.include_sub_accounts {
            format_smolstr!(
                "{} · {}",
                cnt_txt,
                tr.text("widget.hyperliquid_wallet.manage.bundle_include_subs")
            )
        } else {
            cnt_txt
        };
        let m_node = ctx.mount_text_styled(
            info,
            sub_txt,
            meta_ts.clone(),
            LayoutStyle::default().width_percent(1.0),
        );
        set_pointer_transparent(ctx, m_node);

        let bid_ed = b.id.clone();
        let a_ed = Rc::clone(actions);
        let d_ed = dispatcher.clone();
        let edit_lbl = tr.text("widget.hyperliquid_wallet.manage.bundle_edit");
        Button::icon(IconName::PencilSimpleLine, edit_lbl.clone())
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Xs)
            .tooltip(edit_lbl)
            .mount_with(ctx, row, move || {
                push_action(
                    &a_ed,
                    &d_ed,
                    ViewAction::OpenManageModalEditBundle(bid_ed.clone()),
                );
            });

        let bid_del = b.id.clone();
        let a_del = Rc::clone(actions);
        let d_del = dispatcher.clone();
        let del_lbl = tr.text("widget.hyperliquid_wallet.manage.delete");
        Button::icon(IconName::Trash, del_lbl.clone())
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Xs)
            .tooltip(del_lbl)
            .mount_with(ctx, row, move || {
                push_action(
                    &a_del,
                    &d_del,
                    ViewAction::RequestDeleteBundle(bid_del.clone()),
                );
            });
    }
}

fn hash_str(mut h: u64, s: &str) -> u64 {
    for &b in s.as_bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(1_099_511_628_211);
    }
    h ^= 0xff;
    h.wrapping_mul(1_099_511_628_211)
}

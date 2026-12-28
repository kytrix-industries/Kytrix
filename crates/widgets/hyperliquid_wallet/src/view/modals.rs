use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use data_core::address::EvmAddress;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    animation::PropertyKind,
    app::Window,
    controls::{
        button::{Button, ButtonHandle, ButtonTone},
        feedback::{
            AlertBanner, AlertBannerHandle, AlertTone, Badge, BadgeHandle, BadgeTone, ProgressBar,
            ProgressBarHandle,
        },
        forms::SettingRow,
        input::{NumberInput, NumberInputHandle, TextInput, TextInputHandle},
        navigation::ScrollArea,
        overlay::{ConfirmDialog, ModalHandle, ModalPreset, ModalShell, Popover, PopoverHandle},
        scrollbar::{OverlayScrollbar, OverlayScrollbarHandle},
        select::{Select, SelectHandle, SelectOption},
        tabs::{TabBar, TabBarHandle, TabItem},
        toggle::{CheckState, Checkbox, Switch, SwitchHandle},
        virtual_list::KeyedSlotPool,
    },
    interaction::{EventPhase, PopupAlign, PopupSide, Propagation, RoutedEvent},
    kit::{context::UiContext, icon::IconName, surface::Separator},
    math::{LogicalEdges, clamp_f64, px},
    runtime::types::Dispatcher,
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::TextAlign,
    theme::{ControlSize, SurfaceRole, TextRole, Theme},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::{
    address_book::{
        AddressBookDocument, BundleId, COLOR_SLOT_COUNT, MAX_REALTIME_WS_SLOTS, WalletStreamMode,
    },
    config::{
        AlertConfig, ExplorerProvider, MAX_ALERT_NOTIONAL_USD, MAX_LIQ_DISTANCE_THRESHOLD_PCT,
        MIN_ALERT_NOTIONAL_USD, MIN_LIQ_DISTANCE_THRESHOLD_PCT,
    },
    coordinator::WsSlotAllocationSnapshot,
    engine::WalletEngine,
    format::{PrivacyMask, format_short_address},
    model::WalletStreamStatus,
    view::{
        actions::{ActionSink, ViewAction, bump_counter, push_action},
        badge_sync::StreamBadgeSlot,
        shell::single_line_ts,
        text_sync::{
            FixedBoxText, is_activate, mount_box_plain, mount_text_plain, set_pointer_transparent,
        },
    },
};

const MANAGE_MODAL_W_PX: f32 = 580.0;
const MANAGE_MODAL_MAX_H_PX: f32 = 560.0;
const MANAGE_ROW_H_PX: f32 = 34.0;
const MANAGE_LIST_H_PX: f32 = 240.0;
const MANAGE_POOL_ROWS: usize = 7;
const SWAP_MODAL_W_PX: f32 = 520.0;
const ALERTS_POPOVER_W_PX: f32 = 316.0;

#[derive(Clone, Debug)]
pub enum PendingDeleteTarget {
    Wallet { address: EvmAddress, label: SmolStr },
    Bundle { id: BundleId, name: SmolStr },
}

#[derive(Clone, Debug, Default)]
pub struct ManageModalDraft {
    pub active_tab: usize,
    pub batch_input: SmolStr,
    pub notice: Option<(AlertTone, SmolStr)>,
    pub editing_wallet: Option<EvmAddress>,
    pub edit_alias: SmolStr,
    pub edit_tags: SmolStr,
    pub edit_note: SmolStr,
    pub edit_color: u8,
    pub edit_alerts: bool,
    pub editing_bundle: Option<Option<BundleId>>,
    pub bundle_name: SmolStr,
    pub bundle_include_subs: bool,
    pub bundle_members: Vec<EvmAddress>,
    pub list_scroll_offset: usize,
}

struct ManageWalletRowSlot {
    root: NodeId,
    pin_btn: ButtonHandle,
    name: FixedBoxText,
    addr: FixedBoxText,
    stream_badge: StreamBadgeSlot,
    ws_switch: SwitchHandle,
    edit_btn: ButtonHandle,
    delete_btn: ButtonHandle,
    bound_addr: Rc<Cell<Option<EvmAddress>>>,
    bound_pinned: Rc<Cell<bool>>,
    bound_ws: Rc<Cell<bool>>,
    visible: bool,
}

struct MountedManageModal {
    handle: ModalHandle,
    quota_badge: BadgeHandle,
    quota_bar: ProgressBarHandle,
    explorer_select: SelectHandle,
    tab_bar: TabBarHandle,
    wallets_tab_root: NodeId,
    batch_input: TextInputHandle,
    notice_wrap: NodeId,
    notice_banner: AlertBannerHandle,
    edit_wallet_wrap: NodeId,
    edit_alias_input: TextInputHandle,
    edit_tags_input: TextInputHandle,
    edit_note_input: TextInputHandle,
    edit_alerts_switch: SwitchHandle,
    wallet_rows: Vec<ManageWalletRowSlot>,
    wallet_pool: KeyedSlotPool<EvmAddress>,
    wallet_scrollbar: OverlayScrollbarHandle,
    wallet_empty_lbl: NodeId,
    bundles_tab_root: NodeId,
    bundles_body: NodeId,
    last_bundles_fp: u64,
    last_editing_wallet: Option<EvmAddress>,
    last_tab: usize,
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
    manage: Option<MountedManageModal>,
    swap_modal: Option<(ModalHandle, EvmAddress)>,
    confirm_modal: Option<(ModalHandle, PendingDeleteTarget)>,
    alerts_popover: Option<MountedAlertsPopover>,
    actions: ActionSink,
    dispatcher: Dispatcher,
}

impl ModalsHost {
    pub fn new(actions: ActionSink, dispatcher: Dispatcher) -> Self {
        Self {
            draft: ManageModalDraft::default(),
            manage: None,
            swap_modal: None,
            confirm_modal: None,
            alerts_popover: None,
            actions,
            dispatcher,
        }
    }

    pub fn is_manage_open(&self) -> bool {
        self.manage.is_some()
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

    pub fn manage_batch_input_node(&self) -> Option<NodeId> {
        self.manage.as_ref().map(|m| m.batch_input.text_node())
    }

    pub fn pending_delete(&self) -> Option<&PendingDeleteTarget> {
        self.confirm_modal.as_ref().map(|(_, t)| t)
    }

    pub fn scroll_manage_by(&mut self, delta_y: f32, total_wallets: usize) {
        if !delta_y.is_finite() || total_wallets == 0 {
            return;
        }
        let max_off = total_wallets.saturating_sub(MANAGE_POOL_ROWS);
        if delta_y > 0.0 {
            self.draft.list_scroll_offset = (self.draft.list_scroll_offset + 1).min(max_off);
        } else if delta_y < 0.0 {
            self.draft.list_scroll_offset = self.draft.list_scroll_offset.saturating_sub(1);
        }
    }

    pub fn set_manage_scroll_px(&mut self, px_off: f32, total_wallets: usize) {
        if !px_off.is_finite() {
            return;
        }
        let max_off = total_wallets.saturating_sub(MANAGE_POOL_ROWS);
        let idx = (px_off / MANAGE_ROW_H_PX).round().max(0.0) as usize;
        self.draft.list_scroll_offset = idx.min(max_off);
    }

    pub fn open_manage_modal(
        &mut self,
        ctx: &mut UiContext<'_>,
        book: &AddressBookDocument,
        explorer: ExplorerProvider,
        slots: &WsSlotAllocationSnapshot,
        stream_lookup: &dyn Fn(EvmAddress) -> WalletStreamStatus,
        now_ms: i64,
        lang: &LanguageState,
    ) {
        if self.manage.is_some() {
            self.sync_manage_modal(ctx, book, explorer, slots, stream_lookup, now_ms, lang);
            return;
        }
        bump_counter(|c| c.modal_rebuilds += 1);

        let tr = lang.translate();
        let theme = ctx.theme.clone();
        let (p, sp) = (theme.palette, theme.spacing);

        let a_dis = Rc::clone(&self.actions);
        let d_dis = self.dispatcher.clone();
        let handle = ModalShell::new(tr.text("widget.hyperliquid_wallet.manage.title"))
            .preset(ModalPreset::Form)
            .width(px(MANAGE_MODAL_W_PX))
            .max_height(px(MANAGE_MODAL_MAX_H_PX))
            .animate_enter(false)
            .mount(
                ctx,
                Some(Box::new(move |_, _| {
                    push_action(&a_dis, &d_dis, ViewAction::CloseManageModal);
                })),
            );
        let body = handle.body();

        let top_bar = mount_box_plain(
            ctx,
            body,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .justify_between()
                .gap(sp.sm, px(0.0))
                .flex_shrink(0.0),
        );
        let quota_col = mount_box_plain(
            ctx,
            top_bar,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .min_width(px(0.0))
                .gap(px(0.0), sp.xs),
        );
        let quota_hdr = mount_box_plain(
            ctx,
            quota_col,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(sp.xs, px(0.0)),
        );
        let used = book.permanent_ws_count();
        let quota_txt = tr.format(
            "widget.hyperliquid_wallet.stream.quota_label",
            &[("used", &used), ("max", &MAX_REALTIME_WS_SLOTS)],
        );
        let quota_badge = Badge::new(quota_txt)
            .tone(if used >= MAX_REALTIME_WS_SLOTS {
                BadgeTone::Warning
            } else {
                BadgeTone::Success
            })
            .mount(ctx, quota_hdr);
        let quota_bar = ProgressBar::new(used as f32 / MAX_REALTIME_WS_SLOTS as f32)
            .height(px(4.0))
            .tone(BadgeTone::Success)
            .mount(ctx, quota_col);

        let a_exp = Rc::clone(&self.actions);
        let d_exp = self.dispatcher.clone();
        let explorer_select = Select::new(
            vec![
                SelectOption::new(
                    "hl",
                    tr.text("widget.hyperliquid_wallet.manage.explorer_hyperliquid"),
                ),
                SelectOption::new(
                    "hypurr",
                    tr.text("widget.hyperliquid_wallet.manage.explorer_hypurrscan"),
                ),
            ],
            Some(usize::from(explorer == ExplorerProvider::HypurrScan)),
        )
        .size(ControlSize::Xs)
        .width(px(164.0))
        .mount_with(ctx, top_bar, move |idx| {
            let prov = if idx == 1 {
                ExplorerProvider::HypurrScan
            } else {
                ExplorerProvider::Hyperliquid
            };
            push_action(&a_exp, &d_exp, ViewAction::ManageExplorerChanged(prov));
        });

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
        .mount_with(ctx, body, move |idx| {
            push_action(&a_tab, &d_tab, ViewAction::ManageModalTab(idx));
        });

        let wallets_tab_root = mount_box_plain(
            ctx,
            body,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .gap(px(0.0), sp.sm)
                .flex_grow(1.0)
                .min_height(px(0.0)),
        );

        let import_col = mount_box_plain(
            ctx,
            wallets_tab_root,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .gap(px(0.0), sp.xs)
                .flex_shrink(0.0),
        );
        mount_text_plain(
            ctx,
            import_col,
            tr.text("widget.hyperliquid_wallet.manage.batch_import_label"),
            TextRole::Meta,
            p.text_muted,
        );
        let import_row = mount_box_plain(
            ctx,
            import_col,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .gap(sp.xs, px(0.0)),
        );
        let batch_wrap = mount_box_plain(
            ctx,
            import_row,
            LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
        );
        let a_bc = Rc::clone(&self.actions);
        let d_bc = self.dispatcher.clone();
        let a_bs = Rc::clone(&self.actions);
        let d_bs = self.dispatcher.clone();
        let batch_input = TextInput::new(self.draft.batch_input.clone())
            .placeholder(tr.text("widget.hyperliquid_wallet.manage.batch_import_placeholder"))
            .size(ControlSize::Xs)
            .a11y_label(tr.text("widget.hyperliquid_wallet.manage.batch_import_label"))
            .mount_with(
                ctx,
                batch_wrap,
                move |v| push_action(&a_bc, &d_bc, ViewAction::ManageBatchDraftChanged(v)),
                move |_| push_action(&a_bs, &d_bs, ViewAction::ManageBatchImportSubmit),
            );
        let a_bi = Rc::clone(&self.actions);
        let d_bi = self.dispatcher.clone();
        Button::new(tr.text("widget.hyperliquid_wallet.manage.batch_import_action"))
            .leading_icon(IconName::Plus)
            .tone(ButtonTone::Primary)
            .size(ControlSize::Xs)
            .mount_with(ctx, import_row, move || {
                push_action(&a_bi, &d_bi, ViewAction::ManageBatchImportSubmit);
            });

        let notice_wrap =
            mount_box_plain(ctx, wallets_tab_root, LayoutStyle::default().display_none());
        let notice_banner = AlertBanner::new("", AlertTone::Info).mount(ctx, notice_wrap);

        let edit_wallet_wrap = ctx.mount_surface(
            wallets_tab_root,
            SurfaceRole::SectionCard,
            LayoutStyle::default().display_none(),
        );
        let edit_row1 = mount_box_plain(
            ctx,
            edit_wallet_wrap,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .gap(sp.xs, px(0.0)),
        );
        let alias_wrap = mount_box_plain(
            ctx,
            edit_row1,
            LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
        );
        let a_ea = Rc::clone(&self.actions);
        let d_ea = self.dispatcher.clone();
        let a_eas = Rc::clone(&self.actions);
        let d_eas = self.dispatcher.clone();
        let edit_alias_input = TextInput::new("")
            .placeholder(tr.text("widget.hyperliquid_wallet.manage.alias_placeholder"))
            .size(ControlSize::Xs)
            .a11y_label(tr.text("widget.hyperliquid_wallet.manage.alias_label"))
            .mount_with(
                ctx,
                alias_wrap,
                move |v| push_action(&a_ea, &d_ea, ViewAction::ManageEditDraftAlias(v)),
                move |_| push_action(&a_eas, &d_eas, ViewAction::ManageEditSave),
            );
        let tags_wrap = mount_box_plain(
            ctx,
            edit_row1,
            LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
        );
        let a_et = Rc::clone(&self.actions);
        let d_et = self.dispatcher.clone();
        let a_ets = Rc::clone(&self.actions);
        let d_ets = self.dispatcher.clone();
        let edit_tags_input = TextInput::new("")
            .placeholder(tr.text("widget.hyperliquid_wallet.manage.tags_placeholder"))
            .size(ControlSize::Xs)
            .a11y_label(tr.text("widget.hyperliquid_wallet.manage.tags_label"))
            .mount_with(
                ctx,
                tags_wrap,
                move |v| push_action(&a_et, &d_et, ViewAction::ManageEditDraftTags(v)),
                move |_| push_action(&a_ets, &d_ets, ViewAction::ManageEditSave),
            );
        let a_en = Rc::clone(&self.actions);
        let d_en = self.dispatcher.clone();
        let a_ens = Rc::clone(&self.actions);
        let d_ens = self.dispatcher.clone();
        let edit_note_input = TextInput::new("")
            .placeholder(tr.text("widget.hyperliquid_wallet.manage.note_placeholder"))
            .size(ControlSize::Xs)
            .a11y_label(tr.text("widget.hyperliquid_wallet.manage.note_label"))
            .mount_with(
                ctx,
                edit_wallet_wrap,
                move |v| push_action(&a_en, &d_en, ViewAction::ManageEditDraftNote(v)),
                move |_| push_action(&a_ens, &d_ens, ViewAction::ManageEditSave),
            );
        let edit_row2 = mount_box_plain(
            ctx,
            edit_wallet_wrap,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .justify_between()
                .gap(sp.xs, px(0.0)),
        );
        let color_row = mount_box_plain(
            ctx,
            edit_row2,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(sp.xs, px(0.0)),
        );
        for slot_i in 0..COLOR_SLOT_COUNT {
            let dot = ctx.mount_box(
                color_row,
                LayoutStyle::default().size(px(14.0), px(14.0)),
                VisualStyle::default()
                    .with_background(p.follow_groups[(slot_i as usize) % p.follow_groups.len()].dot)
                    .with_radius(theme.radius.pill),
            );
            ctx.set_cursor(dot, Cursor::Pointer);
            let a_c = Rc::clone(&self.actions);
            let d_c = self.dispatcher.clone();
            ctx.window.on_event(dot, EventPhase::Target, move |ev, _| {
                if is_activate(&ev.event) {
                    push_action(&a_c, &d_c, ViewAction::ManageEditDraftColor(slot_i));
                    return Propagation::Stop;
                }
                Propagation::Continue
            });
        }
        let a_eal = Rc::clone(&self.actions);
        let d_eal = self.dispatcher.clone();
        let alerts_flag = Rc::new(Cell::new(true));
        let af_cb = Rc::clone(&alerts_flag);
        let edit_alerts_switch = Switch::new(true)
            .size(ControlSize::Xs)
            .label(tr.text("widget.hyperliquid_wallet.manage.alerts_wallet_toggle"))
            .mount_with(ctx, edit_row2, move || {
                let next = !af_cb.get();
                af_cb.set(next);
                push_action(&a_eal, &d_eal, ViewAction::ManageEditDraftAlerts(next));
            });
        let edit_btns = mount_box_plain(
            ctx,
            edit_row2,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(sp.xs, px(0.0)),
        );
        let a_ec = Rc::clone(&self.actions);
        let d_ec = self.dispatcher.clone();
        Button::new(tr.text("widget.hyperliquid_wallet.manage.cancel"))
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .mount_with(ctx, edit_btns, move || {
                push_action(&a_ec, &d_ec, ViewAction::ManageEditCancel);
            });
        let a_es = Rc::clone(&self.actions);
        let d_es = self.dispatcher.clone();
        Button::new(tr.text("widget.hyperliquid_wallet.manage.save"))
            .tone(ButtonTone::Primary)
            .size(ControlSize::Xs)
            .mount_with(ctx, edit_btns, move || {
                push_action(&a_es, &d_es, ViewAction::ManageEditSave);
            });

        let list_host = mount_box_plain(
            ctx,
            wallets_tab_root,
            LayoutStyle::default()
                .relative()
                .column()
                .width_percent(1.0)
                .height(px(MANAGE_LIST_H_PX))
                .overflow_hidden(),
        );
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
        let mut wallet_rows = Vec::with_capacity(MANAGE_POOL_ROWS);
        for _ in 0..MANAGE_POOL_ROWS {
            wallet_rows.push(mount_manage_wallet_row(
                ctx,
                list_host,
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
            body,
            LayoutStyle::default()
                .display_none()
                .column()
                .width_percent(1.0)
                .gap(px(0.0), sp.sm)
                .flex_grow(1.0)
                .min_height(px(0.0)),
        );
        let b_hdr = mount_box_plain(
            ctx,
            bundles_tab_root,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .justify_end(),
        );
        let a_bn = Rc::clone(&self.actions);
        let d_bn = self.dispatcher.clone();
        Button::new(tr.text("widget.hyperliquid_wallet.manage.bundle_new"))
            .leading_icon(IconName::Plus)
            .tone(ButtonTone::Primary)
            .size(ControlSize::Xs)
            .mount_with(ctx, b_hdr, move || {
                push_action(&a_bn, &d_bn, ViewAction::BundleDraftStartNew);
            });
        let bundles_scroll = ScrollArea::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .height(px(300.0)),
            )
            .mount(ctx, bundles_tab_root);
        let bundles_body = mount_box_plain(
            ctx,
            bundles_scroll.viewport(),
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .gap(px(0.0), sp.xs),
        );

        self.manage = Some(MountedManageModal {
            handle,
            quota_badge,
            quota_bar,
            explorer_select,
            tab_bar,
            wallets_tab_root,
            batch_input,
            notice_wrap,
            notice_banner,
            edit_wallet_wrap,
            edit_alias_input,
            edit_tags_input,
            edit_note_input,
            edit_alerts_switch,
            wallet_rows,
            wallet_pool: KeyedSlotPool::with_capacity(MANAGE_POOL_ROWS),
            wallet_scrollbar,
            wallet_empty_lbl,
            bundles_tab_root,
            bundles_body,
            last_bundles_fp: 0,
            last_editing_wallet: None,
            last_tab: self.draft.active_tab,
        });
        self.sync_manage_modal(ctx, book, explorer, slots, stream_lookup, now_ms, lang);
    }

    pub fn sync_manage_modal(
        &mut self,
        ctx: &mut UiContext<'_>,
        book: &AddressBookDocument,
        explorer: ExplorerProvider,
        _slots: &WsSlotAllocationSnapshot,
        stream_lookup: &dyn Fn(EvmAddress) -> WalletStreamStatus,
        now_ms: i64,
        lang: &LanguageState,
    ) {
        let Some(m) = self.manage.as_mut() else {
            return;
        };
        let theme = ctx.theme.clone();
        let sp = theme.spacing;
        let tr = lang.translate();

        let used = book.permanent_ws_count();
        let quota_txt = tr.format(
            "widget.hyperliquid_wallet.stream.quota_label",
            &[("used", &used), ("max", &MAX_REALTIME_WS_SLOTS)],
        );
        m.quota_badge.set_content(
            ctx.window,
            quota_txt,
            if used >= MAX_REALTIME_WS_SLOTS {
                BadgeTone::Warning
            } else {
                BadgeTone::Success
            },
            &theme,
        );
        m.quota_bar
            .set_value(ctx.window, used as f32 / MAX_REALTIME_WS_SLOTS as f32);
        m.explorer_select.set_selected(
            ctx.window,
            Some(usize::from(explorer == ExplorerProvider::HypurrScan)),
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
                    LayoutStyle::default()
                        .column()
                        .width_percent(1.0)
                        .gap(px(0.0), sp.sm)
                        .flex_grow(1.0)
                        .min_height(px(0.0))
                } else {
                    LayoutStyle::default().display_none()
                },
            );
            ctx.set_layout_style(
                m.bundles_tab_root,
                if show_wallets {
                    LayoutStyle::default().display_none()
                } else {
                    LayoutStyle::default()
                        .column()
                        .width_percent(1.0)
                        .gap(px(0.0), sp.sm)
                        .flex_grow(1.0)
                        .min_height(px(0.0))
                },
            );
        }

        match &self.draft.notice {
            Some((tone, msg)) => {
                ctx.set_layout_style(
                    m.notice_wrap,
                    LayoutStyle::default().width_percent(1.0).flex_shrink(0.0),
                );
                m.notice_banner
                    .set_content(ctx.window, *tone, msg.clone(), None, &theme);
            }
            None => {
                ctx.set_layout_style(m.notice_wrap, LayoutStyle::default().display_none());
            }
        }

        if m.last_editing_wallet != self.draft.editing_wallet {
            m.last_editing_wallet = self.draft.editing_wallet;
            if self.draft.editing_wallet.is_some() {
                ctx.set_layout_style(
                    m.edit_wallet_wrap,
                    LayoutStyle::default()
                        .column()
                        .width_percent(1.0)
                        .padding(LogicalEdges::all(sp.sm))
                        .gap(px(0.0), sp.xs)
                        .flex_shrink(0.0),
                );
                m.edit_alias_input
                    .set_value(ctx.window, self.draft.edit_alias.as_str(), false);
                m.edit_tags_input
                    .set_value(ctx.window, self.draft.edit_tags.as_str(), false);
                m.edit_note_input
                    .set_value(ctx.window, self.draft.edit_note.as_str(), false);
                m.edit_alerts_switch
                    .set_checked(ctx.window, self.draft.edit_alerts, &theme);
            } else {
                ctx.set_layout_style(m.edit_wallet_wrap, LayoutStyle::default().display_none());
            }
        }

        let sorted_wallets = book.sorted_wallets_for_sidebar();
        let total = sorted_wallets.len();
        let max_off = total.saturating_sub(MANAGE_POOL_ROWS);
        self.draft.list_scroll_offset = self.draft.list_scroll_offset.min(max_off);
        ctx.set_layout_style(
            m.wallet_empty_lbl,
            if total == 0 {
                LayoutStyle::default().padding(LogicalEdges::all(sp.md))
            } else {
                LayoutStyle::default().display_none()
            },
        );
        let content_h = (total as f32) * MANAGE_ROW_H_PX;
        let off_px = (self.draft.list_scroll_offset as f32) * MANAGE_ROW_H_PX;
        m.wallet_scrollbar
            .sync(ctx.window, MANAGE_LIST_H_PX, content_h, off_px);

        let visible_end = (self.draft.list_scroll_offset + MANAGE_POOL_ROWS).min(total);
        let visible_slice = if self.draft.list_scroll_offset < visible_end {
            &sorted_wallets[self.draft.list_scroll_offset..visible_end]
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
                slot.bound_addr.set(None);
                ctx.window
                    .set_motion_scalar(slot.root, PropertyKind::TranslateY, -10_000.0);
                ctx.window
                    .set_motion_scalar(slot.root, PropertyKind::Opacity, 0.0);
                ctx.window.set_pointer_transparent(slot.root, true);
                ctx.window.set_a11y_hidden(slot.root, true);
            }
        }

        let g = theme.control_geom;
        let switch_travel =
            (g.switch_width_xs.0 - g.switch_thumb.0 - g.switch_inset.0 * 2.0).max(0.0);

        for binding in m.wallet_pool.bindings() {
            let entry = visible_slice[binding.visible_index];
            let slot = &mut m.wallet_rows[binding.slot];
            let y = (binding.visible_index as f32) * MANAGE_ROW_H_PX;
            ctx.window
                .set_motion_scalar(slot.root, PropertyKind::TranslateY, y);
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
            slot.bound_pinned.set(entry.pinned);
            slot.bound_ws.set(is_ws);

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
            slot.name.sync_text(ctx.window, entry.display_name());
            slot.addr
                .sync_text(ctx.window, format_short_address(entry.address));

            let stream = stream_lookup(entry.address);
            slot.stream_badge
                .sync(ctx.window, &theme, &stream, now_ms, tr);
            slot.ws_switch.set_checked(ctx.window, is_ws, &theme);
            if rebound {
                ctx.window.cancel_node_animations(slot.pin_btn.root());
                ctx.window.cancel_node_animations(slot.ws_switch.track());
                ctx.window.cancel_node_animations(slot.ws_switch.thumb());
                ctx.window.set_motion_scalar(
                    slot.ws_switch.thumb(),
                    PropertyKind::TranslateX,
                    if is_ws { switch_travel } else { 0.0 },
                );
            }
        }

        if self.draft.active_tab == 1 {
            let mut bfp = (book.bundles.len() as u64)
                ^ ((self.draft.editing_bundle.is_some() as u64) << 16)
                ^ ((self.draft.bundle_members.len() as u64) << 24)
                ^ ((self.draft.bundle_include_subs as u64) << 32);
            for b in &book.bundles {
                bfp = bfp.wrapping_mul(31) ^ (b.members.len() as u64) ^ u64::from(b.pinned);
            }
            if m.last_bundles_fp != bfp {
                m.last_bundles_fp = bfp;
                rebuild_bundles_body(
                    ctx,
                    m.bundles_body,
                    book,
                    &self.draft,
                    lang,
                    &self.actions,
                    &self.dispatcher,
                );
            }
        }
    }

    pub fn clear_batch_input(&mut self, window: &mut Window) {
        self.draft.batch_input = SmolStr::default();
        if let Some(m) = self.manage.as_mut() {
            m.batch_input.set_value(window, "", false);
        }
    }

    pub fn close_manage_modal(&mut self, window: &mut Window) {
        if let Some(m) = self.manage.take() {
            m.handle.dismiss(window);
        }
        self.draft.editing_wallet = None;
        self.draft.editing_bundle = None;
    }

    pub fn on_manage_dismissed(&mut self) {
        self.manage = None;
        self.draft.editing_wallet = None;
        self.draft.editing_bundle = None;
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
        if let Some((prev, _)) = self.swap_modal.take() {
            prev.dismiss(ctx.window);
        }
        bump_counter(|c| c.modal_rebuilds += 1);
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
            .width(px(SWAP_MODAL_W_PX))
            .animate_enter(false)
            .mount(
                ctx,
                Some(Box::new(move |_, _| {
                    push_action(&a_dis, &d_dis, ViewAction::CloseSwapModal);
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

        self.swap_modal = Some((handle, upgrade_addr));
    }

    pub fn close_swap_picker(&mut self, window: &mut Window) {
        if let Some((h, _)) = self.swap_modal.take() {
            h.dismiss(window);
        }
    }

    pub fn on_swap_dismissed(&mut self) {
        self.swap_modal = None;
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
            .cancel_label(tr.text("widget.hyperliquid_wallet.manage.cancel"))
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

    pub fn on_theme_or_locale(&mut self, window: &mut Window, theme: &Theme) {
        if let Some(m) = self.manage.as_mut() {
            for slot in &mut m.wallet_rows {
                slot.pin_btn.sync_theme(window, theme);
                slot.edit_btn.sync_theme(window, theme);
                slot.delete_btn.sync_theme(window, theme);
            }
        }
    }

    pub fn close_all(&mut self, window: &mut Window) {
        self.close_manage_modal(window);
        self.close_swap_picker(window);
        self.close_delete_confirm(window);
        if let Some(pop) = self.alerts_popover.take() {
            pop.handle.dismiss(window);
        }
    }
}

fn mount_manage_wallet_row(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
) -> ManageWalletRowSlot {
    let theme_arc = std::sync::Arc::clone(&ctx.theme);
    let theme: &Theme = &theme_arc;
    let (p, sp) = (theme.palette, theme.spacing);

    let root = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .absolute()
            .inset_xy(px(0.0), px(0.0))
            .row()
            .width_percent(1.0)
            .height(px(MANAGE_ROW_H_PX))
            .align_center()
            .padding(LogicalEdges::xy(sp.xs, px(0.0)))
            .gap(sp.xs, px(0.0))
            .overflow_hidden(),
        VisualStyle::default().with_radius(theme.radius.base),
    );
    set_pointer_transparent(ctx, root);
    ctx.set_a11y_hidden(root, true);
    ctx.window
        .set_motion_scalar(root, PropertyKind::TranslateY, -10_000.0);
    ctx.window
        .set_motion_scalar(root, PropertyKind::Opacity, 0.0);

    let bound_addr: Rc<Cell<Option<EvmAddress>>> = Rc::new(Cell::new(None));
    let bound_pinned: Rc<Cell<bool>> = Rc::new(Cell::new(false));
    let bound_ws: Rc<Cell<bool>> = Rc::new(Cell::new(false));

    let ba_pin = Rc::clone(&bound_addr);
    let a_pin = Rc::clone(actions);
    let d_pin = dispatcher.clone();
    let pin_btn = Button::icon(IconName::Pin, "Pin")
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
            .min_width(px(0.0)),
    );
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
    let a_ts = single_line_ts(theme, TextRole::Meta, p.text_dim, TextAlign::Start);
    let an = ctx.mount_text_styled(
        info_col,
        SmolStr::new_static(""),
        a_ts.clone(),
        LayoutStyle::default().width_percent(1.0),
    );

    let stream_badge = StreamBadgeSlot::mount(ctx, root);

    let ba_ws = Rc::clone(&bound_addr);
    let bws_ev = Rc::clone(&bound_ws);
    let a_ws = Rc::clone(actions);
    let d_ws = dispatcher.clone();
    let ws_switch = Switch::new(false)
        .size(ControlSize::Xs)
        .mount_with(ctx, root, move || {
            if let Some(addr) = ba_ws.get() {
                if bws_ev.get() {
                    push_action(&a_ws, &d_ws, ViewAction::RequestDowngradeRest(addr));
                } else {
                    push_action(&a_ws, &d_ws, ViewAction::RequestUpgradeWs(addr));
                }
            }
        });

    let ba_ed = Rc::clone(&bound_addr);
    let a_ed = Rc::clone(actions);
    let d_ed = dispatcher.clone();
    let edit_btn = Button::icon(IconName::PencilSimpleLine, "Edit")
        .tone(ButtonTone::Ghost)
        .size(ControlSize::Xs)
        .mount_with(ctx, root, move || {
            if let Some(addr) = ba_ed.get() {
                push_action(&a_ed, &d_ed, ViewAction::OpenManageModalEditWallet(addr));
            }
        });

    let ba_del = Rc::clone(&bound_addr);
    let a_del = Rc::clone(actions);
    let d_del = dispatcher.clone();
    let delete_btn = Button::icon(IconName::Trash, "Delete")
        .tone(ButtonTone::Ghost)
        .size(ControlSize::Xs)
        .mount_with(ctx, root, move || {
            if let Some(addr) = ba_del.get() {
                push_action(&a_del, &d_del, ViewAction::RequestDeleteWallet(addr));
            }
        });

    ManageWalletRowSlot {
        root,
        pin_btn,
        name: FixedBoxText::new(nn, SmolStr::new_static(""), &n_ts),
        addr: FixedBoxText::new(an, SmolStr::new_static(""), &a_ts),
        stream_badge,
        ws_switch,
        edit_btn,
        delete_btn,
        bound_addr,
        bound_pinned,
        bound_ws,
        visible: false,
    }
}

fn rebuild_bundles_body(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    book: &AddressBookDocument,
    draft: &ManageModalDraft,
    lang: &LanguageState,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
) {
    ctx.clear_children(parent);
    let (p, sp) = (ctx.theme.palette, ctx.theme.spacing);
    let tr = lang.translate();

    if draft.editing_bundle.is_some() {
        let ed = ctx.mount_surface(
            parent,
            SurfaceRole::SectionCard,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .padding(LogicalEdges::all(sp.sm))
                .gap(px(0.0), sp.xs),
        );
        let top_ed_row = mount_box_plain(
            ctx,
            ed,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .gap(sp.xs, px(0.0)),
        );
        let name_wrap = mount_box_plain(
            ctx,
            top_ed_row,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_width(px(0.0)),
        );
        let a_bn = Rc::clone(actions);
        let d_bn = dispatcher.clone();
        let a_bns = Rc::clone(actions);
        let d_bns = dispatcher.clone();
        TextInput::new(draft.bundle_name.clone())
            .placeholder(tr.text("widget.hyperliquid_wallet.manage.bundle_name_placeholder"))
            .size(ControlSize::Xs)
            .a11y_label(tr.text("widget.hyperliquid_wallet.manage.bundle_name_label"))
            .mount_with(
                ctx,
                name_wrap,
                move |v| push_action(&a_bn, &d_bn, ViewAction::BundleDraftName(v)),
                move |_| push_action(&a_bns, &d_bns, ViewAction::BundleDraftSave),
            );
        let a_bc = Rc::clone(actions);
        let d_bc = dispatcher.clone();
        Button::new(tr.text("widget.hyperliquid_wallet.manage.cancel"))
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .mount_with(ctx, top_ed_row, move || {
                push_action(&a_bc, &d_bc, ViewAction::BundleDraftCancel);
            });
        let a_bsv = Rc::clone(actions);
        let d_bsv = dispatcher.clone();
        Button::new(tr.text("widget.hyperliquid_wallet.manage.save"))
            .tone(ButtonTone::Primary)
            .size(ControlSize::Xs)
            .mount_with(ctx, top_ed_row, move || {
                push_action(&a_bsv, &d_bsv, ViewAction::BundleDraftSave);
            });
        let cur_subs = draft.bundle_include_subs;
        let a_bs = Rc::clone(actions);
        let d_bs = dispatcher.clone();
        SettingRow::new(tr.text("widget.hyperliquid_wallet.manage.bundle_include_subs"))
            .mount_with(ctx, ed, |c2, slot| {
                Switch::new(cur_subs)
                    .size(ControlSize::Xs)
                    .mount_with(c2, slot, move || {
                        push_action(&a_bs, &d_bs, ViewAction::BundleDraftIncludeSubs(!cur_subs));
                    });
            });

        mount_text_plain(
            ctx,
            ed,
            tr.text("widget.hyperliquid_wallet.manage.bundle_members_label"),
            TextRole::Meta,
            p.text_muted,
        );
        for w in &book.wallets {
            let checked = draft.bundle_members.contains(&w.address);
            let addr = w.address;
            let a_m = Rc::clone(actions);
            let d_m = dispatcher.clone();
            Checkbox::new(
                w.display_name(),
                if checked {
                    CheckState::Checked
                } else {
                    CheckState::Unchecked
                },
            )
            .size(ControlSize::Xs)
            .mount_with(ctx, ed, move || {
                push_action(&a_m, &d_m, ViewAction::BundleDraftToggleMember(addr));
            });
        }
    }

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

    for b in book.sorted_bundles_for_sidebar() {
        let row = ctx.mount_surface(
            parent,
            SurfaceRole::SectionCard,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .justify_between()
                .padding(LogicalEdges::xy(sp.sm, sp.xs))
                .gap(sp.xs, px(0.0)),
        );
        let bid_pin = b.id.clone();
        let a_p = Rc::clone(actions);
        let d_p = dispatcher.clone();
        Button::icon(
            if b.pinned {
                IconName::PinFill
            } else {
                IconName::Pin
            },
            "Pin",
        )
        .tone(ButtonTone::Ghost)
        .size(ControlSize::Xs)
        .active(b.pinned)
        .mount_with(ctx, row, move || {
            push_action(&a_p, &d_p, ViewAction::TogglePinBundle(bid_pin.clone()));
        });

        let info = mount_box_plain(
            ctx,
            row,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .min_width(px(0.0)),
        );
        mount_text_plain(
            ctx,
            info,
            b.name.clone(),
            TextRole::ControlLabel,
            p.text_primary,
        );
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
        mount_text_plain(ctx, info, cnt_txt, TextRole::Meta, p.text_muted);

        let bid_ed = b.id.clone();
        let a_ed = Rc::clone(actions);
        let d_ed = dispatcher.clone();
        Button::icon(IconName::PencilSimpleLine, "Edit")
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Xs)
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
        Button::icon(IconName::Trash, "Delete")
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Xs)
            .mount_with(ctx, row, move || {
                push_action(
                    &a_del,
                    &d_del,
                    ViewAction::RequestDeleteBundle(bid_del.clone()),
                );
            });
    }
}

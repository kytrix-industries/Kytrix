use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
};

use i18n::t;
use kytrix_model::domains::{WalletChain, WalletSelection};
use smol_str::{SmolStr, format_smolstr};
use ui::{
    controls::{
        button::{Button, ButtonHandle, ButtonTone},
        feedback::{AlertBanner, AlertBannerHandle, AlertTone, Badge, BadgeHandle, BadgeTone},
        input::{TextInput, TextInputHandle},
        overlay::{ModalHandle, ModalPreset, ModalShell},
        scrollbar::{OverlayScrollbar, OverlayScrollbarHandle},
    },
    event::PointerButton,
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::{context::UiContext, icon::IconName},
    math::{LogicalEdges, clamp_f32, px},
    runtime::types::Dispatcher,
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextContent, TextOverflow, TextWrap},
    theme::{ControlSize, SurfaceRole, TextRole, Theme},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::{
    address::{WalletKey, detect_chain_hint, format_short_address},
    config::{EthExplorer, SolExplorer},
    explorer::{address_url, token_explorer_label_key},
    service::BatchAddTally,
};

const DIALOG_WIDTH_MAX_PX: f32 = 580.0;
const DIALOG_ROW_HEIGHT_PX: f32 = 32.0;
const LIST_VIEWPORT_HEIGHT_PX: f32 = 224.0;
const RETAINED_ROW_SLOTS: usize = 7;

#[derive(Clone, Debug)]
pub enum DialogAction {
    Close,
    Refresh,
    DraftChanged(SmolStr),
    SubmitBatchAdd,
    StartEditAlias(WalletKey),
    AliasDraftChanged(SmolStr),
    SaveAlias,
    CancelAlias,
    CopyAddress(SmolStr),
    OpenAddressExplorer(WalletKey),
    DeleteAddress(WalletKey),
    ScrollListDelta(f32),
    SetListScrollOffset(usize),
}

#[derive(Clone, Debug)]
pub struct DialogRowEntry {
    pub key: WalletKey,
    pub alias: Option<SmolStr>,
}

pub struct DialogSyncInput<'a> {
    pub signed_in: bool,
    pub eth_selections: Option<&'a [WalletSelection]>,
    pub sol_selections: Option<&'a [WalletSelection]>,
    pub eth_limit: Option<u32>,
    pub sol_limit: Option<u32>,
    pub fetching: bool,
    pub mutating: bool,
    pub aliases: &'a BTreeMap<WalletKey, SmolStr>,
    pub eth_explorer: EthExplorer,
    pub sol_explorer: SolExplorer,
    pub tally: Option<&'a BatchAddTally>,
    pub notice_override: Option<(AlertTone, SmolStr, Option<SmolStr>)>,
    pub lang: &'a LanguageState,
    pub dispatcher: &'a Dispatcher,
}

struct RetainedRowSlot {
    root: NodeId,
    chain_badge: BadgeHandle,
    title_node: NodeId,
    copy_btn: ButtonHandle,
    open_btn: ButtonHandle,
    alias_btn: ButtonHandle,
    delete_btn: ButtonHandle,
    bound_key: Rc<RefCell<Option<WalletKey>>>,
    visible: bool,
    last_chain: Option<WalletChain>,
    last_explorer_key: Option<&'static str>,
    last_title: SmolStr,
    last_delete_disabled: bool,
    a11y_open_dirty: bool,
    a11y_row_dirty: bool,
}

struct MountedDialog {
    handle: ModalHandle,
    eth_quota_badge: BadgeHandle,
    sol_quota_badge: BadgeHandle,
    refresh_btn: ButtonHandle,
    address_input: TextInputHandle,
    chain_hint_badge: BadgeHandle,
    add_btn: ButtonHandle,
    notice_wrap: NodeId,
    notice_banner: AlertBannerHandle,
    alias_wrap: NodeId,
    alias_target_label: NodeId,
    alias_input: TextInputHandle,
    alias_save_btn: ButtonHandle,
    empty_label: NodeId,
    scrollbar: OverlayScrollbarHandle,
    row_slots: Vec<RetainedRowSlot>,
    ignore_dismiss: Rc<Cell<bool>>,
    dismissed: Rc<Cell<bool>>,
}

pub struct ManageWalletsDialog {
    draft_input: SmolStr,
    last_hint_draft: SmolStr,
    cached_chain_hint: Option<WalletChain>,
    last_rendered_hint: Option<Option<WalletChain>>,
    editing_alias_key: Option<WalletKey>,
    draft_alias: SmolStr,
    scroll_offset: usize,
    rows_cache: Vec<DialogRowEntry>,
    mounted: Option<MountedDialog>,
    actions: Rc<RefCell<Vec<DialogAction>>>,
    shell_dirty: bool,
}

impl Default for ManageWalletsDialog {
    fn default() -> Self {
        Self::new()
    }
}

impl ManageWalletsDialog {
    pub fn new() -> Self {
        Self {
            draft_input: SmolStr::new_static(""),
            last_hint_draft: SmolStr::new_static(""),
            cached_chain_hint: None,
            last_rendered_hint: None,
            editing_alias_key: None,
            draft_alias: SmolStr::new_static(""),
            scroll_offset: 0,
            rows_cache: Vec::new(),
            mounted: None,
            actions: Rc::new(RefCell::new(Vec::with_capacity(16))),
            shell_dirty: true,
        }
    }

    pub fn set_draft_input(&mut self, value: SmolStr) {
        self.draft_input = value;
    }

    pub fn draft_input(&self) -> &str {
        self.draft_input.as_str()
    }

    pub fn clear_draft_input(&mut self, window: &mut ui::app::Window) {
        self.draft_input = SmolStr::new_static("");
        if let Some(m) = self.mounted.as_mut() {
            m.address_input.set_value(window, "", false);
        }
    }

    pub fn start_alias_edit(
        &mut self,
        key: WalletKey,
        existing_alias: Option<SmolStr>,
        window: &mut ui::app::Window,
    ) {
        let val = existing_alias.unwrap_or_default();
        self.editing_alias_key = Some(key);
        self.draft_alias = val.clone();
        if let Some(m) = self.mounted.as_mut() {
            m.alias_input.set_value(window, val.as_str(), false);
            m.alias_input.focus(window);
        }
    }

    pub fn set_draft_alias(&mut self, value: SmolStr) {
        self.draft_alias = value;
    }

    pub fn editing_alias(&self) -> Option<(&WalletKey, &str)> {
        self.editing_alias_key
            .as_ref()
            .map(|k| (k, self.draft_alias.as_str()))
    }

    pub fn cancel_alias_edit(&mut self) {
        self.editing_alias_key = None;
        self.draft_alias = SmolStr::new_static("");
    }

    pub fn scroll_by_delta(&mut self, delta_y: f32) {
        if !delta_y.is_finite() || self.rows_cache.is_empty() {
            return;
        }
        let step = if delta_y > 0.0 {
            -1isize
        } else if delta_y < 0.0 {
            1isize
        } else {
            0
        };
        let max_off = self.rows_cache.len().saturating_sub(RETAINED_ROW_SLOTS);
        self.scroll_offset = if step < 0 {
            self.scroll_offset.saturating_sub(1)
        } else if step > 0 {
            (self.scroll_offset + 1).min(max_off)
        } else {
            self.scroll_offset.min(max_off)
        };
    }

    pub fn set_scroll_offset(&mut self, next_offset: usize) {
        let max_off = self.rows_cache.len().saturating_sub(RETAINED_ROW_SLOTS);
        self.scroll_offset = next_offset.min(max_off);
    }

    pub fn mark_shell_dirty(&mut self) {
        self.shell_dirty = true;
    }

    pub fn drain_actions(&self, out: &mut Vec<DialogAction>) {
        out.extend(self.actions.borrow_mut().drain(..));
    }

    pub fn is_open(&self) -> bool {
        self.mounted.is_some()
    }

    pub fn modal_root(&self) -> Option<NodeId> {
        self.mounted.as_ref().map(|m| m.handle.scrim())
    }

    pub fn address_input_node(&self) -> Option<NodeId> {
        self.mounted.as_ref().map(|m| m.address_input.text_node())
    }

    pub fn add_btn_node(&self) -> Option<NodeId> {
        self.mounted.as_ref().map(|m| m.add_btn.root())
    }

    pub fn chain_hint_badge_node(&self) -> Option<NodeId> {
        self.mounted.as_ref().map(|m| m.chain_hint_badge.root())
    }

    pub fn alias_input_node(&self) -> Option<NodeId> {
        self.mounted.as_ref().map(|m| m.alias_input.text_node())
    }

    pub fn alias_save_btn_node(&self) -> Option<NodeId> {
        self.mounted.as_ref().map(|m| m.alias_save_btn.root())
    }

    pub fn row_nodes(&self) -> Vec<NodeId> {
        self.mounted
            .as_ref()
            .map(|m| m.row_slots.iter().map(|r| r.root).collect())
            .unwrap_or_default()
    }

    pub fn first_row_action_nodes(&self) -> Option<(NodeId, NodeId, NodeId, NodeId)> {
        self.mounted.as_ref().and_then(|m| {
            m.row_slots.first().map(|r| {
                (
                    r.copy_btn.root(),
                    r.open_btn.root(),
                    r.alias_btn.root(),
                    r.delete_btn.root(),
                )
            })
        })
    }

    pub fn is_externally_dismissed(&self, ctx: &UiContext<'_>) -> bool {
        let Some(mounted) = self.mounted.as_ref() else {
            return false;
        };
        mounted.dismissed.get()
            || !ctx.window.has_open_popups()
            || !ctx.window.is_alive(mounted.handle.scrim())
    }

    pub fn close(&mut self, ctx: &mut UiContext<'_>) {
        let Some(mounted) = self.mounted.take() else {
            return;
        };
        mounted.ignore_dismiss.set(true);
        ctx.window.close_overlay_immediately(mounted.handle.id());
        ctx.window.mark_scene_dirty();
    }

    pub fn sync_draft_only(
        &mut self,
        ctx: &mut UiContext<'_>,
        signed_in: bool,
        mutating: bool,
        lang: &LanguageState,
    ) {
        if self.mounted.is_none() || self.shell_dirty {
            return;
        }
        let hint = self.resolve_chain_hint();
        let Some(mounted) = self.mounted.as_mut() else {
            return;
        };
        let theme = ctx.theme.clone();
        let can_add = signed_in && !mutating && !self.draft_input.trim().is_empty();
        let _ = mounted.add_btn.set_disabled(ctx.window, !can_add, &theme);
        let _ = mounted
            .address_input
            .set_disabled(ctx.window, !signed_in || mutating, &theme);
        if self.last_rendered_hint != Some(hint) {
            self.last_rendered_hint = Some(hint);
            apply_chain_hint_badge(
                ctx.window,
                &theme,
                lang,
                &mut mounted.chain_hint_badge,
                hint,
            );
        }
    }

    fn resolve_chain_hint(&mut self) -> Option<WalletChain> {
        if self.last_hint_draft != self.draft_input {
            self.last_hint_draft = self.draft_input.clone();
            self.cached_chain_hint = detect_chain_hint(self.draft_input.as_str());
        }
        self.cached_chain_hint
    }

    pub fn sync_ui(&mut self, ctx: &mut UiContext<'_>, input: &DialogSyncInput<'_>) {
        if self.mounted.is_none() || self.shell_dirty {
            self.mount_modal(ctx, input);
            self.last_rendered_hint = None;
        }

        self.rebuild_rows_cache(input);
        let max_off = self.rows_cache.len().saturating_sub(RETAINED_ROW_SLOTS);
        if self.scroll_offset > max_off {
            self.scroll_offset = max_off;
        }

        let hint = self.resolve_chain_hint();
        let Some(mounted) = self.mounted.as_mut() else {
            return;
        };
        let theme = ctx.theme.clone();
        let lang = input.lang;
        let p = theme.palette;

        let eth_count = input.eth_selections.map_or(0, <[WalletSelection]>::len);
        let eth_lim = input.eth_limit.unwrap_or(0) as usize;
        let eth_label = t!(
            lang.translate(),
            "widget.crypto_wallets.quota_eth",
            current = eth_count,
            limit = eth_lim
        );
        let eth_tone = if eth_lim == 0 || eth_count >= eth_lim {
            BadgeTone::Warning
        } else {
            BadgeTone::Neutral
        };
        mounted
            .eth_quota_badge
            .set_content(ctx.window, eth_label, eth_tone, &theme);

        let sol_count = input.sol_selections.map_or(0, <[WalletSelection]>::len);
        let sol_lim = input.sol_limit.unwrap_or(0) as usize;
        let sol_label = t!(
            lang.translate(),
            "widget.crypto_wallets.quota_sol",
            current = sol_count,
            limit = sol_lim
        );
        let sol_tone = if sol_lim == 0 || sol_count >= sol_lim {
            BadgeTone::Warning
        } else {
            BadgeTone::Neutral
        };
        mounted
            .sol_quota_badge
            .set_content(ctx.window, sol_label, sol_tone, &theme);

        let _ = mounted.refresh_btn.set_disabled(
            ctx.window,
            !input.signed_in || input.fetching || input.mutating,
            &theme,
        );

        let can_add = input.signed_in && !input.mutating && !self.draft_input.trim().is_empty();
        let _ = mounted.add_btn.set_disabled(ctx.window, !can_add, &theme);
        let _ = mounted.address_input.set_disabled(
            ctx.window,
            !input.signed_in || input.mutating,
            &theme,
        );

        if self.last_rendered_hint != Some(hint) {
            self.last_rendered_hint = Some(hint);
            apply_chain_hint_badge(
                ctx.window,
                &theme,
                lang,
                &mut mounted.chain_hint_badge,
                hint,
            );
        }

        if let Some((tone, title, detail)) = &input.notice_override {
            let _ = ctx.window.set_layout_style(
                mounted.notice_wrap,
                LayoutStyle::default().width_percent(1.0),
            );
            mounted.notice_banner.set_content(
                ctx.window,
                *tone,
                title.clone(),
                detail.clone(),
                &theme,
            );
        } else if let Some(tally) = input
            .tally
            .filter(|t| !t.active && (t.added + t.skipped + t.invalid + t.failed) > 0)
        {
            let tone = if tally.invalid > 0 || tally.failed > 0 {
                if tally.added > 0 {
                    AlertTone::Warning
                } else {
                    AlertTone::Danger
                }
            } else {
                AlertTone::Success
            };
            let title = t!(
                lang.translate(),
                "widget.crypto_wallets.batch_summary",
                added = tally.added,
                skipped = tally.skipped,
                invalid = tally.invalid + tally.failed
            );
            let detail = tally
                .first_invalid_line
                .map(|line| {
                    t!(
                        lang.translate(),
                        "widget.crypto_wallets.invalid_line",
                        line = line
                    )
                })
                .or_else(|| tally.last_error.clone());
            let _ = ctx.window.set_layout_style(
                mounted.notice_wrap,
                LayoutStyle::default().width_percent(1.0),
            );
            mounted
                .notice_banner
                .set_content(ctx.window, tone, title, detail, &theme);
        } else {
            let _ = ctx
                .window
                .set_layout_style(mounted.notice_wrap, LayoutStyle::default().display_none());
        }

        if let Some(edit_key) = &self.editing_alias_key {
            let _ = ctx.window.set_layout_style(
                mounted.alias_wrap,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .align_center()
                    .gap(theme.spacing.xs, px(0.0))
                    .flex_shrink(0.0),
            );
            let _ = ctx
                .window
                .set_text(mounted.alias_target_label, edit_key.short_address());
        } else {
            let _ = ctx
                .window
                .set_layout_style(mounted.alias_wrap, LayoutStyle::default().display_none());
        }

        if self.rows_cache.is_empty() {
            let empty_msg = if !input.signed_in {
                crate::format::strip_paragraph_markup(
                    lang.text("widget.crypto_wallets.logged_out").as_str(),
                )
            } else if input.fetching {
                lang.text("widget.crypto_wallets.loading_addresses")
            } else {
                crate::format::strip_paragraph_markup(
                    lang.text("widget.crypto_wallets.empty_addresses").as_str(),
                )
            };
            let _ = ctx.window.set_layout_style(
                mounted.empty_label,
                LayoutStyle::default().width_percent(1.0),
            );
            ctx.window.set_text_content_paint_only(
                mounted.empty_label,
                TextContent::styled(empty_msg, theme.text_style(TextRole::Meta, p.text_muted)),
            );
            for slot in &mut mounted.row_slots {
                hide_row_slot(ctx.window, slot);
            }
            mounted.scrollbar.sync(ctx.window, 0.0, 0.0, 0.0);
        } else {
            let _ = ctx
                .window
                .set_layout_style(mounted.empty_label, LayoutStyle::default().display_none());
            let delete_disabled = !input.signed_in || input.fetching || input.mutating;
            for (slot_idx, slot) in mounted.row_slots.iter_mut().enumerate() {
                let row_idx = self.scroll_offset + slot_idx;
                if let Some(entry) = self.rows_cache.get(row_idx) {
                    sync_row_slot(
                        ctx.window,
                        &theme,
                        lang,
                        slot,
                        entry,
                        (delete_disabled, input.eth_explorer, input.sol_explorer),
                    );
                } else {
                    hide_row_slot(ctx.window, slot);
                }
            }
            let total_h = self.rows_cache.len() as f32 * DIALOG_ROW_HEIGHT_PX;
            mounted.scrollbar.sync(
                ctx.window,
                LIST_VIEWPORT_HEIGHT_PX,
                total_h,
                self.scroll_offset as f32 * DIALOG_ROW_HEIGHT_PX,
            );
        }
    }

    fn rebuild_rows_cache(&mut self, input: &DialogSyncInput<'_>) {
        self.rows_cache.clear();
        if let Some(eth) = input.eth_selections {
            for sel in eth {
                let key = WalletKey::new(WalletChain::Ethereum, sel.address.to_smol_str());
                let alias = input.aliases.get(&key).cloned();
                self.rows_cache.push(DialogRowEntry { key, alias });
            }
        }
        if let Some(sol) = input.sol_selections {
            for sel in sol {
                let key = WalletKey::new(WalletChain::Solana, sel.address.to_smol_str());
                let alias = input.aliases.get(&key).cloned();
                self.rows_cache.push(DialogRowEntry { key, alias });
            }
        }
    }

    fn mount_modal(&mut self, ctx: &mut UiContext<'_>, input: &DialogSyncInput<'_>) {
        self.close(ctx);
        let vp_w = ctx.window.viewport().width.value().max(360.0);
        let dialog_w = clamp_f32(vp_w - 40.0, 340.0, DIALOG_WIDTH_MAX_PX);

        let ignore_dismiss = Rc::new(Cell::new(false));
        let dismiss_flag = Rc::clone(&ignore_dismiss);
        let dismissed = Rc::new(Cell::new(false));
        let dismissed_flag = Rc::clone(&dismissed);
        let dismiss_actions = Rc::clone(&self.actions);
        let dismiss_wake = input.dispatcher.clone();

        let lang = input.lang;
        let handle = ModalShell::new(lang.text("widget.crypto_wallets.dialog_title"))
            .preset(ModalPreset::Form)
            .width(px(dialog_w))
            .show_footer(true)
            .dismissible(true)
            .mount(
                ctx,
                Some(Box::new(move |_, _| {
                    dismissed_flag.set(true);
                    if !dismiss_flag.get() {
                        dismiss_actions.borrow_mut().push(DialogAction::Close);
                        dismiss_wake.wake();
                    }
                })),
            );

        if let Some(footer) = handle.footer() {
            let pid = handle.id();
            let close_flag = Rc::new(Cell::new(false));
            let cf = Rc::clone(&close_flag);
            let close_btn = Button::new(lang.text("common.close"))
                .tone(ButtonTone::Default)
                .size(ControlSize::Sm)
                .mount_with(ctx, footer, move || cf.set(true));
            ctx.window
                .on_event(close_btn.root(), EventPhase::Target, move |_, win| {
                    if close_flag.replace(false) {
                        win.dismiss_overlay(pid);
                    }
                    Propagation::Continue
                });
        }

        let body_slot = handle.body();
        let theme = ctx.theme.clone();
        let sp = theme.spacing;
        let p = theme.palette;

        let container = ctx.mount_box(
            body_slot,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .gap(px(0.0), sp.sm)
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let quota_row = ctx.mount_box(
            container,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .justify_between()
                .gap(sp.xs, px(0.0)),
            VisualStyle::default(),
        );
        let badges_group = ctx.mount_box(
            quota_row,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(sp.xs, px(0.0))
                .flex_grow(1.0),
            VisualStyle::default(),
        );
        let eth_quota_badge = Badge::new("ETH: 0/0")
            .tone(BadgeTone::Neutral)
            .mount(ctx, badges_group);
        let sol_quota_badge = Badge::new("SOL: 0/0")
            .tone(BadgeTone::Neutral)
            .mount(ctx, badges_group);

        let q_ref = Rc::clone(&self.actions);
        let w_ref = input.dispatcher.clone();
        let refresh_btn = Button::icon(
            IconName::Refresh,
            lang.text("widget.crypto_wallets.manage_wallets"),
        )
        .tone(ButtonTone::Ghost)
        .size(ControlSize::Xs)
        .mount_with(ctx, quota_row, move || {
            q_ref.borrow_mut().push(DialogAction::Refresh);
            w_ref.wake();
        });

        let input_row = ctx.mount_box(
            container,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .gap(sp.xs, px(0.0))
                .min_width(px(0.0)),
            VisualStyle::default(),
        );
        let input_wrap = ctx.mount_box(
            input_row,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .min_width(px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let q_chg = Rc::clone(&self.actions);
        let w_chg = input.dispatcher.clone();
        let q_sub = Rc::clone(&self.actions);
        let w_sub = input.dispatcher.clone();
        let address_input = TextInput::new(self.draft_input.clone())
            .placeholder(lang.text("widget.crypto_wallets.paste_placeholder"))
            .size(ControlSize::Sm)
            .focused(true)
            .mount_with(
                ctx,
                input_wrap,
                move |next| {
                    q_chg.borrow_mut().push(DialogAction::DraftChanged(next));
                    w_chg.wake();
                },
                move |_| {
                    q_sub.borrow_mut().push(DialogAction::SubmitBatchAdd);
                    w_sub.wake();
                },
            );

        let chain_hint_badge = Badge::new("ETH")
            .tone(BadgeTone::Info)
            .mount(ctx, input_row);
        let _ = ctx.window.set_layout_style(
            chain_hint_badge.root(),
            LayoutStyle::default().display_none(),
        );

        let q_add = Rc::clone(&self.actions);
        let w_add = input.dispatcher.clone();
        let add_btn = Button::new(lang.text("widget.crypto_wallets.add_addresses"))
            .tone(ButtonTone::Primary)
            .size(ControlSize::Sm)
            .leading_icon(IconName::Plus)
            .mount_with(ctx, input_row, move || {
                q_add.borrow_mut().push(DialogAction::SubmitBatchAdd);
                w_add.wake();
            });

        let notice_wrap = ctx.mount_box(
            container,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let notice_banner = AlertBanner::new("", AlertTone::Info).mount(ctx, notice_wrap);

        let alias_wrap = ctx.mount_box(
            container,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let alias_target_label = ctx.mount_text_styled(
            alias_wrap,
            SmolStr::new_static(""),
            theme.text_style(TextRole::Code, p.text_secondary),
            LayoutStyle::default().flex_shrink(0.0),
        );
        let alias_input_box = ctx.mount_box(
            alias_wrap,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .min_width(px(0.0)),
            VisualStyle::default(),
        );
        let q_achg = Rc::clone(&self.actions);
        let w_achg = input.dispatcher.clone();
        let q_asub = Rc::clone(&self.actions);
        let w_asub = input.dispatcher.clone();
        let alias_input = TextInput::new("")
            .placeholder(lang.text("widget.crypto_wallets.alias_placeholder"))
            .size(ControlSize::Xs)
            .mount_with(
                ctx,
                alias_input_box,
                move |next| {
                    q_achg
                        .borrow_mut()
                        .push(DialogAction::AliasDraftChanged(next));
                    w_achg.wake();
                },
                move |_| {
                    q_asub.borrow_mut().push(DialogAction::SaveAlias);
                    w_asub.wake();
                },
            );
        let q_save = Rc::clone(&self.actions);
        let w_save = input.dispatcher.clone();
        let alias_save_btn = Button::new(lang.text("widget.crypto_wallets.alias_save"))
            .tone(ButtonTone::Primary)
            .size(ControlSize::Xs)
            .mount_with(ctx, alias_wrap, move || {
                q_save.borrow_mut().push(DialogAction::SaveAlias);
                w_save.wake();
            });
        let q_cancel = Rc::clone(&self.actions);
        let w_cancel = input.dispatcher.clone();
        let alias_cancel_btn = Button::icon(IconName::Close, lang.text("common.close"))
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Xs)
            .mount_with(ctx, alias_wrap, move || {
                q_cancel.borrow_mut().push(DialogAction::CancelAlias);
                w_cancel.wake();
            });

        let list_vp = ctx.mount_surface(
            container,
            SurfaceRole::SectionCard,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .height(px(LIST_VIEWPORT_HEIGHT_PX))
                .padding(LogicalEdges::all(px(4.0)))
                .relative()
                .overflow_hidden(),
        );

        let empty_label = ctx.mount_text_styled(
            list_vp,
            SmolStr::new_static(""),
            theme.text_style(TextRole::Meta, p.text_muted),
            LayoutStyle::default().width_percent(1.0),
        );

        let mut row_slots = Vec::with_capacity(RETAINED_ROW_SLOTS);
        for _ in 0..RETAINED_ROW_SLOTS {
            row_slots.push(mount_retained_row(
                ctx,
                list_vp,
                lang,
                Rc::clone(&self.actions),
                input.dispatcher.clone(),
            ));
        }

        let q_wheel = Rc::clone(&self.actions);
        let w_wheel = input.dispatcher.clone();
        ctx.window
            .on_event(list_vp, EventPhase::Bubble, move |ev, _| {
                if let RoutedEvent::Scroll { delta_y, .. } = ev.event
                    && delta_y.is_finite()
                    && delta_y != 0.0
                {
                    q_wheel
                        .borrow_mut()
                        .push(DialogAction::ScrollListDelta(delta_y));
                    w_wheel.wake();
                    return Propagation::Stop;
                }
                Propagation::Continue
            });

        let q_sb = Rc::clone(&self.actions);
        let w_sb = input.dispatcher.clone();
        let scrollbar = OverlayScrollbar::vertical().mount(ctx, list_vp, move |next_y| {
            let idx = (next_y / DIALOG_ROW_HEIGHT_PX).round().max(0.0) as usize;
            q_sb.borrow_mut()
                .push(DialogAction::SetListScrollOffset(idx));
            w_sb.wake();
        });

        let _ = address_url;

        let _ = (alias_cancel_btn, list_vp);
        self.mounted = Some(MountedDialog {
            handle,
            eth_quota_badge,
            sol_quota_badge,
            refresh_btn,
            address_input,
            chain_hint_badge,
            add_btn,
            notice_wrap,
            notice_banner,
            alias_wrap,
            alias_target_label,
            alias_input,
            alias_save_btn,
            empty_label,
            scrollbar,
            row_slots,
            ignore_dismiss,
            dismissed,
        });
        self.shell_dirty = false;
    }
}

fn mount_retained_row(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    lang: &LanguageState,
    actions: Rc<RefCell<Vec<DialogAction>>>,
    dispatcher: Dispatcher,
) -> RetainedRowSlot {
    let sp = ctx.theme.spacing;
    let p = ctx.theme.palette;
    let root = ctx.mount_surface(
        parent,
        SurfaceRole::FlatRow,
        LayoutStyle::default().display_none(),
    );
    let chain_badge = Badge::new("ETH").tone(BadgeTone::Info).mount(ctx, root);

    let mut ts = ctx.theme.text_style(TextRole::Code, p.text_primary);
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    let title_node = ctx.mount_text_styled(
        root,
        SmolStr::new_static(""),
        ts,
        LayoutStyle::default()
            .flex_grow(1.0)
            .flex_basis(px(0.0))
            .min_width(px(0.0))
            .overflow_hidden(),
    );

    let btns = ctx.mount_box(
        root,
        LayoutStyle::default()
            .row()
            .align_center()
            .gap(sp.xxs, px(0.0))
            .flex_shrink(0.0),
        VisualStyle::default(),
    );

    let bound_key: Rc<RefCell<Option<WalletKey>>> = Rc::new(RefCell::new(None));

    let k_copy = Rc::clone(&bound_key);
    let q_copy = Rc::clone(&actions);
    let w_copy = dispatcher.clone();
    let copy_btn = Button::icon(
        IconName::Copy,
        lang.text("window.account.copy_wallet_address"),
    )
    .tone(ButtonTone::Ghost)
    .size(ControlSize::Xs)
    .mount_with(ctx, btns, move || {
        if let Some(key) = k_copy.borrow().as_ref() {
            q_copy
                .borrow_mut()
                .push(DialogAction::CopyAddress(key.address.clone()));
            w_copy.wake();
        }
    });

    let k_open = Rc::clone(&bound_key);
    let q_open = Rc::clone(&actions);
    let w_open = dispatcher.clone();
    let open_btn = Button::icon(
        IconName::ExternalLink,
        lang.text("widget.crypto_wallets.explorer_etherscan"),
    )
    .tone(ButtonTone::Ghost)
    .size(ControlSize::Xs)
    .mount_with(ctx, btns, move || {
        if let Some(key) = k_open.borrow().as_ref() {
            q_open
                .borrow_mut()
                .push(DialogAction::OpenAddressExplorer(key.clone()));
            w_open.wake();
        }
    });

    let k_alias = Rc::clone(&bound_key);
    let q_alias = Rc::clone(&actions);
    let w_alias = dispatcher.clone();
    let alias_btn = Button::icon(
        IconName::PencilSimpleLine,
        lang.text("widget.crypto_wallets.ctx_set_alias"),
    )
    .tone(ButtonTone::Ghost)
    .size(ControlSize::Xs)
    .mount_with(ctx, btns, move || {
        if let Some(key) = k_alias.borrow().as_ref() {
            q_alias
                .borrow_mut()
                .push(DialogAction::StartEditAlias(key.clone()));
            w_alias.wake();
        }
    });

    let k_del = Rc::clone(&bound_key);
    let q_del = actions;
    let w_del = dispatcher;
    let delete_btn = Button::icon(
        IconName::Trash,
        lang.text("widget.crypto_wallets.delete_address"),
    )
    .tone(ButtonTone::Danger)
    .size(ControlSize::Xs)
    .mount_with(ctx, btns, move || {
        if let Some(key) = k_del.borrow().as_ref() {
            q_del
                .borrow_mut()
                .push(DialogAction::DeleteAddress(key.clone()));
            w_del.wake();
        }
    });

    let _ = PointerButton::Primary;

    RetainedRowSlot {
        root,
        chain_badge,
        title_node,
        copy_btn,
        open_btn,
        alias_btn,
        delete_btn,
        bound_key,
        visible: false,
        last_chain: None,
        last_explorer_key: None,
        last_title: SmolStr::new_static(""),
        last_delete_disabled: false,
        a11y_open_dirty: true,
        a11y_row_dirty: true,
    }
}

fn apply_chain_hint_badge(
    window: &mut ui::app::Window,
    theme: &Theme,
    lang: &LanguageState,
    badge: &mut BadgeHandle,
    hint: Option<WalletChain>,
) {
    match hint {
        Some(WalletChain::Ethereum) => {
            let _ = window.set_layout_style(badge.root(), LayoutStyle::default().flex_shrink(0.0));
            badge.set_content(
                window,
                lang.text("widget.crypto_wallets.detected_eth"),
                BadgeTone::Info,
                theme,
            );
        }
        Some(WalletChain::Solana) => {
            let _ = window.set_layout_style(badge.root(), LayoutStyle::default().flex_shrink(0.0));
            badge.set_content(
                window,
                lang.text("widget.crypto_wallets.detected_sol"),
                BadgeTone::Accent,
                theme,
            );
        }
        None => {
            let _ = window.set_layout_style(badge.root(), LayoutStyle::default().display_none());
        }
    }
}

fn row_visible_layout(theme: &Theme) -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .height(px(DIALOG_ROW_HEIGHT_PX))
        .padding(LogicalEdges::xy(theme.spacing.xs, px(0.0)))
        .align_center()
        .gap(theme.spacing.xs, px(0.0))
        .flex_shrink(0.0)
        .overflow_hidden()
}

fn hide_row_slot(window: &mut ui::app::Window, slot: &mut RetainedRowSlot) {
    if slot.visible {
        slot.visible = false;
        *slot.bound_key.borrow_mut() = None;
        let _ = window.set_layout_style(slot.root, LayoutStyle::default().display_none());
        window.set_a11y_hidden(slot.root, true);
    }
}

fn sync_row_slot(
    window: &mut ui::app::Window,
    theme: &Theme,
    lang: &LanguageState,
    slot: &mut RetainedRowSlot,
    entry: &DialogRowEntry,
    (delete_disabled, eth_explorer, sol_explorer): (bool, EthExplorer, SolExplorer),
) {
    let a11y_active = window.is_a11y_active();
    if !slot.visible {
        slot.visible = true;
        let _ = window.set_layout_style(slot.root, row_visible_layout(theme));
        window.set_a11y_hidden(slot.root, false);
    }
    let key_changed = slot.bound_key.borrow().as_ref() != Some(&entry.key);
    if key_changed {
        *slot.bound_key.borrow_mut() = Some(entry.key.clone());
    }

    let exp_key = token_explorer_label_key(eth_explorer, sol_explorer, entry.key.chain);
    let exp_changed = slot.last_explorer_key != Some(exp_key);
    if exp_changed || (a11y_active && slot.a11y_open_dirty) {
        let exp_name = lang.text(exp_key);
        if exp_changed {
            slot.last_explorer_key = Some(exp_key);
            window.set_tooltip(slot.open_btn.root(), Some(exp_name.clone()));
        }
        if a11y_active {
            window.set_a11y(
                slot.open_btn.root(),
                accesskit::Role::Button,
                exp_name,
                None,
            );
            slot.a11y_open_dirty = false;
        } else {
            slot.a11y_open_dirty = true;
        }
    }

    if slot.last_chain != Some(entry.key.chain) {
        slot.last_chain = Some(entry.key.chain);
        let (lbl, tone) = match entry.key.chain {
            WalletChain::Ethereum => (
                lang.text("widget.crypto_wallets.chain_eth"),
                BadgeTone::Info,
            ),
            WalletChain::Solana => (
                lang.text("widget.crypto_wallets.chain_sol"),
                BadgeTone::Accent,
            ),
        };
        slot.chain_badge.set_content(window, lbl, tone, theme);
    }

    let title = match &entry.alias {
        Some(alias) if !alias.is_empty() => format_smolstr!(
            "{alias} ({})",
            format_short_address(entry.key.address.as_str())
        ),
        _ => entry.key.address.clone(),
    };
    let title_changed = slot.last_title != title;
    if title_changed {
        slot.last_title = title.clone();
        let mut ts = theme.text_style(TextRole::Code, theme.palette.text_primary);
        ts.wrap = TextWrap::NoWrap;
        ts.overflow = TextOverflow::Ellipsis;
        ts.max_lines = Some(1);
        window.set_text_content_paint_only(slot.title_node, TextContent::styled(title.clone(), ts));
        if a11y_active {
            window.set_a11y(slot.root, accesskit::Role::ListItem, title, None);
            slot.a11y_row_dirty = false;
        } else {
            slot.a11y_row_dirty = true;
        }
    } else if a11y_active && slot.a11y_row_dirty {
        window.set_a11y(
            slot.root,
            accesskit::Role::ListItem,
            slot.last_title.clone(),
            None,
        );
        slot.a11y_row_dirty = false;
    }
    if slot.last_delete_disabled != delete_disabled {
        slot.last_delete_disabled = delete_disabled;
        let _ = slot.delete_btn.set_disabled(window, delete_disabled, theme);
    }
}

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use data_core::address::EvmAddress;
use i18n::t;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    animation::PropertyKind,
    controls::{
        button::{Button, ButtonTone, IconButton},
        feedback::{AlertBanner, AlertTone, Badge, BadgeTone},
        forms::{SectionCard, SettingRow},
        input::{NumberInput, TextInput, TextInputHandle},
        overlay::{ModalHandle, ModalPreset, ModalShell, Popover, PopoverHandle},
        scrollbar::{OverlayScrollbar, OverlayScrollbarHandle},
        toggle::{CheckState, Checkbox, Switch},
    },
    event::PointerButton,
    interaction::{EventPhase, PopupAlign, PopupSide, Propagation, RoutedEvent},
    kit::{context::UiContext, icon::IconName, surface::EmptyState},
    math::{LogicalEdges, px},
    runtime::types::Dispatcher,
    style::{Cursor, VisualStyle},
    theme::{ControlSize, SurfaceRole, TextRole},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::{
    config::{
        AlertConfig, HyperliquidWalletConfig, MAX_WALLET_ADDRESSES, WALLET_COLOR_COUNT,
        WalletEntry, clamp_color_index, next_color_index,
    },
    format::format_truncated_address,
    view::types::{ViewAction, bg_vis, col_g, col_w, ls, row_c, row_w, single_line_ts},
};

const WALLET_ROW_H_PX: f32 = 28.0;
const LIST_VIEWPORT_H_PX: f32 = 284.0;

pub type ViewActionQueue = Rc<RefCell<Vec<ViewAction>>>;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WalletDraft {
    pub editing: Option<EvmAddress>,
    pub address: SmolStr,
    pub alias: SmolStr,
    pub note: SmolStr,
    pub tags_csv: SmolStr,
    pub color_index: u8,
    pub alerts_enabled: bool,
}

impl WalletDraft {
    pub fn new_for_config(config: &HyperliquidWalletConfig) -> Self {
        Self {
            editing: None,
            address: SmolStr::new_static(""),
            alias: SmolStr::new_static(""),
            note: SmolStr::new_static(""),
            tags_csv: SmolStr::new_static(""),
            color_index: next_color_index(&config.wallets),
            alerts_enabled: true,
        }
    }

    pub fn from_entry(entry: &WalletEntry) -> Self {
        let mut tags = String::new();
        for (idx, tag) in entry.tags.iter().enumerate() {
            if idx > 0 {
                tags.push_str(", ");
            }
            tags.push_str(tag.as_str());
        }
        Self {
            editing: Some(entry.address),
            address: entry.address.to_hex(),
            alias: entry.alias.clone(),
            note: entry.note.clone(),
            tags_csv: SmolStr::new(tags),
            color_index: clamp_color_index(entry.color_index),
            alerts_enabled: entry.alerts_enabled,
        }
    }
}

struct MountedWalletModal {
    handle: ModalHandle,
    address_input: Option<TextInputHandle>,
    list_viewport: Option<NodeId>,
    list_layer: Option<NodeId>,
    scrollbar: Option<OverlayScrollbarHandle>,
    ignore_dismiss: Rc<Cell<bool>>,
    dismissed: Rc<Cell<bool>>,
}

pub struct ManageWalletsDialog {
    draft: Rc<RefCell<WalletDraft>>,
    notice: Option<SmolStr>,
    list_scroll_y: f32,
    mounted: Option<MountedWalletModal>,
    shell_dirty: bool,
    body_dirty: bool,
    scroll_dirty: bool,
}

impl Default for ManageWalletsDialog {
    fn default() -> Self {
        Self::new(WalletDraft::default())
    }
}

impl ManageWalletsDialog {
    pub fn new(draft: WalletDraft) -> Self {
        Self {
            draft: Rc::new(RefCell::new(draft)),
            notice: None,
            list_scroll_y: 0.0,
            mounted: None,
            shell_dirty: true,
            body_dirty: true,
            scroll_dirty: false,
        }
    }

    pub fn set_draft(&mut self, draft: WalletDraft) {
        *self.draft.borrow_mut() = draft;
        self.notice = None;
        self.body_dirty = true;
    }

    pub fn set_notice(&mut self, notice: Option<SmolStr>) {
        if self.notice != notice {
            self.notice = notice;
            self.body_dirty = true;
        }
    }

    pub fn mark_body_dirty(&mut self) {
        self.body_dirty = true;
    }

    pub fn mark_shell_dirty(&mut self) {
        self.shell_dirty = true;
        self.body_dirty = true;
    }

    pub fn scroll_list(&mut self, delta_y: f32, total_items: usize) {
        if delta_y.is_finite() {
            let max_scroll = (total_items as f32 * WALLET_ROW_H_PX - LIST_VIEWPORT_H_PX).max(0.0);
            self.list_scroll_y = (self.list_scroll_y + delta_y).clamp(0.0, max_scroll);
            self.scroll_dirty = true;
        }
    }

    pub fn set_scroll_y(&mut self, next_y: f32, total_items: usize) {
        if next_y.is_finite() {
            let max_scroll = (total_items as f32 * WALLET_ROW_H_PX - LIST_VIEWPORT_H_PX).max(0.0);
            self.list_scroll_y = next_y.clamp(0.0, max_scroll);
            self.scroll_dirty = true;
        }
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

    pub fn sync_ui(
        &mut self,
        ctx: &mut UiContext<'_>,
        config: &HyperliquidWalletConfig,
        actions: &ViewActionQueue,
        dispatcher: &Dispatcher,
        lang: &LanguageState,
    ) {
        let needs_shell = self.mounted.is_none() || self.shell_dirty;
        let mut restore_focus = self
            .mounted
            .as_ref()
            .and_then(|m| m.address_input.as_ref())
            .is_some_and(|inp| ctx.window.focused_node() == Some(inp.text_node()));

        if needs_shell {
            self.close(ctx);
            let vp = ctx.window.viewport();
            let dialog_w = (vp.width.value() - 32.0).clamp(520.0, 620.0);

            let ignore_dismiss = Rc::new(Cell::new(false));
            let dismiss_flag = Rc::clone(&ignore_dismiss);
            let dismissed = Rc::new(Cell::new(false));
            let dismissed_flag = Rc::clone(&dismissed);
            let dismiss_actions = Rc::clone(actions);
            let dismiss_wake = dispatcher.clone();

            let handle = ModalShell::new(lang.text("widget.hyperliquid_wallet.manage_wallets"))
                .preset(ModalPreset::Form)
                .width(px(dialog_w))
                .show_footer(true)
                .dismissible(true)
                .mount(
                    ctx,
                    Some(Box::new(move |_, _| {
                        dismissed_flag.set(true);
                        if !dismiss_flag.get() {
                            dismiss_actions
                                .borrow_mut()
                                .push(ViewAction::CloseManageWallets);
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

            self.mounted = Some(MountedWalletModal {
                handle,
                address_input: None,
                list_viewport: None,
                list_layer: None,
                scrollbar: None,
                ignore_dismiss,
                dismissed,
            });
            self.shell_dirty = false;
            self.body_dirty = true;
        }

        if self.body_dirty {
            if !needs_shell {
                restore_focus = self
                    .mounted
                    .as_ref()
                    .and_then(|m| m.address_input.as_ref())
                    .is_some_and(|inp| ctx.window.focused_node() == Some(inp.text_node()));
            }
            let Some(body_slot) = self.mounted.as_ref().map(|m| m.handle.body()) else {
                return;
            };
            let (addr_input, list_viewport, list_layer, scrollbar) = self.render_body(
                ctx,
                body_slot,
                restore_focus,
                config,
                actions,
                dispatcher,
                lang,
            );
            if let Some(mounted) = self.mounted.as_mut() {
                mounted.address_input = Some(addr_input);
                mounted.list_viewport = list_viewport;
                mounted.list_layer = list_layer;
                mounted.scrollbar = scrollbar;
            }
            self.body_dirty = false;
            self.scroll_dirty = false;
        } else if self.scroll_dirty
            && let Some(mounted) = self.mounted.as_ref()
        {
            let total_h = config.wallets.len() as f32 * WALLET_ROW_H_PX;
            let max_scroll = (total_h - LIST_VIEWPORT_H_PX).max(0.0);
            self.list_scroll_y = self.list_scroll_y.clamp(0.0, max_scroll);
            if let Some(layer) = mounted.list_layer {
                ctx.window
                    .set_motion_scalar(layer, PropertyKind::TranslateY, -self.list_scroll_y);
            }
            if let Some(sb) = &mounted.scrollbar {
                sb.sync(ctx.window, LIST_VIEWPORT_H_PX, total_h, self.list_scroll_y);
            }
            self.scroll_dirty = false;
        }
    }

    fn render_body(
        &mut self,
        ctx: &mut UiContext<'_>,
        body_slot: NodeId,
        restore_focus: bool,
        config: &HyperliquidWalletConfig,
        actions: &ViewActionQueue,
        dispatcher: &Dispatcher,
        lang: &LanguageState,
    ) -> (
        TextInputHandle,
        Option<NodeId>,
        Option<NodeId>,
        Option<OverlayScrollbarHandle>,
    ) {
        ctx.clear_children(body_slot);
        let theme = ctx.theme.clone();
        let p = theme.palette;
        let sp = theme.spacing;

        let container = ctx.mount_box(
            body_slot,
            col_w(sp.sm.0).overflow_hidden(),
            VisualStyle::default(),
        );

        let header = ctx.mount_box(
            container,
            row_w(sp.sm.0).align_center().justify_between(),
            VisualStyle::default(),
        );
        let count = config.wallets.len();
        let quota_txt = t!(
            lang.translate(),
            "widget.hyperliquid_wallet.monitored_count",
            current = count,
            limit = MAX_WALLET_ADDRESSES
        );
        ctx.mount_text_styled(
            header,
            quota_txt,
            single_line_ts(
                &theme,
                TextRole::SectionTitle,
                p.text_primary,
                ui::text::shaper::TextAlign::Start,
            ),
            ls().flex_grow(1.0).min_width(px(0.0)),
        );
        let badge_tone = if count >= MAX_WALLET_ADDRESSES {
            BadgeTone::Warning
        } else {
            BadgeTone::Neutral
        };
        Badge::new(format_smolstr!("{count}/{MAX_WALLET_ADDRESSES}"))
            .tone(badge_tone)
            .mount(ctx, header);

        if let Some(msg) = &self.notice {
            AlertBanner::new(msg.clone(), AlertTone::Danger).mount(ctx, container);
        } else if count >= MAX_WALLET_ADDRESSES && self.draft.borrow().editing.is_none() {
            let limit_msg = t!(
                lang.translate(),
                "widget.hyperliquid_wallet.limit_banner",
                limit = MAX_WALLET_ADDRESSES
            );
            AlertBanner::new(limit_msg, AlertTone::Warning).mount(ctx, container);
        }

        let form_card = SectionCard::new()
            .padding(LogicalEdges::all(sp.sm))
            .gap(sp.xs)
            .mount(ctx, container);

        let draft_snap = self.draft.borrow().clone();
        let is_editing = draft_snap.editing.is_some();

        let addr_row = ctx.mount_box(form_card, col_w(sp.xxs.0), VisualStyle::default());
        ctx.mount_text(
            addr_row,
            lang.text("widget.hyperliquid_wallet.wallet_address_label"),
            TextRole::Meta,
            p.text_muted,
            ls(),
        );
        let draft_addr = Rc::clone(&self.draft);
        let addr_input = TextInput::new(draft_snap.address.clone())
            .placeholder(lang.text("widget.hyperliquid_wallet.placeholder"))
            .size(ControlSize::Sm)
            .disabled(is_editing)
            .focused(restore_focus && !is_editing)
            .mount_with(
                ctx,
                addr_row,
                move |next| {
                    draft_addr.borrow_mut().address = next;
                },
                |_| {},
            );

        let meta_row = ctx.mount_box(
            form_card,
            row_w(sp.sm.0).align_center(),
            VisualStyle::default(),
        );
        let alias_col = ctx.mount_box(
            meta_row,
            col_g(sp.xxs.0).flex_grow(1.0).min_width(px(0.0)),
            VisualStyle::default(),
        );
        ctx.mount_text(
            alias_col,
            lang.text("widget.hyperliquid_wallet.wallet_alias_label"),
            TextRole::Meta,
            p.text_muted,
            ls(),
        );
        let draft_alias = Rc::clone(&self.draft);
        TextInput::new(draft_snap.alias.clone())
            .placeholder(lang.text("widget.hyperliquid_wallet.wallet_alias_placeholder"))
            .size(ControlSize::Sm)
            .mount_with(
                ctx,
                alias_col,
                move |next| {
                    draft_alias.borrow_mut().alias = next;
                },
                |_| {},
            );

        let tags_col = ctx.mount_box(
            meta_row,
            col_g(sp.xxs.0).flex_grow(1.0).min_width(px(0.0)),
            VisualStyle::default(),
        );
        ctx.mount_text(
            tags_col,
            lang.text("widget.hyperliquid_wallet.wallet_tags_label"),
            TextRole::Meta,
            p.text_muted,
            ls(),
        );
        let draft_tags = Rc::clone(&self.draft);
        TextInput::new(draft_snap.tags_csv.clone())
            .placeholder(lang.text("widget.hyperliquid_wallet.wallet_tags_placeholder"))
            .size(ControlSize::Sm)
            .mount_with(
                ctx,
                tags_col,
                move |next| {
                    draft_tags.borrow_mut().tags_csv = next;
                },
                |_| {},
            );

        let note_col = ctx.mount_box(form_card, col_w(sp.xxs.0), VisualStyle::default());
        ctx.mount_text(
            note_col,
            lang.text("widget.hyperliquid_wallet.wallet_note_label"),
            TextRole::Meta,
            p.text_muted,
            ls(),
        );
        let draft_note = Rc::clone(&self.draft);
        TextInput::new(draft_snap.note.clone())
            .placeholder(lang.text("widget.hyperliquid_wallet.wallet_note_placeholder"))
            .size(ControlSize::Sm)
            .mount_with(
                ctx,
                note_col,
                move |next| {
                    draft_note.borrow_mut().note = next;
                },
                |_| {},
            );

        let options_row = ctx.mount_box(
            form_card,
            row_w(sp.sm.0).align_center().justify_between(),
            VisualStyle::default(),
        );
        let colors_row = ctx.mount_box(options_row, row_c(sp.xs.0), VisualStyle::default());
        ctx.mount_text(
            colors_row,
            lang.text("widget.hyperliquid_wallet.wallet_color_label"),
            TextRole::Meta,
            p.text_muted,
            ls(),
        );
        let swatch_nodes: Rc<RefCell<Vec<NodeId>>> = Rc::new(RefCell::new(Vec::with_capacity(
            WALLET_COLOR_COUNT as usize,
        )));
        for idx in 0..WALLET_COLOR_COUNT {
            let fg = p.follow_groups[idx as usize];
            let selected = clamp_color_index(draft_snap.color_index) == idx;
            let mut vis = bg_vis(fg.dot, theme.radius.pill);
            if selected {
                vis = vis.with_border(px(2.0), p.text_primary);
            }
            let swatch = ctx.mount_box(
                colors_row,
                ls().size(px(16.0), px(16.0)).flex_shrink(0.0),
                vis,
            );
            ctx.set_cursor(swatch, Cursor::Pointer);
            ctx.set_a11y(
                swatch,
                accesskit::Role::RadioButton,
                format_smolstr!("color {}", idx + 1),
                None,
            );
            swatch_nodes.borrow_mut().push(swatch);
        }
        let swatches_ref = Rc::clone(&swatch_nodes);
        let draft_color = Rc::clone(&self.draft);
        let sel_border = p.text_primary;
        let sel_radius = theme.radius.pill;
        for idx in 0..WALLET_COLOR_COUNT {
            let node = swatches_ref.borrow()[idx as usize];
            let nodes_list = Rc::clone(&swatches_ref);
            let dc = Rc::clone(&draft_color);
            let fg_groups = p.follow_groups;
            ctx.window
                .on_event(node, EventPhase::Target, move |ev, win| {
                    if matches!(
                        ev.event,
                        RoutedEvent::PointerDown {
                            button: PointerButton::Primary,
                            ..
                        }
                    ) {
                        dc.borrow_mut().color_index = idx;
                        for (i, &sn) in nodes_list.borrow().iter().enumerate() {
                            let mut v = bg_vis(fg_groups[i].dot, sel_radius);
                            if i == idx as usize {
                                v = v.with_border(px(2.0), sel_border);
                            }
                            let _ = win.set_visual_style(sn, v);
                        }
                        Propagation::Stop
                    } else {
                        Propagation::Continue
                    }
                });
        }

        let alerts_toggle_row = ctx.mount_box(options_row, row_c(sp.xs.0), VisualStyle::default());
        let draft_alert = Rc::clone(&self.draft);
        let alert_sw_cell: Rc<RefCell<Option<ui::controls::toggle::SwitchHandle>>> =
            Rc::new(RefCell::new(None));
        let alert_sw_ref = Rc::clone(&alert_sw_cell);
        let theme_sw = theme.clone();
        let sw_handle = Switch::new(draft_snap.alerts_enabled)
            .label(lang.text("widget.hyperliquid_wallet.alerts_wallet_toggle"))
            .size(ControlSize::Xs)
            .mount_with(ctx, alerts_toggle_row, move || {
                let next = {
                    let mut d = draft_alert.borrow_mut();
                    d.alerts_enabled = !d.alerts_enabled;
                    d.alerts_enabled
                };
                if let Some(h) = alert_sw_ref.borrow_mut().as_mut() {
                    let _ = h;
                }
                let _ = (next, &theme_sw);
            });
        let draft_alert_sync = Rc::clone(&self.draft);
        let sw_root = sw_handle.root();
        *alert_sw_cell.borrow_mut() = Some(sw_handle);
        let sw_handle_ev = Rc::clone(&alert_sw_cell);
        let th_ev = theme.clone();
        ctx.window
            .on_event(sw_root, EventPhase::Bubble, move |_, win| {
                let val = draft_alert_sync.borrow().alerts_enabled;
                if let Some(h) = sw_handle_ev.borrow_mut().as_mut() {
                    h.set_checked(win, val, &th_ev);
                }
                Propagation::Continue
            });

        let btn_row = ctx.mount_box(
            form_card,
            row_w(sp.xs.0).justify_end(),
            VisualStyle::default(),
        );
        if is_editing {
            let draft_cancel = Rc::clone(&self.draft);
            let q_cancel = Rc::clone(actions);
            let w_cancel = dispatcher.clone();
            let default_color = next_color_index(&config.wallets);
            Button::new(lang.text("widget.hyperliquid_wallet.cancel_edit"))
                .tone(ButtonTone::Default)
                .size(ControlSize::Sm)
                .mount_with(ctx, btn_row, move || {
                    *draft_cancel.borrow_mut() = WalletDraft {
                        editing: None,
                        address: SmolStr::new_static(""),
                        alias: SmolStr::new_static(""),
                        note: SmolStr::new_static(""),
                        tags_csv: SmolStr::new_static(""),
                        color_index: default_color,
                        alerts_enabled: true,
                    };
                    q_cancel.borrow_mut().push(ViewAction::OpenManageWallets);
                    w_cancel.wake();
                });
        }

        let submit_label = if is_editing {
            lang.text("widget.hyperliquid_wallet.save_wallet")
        } else {
            lang.text("widget.hyperliquid_wallet.add_wallet")
        };
        let draft_submit = Rc::clone(&self.draft);
        let q_submit = Rc::clone(actions);
        let w_submit = dispatcher.clone();
        Button::new(submit_label)
            .tone(ButtonTone::Primary)
            .size(ControlSize::Sm)
            .leading_icon(if is_editing {
                IconName::Check
            } else {
                IconName::Plus
            })
            .disabled(!is_editing && count >= MAX_WALLET_ADDRESSES)
            .mount_with(ctx, btn_row, move || {
                let d = draft_submit.borrow().clone();
                let action = match d.editing {
                    Some(address) => ViewAction::SubmitUpdateWallet {
                        address,
                        alias: d.alias,
                        note: d.note,
                        tags_csv: d.tags_csv,
                        color_index: d.color_index,
                        alerts_enabled: d.alerts_enabled,
                    },
                    None => ViewAction::SubmitAddWallet {
                        address: d.address,
                        alias: d.alias,
                        note: d.note,
                        tags_csv: d.tags_csv,
                        color_index: d.color_index,
                        alerts_enabled: d.alerts_enabled,
                    },
                };
                q_submit.borrow_mut().push(action);
                w_submit.wake();
            });

        if config.wallets.is_empty() {
            let empty_card = ctx.mount_surface(
                container,
                SurfaceRole::SectionCard,
                ls().width_percent(1.0).height(px(120.0)),
            );
            EmptyState::new(lang.text("widget.hyperliquid_wallet.empty_monitored"))
                .icon(Some(IconName::Wallet))
                .mount(ctx, empty_card);
            return (addr_input, None, None, None);
        }

        let list_vp = ctx.mount_surface(
            container,
            SurfaceRole::SectionCard,
            ls().column()
                .width_percent(1.0)
                .height(px(LIST_VIEWPORT_H_PX))
                .relative()
                .overflow_hidden(),
        );
        let list_layer =
            ctx.mount_box(list_vp, col_w(0.0).flex_shrink(0.0), VisualStyle::default());

        let total_h = config.wallets.len() as f32 * WALLET_ROW_H_PX;
        let max_scroll = (total_h - LIST_VIEWPORT_H_PX).max(0.0);
        self.list_scroll_y = self.list_scroll_y.clamp(0.0, max_scroll);
        ctx.window
            .set_motion_scalar(list_layer, PropertyKind::TranslateY, -self.list_scroll_y);

        for (idx, entry) in config.wallets.iter().enumerate() {
            let row = ctx.mount_surface(
                list_layer,
                SurfaceRole::FlatRow,
                row_w(sp.xs.0)
                    .height(px(WALLET_ROW_H_PX))
                    .padding(LogicalEdges::xy(sp.sm, px(0.0)))
                    .align_center()
                    .justify_between()
                    .overflow_hidden(),
            );
            let fg = p.follow_groups[clamp_color_index(entry.color_index) as usize];
            ctx.mount_box(
                row,
                ls().size(px(8.0), px(8.0)).flex_shrink(0.0),
                bg_vis(fg.dot, theme.radius.pill),
            );

            let info_col = ctx.mount_box(
                row,
                row_w(sp.xs.0)
                    .align_center()
                    .flex_grow(1.0)
                    .min_width(px(0.0))
                    .overflow_hidden(),
                VisualStyle::default(),
            );
            let title = if entry.alias.trim().is_empty() {
                format_truncated_address(entry.address)
            } else {
                format_smolstr!(
                    "{} ({})",
                    entry.alias.trim(),
                    format_truncated_address(entry.address)
                )
            };
            ctx.mount_text_styled(
                info_col,
                title,
                single_line_ts(
                    &theme,
                    TextRole::ControlLabel,
                    p.text_primary,
                    ui::text::shaper::TextAlign::Start,
                ),
                ls().flex_shrink(1.0).min_width(px(0.0)),
            );
            let sub = if entry.tags.is_empty() {
                entry.note.clone()
            } else {
                SmolStr::new(
                    entry
                        .tags
                        .iter()
                        .map(SmolStr::as_str)
                        .collect::<Vec<_>>()
                        .join(", "),
                )
            };
            if !sub.is_empty() {
                ctx.mount_text_styled(
                    info_col,
                    sub,
                    single_line_ts(
                        &theme,
                        TextRole::Meta,
                        p.text_muted,
                        ui::text::shaper::TextAlign::Start,
                    ),
                    ls().flex_shrink(1.0).min_width(px(0.0)),
                );
            }

            let row_btns = ctx.mount_box(row, row_c(2.0).flex_shrink(0.0), VisualStyle::default());
            let addr = entry.address;

            let q_up = Rc::clone(actions);
            let w_up = dispatcher.clone();
            IconButton::new(
                IconName::ArrowUp,
                lang.text("widget.hyperliquid_wallet.move_up"),
            )
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Xs)
            .disabled(idx == 0)
            .mount_with(ctx, row_btns, move || {
                q_up.borrow_mut().push(ViewAction::MoveWallet {
                    address: addr,
                    delta: -1,
                });
                w_up.wake();
            });

            let q_dn = Rc::clone(actions);
            let w_dn = dispatcher.clone();
            IconButton::new(
                IconName::ArrowDown,
                lang.text("widget.hyperliquid_wallet.move_down"),
            )
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Xs)
            .disabled(idx + 1 >= config.wallets.len())
            .mount_with(ctx, row_btns, move || {
                q_dn.borrow_mut().push(ViewAction::MoveWallet {
                    address: addr,
                    delta: 1,
                });
                w_dn.wake();
            });

            let q_ed = Rc::clone(actions);
            let w_ed = dispatcher.clone();
            IconButton::new(
                IconName::PencilSimpleLine,
                lang.text("widget.hyperliquid_wallet.edit_wallet"),
            )
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Xs)
            .mount_with(ctx, row_btns, move || {
                q_ed.borrow_mut().push(ViewAction::EditWallet(addr));
                w_ed.wake();
            });

            let q_del = Rc::clone(actions);
            let w_del = dispatcher.clone();
            IconButton::new(
                IconName::Trash,
                t!(
                    lang.translate(),
                    "widget.hyperliquid_wallet.remove_address",
                    address = addr.to_hex()
                ),
            )
            .tone(ButtonTone::Danger)
            .size(ControlSize::Xs)
            .mount_with(ctx, row_btns, move || {
                q_del.borrow_mut().push(ViewAction::DeleteWallet(addr));
                w_del.wake();
            });
        }

        let q_wheel = Rc::clone(actions);
        let w_wheel = dispatcher.clone();
        ctx.window
            .on_event(list_vp, EventPhase::Bubble, move |ev, _| {
                if let RoutedEvent::Scroll { delta_y, .. } = ev.event {
                    let dy = -delta_y;
                    if dy.abs() > 0.1 {
                        q_wheel
                            .borrow_mut()
                            .push(ViewAction::ScrollDialogWallets(dy));
                        w_wheel.wake();
                    }
                    Propagation::Stop
                } else {
                    Propagation::Continue
                }
            });

        let q_sb = Rc::clone(actions);
        let w_sb = dispatcher.clone();
        let sb = OverlayScrollbar::vertical().mount(ctx, list_vp, move |next_y| {
            q_sb.borrow_mut()
                .push(ViewAction::SetDialogWalletsScroll(next_y));
            w_sb.wake();
        });
        sb.sync(ctx.window, LIST_VIEWPORT_H_PX, total_h, self.list_scroll_y);

        (addr_input, Some(list_vp), Some(list_layer), Some(sb))
    }
}

pub struct AlertSettingsPopover {
    handle: Option<PopoverHandle>,
    dismissed: Rc<Cell<bool>>,
    ignore_dismiss: Rc<Cell<bool>>,
}

impl Default for AlertSettingsPopover {
    fn default() -> Self {
        Self::new()
    }
}

impl AlertSettingsPopover {
    pub fn new() -> Self {
        Self {
            handle: None,
            dismissed: Rc::new(Cell::new(false)),
            ignore_dismiss: Rc::new(Cell::new(false)),
        }
    }

    pub fn is_open(&self, window: &ui::app::Window) -> bool {
        let Some(h) = self.handle else {
            return false;
        };
        !self.dismissed.get() && window.is_alive(h.panel())
    }

    pub fn close(&mut self, window: &mut ui::app::Window) {
        if let Some(h) = self.handle.take() {
            self.ignore_dismiss.set(true);
            h.dismiss(window);
        }
    }

    pub fn open(
        &mut self,
        ctx: &mut UiContext<'_>,
        anchor: NodeId,
        current: AlertConfig,
        actions: &ViewActionQueue,
        dispatcher: &Dispatcher,
        lang: &LanguageState,
    ) {
        self.close(ctx.window);
        let dismissed = Rc::new(Cell::new(false));
        let ignore_dismiss = Rc::new(Cell::new(false));
        let dis_flag = Rc::clone(&dismissed);
        let ign_flag = Rc::clone(&ignore_dismiss);
        let q_dis = Rc::clone(actions);
        let w_dis = dispatcher.clone();

        let state = Rc::new(RefCell::new(current));
        let q = Rc::clone(actions);
        let w = dispatcher.clone();
        let theme = ctx.theme.clone();

        let handle = Popover::new()
            .side(PopupSide::Bottom)
            .align(PopupAlign::End)
            .width(px(312.0))
            .a11y_label(lang.text("widget.hyperliquid_wallet.alerts_title"))
            .open_anchored(
                ctx,
                anchor,
                move |c, panel| {
                    let p = theme.palette;
                    let sp = theme.spacing;
                    c.mount_text(
                        panel,
                        lang.text("widget.hyperliquid_wallet.alerts_title"),
                        TextRole::SectionTitle,
                        p.text_primary,
                        ls(),
                    );

                    let st_en = Rc::clone(&state);
                    let q_en = Rc::clone(&q);
                    let w_en = w.clone();
                    let sw_cell: Rc<RefCell<Option<ui::controls::toggle::SwitchHandle>>> =
                        Rc::new(RefCell::new(None));
                    let sw_ref = Rc::clone(&sw_cell);
                    let (_, sw) =
                        SettingRow::new(lang.text("widget.hyperliquid_wallet.alerts_enabled"))
                            .description(lang.text("widget.hyperliquid_wallet.alerts_enabled_hint"))
                            .mount_with(c, panel, move |cc, slot| {
                                Switch::new(current.enabled)
                                    .size(ControlSize::Xs)
                                    .mount_with(cc, slot, move || {
                                        let mut cfg = *st_en.borrow();
                                        cfg.enabled = !cfg.enabled;
                                        *st_en.borrow_mut() = cfg;
                                        q_en.borrow_mut().push(ViewAction::UpdateAlertConfig(cfg));
                                        w_en.wake();
                                    })
                            });
                    let sw_root = sw.root();
                    *sw_cell.borrow_mut() = Some(sw);
                    let st_en_sync = Rc::clone(&state);
                    let th_en = theme.clone();
                    c.window
                        .on_event(sw_root, EventPhase::Bubble, move |_, win| {
                            let checked = st_en_sync.borrow().enabled;
                            if let Some(h) = sw_ref.borrow_mut().as_mut() {
                                h.set_checked(win, checked, &th_en);
                            }
                            Propagation::Continue
                        });

                    let st_num = Rc::clone(&state);
                    let q_num = Rc::clone(&q);
                    let w_num = w.clone();
                    SettingRow::new(lang.text("widget.hyperliquid_wallet.alerts_min_notional"))
                        .control_width(px(140.0))
                        .mount_with(c, panel, move |cc, slot| {
                            NumberInput::new(current.min_notional_usd as f64)
                                .min(0.0)
                                .step(10_000.0)
                                .precision(0)
                                .unit("USD")
                                .size(ControlSize::Xs)
                                .width(px(140.0))
                                .mount_with(
                                    cc,
                                    slot,
                                    move |val| {
                                        if let Some(v) = val {
                                            let mut cfg = *st_num.borrow();
                                            cfg.min_notional_usd = v.max(0.0).round() as u64;
                                            *st_num.borrow_mut() = cfg;
                                            q_num
                                                .borrow_mut()
                                                .push(ViewAction::UpdateAlertConfig(cfg));
                                            w_num.wake();
                                        }
                                    },
                                    |_| {},
                                )
                        });

                    c.mount_text(
                        panel,
                        lang.text("widget.hyperliquid_wallet.alerts_events_heading"),
                        TextRole::CompactLabel,
                        p.text_muted,
                        ls(),
                    );

                    let checks: [(&'static str, fn(&AlertConfig) -> bool, fn(&mut AlertConfig));
                        4] = [
                        (
                            "widget.hyperliquid_wallet.alerts_event_large_fill",
                            |cfg| cfg.large_fill,
                            |cfg| cfg.large_fill = !cfg.large_fill,
                        ),
                        (
                            "widget.hyperliquid_wallet.alerts_event_position_flip",
                            |cfg| cfg.position_flip,
                            |cfg| cfg.position_flip = !cfg.position_flip,
                        ),
                        (
                            "widget.hyperliquid_wallet.alerts_event_liquidation",
                            |cfg| cfg.liquidation,
                            |cfg| cfg.liquidation = !cfg.liquidation,
                        ),
                        (
                            "widget.hyperliquid_wallet.alerts_event_large_transfer",
                            |cfg| cfg.large_transfer,
                            |cfg| cfg.large_transfer = !cfg.large_transfer,
                        ),
                    ];
                    let events_col = c.mount_box(panel, col_w(sp.xs.0), VisualStyle::default());
                    for (key, getter, toggler) in checks {
                        let st_c = Rc::clone(&state);
                        let q_c = Rc::clone(&q);
                        let w_c = w.clone();
                        let cb_cell: Rc<RefCell<Option<ui::controls::toggle::CheckboxHandle>>> =
                            Rc::new(RefCell::new(None));
                        let cb_ref = Rc::clone(&cb_cell);
                        let init_state = if getter(&current) {
                            CheckState::Checked
                        } else {
                            CheckState::Unchecked
                        };
                        let cb = Checkbox::new(lang.text(key), init_state)
                            .size(ControlSize::Xs)
                            .mount_with(c, events_col, move || {
                                let mut cfg = *st_c.borrow();
                                toggler(&mut cfg);
                                *st_c.borrow_mut() = cfg;
                                q_c.borrow_mut().push(ViewAction::UpdateAlertConfig(cfg));
                                w_c.wake();
                            });
                        let cb_root = cb.root();
                        *cb_cell.borrow_mut() = Some(cb);
                        let st_sync = Rc::clone(&state);
                        let th_c = theme.clone();
                        c.window
                            .on_event(cb_root, EventPhase::Bubble, move |_, win| {
                                let checked = getter(&st_sync.borrow());
                                let next = if checked {
                                    CheckState::Checked
                                } else {
                                    CheckState::Unchecked
                                };
                                if let Some(h) = cb_ref.borrow_mut().as_mut() {
                                    h.set_state(win, next, &th_c);
                                }
                                Propagation::Continue
                            });
                    }
                },
                Some(Box::new(move |_, _| {
                    dis_flag.set(true);
                    if !ign_flag.get() {
                        q_dis.borrow_mut().push(ViewAction::CloseAlertsPopover);
                        w_dis.wake();
                    }
                })),
            );

        self.handle = Some(handle);
        self.dismissed = dismissed;
        self.ignore_dismiss = ignore_dismiss;
    }
}

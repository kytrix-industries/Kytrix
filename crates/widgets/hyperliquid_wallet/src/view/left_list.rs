use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use ahash::AHashMap;
use data_core::address::EvmAddress;
use i18n::locale::Locale;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    animation::PropertyKind,
    app::Window,
    color::Color,
    context::UiContext,
    controls::{
        button::{Button, ButtonHandle},
        icon::{Icon, IconName},
        input::{SearchInput, SearchInputHandle},
        pane::PaneToolbar,
        table::action_cells::{IconActionCell, IconActionCellHandle},
        text::{RetainedText, RetainedTextHandle, RetainedTextMode},
        virtual_list::{
            HoverOverlay, ListOverlayState, RowBindMeta, RowClickKind, RowExtent, RowSlot,
            RowSlotHost, VirtualList, VirtualListConfig, VirtualListHandle,
        },
    },
    math::{LogicalEdges, px},
    runtime::types::Dispatcher,
    style::{Cursor, LayoutStyle, NodeStateStyle, StateStyleTarget, VisualStyle},
    text::shaper::{TextAlign, TextOverflow, TextWrap},
    theme::{ControlSize, IconSize, TextRole, Theme},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::{
    address_book::{AddressBookDocument, BundleId},
    engine::{MasterCategory, MasterProjection, MasterRowRef, WalletEngine},
    format::{format_short_address, format_signed_compact_usd},
    model::{DetailTarget, RowKey, WalletStreamStatus},
    view::{
        actions::{ActionSink, ViewAction, bump_counter, push_action},
        badge_sync::{StreamBadge, WalletMetaBadges},
    },
    viewport::LEFT_LIST_WIDTH_PX,
};

pub const LEFT_LIST_ROW_H_PX: f32 = 44.0;
const LEFT_LIST_PAD_L_PX: f32 = 8.0;
const LEFT_LIST_PAD_R_PX: f32 = 14.0;
const LEFT_LIST_SUB_INDENT_X_PX: f32 = 12.0;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum LeftListRowKey {
    Section(MasterCategory),
    Bundle(RowKey),
    Wallet(EvmAddress),
    SubAccount { parent: EvmAddress, sub: EvmAddress },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum LeftLayerMode {
    Unset,
    Section,
    Data,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum LeftPinBinding {
    None,
    Bundle(RowKey),
    Wallet(EvmAddress),
}

struct LeftListBindCtx<'a> {
    book: &'a AddressBookDocument,
    engine: &'a WalletEngine,
    active_target: Option<&'a DetailTarget>,
    stream_lookup: &'a dyn Fn(EvmAddress) -> WalletStreamStatus,
    now_ms: i64,
    data_rev: u64,
    lang: &'a LanguageState,
    actions: &'a ActionSink,
    dispatcher: &'a Dispatcher,
    bundle_ids: &'a Rc<RefCell<AHashMap<RowKey, BundleId>>>,
}

struct LeftListRowSlot {
    row_node: NodeId,
    section_layer: NodeId,
    sec_chevron: NodeId,
    sec_title: RetainedTextHandle,
    sec_count: RetainedTextHandle,
    data_layer: NodeId,
    color_dot: NodeId,
    name_lbl: RetainedTextHandle,
    pin_action: IconActionCellHandle,
    expand_btn: IconActionCellHandle,
    stream_badge: StreamBadge,
    meta_badges: WalletMetaBadges,
    bundle_meta_lbl: RetainedTextHandle,
    upnl_lbl: RetainedTextHandle,
    layer_mode: LeftLayerMode,
    last_item: Option<MasterRowRef>,
    last_data_rev: u64,
    bound_pin: Rc<Cell<LeftPinBinding>>,
    bound_expand: Rc<Cell<Option<EvmAddress>>>,
    action_ctx: Rc<RefCell<Option<(ActionSink, Dispatcher)>>>,
    bundle_ids_ref: Rc<RefCell<Option<Rc<RefCell<AHashMap<RowKey, BundleId>>>>>>,
    last_selected: Option<bool>,
    last_sec_collapsed: Option<bool>,
    last_sec_title: SmolStr,
    last_sec_count: usize,
    last_dot_visible: bool,
    last_dot_color: Option<Color>,
    last_pin_visible: bool,
    last_pinned: Option<bool>,
    last_pin_locale: Option<Locale>,
    last_expand_visible: bool,
    last_expanded: Option<bool>,
    last_expand_locale: Option<Locale>,
    last_bundle_meta_visible: bool,
    last_indent_x: f32,
    last_a11y_label: SmolStr,
}

impl LeftListRowSlot {
    fn set_layer_mode(&mut self, window: &mut Window, mode: LeftLayerMode) {
        if self.layer_mode == mode {
            return;
        }
        self.layer_mode = mode;
        let is_sec = mode == LeftLayerMode::Section;
        let is_data = mode == LeftLayerMode::Data;
        let _ =
            window.set_node_opacity_paint_only(self.section_layer, if is_sec { 1.0 } else { 0.0 });
        window.set_pointer_transparent(self.section_layer, !is_sec);
        window.set_a11y_hidden(self.section_layer, !is_sec);
        let _ =
            window.set_node_opacity_paint_only(self.data_layer, if is_data { 1.0 } else { 0.0 });
        window.set_pointer_transparent(self.data_layer, !is_data);
        window.set_a11y_hidden(self.data_layer, !is_data);
    }

    fn set_selected(&mut self, window: &mut Window, theme: &Theme, selected: bool) {
        if self.last_selected == Some(selected) {
            return;
        }
        self.last_selected = Some(selected);
        let p = theme.palette;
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

    fn set_dot_visible(&mut self, window: &mut Window, visible: bool) {
        if self.last_dot_visible == visible {
            return;
        }
        self.last_dot_visible = visible;
        let _ = window.set_node_opacity_paint_only(self.color_dot, if visible { 1.0 } else { 0.0 });
    }

    fn set_pin_visible(&mut self, window: &mut Window, visible: bool) {
        if self.last_pin_visible == visible {
            return;
        }
        self.last_pin_visible = visible;
        let root = self.pin_action.root();
        let _ = window.set_node_opacity_paint_only(root, if visible { 1.0 } else { 0.0 });
        window.set_pointer_transparent(root, !visible);
        window.set_a11y_hidden(root, !visible);
    }

    fn set_expand_visible(&mut self, window: &mut Window, visible: bool) {
        if self.last_expand_visible == visible {
            return;
        }
        self.last_expand_visible = visible;
        let root = self.expand_btn.root();
        let _ = window.set_node_opacity_paint_only(root, if visible { 1.0 } else { 0.0 });
        window.set_pointer_transparent(root, !visible);
        window.set_a11y_hidden(root, !visible);
    }

    fn set_bundle_meta_visible(&mut self, window: &mut Window, visible: bool) {
        if self.last_bundle_meta_visible == visible {
            return;
        }
        self.last_bundle_meta_visible = visible;
        let _ = window.set_node_opacity_paint_only(
            self.bundle_meta_lbl.node(),
            if visible { 1.0 } else { 0.0 },
        );
    }

    fn set_indent(&mut self, window: &mut Window, x: f32) {
        if (self.last_indent_x - x).abs() > 0.05 {
            self.last_indent_x = x;
            window.set_motion_scalar(self.name_lbl.node(), PropertyKind::TranslateX, x);
            window.set_motion_scalar(self.stream_badge.root(), PropertyKind::TranslateX, x);
            window.set_motion_scalar(self.meta_badges.root(), PropertyKind::TranslateX, x);
        }
    }

    fn sync_pin_visual(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        pinned: bool,
        locale: Locale,
        tr: &i18n::translate::Translate,
    ) {
        if self.last_pinned == Some(pinned) && self.last_pin_locale == Some(locale) {
            return;
        }
        self.last_pinned = Some(pinned);
        self.last_pin_locale = Some(locale);
        let p = theme.palette;
        let icon = if pinned {
            IconName::PinFill
        } else {
            IconName::Pin
        };
        self.pin_action.set_icon(window, icon, theme);
        self.pin_action.set_active(window, pinned, theme);
        let custom = (!pinned).then(|| p.text_dim.with_opacity(0.3));
        self.pin_action.set_color(window, custom, theme);
        let tip = tr.text(if pinned {
            "widget.hyperliquid_wallet.context.unpin_wallet"
        } else {
            "widget.hyperliquid_wallet.context.pin_wallet"
        });
        window.set_tooltip(self.pin_action.root(), Some(tip.clone()));
        window.set_a11y_label(self.pin_action.root(), tip);
    }

    fn sync_expand_visual(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        expanded: bool,
        locale: Locale,
        tr: &i18n::translate::Translate,
    ) {
        if self.last_expanded == Some(expanded) && self.last_expand_locale == Some(locale) {
            return;
        }
        self.last_expanded = Some(expanded);
        self.last_expand_locale = Some(locale);
        let icon = if expanded {
            IconName::ChevronDown
        } else {
            IconName::ChevronRight
        };
        self.expand_btn.set_icon(window, icon, theme);
        let tip = tr.text(if expanded {
            "widget.hyperliquid_wallet.overview.collapse_subs"
        } else {
            "widget.hyperliquid_wallet.overview.expand_subs"
        });
        window.set_tooltip(self.expand_btn.root(), Some(tip.clone()));
        window.set_a11y_label(self.expand_btn.root(), tip);
    }
}

impl RowSlot for LeftListRowSlot {
    type Item<'a> = MasterRowRef;
    type Context<'a> = LeftListBindCtx<'a>;

    fn mount_slot(ctx: &mut UiContext<'_>, host: RowSlotHost) -> Self {
        bump_counter(|c| c.left_list_rebuilds += 1);
        let p = ctx.theme.palette;
        let sp = ctx.theme.spacing;
        ctx.set_cursor(host.row_node, Cursor::Pointer);

        let section_layer = ctx.mount_box(
            host.row_node,
            LayoutStyle::default()
                .row()
                .absolute()
                .inset_all(px(0.0))
                .padding(LogicalEdges::new(
                    px(LEFT_LIST_PAD_L_PX),
                    px(0.0),
                    px(LEFT_LIST_PAD_R_PX),
                    px(0.0),
                ))
                .align_center()
                .gap(sp.xs, px(0.0)),
            VisualStyle::default().with_background(p.section_card),
        );
        let _ = ctx.window.set_node_opacity_paint_only(section_layer, 0.0);
        ctx.window.set_pointer_transparent(section_layer, true);
        ctx.set_a11y_hidden(section_layer, true);

        let sec_chevron = Icon::new(IconName::ChevronDown)
            .icon_size(IconSize::Xs)
            .color(p.text_muted)
            .mount(ctx, section_layer);
        ctx.window.set_pointer_transparent(sec_chevron, true);

        let sec_title = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::CompactLabel,
            p.text_secondary,
        )
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Ellipsis)
        .max_lines(Some(1))
        .pointer_transparent(true)
        .layout(
            LayoutStyle::default()
                .width(px(0.0))
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_width(px(0.0))
                .height(px(16.0)),
        )
        .mount(ctx, section_layer, "");

        let sec_count = RetainedText::new(RetainedTextMode::FixedBox, TextRole::Meta, p.text_muted)
            .tabular(true)
            .align(TextAlign::End)
            .wrap(TextWrap::NoWrap)
            .overflow(TextOverflow::Clip)
            .max_lines(Some(1))
            .pointer_transparent(true)
            .layout(
                LayoutStyle::default()
                    .width(px(28.0))
                    .height(px(16.0))
                    .flex_shrink(0.0),
            )
            .mount(ctx, section_layer, "");

        let data_layer = ctx.mount_box(
            host.row_node,
            LayoutStyle::default()
                .column()
                .absolute()
                .inset_all(px(0.0))
                .min_size(px(0.0), px(0.0))
                .padding(LogicalEdges::new(
                    px(LEFT_LIST_PAD_L_PX),
                    px(0.0),
                    px(LEFT_LIST_PAD_R_PX),
                    px(0.0),
                ))
                .justify_center()
                .gap(px(0.0), px(3.0)),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(data_layer, true);

        let line1 = ctx.mount_box(
            data_layer,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(18.0))
                .min_size(px(0.0), px(0.0))
                .align_center()
                .gap(sp.xs, px(0.0)),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(line1, true);

        let color_dot = ctx.mount_box(
            line1,
            LayoutStyle::default()
                .size(px(6.0), px(6.0))
                .flex_shrink(0.0),
            VisualStyle::default()
                .with_background(p.accent)
                .with_radius(ctx.theme.radius.pill),
        );
        ctx.window.set_pointer_transparent(color_dot, true);
        ctx.set_a11y_hidden(color_dot, true);

        let name_lbl = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::CompactLabel,
            p.text_primary,
        )
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Ellipsis)
        .max_lines(Some(1))
        .pointer_transparent(true)
        .layout(
            LayoutStyle::default()
                .width(px(0.0))
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_width(px(0.0))
                .height(px(16.0)),
        )
        .mount(ctx, line1, "");

        let bound_pin = Rc::new(Cell::new(LeftPinBinding::None));
        let bound_expand: Rc<Cell<Option<EvmAddress>>> = Rc::new(Cell::new(None));
        let action_ctx: Rc<RefCell<Option<(ActionSink, Dispatcher)>>> = Rc::new(RefCell::new(None));
        let bundle_ids_ref: Rc<RefCell<Option<Rc<RefCell<AHashMap<RowKey, BundleId>>>>>> =
            Rc::new(RefCell::new(None));

        let bp_cb = Rc::clone(&bound_pin);
        let ac_cb = Rc::clone(&action_ctx);
        let bi_cb = Rc::clone(&bundle_ids_ref);
        let pin_action = IconActionCell::new(IconName::Pin, "Pin")
            .icon_size(IconSize::Xs)
            .size(px(16.0))
            .mount_with(ctx, line1, move || {
                let Some((actions, dispatcher)) = ac_cb.borrow().as_ref().cloned() else {
                    return;
                };
                match bp_cb.get() {
                    LeftPinBinding::None => {}
                    LeftPinBinding::Wallet(addr) => {
                        push_action(&actions, &dispatcher, ViewAction::TogglePinWallet(addr));
                    }
                    LeftPinBinding::Bundle(rk) => {
                        if let Some(map_rc) = bi_cb.borrow().as_ref()
                            && let Some(bid) = map_rc.borrow().get(&rk).cloned()
                        {
                            push_action(&actions, &dispatcher, ViewAction::TogglePinBundle(bid));
                        }
                    }
                }
            });

        let be_cb = Rc::clone(&bound_expand);
        let ae_cb = Rc::clone(&action_ctx);
        let expand_btn = IconActionCell::new(IconName::ChevronRight, "Expand")
            .icon_size(IconSize::Xs)
            .size(px(16.0))
            .mount_with(ctx, line1, move || {
                if let Some(addr) = be_cb.get()
                    && let Some((actions, dispatcher)) = ae_cb.borrow().as_ref()
                {
                    push_action(actions, dispatcher, ViewAction::ToggleSubExpand(addr));
                }
            });
        let _ = ctx
            .window
            .set_node_opacity_paint_only(expand_btn.root(), 0.0);
        ctx.window.set_pointer_transparent(expand_btn.root(), true);
        ctx.set_a11y_hidden(expand_btn.root(), true);

        let line2 = ctx.mount_box(
            data_layer,
            LayoutStyle::default()
                .relative()
                .row()
                .width_percent(1.0)
                .height(px(16.0))
                .min_size(px(0.0), px(0.0))
                .align_center()
                .gap(sp.xs, px(0.0)),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(line2, true);

        let stream_badge = StreamBadge::mount(ctx, line2);
        let meta_badges = WalletMetaBadges::mount(ctx, line2);

        let bundle_meta_lbl =
            RetainedText::new(RetainedTextMode::FixedBox, TextRole::Meta, p.text_muted)
                .tabular(true)
                .wrap(TextWrap::NoWrap)
                .overflow(TextOverflow::Ellipsis)
                .max_lines(Some(1))
                .pointer_transparent(true)
                .layout(
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(0.0), px(0.0))
                        .width(px(120.0))
                        .height(px(16.0)),
                )
                .mount(ctx, line2, "");
        let _ = ctx
            .window
            .set_node_opacity_paint_only(bundle_meta_lbl.node(), 0.0);

        let upnl_lbl = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            p.text_secondary,
        )
        .tabular(true)
        .align(TextAlign::End)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Clip)
        .max_lines(Some(1))
        .pointer_transparent(true)
        .layout(
            LayoutStyle::default()
                .width(px(0.0))
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_width(px(58.0))
                .height(px(16.0)),
        )
        .mount(ctx, line2, "—");

        Self {
            row_node: host.row_node,
            section_layer,
            sec_chevron,
            sec_title,
            sec_count,
            data_layer,
            color_dot,
            name_lbl,
            pin_action,
            expand_btn,
            stream_badge,
            meta_badges,
            bundle_meta_lbl,
            upnl_lbl,
            layer_mode: LeftLayerMode::Unset,
            last_item: None,
            last_data_rev: 0,
            bound_pin,
            bound_expand,
            action_ctx,
            bundle_ids_ref,
            last_selected: None,
            last_sec_collapsed: None,
            last_sec_title: SmolStr::default(),
            last_sec_count: usize::MAX,
            last_dot_visible: true,
            last_dot_color: None,
            last_pin_visible: true,
            last_pinned: None,
            last_pin_locale: None,
            last_expand_visible: false,
            last_expanded: None,
            last_expand_locale: None,
            last_bundle_meta_visible: false,
            last_indent_x: 0.0,
            last_a11y_label: SmolStr::default(),
        }
    }

    fn bind_slot(
        &mut self,
        ctx: &mut UiContext<'_>,
        _meta: &RowBindMeta,
        item: Self::Item<'_>,
        user: &mut Self::Context<'_>,
    ) {
        if self.action_ctx.borrow().is_none() {
            *self.action_ctx.borrow_mut() =
                Some((Rc::clone(user.actions), user.dispatcher.clone()));
            *self.bundle_ids_ref.borrow_mut() = Some(Rc::clone(user.bundle_ids));
        }

        let theme_arc = Arc::clone(&ctx.theme);
        let theme: &Theme = &theme_arc;
        let p = theme.palette;
        let tr = user.lang.translate();
        let locale = user.lang.current();

        let selected_now = match item {
            MasterRowRef::SectionHeader { .. } => false,
            MasterRowRef::Bundle { bundle_idx, .. } => user.book.bundles.get(bundle_idx).is_some_and(
                |b| matches!(user.active_target, Some(DetailTarget::Bundle(id)) if *id == b.id),
            ),
            MasterRowRef::Wallet { wallet_idx, .. } => user.book.wallets.get(wallet_idx).is_some_and(
                |w| matches!(user.active_target, Some(DetailTarget::Wallet { address }) if *address == w.address),
            ),
            MasterRowRef::SubAccount { sub, .. } => matches!(
                user.active_target,
                Some(DetailTarget::SubAccount { sub: cur, .. }) if *cur == sub
            ),
        };
        if self.last_item == Some(item)
            && self.last_data_rev == user.data_rev
            && self.last_selected == Some(selected_now)
        {
            return;
        }
        self.last_item = Some(item);
        self.last_data_rev = user.data_rev;

        match item {
            MasterRowRef::SectionHeader {
                category,
                count,
                collapsed,
            } => {
                self.bound_pin.set(LeftPinBinding::None);
                self.bound_expand.set(None);
                self.set_layer_mode(ctx.window, LeftLayerMode::Section);
                self.set_selected(ctx.window, theme, false);

                if self.last_sec_collapsed != Some(collapsed) {
                    self.last_sec_collapsed = Some(collapsed);
                    let icon = if collapsed {
                        IconName::ChevronRight
                    } else {
                        IconName::ChevronDown
                    };
                    Icon::new(icon)
                        .icon_size(IconSize::Xs)
                        .color(p.text_muted)
                        .update_node(ctx.window, self.sec_chevron, p.text_muted);
                }
                let title = tr.text(match category {
                    MasterCategory::Bundles => "widget.hyperliquid_wallet.overview.section_bundles",
                    MasterCategory::Wallets => "widget.hyperliquid_wallet.overview.section_wallets",
                });
                if self.last_sec_title != title || self.last_sec_count != count {
                    self.last_sec_title = title.clone();
                    self.last_sec_count = count;
                    self.sec_title.set_text(ctx.window, title.as_str());
                    let cnt = format_smolstr!("({count})");
                    self.sec_count.set_text(ctx.window, cnt.as_str());
                    let a11y = format_smolstr!("{title} ({count})");
                    if self.last_a11y_label != a11y {
                        self.last_a11y_label = a11y.clone();
                        ctx.window
                            .set_a11y(self.row_node, accesskit::Role::Button, a11y, None);
                    }
                }
                ctx.window
                    .set_a11y_expanded(self.row_node, Some(!collapsed));
            }
            MasterRowRef::Bundle { bundle_idx, pinned } => {
                let Some(bundle) = user.book.bundles.get(bundle_idx) else {
                    return;
                };
                let rk = RowKey::bundle(bundle.id.as_str());
                let selected = matches!(
                    user.active_target,
                    Some(DetailTarget::Bundle(id)) if *id == bundle.id
                );
                self.bound_pin.set(LeftPinBinding::Bundle(rk));
                self.bound_expand.set(None);
                self.set_layer_mode(ctx.window, LeftLayerMode::Data);
                self.set_selected(ctx.window, theme, selected);
                self.set_indent(ctx.window, 0.0);
                self.set_dot_visible(ctx.window, true);
                self.set_pin_visible(ctx.window, true);
                self.sync_pin_visual(ctx.window, theme, pinned, locale, tr);
                self.set_expand_visible(ctx.window, false);
                self.set_bundle_meta_visible(ctx.window, true);

                let dot_col =
                    p.follow_groups[(bundle.color_slot as usize) % p.follow_groups.len()].dot;
                if self.last_dot_color != Some(dot_col) {
                    self.last_dot_color = Some(dot_col);
                    let _ = ctx.window.set_visual_style(
                        self.color_dot,
                        VisualStyle::default()
                            .with_background(dot_col)
                            .with_radius(theme.radius.pill),
                    );
                }

                let name_col = if selected { p.accent } else { p.text_primary };
                self.name_lbl
                    .set_text_and_color(ctx.window, bundle.name.as_str(), name_col);
                self.stream_badge.set_visible(ctx.window, false);
                self.meta_badges.hide(ctx.window, theme, tr);

                let member_n = bundle.members.len();
                let meta_txt = if member_n == 1 {
                    tr.format(
                        "widget.hyperliquid_wallet.overview.wallets_count_one",
                        &[("count", &member_n)],
                    )
                } else {
                    tr.format(
                        "widget.hyperliquid_wallet.overview.wallets_count",
                        &[("count", &member_n)],
                    )
                };
                self.bundle_meta_lbl.set_text(ctx.window, meta_txt.as_str());

                let agg = user.engine.bundle_aggregate(&bundle.id).unwrap_or_default();
                let upnl_txt = format_signed_compact_usd(agg.total_upnl);
                let upnl_col = signed_color(agg.total_upnl, theme, p.text_secondary);
                self.upnl_lbl
                    .set_text_and_color(ctx.window, upnl_txt.as_str(), upnl_col);

                if self.last_a11y_label != bundle.name {
                    self.last_a11y_label = bundle.name.clone();
                    ctx.window.set_a11y(
                        self.row_node,
                        accesskit::Role::ListItem,
                        bundle.name.clone(),
                        None,
                    );
                }
                ctx.window.set_a11y_expanded(self.row_node, None);
            }
            MasterRowRef::Wallet {
                wallet_idx,
                pinned,
                sub_count,
                expanded,
                ..
            } => {
                let Some(entry) = user.book.wallets.get(wallet_idx) else {
                    return;
                };
                let selected = matches!(
                    user.active_target,
                    Some(DetailTarget::Wallet { address }) if *address == entry.address
                );
                self.bound_pin.set(LeftPinBinding::Wallet(entry.address));
                self.bound_expand
                    .set((sub_count > 0).then_some(entry.address));
                self.set_layer_mode(ctx.window, LeftLayerMode::Data);
                self.set_selected(ctx.window, theme, selected);
                self.set_indent(ctx.window, 0.0);
                self.set_dot_visible(ctx.window, true);
                self.set_pin_visible(ctx.window, true);
                self.sync_pin_visual(ctx.window, theme, pinned, locale, tr);
                self.set_expand_visible(ctx.window, sub_count > 0);
                if sub_count > 0 {
                    self.sync_expand_visual(ctx.window, theme, expanded, locale, tr);
                }
                self.set_bundle_meta_visible(ctx.window, false);

                let dot_col =
                    p.follow_groups[(entry.color_slot as usize) % p.follow_groups.len()].dot;
                if self.last_dot_color != Some(dot_col) {
                    self.last_dot_color = Some(dot_col);
                    let _ = ctx.window.set_visual_style(
                        self.color_dot,
                        VisualStyle::default()
                            .with_background(dot_col)
                            .with_radius(theme.radius.pill),
                    );
                }

                let name = entry.display_name();
                let name_col = if selected { p.accent } else { p.text_primary };
                self.name_lbl
                    .set_text_and_color(ctx.window, name.as_str(), name_col);

                let stream = (user.stream_lookup)(entry.address);
                self.stream_badge
                    .sync(ctx.window, theme, &stream, user.now_ms, tr);
                let st_opt = user.engine.state(entry.address);
                self.meta_badges.sync(ctx.window, theme, st_opt, false, tr);

                let m = user
                    .engine
                    .account_metrics(entry.address)
                    .unwrap_or_default();
                let upnl_txt = format_signed_compact_usd(m.total_upnl);
                let upnl_col = signed_color(m.total_upnl, theme, p.text_secondary);
                self.upnl_lbl
                    .set_text_and_color(ctx.window, upnl_txt.as_str(), upnl_col);

                if self.last_a11y_label != name {
                    self.last_a11y_label = name.clone();
                    ctx.window
                        .set_a11y(self.row_node, accesskit::Role::ListItem, name, None);
                }
                ctx.window.set_a11y_expanded(
                    self.row_node,
                    if sub_count > 0 { Some(expanded) } else { None },
                );
            }
            MasterRowRef::SubAccount {
                parent,
                sub_idx,
                sub,
                ..
            } => {
                let selected = matches!(
                    user.active_target,
                    Some(DetailTarget::SubAccount { sub: cur, .. }) if *cur == sub
                );
                self.bound_pin.set(LeftPinBinding::None);
                self.bound_expand.set(None);
                self.set_layer_mode(ctx.window, LeftLayerMode::Data);
                self.set_selected(ctx.window, theme, selected);
                self.set_indent(ctx.window, LEFT_LIST_SUB_INDENT_X_PX);
                self.set_dot_visible(ctx.window, false);
                self.set_pin_visible(ctx.window, false);
                self.set_expand_visible(ctx.window, false);
                self.set_bundle_meta_visible(ctx.window, false);

                let sub_name = user
                    .engine
                    .state(parent)
                    .and_then(|st| st.sub_accounts.get(sub_idx))
                    .map(|s| s.name.clone())
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| format_short_address(sub));
                let display_name = format_smolstr!("↳ {sub_name}");
                let name_col = if selected { p.accent } else { p.text_secondary };
                self.name_lbl
                    .set_text_and_color(ctx.window, display_name.as_str(), name_col);

                let stream = (user.stream_lookup)(sub);
                self.stream_badge
                    .sync(ctx.window, theme, &stream, user.now_ms, tr);
                let st_opt = user.engine.state(sub);
                self.meta_badges.sync(ctx.window, theme, st_opt, true, tr);

                let m = user.engine.account_metrics(sub).unwrap_or_default();
                let upnl_txt = format_signed_compact_usd(m.total_upnl);
                let upnl_col = signed_color(m.total_upnl, theme, p.text_secondary);
                self.upnl_lbl
                    .set_text_and_color(ctx.window, upnl_txt.as_str(), upnl_col);

                if self.last_a11y_label != sub_name {
                    self.last_a11y_label = sub_name.clone();
                    ctx.window
                        .set_a11y(self.row_node, accesskit::Role::ListItem, sub_name, None);
                }
                ctx.window.set_a11y_expanded(self.row_node, None);
            }
        }
    }

    fn deactivate_slot(&mut self, _window: &mut Window) {
        self.last_item = None;
        self.bound_pin.set(LeftPinBinding::None);
        self.bound_expand.set(None);
    }

    fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        self.last_item = None;
        let p = theme.palette;
        let _ = window.set_visual_style(
            self.section_layer,
            VisualStyle::default().with_background(p.section_card),
        );
        self.sec_title.sync_theme(window, theme, p.text_secondary);
        self.sec_count.sync_theme(window, theme, p.text_muted);
        self.name_lbl.sync_theme(window, theme, p.text_primary);
        self.pin_action.sync_theme(window, theme);
        self.expand_btn.sync_theme(window, theme);
        self.stream_badge.sync_theme(window, theme);
        self.meta_badges.sync_theme(window, theme);
        self.bundle_meta_lbl.sync_theme(window, theme, p.text_muted);
        self.upnl_lbl.sync_theme(window, theme, p.text_secondary);
        self.last_selected = None;
        self.last_dot_color = None;
        self.last_pinned = None;
        self.last_expanded = None;
        self.last_sec_collapsed = None;
    }
}

struct LeftListShared {
    targets: Vec<Option<DetailTarget>>,
    active_target: Option<DetailTarget>,
    bundle_ids: Rc<RefCell<AHashMap<RowKey, BundleId>>>,
}

impl Default for LeftListShared {
    fn default() -> Self {
        Self {
            targets: Vec::new(),
            active_target: None,
            bundle_ids: Rc::new(RefCell::new(AHashMap::new())),
        }
    }
}

pub struct LeftListSyncInput<'a> {
    pub book: &'a AddressBookDocument,
    pub engine: &'a WalletEngine,
    pub projection: &'a MasterProjection,
    pub proj_rev: u64,
    pub data_rev: u64,
    pub active_target: Option<&'a DetailTarget>,
    pub search_query: &'a str,
    pub stream_lookup: &'a dyn Fn(EvmAddress) -> WalletStreamStatus,
    pub now_ms: i64,
    pub scroll_y: f32,
    pub lang: &'a LanguageState,
}

pub struct LeftListView {
    root: NodeId,
    add_btn: ButtonHandle,
    search_input: SearchInputHandle,
    list: VirtualListHandle<LeftListRowKey, LeftListRowSlot>,
    keys_scratch: Vec<LeftListRowKey>,
    shared: Rc<RefCell<LeftListShared>>,
    actions: ActionSink,
    dispatcher: Dispatcher,
    last_locale: Option<Locale>,
    last_synced_proj_rev: u64,
    visible: bool,
}

impl LeftListView {
    pub fn mount(
        parent: NodeId,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        actions: &ActionSink,
        dispatcher: &Dispatcher,
    ) -> Self {
        let tr = lang.translate();
        let shared = Rc::new(RefCell::new(LeftListShared::default()));

        let root = ctx.mount_box(parent, left_list_visible_layout(), VisualStyle::default());
        ctx.set_a11y(
            root,
            accesskit::Role::Navigation,
            tr.text("widget.hyperliquid_wallet.overview.section_wallets"),
            None,
        );

        let (_tb_root, tb_row) = PaneToolbar::new().mount(ctx, root);

        let a_add = Rc::clone(actions);
        let d_add = dispatcher.clone();
        let add_tip = tr.text("widget.hyperliquid_wallet.overview.add_manage");
        let add_btn = Button::icon(IconName::Plus, add_tip.clone())
            .size(ControlSize::Xs)
            .mount_with(ctx, tb_row, move || {
                push_action(&a_add, &d_add, ViewAction::OpenManageModal);
            });
        ctx.window.set_tooltip(add_btn.root(), Some(add_tip));

        let search_wrap = ctx.mount_box(
            tb_row,
            LayoutStyle::default()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_width(px(0.0)),
            VisualStyle::default(),
        );
        let a_srch = Rc::clone(actions);
        let d_srch = dispatcher.clone();
        let search_input = SearchInput::new("")
            .size(ControlSize::Xs)
            .placeholder(tr.text("widget.hyperliquid_wallet.overview.search_placeholder"))
            .mount_with(
                ctx,
                search_wrap,
                move |q| {
                    push_action(&a_srch, &d_srch, ViewAction::LeftListSearchChanged(q));
                },
                |_| {},
            );

        let list_host = ctx.mount_box(
            root,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_height(px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let sh_click = Rc::clone(&shared);
        let a_click = Rc::clone(actions);
        let d_click = dispatcher.clone();
        let sh_act = Rc::clone(&shared);
        let a_act = Rc::clone(actions);
        let d_act = dispatcher.clone();
        let sh_ctx = Rc::clone(&shared);
        let a_ctx = Rc::clone(actions);
        let d_ctx = dispatcher.clone();
        let a_sc = Rc::clone(actions);
        let d_sc = dispatcher.clone();

        let cfg = VirtualListConfig::<LeftListRowKey>::new(
            tr.text("widget.hyperliquid_wallet.overview.section_wallets"),
        )
        .extent(RowExtent::Uniform(LEFT_LIST_ROW_H_PX))
        .overscan(1)
        .hover_overlay(HoverOverlay::SingleRow)
        .on_click(move |key, row_idx, kind| {
            if !matches!(kind, RowClickKind::Primary | RowClickKind::DoubleClick) {
                return;
            }
            if let LeftListRowKey::Section(cat) = *key {
                push_action(
                    &a_click,
                    &d_click,
                    ViewAction::ToggleMasterCategoryCollapsed(cat),
                );
                return;
            }
            let st = sh_click.borrow();
            let target = st.targets.get(row_idx).cloned().flatten();
            let is_same = target.is_some() && target == st.active_target;
            drop(st);
            if let Some(target) = target
                && !is_same
            {
                push_action(&a_click, &d_click, ViewAction::OpenDetail(target));
            }
        })
        .on_activate(move |key, row_idx| {
            if let LeftListRowKey::Section(cat) = *key {
                push_action(
                    &a_act,
                    &d_act,
                    ViewAction::ToggleMasterCategoryCollapsed(cat),
                );
                return;
            }
            let st = sh_act.borrow();
            let target = st.targets.get(row_idx).cloned().flatten();
            let is_same = target.is_some() && target == st.active_target;
            drop(st);
            if let Some(target) = target
                && !is_same
            {
                push_action(&a_act, &d_act, ViewAction::OpenDetail(target));
            }
        })
        .on_context_menu(move |_, row_idx, pos| {
            let target = sh_ctx.borrow().targets.get(row_idx).cloned().flatten();
            if let Some(target) = target {
                push_action(&a_ctx, &d_ctx, ViewAction::OpenContextMenu { target, pos });
            }
        })
        .on_scroll(move |off| {
            push_action(&a_sc, &d_sc, ViewAction::LeftListScrollTo(off));
        });

        let list = VirtualList::<LeftListRowKey, LeftListRowSlot>::mount(ctx, list_host, cfg);

        Self {
            root,
            add_btn,
            search_input,
            list,
            keys_scratch: Vec::with_capacity(96),
            shared,
            actions: Rc::clone(actions),
            dispatcher: dispatcher.clone(),
            last_locale: Some(lang.current()),
            last_synced_proj_rev: u64::MAX,
            visible: true,
        }
    }

    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn list_root(&self) -> NodeId {
        self.list.root()
    }

    pub fn search_input(&self) -> &SearchInputHandle {
        &self.search_input
    }

    pub fn scroll_y(&self) -> f32 {
        self.list.scroll_y()
    }

    pub fn set_scroll_y(&mut self, window: &mut Window, y: f32) {
        self.list.set_scroll_y(window, y);
    }

    pub fn set_visible(&mut self, _window: &mut Window, visible: bool) {
        self.visible = visible;
    }

    pub fn set_viewport_height_hint(&mut self, height: Option<f32>) {
        self.list.set_viewport_height_hint(height);
    }

    pub fn sync(&mut self, ctx: &mut UiContext<'_>, input: LeftListSyncInput<'_>) {
        if !self.visible {
            return;
        }

        let tr = input.lang.translate();
        if self.last_locale != Some(input.lang.current()) {
            self.last_locale = Some(input.lang.current());
            let tip = tr.text("widget.hyperliquid_wallet.overview.add_manage");
            self.add_btn.set_label(ctx.window, tip.clone());
            ctx.window.set_tooltip(self.add_btn.root(), Some(tip));
            self.search_input.set_placeholder(
                ctx.window,
                tr.text("widget.hyperliquid_wallet.overview.search_placeholder"),
                &ctx.theme,
            );
        }
        if self.search_input.value(ctx.window).as_str() != input.search_query {
            self.search_input
                .set_value(ctx.window, input.search_query, false);
        }

        if self.last_synced_proj_rev != input.proj_rev {
            self.last_synced_proj_rev = input.proj_rev;
            self.keys_scratch.clear();
            {
                let mut st = self.shared.borrow_mut();
                st.targets.clear();
                st.active_target = input.active_target.cloned();
                let bundle_ids_rc = Rc::clone(&st.bundle_ids);
                let mut bmap = bundle_ids_rc.borrow_mut();
                bmap.clear();

                for &rref in &input.projection.rows {
                    match rref {
                        MasterRowRef::SectionHeader { category, .. } => {
                            self.keys_scratch.push(LeftListRowKey::Section(category));
                            st.targets.push(None);
                        }
                        MasterRowRef::Bundle { bundle_idx, .. } => {
                            let Some(bundle) = input.book.bundles.get(bundle_idx) else {
                                self.keys_scratch
                                    .push(LeftListRowKey::Bundle(RowKey(bundle_idx as u64)));
                                st.targets.push(None);
                                continue;
                            };
                            let rk = RowKey::bundle(bundle.id.as_str());
                            bmap.insert(rk, bundle.id.clone());
                            self.keys_scratch.push(LeftListRowKey::Bundle(rk));
                            st.targets
                                .push(Some(DetailTarget::Bundle(bundle.id.clone())));
                        }
                        MasterRowRef::Wallet { wallet_idx, .. } => {
                            let Some(entry) = input.book.wallets.get(wallet_idx) else {
                                self.keys_scratch.push(LeftListRowKey::Wallet(
                                    EvmAddress::from_bytes([0u8; 20]),
                                ));
                                st.targets.push(None);
                                continue;
                            };
                            self.keys_scratch
                                .push(LeftListRowKey::Wallet(entry.address));
                            st.targets.push(Some(DetailTarget::Wallet {
                                address: entry.address,
                            }));
                        }
                        MasterRowRef::SubAccount { parent, sub, .. } => {
                            self.keys_scratch
                                .push(LeftListRowKey::SubAccount { parent, sub });
                            st.targets
                                .push(Some(DetailTarget::SubAccount { parent, sub }));
                        }
                    }
                }
            }

            if self.keys_scratch.is_empty() {
                self.list.set_overlay_state(
                    ctx.window,
                    ListOverlayState::Empty {
                        title: tr.text("widget.hyperliquid_wallet.overview.empty_search"),
                        detail: SmolStr::default(),
                    },
                );
            } else {
                self.list
                    .set_overlay_state(ctx.window, ListOverlayState::Ready);
            }
        } else {
            self.shared.borrow_mut().active_target = input.active_target.cloned();
        }

        if (self.list.scroll_y() - input.scroll_y).abs() > 0.01 {
            self.list.set_scroll_y(ctx.window, input.scroll_y);
        }

        let bundle_ids_rc = Rc::clone(&self.shared.borrow().bundle_ids);
        let mut bind_ctx = LeftListBindCtx {
            book: input.book,
            engine: input.engine,
            active_target: input.active_target,
            stream_lookup: input.stream_lookup,
            now_ms: input.now_ms,
            data_rev: input.data_rev,
            lang: input.lang,
            actions: &self.actions,
            dispatcher: &self.dispatcher,
            bundle_ids: &bundle_ids_rc,
        };
        let proj_rows = &input.projection.rows;
        self.list.sync_uniform(
            ctx,
            &self.keys_scratch,
            |row_idx| proj_rows[row_idx],
            &mut bind_ctx,
        );
    }

    pub fn on_theme_or_locale(&mut self, ctx: &mut UiContext<'_>, lang: &LanguageState) {
        self.add_btn.sync_theme(ctx.window, &ctx.theme);
        self.list.sync_theme(ctx.window, &ctx.theme);
        self.last_locale = None;
        let tip = lang.text("widget.hyperliquid_wallet.overview.add_manage");
        self.add_btn.set_label(ctx.window, tip.clone());
        ctx.window.set_tooltip(self.add_btn.root(), Some(tip));
        self.search_input.set_placeholder(
            ctx.window,
            lang.text("widget.hyperliquid_wallet.overview.search_placeholder"),
            &ctx.theme,
        );
    }
}

fn left_list_visible_layout() -> LayoutStyle {
    LayoutStyle::default()
        .column()
        .width(px(LEFT_LIST_WIDTH_PX))
        .height_percent(1.0)
        .flex_shrink(0.0)
        .overflow_hidden()
}

fn signed_color(val: f64, theme: &Theme, neutral: Color) -> Color {
    if val > 0.0 {
        theme.palette.market_up
    } else if val < 0.0 {
        theme.palette.market_down
    } else {
        neutral
    }
}

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use i18n::{locale::Locale, translate::Translate};
use kytrix_model::session::{AuthSessionState, OAuthProvider, PlanCode, SessionEntitlements};
use smol_str::{SmolStr, format_smolstr};
use ui::{
    app::Window,
    chart::{ChartContent, ChartLayer, PolylineLayer},
    controls::{
        button::{Button, ButtonHandle, ButtonTone},
        feedback::{Badge, BadgeHandle, BadgeTone},
        forms::SectionCard,
        overlay::{Popover, PopoverHandle},
    },
    interaction::{PopupAlign, PopupPlacement, PopupSide},
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        interactive::{attach_row_motion, wire_click_handler},
    },
    math::{LogicalEdges, LogicalPoint, LogicalRect, ScaleFactor, clamp_f32, px},
    resources::{ImageContent, ImageFit, ResourceId},
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextOverflow, TextWrap},
    theme::{ControlSize, IconSize, TextRole, Theme, ThemeConfig},
    tree::{FocusPolicy, NodeId},
};

use crate::{
    app::avatar::{AvatarController, display_name_or_id},
    chrome::titlebar::TITLEBAR_INSET_X_PX,
};

pub const KYTRIX_POPOVER_WIDTH: f32 = 264.0;
const KYTRIX_AVATAR_SIZE_PX: f32 = 56.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum KytrixPopoverAction {
    OpenAccountSettings,
    StartSignIn,
    OpenSettings,
    OpenUpdater,
}

pub struct KytrixPopoverInput<'a> {
    pub anchor: Option<NodeId>,
    pub auth_state: &'a AuthSessionState,
    pub entitlements: Option<&'a SessionEntitlements>,
    pub avatar: &'a mut AvatarController,
    pub pkg_version: &'a str,
    pub has_actionable_update: bool,
    pub update_version_label: Option<&'a str>,
    pub tr: &'a Translate,
    pub animate_enter: bool,
}

pub const fn provider_brand_icon(provider: OAuthProvider) -> IconName {
    match provider {
        OAuthProvider::Google => IconName::BrandGoogle,
        OAuthProvider::GitHub => IconName::BrandGitHub,
        OAuthProvider::Microsoft => IconName::BrandMicrosoft,
        OAuthProvider::Telegram => IconName::BrandTelegram,
        OAuthProvider::Discord => IconName::BrandDiscord,
        OAuthProvider::X => IconName::BrandX,
    }
}

fn oauth_provider_label(provider: OAuthProvider, tr: &Translate) -> SmolStr {
    let key = match provider {
        OAuthProvider::Google => "shell.settings.oauth_providers.google",
        OAuthProvider::GitHub => "shell.settings.oauth_providers.github",
        OAuthProvider::Microsoft => "shell.settings.oauth_providers.microsoft",
        OAuthProvider::Telegram => "shell.settings.oauth_providers.telegram",
        OAuthProvider::Discord => "shell.settings.oauth_providers.discord",
        OAuthProvider::X => "shell.settings.oauth_providers.x",
    };
    tr.text(key)
}

fn plan_badge_spec(plan: PlanCode) -> (SmolStr, BadgeTone) {
    match plan {
        PlanCode::Free => (SmolStr::new_static("Free"), BadgeTone::Success),
        PlanCode::Plus => (SmolStr::new_static("Plus"), BadgeTone::Info),
        PlanCode::Pro => (SmolStr::new_static("Pro"), BadgeTone::Accent),
    }
}

fn signed_out_kind(auth_state: &AuthSessionState) -> u8 {
    match auth_state {
        AuthSessionState::Invalidated => 1,
        AuthSessionState::RefreshOutcomeUnknown => 2,
        AuthSessionState::SignedOut | AuthSessionState::SignedIn(_) => 0,
    }
}

fn signed_out_subtitle(kind: u8, tr: &Translate) -> SmolStr {
    match kind {
        1 => tr.text("error.account.invalid_grant"),
        2 => tr.text("error.account.refresh_unknown"),
        _ => tr.text("shell.settings.account_card_signed_out_sub"),
    }
}

struct SignedInNodes {
    avatar_node: NodeId,
    plan_badge: BadgeHandle,
    display_name_node: NodeId,
    channel_row_node: NodeId,
    channel_icon_node: NodeId,
    channel_handle_node: NodeId,
    last_avatar_gen: u64,
    last_avatar_res_id: ResourceId,
    last_avatar_url: Option<SmolStr>,
    last_scale: ScaleFactor,
    last_plan: PlanCode,
    last_display_name: SmolStr,
    last_provider: Option<OAuthProvider>,
    last_handle: SmolStr,
    last_has_channel: bool,
}

struct SignedOutNodes {
    subtitle_node: NodeId,
    sign_in_btn: ButtonHandle,
    last_state_kind: u8,
}

struct KytrixPopoverBody {
    theme: ThemeConfig,
    locale: Locale,
    is_signed_in: bool,
    section_node: NodeId,
    signed_in: Option<SignedInNodes>,
    signed_out: Option<SignedOutNodes>,
    settings_btn: ButtonHandle,
    version_text_node: NodeId,
    update_btn: ButtonHandle,
    update_btn_visible_layout: LayoutStyle,
    last_has_update: bool,
    last_update_version: SmolStr,
    last_pkg_version: SmolStr,
}

pub struct KytrixPopover {
    popover_handle: Option<PopoverHandle>,
    popover_gen: Rc<Cell<u64>>,
    open: Rc<Cell<bool>>,
    body: Option<KytrixPopoverBody>,
    last_shell_theme: Option<ThemeConfig>,
    last_anchor_placement: Option<(NodeId, LogicalRect)>,
    actions: Rc<RefCell<Vec<KytrixPopoverAction>>>,
}

impl Default for KytrixPopover {
    fn default() -> Self {
        Self::new()
    }
}

impl KytrixPopover {
    pub fn new() -> Self {
        Self {
            popover_handle: None,
            popover_gen: Rc::new(Cell::new(0)),
            open: Rc::new(Cell::new(false)),
            body: None,
            last_shell_theme: None,
            last_anchor_placement: None,
            actions: Rc::new(RefCell::new(Vec::new())),
        }
    }

    pub fn is_open(&self) -> bool {
        self.open.get()
    }

    pub fn open(&mut self) {
        self.open.set(true);
    }

    pub fn close(&mut self) {
        self.open.set(false);
    }

    pub fn set_open(&mut self, open: bool) {
        self.open.set(open);
    }

    pub fn toggle(&mut self) {
        self.open.set(!self.open.get());
    }

    pub fn handle_escape(&mut self) -> bool {
        if !self.open.get() {
            return false;
        }
        self.open.set(false);
        true
    }

    pub fn dismiss(&mut self, window: &mut Window) -> bool {
        self.open.set(false);
        self.body = None;
        self.last_shell_theme = None;
        self.last_anchor_placement = None;
        if let Some(handle) = self.popover_handle.take() {
            self.popover_gen
                .set(self.popover_gen.get().wrapping_add(1).max(1));
            handle.dismiss(window);
            true
        } else {
            false
        }
    }

    pub fn drain_actions(&self) -> Vec<KytrixPopoverAction> {
        std::mem::take(&mut *self.actions.borrow_mut())
    }

    pub fn active_card_node(&self) -> Option<NodeId> {
        self.popover_handle.map(|h| h.panel())
    }

    pub fn card_node(&self) -> Option<NodeId> {
        self.body.as_ref().map(|b| b.section_node)
    }

    pub fn avatar_node(&self) -> Option<NodeId> {
        self.body
            .as_ref()
            .and_then(|b| b.signed_in.as_ref())
            .map(|s| s.avatar_node)
    }

    pub fn badge_node(&self) -> Option<NodeId> {
        self.body
            .as_ref()
            .and_then(|b| b.signed_in.as_ref())
            .map(|s| s.plan_badge.root())
    }

    pub fn display_name_node(&self) -> Option<NodeId> {
        self.body
            .as_ref()
            .and_then(|b| b.signed_in.as_ref())
            .map(|s| s.display_name_node)
    }

    pub fn channel_row_node(&self) -> Option<NodeId> {
        self.body
            .as_ref()
            .and_then(|b| b.signed_in.as_ref())
            .and_then(|s| s.last_has_channel.then_some(s.channel_row_node))
    }

    pub fn channel_icon_node(&self) -> Option<NodeId> {
        self.body
            .as_ref()
            .and_then(|b| b.signed_in.as_ref())
            .and_then(|s| s.last_has_channel.then_some(s.channel_icon_node))
    }

    pub fn channel_handle_node(&self) -> Option<NodeId> {
        self.body
            .as_ref()
            .and_then(|b| b.signed_in.as_ref())
            .and_then(|s| s.last_has_channel.then_some(s.channel_handle_node))
    }

    pub fn sign_in_button_node(&self) -> Option<NodeId> {
        self.body
            .as_ref()
            .and_then(|b| b.signed_out.as_ref())
            .map(|s| s.sign_in_btn.root())
    }

    pub fn settings_button_node(&self) -> Option<NodeId> {
        self.body.as_ref().map(|b| b.settings_btn.root())
    }

    pub fn version_text_node(&self) -> Option<NodeId> {
        self.body
            .as_ref()
            .and_then(|b| (!b.last_has_update).then_some(b.version_text_node))
    }

    pub fn update_button_node(&self) -> Option<NodeId> {
        self.body
            .as_ref()
            .and_then(|b| b.last_has_update.then_some(b.update_btn.root()))
    }

    pub fn sync(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        input: KytrixPopoverInput<'_>,
    ) -> bool {
        if !self.open.get() {
            let had_handle = self.popover_handle.is_some();
            if had_handle {
                let _ = self.dismiss(window);
            } else {
                self.body = None;
                self.last_shell_theme = None;
                self.last_anchor_placement = None;
            }
            return had_handle;
        }

        let mut dirty = false;
        let shell_missing = self
            .popover_handle
            .is_none_or(|h| !window.is_alive(h.panel()));

        let card = if shell_missing {
            self.body = None;
            self.last_anchor_placement = None;
            let Some(anchor_node) = input.anchor.filter(|&n| window.is_alive(n)) else {
                return false;
            };
            if let Some(prev) = self.popover_handle.take() {
                self.popover_gen
                    .set(self.popover_gen.get().wrapping_add(1).max(1));
                prev.dismiss(window);
            }
            let my_gen = self.popover_gen.get().wrapping_add(1).max(1);
            self.popover_gen.set(my_gen);
            let gen_ref = Rc::clone(&self.popover_gen);
            let open_ref = Rc::clone(&self.open);
            let anchor_rect = window.node_screen_rect(anchor_node);

            let mut ctx = UiContext::new(window, Arc::clone(theme));
            let handle = Popover::new()
                .side(PopupSide::Bottom)
                .align(PopupAlign::End)
                .offset(4.0)
                .margin(TITLEBAR_INSET_X_PX)
                .width(px(KYTRIX_POPOVER_WIDTH))
                .padding(LogicalEdges::all(theme.spacing.sm))
                .animate_enter(input.animate_enter)
                .a11y_label(input.tr.text("shell.kytrix_menu.title"))
                .open_anchored(
                    &mut ctx,
                    anchor_node,
                    |_, _| {},
                    Some(Box::new(move |_, _| {
                        if gen_ref.get() == my_gen {
                            open_ref.set(false);
                        }
                    })),
                );
            self.popover_handle = Some(handle);
            self.last_shell_theme = Some(theme.config);
            self.last_anchor_placement = Some((anchor_node, anchor_rect));
            dirty = true;
            handle.panel()
        } else {
            let handle = self.popover_handle.expect("alive popover");
            if let Some(anchor_node) = input.anchor.filter(|&n| window.is_alive(n)) {
                let anchor_rect = window.node_screen_rect(anchor_node);
                if self.last_anchor_placement != Some((anchor_node, anchor_rect)) {
                    window.set_overlay_placement(
                        handle.id(),
                        Some(anchor_node),
                        Some(PopupPlacement {
                            anchor: anchor_rect,
                            side: PopupSide::Bottom,
                            align: PopupAlign::End,
                            offset: 4.0,
                            margin: TITLEBAR_INSET_X_PX,
                        }),
                    );
                    self.last_anchor_placement = Some((anchor_node, anchor_rect));
                    dirty = true;
                }
            }
            if self.last_shell_theme != Some(theme.config) {
                self.last_shell_theme = Some(theme.config);
                window.mark_scene_dirty();
                dirty = true;
            }
            handle.panel()
        };

        let locale = input.tr.locale();
        let is_signed_in = matches!(input.auth_state, AuthSessionState::SignedIn(_));
        let need_rebuild = self.body.as_ref().is_none_or(|b| {
            b.theme != theme.config
                || b.locale != locale
                || b.is_signed_in != is_signed_in
                || !window.is_alive(b.section_node)
        });

        if need_rebuild {
            if let Some(prev) = &self.body
                && prev.locale != locale
            {
                window.set_a11y_label(card, input.tr.text("shell.kytrix_menu.title"));
            }
            let mut ctx = UiContext::new(window, Arc::clone(theme));
            ctx.clear_children(card);
            self.body = Some(mount_kytrix_popover_body(
                &mut ctx,
                card,
                input,
                &self.open,
                &self.actions,
            ));
            ctx.window.mark_scene_dirty();
            return true;
        }

        let body = self.body.as_mut().expect("alive kytrix popover body");
        let patched = patch_kytrix_popover_body(window, theme, body, input);
        if patched {
            window.mark_scene_dirty();
            dirty = true;
        }
        dirty
    }
}

fn mount_kytrix_popover_body(
    ctx: &mut UiContext<'_>,
    card: NodeId,
    input: KytrixPopoverInput<'_>,
    open_flag: &Rc<Cell<bool>>,
    actions: &Rc<RefCell<Vec<KytrixPopoverAction>>>,
) -> KytrixPopoverBody {
    let theme = Arc::clone(&ctx.theme);
    let p = theme.palette;
    let sp = theme.spacing;
    let tr = input.tr;

    let section_node = SectionCard::new()
        .padding(LogicalEdges::all(sp.md))
        .gap(sp.xs)
        .mount(ctx, card);

    let (is_signed_in, signed_in, signed_out) = match input.auth_state {
        AuthSessionState::SignedIn(identity) => {
            ctx.set_cursor(section_node, Cursor::Pointer);
            ctx.set_focusable(section_node, FocusPolicy::TabStop);
            ctx.set_a11y(
                section_node,
                accesskit::Role::Button,
                tr.text("shell.settings.account_title"),
                None,
            );
            attach_row_motion(ctx, section_node, p.section_card, false);
            let q_acc = Rc::clone(actions);
            let open_acc = Rc::clone(open_flag);
            wire_click_handler(ctx, section_node, false, move || {
                q_acc
                    .borrow_mut()
                    .push(KytrixPopoverAction::OpenAccountSettings);
                open_acc.set(false);
            });

            let col = ctx.mount_box(
                section_node,
                LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .align_center()
                    .gap(px(0.0), sp.xs),
                VisualStyle::default(),
            );
            ctx.window.set_pointer_transparent(col, true);

            let scale = ctx.window.scale();
            let avatar_gen = input.avatar.avatar_gen();
            let (avatar_res_id, avatar_img) =
                input
                    .avatar
                    .resolve_for_identity(identity, KYTRIX_AVATAR_SIZE_PX, scale);
            let avatar_content =
                ImageContent::new(avatar_res_id, avatar_img).with_fit(ImageFit::Cover);
            let avatar_node = ctx.mount_image(
                col,
                avatar_content,
                LayoutStyle::default()
                    .size(px(KYTRIX_AVATAR_SIZE_PX), px(KYTRIX_AVATAR_SIZE_PX))
                    .flex_shrink(0.0),
                theme.radius.pill,
            );
            ctx.window.set_pointer_transparent(avatar_node, true);

            let effective_plan = input.entitlements.map_or(identity.plan, |ent| ent.plan);
            let (plan_label, plan_tone) = plan_badge_spec(effective_plan);
            let plan_badge = Badge::new(plan_label).tone(plan_tone).mount(ctx, col);
            ctx.window.set_pointer_transparent(plan_badge.root(), true);

            let display_name = SmolStr::new(display_name_or_id(identity));
            let name_style = theme
                .text_style(TextRole::SectionTitle, p.text_primary)
                .with_wrap(TextWrap::NoWrap)
                .with_overflow(TextOverflow::Ellipsis)
                .with_max_lines(Some(1));
            let display_name_node = ctx.mount_text_styled(
                col,
                display_name.clone(),
                name_style,
                LayoutStyle::default().max_size(px(KYTRIX_POPOVER_WIDTH - 40.0), px(24.0)),
            );
            ctx.window.set_pointer_transparent(display_name_node, true);

            let primary = identity.primary_identity();
            let has_channel = primary.is_some();
            let channel_row_node = ctx.mount_box(
                col,
                channel_row_layout(sp.xs, has_channel),
                VisualStyle::default(),
            );
            ctx.window.set_pointer_transparent(channel_row_node, true);

            let init_provider = primary.map(|ident| ident.provider);
            let icon_name = init_provider.map_or(IconName::BrandGoogle, provider_brand_icon);
            let channel_icon_node = Icon::new(icon_name)
                .size(IconSize::Sm.px())
                .color(p.text_secondary)
                .mount(ctx, channel_row_node);
            ctx.window.set_pointer_transparent(channel_icon_node, true);

            let init_handle = match primary {
                Some(linked) => match linked.display_handle.as_deref().map(str::trim) {
                    Some(h) if !h.is_empty() => SmolStr::new(h),
                    _ => oauth_provider_label(linked.provider, tr),
                },
                None => SmolStr::new_static(""),
            };
            let handle_style = theme
                .text_style(TextRole::Meta, p.text_secondary)
                .with_wrap(TextWrap::NoWrap)
                .with_overflow(TextOverflow::Ellipsis)
                .with_max_lines(Some(1));
            let channel_handle_node = ctx.mount_text_styled(
                channel_row_node,
                init_handle.clone(),
                handle_style,
                LayoutStyle::default().flex_shrink(1.0).min_width(px(0.0)),
            );
            ctx.window
                .set_pointer_transparent(channel_handle_node, true);

            (
                true,
                Some(SignedInNodes {
                    avatar_node,
                    plan_badge,
                    display_name_node,
                    channel_row_node,
                    channel_icon_node,
                    channel_handle_node,
                    last_avatar_gen: avatar_gen,
                    last_avatar_res_id: avatar_res_id,
                    last_avatar_url: identity.primary_avatar_url().map(SmolStr::new),
                    last_scale: scale,
                    last_plan: effective_plan,
                    last_display_name: display_name,
                    last_provider: init_provider,
                    last_handle: init_handle,
                    last_has_channel: has_channel,
                }),
                None,
            )
        }
        AuthSessionState::SignedOut
        | AuthSessionState::Invalidated
        | AuthSessionState::RefreshOutcomeUnknown => {
            let col = ctx.mount_box(
                section_node,
                LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .align_center()
                    .gap(px(0.0), sp.sm),
                VisualStyle::default(),
            );

            let icon_ring = ctx.mount_box(
                col,
                LayoutStyle::default()
                    .row()
                    .size(px(48.0), px(48.0))
                    .align_center()
                    .justify_center(),
                VisualStyle::default()
                    .with_background(p.control)
                    .with_radius(theme.radius.pill),
            );
            mount_user_silhouette(ctx, icon_ring, 24.0);

            let title_style = theme
                .text_style(TextRole::SectionTitle, p.text_primary)
                .with_align(TextAlign::Center)
                .with_wrap(TextWrap::Word);
            ctx.mount_text_styled(
                col,
                tr.text("shell.settings.account_card_signed_out"),
                title_style,
                LayoutStyle::default().width_percent(1.0),
            );

            let state_kind = signed_out_kind(input.auth_state);
            let sub_style = theme
                .text_style(TextRole::Meta, p.text_secondary)
                .with_align(TextAlign::Center)
                .with_wrap(TextWrap::Word);
            let subtitle_node = ctx.mount_text_styled(
                col,
                signed_out_subtitle(state_kind, tr),
                sub_style,
                LayoutStyle::default().width_percent(1.0),
            );

            let q_sign_in = Rc::clone(actions);
            let open_sign_in = Rc::clone(open_flag);
            let sign_in_btn = Button::new(tr.text("shell.kytrix_menu.sign_in"))
                .tone(ButtonTone::Primary)
                .size(ControlSize::Sm)
                .full_width(true)
                .mount_with(ctx, col, move || {
                    q_sign_in
                        .borrow_mut()
                        .push(KytrixPopoverAction::StartSignIn);
                    open_sign_in.set(false);
                });

            (
                false,
                None,
                Some(SignedOutNodes {
                    subtitle_node,
                    sign_in_btn,
                    last_state_kind: state_kind,
                }),
            )
        }
    };

    let footer = ctx.mount_box(
        card,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .justify_between()
            .gap(sp.sm, px(0.0))
            .flex_shrink(0.0),
        VisualStyle::default(),
    );

    let q_settings = Rc::clone(actions);
    let open_settings = Rc::clone(open_flag);
    let settings_label = tr.text("window.settings");
    let settings_btn = Button::icon(IconName::GearSix, settings_label.clone())
        .size(ControlSize::Xs)
        .tone(ButtonTone::Ghost)
        .tooltip(settings_label)
        .mount_with(ctx, footer, move || {
            q_settings
                .borrow_mut()
                .push(KytrixPopoverAction::OpenSettings);
            open_settings.set(false);
        });

    let pkg_clean = input.pkg_version.trim_start_matches(['v', 'V']);
    let ver_clean = input
        .update_version_label
        .unwrap_or(input.pkg_version)
        .trim_start_matches(['v', 'V']);

    let ver_style = theme
        .text_style(TextRole::Meta, p.text_muted)
        .with_wrap(TextWrap::NoWrap);
    let version_text_node = ctx.mount_text_styled(
        footer,
        format_smolstr!("v{pkg_clean}"),
        ver_style,
        if input.has_actionable_update {
            LayoutStyle::default().display_none()
        } else {
            LayoutStyle::default().flex_shrink(0.0)
        },
    );

    let q_update = Rc::clone(actions);
    let open_update = Rc::clone(open_flag);
    let update_label = tr.format(
        "shell.updater.new_version_button",
        &[("version", &ver_clean)],
    );
    let update_btn = Button::new(update_label)
        .tone(ButtonTone::Success)
        .size(ControlSize::Xs)
        .mount_with(ctx, footer, move || {
            q_update.borrow_mut().push(KytrixPopoverAction::OpenUpdater);
            open_update.set(false);
        });
    let update_btn_visible_layout = ctx
        .window
        .layout_style(update_btn.root())
        .unwrap_or_else(|| LayoutStyle::default().row().align_center().flex_shrink(0.0));
    if !input.has_actionable_update {
        ctx.set_layout_style(
            update_btn.root(),
            update_btn_visible_layout.clone().display_none(),
        );
    }

    KytrixPopoverBody {
        theme: theme.config,
        locale: tr.locale(),
        is_signed_in,
        section_node,
        signed_in,
        signed_out,
        settings_btn,
        version_text_node,
        update_btn,
        update_btn_visible_layout,
        last_has_update: input.has_actionable_update,
        last_update_version: SmolStr::new(ver_clean),
        last_pkg_version: SmolStr::new(pkg_clean),
    }
}

fn patch_kytrix_popover_body(
    window: &mut Window,
    theme: &Arc<Theme>,
    body: &mut KytrixPopoverBody,
    input: KytrixPopoverInput<'_>,
) -> bool {
    let mut mutated = false;
    let p = theme.palette;
    let sp = theme.spacing;

    if let Some(s) = &mut body.signed_in
        && let AuthSessionState::SignedIn(identity) = input.auth_state
    {
        let next_name = display_name_or_id(identity);
        let next_avatar_url = identity.primary_avatar_url();
        let next_scale = window.scale();
        let next_avatar_gen = input.avatar.avatar_gen();

        if s.last_display_name.as_str() != next_name {
            let _ = window.set_text(s.display_name_node, next_name);
            s.last_display_name = SmolStr::new(next_name);
            mutated = true;
        }

        if s.last_avatar_gen != next_avatar_gen
            || s.last_scale != next_scale
            || s.last_avatar_url.as_deref() != next_avatar_url
            || mutated
        {
            let (next_res_id, next_img) =
                input
                    .avatar
                    .resolve_for_identity(identity, KYTRIX_AVATAR_SIZE_PX, next_scale);
            if next_res_id != s.last_avatar_res_id
                || s.last_avatar_gen != next_avatar_gen
                || s.last_scale != next_scale
            {
                window.set_image(
                    s.avatar_node,
                    ImageContent::new(next_res_id, next_img).with_fit(ImageFit::Cover),
                );
                s.last_avatar_res_id = next_res_id;
                mutated = true;
            }
            s.last_avatar_gen = next_avatar_gen;
            s.last_scale = next_scale;
            if s.last_avatar_url.as_deref() != next_avatar_url {
                s.last_avatar_url = next_avatar_url.map(SmolStr::new);
            }
        }

        let effective_plan = input.entitlements.map_or(identity.plan, |ent| ent.plan);
        if effective_plan != s.last_plan {
            let (plan_label, plan_tone) = plan_badge_spec(effective_plan);
            s.plan_badge
                .set_content(window, plan_label, plan_tone, theme);
            s.last_plan = effective_plan;
            mutated = true;
        }

        match identity.primary_identity() {
            Some(linked) => {
                if !s.last_has_channel {
                    let _ = window
                        .set_layout_style(s.channel_row_node, channel_row_layout(sp.xs, true));
                    s.last_has_channel = true;
                    mutated = true;
                }
                if s.last_provider != Some(linked.provider) {
                    Icon::new(provider_brand_icon(linked.provider))
                        .size(IconSize::Sm.px())
                        .color(p.text_secondary)
                        .update_node(window, s.channel_icon_node, p.text_secondary);
                    s.last_provider = Some(linked.provider);
                    mutated = true;
                }
                let trimmed = linked
                    .display_handle
                    .as_deref()
                    .map(str::trim)
                    .filter(|h| !h.is_empty());
                if let Some(handle_str) = trimmed {
                    if s.last_handle.as_str() != handle_str {
                        let _ = window.set_text(s.channel_handle_node, handle_str);
                        s.last_handle = SmolStr::new(handle_str);
                        mutated = true;
                    }
                } else {
                    let fallback = oauth_provider_label(linked.provider, input.tr);
                    if s.last_handle != fallback {
                        let _ = window.set_text(s.channel_handle_node, fallback.clone());
                        s.last_handle = fallback;
                        mutated = true;
                    }
                }
            }
            None => {
                if s.last_has_channel {
                    let _ = window
                        .set_layout_style(s.channel_row_node, channel_row_layout(sp.xs, false));
                    s.last_has_channel = false;
                    s.last_provider = None;
                    s.last_handle = SmolStr::new_static("");
                    mutated = true;
                }
            }
        }
    } else if let Some(so) = &mut body.signed_out {
        let next_kind = signed_out_kind(input.auth_state);
        if next_kind != so.last_state_kind {
            let _ = window.set_text(so.subtitle_node, signed_out_subtitle(next_kind, input.tr));
            so.last_state_kind = next_kind;
            mutated = true;
        }
    }

    let pkg_clean = input.pkg_version.trim_start_matches(['v', 'V']);
    let ver_clean = input
        .update_version_label
        .unwrap_or(input.pkg_version)
        .trim_start_matches(['v', 'V']);

    if input.has_actionable_update != body.last_has_update {
        let _ = window.set_layout_style(
            body.version_text_node,
            if input.has_actionable_update {
                LayoutStyle::default().display_none()
            } else {
                LayoutStyle::default().flex_shrink(0.0)
            },
        );
        let _ = window.set_layout_style(
            body.update_btn.root(),
            if input.has_actionable_update {
                body.update_btn_visible_layout.clone()
            } else {
                body.update_btn_visible_layout.clone().display_none()
            },
        );
        body.last_has_update = input.has_actionable_update;
        mutated = true;
    }

    if input.has_actionable_update && body.last_update_version.as_str() != ver_clean {
        let lbl = input.tr.format(
            "shell.updater.new_version_button",
            &[("version", &ver_clean)],
        );
        body.update_btn.set_label(window, lbl);
        body.last_update_version = SmolStr::new(ver_clean);
        mutated = true;
    } else if !input.has_actionable_update && body.last_pkg_version.as_str() != pkg_clean {
        let _ = window.set_text(body.version_text_node, format_smolstr!("v{pkg_clean}"));
        body.last_pkg_version = SmolStr::new(pkg_clean);
        mutated = true;
    }

    mutated
}

fn channel_row_layout(gap_x: ui::math::LogicalPx, visible: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .row()
        .align_center()
        .justify_center()
        .gap(gap_x, px(0.0))
        .max_size(px(KYTRIX_POPOVER_WIDTH - 40.0), px(20.0));
    if visible { base } else { base.display_none() }
}

fn mount_user_silhouette(ctx: &mut UiContext<'_>, parent: NodeId, size: f32) -> NodeId {
    let s = size.max(12.0);
    let color = ctx.theme.palette.text_secondary;
    let sw = px(clamp_f32(1.4 * (s / 16.0), 1.1, 2.0));
    let mut content = ChartContent::default();

    let mut head = Vec::with_capacity(14);
    for i in 0..14 {
        let a = (i as f32 / 14.0) * std::f32::consts::TAU;
        head.push(LogicalPoint::new(
            px((0.50 + 0.17 * a.cos()) * s),
            px((0.34 + 0.17 * a.sin()) * s),
        ));
    }
    content.layers.push(ChartLayer::Polyline(
        PolylineLayer::new(head, sw, color).closed(true),
    ));

    let mut shoulders = Vec::with_capacity(11);
    for i in 0..=10 {
        let t = i as f32 / 10.0;
        let angle = std::f32::consts::PI + t * std::f32::consts::PI;
        shoulders.push(LogicalPoint::new(
            px((0.50 + 0.30 * angle.cos()) * s),
            px((0.84 + 0.22 * angle.sin()) * s),
        ));
    }
    content.layers.push(ChartLayer::Polyline(PolylineLayer::new(
        shoulders, sw, color,
    )));

    ctx.mount_chart(
        parent,
        content,
        LayoutStyle::default().size(px(s), px(s)).flex_shrink(0.0),
    )
}

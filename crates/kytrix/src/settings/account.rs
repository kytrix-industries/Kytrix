use std::sync::{Arc, mpsc::Sender};

use i18n::translate::Translate;
use kytrix_model::session::{
    AccountIdentity, AuthSessionState, OAuthProvider, PlanCode, PlanFeatures,
};
use smol_str::{SmolStr, format_smolstr};
use ui::{
    chart::{ChartContent, ChartLayer, PolylineLayer},
    controls::{
        button::{Button, ButtonTone},
        feedback::{AlertBanner, AlertTone, Badge, BadgeTone},
        forms::SectionCard,
        overlay::{ConfirmDialog, ModalHandle},
    },
    kit::{context::UiContext, icon::IconName, surface::Separator},
    math::{LogicalEdges, LogicalPoint, clamp_f32, px},
    resources::{ImageContent, ImageFit},
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextOverflow, TextWrap},
    theme::{ControlSize, TextRole},
    tree::NodeId,
};

use super::modal::{
    ActionQueue, AsyncResult, SettingsAction, SettingsContext, SettingsEvent, SubModal,
    push_action, strip_html_paragraph,
};
use crate::{
    app::avatar::{AvatarController, display_name_or_id},
    chrome::kytrix_popover::provider_brand_icon,
};

pub fn generate_gaze_avatar_svg(seed: &str) -> String {
    crate::app::avatar::generate_gaze_avatar_svg(seed)
}

pub fn rasterize_svg_rgba(svg: &str, size_px: u32) -> Option<(u32, u32, Vec<u8>)> {
    crate::app::avatar::rasterize_svg_rgba(svg, size_px)
}

#[derive(Clone, Debug)]
pub enum AccountAction {
    StartSignIn,
    OpenDashboard,
    RequestSignOut,
    ConfirmSignOut,
}

#[derive(Default)]
pub(super) struct AccountState {
    pub error: Option<SmolStr>,
    pub dashboard_loading: bool,
    pub sign_out_pending: bool,
}

pub(super) fn oauth_provider_label(provider: OAuthProvider, tr: &Translate) -> SmolStr {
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

pub(super) fn plan_badge(plan: PlanCode) -> (SmolStr, BadgeTone) {
    match plan {
        PlanCode::Free => (SmolStr::new_static("Free"), BadgeTone::Success),
        PlanCode::Plus => (SmolStr::new_static("Plus"), BadgeTone::Info),
        PlanCode::Pro => (SmolStr::new_static("Pro"), BadgeTone::Accent),
    }
}

pub(super) fn mount_user_silhouette(ui: &mut UiContext<'_>, parent: NodeId, size: f32) -> NodeId {
    let s = size.max(12.0);
    let color = ui.theme.palette.text_secondary;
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

    ui.mount_chart(
        parent,
        content,
        LayoutStyle::default().size(px(s), px(s)).flex_shrink(0.0),
    )
}

pub(super) fn mount_avatar_circle(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    identity: &AccountIdentity,
    avatar: &mut AvatarController,
    size_px: f32,
) -> NodeId {
    let radius = ui.theme.radius.pill;
    let scale = ui.window.scale();
    let (resource_id, image) = avatar.resolve_for_identity(identity, size_px, scale);
    let content = ImageContent::new(resource_id, image).with_fit(ImageFit::Cover);
    ui.mount_image(
        parent,
        content,
        LayoutStyle::default()
            .size(px(size_px), px(size_px))
            .flex_shrink(0.0),
        radius,
    )
}

pub(super) fn apply_action(
    action: AccountAction,
    state: &mut AccountState,
    sub_modal: &mut Option<SubModal>,
    ctx: &SettingsContext<'_>,
    async_tx: &Sender<AsyncResult>,
    events: &mut Vec<SettingsEvent>,
) {
    match action {
        AccountAction::StartSignIn => {
            state.error = None;
            events.push(SettingsEvent::StartBrowserSignIn);
        }
        AccountAction::OpenDashboard => {
            if state.dashboard_loading {
                return;
            }
            state.error = None;
            state.dashboard_loading = true;
            let auth = Arc::clone(&ctx.services.auth);
            let tx = async_tx.clone();
            ctx.services.runtime.spawn(async move {
                let outcome = auth
                    .dashboard_handoff_url()
                    .await
                    .map_err(|err| SmolStr::new(err.to_string()));
                let _ = tx.send(AsyncResult::DashboardUrlReady(outcome));
            });
        }
        AccountAction::RequestSignOut => {
            state.error = None;
            *sub_modal = Some(SubModal::SignOutConfirm);
        }
        AccountAction::ConfirmSignOut => {
            if state.sign_out_pending {
                return;
            }
            state.sign_out_pending = true;
            *sub_modal = None;
            let auth = Arc::clone(&ctx.services.auth);
            let config = Arc::clone(&ctx.services.config);
            let tx = async_tx.clone();
            ctx.services.runtime.spawn(async move {
                let sign_out_res = auth.sign_out().await;
                let config_res = config.update(|cfg| {
                    cfg.account = None;
                    Ok(())
                });
                let result = match (sign_out_res, config_res) {
                    (Ok(()), Ok(_)) => Ok(()),
                    (Err(err), _) => Err(SmolStr::new(err.to_string())),
                    (Ok(()), Err(err)) => Err(SmolStr::new(err.to_string())),
                };
                let _ = tx.send(AsyncResult::SignOutCompleted(result));
            });
        }
    }
}

pub(super) fn mount_account(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    state: &AccountState,
    avatar: &mut AvatarController,
    ctx: &SettingsContext<'_>,
    actions: &ActionQueue,
) {
    let tr = ctx.tr;
    if let Some(err) = state.error.as_deref().or(ctx.login_error) {
        AlertBanner::new(err, AlertTone::Danger).mount(ui, parent);
    }

    match ctx.auth_state {
        AuthSessionState::SignedIn(identity) => {
            mount_signed_in_panel(
                ui,
                parent,
                SignedInView {
                    identity,
                    state,
                    ctx,
                },
                avatar,
                actions,
            );
        }
        AuthSessionState::SignedOut
        | AuthSessionState::Invalidated
        | AuthSessionState::RefreshOutcomeUnknown => {
            mount_signed_out_panel(ui, parent, ctx.auth_state, tr, actions);
        }
    }
}

fn mount_signed_out_panel(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    auth_state: &AuthSessionState,
    tr: &i18n::translate::Translate,
    actions: &ActionQueue,
) {
    let sp = ui.theme.spacing;
    match auth_state {
        AuthSessionState::Invalidated => {
            AlertBanner::new(tr.text("error.account.invalid_grant"), AlertTone::Warning)
                .mount(ui, parent);
        }
        AuthSessionState::RefreshOutcomeUnknown => {
            AlertBanner::new(tr.text("error.account.refresh_unknown"), AlertTone::Warning)
                .mount(ui, parent);
        }
        _ => {}
    }

    let card = SectionCard::new().mount(ui, parent);
    let content = ui.mount_box(
        card,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .padding(LogicalEdges::xy(sp.sm, sp.md))
            .align_center()
            .gap(px(0.0), sp.md),
        VisualStyle::default(),
    );

    let icon_ring = ui.mount_box(
        content,
        LayoutStyle::default()
            .row()
            .size(px(48.0), px(48.0))
            .align_center()
            .justify_center(),
        VisualStyle::default()
            .with_background(ui.theme.palette.control)
            .with_radius(ui.theme.radius.pill),
    );
    mount_user_silhouette(ui, icon_ring, 24.0);

    ui.mount_text(
        content,
        tr.text("shell.settings.account_card_signed_out"),
        TextRole::SectionTitle,
        ui.theme.palette.text_primary,
        LayoutStyle::default(),
    );
    ui.mount_text(
        content,
        tr.text("shell.settings.account_card_signed_out_sub"),
        TextRole::Body,
        ui.theme.palette.text_secondary,
        LayoutStyle::default(),
    );

    let sign_in_actions = actions.clone();
    Button::new(tr.text("shell.settings.sign_in_browser"))
        .tone(ButtonTone::Primary)
        .size(ControlSize::Md)
        .leading_icon(IconName::ExternalLink)
        .mount_with(ui, content, move || {
            push_action(
                &sign_in_actions,
                SettingsAction::Account(AccountAction::StartSignIn),
            );
        });
}

struct SignedInView<'a> {
    identity: &'a AccountIdentity,
    state: &'a AccountState,
    ctx: &'a SettingsContext<'a>,
}

fn mount_signed_in_panel(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    view: SignedInView<'_>,
    avatar: &mut AvatarController,
    actions: &ActionQueue,
) {
    let SignedInView {
        identity,
        state,
        ctx,
    } = view;
    let entitlements = ctx.entitlements;
    let tr = ctx.tr;
    let sp = ui.theme.spacing;
    let profile_card = SectionCard::new().mount(ui, parent);
    let top_row = ui.mount_box(
        profile_card,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .gap(sp.lg, px(0.0)),
        VisualStyle::default(),
    );
    mount_avatar_circle(ui, top_row, identity, avatar, 56.0);

    let info_col = ui.mount_box(
        top_row,
        LayoutStyle::default()
            .column()
            .flex_grow(1.0)
            .min_width(px(0.0))
            .gap(px(0.0), sp.xs),
        VisualStyle::default(),
    );
    let title_row = ui.mount_box(
        info_col,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .gap(sp.sm, px(0.0)),
        VisualStyle::default(),
    );
    let title_style = ui
        .theme
        .text_style(TextRole::SectionTitle, ui.theme.palette.text_primary)
        .with_wrap(TextWrap::NoWrap)
        .with_overflow(TextOverflow::Ellipsis)
        .with_max_lines(Some(1));
    ui.mount_text_styled(
        title_row,
        display_name_or_id(identity),
        title_style,
        LayoutStyle::default().flex_shrink(1.0).min_width(px(0.0)),
    );

    let effective_plan = entitlements.map_or(identity.plan, |ent| ent.plan);
    let (plan_label, plan_tone) = plan_badge(effective_plan);
    Badge::new(plan_label).tone(plan_tone).mount(ui, title_row);

    if !identity.display_name.trim().is_empty() {
        let id_style = ui
            .theme
            .text_style(TextRole::Meta, ui.theme.palette.text_muted)
            .with_wrap(TextWrap::NoWrap)
            .with_overflow(TextOverflow::Ellipsis)
            .with_max_lines(Some(1));
        ui.mount_text_styled(
            info_col,
            identity.user_id.clone(),
            id_style,
            LayoutStyle::default().width_percent(1.0),
        );
    }

    Separator::horizontal().mount(ui, profile_card);

    let linked_col = ui.mount_box(
        profile_card,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .gap(px(0.0), sp.xs),
        VisualStyle::default(),
    );
    ui.mount_text(
        linked_col,
        tr.text("shell.settings.linked_accounts"),
        TextRole::Meta,
        ui.theme.palette.text_secondary,
        LayoutStyle::default(),
    );
    if identity.identities.is_empty() {
        ui.mount_text(
            linked_col,
            tr.text("shell.settings.no_linked_accounts"),
            TextRole::Meta,
            ui.theme.palette.text_muted,
            LayoutStyle::default(),
        );
    } else {
        let badges_wrap = ui.mount_box(
            linked_col,
            LayoutStyle::default()
                .row()
                .wrap()
                .width_percent(1.0)
                .align_center()
                .gap(sp.xs, sp.xs),
            VisualStyle::default(),
        );
        for linked in &identity.identities {
            let provider_label = oauth_provider_label(linked.provider, tr);
            let label = match linked.display_handle.as_deref().map(str::trim) {
                Some(handle) if !handle.is_empty() => {
                    format_smolstr!("{provider_label}: {handle}")
                }
                _ => provider_label,
            };
            Badge::new(label)
                .tone(BadgeTone::Neutral)
                .leading_icon(provider_brand_icon(linked.provider))
                .tabular(false)
                .mount(ui, badges_wrap);
        }
    }

    Separator::horizontal().mount(ui, profile_card);

    let btn_row = ui.mount_box(
        profile_card,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .justify_between()
            .gap(sp.sm, px(0.0)),
        VisualStyle::default(),
    );
    let dash_actions = actions.clone();
    Button::new(tr.text("shell.settings.open_dashboard"))
        .tone(ButtonTone::Default)
        .size(ControlSize::Sm)
        .leading_icon(IconName::ExternalLink)
        .disabled(state.dashboard_loading)
        .mount_with(ui, btn_row, move || {
            push_action(
                &dash_actions,
                SettingsAction::Account(AccountAction::OpenDashboard),
            );
        });

    let sign_out_actions = actions.clone();
    Button::new(tr.text("shell.settings.sign_out"))
        .tone(ButtonTone::Danger)
        .size(ControlSize::Sm)
        .disabled(state.sign_out_pending)
        .mount_with(ui, btn_row, move || {
            push_action(
                &sign_out_actions,
                SettingsAction::Account(AccountAction::RequestSignOut),
            );
        });

    let ent_card = SectionCard::new()
        .title(tr.text("shell.settings.entitlements_title"))
        .mount(ui, parent);

    let Some(ent) = entitlements else {
        ui.mount_text(
            ent_card,
            tr.text("window.account.plan_unavailable"),
            TextRole::Meta,
            ui.theme.palette.text_muted,
            LayoutStyle::default(),
        );
        return;
    };

    for (idx, spec) in PLAN_FEATURE_SPECS.iter().enumerate() {
        if idx > 0 {
            Separator::horizontal().mount(ui, ent_card);
        }
        let row = ui.mount_box(
            ent_card,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .justify_between()
                .gap(sp.md, px(0.0)),
            VisualStyle::default(),
        );
        let label_col = ui.mount_box(
            row,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .min_width(px(0.0))
                .gap(px(0.0), sp.xxs),
            VisualStyle::default(),
        );
        ui.mount_text(
            label_col,
            tr.text(spec.name_key),
            TextRole::ControlLabel,
            ui.theme.palette.text_primary,
            LayoutStyle::default(),
        );
        ui.mount_text(
            label_col,
            tr.text(spec.desc_key),
            TextRole::Meta,
            ui.theme.palette.text_muted,
            LayoutStyle::default(),
        );
        let (val_label, val_tone) = format_feature_value(&ent.features, spec.field, tr);
        Badge::new(val_label).tone(val_tone).mount(ui, row);
    }
}

#[derive(Clone, Copy)]
enum FeatureField {
    Bool(fn(&PlanFeatures) -> bool),
    Limit(fn(&PlanFeatures) -> u32),
}

struct FeatureSpec {
    name_key: &'static str,
    desc_key: &'static str,
    field: FeatureField,
}

const PLAN_FEATURE_SPECS: [FeatureSpec; 8] = [
    FeatureSpec {
        name_key: "shell.settings.features.news.name",
        desc_key: "shell.settings.features.news.desc",
        field: FeatureField::Bool(|f| f.news),
    },
    FeatureSpec {
        name_key: "shell.settings.features.market_indices.name",
        desc_key: "shell.settings.features.market_indices.desc",
        field: FeatureField::Limit(|f| f.market_indices),
    },
    FeatureSpec {
        name_key: "shell.settings.features.crypto_etf.name",
        desc_key: "shell.settings.features.crypto_etf.desc",
        field: FeatureField::Bool(|f| f.crypto_etf),
    },
    FeatureSpec {
        name_key: "shell.settings.features.economic_calendar.name",
        desc_key: "shell.settings.features.economic_calendar.desc",
        field: FeatureField::Bool(|f| f.economic_calendar),
    },
    FeatureSpec {
        name_key: "shell.settings.features.fear_and_greed.name",
        desc_key: "shell.settings.features.fear_and_greed.desc",
        field: FeatureField::Bool(|f| f.fear_and_greed),
    },
    FeatureSpec {
        name_key: "shell.settings.features.ethereum_wallet.name",
        desc_key: "shell.settings.features.ethereum_wallet.desc",
        field: FeatureField::Limit(|f| f.ethereum_wallet),
    },
    FeatureSpec {
        name_key: "shell.settings.features.solana_wallet.name",
        desc_key: "shell.settings.features.solana_wallet.desc",
        field: FeatureField::Limit(|f| f.solana_wallet),
    },
    FeatureSpec {
        name_key: "shell.settings.features.x_feed.name",
        desc_key: "shell.settings.features.x_feed.desc",
        field: FeatureField::Limit(|f| f.x_feed),
    },
];

fn format_feature_value(
    features: &PlanFeatures,
    field: FeatureField,
    tr: &Translate,
) -> (SmolStr, BadgeTone) {
    match field {
        FeatureField::Bool(get) => {
            if get(features) {
                (tr.text("common.yes"), BadgeTone::Success)
            } else {
                (tr.text("common.no"), BadgeTone::Neutral)
            }
        }
        FeatureField::Limit(get) => {
            let limit = get(features);
            if limit == 0 {
                (SmolStr::new_static("0"), BadgeTone::Neutral)
            } else {
                (format_smolstr!("{limit}"), BadgeTone::Accent)
            }
        }
    }
}

pub(super) fn mount_sign_out_confirm_dialog(
    ui: &mut UiContext<'_>,
    ctx: &SettingsContext<'_>,
    actions: &ActionQueue,
) -> ModalHandle {
    let tr = ctx.tr;
    let msg = strip_html_paragraph(tr.text("window.account.sign_out_confirm"));
    let confirm_actions = actions.clone();
    let dismiss_actions = actions.clone();
    ConfirmDialog::new(tr.text("shell.settings.sign_out"))
        .description(msg)
        .confirm_label(tr.text("shell.settings.sign_out"), ButtonTone::Danger)
        .cancel_label(tr.text("common.cancel"))
        .mount_with(
            ui,
            move || {
                push_action(
                    &confirm_actions,
                    SettingsAction::Account(AccountAction::ConfirmSignOut),
                );
            },
            || {},
            Some(Box::new(move |_, _| {
                push_action(&dismiss_actions, SettingsAction::DismissSubModal);
            })),
        )
}

use i18n::translate::Translate;
use market_model::hyperliquid::{HyperliquidUserAbstraction, HyperliquidUserRole};
use smol_str::SmolStr;
use ui::{
    app::Window,
    context::UiContext,
    controls::feedback::{Badge, BadgeHandle, BadgeTone},
    math::{LogicalEdges, px},
    style::{LayoutStyle, VisualStyle},
    theme::Theme,
    tree::NodeId,
};

use crate::{
    analytics::is_unified_or_pm,
    format::format_relative_age,
    model::{EffectiveStreamKind, StreamHealth, WalletAccountState, WalletStreamStatus},
};

pub const STREAM_BADGE_H_PX: f32 = 16.0;
pub const STREAM_BADGE_W_PX: f32 = 40.0;
pub const META_BADGE_H_PX: f32 = 16.0;
pub const META_BADGE_W_PX: f32 = 34.0;

pub struct StreamBadge {
    badge: BadgeHandle,
    last_label: SmolStr,
    last_tone: BadgeTone,
    last_tooltip: SmolStr,
    visible: bool,
}

impl StreamBadge {
    pub fn mount(ctx: &mut UiContext<'_>, parent: NodeId) -> Self {
        let initial_label = SmolStr::new_static("REST");
        let initial_tone = BadgeTone::Info;
        let badge = Badge::new(initial_label.clone())
            .tone(initial_tone)
            .fixed_width(px(STREAM_BADGE_W_PX))
            .height(px(STREAM_BADGE_H_PX))
            .mount(ctx, parent);
        Self {
            badge,
            last_label: initial_label,
            last_tone: initial_tone,
            last_tooltip: SmolStr::default(),
            visible: true,
        }
    }

    pub const fn root(&self) -> NodeId {
        self.badge.root()
    }

    pub const fn tone(&self) -> BadgeTone {
        self.last_tone
    }

    pub fn set_visible(&mut self, window: &mut Window, visible: bool) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        let root = self.badge.root();
        let _ = window.set_node_opacity_paint_only(root, if visible { 1.0 } else { 0.0 });
        window.set_pointer_transparent(root, !visible);
        window.set_a11y_hidden(root, !visible);
        if !visible && !self.last_tooltip.is_empty() {
            window.set_tooltip(root, None);
            self.last_tooltip = SmolStr::default();
        }
    }

    pub fn sync(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        status: &WalletStreamStatus,
        now_ms: i64,
        translate: &Translate,
    ) {
        self.set_visible(window, true);
        let (label_key, tone) = resolve_badge_spec(status);
        let label = translate.text(label_key);
        if self.last_label != label || self.last_tone != tone {
            self.badge.set_content(window, label.clone(), tone, theme);
            self.last_label = label;
            self.last_tone = tone;
        }
        let tip = build_stream_tooltip(status, now_ms, translate);
        if self.last_tooltip != tip {
            window.set_tooltip(self.badge.root(), Some(tip.clone()));
            self.last_tooltip = tip;
        }
    }

    pub fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        self.badge
            .set_content(window, self.last_label.clone(), self.last_tone, theme);
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MetaBadgeSpec {
    pub label_key: &'static str,
    pub tip_key: &'static str,
    pub tone: BadgeTone,
}

pub fn resolve_account_meta_badges(
    state: Option<&WalletAccountState>,
    is_sub_account: bool,
) -> (Option<MetaBadgeSpec>, Option<MetaBadgeSpec>) {
    let mode_badge = state.and_then(|st| {
        if st.abstraction == HyperliquidUserAbstraction::PortfolioMargin
            || st
                .spot_state
                .as_ref()
                .is_some_and(|s| s.portfolio_margin_enabled)
        {
            Some(MetaBadgeSpec {
                label_key: "widget.hyperliquid_wallet.stream.meta_short_pm",
                tip_key: "widget.hyperliquid_wallet.stream.meta_tip_pm",
                tone: BadgeTone::Accent,
            })
        } else if is_unified_or_pm(st.abstraction, st.spot_state.as_ref()) {
            Some(MetaBadgeSpec {
                label_key: "widget.hyperliquid_wallet.stream.meta_short_uni",
                tip_key: "widget.hyperliquid_wallet.stream.meta_tip_uni",
                tone: BadgeTone::Info,
            })
        } else {
            None
        }
    });

    let role_badge = if is_sub_account {
        Some(MetaBadgeSpec {
            label_key: "widget.hyperliquid_wallet.stream.meta_short_sub",
            tip_key: "widget.hyperliquid_wallet.stream.meta_tip_sub",
            tone: BadgeTone::Neutral,
        })
    } else {
        state.and_then(|st| match st.role {
            Some(HyperliquidUserRole::Vault) => Some(MetaBadgeSpec {
                label_key: "widget.hyperliquid_wallet.stream.meta_short_vault",
                tip_key: "widget.hyperliquid_wallet.stream.meta_tip_vault",
                tone: BadgeTone::Info,
            }),
            Some(HyperliquidUserRole::SubAccount { .. }) => Some(MetaBadgeSpec {
                label_key: "widget.hyperliquid_wallet.stream.meta_short_sub",
                tip_key: "widget.hyperliquid_wallet.stream.meta_tip_sub",
                tone: BadgeTone::Neutral,
            }),
            Some(HyperliquidUserRole::Agent { .. }) => Some(MetaBadgeSpec {
                label_key: "widget.hyperliquid_wallet.stream.meta_short_agent",
                tip_key: "widget.hyperliquid_wallet.stream.meta_tip_agent",
                tone: BadgeTone::Warning,
            }),
            _ => None,
        })
    };

    match (mode_badge, role_badge) {
        (Some(a), Some(b)) => (Some(a), Some(b)),
        (Some(a), None) => (Some(a), None),
        (None, Some(b)) => (Some(b), None),
        (None, None) => (None, None),
    }
}

struct MetaBadgeSlot {
    badge: BadgeHandle,
    visible: bool,
    last_label: SmolStr,
    last_tone: BadgeTone,
    last_tip: SmolStr,
}

impl MetaBadgeSlot {
    fn mount(ctx: &mut UiContext<'_>, parent: NodeId) -> Self {
        let badge = Badge::new(SmolStr::new_static(""))
            .tone(BadgeTone::Neutral)
            .fixed_width(px(META_BADGE_W_PX))
            .height(px(META_BADGE_H_PX))
            .mount(ctx, parent);
        let root = badge.root();
        let _ = ctx.window.set_node_opacity_paint_only(root, 0.0);
        ctx.window.set_pointer_transparent(root, true);
        ctx.window.set_a11y_hidden(root, true);
        Self {
            badge,
            visible: false,
            last_label: SmolStr::default(),
            last_tone: BadgeTone::Neutral,
            last_tip: SmolStr::default(),
        }
    }

    fn sync(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        spec: Option<MetaBadgeSpec>,
        translate: &Translate,
    ) {
        let root = self.badge.root();
        let Some(spec) = spec else {
            if self.visible {
                self.visible = false;
                let _ = window.set_node_opacity_paint_only(root, 0.0);
                window.set_pointer_transparent(root, true);
                window.set_a11y_hidden(root, true);
                if !self.last_tip.is_empty() {
                    window.set_tooltip(root, None);
                    self.last_tip = SmolStr::default();
                }
            }
            return;
        };

        if !self.visible {
            self.visible = true;
            let _ = window.set_node_opacity_paint_only(root, 1.0);
            window.set_pointer_transparent(root, false);
            window.set_a11y_hidden(root, false);
        }
        let label = translate.text(spec.label_key);
        if self.last_label != label || self.last_tone != spec.tone {
            self.badge
                .set_content(window, label.clone(), spec.tone, theme);
            self.last_label = label;
            self.last_tone = spec.tone;
        }
        let tip = translate.text(spec.tip_key);
        if self.last_tip != tip {
            window.set_tooltip(root, Some(tip.clone()));
            self.last_tip = tip;
        }
    }

    fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        self.badge
            .set_content(window, self.last_label.clone(), self.last_tone, theme);
    }
}

pub struct WalletMetaBadges {
    root: NodeId,
    slot_0: MetaBadgeSlot,
    slot_1: MetaBadgeSlot,
}

impl WalletMetaBadges {
    pub fn mount(ctx: &mut UiContext<'_>, parent: NodeId) -> Self {
        let gap = ctx.theme.spacing.xs;
        let root = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(gap, px(0.0))
                .padding(LogicalEdges::ZERO)
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let slot_0 = MetaBadgeSlot::mount(ctx, root);
        let slot_1 = MetaBadgeSlot::mount(ctx, root);
        Self {
            root,
            slot_0,
            slot_1,
        }
    }

    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub fn sync(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        state: Option<&WalletAccountState>,
        is_sub_account: bool,
        translate: &Translate,
    ) {
        let (b0, b1) = resolve_account_meta_badges(state, is_sub_account);
        self.slot_0.sync(window, theme, b0, translate);
        self.slot_1.sync(window, theme, b1, translate);
    }

    pub fn hide(&mut self, window: &mut Window, theme: &Theme, translate: &Translate) {
        self.slot_0.sync(window, theme, None, translate);
        self.slot_1.sync(window, theme, None, translate);
    }

    pub fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        self.slot_0.sync_theme(window, theme);
        self.slot_1.sync_theme(window, theme);
    }
}

pub const fn resolve_badge_spec(status: &WalletStreamStatus) -> (&'static str, BadgeTone) {
    match status.health {
        StreamHealth::Failed => (
            "widget.hyperliquid_wallet.stream.badge_failed",
            BadgeTone::Danger,
        ),
        StreamHealth::Reconnecting => (
            "widget.hyperliquid_wallet.stream.badge_reconnecting",
            BadgeTone::Warning,
        ),
        StreamHealth::Degraded => (
            "widget.hyperliquid_wallet.stream.badge_degraded",
            BadgeTone::Warning,
        ),
        StreamHealth::Connected => match status.effective {
            EffectiveStreamKind::PermanentWs | EffectiveStreamKind::TemporaryFocusWs => (
                "widget.hyperliquid_wallet.stream.badge_ws",
                BadgeTone::Success,
            ),
            EffectiveStreamKind::RestFocused | EffectiveStreamKind::RestBackground => (
                "widget.hyperliquid_wallet.stream.badge_rest",
                BadgeTone::Info,
            ),
        },
    }
}

pub fn build_stream_tooltip(
    status: &WalletStreamStatus,
    now_ms: i64,
    translate: &Translate,
) -> SmolStr {
    let age = match status.last_updated_ms {
        Some(ts) => format_relative_age(now_ms, ts, translate),
        None => SmolStr::new_static("—"),
    };
    let used = status.slot_used;
    let max = status.slot_max.max(1);

    match status.health {
        StreamHealth::Failed => {
            let cause = status.error_cause.as_deref().unwrap_or("sync error");
            translate.format(
                "widget.hyperliquid_wallet.stream.tooltip_failed",
                &[("cause", &cause)],
            )
        }
        StreamHealth::Reconnecting => translate.format(
            "widget.hyperliquid_wallet.stream.tooltip_reconnecting",
            &[("used", &used), ("max", &max)],
        ),
        StreamHealth::Degraded => translate.format(
            "widget.hyperliquid_wallet.stream.tooltip_degraded",
            &[("age", &age.as_str())],
        ),
        StreamHealth::Connected => match status.effective {
            EffectiveStreamKind::PermanentWs => translate.format(
                "widget.hyperliquid_wallet.stream.tooltip_ws_permanent",
                &[("used", &used), ("max", &max), ("age", &age.as_str())],
            ),
            EffectiveStreamKind::TemporaryFocusWs => translate.format(
                "widget.hyperliquid_wallet.stream.tooltip_ws_temp_focus",
                &[("used", &used), ("max", &max), ("age", &age.as_str())],
            ),
            EffectiveStreamKind::RestFocused => translate.format(
                "widget.hyperliquid_wallet.stream.tooltip_rest_focused",
                &[("used", &used), ("max", &max), ("age", &age.as_str())],
            ),
            EffectiveStreamKind::RestBackground => translate.format(
                "widget.hyperliquid_wallet.stream.tooltip_rest_background",
                &[("age", &age.as_str())],
            ),
        },
    }
}

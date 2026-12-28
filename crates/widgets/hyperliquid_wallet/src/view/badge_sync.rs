use i18n::translate::Translate;
use smol_str::SmolStr;
use ui::{
    animation::PropertyKind,
    app::Window,
    color::Color,
    controls::feedback::BadgeTone,
    event::PointerButton,
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::context::UiContext,
    math::px,
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextOverflow, TextStyle, TextWrap},
    theme::{TextRole, Theme},
    tree::NodeId,
};

use crate::{
    format::format_relative_age,
    model::{EffectiveStreamKind, StreamHealth, WalletStreamStatus},
    view::text_sync::{FixedBoxText, set_pointer_transparent},
};

const STREAM_BADGE_W_PX: f32 = 50.0;
const STREAM_BADGE_H_PX: f32 = 18.0;
const STREAM_DOT_PX: f32 = 6.0;
const STREAM_DOT_INSET_PX: f32 = 6.0;
const STREAM_LABEL_W_PX: f32 = 44.0;
const STREAM_DOT_TEXT_SHIFT_PX: f32 = 4.0;

fn stream_badge_colors(theme: &Theme, tone: BadgeTone) -> (Color, Color) {
    let p = theme.palette;
    match tone {
        BadgeTone::Neutral => (p.text_secondary, p.control),
        BadgeTone::Accent => (p.accent, p.accent_soft),
        BadgeTone::Success => (p.success, p.success_soft),
        BadgeTone::Up => (p.market_up, p.market_up_soft),
        BadgeTone::Down => (p.market_down, p.market_down_soft),
        BadgeTone::Warning => (p.warning, p.warning_soft),
        BadgeTone::Danger => (p.danger, p.danger_soft),
        BadgeTone::Info => (p.info, p.info_soft),
    }
}

fn stream_label_style(theme: &Theme, fg: Color) -> TextStyle {
    theme
        .text_style(TextRole::CompactLabel, fg)
        .with_align(TextAlign::Center)
        .with_wrap(TextWrap::NoWrap)
        .with_overflow(TextOverflow::Ellipsis)
        .with_max_lines(Some(1))
}

pub struct StreamBadgeSlot {
    root: NodeId,
    dot_node: NodeId,
    label: FixedBoxText,
    last_label: SmolStr,
    last_tone: BadgeTone,
    last_dot: bool,
    last_fg: Color,
    last_bg: Color,
    last_tooltip: SmolStr,
}

impl StreamBadgeSlot {
    pub fn mount(ctx: &mut UiContext<'_>, parent: NodeId) -> Self {
        let theme_arc = std::sync::Arc::clone(&ctx.theme);
        let theme: &Theme = &theme_arc;
        let initial_tone = BadgeTone::Info;
        let (fg, bg) = stream_badge_colors(theme, initial_tone);
        let radius = theme.radius.pill;

        let root = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .relative()
                .row()
                .width(px(STREAM_BADGE_W_PX))
                .height(px(STREAM_BADGE_H_PX))
                .align_center()
                .justify_center()
                .flex_shrink(0.0)
                .overflow_hidden(),
            VisualStyle::default()
                .with_background(bg)
                .with_radius(radius),
        );
        ctx.set_cursor(root, Cursor::Default);
        ctx.window.on_event(root, EventPhase::Target, |ev, _| {
            if matches!(
                ev.event,
                RoutedEvent::PointerDown {
                    button: PointerButton::Primary,
                    ..
                } | RoutedEvent::PointerUp {
                    button: PointerButton::Primary,
                    ..
                }
            ) {
                Propagation::Stop
            } else {
                Propagation::Continue
            }
        });

        let dot_node = ctx.mount_box(
            root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(STREAM_DOT_INSET_PX), px(STREAM_DOT_INSET_PX))
                .size(px(STREAM_DOT_PX), px(STREAM_DOT_PX)),
            VisualStyle::default()
                .with_background(fg)
                .with_radius(radius),
        );
        set_pointer_transparent(ctx, dot_node);
        ctx.set_a11y_hidden(dot_node, true);
        ctx.window
            .set_motion_scalar(dot_node, PropertyKind::Opacity, 0.0);

        let ts = stream_label_style(theme, fg);
        let initial_label = SmolStr::new_static("REST");
        let lbl_node = ctx.mount_text_styled(
            root,
            initial_label.clone(),
            ts.clone(),
            LayoutStyle::default()
                .width(px(STREAM_LABEL_W_PX))
                .flex_shrink(0.0),
        );
        set_pointer_transparent(ctx, lbl_node);

        Self {
            root,
            dot_node,
            label: FixedBoxText::new(lbl_node, initial_label.clone(), &ts),
            last_label: initial_label,
            last_tone: initial_tone,
            last_dot: false,
            last_fg: fg,
            last_bg: bg,
            last_tooltip: SmolStr::default(),
        }
    }

    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn tone(&self) -> BadgeTone {
        self.last_tone
    }

    pub const fn live_dot(&self) -> bool {
        self.last_dot
    }

    pub fn sync(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        status: &WalletStreamStatus,
        now_ms: i64,
        translate: &Translate,
    ) {
        let (label_key, tone, live_dot) = resolve_badge_spec(status);
        let label = translate.text(label_key);
        let (fg, bg) = stream_badge_colors(theme, tone);

        if self.last_bg != bg {
            self.last_bg = bg;
            let _ = window.set_visual_style(
                self.root,
                VisualStyle::default()
                    .with_background(bg)
                    .with_radius(theme.radius.pill),
            );
        }
        if self.last_fg != fg {
            self.last_fg = fg;
            let _ = window.set_visual_style(
                self.dot_node,
                VisualStyle::default()
                    .with_background(fg)
                    .with_radius(theme.radius.pill),
            );
        }
        if self.last_label != label || self.last_tone != tone {
            self.last_label = label.clone();
            self.last_tone = tone;
        }
        let ts = stream_label_style(theme, fg);
        self.label.sync_styled(window, label, ts);

        if self.last_dot != live_dot {
            self.last_dot = live_dot;
            window.set_motion_scalar(
                self.dot_node,
                PropertyKind::Opacity,
                if live_dot { 1.0 } else { 0.0 },
            );
            window.set_motion_scalar(
                self.label.node(),
                PropertyKind::TranslateX,
                if live_dot {
                    STREAM_DOT_TEXT_SHIFT_PX
                } else {
                    0.0
                },
            );
        }

        let tip = build_stream_tooltip(status, now_ms, translate);
        if self.last_tooltip != tip {
            window.set_tooltip(self.root, Some(tip.clone()));
            self.last_tooltip = tip;
        }
    }

    pub fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        let (fg, bg) = stream_badge_colors(theme, self.last_tone);
        self.last_fg = fg;
        self.last_bg = bg;
        let _ = window.set_visual_style(
            self.root,
            VisualStyle::default()
                .with_background(bg)
                .with_radius(theme.radius.pill),
        );
        let _ = window.set_visual_style(
            self.dot_node,
            VisualStyle::default()
                .with_background(fg)
                .with_radius(theme.radius.pill),
        );
        let ts = stream_label_style(theme, fg);
        self.label.invalidate_style();
        self.label.sync_styled(window, self.last_label.clone(), ts);
    }
}

pub const fn resolve_badge_spec(status: &WalletStreamStatus) -> (&'static str, BadgeTone, bool) {
    match status.health {
        StreamHealth::Failed => (
            "widget.hyperliquid_wallet.stream.badge_failed",
            BadgeTone::Danger,
            false,
        ),
        StreamHealth::Reconnecting => (
            "widget.hyperliquid_wallet.stream.badge_reconnecting",
            BadgeTone::Warning,
            false,
        ),
        StreamHealth::Degraded => (
            "widget.hyperliquid_wallet.stream.badge_degraded",
            BadgeTone::Warning,
            false,
        ),
        StreamHealth::Connected => match status.effective {
            EffectiveStreamKind::PermanentWs | EffectiveStreamKind::TemporaryFocusWs => (
                "widget.hyperliquid_wallet.stream.badge_ws",
                BadgeTone::Success,
                true,
            ),
            EffectiveStreamKind::RestFocused | EffectiveStreamKind::RestBackground => (
                "widget.hyperliquid_wallet.stream.badge_rest",
                BadgeTone::Info,
                false,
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
                &[("age", &age.as_str())],
            ),
            EffectiveStreamKind::RestBackground => translate.format(
                "widget.hyperliquid_wallet.stream.tooltip_rest_background",
                &[("age", &age.as_str())],
            ),
        },
    }
}

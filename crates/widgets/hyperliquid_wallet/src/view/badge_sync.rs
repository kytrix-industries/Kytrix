use i18n::translate::Translate;
use smol_str::SmolStr;
use ui::{
    app::Window,
    color::Color,
    context::UiContext,
    controls::{
        feedback::{Badge, BadgeTone},
        text::{RetainedTextHandle, RetainedTextMode},
    },
    event::PointerButton,
    interaction::{EventPhase, Propagation, RoutedEvent},
    math::{LogicalEdges, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextContent, TextOverflow, TextStyle, TextWrap},
    theme::{TextRole, Theme},
    tree::NodeId,
};

use crate::{
    format::format_relative_age,
    model::{EffectiveStreamKind, StreamHealth, WalletStreamStatus},
};

const STREAM_BADGE_H_PX: f32 = 20.0;
const STREAM_BADGE_COMPACT_W_PX: f32 = 44.0;
const STREAM_BADGE_COMPACT_MAX_CHARS: usize = 4;

fn badge_colors(theme: &Theme, tone: BadgeTone) -> (Color, Color) {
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

fn compact_root_layout() -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .width(px(STREAM_BADGE_COMPACT_W_PX))
        .height(px(STREAM_BADGE_H_PX))
        .align_center()
        .justify_center()
        .padding(LogicalEdges::xy(px(4.0), px(0.0)))
        .flex_shrink(0.0)
        .overflow_hidden()
}

fn auto_root_layout() -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .height(px(STREAM_BADGE_H_PX))
        .align_center()
        .justify_center()
        .padding(LogicalEdges::xy(px(6.0), px(0.0)))
        .flex_shrink(0.0)
}

fn badge_label_style(theme: &Theme, fg: Color) -> TextStyle {
    theme
        .text_style(TextRole::CompactLabel, fg)
        .tabular()
        .with_align(TextAlign::Center)
        .with_wrap(TextWrap::NoWrap)
        .with_overflow(TextOverflow::Ellipsis)
        .with_max_lines(Some(1))
}

pub struct StreamBadge {
    root: NodeId,
    label: RetainedTextHandle,
    compact_fixed: bool,
    last_label: SmolStr,
    last_tone: BadgeTone,
    last_bg: Color,
    last_tooltip: SmolStr,
}

impl StreamBadge {
    pub fn mount(ctx: &mut UiContext<'_>, parent: NodeId) -> Self {
        let theme_arc = std::sync::Arc::clone(&ctx.theme);
        let theme: &Theme = &theme_arc;
        let initial_label = SmolStr::new_static("REST");
        let initial_tone = BadgeTone::Info;
        let (fg, bg) = badge_colors(theme, initial_tone);

        let badge = Badge::new(initial_label.clone())
            .tone(initial_tone)
            .mount(ctx, parent);
        let root = badge.root();
        ctx.set_layout_style(root, compact_root_layout());

        let label_node = ctx
            .window
            .children(root)
            .into_iter()
            .next()
            .expect("badge label node");
        ctx.set_layout_style(label_node, LayoutStyle::default().width_percent(1.0));
        ctx.window.set_pointer_transparent(label_node, true);
        let ts = badge_label_style(theme, fg);
        let mut label = RetainedTextHandle::adopt(
            label_node,
            RetainedTextMode::FixedBox,
            TextRole::CompactLabel,
            initial_label.clone(),
            ts.clone(),
        );
        label.invalidate_style();
        label.set_text_content(ctx.window, TextContent::styled(initial_label.clone(), ts));

        ctx.set_cursor(root, Cursor::Default);
        for phase in [EventPhase::Target, EventPhase::Bubble] {
            ctx.window.on_event(root, phase, |ev, _| {
                if matches!(
                    ev.event,
                    RoutedEvent::PointerDown {
                        button: PointerButton::Primary,
                        ..
                    } | RoutedEvent::PointerUp {
                        button: PointerButton::Primary,
                        ..
                    } | RoutedEvent::Click {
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

        Self {
            root,
            label,
            compact_fixed: true,
            last_label: initial_label,
            last_tone: initial_tone,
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

    pub fn sync(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        status: &WalletStreamStatus,
        now_ms: i64,
        translate: &Translate,
    ) {
        let (label_key, tone) = resolve_badge_spec(status);
        let label = translate.text(label_key);
        if self.last_label != label || self.last_tone != tone {
            let is_compact = label.chars().count() <= STREAM_BADGE_COMPACT_MAX_CHARS;
            if self.compact_fixed != is_compact {
                self.compact_fixed = is_compact;
                let _ = window.set_layout_style(
                    self.root,
                    if is_compact {
                        compact_root_layout()
                    } else {
                        auto_root_layout()
                    },
                );
                let _ = window.set_layout_style(
                    self.label.node(),
                    if is_compact {
                        LayoutStyle::default().width_percent(1.0)
                    } else {
                        LayoutStyle::default()
                    },
                );
                self.label.invalidate_style();
            }
            let (fg, bg) = badge_colors(theme, tone);
            if self.last_bg != bg {
                self.last_bg = bg;
                let _ = window.set_visual_style(
                    self.root,
                    VisualStyle::default()
                        .with_background(bg)
                        .with_radius(theme.radius.base),
                );
            }
            let ts = badge_label_style(theme, fg);
            if !is_compact {
                self.label.invalidate_style();
            }
            self.label
                .set_text_content(window, TextContent::styled(label.clone(), ts));
            self.last_label = label;
            self.last_tone = tone;
        }

        let tip = build_stream_tooltip(status, now_ms, translate);
        if self.last_tooltip != tip {
            window.set_tooltip(self.root, Some(tip.clone()));
            self.last_tooltip = tip;
        }
    }

    pub fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        let (fg, bg) = badge_colors(theme, self.last_tone);
        self.last_bg = bg;
        let _ = window.set_visual_style(
            self.root,
            VisualStyle::default()
                .with_background(bg)
                .with_radius(theme.radius.base),
        );
        let ts = badge_label_style(theme, fg);
        self.label.invalidate_style();
        self.label
            .set_text_content(window, TextContent::styled(self.last_label.clone(), ts));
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
                &[("age", &age.as_str())],
            ),
            EffectiveStreamKind::RestBackground => translate.format(
                "widget.hyperliquid_wallet.stream.tooltip_rest_background",
                &[("age", &age.as_str())],
            ),
        },
    }
}

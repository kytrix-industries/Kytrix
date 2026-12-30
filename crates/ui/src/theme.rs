use std::sync::Arc;

use crate::{
    animation::{Easing, RepeatMode, TransitionCurve},
    color::Color,
    event::WindowBackdropMode,
    math::{LogicalPoint, LogicalPx, fin_f32, px},
    reactive::{ReactiveRuntime, Signal},
    style::{FocusRingStyle, FontFamilyRole, ShadowStyle, VisualStyle},
    text::shaper::TextStyle,
    tooltip::TooltipStyle,
};

pub const WINDOW_BACKDROP_RAW_BLUR_ALPHA: f32 = 0.76;
pub const FLOATING_BACKDROP_BLUR_PX: f32 = 32.0;
pub const MODAL_BACKDROP_BLUR_PX: f32 = 36.0;

pub(crate) fn clamp01(v: f32) -> f32 {
    fin_f32(v, 0.0).clamp(0.0, 1.0)
}

macro_rules! pub_struct {
    ($name:ident { $($f:ident : $t:ty),* $(,)? }) => {
        #[derive(Clone, Copy, Debug, PartialEq)]
        pub struct $name { $(pub $f: $t),* }
    };
}

macro_rules! default_tokens {
    ($name:ident { $($f:ident : $t:ty = $v:expr),* $(,)? }) => {
        pub_struct!($name { $($f: $t),* });
        impl Default for $name { fn default() -> Self { Self { $($f: $v),* } } }
    };
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MarketColorScheme {
    #[default]
    International,
    Asia,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ControlSize {
    Xs,
    #[default]
    Sm,
    Md,
}

impl ControlSize {
    pub const fn height(self) -> LogicalPx {
        match self {
            Self::Xs => px(24.0),
            Self::Sm => px(28.0),
            Self::Md => px(32.0),
        }
    }
    pub const fn pad_x(self) -> LogicalPx {
        match self {
            Self::Xs => px(8.0),
            Self::Sm | Self::Md => px(12.0),
        }
    }
    pub const fn text_role(self) -> TextRole {
        match self {
            Self::Xs => TextRole::CompactLabel,
            Self::Sm | Self::Md => TextRole::ControlLabel,
        }
    }
    pub const fn icon_size(self) -> IconSize {
        match self {
            Self::Xs => IconSize::Xs,
            Self::Sm | Self::Md => IconSize::Sm,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum IconSize {
    Xs,
    #[default]
    Sm,
    Md,
    Lg,
}

impl IconSize {
    pub const fn px(self) -> LogicalPx {
        match self {
            Self::Xs => px(12.0),
            Self::Sm => px(16.0),
            Self::Md => px(20.0),
            Self::Lg => px(24.0),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SurfaceRole {
    WindowBackdrop = 0,
    GlassPanel = 1,
    SectionCard = 2,
    ChromeWell = 3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ControlSurfaceRole {
    InputWell = 0,
    Control = 1,
    FlatRow = 2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum OverlaySurfaceRole {
    GlassFloating = 0,
    GlassModal = 1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TextRole {
    DisplayKpi,
    ModalTitle,
    SectionTitle,
    PanelTitle,
    Body,
    ControlLabel,
    CompactLabel,
    Numeric,
    NumericCompact,
    Meta,
    Code,
    DisplayStage,
}

default_tokens!(RadiusTokens {
    none: LogicalPx = px(0.0),
    base: LogicalPx = px(4.0),
    pill: LogicalPx = px(999.0),
});

default_tokens!(SpacingTokens {
    zero: LogicalPx = px(0.0),
    xxs: LogicalPx = px(2.0),
    xs: LogicalPx = px(4.0),
    sm: LogicalPx = px(8.0),
    md: LogicalPx = px(12.0),
    lg: LogicalPx = px(16.0),
    xl: LogicalPx = px(20.0),
    xxl: LogicalPx = px(24.0),
    xxxl: LogicalPx = px(32.0),
});

default_tokens!(ChromeHeights {
    status_bar: LogicalPx = px(24.0),
    pane_footer: LogicalPx = px(32.0),
    pane_header: LogicalPx = px(32.0),
    pane_toolbar: LogicalPx = px(32.0),
    titlebar: LogicalPx = px(36.0),
    modal_header: LogicalPx = px(44.0),
    modal_footer: LogicalPx = px(48.0),
    row_height: LogicalPx = px(28.0),
    compact_row_height: LogicalPx = px(24.0),
    control_xs: LogicalPx = px(24.0),
    control_sm: LogicalPx = px(28.0),
    control_md: LogicalPx = px(32.0),
});

default_tokens!(ControlGeometryTokens {
    check_size: LogicalPx = px(16.0),
    check_size_xs: LogicalPx = px(12.0),
    switch_width: LogicalPx = px(32.0),
    switch_width_xs: LogicalPx = px(28.0),
    switch_height: LogicalPx = px(16.0),
    switch_thumb: LogicalPx = px(12.0),
    switch_inset: LogicalPx = px(2.0),
    slider_track_height: LogicalPx = px(4.0),
    slider_thumb_size: LogicalPx = px(14.0),
    slider_thumb_size_xs: LogicalPx = px(12.0),
    slider_hit_height: LogicalPx = px(24.0),
});

const fn timed(duration_s: f64, easing: Easing) -> TransitionCurve {
    TransitionCurve::Timed {
        duration_s,
        easing,
        repeat: RepeatMode::Once,
    }
}

default_tokens!(MotionTokens {
    overlay_curve: TransitionCurve = timed(0.15, Easing::EaseOut),
    overlay_exit_curve: TransitionCurve = timed(0.11, Easing::EaseIn),
    spinner_period_s: f64 = 0.9,
    brand_loader_period_s: f64 = 1.8,
    hover_duration_s: f64 = 0.11,
    press_duration_s: f64 = 0.07,
    overlay_scale_from: f32 = 0.97,
    overlay_enter_offset_px: f32 = 4.0,
    overlay_exit_offset_px: f32 = 3.0,
});

default_tokens!(ChartGlowTokens {
    candle_width: f32 = 4.0,
    candle_alpha: f32 = 0.15,
    line_width: f32 = 4.5,
    line_alpha: f32 = 0.25,
    depth_width: f32 = 4.0,
    depth_alpha: f32 = 0.28,
    beacon_width: f32 = 6.0,
    beacon_alpha: f32 = 0.32,
    active_inner_sigma: f32 = 2.6,
    active_outer_sigma: f32 = 10.5,
    active_inner_alpha: f32 = 0.22,
    active_outer_alpha: f32 = 0.11,
    active_tip_inner_sigma: f32 = 3.2,
    active_tip_outer_sigma: f32 = 12.0,
    active_tip_inner_alpha: f32 = 0.34,
    active_tip_outer_alpha: f32 = 0.14,
    active_pulse_spread_boost: f32 = 0.35,
    active_pulse_alpha_boost: f32 = 0.58,
});

pub_struct!(FollowGroupPalette {
    foreground: Color,
    background: Color,
    border: Color,
    dot: Color,
});

const fn w(a: f32) -> Color {
    Color::WHITE.with_opacity(a)
}
const fn rgba(r: u8, g: u8, b: u8, a: f32) -> Color {
    Color::rgb8(r, g, b).with_opacity(a)
}
const fn sh(oy: f32, blur: f32, spread: f32, a: f32) -> ShadowStyle {
    ShadowStyle {
        offset: LogicalPoint::new(px(0.0), px(oy)),
        blur: px(blur),
        spread: px(spread),
        color: Color::BLACK.with_opacity(a),
    }
}
const fn h(rgb: u32) -> Color {
    Color::hex(rgb)
}
const fn fg_entry(rgb: u32) -> FollowGroupPalette {
    let c = h(rgb);
    FollowGroupPalette {
        foreground: c,
        background: c.with_opacity(0.06),
        border: c.with_opacity(0.34),
        dot: c,
    }
}

macro_rules! define_palette {
    (|$up:ident, $down:ident, $succ:ident, $warn:ident, $danger:ident, $info:ident, $accent:ident| { $($f:ident : $t:ty = $v:expr),* $(,)? }) => {
        pub_struct!(TerminalPalette { $($f: $t),* });
        impl TerminalPalette {
            pub fn resolve(market: MarketColorScheme) -> Self {
                let ($succ, $danger) = (h(0x42D696), h(0xFC929B));
                let ($up, $down) = match market {
                    MarketColorScheme::International => ($succ, $danger),
                    MarketColorScheme::Asia => ($danger, $succ),
                };
                let ($accent, $warn, $info) = (h(0xDDD6C7), h(0xECB054), h(0x90BAEE));
                Self { $($f: $v),* }
            }
        }
    };
}

define_palette! { |up, down, success, warning, danger, info, accent| {
    window_backdrop: Color = h(0x141418),
    window_backdrop_raw_blur: Color = rgba(20, 20, 24, WINDOW_BACKDROP_RAW_BLUR_ALPHA),
    glass_panel: Color = rgba(22, 22, 28, 0.54),
    chrome_well: Color = rgba(10, 10, 14, 0.28),
    chrome_well_hover: Color = rgba(10, 10, 14, 0.36),
    section_card: Color = w(0.008),
    input_well: Color = w(0.012),
    input_hover: Color = w(0.022),
    control: Color = w(0.016),
    control_hover: Color = w(0.030),
    control_press: Color = w(0.009),
    control_elevated: Color = w(0.044),
    glass_floating: Color = rgba(26, 26, 33, 0.80),
    glass_modal: Color = rgba(24, 24, 31, 0.86),
    scrim: Color = rgba(8, 8, 11, 0.56),
    hover_veil: Color = w(0.018),
    active_veil: Color = w(0.009),
    border_glass_rim: Color = w(0.032),
    border_glass_rim_floating: Color = w(0.048),
    divider: Color = w(0.05),
    grid_line: Color = w(0.035),
    text_primary: Color = h(0xF6F4EF),
    text_secondary: Color = h(0xC8C5BE),
    text_muted: Color = h(0xA3A09A),
    text_dim: Color = h(0x76736E),
    accent: Color = accent,
    accent_hover: Color = h(0xEAE4D8),
    accent_press: Color = h(0xC4BCB0),
    accent_soft: Color = accent.with_opacity(0.08),
    accent_soft_hover: Color = accent.with_opacity(0.13),
    accent_soft_press: Color = accent.with_opacity(0.05),
    accent_border: Color = accent.with_opacity(0.34),
    on_accent: Color = h(0x151311),
    focus_ring: Color = accent.with_opacity(0.68),
    success: Color = success,
    success_soft: Color = success.with_opacity(0.045),
    warning: Color = warning,
    warning_soft: Color = warning.with_opacity(0.045),
    danger: Color = danger,
    danger_soft: Color = danger.with_opacity(0.045),
    info: Color = info,
    info_soft: Color = info.with_opacity(0.045),
    market_up: Color = up,
    market_up_soft: Color = up.with_opacity(0.045),
    market_down: Color = down,
    market_down_soft: Color = down.with_opacity(0.045),
    follow_groups: [FollowGroupPalette; 9] = [
        fg_entry(0x66D2FF),
        fg_entry(0x56E0AA),
        fg_entry(0xFCD052),
        fg_entry(0xFF9FB0),
        fg_entry(0xCAB6FF),
        fg_entry(0xFFAC66),
        fg_entry(0x4EE2CF),
        fg_entry(0xF5A3FF),
        fg_entry(0xDDD6C7),
    ],
    chart_series: [Color; 6] = [h(0xE5A84B), h(0x7DA5D8), h(0xB29AF0), h(0x5CC2B6), h(0xE57A9E), h(0xA8A6A1)],
    sentiment_scale: [Color; 5] = [danger, h(0xE58E5C), warning, h(0x74C69D), success],
    severity_scale: [Color; 4] = [info, warning, h(0xE5805B), danger],
    chart_contrast_ink: Color = h(0x101216),
    media_badge_bg: Color = rgba(16, 18, 22, 0.82),
    media_badge_border: Color = w(0.14),
    shadow_floating: ShadowStyle = sh(12.0, 28.0, -2.0, 0.68),
    shadow_modal: ShadowStyle = sh(18.0, 42.0, -4.0, 0.78),
    shadow_tooltip: ShadowStyle = sh(6.0, 16.0, -2.0, 0.56),
    glow: ChartGlowTokens = ChartGlowTokens::default(),
}}

pub fn blend_over(fg: Color, bg: Color) -> Color {
    let (f, b) = (fg.to_premul_linear(), bg.to_premul_linear());
    let (fa, ba) = (clamp01(f[3]), clamp01(b[3]));
    let inv = 1.0 - fa;
    let out_a = clamp01(fa + ba * inv);
    if out_a <= 1e-6 {
        return Color::TRANSPARENT;
    }
    Color::from_linear(
        clamp01((f[0] + b[0] * inv) / out_a),
        clamp01((f[1] + b[1] * inv) / out_a),
        clamp01((f[2] + b[2] * inv) / out_a),
        out_a,
    )
}

pub fn relative_luminance(color: Color) -> f32 {
    let [r, g, b, a] = color.linear_rgba();
    if a <= 1e-6 {
        return 0.0;
    }
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

pub fn wcag_contrast_ratio(fg: Color, bg: Color) -> f32 {
    let eff = if !fg.alpha().is_finite() || fg.alpha() < 0.999 {
        blend_over(fg, bg)
    } else {
        fg
    };
    let (l1, l2) = (relative_luminance(eff), relative_luminance(bg));
    (l1.max(l2) + 0.05) / (l1.min(l2) + 0.05)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ThemeConfig {
    pub market_scheme: MarketColorScheme,
    pub reduce_motion: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    pub config: ThemeConfig,
    pub palette: TerminalPalette,
    pub radius: RadiusTokens,
    pub spacing: SpacingTokens,
    pub chrome: ChromeHeights,
    pub control_geom: ControlGeometryTokens,
    pub motion: MotionTokens,
    surfaces: [Arc<VisualStyle>; 4],
    control_surfaces: [Arc<VisualStyle>; 3],
    overlay_surfaces: [Arc<VisualStyle>; 2],
}

fn build_surfaces(p: &TerminalPalette, r: &RadiusTokens) -> [Arc<VisualStyle>; 4] {
    let v = || VisualStyle::default();
    [
        Arc::new(v()),
        Arc::new(
            v().with_background(p.glass_panel)
                .with_radius(r.base)
                .with_border(px(1.0), p.border_glass_rim),
        ),
        Arc::new(v().with_background(p.section_card).with_radius(r.base)),
        Arc::new(
            v().with_background(p.chrome_well)
                .with_radius(r.base)
                .with_border(px(1.0), p.border_glass_rim),
        ),
    ]
}

fn build_control_surfaces(p: &TerminalPalette, r: &RadiusTokens) -> [Arc<VisualStyle>; 3] {
    let v = || VisualStyle::default();
    [
        Arc::new(v().with_background(p.input_well).with_radius(r.base)),
        Arc::new(v().with_background(p.control).with_radius(r.base)),
        Arc::new(v().with_radius(r.base)),
    ]
}

fn build_overlay_surfaces(p: &TerminalPalette, r: &RadiusTokens) -> [Arc<VisualStyle>; 2] {
    let v = || VisualStyle::default();
    [
        Arc::new(
            v().with_backdrop_blur(px(FLOATING_BACKDROP_BLUR_PX))
                .with_background(p.glass_floating)
                .with_radius(r.base)
                .with_border(px(1.0), p.border_glass_rim_floating)
                .with_shadow(p.shadow_floating),
        ),
        Arc::new(
            v().with_backdrop_blur(px(MODAL_BACKDROP_BLUR_PX))
                .with_background(p.glass_modal)
                .with_radius(r.base)
                .with_border(px(1.0), p.border_glass_rim_floating)
                .with_shadow(p.shadow_modal),
        ),
    ]
}

impl Theme {
    pub fn from_config(config: ThemeConfig) -> Arc<Self> {
        let (palette, radius) = (
            TerminalPalette::resolve(config.market_scheme),
            RadiusTokens::default(),
        );
        let surfaces = build_surfaces(&palette, &radius);
        let control_surfaces = build_control_surfaces(&palette, &radius);
        let overlay_surfaces = build_overlay_surfaces(&palette, &radius);
        Arc::new(Self {
            config,
            palette,
            radius,
            spacing: SpacingTokens::default(),
            chrome: ChromeHeights::default(),
            control_geom: ControlGeometryTokens::default(),
            motion: MotionTokens::default(),
            surfaces,
            control_surfaces,
            overlay_surfaces,
        })
    }
    pub fn dark() -> Arc<Self> {
        Self::from_config(ThemeConfig::default())
    }
    pub fn focus_ring(&self) -> FocusRingStyle {
        FocusRingStyle {
            width: px(2.0),
            offset: px(2.0),
            color: self.palette.focus_ring,
        }
    }
    pub fn tooltip_style(&self) -> TooltipStyle {
        let p = self.palette;
        TooltipStyle {
            background: p.glass_floating,
            border_color: p.border_glass_rim_floating,
            text_color: p.text_primary,
            corner_radius: self.radius.base,
            font_size: px(11.0),
            shadow: p.shadow_tooltip,
            backdrop_blur: px(FLOATING_BACKDROP_BLUR_PX),
        }
    }
    #[inline]
    pub(crate) fn surface_visual_arc(&self, role: SurfaceRole) -> Arc<VisualStyle> {
        Arc::clone(&self.surfaces[role as usize])
    }
    #[inline]
    pub fn surface_visual(&self, role: SurfaceRole) -> VisualStyle {
        (*self.surfaces[role as usize]).clone()
    }
    #[inline]
    pub(crate) fn control_surface_visual_arc(&self, role: ControlSurfaceRole) -> Arc<VisualStyle> {
        Arc::clone(&self.control_surfaces[role as usize])
    }
    #[inline]
    pub(crate) fn control_surface_visual(&self, role: ControlSurfaceRole) -> VisualStyle {
        (*self.control_surfaces[role as usize]).clone()
    }
    #[inline]
    pub(crate) fn overlay_surface_visual_arc(&self, role: OverlaySurfaceRole) -> Arc<VisualStyle> {
        Arc::clone(&self.overlay_surfaces[role as usize])
    }
    #[inline]
    pub(crate) fn overlay_surface_visual(&self, role: OverlaySurfaceRole) -> VisualStyle {
        (*self.overlay_surfaces[role as usize]).clone()
    }
    pub fn text_style(&self, role: TextRole, color: Color) -> TextStyle {
        const SPEC: [(f32, u16, f32, FontFamilyRole, bool); 12] = [
            (20.0, 600, 1.2, FontFamilyRole::Mono, true),
            (15.0, 600, 1.3, FontFamilyRole::Sans, false),
            (13.0, 600, 1.3, FontFamilyRole::Sans, false),
            (12.0, 600, 1.25, FontFamilyRole::Sans, false),
            (12.0, 400, 1.4, FontFamilyRole::Sans, false),
            (12.0, 500, 1.25, FontFamilyRole::Sans, false),
            (11.0, 500, 1.25, FontFamilyRole::Sans, false),
            (12.0, 400, 1.25, FontFamilyRole::Mono, true),
            (11.0, 400, 1.2, FontFamilyRole::Mono, true),
            (11.0, 400, 1.3, FontFamilyRole::Sans, false),
            (12.0, 400, 1.35, FontFamilyRole::Mono, true),
            (32.0, 600, 1.15, FontFamilyRole::Sans, true),
        ];
        let (sz, w, lh, family_role, tabular) = SPEC[role as usize];
        let mut ts = TextStyle::default()
            .with_size(px(sz))
            .with_weight(w)
            .with_color(color)
            .with_family_role(family_role);
        ts.line_height = lh;
        if tabular {
            ts = ts.tabular();
        }
        ts
    }
    pub const fn resolved_window_backdrop_color(&self, mode: WindowBackdropMode) -> Color {
        match mode {
            WindowBackdropMode::Opaque => self.palette.window_backdrop,
            WindowBackdropMode::RawBlur => self.palette.window_backdrop_raw_blur,
            WindowBackdropMode::PreTintedMaterial => Color::TRANSPARENT,
        }
    }
    pub fn market_color(&self, positive: bool) -> Color {
        if positive {
            self.palette.market_up
        } else {
            self.palette.market_down
        }
    }
    pub fn series_color(&self, index: usize) -> Color {
        self.palette.chart_series[index % self.palette.chart_series.len()]
    }
}

#[derive(Clone, Copy)]
pub struct ThemeSignal {
    signal: Signal<Arc<Theme>>,
}

impl ThemeSignal {
    pub fn new(rt: &mut ReactiveRuntime, config: ThemeConfig) -> Self {
        Self {
            signal: rt.create_signal(Theme::from_config(config)),
        }
    }
    pub fn get(self, rt: &mut ReactiveRuntime) -> Arc<Theme> {
        rt.read(self.signal).cloned().unwrap_or_else(Theme::dark)
    }
    pub fn get_untracked(self, rt: &ReactiveRuntime) -> Arc<Theme> {
        rt.read_untracked(self.signal)
            .cloned()
            .unwrap_or_else(Theme::dark)
    }
    pub fn set_config(self, rt: &mut ReactiveRuntime, config: ThemeConfig) {
        rt.write(self.signal, Theme::from_config(config));
    }
    pub fn toggle_market_scheme(self, rt: &mut ReactiveRuntime) {
        let mut cfg = self.get_untracked(rt).config;
        cfg.market_scheme = match cfg.market_scheme {
            MarketColorScheme::International => MarketColorScheme::Asia,
            MarketColorScheme::Asia => MarketColorScheme::International,
        };
        self.set_config(rt, cfg);
    }
}

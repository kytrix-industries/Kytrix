use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use smol_str::{SmolStr, format_smolstr};
use taffy::style::LengthPercentageAuto;

use crate::{
    animation::{Easing, PropertyKind},
    app::Window,
    canvas::{CanvasContent, CanvasLayer, PolylineLayer},
    color::Color,
    context::UiContext,
    controls::{
        icon::{Icon, IconName},
        overlay::{OverlayDirection, OverlayTransition},
    },
    interaction::{EventPhase, OverlayLayer, Propagation},
    internal::{
        interactive::is_activate,
        layout_helpers::{bg_vis, col_g, ls, row_c, row_w},
        motion_rect_sync::bind_motion_rect_sync,
    },
    math::{LogicalEdges, LogicalPoint, LogicalPx, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextOverflow, TextWrap},
    theme::{IconSize, OverlaySurfaceRole, TextRole, Theme, clamp01},
    tree::{FocusPolicy, NodeId},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BadgeTone {
    #[default]
    Neutral,
    Accent,
    Success,
    Up,
    Down,
    Warning,
    Danger,
    Info,
}

pub(crate) fn badge_tone_colors(theme: &Theme, tone: BadgeTone) -> (Color, Color) {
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

fn badge_colors(theme: &Theme, tone: BadgeTone) -> (Color, Color) {
    badge_tone_colors(theme, tone)
}

fn badge_text_style(
    theme: &Theme,
    fg: Color,
    tabular: bool,
    mono: bool,
    truncate: bool,
    centered: bool,
) -> crate::text::shaper::TextStyle {
    let mut ts = theme.text_style(
        if mono {
            TextRole::NumericCompact
        } else {
            TextRole::CompactLabel
        },
        fg,
    );
    if mono {
        ts = ts.with_weight(500);
    }
    if tabular {
        ts = ts.tabular();
    }
    if truncate {
        ts = ts
            .with_wrap(TextWrap::NoWrap)
            .with_overflow(TextOverflow::Ellipsis)
            .with_max_lines(Some(1));
    }
    if centered {
        ts = ts.with_align(TextAlign::Center);
    }
    ts
}

#[derive(Clone, Copy, Debug)]
pub struct BadgeHandle {
    root: NodeId,
    dot_node: Option<NodeId>,
    icon_node: Option<(NodeId, IconName)>,
    label_node: NodeId,
    tabular: bool,
    mono: bool,
    truncate: bool,
    fixed_width: bool,
    tone: BadgeTone,
    fg: Color,
    bg: Color,
}

impl BadgeHandle {
    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn icon_node(&self) -> Option<NodeId> {
        match self.icon_node {
            Some((node, _)) => Some(node),
            None => None,
        }
    }

    pub const fn tone(&self) -> BadgeTone {
        self.tone
    }

    pub fn set_content(
        &mut self,
        window: &mut Window,
        label: impl Into<SmolStr>,
        tone: BadgeTone,
        theme: &Theme,
    ) {
        self.set_content_inner(window, label.into(), tone, theme);
    }

    fn set_content_inner(
        &mut self,
        window: &mut Window,
        next_text: SmolStr,
        tone: BadgeTone,
        theme: &Theme,
    ) {
        if !window.is_alive(self.root) {
            return;
        }
        let (fg, bg) = badge_colors(theme, tone);
        let color_changed = self.tone != tone || self.fg != fg || self.bg != bg;
        let text_changed = window.text(self.label_node) != Some(next_text.as_str());
        if !color_changed && !text_changed {
            return;
        }
        let tip = (self.truncate && text_changed).then(|| next_text.clone());
        let paint_only_text = self.fixed_width
            && window.node_geometry(self.label_node).is_some_and(|g| {
                let w = g.local_rect.size.width.0;
                let h = g.local_rect.size.height.0;
                w.is_finite() && h.is_finite() && w > 0.5 && h > 0.5
            });
        let centered = self.fixed_width && self.dot_node.is_none() && self.icon_node.is_none();
        if color_changed {
            self.tone = tone;
            self.fg = fg;
            self.bg = bg;
            let _ = window.set_visual_style(self.root, bg_vis(bg, theme.radius.base));
            if let Some(dot) = self.dot_node {
                let _ = window.set_visual_style(dot, bg_vis(fg, theme.radius.pill));
            }
            if let Some((ic_node, ic)) = self.icon_node {
                Icon::new(ic)
                    .icon_size(IconSize::Xs)
                    .color(fg)
                    .update_node(window, ic_node, fg);
            }
            let mut c = window
                .text_content(self.label_node)
                .cloned()
                .expect("badge label");
            c.style_override = Some(badge_text_style(
                theme,
                fg,
                self.tabular,
                self.mono,
                self.truncate || self.fixed_width,
                centered,
            ));
            if text_changed {
                c.text = next_text;
                c.version = c.version.wrapping_add(1);
                if paint_only_text {
                    window.set_text_content_paint_only(self.label_node, c);
                } else {
                    window.set_text_content(self.label_node, c);
                }
            } else {
                window.set_text_content_paint_only(self.label_node, c);
            }
        } else if paint_only_text {
            let _ = window.set_text_paint_only(self.label_node, next_text);
        } else {
            let _ = window.set_text(self.label_node, next_text);
        }
        if let Some(tip) = tip
            && window.tooltip(self.root).is_none()
        {
            window.set_tooltip_when_truncated(self.root, self.label_node, Some(tip));
        }
    }
}

widget_struct! {
    pub struct Badge {
        tone: BadgeTone = BadgeTone::Neutral,
        live_dot: bool = false,
        leading_icon: Option<IconName> = None,
        tabular: bool = true,
        mono: bool = false,
        truncate: bool = false,
        fixed_width: Option<LogicalPx> = None,
        height: Option<LogicalPx> = None,
    }
    new(label: impl Into<SmolStr> => label: SmolStr = label.into())
    setters {
        const tone: BadgeTone;
        const live_dot: bool;
        const_some leading_icon: IconName;
        const tabular: bool;
        const mono: bool;
        const truncate: bool;
        const_some fixed_width: LogicalPx;
        const_some height: LogicalPx;
    }
}

impl Badge {
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> BadgeHandle {
        let (fg, bg) = badge_colors(&ctx.theme, self.tone);
        let h = self.height.unwrap_or(px(20.0));
        let pad_x = if self.fixed_width.is_some() {
            px(4.0)
        } else {
            px(6.0)
        };
        let base_layout = row_c(ctx.theme.spacing.xs.0)
            .height(h)
            .padding(LogicalEdges::xy(pad_x, px(0.0)));
        let root_layout = if let Some(w) = self.fixed_width {
            base_layout
                .width(w)
                .justify_center()
                .flex_shrink(0.0)
                .overflow_hidden()
        } else if self.truncate {
            base_layout
                .flex_shrink(1.0)
                .min_width(px(0.0))
                .overflow_hidden()
        } else {
            base_layout.flex_shrink(0.0)
        };
        let node = ctx.box_bg(parent, root_layout, bg, ctx.theme.radius.base);
        let dot_node = self.live_dot.then(|| {
            let dot = ctx.box_bg(
                node,
                ls().size(px(6.0), px(6.0)).flex_shrink(0.0),
                fg,
                ctx.theme.radius.pill,
            );
            ctx.set_pointer_transparent(dot);
            dot
        });
        let icon_node = self.leading_icon.map(|ic| {
            let ic_node = Icon::new(ic)
                .icon_size(IconSize::Xs)
                .color(fg)
                .mount(ctx, node);
            ctx.set_pointer_transparent(ic_node);
            (ic_node, ic)
        });
        let has_fixed_w = self.fixed_width.is_some();
        let clip_text = self.truncate || has_fixed_w;
        let centered = has_fixed_w && dot_node.is_none() && icon_node.is_none();
        let ts = badge_text_style(&ctx.theme, fg, self.tabular, self.mono, clip_text, centered);
        let label_node = if has_fixed_w {
            ctx.mount_text_styled(
                node,
                self.label.clone(),
                ts,
                ls().flex_grow(1.0).flex_basis(px(0.0)).min_width(px(0.0)),
            )
        } else if self.truncate {
            ctx.mount_text_styled(
                node,
                self.label.clone(),
                ts,
                ls().flex_shrink(1.0).min_width(px(0.0)),
            )
        } else {
            ctx.text_plain(node, self.label.clone(), ts)
        };
        if self.truncate {
            ctx.window
                .set_tooltip_when_truncated(node, label_node, Some(self.label.clone()));
        }
        BadgeHandle {
            root: node,
            dot_node,
            icon_node,
            label_node,
            tabular: self.tabular,
            mono: self.mono,
            truncate: self.truncate,
            fixed_width: has_fixed_w,
            tone: self.tone,
            fg,
            bg,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AlertTone {
    #[default]
    Info,
    Success,
    Warning,
    Danger,
}

fn alert_spec(theme: &Theme, tone: AlertTone) -> (Color, Color, IconName) {
    let p = theme.palette;
    match tone {
        AlertTone::Info => (p.info, p.info_soft, IconName::Info),
        AlertTone::Success => (p.success, p.success_soft, IconName::CheckCircle),
        AlertTone::Warning => (p.warning, p.warning_soft, IconName::AlertTriangle),
        AlertTone::Danger => (p.danger, p.danger_soft, IconName::XCircle),
    }
}

#[derive(Clone, Copy, Debug)]
pub struct AlertBannerHandle {
    root: NodeId,
    icon_node: NodeId,
    title_node: NodeId,
    detail_node: NodeId,
    tone: AlertTone,
}

impl AlertBannerHandle {
    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn tone(&self) -> AlertTone {
        self.tone
    }

    pub fn set_content(
        &mut self,
        window: &mut Window,
        tone: AlertTone,
        title: impl Into<SmolStr>,
        detail: Option<SmolStr>,
        theme: &Theme,
    ) {
        self.set_content_inner(window, tone, title.into(), detail, theme);
    }

    fn set_content_inner(
        &mut self,
        window: &mut Window,
        tone: AlertTone,
        title: SmolStr,
        detail: Option<SmolStr>,
        theme: &Theme,
    ) {
        if !window.is_alive(self.root) {
            return;
        }
        if self.tone != tone {
            self.tone = tone;
            let (fg, bg, icon) = alert_spec(theme, tone);
            let _ = window.set_visual_style(self.root, bg_vis(bg, theme.radius.base));
            Icon::new(icon)
                .icon_size(IconSize::Sm)
                .color(fg)
                .update_node(window, self.icon_node, fg);
        }
        window.set_a11y_label(self.root, title.clone());
        let _ = window.set_text(self.title_node, title);
        match detail {
            Some(d) => {
                let _ = window.set_layout_style(self.detail_node, ls());
                let _ = window.set_text(self.detail_node, d);
            }
            None => {
                let _ = window.set_layout_style(self.detail_node, ls().display_none());
            }
        }
    }
}

widget_struct! {
    pub struct AlertBanner { detail: Option<SmolStr> = None }
    new(title: impl Into<SmolStr> => title: SmolStr = title.into(), tone: AlertTone => tone: AlertTone = tone)
    setters { into_some detail: SmolStr; }
}

impl AlertBanner {
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> AlertBannerHandle {
        let (p, sp) = (ctx.theme.palette, ctx.theme.spacing);
        let (fg, bg, icon) = alert_spec(&ctx.theme, self.tone);
        let node = ctx.box_bg(
            parent,
            row_c(sp.sm.0)
                .width_percent(1.0)
                .padding(LogicalEdges::xy(sp.md, sp.sm)),
            bg,
            ctx.theme.radius.base,
        );
        ctx.set_a11y(node, accesskit::Role::Alert, self.title.clone(), None);
        let icon_node = ctx.icon(node, icon, IconSize::Sm.px().0, fg);
        let col = ctx.mount_box_plain(node, col_g(sp.xxs.0).flex_grow(1.0).min_width(px(0.0)));
        let title_node = ctx.text(
            col,
            self.title.clone(),
            TextRole::ControlLabel,
            p.text_primary,
        );
        let (detail_txt, detail_lay) = match &self.detail {
            Some(d) => (d.clone(), ls()),
            None => (SmolStr::new_static(""), ls().display_none()),
        };
        let detail_node = ctx.mount_text(
            col,
            detail_txt,
            TextRole::Meta,
            p.text_secondary,
            detail_lay,
        );
        AlertBannerHandle {
            root: node,
            icon_node,
            title_node,
            detail_node,
            tone: self.tone,
        }
    }
}

fn sync_progress_bar_rect(win: &mut Window, track: NodeId, fill_node: NodeId, frac: f32) {
    if !win.is_alive(track) || !win.is_alive(fill_node) || win.node_geometry(track).is_none() {
        return;
    }
    let tr = win.node_screen_rect(track);
    let (tx, ty, tw, th) = (
        tr.origin.x.0,
        tr.origin.y.0,
        tr.size.width.0.max(0.0),
        tr.size.height.0.max(0.0),
    );
    let rect = if tw > 0.0 && th > 0.0 && frac > 0.001 {
        [tx, ty, (tw * frac).min(tw), th]
    } else {
        [0.0; 4]
    };
    win.set_motion_rect(fill_node, rect);
}

const RATIO_BAR_GAP_PX: f32 = 2.0;

fn sync_ratio_bar_rects(
    win: &mut Window,
    track: NodeId,
    up_node: NodeId,
    down_node: NodeId,
    up_ratio: f32,
) {
    if !win.is_alive(track)
        || !win.is_alive(up_node)
        || !win.is_alive(down_node)
        || win.node_geometry(track).is_none()
    {
        return;
    }
    let tr = win.node_screen_rect(track);
    let (tx, ty, tw, th) = (
        tr.origin.x.0,
        tr.origin.y.0,
        tr.size.width.0.max(0.0),
        tr.size.height.0.max(0.0),
    );
    if !(tw > 0.0 && th > 0.0) {
        win.set_motion_rect(up_node, [0.0; 4]);
        win.set_motion_rect(down_node, [0.0; 4]);
        return;
    }
    let down_ratio = 1.0 - up_ratio;
    let (up_rect, down_rect) = if up_ratio <= 0.001 {
        ([0.0; 4], [tx, ty, tw, th])
    } else if down_ratio <= 0.001 {
        ([tx, ty, tw, th], [0.0; 4])
    } else {
        let gap = RATIO_BAR_GAP_PX.min(tw);
        let avail = (tw - gap).max(0.0);
        let up_w = (avail * up_ratio).min(avail);
        let down_w = (avail - up_w).max(0.0);
        ([tx, ty, up_w, th], [tx + up_w + gap, ty, down_w, th])
    };
    win.set_motion_rect(up_node, up_rect);
    win.set_motion_rect(down_node, down_rect);
}

#[derive(Clone, Debug)]
pub struct ProgressBarHandle {
    root: NodeId,
    fill_node: NodeId,
    value: Rc<Cell<f32>>,
}

impl ProgressBarHandle {
    pub const fn root(&self) -> NodeId {
        self.root
    }
    pub fn value(&self) -> f32 {
        self.value.get()
    }

    pub fn set_value(&mut self, window: &mut Window, value: f32) -> bool {
        let frac = clamp01(value);
        if (self.value.get() - frac).abs() <= 1e-4 || !window.is_alive(self.root) {
            return false;
        }
        self.value.set(frac);
        window.set_a11y_value(self.root, Some(format_smolstr!("{:.0}%", frac * 100.0)));
        window.set_a11y_numeric(self.root, Some((f64::from(frac) * 100.0, 0.0, 100.0)));
        sync_progress_bar_rect(window, self.root, self.fill_node, frac);
        true
    }
}

widget_struct! {
    pub struct ProgressBar { height: LogicalPx = px(4.0), tone: BadgeTone = BadgeTone::Accent }
    const new(value: f32 => value: f32 = value)
    setters { const height: LogicalPx; const tone: BadgeTone; }
}

impl ProgressBar {
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> ProgressBarHandle {
        let (p, r) = (ctx.theme.palette, ctx.theme.radius.base);
        let fill = match self.tone {
            BadgeTone::Success => p.success,
            BadgeTone::Danger => p.danger,
            BadgeTone::Up => p.market_up,
            BadgeTone::Down => p.market_down,
            BadgeTone::Warning => p.warning,
            BadgeTone::Info => p.info,
            BadgeTone::Neutral | BadgeTone::Accent => p.accent,
        };
        let frac = clamp01(self.value);
        let track = ctx.box_bg(
            parent,
            row_w(0.0)
                .height(self.height)
                .flex_shrink(0.0)
                .relative()
                .overflow_hidden(),
            p.divider,
            r,
        );
        ctx.set_a11y(
            track,
            accesskit::Role::ProgressIndicator,
            "progress",
            Some(format_smolstr!("{:.0}%", frac * 100.0)),
        );
        ctx.set_a11y_numeric(track, Some((f64::from(frac) * 100.0, 0.0, 100.0)));
        let fill_node = ctx.box_bg(
            track,
            ls().absolute()
                .inset_xy(px(0.0), px(0.0))
                .size(px(1.0), self.height),
            fill,
            r,
        );
        ctx.set_pointer_transparent(fill_node);
        ctx.set_a11y_hidden(fill_node, true);
        ctx.window.set_motion_rect(fill_node, [0.0; 4]);
        let value = Rc::new(Cell::new(frac));
        let val_sync = Rc::clone(&value);
        bind_motion_rect_sync(ctx.window, track, track, move |win| {
            sync_progress_bar_rect(win, track, fill_node, val_sync.get());
        });
        ProgressBarHandle {
            root: track,
            fill_node,
            value,
        }
    }
}

#[derive(Clone, Debug)]
pub struct RatioBarHandle {
    root: NodeId,
    up_node: NodeId,
    down_node: NodeId,
    up_ratio: f32,
    gpu_ratio: Option<Rc<Cell<f32>>>,
}

impl RatioBarHandle {
    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub fn up_ratio(&self) -> f32 {
        self.gpu_ratio
            .as_ref()
            .map_or(self.up_ratio, |cell| cell.get())
    }

    pub fn set_ratio(&mut self, window: &mut Window, up_ratio: f32) -> bool {
        let r = clamp01(up_ratio);
        if (self.up_ratio() - r).abs() <= 1e-4 || !window.is_alive(self.root) {
            return false;
        }
        self.up_ratio = r;
        match &self.gpu_ratio {
            Some(cell) => cell.set(r),
            None => {
                let cell = Rc::new(Cell::new(r));
                let track = self.root;
                let up_node = self.up_node;
                let down_node = self.down_node;
                let ratio_sync = Rc::clone(&cell);
                bind_motion_rect_sync(window, track, track, move |win| {
                    sync_ratio_bar_rects(win, track, up_node, down_node, ratio_sync.get());
                });
                self.gpu_ratio = Some(cell);
            }
        }
        sync_ratio_bar_rects(window, self.root, self.up_node, self.down_node, r);
        true
    }

    pub fn set_colors(&mut self, window: &mut Window, leading: Color, trailing: Color) {
        if !window.is_alive(self.root) {
            return;
        }
        let _ = window.set_visual_style(
            self.up_node,
            VisualStyle::default().with_background(leading),
        );
        let _ = window.set_visual_style(
            self.down_node,
            VisualStyle::default().with_background(trailing),
        );
    }
}

widget_struct! {
    pub struct RatioBar {
        height: LogicalPx = px(4.0),
        leading_color: Option<Color> = None,
        trailing_color: Option<Color> = None,
    }
    const new(up_ratio: f32 => up_ratio: f32 = up_ratio)
    setters {
        const height: LogicalPx;
        const_some leading_color: Color;
        const_some trailing_color: Color;
    }
}

impl RatioBar {
    pub const fn colors(mut self, leading: Color, trailing: Color) -> Self {
        self.leading_color = Some(leading);
        self.trailing_color = Some(trailing);
        self
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> RatioBarHandle {
        let r = clamp01(self.up_ratio);
        let gap = if r > 0.001 && 1.0 - r > 0.001 {
            RATIO_BAR_GAP_PX
        } else {
            0.0
        };
        let track = ctx.mount_box(
            parent,
            row_w(gap)
                .height(self.height)
                .flex_shrink(0.0)
                .relative()
                .overflow_hidden(),
            VisualStyle::default().with_radius(ctx.theme.radius.base),
        );
        let seg_lay = |frac: f32| {
            if frac > 0.001 {
                ls().height_percent(1.0).flex_grow(frac)
            } else {
                ls().height_percent(1.0).width(px(0.0)).flex_shrink(0.0)
            }
        };
        let lead_col = self.leading_color.unwrap_or(ctx.theme.palette.accent);
        let trail_col = self
            .trailing_color
            .unwrap_or(ctx.theme.palette.control_hover);
        let up_node = ctx.mount_box(
            track,
            seg_lay(r),
            VisualStyle::default().with_background(lead_col),
        );
        ctx.set_pointer_transparent(up_node);
        ctx.set_a11y_hidden(up_node, true);
        let down_node = ctx.mount_box(
            track,
            seg_lay(1.0 - r),
            VisualStyle::default().with_background(trail_col),
        );
        ctx.set_pointer_transparent(down_node);
        ctx.set_a11y_hidden(down_node, true);
        RatioBarHandle {
            root: track,
            up_node,
            down_node,
            up_ratio: r,
            gpu_ratio: None,
        }
    }
}

widget_struct! {
    pub struct Spinner { color: Option<Color> = None }
    const new(size: LogicalPx => size: LogicalPx = size)
    setters { const_some color: Color; }
}

impl Spinner {
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        let s = self.size.0.max(10.0);
        let (r, c) = (s * 0.36, s * 0.5);
        let pts = (0..16)
            .map(|i| {
                let (sa, ca) = ((i as f32 / 15.0) * std::f32::consts::TAU * 0.72).sin_cos();
                LogicalPoint::new(px(c + r * ca), px(c + r * sa))
            })
            .collect();
        let mut chart = CanvasContent::default();
        chart.layers.push(CanvasLayer::Polyline(
            PolylineLayer::new(pts, px(1.8), self.color.unwrap_or(ctx.theme.palette.accent))
                .with_glow(3.0, 0.28),
        ));
        let node = ctx.mount_canvas_internal(
            parent,
            chart,
            ls().size(self.size, self.size).flex_shrink(0.0),
        );
        ctx.window.animate_scalar_phase_locked(
            Some(node),
            PropertyKind::Rotate,
            0.0,
            std::f32::consts::TAU,
            ctx.theme.motion.spinner_period_s,
            Easing::Linear,
        );
        node
    }
}

widget_struct! {
    pub struct BrandLoader {}
    const new(size: LogicalPx => size: LogicalPx = size)
    setters {}
}

impl BrandLoader {
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        let sz = px(self.size.0.max(16.0));
        let node = ctx.mount_brand_loader(parent, ls().size(sz, sz).flex_shrink(0.0));
        ctx.set_a11y(node, accesskit::Role::ProgressIndicator, "loading", None);
        ctx.window.animate_scalar_phase_locked(
            Some(node),
            PropertyKind::CustomScalar,
            0.0,
            1.0,
            ctx.theme.motion.brand_loader_period_s,
            Easing::Linear,
        );
        node
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ToastTone {
    #[default]
    Info,
    Success,
    Warning,
    Danger,
}

fn toast_spec(theme: &Theme, tone: ToastTone) -> (Color, IconName) {
    let p = theme.palette;
    match tone {
        ToastTone::Info => (p.info, IconName::Info),
        ToastTone::Success => (p.success, IconName::CheckCircle),
        ToastTone::Warning => (p.warning, IconName::AlertTriangle),
        ToastTone::Danger => (p.danger, IconName::XCircle),
    }
}

widget_struct! {
    #[derive(Clone, Debug, PartialEq)]
    pub struct ToastItem {
        id: u64 = 0,
        detail: Option<SmolStr> = None,
        duration_s: f64 = 4.0,
    }
    new(tone: ToastTone => tone: ToastTone = tone, title: impl Into<SmolStr> => title: SmolStr = title.into())
    setters {
        const id: u64;
        into_some detail: SmolStr;
        const duration_s: f64;
    }
}

#[derive(Clone, Copy, Debug)]
struct ToastEntry {
    id: u64,
    node: NodeId,
    expires_at_s: Option<f64>,
}

const MAX_VISIBLE_TOASTS: usize = 3;

#[derive(Clone)]
pub struct ToastHost {
    root: NodeId,
    entries: Rc<RefCell<Vec<ToastEntry>>>,
    next_id: Rc<Cell<u64>>,
}

impl ToastHost {
    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub fn len(&self) -> usize {
        self.entries.borrow().len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.borrow().is_empty()
    }

    pub fn mount(ctx: &mut UiContext<'_>) -> Self {
        let sp = ctx.theme.spacing;
        let mut wrap_lay = LayoutStyle::default()
            .absolute()
            .column()
            .width_percent(1.0)
            .align_center();
        wrap_lay.taffy.inset.left = LengthPercentageAuto::length(0.0);
        wrap_lay.taffy.inset.right = LengthPercentageAuto::length(0.0);
        wrap_lay.taffy.inset.top =
            LengthPercentageAuto::length(ctx.theme.chrome.titlebar.0 + sp.sm.0);
        let wrapper = ctx.mount_in_portal(OverlayLayer::Toast, wrap_lay, VisualStyle::default());
        ctx.set_pointer_transparent(wrapper);
        let stack_lay = LayoutStyle::default()
            .column_reverse()
            .width(px(320.0))
            .gap(px(0.0), sp.xs);
        let root = ctx.mount_box_plain(wrapper, stack_lay);
        ctx.set_pointer_transparent(root);
        Self {
            root,
            entries: Rc::new(RefCell::new(Vec::new())),
            next_id: Rc::new(Cell::new(1)),
        }
    }

    pub fn push(&mut self, window: &mut Window, item: ToastItem, theme: &Arc<Theme>) -> u64 {
        if !window.is_alive(self.root) {
            return 0;
        }
        let id = if item.id != 0 {
            item.id
        } else {
            let cur = self.next_id.get();
            self.next_id.set(cur.wrapping_add(1).max(1));
            cur
        };
        while self.entries.borrow().len() >= MAX_VISIBLE_TOASTS {
            let oldest = self.entries.borrow_mut().remove(0);
            OverlayTransition::animate_exit_and_remove(
                window,
                oldest.node,
                theme,
                OverlayDirection::FromTop,
            );
        }
        let now_s = window.clock_s();
        let expires_at_s = (item.duration_s.is_finite() && item.duration_s > 0.0)
            .then_some(now_s + item.duration_s);
        let sp = theme.spacing;
        let p = theme.palette;
        let (fg, icon) = toast_spec(theme, item.tone);
        let card_vis = theme.overlay_surface_visual(OverlaySurfaceRole::GlassFloating);
        let card = {
            let mut ctx = UiContext::new(window, Arc::clone(theme));
            let card = ctx.mount_box(
                self.root,
                row_c(sp.sm.0)
                    .width_percent(1.0)
                    .padding(LogicalEdges::xy(sp.md, sp.sm)),
                card_vis,
            );
            ctx.set_a11y(card, accesskit::Role::Status, item.title.clone(), None);
            ctx.box_bg(
                card,
                ls().width(px(3.0)).height(px(20.0)).flex_shrink(0.0),
                fg,
                theme.radius.pill,
            );
            ctx.icon(card, icon, IconSize::Sm.px().0, fg);
            let col = ctx.mount_box_plain(card, col_g(sp.xxs.0).flex_grow(1.0).min_width(px(0.0)));
            ctx.text(
                col,
                item.title.clone(),
                TextRole::ControlLabel,
                p.text_primary,
            );
            if let Some(detail) = &item.detail {
                ctx.text(col, detail.clone(), TextRole::Meta, p.text_secondary);
            }
            let close_btn = ctx.mount_box(
                card,
                row_c(0.0)
                    .size(px(20.0), px(20.0))
                    .justify_center()
                    .flex_shrink(0.0),
                VisualStyle::default().with_radius(theme.radius.base),
            );
            ctx.set_a11y(
                close_btn,
                accesskit::Role::Button,
                "Dismiss notification",
                None,
            );
            ctx.set_focusable(close_btn, FocusPolicy::None);
            ctx.set_cursor(close_btn, Cursor::Pointer);
            let close_ic = ctx.icon(
                close_btn,
                IconName::Close,
                IconSize::Xs.px().0,
                p.text_muted,
            );
            ctx.set_pointer_transparent(close_ic);
            let entries_ref = Rc::clone(&self.entries);
            let th_ref = Arc::clone(theme);
            ctx.window
                .on_event(close_btn, EventPhase::Target, move |ev, win| {
                    if is_activate(&ev.event) {
                        remove_toast_entry(&entries_ref, win, id, &th_ref);
                        Propagation::Stop
                    } else {
                        Propagation::Continue
                    }
                });
            OverlayTransition::animate_enter(&mut ctx, card, OverlayDirection::FromTop);
            card
        };
        self.entries.borrow_mut().push(ToastEntry {
            id,
            node: card,
            expires_at_s,
        });
        id
    }

    pub fn dismiss(&mut self, window: &mut Window, id: u64, theme: &Theme) -> bool {
        remove_toast_entry(&self.entries, window, id, theme)
    }

    pub fn tick(&mut self, window: &mut Window, now_s: f64, theme: &Theme) {
        let expired: Vec<ToastEntry> = {
            let mut list = self.entries.borrow_mut();
            let mut out = Vec::new();
            list.retain(|e| {
                let exp = e.expires_at_s.is_some_and(|t| now_s >= t) || !window.is_alive(e.node);
                if exp {
                    out.push(*e);
                }
                !exp
            });
            out
        };
        for e in expired {
            OverlayTransition::animate_exit_and_remove(
                window,
                e.node,
                theme,
                OverlayDirection::FromTop,
            );
        }
    }

    pub fn clear(&mut self, window: &mut Window, theme: &Theme) {
        let old = std::mem::take(&mut *self.entries.borrow_mut());
        for e in old {
            OverlayTransition::animate_exit_and_remove(
                window,
                e.node,
                theme,
                OverlayDirection::FromTop,
            );
        }
    }
}

fn remove_toast_entry(
    entries: &Rc<RefCell<Vec<ToastEntry>>>,
    window: &mut Window,
    id: u64,
    theme: &Theme,
) -> bool {
    let pos = entries.borrow().iter().position(|e| e.id == id);
    let Some(idx) = pos else {
        return false;
    };
    let entry = entries.borrow_mut().remove(idx);
    OverlayTransition::animate_exit_and_remove(
        window,
        entry.node,
        theme,
        OverlayDirection::FromTop,
    );
    true
}

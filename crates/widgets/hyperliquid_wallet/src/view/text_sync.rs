use smol_str::SmolStr;
use ui::{
    app::Window,
    color::Color,
    event::{KeyCode, PointerButton},
    interaction::RoutedEvent,
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
    },
    math::{clamp_f32, px, scale_logical_length},
    style::{Cursor, FontFamilyRole, LayoutStyle, VisualStyle},
    text::shaper::{TextContent, TextStyle},
    theme::TextRole,
    tree::{FocusPolicy, NodeId},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextMetricSig {
    pub family_role: FontFamilyRole,
    pub size_tenths: u16,
    pub font_weight: u16,
    pub tabular_nums: bool,
}

impl TextMetricSig {
    pub fn from_style(style: &TextStyle) -> Self {
        let size_tenths = if style.font_size.0.is_finite() && style.font_size.0 > 0.0 {
            clamp_f32((style.font_size.0 * 10.0).round(), 0.0, 65_535.0) as u16
        } else {
            0
        };
        Self {
            family_role: style.family_role,
            size_tenths,
            font_weight: style.font_weight,
            tabular_nums: style.tabular_nums,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextSyncOutcome {
    Unchanged,
    PaintOnly,
    Relayout,
}

pub fn same_advance_shape(
    prev: &str,
    next: &str,
    family_role: FontFamilyRole,
    tabular_nums: bool,
) -> bool {
    if prev.is_empty() || next.is_empty() {
        return false;
    }
    if prev == next {
        return true;
    }
    let mut ia = prev.chars();
    let mut ib = next.chars();
    match family_role {
        FontFamilyRole::Mono => loop {
            match (ia.next(), ib.next()) {
                (Some(ca), Some(cb)) => {
                    let mono_pair = is_mono_ascii_cell(ca) && is_mono_ascii_cell(cb);
                    if !mono_pair && ca != cb {
                        return false;
                    }
                }
                (None, None) => return true,
                _ => return false,
            }
        },
        FontFamilyRole::Sans => {
            if !tabular_nums {
                return false;
            }
            loop {
                match (ia.next(), ib.next()) {
                    (Some(ca), Some(cb)) => {
                        let digit_pair = ca.is_ascii_digit() && cb.is_ascii_digit();
                        if !digit_pair && ca != cb {
                            return false;
                        }
                    }
                    (None, None) => return true,
                    _ => return false,
                }
            }
        }
    }
}

#[inline]
const fn is_mono_ascii_cell(ch: char) -> bool {
    matches!(ch, ' '..='~')
}

#[inline]
fn node_has_valid_box(window: &Window, node: NodeId) -> bool {
    window.node_geometry(node).is_some_and(|g| {
        let w = g.local_rect.size.width.0;
        let h = g.local_rect.size.height.0;
        w.is_finite() && h.is_finite() && w > 0.5 && h > 0.5
    })
}

pub const MAX_VIRTUAL_POOL_SLOTS: usize = 64;

pub fn compute_visible_pool_count(
    viewport_h: f32,
    eff_row_h: f32,
    overscan: usize,
    fallback: usize,
) -> usize {
    let raw =
        if viewport_h.is_finite() && viewport_h > 1.0 && eff_row_h.is_finite() && eff_row_h > 0.5 {
            let ratio = viewport_h / eff_row_h;
            if ratio.is_finite() && ratio > 0.0 {
                (ratio.ceil() as usize).saturating_add(overscan)
            } else {
                fallback
            }
        } else {
            fallback
        };
    raw.clamp(1, MAX_VIRTUAL_POOL_SLOTS)
}

pub fn effective_row_height(logical_px: f32, dpr: f32) -> f32 {
    let scale = if dpr.is_finite() && dpr > 1.0 {
        dpr
    } else {
        1.0
    };
    let h = if logical_px.is_finite() && logical_px > 1.0 {
        logical_px
    } else {
        1.0
    };
    scale_logical_length(h, scale).max(1.0) / scale
}

#[derive(Clone, Debug)]
pub struct FixedBoxText {
    node: NodeId,
    last_text: SmolStr,
    last_sig: Option<TextMetricSig>,
    last_color: Option<Color>,
}

impl FixedBoxText {
    pub fn new(node: NodeId, initial_text: SmolStr, initial_style: &TextStyle) -> Self {
        Self {
            node,
            last_text: initial_text,
            last_sig: Some(TextMetricSig::from_style(initial_style)),
            last_color: Some(initial_style.color),
        }
    }

    pub const fn node(&self) -> NodeId {
        self.node
    }

    pub fn last_text(&self) -> &str {
        self.last_text.as_str()
    }

    pub fn invalidate_style(&mut self) {
        self.last_sig = None;
        self.last_color = None;
    }

    pub fn prime_style(&mut self, window: &mut Window, style: TextStyle) {
        let next_sig = TextMetricSig::from_style(&style);
        if self.last_sig == Some(next_sig) {
            return;
        }
        self.last_sig = Some(next_sig);
        self.last_color = Some(style.color);
        let content = TextContent::styled(self.last_text.clone(), style);
        window.set_text_content(self.node, content);
    }

    pub fn sync_text(&mut self, window: &mut Window, next: SmolStr) -> TextSyncOutcome {
        if self.last_text == next {
            return TextSyncOutcome::Unchanged;
        }
        let can_paint_only = node_has_valid_box(window, self.node) && self.last_sig.is_some();
        self.last_text = next.clone();
        if can_paint_only {
            let _ = window.set_text_paint_only(self.node, next);
            TextSyncOutcome::PaintOnly
        } else {
            let _ = window.set_text(self.node, next);
            TextSyncOutcome::Relayout
        }
    }

    pub fn sync_styled(
        &mut self,
        window: &mut Window,
        next: SmolStr,
        style: TextStyle,
    ) -> TextSyncOutcome {
        let next_sig = TextMetricSig::from_style(&style);
        let next_color = style.color;
        if self.last_text == next
            && self.last_sig == Some(next_sig)
            && self.last_color == Some(next_color)
        {
            return TextSyncOutcome::Unchanged;
        }
        let metric_changed = self.last_sig != Some(next_sig);
        let can_paint_only = node_has_valid_box(window, self.node) && !metric_changed;
        self.last_text = next.clone();
        self.last_sig = Some(next_sig);
        self.last_color = Some(next_color);
        let content = TextContent::styled(next, style);
        if can_paint_only {
            window.set_text_content_paint_only(self.node, content);
            TextSyncOutcome::PaintOnly
        } else {
            window.set_text_content(self.node, content);
            TextSyncOutcome::Relayout
        }
    }
}

#[derive(Clone, Debug)]
pub struct IntrinsicText {
    node: NodeId,
    last_text: SmolStr,
    last_sig: Option<TextMetricSig>,
    last_color: Option<Color>,
}

impl IntrinsicText {
    pub fn new(node: NodeId, initial_text: SmolStr, initial_style: &TextStyle) -> Self {
        Self {
            node,
            last_text: initial_text,
            last_sig: Some(TextMetricSig::from_style(initial_style)),
            last_color: Some(initial_style.color),
        }
    }

    pub const fn node(&self) -> NodeId {
        self.node
    }

    pub fn last_text(&self) -> &str {
        self.last_text.as_str()
    }

    pub fn invalidate_style(&mut self) {
        self.last_sig = None;
        self.last_color = None;
    }

    pub fn sync_text(&mut self, window: &mut Window, next: SmolStr) -> TextSyncOutcome {
        if self.last_text == next {
            return TextSyncOutcome::Unchanged;
        }
        let can_paint_only = match self.last_sig {
            Some(sig) => {
                !self.last_text.is_empty()
                    && !next.is_empty()
                    && node_has_valid_box(window, self.node)
                    && same_advance_shape(
                        self.last_text.as_str(),
                        next.as_str(),
                        sig.family_role,
                        sig.tabular_nums,
                    )
            }
            None => false,
        };
        self.last_text = next.clone();
        if can_paint_only {
            let _ = window.set_text_paint_only(self.node, next);
            TextSyncOutcome::PaintOnly
        } else {
            let _ = window.set_text(self.node, next);
            TextSyncOutcome::Relayout
        }
    }

    pub fn sync_styled(
        &mut self,
        window: &mut Window,
        next: SmolStr,
        style: TextStyle,
    ) -> TextSyncOutcome {
        let next_sig = TextMetricSig::from_style(&style);
        let next_color = style.color;
        if self.last_text == next
            && self.last_sig == Some(next_sig)
            && self.last_color == Some(next_color)
        {
            return TextSyncOutcome::Unchanged;
        }
        let can_paint_only = !self.last_text.is_empty()
            && !next.is_empty()
            && self.last_sig == Some(next_sig)
            && node_has_valid_box(window, self.node)
            && same_advance_shape(
                self.last_text.as_str(),
                next.as_str(),
                next_sig.family_role,
                next_sig.tabular_nums,
            );
        self.last_text = next.clone();
        self.last_sig = Some(next_sig);
        self.last_color = Some(next_color);
        let content = TextContent::styled(next, style);
        if can_paint_only {
            window.set_text_content_paint_only(self.node, content);
            TextSyncOutcome::PaintOnly
        } else {
            window.set_text_content(self.node, content);
            TextSyncOutcome::Relayout
        }
    }
}

pub fn mount_box_plain(ctx: &mut UiContext<'_>, parent: NodeId, layout: LayoutStyle) -> NodeId {
    ctx.mount_box(parent, layout, VisualStyle::default())
}

pub fn mount_text_plain(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    text: impl Into<SmolStr>,
    role: TextRole,
    color: Color,
) -> NodeId {
    ctx.mount_text(parent, text, role, color, LayoutStyle::default())
}

pub fn mount_icon_px(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    name: IconName,
    sz: f32,
    color: Color,
) -> NodeId {
    Icon::new(name).size(px(sz)).color(color).mount(ctx, parent)
}

pub fn set_pointer_transparent(ctx: &mut UiContext<'_>, node: NodeId) {
    ctx.window.set_pointer_transparent(node, true);
}

pub fn configure_interactive(
    ctx: &mut UiContext<'_>,
    node: NodeId,
    role: accesskit::Role,
    label: SmolStr,
    value: Option<SmolStr>,
    disabled: bool,
    cursor: Cursor,
) {
    ctx.set_a11y(node, role, label, value);
    ctx.set_focusable(
        node,
        if disabled {
            FocusPolicy::None
        } else {
            FocusPolicy::TabStop
        },
    );
    ctx.set_cursor(node, if disabled { Cursor::NotAllowed } else { cursor });
    ctx.set_enabled(node, !disabled);
}

pub fn is_activate(ev: &RoutedEvent) -> bool {
    matches!(
        ev,
        RoutedEvent::Click {
            button: PointerButton::Primary,
            ..
        } | RoutedEvent::KeyDown {
            key: KeyCode::Enter | KeyCode::Space,
            repeat: false,
            ..
        }
    )
}

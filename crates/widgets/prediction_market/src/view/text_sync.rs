use smol_str::SmolStr;
use ui::{
    app::Window,
    color::Color,
    math::{clamp_f32, scale_logical_length},
    style::FontFamilyRole,
    text::shaper::{TextContent, TextSpan, TextStyle},
    tree::NodeId,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextLayoutKind {
    FixedBox,
    Intrinsic,
}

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

pub(crate) const MAX_VIRTUAL_POOL_SLOTS: usize = 256;

pub(crate) fn compute_visible_pool_count(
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
    has_spans: bool,
}

impl FixedBoxText {
    pub fn new(node: NodeId, initial_text: SmolStr, initial_style: &TextStyle) -> Self {
        Self {
            node,
            last_text: initial_text,
            last_sig: Some(TextMetricSig::from_style(initial_style)),
            last_color: Some(initial_style.color),
            has_spans: false,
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
        if self.last_text == next && !self.has_spans {
            return TextSyncOutcome::Unchanged;
        }
        let can_paint_only = node_has_valid_box(window, self.node) && self.last_sig.is_some();
        self.last_text = next.clone();
        self.has_spans = false;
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
        if !self.has_spans
            && self.last_text == next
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
        self.has_spans = false;
        let content = TextContent::styled(next, style);
        if can_paint_only {
            window.set_text_content_paint_only(self.node, content);
            TextSyncOutcome::PaintOnly
        } else {
            window.set_text_content(self.node, content);
            TextSyncOutcome::Relayout
        }
    }

    pub fn sync_spans(
        &mut self,
        window: &mut Window,
        next: SmolStr,
        spans: Vec<TextSpan>,
        style: TextStyle,
    ) -> TextSyncOutcome {
        let next_sig = TextMetricSig::from_style(&style);
        let next_color = style.color;
        let metric_changed = self.last_sig != Some(next_sig);
        let can_paint_only = node_has_valid_box(window, self.node) && !metric_changed;
        self.last_text = next.clone();
        self.last_sig = Some(next_sig);
        self.last_color = Some(next_color);
        self.has_spans = !spans.is_empty();
        let content = TextContent {
            text: next,
            spans,
            style_override: Some(style),
            version: 1,
        };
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

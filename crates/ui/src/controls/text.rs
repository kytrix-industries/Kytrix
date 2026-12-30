use smol_str::SmolStr;

use crate::{
    app::Window,
    color::Color,
    context::UiContext,
    math::clamp_f32,
    style::{FontFamilyRole, LayoutStyle},
    text::shaper::{
        TextAlign, TextContent, TextOverflow, TextSpan, TextStyle, TextWrap, same_mono_width_shape,
        same_tabular_width_shape,
    },
    theme::{TextRole, Theme},
    tree::NodeId,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetainedTextMode {
    FixedBox,
    IntrinsicMono,
    IntrinsicTabularSans,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetainedTextUpdate {
    Unchanged,
    PaintOnly,
    Relayout,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MetricSig {
    family_role: FontFamilyRole,
    size_tenths: u16,
    font_weight: u16,
    tabular_nums: bool,
}

impl MetricSig {
    fn from_style(style: &TextStyle) -> Self {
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

#[inline]
fn node_has_valid_box(window: &Window, node: NodeId) -> bool {
    window.node_geometry(node).is_some_and(|g| {
        let w = g.local_rect.size.width.0;
        let h = g.local_rect.size.height.0;
        w.is_finite() && h.is_finite() && w > 0.5 && h > 0.5
    })
}

fn trailing_zero_split(text: &str) -> Option<usize> {
    let dot = text.find('.')?;
    let frac = &text[dot + 1..];
    let trimmed = frac.trim_end_matches('0').len();
    (trimmed < frac.len()).then_some(dot + 1 + trimmed)
}

#[derive(Clone, Debug)]
pub struct RetainedText {
    mode: RetainedTextMode,
    role: TextRole,
    color: Color,
    align: Option<TextAlign>,
    wrap: Option<TextWrap>,
    overflow: Option<TextOverflow>,
    max_lines: Option<Option<u32>>,
    font_weight: Option<u16>,
    tabular: Option<bool>,
    layout: LayoutStyle,
    pointer_transparent: bool,
    a11y_hidden: bool,
}

impl RetainedText {
    pub fn new(mode: RetainedTextMode, role: TextRole, color: Color) -> Self {
        Self {
            mode,
            role,
            color,
            align: None,
            wrap: None,
            overflow: None,
            max_lines: None,
            font_weight: None,
            tabular: None,
            layout: LayoutStyle::default(),
            pointer_transparent: false,
            a11y_hidden: false,
        }
    }

    pub const fn align(mut self, align: TextAlign) -> Self {
        self.align = Some(align);
        self
    }

    pub const fn wrap(mut self, wrap: TextWrap) -> Self {
        self.wrap = Some(wrap);
        self
    }

    pub const fn overflow(mut self, overflow: TextOverflow) -> Self {
        self.overflow = Some(overflow);
        self
    }

    pub const fn max_lines(mut self, max_lines: Option<u32>) -> Self {
        self.max_lines = Some(max_lines);
        self
    }

    pub const fn font_weight(mut self, font_weight: u16) -> Self {
        self.font_weight = Some(font_weight);
        self
    }

    pub const fn tabular(mut self, tabular: bool) -> Self {
        self.tabular = Some(tabular);
        self
    }

    pub fn layout(mut self, layout: LayoutStyle) -> Self {
        self.layout = layout;
        self
    }

    pub const fn pointer_transparent(mut self, transparent: bool) -> Self {
        self.pointer_transparent = transparent;
        self
    }

    pub const fn a11y_hidden(mut self, hidden: bool) -> Self {
        self.a11y_hidden = hidden;
        self
    }

    fn resolve_style(&self, theme: &Theme, color: Color) -> TextStyle {
        let mut st = theme.text_style(self.role, color);
        if let Some(a) = self.align {
            st.align = a;
        }
        if let Some(w) = self.wrap {
            st.wrap = w;
        }
        if let Some(o) = self.overflow {
            st.overflow = o;
        }
        if let Some(m) = self.max_lines {
            st.max_lines = m;
        }
        if let Some(fw) = self.font_weight {
            st.font_weight = fw;
        }
        if let Some(tab) = self.tabular {
            st.tabular_nums = tab;
        } else if matches!(
            self.mode,
            RetainedTextMode::IntrinsicMono | RetainedTextMode::IntrinsicTabularSans
        ) {
            st.tabular_nums = true;
        }
        st
    }

    pub fn mount(
        self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        initial: &str,
    ) -> RetainedTextHandle {
        let style = self.resolve_style(&ctx.theme, self.color);
        let initial_smol = SmolStr::new(initial);
        let node = ctx.mount_text_styled(parent, initial_smol.clone(), style.clone(), self.layout);
        if self.pointer_transparent {
            ctx.set_pointer_transparent(node);
        }
        if self.a11y_hidden {
            ctx.set_a11y_hidden(node, true);
        }
        let sig = MetricSig::from_style(&style);
        RetainedTextHandle {
            node,
            mode: self.mode,
            role: self.role,
            style,
            last_sig: Some(sig),
            last_text: initial_smol,
            last_dim_color: None,
            has_spans: false,
            custom_align: self.align,
            custom_wrap: self.wrap,
            custom_overflow: self.overflow,
            custom_max_lines: self.max_lines,
            custom_font_weight: self.font_weight,
            custom_tabular: self.tabular,
        }
    }
}

#[derive(Clone, Debug)]
pub struct RetainedTextHandle {
    node: NodeId,
    mode: RetainedTextMode,
    role: TextRole,
    style: TextStyle,
    last_sig: Option<MetricSig>,
    last_text: SmolStr,
    last_dim_color: Option<Color>,
    has_spans: bool,
    custom_align: Option<TextAlign>,
    custom_wrap: Option<TextWrap>,
    custom_overflow: Option<TextOverflow>,
    custom_max_lines: Option<Option<u32>>,
    custom_font_weight: Option<u16>,
    custom_tabular: Option<bool>,
}

impl RetainedTextHandle {
    pub fn adopt(
        node: NodeId,
        mode: RetainedTextMode,
        role: TextRole,
        initial_text: SmolStr,
        initial_style: TextStyle,
    ) -> Self {
        let sig = MetricSig::from_style(&initial_style);
        Self {
            node,
            mode,
            role,
            custom_align: Some(initial_style.align),
            custom_wrap: Some(initial_style.wrap),
            custom_overflow: Some(initial_style.overflow),
            custom_max_lines: Some(initial_style.max_lines),
            custom_font_weight: Some(initial_style.font_weight),
            custom_tabular: Some(initial_style.tabular_nums),
            style: initial_style,
            last_sig: Some(sig),
            last_text: initial_text,
            last_dim_color: None,
            has_spans: false,
        }
    }

    pub const fn node(&self) -> NodeId {
        self.node
    }

    pub const fn mode(&self) -> RetainedTextMode {
        self.mode
    }

    pub fn last_text(&self) -> &str {
        self.last_text.as_str()
    }

    pub fn invalidate_style(&mut self) {
        self.last_sig = None;
        self.last_dim_color = None;
    }

    pub(crate) fn set_mode_and_role(&mut self, mode: RetainedTextMode, role: TextRole) {
        self.mode = mode;
        self.role = role;
        self.last_sig = None;
        self.last_dim_color = None;
    }

    fn can_paint_only_text(&self, window: &Window, next: &str, metric_same: bool) -> bool {
        if !metric_same || !node_has_valid_box(window, self.node) {
            return false;
        }
        match self.mode {
            RetainedTextMode::FixedBox => true,
            RetainedTextMode::IntrinsicMono => {
                self.last_text.as_str() == next
                    || same_mono_width_shape(self.last_text.as_str(), next)
            }
            RetainedTextMode::IntrinsicTabularSans => {
                self.last_text.as_str() == next
                    || (self.style.tabular_nums
                        && same_tabular_width_shape(self.last_text.as_str(), next))
            }
        }
    }

    pub fn set_text(&mut self, window: &mut Window, text: &str) -> RetainedTextUpdate {
        if !window.is_alive(self.node) {
            return RetainedTextUpdate::Unchanged;
        }
        if !self.has_spans && self.last_text.as_str() == text {
            return RetainedTextUpdate::Unchanged;
        }
        let paint_only = self.can_paint_only_text(window, text, self.last_sig.is_some());
        let next = SmolStr::new(text);
        self.last_text = next.clone();
        self.last_dim_color = None;
        if self.has_spans {
            self.has_spans = false;
            let content = TextContent::styled(next, self.style.clone());
            if paint_only {
                window.set_text_content_paint_only(self.node, content);
                RetainedTextUpdate::PaintOnly
            } else {
                window.set_text_content(self.node, content);
                RetainedTextUpdate::Relayout
            }
        } else if paint_only {
            let _ = window.set_text_paint_only(self.node, next);
            RetainedTextUpdate::PaintOnly
        } else {
            let _ = window.set_text(self.node, next);
            RetainedTextUpdate::Relayout
        }
    }

    pub fn set_color(&mut self, window: &mut Window, color: Color) -> RetainedTextUpdate {
        if !window.is_alive(self.node) {
            return RetainedTextUpdate::Unchanged;
        }
        if !self.has_spans && self.style.color == color && self.last_sig.is_some() {
            return RetainedTextUpdate::Unchanged;
        }
        self.style.color = color;
        let next_sig = MetricSig::from_style(&self.style);
        let paint_only = self.last_sig == Some(next_sig) && node_has_valid_box(window, self.node);
        self.last_sig = Some(next_sig);
        self.last_dim_color = None;
        self.has_spans = false;
        let content = TextContent::styled(self.last_text.clone(), self.style.clone());
        if paint_only {
            window.set_text_content_paint_only(self.node, content);
            RetainedTextUpdate::PaintOnly
        } else {
            window.set_text_content(self.node, content);
            RetainedTextUpdate::Relayout
        }
    }

    pub fn set_text_and_color(
        &mut self,
        window: &mut Window,
        text: &str,
        color: Color,
    ) -> RetainedTextUpdate {
        if !window.is_alive(self.node) {
            return RetainedTextUpdate::Unchanged;
        }
        let color_same = !self.has_spans && self.style.color == color && self.last_sig.is_some();
        let text_same = !self.has_spans && self.last_text.as_str() == text;
        if color_same && text_same {
            return RetainedTextUpdate::Unchanged;
        }
        if color_same {
            return self.set_text(window, text);
        }
        let paint_only = self.can_paint_only_text(window, text, self.last_sig.is_some());
        self.style.color = color;
        let next_sig = MetricSig::from_style(&self.style);
        let next_smol = if text_same {
            self.last_text.clone()
        } else {
            let s = SmolStr::new(text);
            self.last_text = s.clone();
            s
        };
        self.last_sig = Some(next_sig);
        self.last_dim_color = None;
        self.has_spans = false;
        let content = TextContent::styled(next_smol, self.style.clone());
        if paint_only {
            window.set_text_content_paint_only(self.node, content);
            RetainedTextUpdate::PaintOnly
        } else {
            window.set_text_content(self.node, content);
            RetainedTextUpdate::Relayout
        }
    }

    pub fn set_align(&mut self, window: &mut Window, align: TextAlign) -> RetainedTextUpdate {
        if !window.is_alive(self.node) {
            return RetainedTextUpdate::Unchanged;
        }
        self.custom_align = Some(align);
        if self.style.align == align && self.last_sig.is_some() {
            return RetainedTextUpdate::Unchanged;
        }
        self.style.align = align;
        let next_sig = MetricSig::from_style(&self.style);
        let paint_only = self.last_sig == Some(next_sig) && node_has_valid_box(window, self.node);
        self.last_sig = Some(next_sig);
        let content = TextContent::styled(self.last_text.clone(), self.style.clone());
        if paint_only {
            window.set_text_content_paint_only(self.node, content);
            RetainedTextUpdate::PaintOnly
        } else {
            window.set_text_content(self.node, content);
            RetainedTextUpdate::Relayout
        }
    }

    pub fn set_text_content(
        &mut self,
        window: &mut Window,
        content: TextContent,
    ) -> RetainedTextUpdate {
        if !window.is_alive(self.node) {
            return RetainedTextUpdate::Unchanged;
        }
        let next_style = content
            .style_override
            .clone()
            .unwrap_or_else(|| self.style.clone());
        let next_sig = MetricSig::from_style(&next_style);
        let next_has_spans = !content.spans.is_empty();
        if !next_has_spans
            && !self.has_spans
            && self.last_text == content.text
            && self.last_sig == Some(next_sig)
            && self.style.color == next_style.color
        {
            return RetainedTextUpdate::Unchanged;
        }
        let metric_same = self.last_sig == Some(next_sig);
        let paint_only = self.can_paint_only_text(window, content.text.as_str(), metric_same);
        self.last_text = content.text.clone();
        self.style = next_style;
        self.last_sig = Some(next_sig);
        self.last_dim_color = None;
        self.has_spans = next_has_spans;
        if paint_only {
            window.set_text_content_paint_only(self.node, content);
            RetainedTextUpdate::PaintOnly
        } else {
            window.set_text_content(self.node, content);
            RetainedTextUpdate::Relayout
        }
    }

    pub fn set_dimmed_decimal(
        &mut self,
        window: &mut Window,
        text: &str,
        main: Color,
        dim: Color,
    ) -> RetainedTextUpdate {
        if !window.is_alive(self.node) {
            return RetainedTextUpdate::Unchanged;
        }
        let split = trailing_zero_split(text);
        let expected_dim = split.map(|_| dim);
        if self.last_text.as_str() == text
            && self.style.color == main
            && self.last_dim_color == expected_dim
            && self.last_sig.is_some()
            && self.has_spans == split.is_some()
        {
            return RetainedTextUpdate::Unchanged;
        }
        self.style.color = main;
        let next_sig = MetricSig::from_style(&self.style);
        let paint_only = self.can_paint_only_text(window, text, self.last_sig == Some(next_sig));
        let next_smol = SmolStr::new(text);
        self.last_text = next_smol.clone();
        self.last_sig = Some(next_sig);
        self.last_dim_color = expected_dim;
        let spans = match split {
            Some(start) => {
                self.has_spans = true;
                vec![TextSpan {
                    start,
                    end: text.len(),
                    color: Some(dim),
                    font_weight: None,
                    font_slant: None,
                    underline: None,
                }]
            }
            None => {
                self.has_spans = false;
                Vec::new()
            }
        };
        let content = TextContent {
            text: next_smol,
            spans,
            style_override: Some(self.style.clone()),
            version: 1,
        };
        if paint_only {
            window.set_text_content_paint_only(self.node, content);
            RetainedTextUpdate::PaintOnly
        } else {
            window.set_text_content(self.node, content);
            RetainedTextUpdate::Relayout
        }
    }

    pub fn sync_theme(&mut self, window: &mut Window, theme: &Theme, color: Color) {
        if !window.is_alive(self.node) {
            return;
        }
        let mut st = theme.text_style(self.role, color);
        if let Some(a) = self.custom_align {
            st.align = a;
        }
        if let Some(w) = self.custom_wrap {
            st.wrap = w;
        }
        if let Some(o) = self.custom_overflow {
            st.overflow = o;
        }
        if let Some(m) = self.custom_max_lines {
            st.max_lines = m;
        }
        if let Some(fw) = self.custom_font_weight {
            st.font_weight = fw;
        }
        if let Some(tab) = self.custom_tabular {
            st.tabular_nums = tab;
        } else if matches!(
            self.mode,
            RetainedTextMode::IntrinsicMono | RetainedTextMode::IntrinsicTabularSans
        ) {
            st.tabular_nums = true;
        }
        let next_sig = MetricSig::from_style(&st);
        let paint_only = self.last_sig == Some(next_sig) && node_has_valid_box(window, self.node);
        self.style = st.clone();
        self.last_sig = Some(next_sig);
        if self.has_spans
            && let Some(dim) = self.last_dim_color
        {
            let text = self.last_text.clone();
            let _ = self.set_dimmed_decimal(window, text.as_str(), color, dim);
            return;
        }
        let content = TextContent::styled(self.last_text.clone(), st);
        if paint_only {
            window.set_text_content_paint_only(self.node, content);
        } else {
            window.set_text_content(self.node, content);
        }
    }
}

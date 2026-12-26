use smol_str::SmolStr;
use ui::{
    app::Window,
    math::scale_logical_length,
    text::shaper::{TextContent, TextStyle},
    tree::NodeId,
};

pub fn same_tabular_width_shape(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut ia = a.chars();
    let mut ib = b.chars();
    loop {
        match (ia.next(), ib.next()) {
            (Some(ca), Some(cb)) => {
                let matches = match (ca, cb) {
                    ('0'..='9', '0'..='9') => true,
                    ('+' | '-', '+' | '-') => true,
                    _ => ca == cb,
                };
                if !matches {
                    return false;
                }
            }
            (None, None) => return true,
            _ => return false,
        }
    }
}

pub fn set_text_shape_aware(
    window: &mut Window,
    node: NodeId,
    prev: &mut SmolStr,
    next: SmolStr,
) -> bool {
    if *prev == next {
        return false;
    }
    let same_shape = !prev.is_empty() && same_tabular_width_shape(prev.as_str(), next.as_str());
    *prev = next.clone();
    if same_shape {
        let _ = window.set_text_paint_only(node, next);
    } else {
        let _ = window.set_text(node, next);
    }
    true
}

pub fn set_text_content_shape_aware(
    window: &mut Window,
    node: NodeId,
    prev: &mut SmolStr,
    next: SmolStr,
    style: TextStyle,
    force_style: bool,
) -> bool {
    if !force_style && *prev == next {
        return false;
    }
    let same_shape = !prev.is_empty() && same_tabular_width_shape(prev.as_str(), next.as_str());
    *prev = next.clone();
    let content = TextContent::styled(next, style);
    if same_shape {
        let _ = window.set_text_content_paint_only(node, content);
    } else {
        window.set_text_content(node, content);
    }
    true
}

pub fn effective_height(logical_px: f32, dpr: f32) -> f32 {
    let scale = if dpr.is_finite() { dpr.max(1.0) } else { 1.0 };
    scale_logical_length(logical_px, scale).max(1.0) / scale
}

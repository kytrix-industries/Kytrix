use std::ops::Range;

use accesskit::{ActionRequest, Role, Toggled, TreeUpdate};
use ahash::AHashMap;
use platform_clipboard::api::MemoryClipboard;
use smallvec::SmallVec;
use smol_str::SmolStr;

use crate::{
    animation::NodeMotionSnapshot,
    app::{App, FrameOutcome, Window},
    canvas::CanvasCapability,
    color::Color,
    error::RenderError,
    event::{
        EditorImeSnapshot, ImeClause, ImeEvent, ImePreedit, InputKind, KeyCode, KeyState,
        Modifiers, PointerButton, ScrollDelta, ScrollPhase,
    },
    interaction::DispatchOutcome,
    math::{Affine2D, LogicalPoint, LogicalRect, LogicalSize, ScaleFactor, Vec2, fin_f32, px},
    reactive::ReactiveRuntime,
    render::{
        bridge::NativeRenderer,
        types::{BackendMode, RendererBackend},
    },
    style::Clip,
    text::shaper::{ShapedLine, TextAlign, TextShaper, TextStyle},
    tree::{NodeId, NodeKind, WindowId},
};

#[cfg(target_os = "windows")]
pub(crate) type HeadlessRenderer =
    NativeRenderer<platform_desktop_render::windows::renderer::D3d12Renderer>;
#[cfg(target_os = "macos")]
pub(crate) type HeadlessRenderer =
    NativeRenderer<platform_desktop_render::macos::renderer::MetalRenderer>;
#[cfg(target_os = "linux")]
pub(crate) type HeadlessRenderer =
    NativeRenderer<platform_desktop_render::linux::renderer::VulkanRenderer>;

pub type GpuTelemetry = platform_desktop_render::packet::GpuTelemetry;
pub type RenderStats = platform_desktop_render::packet::RenderStats;
pub type ImageDiffMetrics = platform_desktop_render::packet::ImageDiffMetrics;
pub type RegionStats = platform_desktop_render::packet::RegionStats;
pub type RgbaImage = platform_desktop_render::packet::RgbaImage;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SceneSnapshot {
    pub generation: u64,
    pub viewport_px: [u32; 2],
    pub clear_color: Color,
    pub clip_count: usize,
    pub quad_count: usize,
    pub tex_quad_count: usize,
    pub canvas_count: usize,
    pub image_count: usize,
    pub backdrop_blur_count: usize,
    pub brand_loader_count: usize,
    pub batch_item_count: usize,
    pub quad_batches: usize,
    pub micro_canvas_batches: usize,
    pub batch_rebuilds: u64,
    pub last_render_stats: RenderStats,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ImeSnapshot {
    pub editor: EditorImeSnapshot,
    pub preedit_text: Option<String>,
    pub has_preedit: bool,
}

#[derive(Clone, Debug)]
pub struct DomDumpNode {
    pub id: NodeId,
    pub parent: Option<NodeId>,
    pub depth: usize,
    pub kind: &'static str,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub visible: bool,
    pub z_index: i32,
    pub focused: bool,
    pub hovered: bool,
    pub a11y_role: Option<Role>,
    pub a11y_label: Option<String>,
    pub a11y_value: Option<String>,
    pub a11y_toggled: Option<Toggled>,
    pub a11y_expanded: Option<bool>,
    pub a11y_selected: Option<bool>,
    pub a11y_modal: bool,
    pub a11y_numeric: Option<(f64, f64, f64)>,
    pub text: Option<String>,
}

pub fn dump_dom_nodes(window: &Window) -> Vec<DomDumpNode> {
    let mut out = Vec::new();
    collect_node(window, window.root(), None, 0, true, (0.0, 0.0), &mut out);
    out
}

pub fn node_text_style(window: &Window, node: NodeId) -> Option<TextStyle> {
    matches!(window.tree().kind(node), Some(NodeKind::Text(_))).then(|| {
        let ov = window
            .text_content(node)
            .and_then(|c| c.style_override.as_ref());
        Window::text_style_for(window.tree(), ov, node)
    })
}

fn collect_node(
    w: &Window,
    node: NodeId,
    parent: Option<NodeId>,
    depth: usize,
    pvis: bool,
    acc_translate: (f32, f32),
    out: &mut Vec<DomDumpNode>,
) {
    let tree = w.tree();
    let kind = match tree.kind(node).unwrap_or(NodeKind::Box) {
        NodeKind::Box => "Box",
        NodeKind::Text(_) => "Text",
        NodeKind::Image(_) => "Image",
        NodeKind::Canvas(_) => "Canvas",
        NodeKind::BrandLoader => "BrandLoader",
    };
    let geom = tree.geometry(node).unwrap_or_default();
    let g = geom.world_rect;
    let m = w.timeline().node_motion(node);
    let tx = acc_translate.0
        + if m.translate.x.is_finite() {
            m.translate.x
        } else {
            0.0
        };
    let ty = acc_translate.1
        + if m.translate.y.is_finite() {
            m.translate.y
        } else {
            0.0
        };
    let visible = pvis
        && !geom.overflow_hidden
        && tree
            .layout_style(node)
            .is_none_or(|s| s.taffy.display != taffy::style::Display::None)
        && tree.visual_style(node).is_none_or(|v| v.opacity > 0.001)
        && m.opacity.is_none_or(|o| o > 0.001)
        && tree.inherited_style(node).is_none_or(|s| s.visible);
    let rare = tree.rare(node);
    out.push(DomDumpNode {
        id: node,
        parent,
        depth,
        kind,
        x: g.origin.x.0 + tx,
        y: g.origin.y.0 + ty,
        width: g.size.width.0,
        height: g.size.height.0,
        visible,
        z_index: rare.map_or(0, |r| r.z_index),
        focused: w.focused_node() == Some(node),
        hovered: w.is_hovered(node),
        a11y_role: rare.and_then(|r| r.a11y_role),
        a11y_label: rare
            .and_then(|r| r.a11y_label.as_ref())
            .map(ToString::to_string),
        a11y_value: rare
            .and_then(|r| r.a11y_value.as_ref())
            .map(ToString::to_string),
        a11y_toggled: rare.and_then(|r| r.a11y_toggled),
        a11y_expanded: rare.and_then(|r| r.a11y_expanded),
        a11y_selected: rare.and_then(|r| r.a11y_selected),
        a11y_modal: rare.is_some_and(|r| r.a11y_modal),
        a11y_numeric: rare.and_then(|r| r.a11y_numeric),
        text: w.text(node).map(ToString::to_string),
    });
    for &c in tree.children_slice(node) {
        collect_node(w, c, Some(node), depth + 1, visible, (tx, ty), out);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct RenderedTextSample {
    pub id: NodeId,
    pub parent: Option<NodeId>,
    pub text: String,
    pub layout_rect: LogicalRect,
    pub glyph_rect: LogicalRect,
    pub clipped_glyph_rect: Option<LogicalRect>,
    pub effective_opacity: f32,
    pub stacking_key: (i32, i32),
    pub is_clipped_by_ancestor: bool,
    pub is_editor: bool,
    pub is_truncated: bool,
    pub nearest_bg_node: Option<NodeId>,
    pub nearest_bg_rect: Option<LogicalRect>,
    pub nearest_bg_clips: bool,
    pub clip_rect: LogicalRect,
}

pub fn effective_opacity(window: &Window, node: NodeId) -> f32 {
    let tree = window.tree();
    if !tree.is_alive(node) {
        return 0.0;
    }
    let mut op = 1.0f32;
    let mut cur = Some(node);
    while let Some(n) = cur {
        let Some(slot) = tree.slot(n) else {
            return 0.0;
        };
        if slot.layout_style.taffy.display == taffy::style::Display::None
            || slot.geometry.overflow_hidden
            || !slot.inherited_style.visible
        {
            return 0.0;
        }
        let raw_op = slot.visual_style.opacity;
        if !(raw_op.is_finite() && raw_op > 0.0) {
            return 0.0;
        }
        op *= raw_op.clamp(0.0, 1.0);
        if let Some(m_op) = window.timeline().node_motion(n).opacity {
            op *= fin_f32(m_op, 1.0).clamp(0.0, 1.0);
        }
        if !(op.is_finite() && op > 0.0) {
            return 0.0;
        }
        cur = tree.parent(n);
    }
    fin_f32(op, 0.0).clamp(0.0, 1.0)
}

pub fn node_effective_screen_rect(window: &Window, node: NodeId) -> Option<LogicalRect> {
    let tree = window.tree();
    if !tree.is_alive(node) {
        return None;
    }
    tree.geometry(node)?;
    let mut chain: SmallVec<[NodeId; 16]> = SmallVec::new();
    let mut cur = Some(node);
    while let Some(n) = cur {
        chain.push(n);
        cur = tree.parent(n);
    }
    chain.reverse();

    let dpr = window.scale().value().max(1.0);
    let mut scroll = Vec2::ZERO;
    let mut world_tf = Affine2D::IDENTITY;
    for &n in &chain {
        let slot = tree.slot(n)?;
        let lr = scrolled_logical_rect(slot.geometry.physical_rect, scroll, dpr);
        let snap = window.timeline().node_motion(n);
        let static_tf = slot.visual_style.transform.to_affine(lr);
        let pivot = Vec2::new(
            lr.origin.x.0 + lr.size.width.0 * 0.5,
            lr.origin.y.0 + lr.size.height.0 * 0.5,
        );
        let motion_tf = snapshot_logical_affine(snap, pivot);
        world_tf = static_tf.then(motion_tf).then(world_tf);
        if n == node {
            let base = snap.rect_override().map_or(lr, |[x, y, w, h]| {
                LogicalRect::new(px(x), px(y), px(w), px(h))
            });
            return Some(transform_rect_preserving_origin(world_tf, base));
        }
        if let Some(s) = window.scroll().get(n) {
            scroll = Vec2::new(scroll.x + s.offset.x.0, scroll.y + s.offset.y.0);
        }
    }
    None
}

fn scrolled_logical_rect(phys: [f32; 4], scroll: Vec2, dpr: f32) -> LogicalRect {
    let sx = (scroll.x * dpr).round();
    let sy = (scroll.y * dpr).round();
    LogicalRect::new(
        px((phys[0] - sx) / dpr),
        px((phys[1] - sy) / dpr),
        px(phys[2] / dpr),
        px(phys[3] / dpr),
    )
}

fn snapshot_logical_affine(snap: NodeMotionSnapshot, pivot: Vec2) -> Affine2D {
    let (px_c, py_c) = (fin_f32(pivot.x, 0.0), fin_f32(pivot.y, 0.0));
    let (sx, sy) = (
        fin_f32(snap.scale.x, 1.0).max(0.0),
        fin_f32(snap.scale.y, 1.0).max(0.0),
    );
    let (rot, tx, ty) = (
        fin_f32(snap.rotate_rad, 0.0),
        fin_f32(snap.translate.x, 0.0),
        fin_f32(snap.translate.y, 0.0),
    );
    let has_s = (sx - 1.0).abs() > 1e-6 || (sy - 1.0).abs() > 1e-6;
    if rot != 0.0 || has_s {
        let mut m = Affine2D::translate(-px_c, -py_c);
        if has_s {
            m = m.then(Affine2D::scale(sx, sy));
        }
        if rot != 0.0 {
            m = m.then(Affine2D::rotate(rot));
        }
        m.then(Affine2D::translate(px_c + tx, py_c + ty))
    } else if tx != 0.0 || ty != 0.0 {
        Affine2D::translate(tx, ty)
    } else {
        Affine2D::IDENTITY
    }
}

fn transform_rect_preserving_origin(tf: Affine2D, r: LogicalRect) -> LogicalRect {
    if tf.is_identity() {
        return r;
    }
    if !(r.size.width.0.is_finite()
        && r.size.width.0 > 0.0
        && r.size.height.0.is_finite()
        && r.size.height.0 > 0.0)
    {
        let [x, y] = tf.transform_xy(r.origin.x.0, r.origin.y.0);
        return LogicalRect::new(
            px(fin_f32(x, 0.0)),
            px(fin_f32(y, 0.0)),
            px(fin_f32(r.size.width.0, 0.0).max(0.0)),
            px(fin_f32(r.size.height.0, 0.0).max(0.0)),
        );
    }
    tf.transform_rect(r)
}

#[derive(Clone, Copy)]
struct TextInspectWalk {
    scroll: Vec2,
    world_tf: Affine2D,
    op: f32,
    clip_rect: [f32; 4],
    clipped_by_ancestor: bool,
    portal_z: i32,
    local_z: i32,
    nearest_bg: Option<(NodeId, LogicalRect, bool)>,
    row_center_y: f32,
    row_center: bool,
}

fn opt_center_line(line: &ShapedLine, fs: f32) -> f32 {
    match line.runs.as_slice() {
        [] => line.baseline - fs * 0.35,
        [r] => r.baseline - r.opt_mid,
        runs => runs.iter().map(|r| r.baseline - r.opt_mid).sum::<f32>() / runs.len() as f32,
    }
}

fn intersect_rect(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    let x0 = a[0].max(b[0]);
    let y0 = a[1].max(b[1]);
    let x1 = a[2].min(b[2]).max(x0);
    let y1 = a[3].min(b[3]).max(y0);
    [x0, y0, x1, y1]
}

struct CollectTextParams<'a> {
    window: &'a Window,
    shaper: &'a mut TextShaper,
    dpr: f32,
    portal_root: NodeId,
    out: &'a mut Vec<RenderedTextSample>,
}

fn collect_rendered_texts(window: &Window, shaper: &mut TextShaper) -> Vec<RenderedTextSample> {
    let dpr = window.scale().value().max(1.0);
    let vp = window.viewport_px();
    let vp_rect = [0.0, 0.0, vp[0] as f32 / dpr, vp[1] as f32 / dpr];
    let portal_root = window.portal_root();
    let mut out = Vec::new();
    let mut params = CollectTextParams {
        window,
        shaper,
        dpr,
        portal_root,
        out: &mut out,
    };
    collect_rendered_text_node(
        &mut params,
        window.root(),
        None,
        TextInspectWalk {
            scroll: Vec2::ZERO,
            world_tf: Affine2D::IDENTITY,
            op: 1.0,
            clip_rect: vp_rect,
            clipped_by_ancestor: false,
            portal_z: 0,
            local_z: 0,
            nearest_bg: None,
            row_center_y: f32::NAN,
            row_center: false,
        },
    );
    out
}

fn collect_rendered_text_node(
    params: &mut CollectTextParams<'_>,
    node: NodeId,
    parent: Option<NodeId>,
    w: TextInspectWalk,
) {
    let window = params.window;
    let dpr = params.dpr;
    let portal_root = params.portal_root;
    let tree = window.tree();
    let Some(slot) = tree.slot(node) else {
        return;
    };
    let raw_op = slot.visual_style.opacity;
    if slot.layout_style.taffy.display == taffy::style::Display::None
        || slot.geometry.overflow_hidden
        || !slot.inherited_style.visible
        || !(raw_op.is_finite() && raw_op > 0.0)
    {
        return;
    }
    let node_op = raw_op.clamp(0.0, 1.0);
    let snap = window.timeline().node_motion(node);
    let snap_op = snap
        .opacity
        .map_or(1.0, |o| fin_f32(o, 1.0).clamp(0.0, 1.0));
    let eff_op = w.op * node_op * snap_op;
    if !(eff_op.is_finite() && eff_op > 0.001) {
        return;
    }

    let lr = scrolled_logical_rect(slot.geometry.physical_rect, w.scroll, dpr);
    let static_tf = slot.visual_style.transform.to_affine(lr);
    let pivot = Vec2::new(
        lr.origin.x.0 + lr.size.width.0 * 0.5,
        lr.origin.y.0 + lr.size.height.0 * 0.5,
    );
    let motion_tf = snapshot_logical_affine(snap, pivot);
    let world_tf = static_tf.then(motion_tf).then(w.world_tf);
    let base_lr = snap.rect_override().map_or(lr, |[x, y, rw, rh]| {
        LogicalRect::new(px(x), px(y), px(rw), px(rh))
    });
    let screen_rect = transform_rect_preserving_origin(world_tf, base_lr);

    let node_z = slot.rare.as_deref().map_or(0, |r| r.z_index);
    let (portal_z, local_z) = if parent == Some(portal_root) {
        (node_z, node_z)
    } else {
        (w.portal_z, w.local_z.max(node_z))
    };

    let clip = slot.layout_style.clip;
    let clips_children = !matches!(clip, Clip::None);
    let (child_clip_rect, child_clipped) = if clips_children {
        (
            intersect_rect(
                w.clip_rect,
                [
                    screen_rect.origin.x.0,
                    screen_rect.origin.y.0,
                    screen_rect.right().0,
                    screen_rect.bottom().0,
                ],
            ),
            true,
        )
    } else {
        (w.clip_rect, w.clipped_by_ancestor)
    };

    let next_bg = if matches!(slot.kind, NodeKind::Box) {
        let vis = &slot.visual_style;
        let has_painted_bg = !vis.background.is_transparent()
            || vis.gradient.is_some()
            || snap.fill.is_some_and(|c| !c.is_transparent())
            || (vis.border.width.0 > 0.0 && !vis.border.color.is_transparent());
        if has_painted_bg {
            Some((node, screen_rect, clips_children))
        } else {
            w.nearest_bg
        }
    } else {
        w.nearest_bg
    };

    if matches!(slot.kind, NodeKind::Text(_))
        && let Some(c) = window.texts().get(node)
        && !c.text.trim().is_empty()
    {
        let is_editor = window.text_to_editor().contains_key(&node);
        let style = Window::text_style_for(tree, c.style_override.as_ref(), node);
        let lw = slot.geometry.local_rect.size.width.0.max(lr.size.width.0);
        let res = if is_editor && style.align == TextAlign::End {
            3.0
        } else {
            0.0
        };
        let max_w = (lw > 0.0).then_some((lw - res).max(1.0) + 0.01);
        let shaped = params.shaper.shape(&c.text, &c.spans, &style, max_w);

        let (mut gx0, mut gx1) = (f32::INFINITY, f32::NEG_INFINITY);
        for line in &shaped.lines {
            if line.runs.is_empty() {
                gx0 = gx0.min(line.x_offset);
                gx1 = gx1.max(line.x_offset + line.width);
            } else {
                for run in &line.runs {
                    gx0 = gx0.min(run.x_start);
                    gx1 = gx1.max(run.x_start + run.advance);
                }
            }
        }
        if !gx0.is_finite() || !gx1.is_finite() || gx1 < gx0 {
            gx0 = 0.0;
            gx1 = shaped.width.max(0.0);
        }

        let (gy0, gy1) = if let [l] = shaped.lines.as_slice()
            && (lr.size.height.0 - (l.bottom - l.top).max(1.0)).abs() <= 2.0
        {
            let align_self = slot.layout_style.taffy.align_self;
            let row_cy = (w.row_center_y.is_finite()
                && align_self.map_or(w.row_center, |a| a == taffy::style::AlignItems::CENTER))
            .then_some(w.row_center_y)
            .filter(|&cy| ((lr.origin.y.0 + lr.size.height.0 * 0.5) - cy).abs() <= 1.5);
            let target_cy = row_cy.unwrap_or(lr.origin.y.0 + lr.size.height.0 * 0.5);
            let base_y = target_cy - opt_center_line(l, style.font_size.0);
            (base_y + l.top, base_y + l.bottom)
        } else if let (Some(first), Some(last)) = (shaped.lines.first(), shaped.lines.last()) {
            (lr.origin.y.0 + first.top, lr.origin.y.0 + last.bottom)
        } else {
            (lr.origin.y.0, lr.origin.y.0 + shaped.height.max(0.0))
        };

        let local_glyph = LogicalRect::new(
            px(lr.origin.x.0 + gx0),
            px(gy0),
            px((gx1 - gx0).max(0.0)),
            px((gy1 - gy0).max(0.0)),
        );
        let glyph_rect = transform_rect_preserving_origin(world_tf, local_glyph);
        let clipped = intersect_rect(
            [
                glyph_rect.origin.x.0,
                glyph_rect.origin.y.0,
                glyph_rect.right().0,
                glyph_rect.bottom().0,
            ],
            w.clip_rect,
        );
        let clipped_glyph_rect =
            ((clipped[2] - clipped[0]) > 0.5 && (clipped[3] - clipped[1]) > 0.5).then(|| {
                LogicalRect::new(
                    px(clipped[0]),
                    px(clipped[1]),
                    px(clipped[2] - clipped[0]),
                    px(clipped[3] - clipped[1]),
                )
            });

        params.out.push(RenderedTextSample {
            id: node,
            parent,
            text: c.text.to_string(),
            layout_rect: screen_rect,
            glyph_rect,
            clipped_glyph_rect,
            effective_opacity: eff_op,
            stacking_key: (portal_z, local_z),
            is_clipped_by_ancestor: w.clipped_by_ancestor,
            is_editor,
            is_truncated: shaped.truncated,
            nearest_bg_node: w.nearest_bg.map(|(id, _, _)| id),
            nearest_bg_rect: w.nearest_bg.map(|(_, r, _)| r),
            nearest_bg_clips: w.nearest_bg.is_some_and(|(_, _, c)| c),
            clip_rect: LogicalRect::new(
                px(w.clip_rect[0]),
                px(w.clip_rect[1]),
                px((w.clip_rect[2] - w.clip_rect[0]).max(0.0)),
                px((w.clip_rect[3] - w.clip_rect[1]).max(0.0)),
            ),
        });
    }

    if slot.children.is_empty() {
        return;
    }

    let tf = &slot.layout_style.taffy;
    let (is_flex_row, align_items_center) = if tf.display == taffy::style::Display::Flex
        && matches!(
            tf.flex_direction,
            taffy::style::FlexDirection::Row | taffy::style::FlexDirection::RowReverse
        ) {
        (true, tf.align_items == taffy::style::AlignItems::CENTER)
    } else {
        (false, false)
    };
    let (child_scroll, row_cy) = match window.scroll().get(node) {
        Some(s) => {
            let cs = Vec2::new(w.scroll.x + s.offset.x.0, w.scroll.y + s.offset.y.0);
            let cy = if is_flex_row {
                (slot.geometry.physical_rect[1] - (cs.y * dpr).round()
                    + slot.geometry.physical_rect[3] * 0.5)
                    / dpr
            } else {
                f32::NAN
            };
            (cs, cy)
        }
        None => (
            w.scroll,
            if is_flex_row {
                lr.origin.y.0 + lr.size.height.0 * 0.5
            } else {
                f32::NAN
            },
        ),
    };

    let child_walk = TextInspectWalk {
        scroll: child_scroll,
        world_tf,
        op: eff_op,
        clip_rect: child_clip_rect,
        clipped_by_ancestor: child_clipped,
        portal_z,
        local_z,
        nearest_bg: next_bg,
        row_center_y: row_cy,
        row_center: align_items_center,
    };

    let mut kids: SmallVec<[NodeId; 16]> = SmallVec::from_slice(tree.children_slice(node));
    if kids
        .iter()
        .any(|&c| tree.rare(c).is_some_and(|r| r.z_index != 0))
    {
        kids.sort_by_key(|&c| tree.rare(c).map_or(0, |r| r.z_index));
    }
    for c in kids {
        collect_rendered_text_node(params, c, Some(node), child_walk);
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HeadlessBackend {
    #[default]
    Auto,
    Software,
    Hardware,
}

pub struct HeadlessApp {
    app: App,
    now_s: f64,
    backend_kind: HeadlessBackend,
    renderers: AHashMap<WindowId, HeadlessRenderer>,
    inspect_shaper: TextShaper,
}

impl Default for HeadlessApp {
    fn default() -> Self {
        Self::new(HeadlessBackend::Auto)
    }
}

impl HeadlessApp {
    pub fn new(backend_kind: HeadlessBackend) -> Self {
        Self {
            app: App::new(),
            now_s: 0.0,
            backend_kind,
            renderers: AHashMap::new(),
            inspect_shaper: TextShaper::new(),
        }
    }
    pub const fn canvas_capability(&self) -> CanvasCapability {
        CanvasCapability::mint()
    }
    pub fn clock_s(&self) -> f64 {
        self.now_s
    }
    pub fn app(&self) -> &App {
        &self.app
    }
    pub fn app_mut(&mut self) -> &mut App {
        &mut self.app
    }
    pub fn reactive(&self) -> &ReactiveRuntime {
        self.app.reactive()
    }
    pub fn reactive_mut(&mut self) -> &mut ReactiveRuntime {
        self.app.reactive_mut()
    }
    pub fn window(&self, id: WindowId) -> Option<&Window> {
        self.app.window(id)
    }
    pub fn window_mut(&mut self, id: WindowId) -> Option<&mut Window> {
        self.app.window_mut(id)
    }
    pub fn window_and_reactive_mut(
        &mut self,
        id: WindowId,
    ) -> Option<(&mut Window, &mut ReactiveRuntime)> {
        self.app.window_and_reactive_mut(id)
    }
    pub fn batch_rebuilds(&self, id: WindowId) -> u64 {
        self.renderers
            .get(&id)
            .map_or(0, HeadlessRenderer::batch_rebuilds)
    }
    pub fn kawase_pass_count(&self, id: WindowId) -> u64 {
        self.renderers
            .get(&id)
            .map_or(0, HeadlessRenderer::kawase_pass_count)
    }
    pub fn gpu_telemetry(&self, id: WindowId) -> Option<GpuTelemetry> {
        self.renderers.get(&id).map(HeadlessRenderer::gpu_telemetry)
    }
    pub fn last_gpu_time_us(&self, id: WindowId) -> Option<f64> {
        self.renderers
            .get(&id)
            .and_then(RendererBackend::last_gpu_time_us_opt)
    }
    pub fn flush_gpu_and_read_time_us(&mut self, id: WindowId) -> Option<f64> {
        self.renderers
            .get_mut(&id)
            .and_then(RendererBackend::flush_gpu_and_read_time_us)
    }
    pub fn trim_idle_resources(&mut self, id: WindowId) -> Result<(), RenderError> {
        self.renderers
            .get_mut(&id)
            .map_or(Ok(()), RendererBackend::trim_idle_resources)
    }
    pub fn create_window(
        &mut self,
        title: impl Into<String>,
        vp: LogicalSize,
        scale: ScaleFactor,
    ) -> Result<WindowId, RenderError> {
        self.create_window_inner(title.into(), vp, scale)
    }

    fn create_window_inner(
        &mut self,
        title: String,
        vp: LogicalSize,
        scale: ScaleFactor,
    ) -> Result<WindowId, RenderError> {
        let id = self.app.create_window(title, vp, scale);
        let [w, h] = self.app.window(id).map_or([1, 1], Window::viewport_px);
        let mode = match self.backend_kind {
            HeadlessBackend::Auto => BackendMode::Auto,
            HeadlessBackend::Software => BackendMode::Software,
            HeadlessBackend::Hardware => BackendMode::Hardware,
        };
        self.attach_renderer(id, HeadlessRenderer::new_headless(w, h, mode))
    }
    pub(crate) fn attach_renderer(
        &mut self,
        id: WindowId,
        res: Result<HeadlessRenderer, RenderError>,
    ) -> Result<WindowId, RenderError> {
        match res {
            Ok(r) => {
                self.renderers.insert(id, r);
                Ok(id)
            }
            Err(e) => {
                self.app.close_window(id);
                Err(e)
            }
        }
    }
    pub fn close_window(&mut self, id: WindowId) -> bool {
        self.renderers.remove(&id);
        self.app.close_window(id)
    }
    pub fn resize_window(&mut self, id: WindowId, vp: LogicalSize, scale: ScaleFactor) {
        if let Some(w) = self.app.window_mut(id) {
            w.resize(vp, scale);
        }
    }
    pub fn inject_input(&mut self, id: WindowId, input: InputKind) -> DispatchOutcome {
        self.app
            .window_mut(id)
            .map_or_else(DispatchOutcome::default, |w| w.handle_input(&input))
    }
    pub fn click(&mut self, id: WindowId, x: f32, y: f32) -> DispatchOutcome {
        let (position, modifiers, button) = (
            LogicalPoint::new(px(x), px(y)),
            Modifiers::default(),
            PointerButton::Primary,
        );
        self.inject_input(
            id,
            InputKind::PointerMove {
                position,
                modifiers,
            },
        );
        self.inject_input(
            id,
            InputKind::PointerDown {
                position,
                button,
                modifiers,
            },
        );
        self.inject_input(
            id,
            InputKind::PointerUp {
                position,
                button,
                modifiers,
            },
        )
    }
    pub fn scroll(&mut self, id: WindowId, x: f32, y: f32, dx: f32, dy: f32) -> DispatchOutcome {
        self.inject_input(
            id,
            InputKind::Scroll {
                position: LogicalPoint::new(px(x), px(y)),
                delta: ScrollDelta::Pixels(LogicalPoint::new(px(dx), px(dy))),
                phase: ScrollPhase::Update,
                modifiers: Modifiers::empty(),
            },
        )
    }
    pub fn key_tap(
        &mut self,
        id: WindowId,
        code: KeyCode,
        modifiers: Modifiers,
    ) -> DispatchOutcome {
        let mk = |state| InputKind::Key {
            code,
            state,
            modifiers,
            repeat: false,
            text: None,
        };
        let down = self.inject_input(id, mk(KeyState::Down));
        self.inject_input(id, mk(KeyState::Up));
        down
    }
    pub fn type_text(&mut self, id: WindowId, text: &str) -> DispatchOutcome {
        let mut last = DispatchOutcome::default();
        for ch in text.chars() {
            let mut buf = [0u8; 4];
            let s = SmolStr::new(ch.encode_utf8(&mut buf));
            last = self.inject_input(
                id,
                InputKind::Key {
                    code: KeyCode::Unknown(0),
                    state: KeyState::Down,
                    repeat: false,
                    text: Some(s),
                    modifiers: Modifiers::empty(),
                },
            );
        }
        last
    }
    pub fn ime_enable(&mut self, id: WindowId) -> DispatchOutcome {
        self.inject_input(id, InputKind::Ime(ImeEvent::Enabled))
    }
    pub fn ime_disable(&mut self, id: WindowId) -> DispatchOutcome {
        self.inject_input(id, InputKind::Ime(ImeEvent::Disabled))
    }
    pub fn ime_preedit(
        &mut self,
        id: WindowId,
        text: impl Into<SmolStr>,
        cursor: Option<Range<usize>>,
        clauses: SmallVec<[ImeClause; 4]>,
        replace_range: Option<Range<usize>>,
    ) -> DispatchOutcome {
        self.inject_input(
            id,
            InputKind::Ime(ImeEvent::Preedit(Box::new(ImePreedit {
                text: text.into(),
                cursor,
                clauses,
                replace_range,
            }))),
        )
    }
    pub fn ime_commit(
        &mut self,
        id: WindowId,
        text: impl Into<SmolStr>,
        replace_range: Option<Range<usize>>,
    ) -> DispatchOutcome {
        self.inject_input(
            id,
            InputKind::Ime(ImeEvent::Commit {
                text: text.into(),
                replace_range,
            }),
        )
    }
    pub fn ime_delete_surrounding(
        &mut self,
        id: WindowId,
        before_bytes: usize,
        after_bytes: usize,
    ) -> DispatchOutcome {
        self.inject_input(
            id,
            InputKind::Ime(ImeEvent::DeleteSurrounding {
                before_bytes,
                after_bytes,
            }),
        )
    }
    pub fn ime_cancel(&mut self, id: WindowId) -> DispatchOutcome {
        self.inject_input(id, InputKind::Ime(ImeEvent::Cancel))
    }
    pub fn ime_snapshot(&self, id: WindowId) -> Option<ImeSnapshot> {
        let w = self.app.window(id)?;
        let editor = w.focused_editor_ime_snapshot()?;
        let focused = w.focused_node().expect("focused editor node");
        let ed = w.editors().get(&focused).expect("focused editor");
        let preedit_text = ed.ime.preedit.as_ref().map(|p| p.text.to_string());
        let has_preedit = preedit_text.is_some();
        Some(ImeSnapshot {
            editor,
            preedit_text,
            has_preedit,
        })
    }
    pub fn activate_a11y(&mut self, id: WindowId) {
        if let Some(w) = self.app.window_mut(id) {
            w.activate_a11y();
        }
    }
    pub fn deactivate_a11y(&mut self, id: WindowId) {
        if let Some(w) = self.app.window_mut(id) {
            w.deactivate_a11y();
        }
    }
    pub fn take_a11y_update(&mut self, id: WindowId) -> Option<TreeUpdate> {
        self.app.window_mut(id)?.build_a11y_update()
    }
    pub fn dispatch_a11y_action(&mut self, id: WindowId, request: ActionRequest) -> bool {
        self.app
            .window_mut(id)
            .is_some_and(|w| w.handle_a11y_action(request))
    }
    pub fn sample_motion(&self, id: WindowId, node: NodeId) -> Option<NodeMotionSnapshot> {
        let w = self.app.window(id)?;
        Some(w.node_motion(node))
    }
    pub fn inspect_scene(&self, id: WindowId) -> Option<SceneSnapshot> {
        let w = self.app.window(id)?;
        let dl = w.display_list();
        let mut plan = platform_desktop_render::packet::BatchPlan::default();
        plan.rebuild(&dl.to_frame_packet(w.motion()));
        let mut quad_batches = 0usize;
        let mut micro_canvas_batches = 0usize;
        for batch in &plan.batches {
            match batch {
                platform_desktop_render::packet::RenderBatch::Quads { .. } => quad_batches += 1,
                platform_desktop_render::packet::RenderBatch::CanvasBatch { .. } => {
                    micro_canvas_batches += 1;
                }
                _ => {}
            }
        }
        Some(SceneSnapshot {
            generation: dl.generation,
            viewport_px: dl.viewport_px,
            clear_color: dl.clear_color,
            clip_count: dl.clips.len(),
            quad_count: dl.quads.len(),
            tex_quad_count: dl.tex_quads.len(),
            canvas_count: dl.canvases.len(),
            image_count: dl.images.len(),
            backdrop_blur_count: dl.backdrop_blurs.len(),
            brand_loader_count: dl.brand_loaders.len(),
            batch_item_count: dl.items.len(),
            quad_batches,
            micro_canvas_batches,
            batch_rebuilds: self.batch_rebuilds(id),
            last_render_stats: w.last_render_stats(),
        })
    }
    pub fn dump_dom(&self, id: WindowId) -> Vec<DomDumpNode> {
        self.app.window(id).map_or_else(Vec::new, dump_dom_nodes)
    }
    pub fn inspect_rendered_texts(&mut self, id: WindowId) -> Vec<RenderedTextSample> {
        let Some(window) = self.app.window(id) else {
            return Vec::new();
        };
        self.inspect_shaper.set_locale(window.locale());
        collect_rendered_texts(window, &mut self.inspect_shaper)
    }
    pub fn step_window(&mut self, id: WindowId, dt_ms: f64) -> Result<FrameOutcome, RenderError> {
        let dt_s = if dt_ms.is_finite() && dt_ms > 0.0 {
            dt_ms / 1000.0
        } else {
            0.0
        };
        self.now_s += dt_s;
        let r = self
            .renderers
            .get_mut(&id)
            .ok_or_else(|| RenderError::Surface("unknown headless window".into()))?;
        self.app.step_window_with(id, self.now_s, dt_s, r)
    }
    pub fn step_window_with_post_layout(
        &mut self,
        id: WindowId,
        dt_ms: f64,
        post_layout: impl FnMut(&mut Window, &mut ReactiveRuntime),
    ) -> Result<FrameOutcome, RenderError> {
        let dt_s = if dt_ms.is_finite() && dt_ms > 0.0 {
            dt_ms / 1000.0
        } else {
            0.0
        };
        self.now_s += dt_s;
        let r = self
            .renderers
            .get_mut(&id)
            .ok_or_else(|| RenderError::Surface("unknown headless window".into()))?;
        self.app
            .step_window_with_post_layout(id, self.now_s, dt_s, r, post_layout)
    }
    pub fn step_until_idle(
        &mut self,
        id: WindowId,
        dt_ms: f64,
        max_frames: usize,
    ) -> Result<Vec<FrameOutcome>, RenderError> {
        let mut out = Vec::new();
        for _ in 0..max_frames.max(1) {
            let f = self.step_window(id, dt_ms)?;
            let idle = f.idle;
            out.push(f);
            if idle {
                break;
            }
        }
        Ok(out)
    }
    pub fn advance_to(
        &mut self,
        id: WindowId,
        target_s: f64,
        step_ms: f64,
    ) -> Result<FrameOutcome, RenderError> {
        let step_s = if step_ms.is_finite() && step_ms > 0.0 {
            step_ms / 1000.0
        } else {
            1.0 / 60.0
        };
        let mut last = FrameOutcome::default();
        if !target_s.is_finite() || target_s <= self.now_s {
            return self.step_window(id, 0.0);
        }
        while self.now_s + 1e-9 < target_s {
            let rem_s = (target_s - self.now_s).min(step_s);
            last = self.step_window(id, rem_s * 1000.0)?;
        }
        Ok(last)
    }
    pub fn window_scale(&self, id: WindowId) -> Option<ScaleFactor> {
        self.app.window(id).map(Window::scale)
    }
    pub fn focused_node(&self, id: WindowId) -> Option<NodeId> {
        self.app.window(id).and_then(Window::focused_node)
    }
    pub fn focus_visible(&self, id: WindowId) -> bool {
        self.app.window(id).is_some_and(Window::focus_visible)
    }
    pub fn focus_trap_depth(&self, id: WindowId) -> usize {
        self.app.window(id).map_or(0, Window::focus_trap_depth)
    }
    pub fn active_focus_trap(&self, id: WindowId) -> Option<NodeId> {
        self.app.window(id).and_then(Window::active_focus_trap)
    }
    pub fn open_overlay_count(&self, id: WindowId) -> usize {
        self.app.window(id).map_or(0, Window::open_overlay_count)
    }
    pub fn has_open_popups(&self, id: WindowId) -> bool {
        self.app.window(id).is_some_and(Window::has_open_popups)
    }
    pub fn top_popup_root(&self, id: WindowId) -> Option<NodeId> {
        self.app.window(id).and_then(Window::top_popup_root)
    }
    pub fn portal_root(&self, id: WindowId) -> Option<NodeId> {
        self.app.window(id).map(Window::portal_root)
    }
    pub fn active_tooltip(&self, id: WindowId) -> Option<(NodeId, NodeId)> {
        self.app.window(id).and_then(Window::active_tooltip)
    }
    pub fn scroll_offset(&self, id: WindowId, node: NodeId) -> Option<LogicalPoint> {
        self.app.window(id).map(|w| w.scroll_offset(node))
    }
    pub fn scroll_viewport(&self, id: WindowId, node: NodeId) -> Option<LogicalSize> {
        self.app.window(id).map(|w| w.scroll_viewport(node))
    }
    pub fn scroll_content_size(&self, id: WindowId, node: NodeId) -> Option<LogicalSize> {
        self.app.window(id).map(|w| w.scroll_content_size(node))
    }
    pub fn render_to_image(&mut self, id: WindowId, dt_ms: f64) -> Result<RgbaImage, RenderError> {
        let _ = self.step_window(id, dt_ms)?;
        self.readback(id)
    }
    pub fn readback(&mut self, id: WindowId) -> Result<RgbaImage, RenderError> {
        self.renderers
            .get_mut(&id)
            .ok_or_else(|| RenderError::Readback("unknown headless window".into()))?
            .readback()
    }
}

static HOST_ISOLATION_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
static CAPTURED_SPAWNS: parking_lot::Mutex<Vec<(String, Vec<String>)>> =
    parking_lot::Mutex::new(Vec::new());

fn record_spawn_detached(program: &str, args: &[&str]) {
    CAPTURED_SPAWNS.lock().push((
        program.to_owned(),
        args.iter().map(|s| (*s).to_owned()).collect(),
    ));
}

#[doc(hidden)]
pub struct HostIsolationGuard {
    prev_spawn: fn(&str, &[&str]),
    prev_clipboard: Option<MemoryClipboard>,
    #[cfg(target_os = "windows")]
    stealth: Option<platform_desktop_window::windows::stealth::Win32StealthGuard>,
    #[cfg(target_os = "macos")]
    stealth: Option<platform_desktop_window::macos::stealth::MacOsStealthGuard>,
    lock_guard: Option<parking_lot::MutexGuard<'static, ()>>,
}

impl HostIsolationGuard {
    pub fn enter() -> Self {
        let lock_guard = HOST_ISOLATION_LOCK.lock();
        CAPTURED_SPAWNS.lock().clear();
        let prev_spawn = crate::platform::host::replace_spawn_detached(record_spawn_detached);
        let prev_clipboard = crate::platform::native_host::replace_memory_clipboard_override(Some(
            MemoryClipboard::new(),
        ));
        #[cfg(target_os = "windows")]
        let stealth = Some(platform_desktop_window::windows::stealth::Win32StealthGuard::enter());
        #[cfg(target_os = "macos")]
        let stealth = Some(platform_desktop_window::macos::stealth::MacOsStealthGuard::enter());
        Self {
            prev_spawn,
            prev_clipboard,
            #[cfg(any(target_os = "windows", target_os = "macos"))]
            stealth,
            lock_guard: Some(lock_guard),
        }
    }

    pub fn take_captured_spawns(&self) -> Vec<(String, Vec<String>)> {
        std::mem::take(&mut *CAPTURED_SPAWNS.lock())
    }
}

impl Drop for HostIsolationGuard {
    fn drop(&mut self) {
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        drop(self.stealth.take());
        let _ = crate::platform::native_host::replace_memory_clipboard_override(
            self.prev_clipboard.take(),
        );
        let _ = crate::platform::host::replace_spawn_detached(self.prev_spawn);
        drop(self.lock_guard.take());
    }
}

use std::sync::Arc;

use ahash::AHashMap;
use platform_desktop_render::packet::FramePacket;
use smallvec::SmallVec;

use crate::{
    animation::{MotionTable, NodeMotionSnapshot},
    app::Window,
    canvas::GpuCanvasGlow,
    color::Color,
    controls::icon::{IconName, rasterize_icon},
    math::{Affine2D, CornerRadii, LogicalRect, Vec2, fin_f32, nn_f32, px, snap_hairline_px},
    resources::{DecodedImage, ImageFit, ResourceId},
    style::{Clip, GradientKind, NodeStateStyle, ShadowStyle, VisualStyle},
    text::{
        atlas::{AtlasKind, GlyphAtlas, GlyphKey},
        shaper::{ShapedLine, ShapedParagraph, TextAlign, TextShaper},
    },
    tree::{Hitbox, HitboxList, NodeId, NodeKind},
};

pub type GpuClipEntry = platform_desktop_render::packet::GpuClipEntry;
pub type EffectQuad = platform_desktop_render::packet::EffectQuad;
pub type BackdropBlurItem = platform_desktop_render::packet::BackdropBlurItem;
pub type TexQuad = platform_desktop_render::packet::TexQuad;
pub type GpuBrandLoader = platform_desktop_render::packet::GpuBrandLoader;
pub type TexSource = platform_desktop_render::packet::TexSource;
pub type CanvasDrawItem = platform_desktop_render::packet::CanvasDrawItem;
pub type RenderBatch = platform_desktop_render::packet::RenderBatch;
#[cfg(test)]
pub type BatchPlan = platform_desktop_render::packet::BatchPlan;

#[derive(Clone, Debug, Default)]
pub struct DisplayList {
    pub generation: u64,
    pub viewport_px: [u32; 2],
    pub clear_color: Color,
    pub clips: Vec<GpuClipEntry>,
    pub quads: Vec<EffectQuad>,
    pub tex_quads: Vec<TexQuad>,
    pub canvases: Vec<CanvasDrawItem>,
    pub canvas_glows: Vec<GpuCanvasGlow>,
    pub images: Vec<(ResourceId, Arc<DecodedImage>)>,
    pub backdrop_blurs: Vec<BackdropBlurItem>,
    pub brand_loaders: Vec<GpuBrandLoader>,
    pub items: Vec<RenderBatch>,
    clip_stack: Vec<u32>,
    image_index: AHashMap<(ResourceId, u32, u32), u32>,
    kids_scratch: Vec<NodeId>,
}

impl DisplayList {
    pub fn new() -> Self {
        let mut dl = Self::default();
        dl.reset([1, 1], Color::BLACK);
        dl
    }
    pub fn reset(&mut self, vp: [u32; 2], clear: Color) {
        self.generation = self.generation.wrapping_add(1).max(1);
        self.viewport_px = [vp[0].max(1), vp[1].max(1)];
        self.clear_color = clear;
        self.clips.clear();
        self.quads.clear();
        self.tex_quads.clear();
        self.canvases.clear();
        self.canvas_glows.clear();
        self.images.clear();
        self.image_index.clear();
        self.backdrop_blurs.clear();
        self.brand_loaders.clear();
        self.items.clear();
        self.clip_stack.clear();
        self.clips.push(GpuClipEntry {
            rect: [
                0.0,
                0.0,
                self.viewport_px[0] as f32,
                self.viewport_px[1] as f32,
            ],
            parent: -1,
            ..Default::default()
        });
        self.clip_stack.push(0);
    }
    #[inline(always)]
    pub fn current_clip(&self) -> u32 {
        self.clip_stack.last().copied().unwrap_or(0)
    }
    #[inline]
    pub fn push_clip(&mut self, r: [f32; 4], radii: [f32; 4], motion_id: u32) -> u32 {
        let id = self.clips.len() as u32;
        self.clips.push(GpuClipEntry {
            rect: [
                fin_f32(r[0], 0.0),
                fin_f32(r[1], 0.0),
                nn_f32(r[2]),
                nn_f32(r[3]),
            ],
            radii: radii.map(nn_f32),
            parent: self.current_clip() as i32,
            motion_id,
            pad: [0; 2],
        });
        self.clip_stack.push(id);
        id
    }
    #[inline]
    pub fn pop_clip(&mut self) {
        if self.clip_stack.len() > 1 {
            self.clip_stack.pop();
        }
    }
    #[inline]
    pub fn emit_quad(&mut self, mut q: EffectQuad) {
        q.meta[1] = self.current_clip();
        let idx = self.quads.len() as u32;
        self.quads.push(q);
        if let Some(RenderBatch::Quads { start, count }) = self.items.last_mut()
            && *start + *count == idx
        {
            *count += 1;
        } else {
            self.items.push(RenderBatch::Quads {
                start: idx,
                count: 1,
            });
        }
    }
    #[inline]
    pub fn emit_tex_quad(&mut self, mut q: TexQuad, source: TexSource) {
        q.meta[0] = self.current_clip();
        let idx = self.tex_quads.len() as u32;
        self.tex_quads.push(q);
        if let Some(RenderBatch::TexQuads {
            start,
            count,
            source: s,
        }) = self.items.last_mut()
            && *start + *count == idx
            && *s == source
        {
            *count += 1;
        } else {
            self.items.push(RenderBatch::TexQuads {
                start: idx,
                count: 1,
                source,
            });
        }
    }
    #[inline(always)]
    pub(crate) fn push_tex_quad_batch(&mut self, start_idx: u32, cnt: u32, source: TexSource) {
        if cnt == 0 {
            return;
        }
        if let Some(RenderBatch::TexQuads {
            start,
            count,
            source: last_src,
        }) = self.items.last_mut()
            && *last_src == source
            && *start + *count == start_idx
        {
            *count += cnt;
        } else {
            self.items.push(RenderBatch::TexQuads {
                start: start_idx,
                count: cnt,
                source,
            });
        }
    }
    pub fn emit_canvas(&mut self, mut c: CanvasDrawItem) {
        if !c.tess.is_empty() {
            c.clip_id = self.current_clip();
            self.items
                .push(RenderBatch::Canvas(self.canvases.len() as u32));
            self.canvases.push(c);
        }
    }
    pub fn emit_canvas_glow(&mut self, mut g: GpuCanvasGlow) {
        g.clip_id = self.current_clip();
        let idx = self.canvas_glows.len() as u32;
        self.canvas_glows.push(g);
        if let Some(RenderBatch::CanvasGlows { start, count }) = self.items.last_mut()
            && *start + *count == idx
        {
            *count += 1;
        } else {
            self.items.push(RenderBatch::CanvasGlows {
                start: idx,
                count: 1,
            });
        }
    }
    pub fn emit_backdrop_blur(&mut self, item: BackdropBlurItem) {
        self.items
            .push(RenderBatch::BackdropBlur(self.backdrop_blurs.len() as u32));
        self.backdrop_blurs.push(item);
    }
    pub fn emit_brand_loader(&mut self, mut item: GpuBrandLoader) {
        item.clip_id = self.current_clip();
        let idx = self.brand_loaders.len() as u32;
        self.brand_loaders.push(item);
        if let Some(RenderBatch::BrandLoaders { start, count }) = self.items.last_mut()
            && *start + *count == idx
        {
            *count += 1;
        } else {
            self.items.push(RenderBatch::BrandLoaders {
                start: idx,
                count: 1,
            });
        }
    }
    pub fn push_layer(&mut self, bounds: [f32; 4], opacity: f32, motion_id: u32) {
        let clip_id = self.current_clip();
        self.items.push(RenderBatch::PushLayer {
            bounds,
            opacity: fin_f32(opacity, 1.0).clamp(0.0, 1.0),
            clip_id,
            motion_id,
        });
    }
    pub fn pop_layer(&mut self) {
        self.items.push(RenderBatch::PopLayer);
    }
    pub(crate) fn intern_image(&mut self, rid: ResourceId, dec: Arc<DecodedImage>) -> u32 {
        let key = (rid, dec.width, dec.height);
        if let Some(&idx) = self.image_index.get(&key) {
            return idx;
        }
        let idx = self.images.len() as u32;
        self.images.push((rid, dec));
        self.image_index.insert(key, idx);
        idx
    }

    pub(crate) fn to_frame_packet<'a>(&'a self, motion: &'a MotionTable) -> FramePacket<'a> {
        FramePacket {
            viewport_px: self.viewport_px,
            clear_color_linear: self.clear_color.to_premul_linear(),
            generation: self.generation,
            clips: &self.clips,
            quads: &self.quads,
            tex_quads: &self.tex_quads,
            canvases: &self.canvases,
            canvas_glows: &self.canvas_glows,
            images: &self.images,
            backdrop_blurs: &self.backdrop_blurs,
            brand_loaders: &self.brand_loaders,
            items: &self.items,
            motion_slots: motion.slots(),
            motion_affine_animated: motion.affine_animated_flags(),
            motion_affine_groups: motion.affine_group_ids(),
            motion_generation: motion.generation(),
        }
    }
}

#[inline]
fn lrect(r: [f32; 4]) -> LogicalRect {
    LogicalRect::new(px(r[0]), px(r[1]), px(r[2]), px(r[3]))
}
#[inline]
fn premul_opt(c: Color, op: f32) -> [f32; 4] {
    c.with_opacity(op).to_premul_linear()
}
#[inline]
fn hits_aabb(r: [f32; 4], a: [f32; 4]) -> bool {
    r[0] + r[2] > a[0] && r[0] < a[2] && r[1] + r[3] > a[1] && r[1] < a[3]
}

#[derive(Clone, Copy)]
struct PaintWalk {
    scroll: Vec2,
    tf: Affine2D,
    op: f32,
    inherit_slot: u32,
    hit_clip: u32,
    clip_aabb: [f32; 4],
}

struct Painter<'a> {
    w: &'a mut Window,
    shaper: &'a mut TextShaper,
    atlas: &'a mut GlyphAtlas,
    kids_buf: Vec<NodeId>,
    focused_node: Option<NodeId>,
    focus_visible: bool,
    caret_visible: bool,
    dpr: f32,
    gpu_fence: u64,
    parent_row_cy: f32,
    parent_row_center: bool,
}

pub(crate) fn paint_scene(
    w: &mut Window,
    shaper: &mut TextShaper,
    atlas: &mut GlyphAtlas,
    caret_visible: bool,
    gpu_fence: u64,
) {
    let vp = w.viewport_px();
    let (focused_node, focus_visible, dpr, root, clear_color) = (
        w.interaction().focus.focused(),
        w.interaction().focus.focus_visible(),
        w.scale().value().max(1.0),
        w.tree().root(),
        w.clear_color(),
    );
    w.display_list_mut().reset(vp, clear_color);
    w.hitboxes_mut().clear();
    w.motion_mut().clear();
    w.clear_culled_clip_roots();
    let mut kids_buf = std::mem::take(&mut w.display_list_mut().kids_scratch);
    kids_buf.clear();
    let mut painter = Painter {
        w,
        shaper,
        atlas,
        kids_buf,
        focused_node,
        focus_visible,
        caret_visible,
        dpr,
        gpu_fence,
        parent_row_cy: f32::NAN,
        parent_row_center: false,
    };
    painter.paint_node(
        root,
        PaintWalk {
            scroll: Vec2::ZERO,
            tf: Affine2D::IDENTITY,
            op: 1.0,
            inherit_slot: 0,
            hit_clip: HitboxList::NO_CLIP,
            clip_aabb: [0.0, 0.0, vp[0] as f32, vp[1] as f32],
        },
    );
    let mut kids_buf = painter.kids_buf;
    kids_buf.clear();
    painter.w.display_list_mut().kids_scratch = kids_buf;
}

impl Painter<'_> {
    fn emit_solid(&mut self, r: [f32; 4], radii: [f32; 4], col: [f32; 4], mid: u32) {
        let cid = self.w.display_list().current_clip();
        self.w
            .display_list_mut()
            .emit_quad(EffectQuad::solid(r, radii, col, cid, mid));
    }

    fn paint_node(&mut self, node: NodeId, w: PaintWalk) {
        if w.op <= 0.0 {
            return;
        }
        let dpr = self.dpr;
        let (
            clip,
            geom,
            node_op,
            vis_transform,
            has_bd,
            has_vis_out,
            vis_focus_ring,
            radii,
            has_box_paint,
            kind,
            child_cnt,
            editor_descendants,
            ptr_ev,
            enabled,
            cursor,
            is_flex_row,
            align_items_center,
            align_self,
        ) = {
            let c = self.w.tree().slot(node).expect("live node");
            let node_op = c.visual_style.opacity.clamp(0.0, 1.0);
            if c.layout_style.taffy.display == taffy::style::Display::None
                || c.geometry.overflow_hidden
                || !c.inherited_style.visible
                || node_op <= 0.0
            {
                return;
            }
            let tf = &c.layout_style.taffy;
            let (is_flex_row, align_items_center) = if !c.children.is_empty()
                && tf.display == taffy::style::Display::Flex
                && matches!(
                    tf.flex_direction,
                    taffy::style::FlexDirection::Row | taffy::style::FlexDirection::RowReverse
                ) {
                (true, tf.align_items == taffy::style::AlignItems::CENTER)
            } else {
                (false, false)
            };
            let align_self = if matches!(c.kind, NodeKind::Text(_)) {
                tf.align_self
            } else {
                None
            };
            let vs = &*c.visual_style;
            let has_bd = vs.backdrop_blur.0 > 0.0;
            let has_vis_out = vs.shadow.is_some() || vs.focus_ring.is_some();
            let has_box_paint = has_bd
                || !vs.background.is_transparent()
                || vs.gradient.is_some()
                || (vs.border.width.0 > 0.0 && !vs.border.color.is_transparent())
                || vs.shadow.is_some();
            (
                c.layout_style.clip,
                c.geometry,
                node_op,
                vs.transform,
                has_bd,
                has_vis_out,
                vs.focus_ring,
                vs.corner_radius,
                has_box_paint,
                c.kind,
                c.children.len(),
                c.editor_descendants,
                c.inherited_style.pointer_events
                    && !c.rare.as_deref().is_some_and(|r| r.pointer_transparent),
                c.inherited_style.enabled,
                c.inherited_style.cursor,
                is_flex_row,
                align_items_center,
                align_self,
            )
        };
        let (snap, has_binding, active_opacity, affine_anim) =
            self.w.timeline().node_paint_motion(node);
        if has_binding && snap.opacity.is_some_and(|o| o <= 0.0) && !active_opacity {
            return;
        }
        let dr = [
            geom.physical_rect[0] - (w.scroll.x * dpr).round(),
            geom.physical_rect[1] - (w.scroll.y * dpr).round(),
            geom.physical_rect[2],
            geom.physical_rect[3],
        ];
        let lr = lrect(dr.map(|v| v / dpr));
        let st = if self.w.state_styles().is_empty() {
            PaintStateMeta::default()
        } else {
            self.w
                .state_styles()
                .get(&node)
                .map_or_else(PaintStateMeta::default, PaintStateMeta::from_style)
        };
        let static_tf = vis_transform.to_affine(lr);
        let has_static_tf = !static_tf.is_identity();
        let has_out = has_vis_out || st.has_out;
        if clip != Clip::None
            && editor_descendants == 0
            && !has_out
            && !hits_aabb(dr, w.clip_aabb)
            && !affine_anim
            && !has_static_tf
            && w.tf.is_identity()
            && snap.rect_override().is_none()
            && !self.w.motion().is_affine_animated(w.inherit_slot)
        {
            self.w.record_culled_clip_root(node);
            return;
        }
        let vis_opt = has_box_paint
            .then(|| Arc::clone(&self.w.tree().slot(node).expect("live node").visual_style));
        let anim_layer = snap.opacity.is_some_and(|o| o < 0.999) || active_opacity;
        let layer = !has_bd && child_cnt > 0 && (node_op < 0.999 || anim_layer);
        let need_slot =
            has_binding || st.has_targets || has_static_tf || (layer && w.inherit_slot != 0);
        let (own_slot, inherit_slot, layer_slot) = if need_slot {
            let static_phys = if has_static_tf {
                Affine2D {
                    tx: static_tf.tx * dpr,
                    ty: static_tf.ty * dpr,
                    ..static_tf
                }
            } else {
                Affine2D::IDENTITY
            };
            self.w.motion_mut().bind_node_full(
                node,
                w.inherit_slot,
                Vec2::new(dr[0] + dr[2] * 0.5, dr[1] + dr[3] * 0.5),
                dpr,
                snap,
                affine_anim,
                dr,
                static_phys,
                layer,
            )
        } else {
            (w.inherit_slot, w.inherit_slot, w.inherit_slot)
        };
        let world_tf = if own_slot != 0 {
            self.w.motion().logical_affine(own_slot, dpr)
        } else {
            w.tf
        };
        let untr = !self.w.motion().is_affine_animated(own_slot)
            && world_tf.is_identity()
            && snap.rect_override().is_none();
        let on_screen = !untr || hits_aabb(dr, w.clip_aabb);
        let eff_op = if layer { 1.0 } else { w.op * node_op };
        if layer {
            self.w
                .display_list_mut()
                .push_layer(dr, node_op * w.op, layer_slot);
        }
        let min_half = dr[2].min(dr[3]) * 0.5;
        let dev_r = radii.to_array().map(|r| {
            if r <= 0.0 {
                0.0
            } else {
                let scaled = r * dpr;
                if scaled >= min_half {
                    scaled
                } else {
                    scaled.round().max(1.0)
                }
            }
        });
        if ptr_ev && on_screen {
            let rect_ov = snap.rect_override();
            let hit_local = rect_ov.map_or(lr, lrect);
            let affine_motion = self.w.motion().is_affine_animated(own_slot) || rect_ov.is_some();
            self.w.hitboxes_mut().push_with_motion(
                Hitbox {
                    node,
                    local_rect: hit_local,
                    base_local_rect: lr,
                    has_rect_override: rect_ov.is_some(),
                    world_aabb: if world_tf.is_identity() {
                        hit_local
                    } else {
                        world_tf.transform_rect(hit_local)
                    },
                    world_transform: world_tf,
                    corner_radii: radii,
                    clip_id: w.hit_clip,
                    motion_id: own_slot,
                    pointer_events: true,
                    enabled,
                    cursor,
                },
                affine_motion,
            );
        }
        let is_fg_tinted = matches!(kind, NodeKind::Image(_) | NodeKind::Text(_));
        let needs_box_visual = vis_opt.is_some()
            || (!is_fg_tinted
                && (st.has_targets || snap.fill.is_some() || snap.border_color.is_some()));
        if needs_box_visual && (on_screen || has_out || has_bd) {
            let active_shadow = (!is_fg_tinted)
                .then(|| self.w.resolved_state_shadow(node))
                .flatten();
            let default_vis;
            let vis_ref = match vis_opt.as_deref() {
                Some(v) => v,
                None => {
                    default_vis = VisualStyle::default();
                    &default_vis
                }
            };
            self.emit_box_visual(
                vis_ref,
                if is_fg_tinted {
                    PaintStateMeta::default()
                } else {
                    st
                },
                active_shadow,
                &snap,
                dr,
                dev_r,
                eff_op,
                if is_fg_tinted { inherit_slot } else { own_slot },
                !is_fg_tinted,
            );
        }
        let (clip_pushed, child_hc, child_aabb) = match clip {
            Clip::None => (
                false,
                w.hit_clip,
                if untr {
                    w.clip_aabb
                } else {
                    [-1e9, -1e9, 1e9, 1e9]
                },
            ),
            Clip::Bounds | Clip::Rounded(_) => {
                let r = match clip {
                    Clip::Rounded(cr) => cr,
                    _ => CornerRadii::ZERO,
                };
                self.w.display_list_mut().push_clip(
                    dr,
                    r.to_array().map(|v| {
                        if v <= 0.0 {
                            0.0
                        } else {
                            let scaled = v * dpr;
                            if scaled >= min_half {
                                scaled
                            } else {
                                scaled.round().max(1.0)
                            }
                        }
                    }),
                    inherit_slot,
                );
                let clip_affine = self.w.motion().is_affine_animated(inherit_slot);
                let hc = self.w.hitboxes_mut().push_clip_with_motion(
                    w.hit_clip,
                    lr,
                    r,
                    world_tf,
                    inherit_slot,
                    clip_affine,
                );
                let aabb = if untr {
                    [
                        w.clip_aabb[0].max(dr[0]),
                        w.clip_aabb[1].max(dr[1]),
                        w.clip_aabb[2].min(dr[0] + dr[2]),
                        w.clip_aabb[3].min(dr[1] + dr[3]),
                    ]
                } else {
                    [-1e9, -1e9, 1e9, 1e9]
                };
                (true, hc, aabb)
            }
        };
        match kind {
            NodeKind::Text(_)
                if on_screen
                    || (!self.w.text_to_editor().is_empty()
                        && self.w.text_to_editor().contains_key(&node)) =>
            {
                let row_center_y = (self.parent_row_cy.is_finite()
                    && align_self.map_or(self.parent_row_center, |a| {
                        a == taffy::style::AlignItems::CENTER
                    }))
                .then_some(self.parent_row_cy);
                self.paint_text(
                    node,
                    TextPaintGeom {
                        local_w: geom.local_rect.size.width.0,
                        lr,
                        dr,
                        row_center_y,
                    },
                    eff_op,
                    own_slot,
                    inherit_slot,
                );
            }
            NodeKind::Image(_) if on_screen && (eff_op > 0.0 || has_binding || st.has_targets) => {
                self.emit_image(node, dr, dev_r, eff_op, own_slot)
            }
            NodeKind::Canvas(_) if on_screen => {
                let scale = self.w.scale();
                if let Some(tess) = self
                    .w
                    .canvases_mut()
                    .get_or_tessellate(node, lr.origin, scale)
                    && tess.has_content()
                {
                    let clip_id = self.w.display_list().current_clip();
                    if !tess.glows.is_empty() {
                        for &(mut glow) in &tess.glows {
                            glow.motion_id = inherit_slot;
                            self.w.display_list_mut().emit_canvas_glow(glow);
                        }
                    }
                    if !tess.is_empty() {
                        let bounds = tess.bounds;
                        self.w.display_list_mut().emit_canvas(CanvasDrawItem {
                            clip_id,
                            motion_id: inherit_slot,
                            bounds,
                            tess,
                        });
                    }
                }
            }
            NodeKind::BrandLoader if on_screen && dr[2] > 0.5 && dr[3] > 0.5 => {
                let variant = u32::from(lr.size.width.0.min(lr.size.height.0) <= 24.0);
                self.w.display_list_mut().emit_brand_loader(GpuBrandLoader {
                    rect: dr,
                    opacity: eff_op,
                    clip_id: 0,
                    motion_id: own_slot,
                    variant,
                });
            }
            _ => {}
        }
        if child_cnt > 0 {
            let scroll_opt = if self.w.scroll().has_nonzero_offset() {
                self.w.scroll().get(node)
            } else {
                None
            };
            let (child_scroll, row_cy) = match scroll_opt {
                Some(s) => {
                    let cs = Vec2::new(w.scroll.x + s.offset.x.0, w.scroll.y + s.offset.y.0);
                    let cy = if is_flex_row {
                        geom.physical_rect[1] - (cs.y * dpr).round() + geom.physical_rect[3] * 0.5
                    } else {
                        f32::NAN
                    };
                    (cs, cy)
                }
                None => (
                    w.scroll,
                    if is_flex_row {
                        dr[1] + dr[3] * 0.5
                    } else {
                        f32::NAN
                    },
                ),
            };
            let cw = PaintWalk {
                scroll: child_scroll,
                tf: world_tf,
                op: eff_op,
                inherit_slot,
                hit_clip: child_hc,
                clip_aabb: child_aabb,
            };
            let (prev_cy, prev_rc) = (self.parent_row_cy, self.parent_row_center);
            self.parent_row_cy = row_cy;
            self.parent_row_center = align_items_center;
            let base = self.kids_buf.len();
            self.kids_buf
                .extend_from_slice(self.w.tree().children_slice(node));
            let end = self.kids_buf.len();
            if self.kids_buf[base..end]
                .iter()
                .any(|&c| self.w.tree().rare(c).is_some_and(|r| r.z_index != 0))
            {
                let tree = self.w.tree();
                self.kids_buf[base..end].sort_by_key(|&c| tree.rare(c).map_or(0, |r| r.z_index));
            }
            for i in base..end {
                let c = self.kids_buf[i];
                self.paint_node(c, cw);
            }
            self.kids_buf.truncate(base);
            self.parent_row_cy = prev_cy;
            self.parent_row_center = prev_rc;
        }
        if clip_pushed {
            self.w.display_list_mut().pop_clip();
        }
        let ring = vis_focus_ring.or_else(|| {
            self.focus_visible
                .then_some(st.focus_ring)
                .flatten()
                .filter(|_| {
                    self.focused_node.is_some_and(|f| {
                        f == node || (st.match_focus_within && self.w.tree().is_ancestor(node, f))
                    })
                })
        });
        if let Some(ring) = ring
            && ring.width.0 > 0.0
            && !ring.color.is_transparent()
            && dr[2] > 0.5
            && dr[3] > 0.5
        {
            let ring_w = snap_hairline_px(ring.width.0, dpr);
            let ring_o = (ring.offset.0 * dpr).round() + ring_w;
            let mut q = EffectQuad {
                rect: [
                    dr[0] - ring_o,
                    dr[1] - ring_o,
                    dr[2] + ring_o * 2.0,
                    dr[3] + ring_o * 2.0,
                ],
                radii: dev_r.map(|r| {
                    if r >= min_half && min_half > 0.0 {
                        r + ring_o
                    } else if r > 0.0 {
                        (r + ring_o).round()
                    } else {
                        ring_o
                    }
                }),
                metrics: [ring_w, 0.0, 0.0, 0.0, 0.0, 0.0],
                meta: [
                    0,
                    self.w.display_list().current_clip(),
                    inherit_slot,
                    1,
                    0,
                    0,
                ],
                ..Default::default()
            };
            q.border_shadow[0] = premul_opt(ring.color, eff_op);
            self.w.display_list_mut().emit_quad(q);
        }
        if layer {
            self.w.display_list_mut().pop_layer();
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_box_visual(
        &mut self,
        vis: &VisualStyle,
        st: PaintStateMeta,
        active_shadow: Option<ShadowStyle>,
        snap: &NodeMotionSnapshot,
        dr: [f32; 4],
        dev_r: [f32; 4],
        op: f32,
        motion_id: u32,
        allow_anim_fill: bool,
    ) {
        let (dpr, clip_id) = (self.dpr, self.w.display_list().current_clip());
        if vis.backdrop_blur.0 > 0.0 && dr[2] > 0.5 && dr[3] > 0.5 {
            self.w
                .display_list_mut()
                .emit_backdrop_blur(BackdropBlurItem {
                    rect: dr,
                    radii: dev_r,
                    blur_px: vis.backdrop_blur.0 * dpr,
                    clip_id,
                    motion_id,
                    pad: 0,
                });
        }
        let sh = active_shadow.or(vis.shadow).unwrap_or_default();
        let has_sh = !sh.color.is_transparent() && (sh.blur.0 > 0.0 || sh.spread.0 != 0.0);
        let has_bd = vis.border.width.0 > 0.0 && !vis.border.color.is_transparent();
        let anim_bd = snap.border_color.is_some() || st.animates_border;
        let anim_fill = allow_anim_fill && (snap.fill.is_some() || st.animates_fill);
        if !(has_sh || has_bd || vis.gradient.is_some() || anim_bd) {
            if !vis.background.is_transparent() || anim_fill {
                self.emit_solid(dr, dev_r, premul_opt(vis.background, op), motion_id);
            }
            return;
        }
        let (fills, gkind, gangle) = if let Some(g) = vis.gradient {
            let (k, a) = match g.kind {
                GradientKind::Horizontal => (1, 0.0),
                GradientKind::Vertical => (2, std::f32::consts::FRAC_PI_2),
                GradientKind::Radial => (3, 0.0),
            };
            ([premul_opt(g.start, op), premul_opt(g.end, op)], k, a)
        } else {
            let bg = if vis.background.is_transparent() {
                [0.0; 4]
            } else {
                premul_opt(vis.background, op)
            };
            ([bg, [0.0; 4]], 0, 0.0)
        };
        let bw_raw = vis.border.width.0;
        let bcol = premul_opt(vis.border.color, op);
        let bw = if bw_raw > 0.0 || anim_bd {
            snap_hairline_px(if bw_raw > 0.0 { bw_raw } else { 1.0 }, dpr)
        } else {
            0.0
        };
        self.w.display_list_mut().emit_quad(EffectQuad {
            rect: dr,
            radii: dev_r,
            fills,
            border_shadow: [bcol, premul_opt(sh.color, op)],
            metrics: [
                bw,
                sh.blur.0.max(0.0) * dpr,
                sh.spread.0 * dpr,
                gangle,
                sh.offset.x.0 * dpr,
                sh.offset.y.0 * dpr,
            ],
            meta: [gkind, clip_id, motion_id, 1, 0, 0],
        });
    }

    fn emit_image(&mut self, node: NodeId, dr: [f32; 4], dev_r: [f32; 4], op: f32, motion_id: u32) {
        if dr[2] <= 0.5 || dr[3] <= 0.5 {
            return;
        }
        let target_px = dr[2].min(dr[3]).round().clamp(1.0, 1024.0) as u32;
        let (rid, dec, fit, tint) = {
            let Some(img) = self.w.images_mut().get_mut(&node) else {
                return;
            };
            if img.image.width == 0 || img.image.height == 0 {
                return;
            }
            if (img.image.width != target_px || img.image.height != target_px)
                && let Some(icon_name) = IconName::from_resource_id(img.resource_id)
            {
                img.image = rasterize_icon(icon_name, target_px);
            }
            (
                img.resource_id,
                Arc::clone(&img.image),
                img.fit,
                premul_opt(img.tint, op),
            )
        };
        let (iw, ih, bw, bh) = (dec.width as f32, dec.height as f32, dr[2], dr[3]);
        let (rect, uv) = match fit {
            ImageFit::Fill => (dr, [0.0, 0.0, 1.0, 1.0]),
            ImageFit::Contain => {
                let s = (bw / iw).min(bh / ih);
                let (rw, rh) = (iw * s, ih * s);
                (
                    [dr[0] + (bw - rw) * 0.5, dr[1] + (bh - rh) * 0.5, rw, rh],
                    [0.0, 0.0, 1.0, 1.0],
                )
            }
            ImageFit::Cover => {
                let s = (bw / iw).max(bh / ih);
                let (us, vs) = (
                    (bw / (iw * s)).clamp(0.0, 1.0),
                    (bh / (ih * s)).clamp(0.0, 1.0),
                );
                let (u0, v0) = ((1.0 - us) * 0.5, (1.0 - vs) * 0.5);
                (dr, [u0, v0, u0 + us, v0 + vs])
            }
        };
        let dl = self.w.display_list_mut();
        let idx = dl.intern_image(rid, dec);
        dl.emit_tex_quad(
            TexQuad {
                rect,
                uv,
                color: tint,
                radii: dev_r,
                meta: [0, motion_id, TexQuad::MODE_IMAGE, 0],
            },
            TexSource::Image(idx),
        );
    }

    fn paint_text(
        &mut self,
        node: NodeId,
        geom: TextPaintGeom,
        op: f32,
        text_mid: u32,
        inherit_mid: u32,
    ) {
        let TextPaintGeom {
            local_w,
            lr,
            dr,
            row_center_y,
        } = geom;
        let ed_opt = if self.w.text_to_editor().is_empty() {
            None
        } else {
            self.w.text_to_editor().get(&node).copied()
        };
        let c_opt = self.w.texts().get(node);
        let text_len = c_opt.map_or(0, |c| c.text.len());
        if text_len == 0 && ed_opt.is_none() {
            return;
        }
        let has_spans = c_opt.is_some_and(|c| !c.spans.is_empty());
        let owned_style;
        let style = match c_opt.and_then(|c| c.style_override.as_ref()) {
            Some(s) => s,
            None => {
                owned_style = Window::text_style_for(self.w.tree(), None, node);
                &owned_style
            }
        };
        let base_color = (!has_spans).then_some(style.color);
        let style_align = style.align;
        let style_fs = style.font_size.0;
        let style_lh = style.line_height;
        let lw = local_w.max(lr.size.width.0);
        let res = if ed_opt.is_some() && style_align == TextAlign::End {
            3.0
        } else {
            0.0
        };
        let max_w = (lw > 0.0).then_some((lw - res).max(1.0) + 0.01);
        let dpr = self.dpr;
        if let Some(ed_id) = ed_opt {
            let ed_style = style.clone();
            let shaped = match c_opt {
                Some(c) => self.shaper.shape(&c.text, &c.spans, style, max_w),
                None => self.shaper.shape("", &[], style, max_w),
            };
            let (focused, d_lo, d_hi, soff, aff, c_byte, c_col, s_col, ph_col, ph_shaped) = {
                let ed = self.w.editors_mut().get_mut(&ed_id).expect("mapped editor");
                let focused = self.focused_node == Some(ed_id);
                if focused {
                    ed.ensure_caret_visible(lr.size, &shaped);
                }
                let (lo, hi) = ed.selection.range();
                let ph_shaped = ed
                    .should_show_placeholder()
                    .then(|| self.shaper.shape(&ed.placeholder, &[], &ed_style, max_w));
                (
                    focused,
                    ed.buffer_byte_to_display_byte(lo),
                    ed.buffer_byte_to_display_byte(hi),
                    ed.scroll_offset,
                    ed.selection.affinity,
                    ed.effective_display_caret_byte(),
                    ed.caret_color,
                    ed.selection_color,
                    ed.placeholder_color,
                    ph_shaped,
                )
            };
            self.w
                .editor_layouts_mut()
                .insert(ed_id, Arc::clone(&shaped));
            let (fs, def_lh) = (style_fs, (style_fs * style_lh).max(style_fs + 2.0));
            let ref_l = ph_shaped
                .as_deref()
                .and_then(|p| p.lines.first())
                .or_else(|| shaped.lines.first());
            let content_h = ref_l.map_or(def_lh, |l| (l.bottom - l.top).max(1.0));
            let mid_y = ref_l.map_or(def_lh * 0.5, |l| opt_center(l, fs));
            let tdr = [
                dr[0] - (soff.x.0 * dpr).round(),
                dr[1] + (dr[3] * 0.5 - mid_y * dpr).round(),
                dr[2],
                dr[3],
            ];
            let sl_max = (dr[3] - 4.0).max(1.0);
            let sl_h = (fs * 1.3 * dpr)
                .round()
                .clamp((fs * dpr).round().min(sl_max), sl_max);
            let sl_y = dr[1] + ((dr[3] - sl_h) * 0.5).round();
            if focused && d_lo < d_hi {
                let sc = premul_opt(s_col, op);
                for sr in shaped.selection_rects(d_lo, d_hi) {
                    let r = [
                        (tdr[0] + sr.origin.x.0 * dpr).round(),
                        sl_y,
                        (sr.size.width.0 * dpr).round().max(2.0 * dpr),
                        sl_h,
                    ];
                    self.emit_solid(r, [2.0 * dpr; 4], sc, inherit_mid);
                }
            }
            if let Some(ref ps) = ph_shaped {
                emit_glyphs_into(
                    self.w,
                    self.atlas,
                    ps,
                    GlyphEmit {
                        dpr,
                        gpu_fence: self.gpu_fence,
                        dr: tdr,
                        op,
                        mid: text_mid,
                        color_override: Some(ph_col),
                    },
                );
            } else if text_len > 0 {
                emit_glyphs_into(
                    self.w,
                    self.atlas,
                    &shaped,
                    GlyphEmit {
                        dpr,
                        gpu_fence: self.gpu_fence,
                        dr: tdr,
                        op,
                        mid: inherit_mid,
                        color_override: base_color,
                    },
                );
            }
            if focused {
                let cr = if shaped.lines.is_empty() {
                    let cx = match style_align {
                        TextAlign::End => (lr.size.width.0 - 1.5).max(0.0),
                        TextAlign::Center => (lr.size.width.0 * 0.5).max(0.0),
                        TextAlign::Start => 0.0,
                    };
                    lrect([cx, 0.0, 1.5, content_h])
                } else {
                    let mut cr = shaped.caret_rect(c_byte, aff);
                    if style_align == TextAlign::End && c_byte == text_len {
                        cr.origin.x = px(cr.origin.x.0 + 1.5);
                    }
                    cr
                };
                let cw = snap_hairline_px(1.5, dpr);
                let lo = fin_f32(dr[0], 0.0);
                let hi = (lo + (nn_f32(dr[2]) - cw).max(0.0)).max(lo);
                let cx = crate::math::clamp_f32(
                    fin_f32((tdr[0] + cr.origin.x.0 * dpr).round(), lo),
                    lo,
                    hi,
                );
                let caret_rect = [cx, sl_y, cw, sl_h];
                let caret_mid = self.w.motion_mut().bind_caret_slot(
                    inherit_mid,
                    caret_rect,
                    self.caret_visible,
                );
                self.emit_solid(caret_rect, [0.5 * dpr; 4], premul_opt(c_col, op), caret_mid);
            }
        } else {
            let gpu_fence = self.gpu_fence;
            let shaped = match c_opt {
                Some(c) => self.shaper.shape(&c.text, &c.spans, style, max_w),
                None => self.shaper.shape("", &[], style, max_w),
            };
            let mut tr = dr;
            let mut cjk_row_center_y = None;
            if let [l] = shaped.lines.as_slice()
                && (dr[3] - (l.bottom - l.top).max(1.0) * dpr).abs() <= 2.0 * dpr
            {
                let row_cy =
                    row_center_y.filter(|&cy| ((dr[1] + dr[3] * 0.5) - cy).abs() <= 1.5 * dpr);
                if let Some(cy) = row_cy
                    && l.runs.iter().any(|r| r.has_cjk)
                {
                    cjk_row_center_y = Some(cy);
                    tr[1] = cy - opt_center(l, style_fs) * dpr;
                } else if let Some(cy) = row_cy
                    && let [run] = l.runs.as_slice()
                    && let Some(actual_mid) = self.atlas.latin_cap_mid_px(
                        &run.font_data,
                        run.font_key,
                        run.font_size * dpr,
                        run.skew_deg,
                        run.embolden,
                        dpr < 2.0,
                        &run.normalized_coords,
                        gpu_fence,
                    )
                {
                    tr[1] = (cy + actual_mid).round() - run.baseline * dpr;
                } else {
                    let target_center_y = row_cy.unwrap_or(dr[1] + dr[3] * 0.5);
                    tr[1] = target_center_y - opt_center(l, style_fs) * dpr;
                }
            }
            let emit = GlyphEmit {
                dpr,
                gpu_fence,
                dr: tr,
                op,
                mid: text_mid,
                color_override: base_color,
            };
            if let Some(cy) = cjk_row_center_y {
                emit_glyphs_cjk_centered_into(self.w, self.atlas, &shaped, emit, cy);
            } else {
                emit_glyphs_into(self.w, self.atlas, &shaped, emit);
            }
        }
    }
}

#[derive(Clone, Copy)]
struct GlyphEmit {
    dpr: f32,
    gpu_fence: u64,
    dr: [f32; 4],
    op: f32,
    mid: u32,
    color_override: Option<Color>,
}

#[inline(never)]
fn emit_glyphs_cjk_centered_into(
    w: &mut Window,
    atlas: &mut GlyphAtlas,
    shaped: &ShapedParagraph,
    emit: GlyphEmit,
    cy: f32,
) {
    let GlyphEmit {
        dpr,
        gpu_fence,
        dr,
        op,
        mid,
        color_override,
    } = emit;
    let atlas_sz = atlas.page_size() as f32;
    let hint_grid = dpr < 2.0;
    let cid = w.display_list().current_clip();
    let runs = shaped.lines.first().map_or(&[][..], |l| l.runs.as_slice());
    let mut entries: SmallVec<[(usize, f32, f32, crate::text::atlas::AtlasEntry); 16]> =
        SmallVec::new();
    let (mut min_top_rel, mut max_bot_rel) = (i32::MAX, i32::MIN);
    for (run_idx, run) in runs.iter().enumerate() {
        let dev_fs = run.font_size * dpr;
        for g in &run.glyphs {
            let gx = dr[0] + g.x * dpr;
            let subpx = if hint_grid {
                0
            } else {
                ((gx.fract().rem_euclid(1.0) * 4.0).floor() as u8).min(3)
            };
            let key = GlyphKey::new(
                run.font_key,
                g.glyph_id,
                dev_fs,
                subpx,
                run.skew_deg,
                run.embolden,
                hint_grid,
                &run.normalized_coords,
            );
            if let Some(e) =
                atlas.get_or_rasterize(&run.font_data, key, &run.normalized_coords, gpu_fence)
            {
                if run.has_cjk && e.width > 0 && e.height > 0 {
                    let (top_rel, bot_rel) = atlas.ink_y_bounds(e);
                    min_top_rel = min_top_rel.min(top_rel);
                    max_bot_rel = max_bot_rel.max(bot_rel);
                }
                entries.push((run_idx, gx, g.y, e));
            }
        }
    }
    let gy_snapped = (min_top_rel <= max_bot_rel).then(|| {
        let actual_mid = -((min_top_rel + max_bot_rel) as f32 * 0.5);
        (cy + actual_mid).round()
    });
    for (run_idx, gx, g_y, e) in entries {
        let run = &runs[run_idx];
        let col = premul_opt(color_override.unwrap_or(run.color), op);
        let gy = gy_snapped.map_or(dr[1] + (run.baseline + g_y) * dpr, |b| b + g_y * dpr);
        let q = TexQuad::glyph(
            [
                gx.floor() + e.bearing_x as f32,
                gy.round() - e.bearing_y as f32,
            ],
            [e.x, e.y, e.width, e.height],
            atlas_sz,
            col,
            cid,
            mid,
            e.kind == AtlasKind::Color,
        );
        w.display_list_mut()
            .emit_tex_quad(q, TexSource::Atlas(e.page));
    }
    for run in runs {
        if run.advance > 0.0 && run.underline {
            let base = gy_snapped.unwrap_or(dr[1] + run.baseline * dpr);
            let r = [
                (dr[0] + run.x_start * dpr).round(),
                (base + run.descent * 0.35 * dpr).round(),
                (run.advance * dpr).round().max(1.0),
                snap_hairline_px(1.0, dpr),
            ];
            let col = premul_opt(color_override.unwrap_or(run.color), op);
            w.display_list_mut()
                .emit_quad(EffectQuad::solid(r, [0.0; 4], col, cid, mid));
        }
    }
}

#[inline(never)]
fn emit_glyphs_into(
    w: &mut Window,
    atlas: &mut GlyphAtlas,
    shaped: &ShapedParagraph,
    emit: GlyphEmit,
) {
    let GlyphEmit {
        dpr,
        gpu_fence,
        dr,
        op,
        mid,
        color_override,
    } = emit;
    let inv = 1.0 / (atlas.page_size() as f32).max(1.0);
    let hint_grid = dpr < 2.0;
    let cid = w.display_list().current_clip();
    for run in shaped.lines.iter().flat_map(|l| &l.runs) {
        let col = premul_opt(color_override.unwrap_or(run.color), op);
        let dev_fs = run.font_size * dpr;
        let base_key = GlyphKey::new(
            run.font_key,
            0,
            dev_fs,
            0,
            run.skew_deg,
            run.embolden,
            hint_grid,
            &run.normalized_coords,
        );
        let run_base_y = dr[1] + run.baseline * dpr;
        let run_base_y_round = run_base_y.round();
        let dl = w.display_list_mut();
        dl.tex_quads.reserve(run.glyphs.len());
        let mut batch_page: Option<u16> = None;
        let mut batch_start = dl.tex_quads.len() as u32;
        let mut batch_count = 0u32;
        for g in &run.glyphs {
            let gx = dr[0] + g.x * dpr;
            let gxf = gx.floor();
            let gyr = if g.y == 0.0 {
                run_base_y_round
            } else {
                (run_base_y + g.y * dpr).round()
            };
            let mut key = base_key;
            key.glyph_id = g.glyph_id;
            if !hint_grid {
                key.subpx_x = (((gx - gxf) * 4.0) as u8).min(3);
            }
            if let Some(e) =
                atlas.get_or_rasterize(&run.font_data, key, &run.normalized_coords, gpu_fence)
            {
                if batch_page != Some(e.page) {
                    if let Some(prev_page) = batch_page {
                        dl.push_tex_quad_batch(
                            batch_start,
                            batch_count,
                            TexSource::Atlas(prev_page),
                        );
                    }
                    batch_page = Some(e.page);
                    batch_start = dl.tex_quads.len() as u32;
                    batch_count = 0;
                }
                let ax = f32::from(e.x);
                let ay = f32::from(e.y);
                let aw = f32::from(e.width);
                let ah = f32::from(e.height);
                dl.tex_quads.push(TexQuad {
                    rect: [gxf + e.bearing_x as f32, gyr - e.bearing_y as f32, aw, ah],
                    uv: [ax * inv, ay * inv, (ax + aw) * inv, (ay + ah) * inv],
                    color: col,
                    radii: [0.0; 4],
                    meta: [
                        cid,
                        mid,
                        if e.kind == AtlasKind::Color {
                            TexQuad::MODE_COLOR
                        } else {
                            TexQuad::MODE_MASK
                        },
                        0,
                    ],
                });
                batch_count += 1;
            }
        }
        if let Some(last_page) = batch_page {
            dl.push_tex_quad_batch(batch_start, batch_count, TexSource::Atlas(last_page));
        }
        if run.advance > 0.0 && run.underline {
            let r = [
                (dr[0] + run.x_start * dpr).round(),
                (dr[1] + (run.baseline + run.descent * 0.35) * dpr).round(),
                (run.advance * dpr).round().max(1.0),
                snap_hairline_px(1.0, dpr),
            ];
            w.display_list_mut()
                .emit_quad(EffectQuad::solid(r, [0.0; 4], col, cid, mid));
        }
    }
}

#[derive(Clone, Copy, Default)]
struct PaintStateMeta {
    has_targets: bool,
    has_out: bool,
    animates_fill: bool,
    animates_border: bool,
    match_focus_within: bool,
    focus_ring: Option<crate::style::FocusRingStyle>,
}

impl PaintStateMeta {
    #[inline]
    fn from_style(style: &NodeStateStyle) -> Self {
        let mut has_targets = false;
        let mut has_shadow = false;
        let mut animates_fill = false;
        let mut animates_border = false;
        for t in style.targets() {
            if t.fill.is_some() {
                has_targets = true;
                animates_fill = true;
            }
            if t.border_color.is_some() {
                has_targets = true;
                animates_border = true;
            }
            if t.shadow.is_some() {
                has_targets = true;
                has_shadow = true;
            }
            if t.scale.is_some() || t.translate_y.is_some() || t.opacity.is_some() {
                has_targets = true;
            }
        }
        Self {
            has_targets,
            has_out: style.focus_ring.is_some() || has_shadow,
            animates_fill,
            animates_border,
            match_focus_within: style.match_focus_within,
            focus_ring: style.focus_ring,
        }
    }
}

#[derive(Clone, Copy)]
struct TextPaintGeom {
    local_w: f32,
    lr: LogicalRect,
    dr: [f32; 4],
    row_center_y: Option<f32>,
}

#[inline]
fn opt_center(line: &ShapedLine, fs: f32) -> f32 {
    match line.runs.as_slice() {
        [] => line.baseline - fs * 0.35,
        [r] => r.baseline - r.opt_mid,
        runs => runs.iter().map(|r| r.baseline - r.opt_mid).sum::<f32>() / runs.len() as f32,
    }
}

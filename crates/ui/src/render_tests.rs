use std::{collections::VecDeque, sync::Arc};

use platform_desktop_render::packet::AtlasSource;

use crate::{
    animation::{AnimationTimeline, MotionTable, PropertyKind},
    app::{App, DamageState, clamp_damage, quantize_damage_px},
    canvas::{GpuCanvasGlow, GpuCanvasVertex, TessellatedCanvas},
    color::Color,
    error::RenderError,
    event::{InputKind, Modifiers},
    headless::{HeadlessApp, HeadlessBackend, HeadlessRenderer, RenderStats, RgbaImage},
    math::{Affine2D, LogicalPoint, LogicalSize, ScaleFactor, Vec2, px},
    render::types::{BackendMode, RenderDamage, RendererBackend},
    scene::{BackdropBlurItem, CanvasDrawItem, DisplayList, EffectQuad, TexQuad, TexSource},
    style::{Clip, FocusRingStyle, LayoutStyle, NodeStateStyle, ShadowStyle, VisualStyle},
    text::{
        atlas::{AtlasKind, GlyphAtlas},
        edit::TextEditor,
        shaper::TextContent,
    },
    tree::{FocusPolicy, TextNodeId},
};

struct MinimalBackend(u64);

impl RendererBackend for MinimalBackend {
    fn backend_name(&self) -> &'static str {
        "minimal"
    }

    fn completed_fence(&self) -> u64 {
        self.0
    }

    fn render_frame(
        &mut self,
        _dl: &DisplayList,
        _motion: &MotionTable,
        _atlas: &mut GlyphAtlas,
    ) -> Result<RenderStats, RenderError> {
        self.0 += 1;
        Ok(RenderStats::default())
    }

    fn readback(&mut self) -> Result<RgbaImage, RenderError> {
        Ok(RgbaImage {
            width: 1,
            height: 1,
            pixels: vec![0; 4],
        })
    }
}

struct RecordingBackend {
    pending: RenderDamage,
    recorded: Vec<RenderDamage>,
    skips: VecDeque<bool>,
    fence: u64,
}

impl RecordingBackend {
    fn new() -> Self {
        Self {
            pending: RenderDamage::Full,
            recorded: Vec::new(),
            skips: VecDeque::new(),
            fence: 0,
        }
    }
}

impl RendererBackend for RecordingBackend {
    fn backend_name(&self) -> &'static str {
        "rec"
    }

    fn completed_fence(&self) -> u64 {
        self.fence
    }

    fn set_frame_damage(&mut self, damage: RenderDamage) {
        self.pending = damage;
    }

    fn render_frame(
        &mut self,
        _dl: &DisplayList,
        _motion: &MotionTable,
        _atlas: &mut GlyphAtlas,
    ) -> Result<RenderStats, RenderError> {
        self.recorded.push(self.pending);
        self.fence += 1;
        let skipped = self.skips.pop_front().unwrap_or(false);
        Ok(RenderStats {
            backend_name: "rec",
            skipped,
            ..Default::default()
        })
    }

    fn render_motion_only(
        &mut self,
        _dl: &DisplayList,
        _motion: &MotionTable,
        _atlas: &mut GlyphAtlas,
    ) -> Result<RenderStats, RenderError> {
        self.recorded.push(self.pending);
        self.fence += 1;
        let skipped = self.skips.pop_front().unwrap_or(false);
        Ok(RenderStats {
            backend_name: "rec",
            skipped,
            ..Default::default()
        })
    }

    fn readback(&mut self) -> Result<RgbaImage, RenderError> {
        Err(RenderError::Readback("rec".into()))
    }
}

#[test]
fn renderer_backend_trait_defaults_native_bridge_and_atlas_source() {
    let mut mb = MinimalBackend(0);
    let dl = DisplayList::default();
    let mot = MotionTable::default();
    let mut atl = GlyphAtlas::default();
    mb.set_frame_damage(RenderDamage::Partial([0, 0, 8, 8]));
    mb.set_in_modal_loop(true);
    assert!(!mb.will_reconfigure_on_resize(10, 10));
    assert!(mb.resize_surface(10, 10).is_ok());
    assert!(mb.trim_idle_resources().is_ok());
    assert_eq!(mb.last_gpu_time_us(), 0.0);
    assert_eq!(mb.last_gpu_time_us_opt(), None);
    assert_eq!(mb.flush_gpu_and_read_time_us(), None);
    assert!(mb.render_first_frame(&dl, &mot, &mut atl).is_ok());
    assert!(mb.render_motion_only(&dl, &mot, &mut atl).is_ok());
    assert_eq!(mb.completed_fence(), 2);
    assert_eq!(mb.backend_name(), "minimal");
    assert!(mb.readback().is_ok());

    let mut native = HeadlessRenderer::new_headless(64, 64, BackendMode::Software).expect("sw");
    assert!(!native.backend_name().is_empty());
    native.set_frame_damage(RenderDamage::Full);
    native.set_in_modal_loop(false);
    assert!(!native.will_reconfigure_on_resize(64, 64));
    assert!(native.resize_surface(64, 64).is_ok());
    assert!(native.render_first_frame(&dl, &mot, &mut atl).is_ok());
    assert!(native.render_motion_only(&dl, &mot, &mut atl).is_ok());
    assert!(native.completed_fence() > 0);
    let flushed = native.flush_gpu_and_read_time_us();
    assert!(flushed.is_none_or(|us| us.is_finite() && us >= 0.0));
    assert_eq!(native.last_gpu_time_us_opt(), flushed);
    assert!(native.last_gpu_time_us() >= 0.0);
    let _ = native.batch_rebuilds();
    let _ = native.kawase_pass_count();
    let _ = native.gpu_telemetry();
    assert!(native.trim_idle_resources().is_ok());
    assert!(native.readback().is_ok());

    let _ = atl
        .alloc_upload(AtlasKind::Mask, 4, 4, 0, 0, &[255u8; 4 * 4])
        .expect("mask alloc");
    let _ = atl
        .alloc_upload(AtlasKind::Color, 4, 4, 0, 0, &[255u8; 4 * 4 * 4])
        .expect("color alloc");
    let src: &dyn AtlasSource = &atl;
    assert!(src.current_seq() >= 2);
    assert_eq!(src.page_size(), 1024);
    assert_eq!(src.page_count(), 2);
    assert!(src.page_ref(0).is_some());
    assert!(src.page_ref(1).is_some());
    assert!(src.page_ref(99).is_none());
    assert!(src.page_used_height(0).is_some());
    let mut rects = 0usize;
    assert!(
        src.for_each_dirty_rect_since(0, &mut |_| rects += 1)
            .is_some()
    );
    assert_eq!(rects, 2);
}

#[test]
fn damage_state_clamp_and_quantize_px() {
    let d_empty = DamageState::Empty;
    let d_part = DamageState::Partial([10.4, 20.2, 30.1, 40.3]);
    let d_full = DamageState::Full;
    assert_eq!(d_part, DamageState::Partial([10.4, 20.2, 30.1, 40.3]));
    assert_ne!(d_empty, d_full);

    assert_eq!(clamp_damage(None, [100, 100]), DamageState::Empty);
    assert_eq!(
        clamp_damage(Some([200.0, 200.0, 20.0, 20.0]), [100, 100]),
        DamageState::Empty
    );
    assert_eq!(
        clamp_damage(Some([10.0, 20.0, 30.0, 40.0]), [100, 100]),
        DamageState::Partial([10.0, 20.0, 30.0, 40.0])
    );

    assert_eq!(
        quantize_damage_px(DamageState::Empty, [100, 100]),
        RenderDamage::Empty
    );
    assert_eq!(
        quantize_damage_px(DamageState::Full, [100, 100]),
        RenderDamage::Full
    );
    assert_eq!(
        quantize_damage_px(DamageState::Partial([0.0, 0.0, 100.0, 100.0]), [100, 100]),
        RenderDamage::Full
    );
    assert_eq!(
        quantize_damage_px(DamageState::Partial([100.0, 100.0, 0.0, 0.0]), [100, 100]),
        RenderDamage::Empty
    );
    assert_eq!(
        quantize_damage_px(d_part, [100, 100]),
        RenderDamage::Partial([10, 20, 31, 41])
    );
}

#[test]
fn app_step_handles_offscreen_dirty_and_skipped_frame_retries() {
    let mut app = App::new();
    let wid = app.create_window(
        "dmg-fixes",
        LogicalSize::new(px(200.0), px(200.0)),
        ScaleFactor::ONE,
    );
    let (vis_box, off_box) = {
        let w = app.window_mut(wid).unwrap();
        let r = w.root();
        let vis = w
            .create_box(
                r,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(10.0), px(10.0))
                    .size(px(20.0), px(20.0)),
                VisualStyle::default().with_background(Color::WHITE),
            )
            .unwrap();
        let off = w
            .create_box(
                r,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(400.0), px(400.0))
                    .size(px(20.0), px(20.0)),
                VisualStyle::default().with_background(Color::WHITE),
            )
            .unwrap();
        (vis, off)
    };
    let mut rb = RecordingBackend::new();

    let init = app.step_window_with(wid, 0.016, 0.016, &mut rb).unwrap();
    assert!(init.did_render);
    assert_eq!(rb.recorded.pop(), Some(RenderDamage::Full));

    app.window_mut(wid).unwrap().mark_paint_dirty(off_box);
    let off_out = app.step_window_with(wid, 0.032, 0.016, &mut rb).unwrap();
    assert_eq!(off_out.damage_rect, None);
    assert_eq!(rb.recorded.pop(), Some(RenderDamage::Empty));

    let _ = app
        .window_mut(wid)
        .unwrap()
        .set_layout_style(
            vis_box,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(20.0), px(10.0))
                .size(px(20.0), px(20.0)),
        )
        .unwrap();
    assert!(app.flush_window_layout(wid));
    assert!(app.window(wid).unwrap().tree().dirty.full_paint);
    let post_flush = app.step_window_with(wid, 0.048, 0.016, &mut rb).unwrap();
    assert_eq!(post_flush.damage_rect, Some([0.0, 0.0, 200.0, 200.0]));
    assert_eq!(rb.recorded.pop(), Some(RenderDamage::Full));

    rb.skips.push_back(true);
    app.window_mut(wid).unwrap().mark_paint_dirty(vis_box);
    let skip_struct = app.step_window_with(wid, 0.064, 0.016, &mut rb).unwrap();
    assert!(skip_struct.render_stats.skipped);
    assert!(app.window(wid).unwrap().tree().dirty.full_paint);
    let retry_struct = app.step_window_with(wid, 0.080, 0.016, &mut rb).unwrap();
    assert!(retry_struct.did_render);
    assert_eq!(retry_struct.damage_rect, Some([0.0, 0.0, 200.0, 200.0]));
    assert_eq!(rb.recorded.pop(), Some(RenderDamage::Full));

    app.window_mut(wid)
        .unwrap()
        .set_motion_scalar(vis_box, PropertyKind::Opacity, 0.8);
    let bind_mot = app.step_window_with(wid, 0.096, 0.016, &mut rb).unwrap();
    assert!(bind_mot.did_render);

    rb.skips.push_back(true);
    app.window_mut(wid)
        .unwrap()
        .set_motion_scalar(vis_box, PropertyKind::Opacity, 0.5);
    let skip_mot = app.step_window_with(wid, 0.112, 0.016, &mut rb).unwrap();
    assert!(skip_mot.render_stats.skipped);
    assert!(app.window(wid).unwrap().tree().dirty.full_paint);
    let retry_mot = app.step_window_with(wid, 0.128, 0.016, &mut rb).unwrap();
    assert!(retry_mot.motion_only_update);
    assert!(retry_mot.did_render);
    assert!(!app.window(wid).unwrap().tree().dirty.full_paint);
    assert_eq!(rb.recorded.pop(), Some(RenderDamage::Full));

    rb.skips.push_back(true);
    app.window_mut(wid)
        .unwrap()
        .set_motion_scalar(vis_box, PropertyKind::Opacity, 0.25);
    let skip_mot2 = app.step_window_with(wid, 0.144, 0.016, &mut rb).unwrap();
    assert!(skip_mot2.render_stats.skipped);
    app.window_mut(wid).unwrap().mark_paint_dirty(vis_box);
    let trans_struct = app.step_window_with(wid, 0.160, 0.016, &mut rb).unwrap();
    assert!(!trans_struct.motion_only_update);
    assert_eq!(trans_struct.damage_rect, Some([0.0, 0.0, 200.0, 200.0]));
    assert_eq!(rb.recorded.pop(), Some(RenderDamage::Full));
    assert_eq!(rb.backend_name(), "rec");
    assert!(rb.completed_fence() > 0);
    assert!(rb.readback().is_err());
}

#[test]
fn motion_table_damage_expands_for_focus_ring_shadow_chart_glow_and_backdrop() {
    let mut app = App::new();
    let wid = app.create_window(
        "motion-bounds",
        LogicalSize::new(px(400.0), px(400.0)),
        ScaleFactor::ONE,
    );
    let (parent_box, shadow_box, empty_node) = {
        let w = app.window_mut(wid).unwrap();
        let r = w.root();
        let parent_box = w
            .create_box(
                r,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(40.0), px(40.0))
                    .size(px(40.0), px(40.0)),
                VisualStyle::default()
                    .with_background(Color::WHITE)
                    .with_focus_ring(FocusRingStyle {
                        width: px(3.0),
                        offset: px(4.0),
                        color: Color::hex(0x38BDF8),
                    }),
            )
            .unwrap();
        let _overflow_child = w
            .create_box(
                parent_box,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(70.0), px(0.0))
                    .size(px(30.0), px(20.0)),
                VisualStyle::default().with_background(Color::hex(0xF43F5E)),
            )
            .unwrap();
        let shadow_box = w
            .create_box(
                r,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(200.0), px(200.0))
                    .size(px(30.0), px(30.0)),
                VisualStyle::default()
                    .with_background(Color::WHITE)
                    .with_shadow(ShadowStyle {
                        color: Color::BLACK,
                        offset: LogicalPoint::new(px(-6.0), px(8.0)),
                        blur: px(10.0),
                        spread: px(2.0),
                    }),
            )
            .unwrap();
        let empty_node = w
            .create_box(
                r,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(300.0), px(300.0))
                    .size(px(0.0), px(0.0)),
                VisualStyle::default(),
            )
            .unwrap();
        assert_eq!(Clip::None, Clip::None);
        (parent_box, shadow_box, empty_node)
    };

    let mut mt = MotionTable::new();
    let (o_parent, i_parent, _) = mt.bind_node_full(
        parent_box,
        0,
        Vec2::ZERO,
        1.0,
        Default::default(),
        true,
        [40.0, 40.0, 40.0, 40.0],
        Affine2D::IDENTITY,
        false,
    );
    let (_, i_layer, l_shadow) = mt.bind_node_full(
        shadow_box,
        0,
        Vec2::ZERO,
        1.0,
        Default::default(),
        true,
        [200.0, 200.0, 30.0, 30.0],
        Affine2D::IDENTITY,
        true,
    );
    let _ = mt.bind_node_full(
        empty_node,
        0,
        Vec2::ZERO,
        1.0,
        Default::default(),
        true,
        [0.0; 4],
        Affine2D::IDENTITY,
        false,
    );

    let mut dl = DisplayList::default();
    dl.reset([400, 400], Color::BLACK);
    let inner_clip = dl.push_clip([30.0, 30.0, 160.0, 160.0], [0.0; 4], i_parent);
    let nested_clip = dl.push_clip([35.0, 35.0, 150.0, 150.0], [0.0; 4], i_parent);
    assert!(nested_clip > inner_clip);
    dl.emit_quad(EffectQuad::solid(
        [40.0, 40.0, 40.0, 40.0],
        [0.0; 4],
        [1.0; 4],
        0,
        o_parent,
    ));
    dl.emit_quad(EffectQuad {
        rect: [33.0, 33.0, 54.0, 54.0],
        radii: [0.0; 4],
        fills: [[0.0; 4]; 2],
        border_shadow: [[1.0; 4], [0.0; 4]],
        metrics: [3.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        meta: [0, 0, i_parent, 1, 0, 0],
    });
    dl.emit_quad(EffectQuad::solid(
        [110.0, 40.0, 30.0, 20.0],
        [0.0; 4],
        [1.0; 4],
        0,
        i_parent,
    ));
    dl.emit_quad(EffectQuad::solid(
        [250.0, 250.0, 10.0, 10.0],
        [0.0; 4],
        [1.0; 4],
        0,
        i_parent,
    ));
    dl.emit_quad(EffectQuad::solid(
        [0.0, 0.0, 10.0, 10.0],
        [0.0; 4],
        [1.0; 4],
        0,
        0,
    ));
    dl.emit_quad(EffectQuad {
        rect: [200.0, 200.0, 30.0, 30.0],
        radii: [0.0; 4],
        fills: [[1.0; 4], [0.0; 4]],
        border_shadow: [[0.0; 4], [1.0; 4]],
        metrics: [2.0, 10.0, 2.0, 0.0, -6.0, 8.0],
        meta: [0, 0, l_shadow, 1, 0, 0],
    });
    dl.emit_tex_quad(
        TexQuad {
            rect: [120.0, 42.0, 18.0, 16.0],
            uv: [0.0, 0.0, 1.0, 1.0],
            color: [1.0; 4],
            radii: [0.0; 4],
            meta: [0, i_parent, TexQuad::MODE_MASK, 0],
        },
        TexSource::Atlas(0),
    );
    dl.emit_canvas(CanvasDrawItem {
        clip_id: 0,
        motion_id: i_parent,
        bounds: [45.0, 95.0, 105.0, 15.0],
        tess: Arc::new(TessellatedCanvas {
            vertices: vec![
                GpuCanvasVertex {
                    pos: [45.0, 95.0],
                    color: [1.0; 4],
                    aa_coord: 0.0,
                    aa_feather: 1.0,
                    meta_idx: 0,
                },
                GpuCanvasVertex {
                    pos: [150.0, 110.0],
                    color: [1.0; 4],
                    aa_coord: 0.0,
                    aa_feather: 1.0,
                    meta_idx: 0,
                },
            ],
            indices: vec![0, 1, 0],
            glows: Vec::new(),
            bounds: [45.0, 95.0, 105.0, 15.0],
        }),
    });
    dl.emit_canvas(CanvasDrawItem {
        clip_id: 0,
        motion_id: i_parent,
        bounds: [0.0; 4],
        tess: Arc::new(TessellatedCanvas::default()),
    });
    dl.emit_canvas_glow(GpuCanvasGlow {
        bounds: [145.0, 105.0, 165.0, 125.0],
        motion_id: i_parent,
        max_r: 12.0,
        ..Default::default()
    });
    dl.emit_backdrop_blur(BackdropBlurItem {
        rect: [42.0, 42.0, 36.0, 36.0],
        radii: [0.0; 4],
        blur_px: 8.0,
        clip_id: 0,
        motion_id: i_layer,
        pad: 0,
    });
    dl.pop_clip();
    dl.push_clip([0.0, 0.0, 10.0, 10.0], [0.0; 4], 999);
    dl.emit_quad(EffectQuad::solid(
        [110.0, 40.0, 20.0, 20.0],
        [0.0; 4],
        [1.0; 4],
        0,
        i_parent,
    ));
    dl.pop_clip();
    dl.emit_quad(EffectQuad::solid(
        [0.0, 0.0, 5.0, 5.0],
        [0.0; 4],
        [1.0; 4],
        0,
        999,
    ));
    let mut bad_clip_q =
        EffectQuad::solid([110.0, 40.0, 20.0, 20.0], [0.0; 4], [1.0; 4], 0, i_parent);
    bad_clip_q.meta[1] = 999;
    dl.quads.push(bad_clip_q);

    mt.sync_bounds_from_display_list(&dl);

    let mut tl = AnimationTimeline::new();
    tl.set_scalar(parent_box, PropertyKind::TranslateX, 10.0);
    tl.set_scalar(shadow_box, PropertyKind::TranslateY, 5.0);
    tl.set_scalar(empty_node, PropertyKind::TranslateX, 4.0);
    let res = mt.refresh_from_timeline_damage(&tl);
    assert!(res.changed && res.affine_changed);
    let dmg = res.damage.expect("expanded damage");
    assert!(dmg[0] <= 31.0);
    assert!(dmg[1] <= 31.0);
    assert!(dmg[0] + dmg[2] >= 180.0);
    assert!(dmg[1] + dmg[3] >= 247.0);
}

#[test]
fn wake_deadline_combines_caret_blink_and_tooltip_dwell() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let hwid = headless
        .create_window(
            "wake-caret",
            LogicalSize::new(px(200.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .unwrap();
    assert!(headless.step_window(hwid, 16.0).is_ok());
    let (ed, reset_s) = {
        let w = headless.window_mut(hwid).unwrap();
        assert!(w.next_wake_deadline_s(f64::NAN).is_none());
        assert!(w.next_wake_deadline_s(0.1).is_none());
        let r = w.root();
        let ed = w
            .create_text(
                r,
                TextNodeId(88),
                LayoutStyle::default().size(px(120.0), px(24.0)),
                VisualStyle::default(),
                TextContent::plain("abc"),
            )
            .unwrap();
        w.set_focus_policy(ed, FocusPolicy::TabStop);
        w.set_tooltip(ed, Some("tip".into()));
        w.insert_editor(ed, TextEditor::with_text("abc"));
        w.focus_node(ed, false);
        (ed, w.clock_s())
    };
    assert!(headless.step_window(hwid, 16.0).is_ok());
    {
        let w = headless.window(hwid).unwrap();
        let d0 = w
            .next_wake_deadline_s(reset_s + 0.1)
            .expect("caret blink wake");
        assert!((d0 - (reset_s + 0.53)).abs() < 1e-6);
        let d1 = w
            .next_wake_deadline_s(reset_s + 0.6)
            .expect("second blink wake");
        assert!((d1 - (reset_s + 1.06)).abs() < 1e-6);
    }
    let ed_center = headless
        .window(hwid)
        .unwrap()
        .node_rect(ed)
        .unwrap()
        .center();
    headless.inject_input(
        hwid,
        InputKind::PointerMove {
            position: ed_center,
            modifiers: Modifiers::empty(),
        },
    );
    {
        let w = headless.window_mut(hwid).unwrap();
        w.mark_paint_dirty(ed);
        let now = w.clock_s();
        assert!(w.next_timer_deadline_s().is_some());
        let d_active_tip = w
            .next_wake_deadline_s(now + 0.001)
            .expect("pacer + tooltip + caret wake");
        assert!(d_active_tip <= now + 0.53);
    }
    assert!(headless.step_window(hwid, 16.0).is_ok());
    {
        let w = headless.window(hwid).unwrap();
        let now = w.clock_s();
        let tip_dl = w.next_timer_deadline_s().expect("tooltip dwell timer");
        let d_tip_caret = w
            .next_wake_deadline_s(now + 0.001)
            .expect("tooltip + caret wake");
        assert!(d_tip_caret <= tip_dl);
    }
    headless.window_mut(hwid).unwrap().set_reduce_motion(true);
    headless.inject_input(hwid, InputKind::PointerLeave);
    assert!(headless.step_window(hwid, 16.0).is_ok());
    assert!(
        headless
            .window(hwid)
            .unwrap()
            .next_wake_deadline_s(0.1)
            .is_none()
    );
}

#[test]
fn motion_table_affine_group_inherits_for_non_affine_children_and_resets_cleanly() {
    let mut app = App::new();
    let wid = app.create_window(
        "affine-group",
        LogicalSize::new(px(400.0), px(300.0)),
        ScaleFactor::ONE,
    );
    let (rows_layer, row_a, row_b, layer_child, own_affine_child, static_tf_child) = {
        let w = app.window_mut(wid).unwrap();
        let r = w.root();
        let rows_layer = w
            .create_box(r, LayoutStyle::default(), VisualStyle::default())
            .unwrap();
        let row_a = w
            .create_box(rows_layer, LayoutStyle::default(), VisualStyle::default())
            .unwrap();
        let row_b = w
            .create_box(rows_layer, LayoutStyle::default(), VisualStyle::default())
            .unwrap();
        let layer_child = w
            .create_box(rows_layer, LayoutStyle::default(), VisualStyle::default())
            .unwrap();
        let own_affine_child = w
            .create_box(rows_layer, LayoutStyle::default(), VisualStyle::default())
            .unwrap();
        let static_tf_child = w
            .create_box(rows_layer, LayoutStyle::default(), VisualStyle::default())
            .unwrap();
        (
            rows_layer,
            row_a,
            row_b,
            layer_child,
            own_affine_child,
            static_tf_child,
        )
    };

    let mut mt = MotionTable::new();
    assert_eq!(mt.affine_group_ids(), &[0]);

    let (o_layer, i_layer, _) = mt.bind_node_full(
        rows_layer,
        0,
        Vec2::ZERO,
        1.0,
        Default::default(),
        true,
        [0.0, 0.0, 400.0, 300.0],
        Affine2D::IDENTITY,
        false,
    );
    let (o_row_a, i_row_a, _) = mt.bind_node_full(
        row_a,
        i_layer,
        Vec2::ZERO,
        1.0,
        Default::default(),
        false,
        [0.0, 0.0, 400.0, 28.0],
        Affine2D::IDENTITY,
        false,
    );
    let (o_row_b, i_row_b, _) = mt.bind_node_full(
        row_b,
        i_layer,
        Vec2::ZERO,
        1.0,
        Default::default(),
        false,
        [0.0, 28.0, 400.0, 28.0],
        Affine2D::IDENTITY,
        false,
    );
    let (o_lc, i_lc, l_lc) = mt.bind_node_full(
        layer_child,
        i_layer,
        Vec2::ZERO,
        1.0,
        Default::default(),
        false,
        [0.0, 56.0, 400.0, 28.0],
        Affine2D::IDENTITY,
        true,
    );
    let (o_own, i_own, _) = mt.bind_node_full(
        own_affine_child,
        i_layer,
        Vec2::ZERO,
        1.0,
        Default::default(),
        true,
        [0.0, 84.0, 400.0, 28.0],
        Affine2D::IDENTITY,
        false,
    );
    let (o_stf, i_stf, l_stf) = mt.bind_node_full(
        static_tf_child,
        i_layer,
        Vec2::ZERO,
        1.0,
        Default::default(),
        false,
        [0.0, 112.0, 400.0, 28.0],
        Affine2D::translate(4.0, 0.0),
        true,
    );

    let groups = mt.affine_group_ids();
    assert_eq!(groups[0], 0);
    assert_eq!(groups[o_layer as usize], o_layer);
    assert_eq!(groups[i_layer as usize], o_layer);
    assert_eq!(groups[o_row_a as usize], o_layer);
    assert_eq!(groups[i_row_a as usize], o_layer);
    assert_eq!(groups[o_row_b as usize], o_layer);
    assert_eq!(groups[i_row_b as usize], o_layer);
    assert!(mt.is_affine_animated(o_row_a));
    assert!(mt.is_affine_animated(o_row_b));
    assert_eq!(groups[l_lc as usize], o_layer);
    assert_eq!(groups[o_lc as usize], o_layer);
    assert_eq!(groups[i_lc as usize], o_layer);
    assert_eq!(groups[o_own as usize], o_own);
    assert_eq!(groups[i_own as usize], o_own);
    assert_eq!(groups[l_stf as usize], l_stf);
    assert_eq!(groups[o_stf as usize], l_stf);
    assert_eq!(groups[i_stf as usize], l_stf);

    let dl = DisplayList::new();
    let pkt = dl.to_frame_packet(&mt);
    assert_eq!(pkt.motion_affine_groups, groups);
    assert_eq!(pkt.motion_affine_group(o_row_a), o_layer);
    assert_eq!(pkt.motion_affine_group(o_row_b), o_layer);
    assert_eq!(pkt.motion_affine_group(o_own), o_own);

    mt.remove_node(row_a);
    assert_eq!(mt.affine_group_ids()[o_row_a as usize], 0);
    assert_eq!(mt.affine_group_ids()[i_row_a as usize], 0);

    mt.clear();
    assert_eq!(mt.affine_group_ids(), &[0]);
}

#[test]
fn headless_app_exposes_gpu_timestamp_readback() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "gpu-time",
            LogicalSize::new(px(256.0), px(256.0)),
            ScaleFactor::ONE,
        )
        .expect("headless win");
    assert_eq!(headless.last_gpu_time_us(win), None);
    assert_eq!(headless.flush_gpu_and_read_time_us(win), None);
    {
        let w = headless.window_mut(win).expect("w");
        let root = w.root();
        let _ = w.create_box(
            root,
            LayoutStyle::default().size(px(180.0), px(180.0)),
            VisualStyle::default()
                .with_background(Color::hex(0x2563EB))
                .with_backdrop_blur(px(8.0)),
        );
    }
    let out = headless.step_window(win, 16.0).expect("step");
    assert!(out.did_render);
    let flushed = headless.flush_gpu_and_read_time_us(win);
    assert_eq!(headless.last_gpu_time_us(win), flushed);
    #[cfg(target_os = "windows")]
    {
        let us = flushed.expect("windows d3d12 timestamp");
        assert!(
            us.is_finite() && us > 0.0,
            "expected positive GPU time, got {us}"
        );
    }
}

#[test]
fn unslotted_rect_override_first_wake_covers_full_damage_and_readback() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "unslotted-rect-ov-wake",
            LogicalSize::new(px(480.0), px(200.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let ov_node = {
        let w = headless.window_mut(win).expect("w");
        w.set_clear_color(Color::hex(0x0B0F17));
        let r = w.root();
        let n = w
            .create_box(
                r,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(0.0), px(0.0))
                    .size(px(1.0), px(1.0)),
                VisualStyle::default().with_background(Color::hex(0x38BDF8)),
            )
            .expect("ov_node");
        w.set_motion_scalar(n, PropertyKind::Opacity, 0.0);
        w.set_motion_rect(n, [120.0, 80.0, 260.0, 24.0]);
        n
    };
    let _ = headless.step_window(win, 16.0).expect("init");
    assert!(!headless.window(win).expect("w").motion().has_slot(ov_node));
    let before = headless.readback(win).expect("rb before");
    let bg_px = before.pixel_at(365, 92);

    {
        let w = headless.window_mut(win).expect("w");
        w.set_motion_scalar(ov_node, PropertyKind::Opacity, 1.0);
        w.set_motion_rect(ov_node, [120.0, 80.0, 260.0, 24.0]);
    }
    let wake_out = headless.step_window(win, 16.0).expect("wake");
    assert!(!wake_out.did_layout);
    assert!(wake_out.did_paint);
    let dmg = wake_out.damage_rect.expect("wake damage");
    assert!(dmg[0] <= 120.0, "dmg[0]={}", dmg[0]);
    assert!(dmg[0] + dmg[2] >= 380.0, "dmg_right={}", dmg[0] + dmg[2]);
    assert!(dmg[1] <= 80.0, "dmg[1]={}", dmg[1]);
    assert!(dmg[1] + dmg[3] >= 104.0, "dmg_bottom={}", dmg[1] + dmg[3]);

    let after = headless.readback(win).expect("rb after");
    assert_ne!(after.pixel_at(365, 92), bg_px);
    assert_eq!(after.pixel_at(10, 10), before.pixel_at(10, 10));
}

#[test]
fn slotted_rect_override_color_only_visual_style_change_full_width_damage() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "slotted-rect-ov-color",
            LogicalSize::new(px(480.0), px(200.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let ov_node = {
        let w = headless.window_mut(win).expect("w");
        w.set_clear_color(Color::hex(0x0B0F17));
        let r = w.root();
        let n = w
            .create_box(
                r,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(0.0), px(0.0))
                    .size(px(1.0), px(1.0)),
                VisualStyle::default().with_background(Color::hex(0x2563EB)),
            )
            .expect("ov_node");
        w.set_motion_rect(n, [120.0, 80.0, 260.0, 24.0]);
        n
    };
    let _ = headless.step_window(win, 16.0).expect("init");
    assert!(headless.window(win).expect("w").motion().has_slot(ov_node));
    let before = headless.readback(win).expect("rb before");
    let blue_px = before.pixel_at(365, 92);

    {
        let w = headless.window_mut(win).expect("w");
        let _ = w.set_visual_style(
            ov_node,
            VisualStyle::default().with_background(Color::hex(0xEF4444)),
        );
    }
    let out = headless.step_window(win, 16.0).expect("color change");
    assert!(!out.did_layout);
    let dmg = out.damage_rect.expect("color damage");
    assert!(dmg[0] <= 120.0);
    assert!(dmg[0] + dmg[2] >= 380.0);
    let after = headless.readback(win).expect("rb after");
    assert_ne!(after.pixel_at(365, 92), blue_px);
}

#[test]
fn child_paint_only_under_translate_y_ancestor_lands_damage_at_translated_y() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "child-under-translate-y",
            LogicalSize::new(px(400.0), px(300.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let child = {
        let w = headless.window_mut(win).expect("w");
        w.set_clear_color(Color::hex(0x0B0F17));
        let r = w.root();
        let parent = w
            .create_box(
                r,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(20.0), px(20.0))
                    .size(px(200.0), px(40.0)),
                VisualStyle::default(),
            )
            .expect("parent");
        w.set_motion_scalar(parent, PropertyKind::TranslateY, 120.0);
        w.create_box(
            parent,
            LayoutStyle::default().size(px(160.0), px(24.0)),
            VisualStyle::default().with_background(Color::hex(0x22C55E)),
        )
        .expect("child")
    };
    let _ = headless.step_window(win, 16.0).expect("init");
    let before = headless.readback(win).expect("rb before");
    let old_px = before.pixel_at(100, 152);

    {
        let w = headless.window_mut(win).expect("w");
        let _ = w.set_visual_style(
            child,
            VisualStyle::default().with_background(Color::hex(0xF97316)),
        );
    }
    let out = headless.step_window(win, 16.0).expect("paint only");
    assert!(!out.did_layout);
    let dmg = out.damage_rect.expect("translated damage");
    assert!(dmg[1] >= 130.0 && dmg[1] <= 145.0, "dmg[1]={}", dmg[1]);
    assert!(dmg[1] + dmg[3] >= 164.0);
    let after = headless.readback(win).expect("rb after");
    assert_ne!(after.pixel_at(100, 152), old_px);
}

#[test]
fn layout_observer_waking_unslotted_rect_override_covers_full_width() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "layout-obs-wake-rect-ov",
            LogicalSize::new(px(480.0), px(200.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let (host, overlay) = {
        let w = headless.window_mut(win).expect("w");
        w.set_clear_color(Color::hex(0x0B0F17));
        let r = w.root();
        let host = w
            .create_box(
                r,
                LayoutStyle::default().size(px(40.0), px(20.0)),
                VisualStyle::default(),
            )
            .expect("host");
        let overlay = w
            .create_box(
                r,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(0.0), px(0.0))
                    .size(px(1.0), px(1.0)),
                VisualStyle::default().with_background(Color::hex(0xA855F7)),
            )
            .expect("overlay");
        w.set_motion_scalar(overlay, PropertyKind::Opacity, 0.0);
        w.on_layout_change(host, move |geom, win| {
            if geom.local_rect.size.width.0 > 50.0 {
                win.set_motion_scalar(overlay, PropertyKind::Opacity, 1.0);
                win.set_motion_rect(overlay, [120.0, 80.0, 260.0, 24.0]);
            }
        });
        (host, overlay)
    };
    let _ = headless.step_window(win, 16.0).expect("init");
    assert!(!headless.window(win).expect("w").motion().has_slot(overlay));
    let before = headless.readback(win).expect("rb before");
    let bg_px = before.pixel_at(365, 92);

    {
        let w = headless.window_mut(win).expect("w");
        let _ = w.set_layout_style(host, LayoutStyle::default().size(px(80.0), px(20.0)));
    }
    let out = headless.step_window(win, 16.0).expect("resize wake");
    assert!(out.did_layout);
    let dmg = out.damage_rect.expect("obs wake damage");
    assert!(dmg[0] <= 120.0, "dmg[0]={}", dmg[0]);
    assert!(dmg[0] + dmg[2] >= 380.0, "dmg_right={}", dmg[0] + dmg[2]);
    let after = headless.readback(win).expect("rb after");
    assert_ne!(after.pixel_at(365, 92), bg_px);
}

#[test]
fn remove_node_and_unclipped_clear_children_purge_rect_override_and_transformed_nodes() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "remove-clear-rect-ov",
            LogicalSize::new(px(480.0), px(240.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let (single_ov, unclipped_parent) = {
        let w = headless.window_mut(win).expect("w");
        w.set_clear_color(Color::hex(0x0B0F17));
        let r = w.root();
        let single_ov = w
            .create_box(
                r,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(0.0), px(0.0))
                    .size(px(1.0), px(1.0)),
                VisualStyle::default().with_background(Color::hex(0x38BDF8)),
            )
            .expect("single_ov");
        w.set_motion_rect(single_ov, [120.0, 20.0, 260.0, 24.0]);

        let unclipped_parent = w
            .create_box(
                r,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(10.0), px(70.0))
                    .size(px(100.0), px(30.0)),
                VisualStyle::default(),
            )
            .expect("unclipped_parent");
        let tf_child = w
            .create_box(
                unclipped_parent,
                LayoutStyle::default().size(px(80.0), px(24.0)),
                VisualStyle::default().with_background(Color::hex(0x22C55E)),
            )
            .expect("tf_child");
        w.set_motion_scalar(tf_child, PropertyKind::TranslateX, 220.0);
        w.set_motion_scalar(tf_child, PropertyKind::TranslateY, 60.0);
        let ov_child = w
            .create_box(
                unclipped_parent,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(0.0), px(0.0))
                    .size(px(1.0), px(1.0)),
                VisualStyle::default().with_background(Color::hex(0xF59E0B)),
            )
            .expect("ov_child");
        w.set_motion_rect(ov_child, [140.0, 170.0, 240.0, 24.0]);
        (single_ov, unclipped_parent)
    };
    let _ = headless.step_window(win, 16.0).expect("init");
    let painted = headless.readback(win).expect("rb painted");
    let clear_px = painted.pixel_at(5, 5);
    assert_ne!(painted.pixel_at(365, 32), clear_px);
    assert_ne!(painted.pixel_at(270, 142), clear_px);
    assert_ne!(painted.pixel_at(365, 182), clear_px);

    {
        let w = headless.window_mut(win).expect("w");
        w.remove_node(single_ov);
    }
    let rm_out = headless.step_window(win, 16.0).expect("remove_node");
    let rm_dmg = rm_out.damage_rect.expect("remove damage");
    assert!(rm_dmg[0] <= 120.0 && rm_dmg[0] + rm_dmg[2] >= 380.0);
    let after_rm = headless.readback(win).expect("rb after rm");
    assert_eq!(after_rm.pixel_at(365, 32), clear_px);

    {
        let w = headless.window_mut(win).expect("w");
        w.clear_children(unclipped_parent);
    }
    let clr_out = headless.step_window(win, 16.0).expect("clear_children");
    let clr_dmg = clr_out.damage_rect.expect("clear damage");
    assert!(clr_dmg[0] <= 140.0 && clr_dmg[0] + clr_dmg[2] >= 380.0);
    assert!(clr_dmg[1] <= 130.0 && clr_dmg[1] + clr_dmg[3] >= 194.0);
    let after_clr = headless.readback(win).expect("rb after clear");
    assert_eq!(after_clr.pixel_at(270, 142), clear_px);
    assert_eq!(after_clr.pixel_at(365, 182), clear_px);
}

#[test]
fn focus_ring_only_state_style_avoids_motion_slot_when_idle() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "focus-ring-no-motion-slot",
            LogicalSize::new(px(240.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let node = {
        let w = headless.window_mut(win).expect("w");
        let r = w.root();
        let n = w
            .create_box(
                r,
                LayoutStyle::default().size(px(80.0), px(32.0)),
                VisualStyle::default().with_background(Color::hex(0x1E293B)),
            )
            .expect("node");
        w.set_focus_policy(n, FocusPolicy::TabStop);
        w.set_state_style(
            n,
            NodeStateStyle::default().with_focus_ring(FocusRingStyle::default()),
        );
        n
    };
    let _ = headless.step_window(win, 16.0).expect("idle");
    assert!(!headless.window(win).expect("w").motion().has_slot(node));

    {
        let w = headless.window_mut(win).expect("w");
        assert!(w.focus_node(node, true));
    }
    let out = headless.step_window(win, 16.0).expect("focused");
    assert!(out.did_paint);
    assert!(!headless.window(win).expect("w").motion().has_slot(node));
}

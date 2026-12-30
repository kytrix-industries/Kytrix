use crate::packet::{
    BackdropBlurItem, BatchPlan, EffectQuad, FramePacket, GpuMotionSlot, RenderBatch, TexQuad,
    TexSource,
};

#[test]
fn batch_plan_merges_distinct_translation_only_rows_and_preserves_interleaved_overlap_z_order() {
    let mut motion_slots = vec![GpuMotionSlot::IDENTITY];
    let mut motion_affine_animated = vec![false];
    let mut motion_affine_groups = vec![0u32];

    let mut quads = Vec::new();
    let mut tex_quads = Vec::new();
    let mut items = Vec::new();
    for row in 0..16u32 {
        let mid = row + 1;
        let mut slot = GpuMotionSlot::IDENTITY;
        slot.affine_row1[2] = (row as f32) * 32.0;
        motion_slots.push(slot);
        motion_affine_animated.push(true);
        motion_affine_groups.push(mid);

        let q_idx = quads.len() as u32;
        quads.push(EffectQuad::solid(
            [0.0, 0.0, 320.0, 26.0],
            [4.0; 4],
            [0.2, 0.25, 0.3, 1.0],
            row,
            mid,
        ));
        items.push(RenderBatch::Quads {
            start: q_idx,
            count: 1,
        });

        let t_idx = tex_quads.len() as u32;
        tex_quads.push(TexQuad::glyph(
            [12.0, 4.0],
            [0, 0, 80, 16],
            64.0,
            [1.0; 4],
            row,
            mid,
            false,
        ));
        items.push(RenderBatch::TexQuads {
            start: t_idx,
            count: 1,
            source: TexSource::Atlas(0),
        });
    }

    let packet = FramePacket {
        viewport_px: [512, 600],
        quads: &quads,
        tex_quads: &tex_quads,
        items: &items,
        motion_slots: &motion_slots,
        motion_affine_animated: &motion_affine_animated,
        motion_affine_groups: &motion_affine_groups,
        ..FramePacket::default()
    };

    let mut plan = BatchPlan::default();
    plan.rebuild(&packet);
    assert_eq!(plan.draw_call_count, 2);
    assert_eq!(
        plan.batches,
        vec![
            RenderBatch::Quads {
                start: 0,
                count: 16,
            },
            RenderBatch::TexQuads {
                start: 0,
                count: 16,
                source: TexSource::Atlas(0),
            },
        ]
    );
    for (idx, tq) in plan.tex_quads.iter().enumerate() {
        assert_eq!(tq.meta[0], idx as u32);
        assert_eq!(tq.meta[1], (idx + 1) as u32);
    }

    let overlap_quad_idx = quads.len() as u32;
    quads.push(EffectQuad::solid(
        [10.0, 2.0, 100.0, 20.0],
        [0.0; 4],
        [1.0, 0.0, 0.0, 0.9],
        0,
        2,
    ));
    let post_overlap_tex_idx = tex_quads.len() as u32;
    tex_quads.push(TexQuad::glyph(
        [12.0, 4.0],
        [0, 0, 40, 16],
        64.0,
        [1.0; 4],
        0,
        2,
        false,
    ));
    let mut z_items = items.clone();
    z_items.insert(
        4,
        RenderBatch::Quads {
            start: overlap_quad_idx,
            count: 1,
        },
    );
    z_items.insert(
        5,
        RenderBatch::TexQuads {
            start: post_overlap_tex_idx,
            count: 1,
            source: TexSource::Atlas(0),
        },
    );
    let z_packet = FramePacket {
        viewport_px: [512, 600],
        quads: &quads,
        tex_quads: &tex_quads,
        items: &z_items,
        motion_slots: &motion_slots,
        motion_affine_animated: &motion_affine_animated,
        motion_affine_groups: &motion_affine_groups,
        ..FramePacket::default()
    };
    plan.rebuild(&z_packet);
    assert_eq!(
        plan.batches,
        vec![
            RenderBatch::Quads { start: 0, count: 2 },
            RenderBatch::TexQuads {
                start: 0,
                count: 2,
                source: TexSource::Atlas(0),
            },
            RenderBatch::Quads {
                start: 2,
                count: 15,
            },
            RenderBatch::TexQuads {
                start: 2,
                count: 15,
                source: TexSource::Atlas(0),
            },
        ]
    );
    assert_eq!(plan.draw_call_count, 4);
    assert_eq!(plan.quads[2].fills[0], [1.0, 0.0, 0.0, 0.9]);
}

#[test]
fn batch_plan_static_to_translated_quad_flushes_and_adjacent_same_source_tex_merges() {
    let mut tr1 = GpuMotionSlot::IDENTITY;
    tr1.affine_row1[2] = 40.0;
    let mut tr2 = GpuMotionSlot::IDENTITY;
    tr2.affine_row1[2] = 80.0;
    let mut rect_ov = GpuMotionSlot::IDENTITY;
    rect_ov.params[3] = 1.0;
    rect_ov.rect_override = [0.0, 120.0, 100.0, 20.0];
    let motion_slots = [GpuMotionSlot::IDENTITY, tr1, tr2, rect_ov];
    let motion_affine_animated = [false, true, true, true];
    let motion_affine_groups = [0, 1, 2, 3];

    assert!(GpuMotionSlot::is_affine_translation_only_raw(
        tr1.affine_raw()
    ));
    let mut rotated = GpuMotionSlot::IDENTITY;
    rotated.affine_row0[1] = 0.25;
    assert!(!GpuMotionSlot::is_affine_translation_only_raw(
        rotated.affine_raw()
    ));

    let quads = [
        EffectQuad::solid([0.0, 0.0, 100.0, 20.0], [0.0; 4], [1.0; 4], 0, 0),
        EffectQuad::solid([0.0, 0.0, 100.0, 20.0], [0.0; 4], [1.0; 4], 0, 1),
        EffectQuad::solid([0.0, 120.0, 100.0, 20.0], [0.0; 4], [1.0; 4], 0, 3),
    ];
    let tex_quads = [
        TexQuad::glyph([4.0, 2.0], [0, 0, 40, 12], 64.0, [1.0; 4], 0, 0, false),
        TexQuad::glyph([4.0, 2.0], [0, 0, 40, 12], 64.0, [1.0; 4], 0, 1, false),
        TexQuad::glyph([4.0, 2.0], [0, 0, 40, 12], 64.0, [1.0; 4], 0, 2, false),
        TexQuad {
            rect: [4.0, 2.0, 40.0, 12.0],
            uv: [0.0, 0.0, 1.0, 1.0],
            color: [1.0; 4],
            radii: [0.0; 4],
            meta: [0, 1, TexQuad::MODE_IMAGE, 0],
        },
        TexQuad::glyph([4.0, 122.0], [0, 0, 40, 12], 64.0, [1.0; 4], 0, 3, false),
    ];
    let backdrops = [BackdropBlurItem {
        rect: [0.0, 150.0, 80.0, 30.0],
        radii: [0.0; 4],
        blur_px: 6.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    }];
    let items = [
        RenderBatch::Quads { start: 0, count: 1 },
        RenderBatch::TexQuads {
            start: 0,
            count: 1,
            source: TexSource::Atlas(0),
        },
        RenderBatch::Quads { start: 1, count: 1 },
        RenderBatch::TexQuads {
            start: 0,
            count: 1,
            source: TexSource::Atlas(0),
        },
        RenderBatch::TexQuads {
            start: 1,
            count: 1,
            source: TexSource::Atlas(0),
        },
        RenderBatch::TexQuads {
            start: 2,
            count: 1,
            source: TexSource::Atlas(0),
        },
        RenderBatch::TexQuads {
            start: 3,
            count: 1,
            source: TexSource::Image(0),
        },
        RenderBatch::BackdropBlur(0),
        RenderBatch::Quads { start: 2, count: 1 },
        RenderBatch::TexQuads {
            start: 4,
            count: 1,
            source: TexSource::Atlas(0),
        },
    ];
    let packet = FramePacket {
        viewport_px: [256, 256],
        quads: &quads,
        tex_quads: &tex_quads,
        backdrop_blurs: &backdrops,
        items: &items,
        motion_slots: &motion_slots,
        motion_affine_animated: &motion_affine_animated,
        motion_affine_groups: &motion_affine_groups,
        ..FramePacket::default()
    };
    let mut plan = BatchPlan::default();
    plan.rebuild(&packet);
    assert_eq!(
        plan.batches,
        vec![
            RenderBatch::Quads { start: 0, count: 1 },
            RenderBatch::TexQuads {
                start: 0,
                count: 1,
                source: TexSource::Atlas(0),
            },
            RenderBatch::Quads { start: 1, count: 1 },
            RenderBatch::TexQuads {
                start: 1,
                count: 3,
                source: TexSource::Atlas(0),
            },
            RenderBatch::TexQuads {
                start: 4,
                count: 1,
                source: TexSource::Image(0),
            },
            RenderBatch::BackdropBlur(0),
            RenderBatch::Quads { start: 2, count: 1 },
            RenderBatch::TexQuads {
                start: 5,
                count: 1,
                source: TexSource::Atlas(0),
            },
        ]
    );
    let stats = plan.stats(0, 0, 0, "test");
    assert_eq!(stats.solid_quads, 3);
    assert_eq!(stats.glyph_quads, 5);
}

fn make_micro_canvas(
    rect: [f32; 4],
    clip_id: u32,
    motion_id: u32,
) -> crate::packet::CanvasDrawItem {
    use std::sync::Arc;

    use crate::packet::{
        CanvasDrawItem, GpuCanvasVertex, TessellatedCanvas, compute_vertex_bounds,
    };

    let vertices = vec![
        GpuCanvasVertex {
            pos: [rect[0], rect[1]],
            color: [0.2, 0.8, 0.4, 1.0],
            aa_coord: 0.0,
            aa_feather: 1.0,
            meta_idx: 0,
        },
        GpuCanvasVertex {
            pos: [rect[0] + rect[2], rect[1]],
            color: [0.2, 0.8, 0.4, 1.0],
            aa_coord: 0.0,
            aa_feather: 1.0,
            meta_idx: 0,
        },
        GpuCanvasVertex {
            pos: [rect[0] + rect[2], rect[1] + rect[3]],
            color: [0.2, 0.8, 0.4, 1.0],
            aa_coord: 0.0,
            aa_feather: 1.0,
            meta_idx: 0,
        },
    ];
    let bounds = compute_vertex_bounds(&vertices);
    CanvasDrawItem {
        clip_id,
        motion_id,
        bounds,
        tess: Arc::new(TessellatedCanvas {
            vertices,
            indices: vec![0, 1, 2],
            glows: Vec::new(),
            bounds,
        }),
    }
}

fn make_standalone_canvas(
    rect: [f32; 4],
    clip_id: u32,
    motion_id: u32,
) -> crate::packet::CanvasDrawItem {
    use std::sync::Arc;

    use crate::packet::{
        CanvasDrawItem, GpuCanvasVertex, MICRO_CANVAS_MAX_INDICES, MICRO_CANVAS_MAX_VERTS,
        TessellatedCanvas, compute_vertex_bounds,
    };

    let n = MICRO_CANVAS_MAX_VERTS + 4;
    let mut vertices = Vec::with_capacity(n);
    for i in 0..n {
        let t = i as f32 / n as f32;
        vertices.push(GpuCanvasVertex {
            pos: [rect[0] + rect[2] * t, rect[1] + rect[3] * t],
            color: [0.9, 0.4, 0.1, 1.0],
            aa_coord: 0.0,
            aa_feather: 1.0,
            meta_idx: 0,
        });
    }
    let indices: Vec<u32> = (0..(MICRO_CANVAS_MAX_INDICES as u32 + 3))
        .map(|i| i % (n as u32))
        .collect();
    let bounds = compute_vertex_bounds(&vertices);
    CanvasDrawItem {
        clip_id,
        motion_id,
        bounds,
        tess: Arc::new(TessellatedCanvas {
            vertices,
            indices,
            glows: Vec::new(),
            bounds,
        }),
    }
}

#[test]
fn batch_plan_coalesces_30_non_overlapping_micro_canvases_and_splits_on_overlap_and_standalone() {
    let mut motion_slots = vec![GpuMotionSlot::IDENTITY];
    let mut motion_affine_animated = vec![false];
    let mut motion_affine_groups = vec![0u32];

    let mut quads = Vec::new();
    let mut tex_quads = Vec::new();
    let mut canvases = Vec::new();
    let mut items = Vec::new();

    for row in 0..30u32 {
        let mid = row + 1;
        let mut slot = GpuMotionSlot::IDENTITY;
        slot.affine_row1[2] = (row as f32) * 28.0;
        motion_slots.push(slot);
        motion_affine_animated.push(true);
        motion_affine_groups.push(mid);

        let q_idx = quads.len() as u32;
        quads.push(EffectQuad::solid(
            [0.0, 0.0, 400.0, 24.0],
            [4.0; 4],
            [0.15, 0.15, 0.2, 1.0],
            row,
            mid,
        ));
        items.push(RenderBatch::Quads {
            start: q_idx,
            count: 1,
        });

        let t_idx = tex_quads.len() as u32;
        tex_quads.push(TexQuad::glyph(
            [8.0, 4.0],
            [0, 0, 120, 16],
            64.0,
            [1.0; 4],
            row,
            mid,
            false,
        ));
        items.push(RenderBatch::TexQuads {
            start: t_idx,
            count: 1,
            source: TexSource::Atlas(0),
        });

        let c_idx = canvases.len() as u32;
        canvases.push(make_micro_canvas([260.0, 4.0, 120.0, 16.0], row, mid));
        items.push(RenderBatch::Canvas(c_idx));
    }

    let packet = FramePacket {
        viewport_px: [512, 900],
        quads: &quads,
        tex_quads: &tex_quads,
        canvases: &canvases,
        items: &items,
        motion_slots: &motion_slots,
        motion_affine_animated: &motion_affine_animated,
        motion_affine_groups: &motion_affine_groups,
        ..FramePacket::default()
    };

    let mut plan = BatchPlan::default();
    plan.rebuild(&packet);
    assert_eq!(plan.draw_call_count, 3);
    assert_eq!(plan.canvas_batches_coalesced, 29);
    assert_eq!(plan.canvas_order.len(), 30);
    assert_eq!(
        plan.batches,
        vec![
            RenderBatch::Quads {
                start: 0,
                count: 30,
            },
            RenderBatch::TexQuads {
                start: 0,
                count: 30,
                source: TexSource::Atlas(0),
            },
            RenderBatch::CanvasBatch {
                order_start: 0,
                order_count: 30,
            },
        ]
    );

    let overlap_tex_idx = tex_quads.len() as u32;
    tex_quads.push(TexQuad::glyph(
        [280.0, 4.0],
        [0, 0, 60, 16],
        64.0,
        [1.0; 4],
        0,
        1,
        false,
    ));
    let standalone_idx = canvases.len() as u32;
    canvases.push(make_standalone_canvas([0.0, 0.0, 500.0, 300.0], 0, 0));

    let mut split_items = items.clone();
    split_items.insert(
        3,
        RenderBatch::TexQuads {
            start: overlap_tex_idx,
            count: 1,
            source: TexSource::Atlas(0),
        },
    );
    split_items.push(RenderBatch::Canvas(standalone_idx));

    let split_packet = FramePacket {
        viewport_px: [512, 900],
        quads: &quads,
        tex_quads: &tex_quads,
        canvases: &canvases,
        items: &split_items,
        motion_slots: &motion_slots,
        motion_affine_animated: &motion_affine_animated,
        motion_affine_groups: &motion_affine_groups,
        ..FramePacket::default()
    };
    plan.rebuild(&split_packet);
    assert_eq!(
        plan.batches,
        vec![
            RenderBatch::Quads { start: 0, count: 1 },
            RenderBatch::TexQuads {
                start: 0,
                count: 1,
                source: TexSource::Atlas(0),
            },
            RenderBatch::CanvasBatch {
                order_start: 0,
                order_count: 1,
            },
            RenderBatch::Quads {
                start: 1,
                count: 29,
            },
            RenderBatch::TexQuads {
                start: 1,
                count: 30,
                source: TexSource::Atlas(0),
            },
            RenderBatch::CanvasBatch {
                order_start: 1,
                order_count: 29,
            },
            RenderBatch::Canvas(standalone_idx),
        ]
    );
    assert_eq!(plan.canvas_order.len(), 30);

    let overlap_quad_idx = quads.len() as u32;
    quads.push(EffectQuad::solid(
        [270.0, 2.0, 80.0, 20.0],
        [0.0; 4],
        [1.0, 0.0, 0.0, 1.0],
        0,
        1,
    ));
    let mut quad_overlap_items = vec![
        RenderBatch::Canvas(0),
        RenderBatch::Quads {
            start: overlap_quad_idx,
            count: 1,
        },
        RenderBatch::Canvas(1),
    ];
    let q_packet = FramePacket {
        viewport_px: [512, 900],
        quads: &quads,
        canvases: &canvases,
        items: &quad_overlap_items,
        motion_slots: &motion_slots,
        motion_affine_animated: &motion_affine_animated,
        motion_affine_groups: &motion_affine_groups,
        ..FramePacket::default()
    };
    plan.rebuild(&q_packet);
    assert_eq!(
        plan.batches,
        vec![
            RenderBatch::CanvasBatch {
                order_start: 0,
                order_count: 1,
            },
            RenderBatch::Quads { start: 0, count: 1 },
            RenderBatch::CanvasBatch {
                order_start: 1,
                order_count: 1,
            },
        ]
    );

    quad_overlap_items.push(RenderBatch::Canvas(999));
    let oob_packet = FramePacket {
        viewport_px: [512, 900],
        quads: &quads,
        canvases: &canvases,
        items: &quad_overlap_items,
        motion_slots: &motion_slots,
        motion_affine_animated: &motion_affine_animated,
        motion_affine_groups: &motion_affine_groups,
        ..FramePacket::default()
    };
    plan.rebuild(&oob_packet);
    assert_eq!(plan.batches.last(), Some(&RenderBatch::Canvas(999)));
}

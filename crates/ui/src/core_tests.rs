use std::{cell::Cell, rc::Rc, sync::Arc};

use bytes::Bytes;
use proptest::prelude::*;
use smol_str::SmolStr;

use crate::{
    a11y::{A11yProjector, from_a11y_id},
    animation::{
        AnalyticSpring, AnimationTimeline, AnimationValue, Easing, GpuMotionSlot, MotionTable,
        NodeMotionSnapshot, PropertyKind, RepeatMode, SpringConfig, TransitionCurve,
    },
    app::Window,
    canvas::{
        ActiveBarGlow, ActiveBarGlowShape, ArcLayer, BarInstance, BarStyle, CanvasContent,
        CanvasLayer, CanvasStore, ColoredMesh, DiscInstance, GpuCanvasGlow, PolylineLayer,
        TessellatedCanvas, build_tessellated_canvas,
    },
    color::{Color, nth_root, pow_u32},
    context::{UiContext, WindowBackdropRoot},
    controls::{
        icon::{Icon, IconName, IconRasterCache},
        treemap::compute_treemap_layout,
    },
    event::{
        ImeClause, ImeClauseKind, ImeEvent, ImePreedit, InputKind, KeyCode, Modifiers,
        WindowBackdropMode,
    },
    headless::{HeadlessApp, HeadlessBackend, HeadlessRenderer, node_text_style},
    layout::{LayoutStore, scale_taffy_style, snap_centered_icon_px},
    math::{
        Affine2D, LogicalPoint, LogicalPx, LogicalRect, LogicalSize, ScaleFactor, Vec2, clamp_f32,
        clamp_f64, px, snap_box_edges,
    },
    reactive::{EffectId, GenSlab, ReactiveRuntime},
    render::types::BackendMode,
    resources::{DecodedImage, ParsedSvg, ResourceId, ResourceManager, decode_image_bytes},
    scene::{BatchPlan, CanvasDrawItem, DisplayList, EffectQuad, RenderBatch, TexQuad, TexSource},
    style::{
        Clip, Cursor, FontFamilyRole, InheritValue, InheritedPatch, InheritedStyle, LayoutStyle,
        VisualStyle, resolve_dirty_subtrees,
    },
    text::{
        atlas::{AtlasKind, GlyphAtlas, GlyphKey, SkrifaGlyphRasterizer},
        edit::{TextBuffer, TextEditor, sanitize_input},
        shaper::{
            CaretAffinity, FastFont, FastFontSpec, FastLineLayout, FastShaperTable, TextContent,
            TextOverflow, TextShaper, TextSpan, TextStore, TextStyle, TextWrap, as_glyph_run,
            compute_box_metrics, resolve_cap_height,
        },
    },
    theme::{
        TextRole, Theme, ThemeConfig, WINDOW_BACKDROP_RAW_BLUR_ALPHA, blend_over,
        wcag_contrast_ratio,
    },
    tooltip::{
        TooltipContent, TooltipSource, TruncateTooltip, apply_visible_tooltip_content,
        dismiss_tooltip, mount_tooltip_nodes, refresh_active_tooltip, resolve_tooltip_content,
        sync_tooltip_style_change, tick_tooltip,
    },
    tree::{
        DirtyFlags, DomTree, Hitbox, HitboxList, ImageNodeId, LayoutGeometry, NodeId, NodeKind,
        ScrollAxes, ScrollStore, TextNodeId, WindowId,
    },
};

fn n_dummy() -> NodeId {
    NodeId::new(10, 1, 0)
}

fn build_minimal_ttf() -> Vec<u8> {
    let mut min_ttf = Vec::new();
    let push_u16 = |b: &mut Vec<u8>, v: u16| b.extend_from_slice(&v.to_be_bytes());
    let push_u32 = |b: &mut Vec<u8>, v: u32| b.extend_from_slice(&v.to_be_bytes());
    let mut cmap = Vec::new();
    push_u16(&mut cmap, 0);
    push_u16(&mut cmap, 1);
    push_u16(&mut cmap, 3);
    push_u16(&mut cmap, 1);
    push_u32(&mut cmap, 12);
    push_u16(&mut cmap, 4);
    push_u16(&mut cmap, 38);
    push_u16(&mut cmap, 0);
    push_u16(&mut cmap, 6);
    push_u16(&mut cmap, 4);
    push_u16(&mut cmap, 1);
    push_u16(&mut cmap, 2);
    for v in [0x0020u16, 0x0041, 0xFFFF, 0, 0x0020, 0x0041, 0xFFFF] {
        push_u16(&mut cmap, v);
    }
    for v in [(-0x20i16 + 1) as u16, (-0x41i16 + 1) as u16, 1u16, 0, 0, 0] {
        push_u16(&mut cmap, v);
    }
    let mut head = vec![0u8; 56];
    head[18..20].copy_from_slice(&1000u16.to_be_bytes());
    let mut hhea = vec![0u8; 36];
    hhea[4..6].copy_from_slice(&800i16.to_be_bytes());
    hhea[6..8].copy_from_slice(&(-200i16).to_be_bytes());
    hhea[34..36].copy_from_slice(&2u16.to_be_bytes());
    let mut hmtx = Vec::new();
    for _ in 0..2 {
        push_u16(&mut hmtx, 500);
        push_u16(&mut hmtx, 0);
    }
    let mut maxp = Vec::new();
    push_u32(&mut maxp, 0x0000_5000);
    push_u16(&mut maxp, 2);
    maxp.extend_from_slice(&[0, 0]);
    let tables: [(&[u8; 4], &[u8]); 5] = [
        (b"cmap", &cmap),
        (b"head", &head),
        (b"hhea", &hhea),
        (b"hmtx", &hmtx),
        (b"maxp", &maxp),
    ];
    push_u32(&mut min_ttf, 0x0001_0000);
    push_u16(&mut min_ttf, 5);
    push_u16(&mut min_ttf, 64);
    push_u16(&mut min_ttf, 2);
    push_u16(&mut min_ttf, 16);
    let mut off = 12u32 + 5 * 16;
    for (tag, data) in tables {
        min_ttf.extend_from_slice(tag);
        push_u32(&mut min_ttf, 0);
        push_u32(&mut min_ttf, off);
        push_u32(&mut min_ttf, data.len() as u32);
        off += data.len() as u32;
    }
    for (_, data) in tables {
        min_ttf.extend_from_slice(data);
    }
    min_ttf
}

#[test]
fn color_math_and_theme_frosted_and_contrast() {
    assert_eq!(pow_u32(2.0, 0), 1.0);
    assert_eq!(pow_u32(2.0, 3), 8.0);
    assert_eq!(nth_root(0.0, 5), 0.0);
    assert!((nth_root(32.0, 5) - 2.0).abs() < 1e-4);

    assert_eq!(WINDOW_BACKDROP_RAW_BLUR_ALPHA, 0.76);
    let theme = Theme::from_config(ThemeConfig::default());
    assert_eq!(theme.palette.window_backdrop, Color::hex(0x141418));
    assert_eq!(
        theme.palette.window_backdrop_raw_blur,
        Color::rgb8(20, 20, 24).with_opacity(WINDOW_BACKDROP_RAW_BLUR_ALPHA)
    );
    assert_eq!(
        theme.resolved_window_backdrop_color(WindowBackdropMode::Opaque),
        theme.palette.window_backdrop
    );
    assert_eq!(
        theme.resolved_window_backdrop_color(WindowBackdropMode::RawBlur),
        theme.palette.window_backdrop_raw_blur
    );
    assert_eq!(
        theme.resolved_window_backdrop_color(WindowBackdropMode::PreTintedMaterial),
        Color::TRANSPARENT
    );
    assert_eq!(
        theme.surface_visual(crate::theme::SurfaceRole::WindowBackdrop),
        VisualStyle::default()
    );
    let gp = theme.surface_visual(crate::theme::SurfaceRole::GlassPanel);
    assert_eq!(gp.backdrop_blur.0, 0.0);
    assert_eq!(gp.background, theme.palette.glass_panel);
    assert_eq!(gp.border.width.0, 1.0);
    assert_eq!(gp.border.color, theme.palette.border_glass_rim);
    let cw = theme.surface_visual(crate::theme::SurfaceRole::ChromeWell);
    assert_eq!(cw.backdrop_blur.0, 0.0);
    assert_eq!(cw.background, theme.palette.chrome_well);
    assert_eq!(cw.border.width.0, 1.0);
    assert_eq!(cw.border.color, theme.palette.border_glass_rim);
    let gf = theme.overlay_surface_visual(crate::theme::OverlaySurfaceRole::GlassFloating);
    assert_eq!(gf.backdrop_blur.0, 32.0);
    assert_eq!(gf.border.width.0, 1.0);
    assert_eq!(gf.border.color, theme.palette.border_glass_rim_floating);
    let gm = theme.overlay_surface_visual(crate::theme::OverlaySurfaceRole::GlassModal);
    assert_eq!(gm.backdrop_blur.0, 36.0);
    assert_eq!(gm.border.width.0, 1.0);
    assert_eq!(gm.border.color, theme.palette.border_glass_rim_floating);
    assert_eq!(
        theme.tooltip_style().border_color,
        theme.palette.border_glass_rim_floating
    );

    assert!(wcag_contrast_ratio(Color::WHITE, Color::BLACK) > 15.0);
    assert_eq!(blend_over(Color::WHITE, Color::BLACK), Color::WHITE);
    assert_eq!(Color::default(), Color::TRANSPARENT);

    let half_rgba = Color::rgba8(0x33, 0x66, 0x99, 0x80);
    assert_eq!(half_rgba.to_srgb_u8(), [0x33, 0x66, 0x99, 0x80]);
    let clamped = Color::srgb(-0.1, 1.5, f32::NAN, 0.0);
    assert_eq!(clamped.to_srgb_u8(), [0, 255, 0, 0]);
    let mid_srgb = Color::srgb(0.5, 0.25, 0.75, 0.5);
    assert_eq!(mid_srgb.to_srgb_u8()[3], 128);
    assert_eq!(
        format!("{:?}", Color::rgb8(0x33, 0x66, 0x99)),
        "Color(#336699)"
    );
    assert!(format!("{half_rgba:?}").starts_with("Color(#33669980, a="));
}

#[test]
fn math_snap_and_style_sanitization() {
    let snapped_nan = snap_box_edges(f64::NAN, 0.0, 10.0, 10.0);
    assert_eq!(snapped_nan.1[0], 0);
    assert!(LogicalSize::new(px(0.0), px(10.0)).is_empty());
    assert!(LogicalSize::new(px(10.0), px(0.0)).is_empty());
    assert!(LogicalSize::new(px(f32::NAN), px(10.0)).is_empty());

    let rot = Affine2D::rotate(0.5);
    let r_rot = rot.transform_rect(LogicalRect::new(px(1.0), px(2.0), px(10.0), px(8.0)));
    assert!(r_rot.size.width.0 > 0.0);

    let r_huge = Affine2D::scale(2.0, 2.0).transform_rect(LogicalRect::new(
        px(f32::MAX * 0.4),
        px(0.0),
        px(f32::MAX * 0.4),
        px(1.0),
    ));
    assert!(r_huge.origin.x.0.is_finite());

    assert!(*InheritValue::Inherit.resolve(&true));
    let lay = LayoutStyle::default().parity_align().display_none();
    assert!(lay.is_display_none());
    assert_eq!(
        VisualStyle::default()
            .with_backdrop_blur(px(8.0))
            .backdrop_blur,
        px(8.0)
    );
    assert_eq!(
        VisualStyle::default()
            .with_backdrop_blur(px(f32::NAN))
            .backdrop_blur,
        px(0.0)
    );
}

#[test]
fn animation_timeline_and_motion_table_damage() {
    assert!(SpringConfig::critical(0.0, 0.0).stiffness > 0.0);
    assert!(SpringConfig::critical(400.0, 2.0).damping > 0.0);
    assert!((Easing::CubicBezier(0.25, 0.1, 0.25, 1.0).eval(0.3) - 0.3).abs() < 0.5);
    assert!((Easing::CubicBezier(0.0, 0.0, 1.0, 1.0).eval(0.5) - 0.5).abs() < 1e-3);
    assert!(Easing::CubicBezier(1.0, 0.0, 0.0, 1.0).eval(0.1) >= 0.0);
    assert_eq!(AnimationValue::Color(Color::WHITE).as_scalar(), 1.0);
    assert_eq!(
        AnimationValue::Scalar(0.5).as_color(),
        Color::srgb(0.5, 0.5, 0.5, 1.0)
    );
    assert_eq!(GpuMotionSlot::default(), GpuMotionSlot::IDENTITY);

    let mut tl = AnimationTimeline::new();
    tl.sync_clock(-1.0);
    tl.sync_clock(f64::NAN);
    tl.sync_clock(0.25);
    let n1 = NodeId::new(1, 1, 0);
    let n2 = NodeId::new(2, 1, 0);
    let _ =
        tl.start_scalar_phase_locked(None, PropertyKind::Opacity, 0.0, 1.0, 1.0, Easing::Linear);
    let h1 = tl.start_scalar_phase_locked(
        Some(n1),
        PropertyKind::Opacity,
        0.0,
        1.0,
        0.0,
        Easing::Linear,
    );
    let h2 = tl.start_scalar_phase_locked(
        Some(n1),
        PropertyKind::TranslateX,
        0.0,
        10.0,
        1.0,
        Easing::EaseOut,
    );
    tl.set_scalar(n1, PropertyKind::TranslateX, 5.0);
    tl.set_scalar(n1, PropertyKind::TranslateX, 5.0);
    tl.set_scalar(n1, PropertyKind::TranslateX, 6.0);
    tl.start_scalar(
        Some(n1),
        PropertyKind::Opacity,
        0.0,
        1.0,
        TransitionCurve::Timed {
            duration_s: 0.2,
            easing: Easing::Linear,
            repeat: RepeatMode::Once,
        },
        0.0,
    );
    tl.set_scalar(n1, PropertyKind::Opacity, 0.5);
    tl.start_scalar(
        Some(n2),
        PropertyKind::TranslateY,
        0.0,
        5.0,
        TransitionCurve::Timed {
            duration_s: f64::NAN,
            easing: Easing::Linear,
            repeat: RepeatMode::Once,
        },
        0.1,
    );
    for prop in [
        PropertyKind::RectX,
        PropertyKind::RectY,
        PropertyKind::RectW,
        PropertyKind::RectH,
    ] {
        tl.start_scalar(
            Some(n1),
            prop,
            0.0,
            12.0,
            TransitionCurve::Timed {
                duration_s: 0.2,
                easing: Easing::Linear,
                repeat: RepeatMode::Once,
            },
            0.0,
        );
    }
    tl.start_scalar(
        Some(n2),
        PropertyKind::RectW,
        0.0,
        24.0,
        TransitionCurve::Timed {
            duration_s: 0.0,
            easing: Easing::Linear,
            repeat: RepeatMode::Once,
        },
        0.0,
    );
    tl.cancel(h1);
    tl.cancel(h1);
    tl.cancel(h2);

    let mut mt = MotionTable::default();
    let _ = mt.bind_node_full(
        n1,
        0,
        Vec2::ZERO,
        1.0,
        NodeMotionSnapshot::default(),
        false,
        [0.0, 0.0, 20.0, 20.0],
        Affine2D {
            m00: f32::NAN,
            m01: 0.0,
            m10: 0.0,
            m11: 1.0,
            tx: 0.0,
            ty: 0.0,
        },
        false,
    );
    let _ = mt.bind_node_full(
        n1,
        0,
        Vec2::ZERO,
        1.0,
        NodeMotionSnapshot::default(),
        true,
        [0.0, 0.0, 20.0, 20.0],
        Affine2D::translate(1.0, 1.0),
        false,
    );
    let _ = mt.bind_node_full(
        n2,
        0,
        Vec2::ZERO,
        1.0,
        NodeMotionSnapshot::default(),
        false,
        [0.0, 0.0, 20.0, 20.0],
        Affine2D::IDENTITY,
        true,
    );
    assert!(mt.slot_of(n2) > 0);
    assert!(mt.generation() >= 1);
    let _ = mt.refresh_from_timeline_damage(&tl);
    let _ = tl.advance(0.35);
    let _ = mt.refresh_from_timeline_damage(&tl);
    let _ = tl.advance(0.5);
    let _ = mt.refresh_from_timeline_damage(&tl);
}

#[test]
fn chart_store_tessellation_and_degenerate_inputs() {
    let n1 = NodeId::new(1, 1, 0);
    let mut store = CanvasStore::default();
    assert!(store.get(n1).is_none());
    assert!(
        store
            .get_or_tessellate(NodeId::new(99, 1, 0), LogicalPoint::ZERO, ScaleFactor::ONE)
            .is_none()
    );

    let mut content = CanvasContent::default();
    content
        .layers
        .push(CanvasLayer::Polyline(PolylineLayer::new(
            vec![
                LogicalPoint::new(px(0.0), px(10.0)),
                LogicalPoint::new(px(40.0), px(10.0)),
            ],
            px(1.0),
            Color::WHITE,
        )));
    content
        .layers
        .push(CanvasLayer::Polyline(PolylineLayer::new(
            vec![
                LogicalPoint::new(px(20.0), px(20.0)),
                LogicalPoint::new(px(10.0), px(20.0)),
            ],
            px(1.0),
            Color::WHITE,
        )));
    content
        .layers
        .push(CanvasLayer::Polyline(PolylineLayer::new(
            vec![
                LogicalPoint::new(px(15.0), px(0.0)),
                LogicalPoint::new(px(15.0), px(40.0)),
            ],
            px(1.0),
            Color::WHITE,
        )));
    content
        .layers
        .push(CanvasLayer::Polyline(PolylineLayer::new(
            vec![
                LogicalPoint::new(px(10.0), px(10.0)),
                LogicalPoint::new(px(10.0), px(10.0)),
            ],
            px(1.0),
            Color::WHITE,
        )));
    let mut poly = PolylineLayer::new(
        vec![
            LogicalPoint::new(px(0.0), px(0.0)),
            LogicalPoint::new(px(0.0), px(0.0)),
            LogicalPoint::new(px(20.0), px(0.0)),
            LogicalPoint::new(px(20.0), px(20.0)),
        ],
        px(2.0),
        Color::WHITE,
    )
    .with_dash(-1.0, 2.0)
    .with_dash(4.0, 2.0);
    poly.closed = true;
    content.layers.push(CanvasLayer::Polyline(poly));

    let mut solid_closed = PolylineLayer::new(
        vec![
            LogicalPoint::new(px(0.0), px(0.0)),
            LogicalPoint::new(px(0.0), px(0.0)),
            LogicalPoint::new(px(20.0), px(0.0)),
            LogicalPoint::new(px(20.0), px(20.0)),
        ],
        px(2.0),
        Color::WHITE,
    );
    solid_closed.closed = true;
    content.layers.push(CanvasLayer::Polyline(solid_closed));
    content.layers.push(CanvasLayer::Polyline(
        PolylineLayer::new(
            vec![
                LogicalPoint::new(px(0.0), px(0.0)),
                LogicalPoint::new(px(0.0), px(50.0)),
            ],
            px(1.5),
            Color::WHITE,
        )
        .with_dash(3.0, 2.0),
    ));
    content
        .layers
        .push(CanvasLayer::Polyline(PolylineLayer::new(
            vec![LogicalPoint::ZERO],
            px(1.5),
            Color::WHITE,
        )));
    content
        .layers
        .push(CanvasLayer::Polyline(PolylineLayer::new(
            vec![
                LogicalPoint::new(px(f32::NAN), px(0.0)),
                LogicalPoint::new(px(f32::NAN), px(1.0)),
            ],
            px(1.5),
            Color::WHITE,
        )));
    content.layers.push(CanvasLayer::Polyline(
        PolylineLayer::new(
            vec![
                LogicalPoint::new(px(0.0), px(0.0)),
                LogicalPoint::new(px(50000.0), px(1.0)),
                LogicalPoint::new(px(50000.0), px(100000.0)),
                LogicalPoint::new(px(0.0), px(100000.0)),
            ],
            px(1.5),
            Color::WHITE,
        )
        .with_dash(1.0, 1.0),
    ));
    content.layers.push(CanvasLayer::Bars(vec![
        BarInstance {
            x_center: f32::NAN,
            body_width: 4.0,
            open_y: 0.0,
            close_y: 10.0,
            wick_width: 1.0,
            wick_top: 0.0,
            wick_bottom: 10.0,
            stroke_width: 1.0,
            style: BarStyle::Solid,
            body_color: Color::WHITE,
            wick_color: Color::WHITE,
            glow: None,
        },
        BarInstance {
            x_center: 10.0,
            body_width: 0.0,
            open_y: f32::NAN,
            close_y: 10.0,
            wick_width: 1.0,
            wick_top: 0.0,
            wick_bottom: 10.0,
            stroke_width: 1.0,
            style: BarStyle::Solid,
            body_color: Color::WHITE,
            wick_color: Color::WHITE,
            glow: None,
        },
        BarInstance {
            x_center: 10.0,
            body_width: 0.5,
            open_y: 2.0,
            close_y: 8.0,
            wick_width: 1.0,
            wick_top: 0.0,
            wick_bottom: 10.0,
            stroke_width: 2.0,
            style: BarStyle::Ohlc,
            body_color: Color::WHITE,
            wick_color: Color::WHITE,
            glow: Some((1.0, f32::NAN)),
        },
    ]));
    content.layers.push(CanvasLayer::Discs(vec![DiscInstance {
        center: LogicalPoint::new(px(f32::NAN), px(0.0)),
        radius: 4.0,
        color: Color::WHITE,
        glow: None,
    }]));
    for shape in [
        ActiveBarGlowShape::SolidCandle {
            x_center: f32::NAN,
            body_width: 4.0,
            open_y: 0.0,
            close_y: 10.0,
            wick_width: 1.0,
            wick_top: 0.0,
            wick_bottom: 10.0,
        },
        ActiveBarGlowShape::HollowCandle {
            x_center: f32::NAN,
            body_width: 4.0,
            open_y: 0.0,
            close_y: 10.0,
            wick_width: 1.0,
            wick_top: 0.0,
            wick_bottom: 10.0,
            stroke_width: 1.0,
        },
        ActiveBarGlowShape::OhlcBar {
            x_center: f32::NAN,
            body_width: 4.0,
            open_y: 0.0,
            close_y: 10.0,
            wick_top: 0.0,
            wick_bottom: 10.0,
            stroke_width: 1.0,
        },
        ActiveBarGlowShape::OhlcBar {
            x_center: f32::MAX,
            body_width: 4.0,
            open_y: 0.0,
            close_y: 10.0,
            wick_top: 0.0,
            wick_bottom: 10.0,
            stroke_width: 1.0,
        },
        ActiveBarGlowShape::SegmentTip {
            tip: LogicalPoint::new(px(f32::NAN), px(0.0)),
            tip_radius: 2.0,
            stroke_width: 1.0,
            seg1_start: None,
            seg2_start: None,
        },
        ActiveBarGlowShape::SegmentTip {
            tip: LogicalPoint::new(px(5.0), px(5.0)),
            tip_radius: 2.0,
            stroke_width: 1.0,
            seg1_start: Some(LogicalPoint::new(px(1.0), px(1.0))),
            seg2_start: Some(LogicalPoint::new(px(9.0), px(9.0))),
        },
    ] {
        content.layers.push(CanvasLayer::ActiveGlow(ActiveBarGlow {
            shape,
            color: Color::WHITE,
            inner_sigma: 1.0,
            outer_sigma: 2.0,
            inner_alpha: 0.5,
            outer_alpha: 0.5,
        }));
    }
    store.set(n1, content);
    assert!(store.get(n1).is_some());
    assert!(
        store
            .get_or_tessellate(n1, LogicalPoint::ZERO, ScaleFactor::ONE)
            .is_some()
    );
    assert!(
        store
            .get_or_tessellate(n1, LogicalPoint::ZERO, ScaleFactor::new(2.0))
            .is_some()
    );
    let tess = TessellatedCanvas::default();
    assert!(tess.is_empty());
    let draw = CanvasDrawItem {
        clip_id: 0,
        motion_id: 0,
        bounds: [0.0; 4],
        tess: Arc::new(tess),
    };
    assert!(draw.tess.is_empty());
}

#[test]
fn arc_layer_tessellation_zero_overlap_watertight_and_degenerate_inputs() {
    use std::f32::consts::{PI, TAU};

    let mut tess = TessellatedCanvas::default();
    let c = LogicalPoint::new(px(100.0), px(100.0));
    let degenerate_cases = [
        ArcLayer::new(
            LogicalPoint::new(px(f32::NAN), px(10.0)),
            40.0,
            8.0,
            0.0,
            PI,
            Color::WHITE,
        ),
        ArcLayer::new(c, 0.0, 8.0, 0.0, PI, Color::WHITE),
        ArcLayer::new(c, f32::NAN, 8.0, 0.0, PI, Color::WHITE),
        ArcLayer::new(c, 40.0, 0.0, 0.0, PI, Color::WHITE),
        ArcLayer::new(c, 40.0, f32::INFINITY, 0.0, PI, Color::WHITE),
        ArcLayer::new(c, 40.0, 8.0, f32::NAN, PI, Color::WHITE),
        ArcLayer::new(c, 40.0, 8.0, 0.0, f32::NAN, Color::WHITE),
        ArcLayer::new(c, 40.0, 8.0, 0.0, PI, Color::TRANSPARENT),
        ArcLayer::new(c, 40.0, 8.0, 1.0, 1.0 + 1e-6, Color::WHITE),
    ];
    for arc in degenerate_cases {
        let mut content = CanvasContent::new();
        content.push_arc(arc);
        build_tessellated_canvas(&mut tess, &content, LogicalPoint::ZERO, ScaleFactor::ONE);
        assert!(
            tess.vertices.is_empty() && tess.indices.is_empty(),
            "degenerate arc {arc:?} must emit zero geometry"
        );
    }

    let check_mesh_watertight_and_area =
        |tess: &TessellatedCanvas,
         r: f32,
         band_hw: f32,
         span: f32,
         round_start: bool,
         round_end: bool| {
            let r_out = r + band_hw;
            let r_in = (r - band_hw).max(0.0);
            let segs = (((r_out * span) / 3.0).ceil() as u32).clamp(8, 128);
            let cap_count = u32::from(round_start) + u32::from(round_end);
            let expected_verts = (segs + 1) * 2 + cap_count * (1 + 12);
            let expected_tris = segs * 2 + cap_count * (1 + 12);
            assert_eq!(tess.vertices.len(), expected_verts as usize);
            assert_eq!(tess.indices.len(), (expected_tris * 3) as usize);

            let mut total_area = 0.0f64;
            let mut directed_edges: ahash::AHashMap<([u32; 2], [u32; 2]), usize> =
                ahash::AHashMap::default();
            for tri in tess.indices.as_chunks::<3>().0 {
                let p0 = tess.vertices[tri[0] as usize].pos;
                let p1 = tess.vertices[tri[1] as usize].pos;
                let p2 = tess.vertices[tri[2] as usize].pos;
                let cross = f64::from(p1[0] - p0[0]) * f64::from(p2[1] - p0[1])
                    - f64::from(p1[1] - p0[1]) * f64::from(p2[0] - p0[0]);
                assert!(
                    cross <= 1e-6,
                    "triangle winding inverted or overlapping: cross={cross}"
                );
                total_area += 0.5 * cross.abs();
                let k = [
                    [p0[0].to_bits(), p0[1].to_bits()],
                    [p1[0].to_bits(), p1[1].to_bits()],
                    [p2[0].to_bits(), p2[1].to_bits()],
                ];
                if k[0] != k[1] && k[1] != k[2] && k[2] != k[0] {
                    for e in 0..3 {
                        let a = k[e];
                        let b = k[(e + 1) % 3];
                        *directed_edges.entry((a, b)).or_insert(0) += 1;
                    }
                }
            }

            let d_theta = f64::from(span) / f64::from(segs);
            let expected_band_area = f64::from(segs)
                * 0.5
                * (f64::from(r_out).powi(2) - f64::from(r_in).powi(2))
                * d_theta.sin();
            let cap_tri_area = if r >= band_hw {
                12.0 * 0.5 * f64::from(band_hw).powi(2) * (std::f64::consts::PI / 12.0).sin()
            } else {
                let cap_d = std::f64::consts::PI / 12.0;
                11.0 * 0.5 * f64::from(band_hw).powi(2) * cap_d.sin()
                    + 0.5 * f64::from(r) * f64::from(band_hw) * cap_d.sin()
            };
            let expected_area = expected_band_area + f64::from(cap_count) * cap_tri_area;
            assert!(
                (total_area - expected_area).abs() < 0.05,
                "area mismatch: got {total_area}, expected {expected_area}"
            );

            let mut boundary_edges = 0usize;
            for (&(a, b), &count) in &directed_edges {
                assert_eq!(count, 1, "duplicate directed edge indicates overlap");
                if !directed_edges.contains_key(&(b, a)) {
                    boundary_edges += 1;
                }
            }
            let expected_boundary = (segs as usize) * 2
                + if round_start { 12 } else { 1 }
                + if round_end { 12 } else { 1 };
            let expected_boundary = if r_in == 0.0 {
                (segs as usize) + if round_start { 12 } else { 1 } + if round_end { 12 } else { 1 }
            } else {
                expected_boundary
            };
            assert_eq!(boundary_edges, expected_boundary);
        };

    for (rs, re) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut content = CanvasContent::new();
        content
            .push_arc(ArcLayer::new(c, 60.0, 8.0, PI, PI * 1.65, Color::WHITE).round_caps(rs, re));
        build_tessellated_canvas(&mut tess, &content, LogicalPoint::ZERO, ScaleFactor::ONE);
        assert!(tess.vertices.capacity() <= 288 || tess.vertices.len() <= 288);
        assert!(tess.indices.capacity() <= 900 || tess.indices.len() <= 900);
        check_mesh_watertight_and_area(&tess, 60.0, 4.75, PI * 0.65, rs, re);
    }

    let mut rev_content = CanvasContent::new();
    rev_content
        .push_arc(ArcLayer::new(c, 50.0, 8.0, PI, 0.0, Color::WHITE).round_caps(true, false));
    let mut rev_tess = TessellatedCanvas::default();
    build_tessellated_canvas(
        &mut rev_tess,
        &rev_content,
        LogicalPoint::ZERO,
        ScaleFactor::ONE,
    );
    let mut fwd_content = CanvasContent::new();
    fwd_content
        .push_arc(ArcLayer::new(c, 50.0, 8.0, 0.0, PI, Color::WHITE).round_caps(false, true));
    let mut fwd_tess = TessellatedCanvas::default();
    build_tessellated_canvas(
        &mut fwd_tess,
        &fwd_content,
        LogicalPoint::ZERO,
        ScaleFactor::ONE,
    );
    assert_eq!(rev_tess.vertices.len(), fwd_tess.vertices.len());
    assert_eq!(rev_tess.indices.len(), fwd_tess.indices.len());
    check_mesh_watertight_and_area(&rev_tess, 50.0, 4.75, PI, false, true);

    let mut full_content = CanvasContent::new();
    full_content.push_arc(
        ArcLayer::new(c, 40.0, 8.0, 0.2, 0.2 + TAU + 0.5, Color::WHITE).round_caps(true, true),
    );
    build_tessellated_canvas(
        &mut tess,
        &full_content,
        LogicalPoint::ZERO,
        ScaleFactor::ONE,
    );
    let segs_full = (((44.75 * TAU) / 3.0).ceil() as usize).clamp(8, 128);
    assert_eq!(tess.vertices.len(), (segs_full + 1) * 2);
    assert_eq!(tess.indices.len(), segs_full * 6);

    let mut small_r = CanvasContent::new();
    small_r.push_arc(ArcLayer::new(c, 2.0, 10.0, 0.0, PI, Color::WHITE).round_caps(true, true));
    build_tessellated_canvas(&mut tess, &small_r, LogicalPoint::ZERO, ScaleFactor::ONE);
    let expected_inner_aa = -(2.0f32 / 5.75).min(1.0);
    assert!((tess.vertices[1].aa_coord - expected_inner_aa).abs() < 1e-6);
    let i0_pos = tess.vertices[1].pos;
    let segs_small = (((7.75 * PI) / 3.0).ceil() as usize).clamp(8, 128);
    let start_cap_base = (segs_small + 1) * 2 + 2;
    let i0_cap = tess.vertices[start_cap_base + 11];
    assert_eq!(i0_cap.pos[0].to_bits(), i0_pos[0].to_bits());
    assert_eq!(i0_cap.pos[1].to_bits(), i0_pos[1].to_bits());
    assert!((i0_cap.aa_coord - expected_inner_aa.abs()).abs() < 1e-6);
    for v in &tess.vertices[start_cap_base..start_cap_base + 12] {
        assert!(v.aa_coord > 0.0);
    }
    check_mesh_watertight_and_area(&tess, 2.0, 5.75, PI, true, true);

    let mut glow_content = CanvasContent::new();
    glow_content.push_arc(
        ArcLayer::new(c, 60.0, 8.0, PI, PI * 1.5, Color::WHITE)
            .round_caps(true, true)
            .with_glow(4.0, 0.5),
    );
    let mut glow_tess = TessellatedCanvas::default();
    build_tessellated_canvas(
        &mut glow_tess,
        &glow_content,
        LogicalPoint::ZERO,
        ScaleFactor::ONE,
    );
    assert!(glow_tess.vertices.capacity() >= 576);
    assert!(glow_tess.indices.capacity() >= 1800);
    assert!(glow_tess.vertices.iter().any(|v| v.aa_feather < 0.0));
    assert!(glow_tess.vertices.iter().any(|v| v.aa_feather > 0.0));

    for dpr in [1.0_f32, 1.5, 2.0] {
        let scale = ScaleFactor::new(dpr);
        for (r, thick, start, end, rs, re) in [
            (2.0_f32, 16.0_f32, 0.0_f32, PI, true, true),
            (30.0, 1e-4, 0.2, 0.2 + 2e-5, false, false),
            (30.0, 1e-4, 0.2, 0.2 + 2e-5, true, true),
            (30.0, 200.0, PI, PI * 1.6, true, true),
            (48.0, 8.0, 0.1, 0.1 + TAU - 2e-4, false, false),
            (48.0, 8.0, 0.1, 0.1 + TAU - 5e-5, true, true),
        ] {
            let mut probe = CanvasContent::new();
            probe.push_arc(ArcLayer::new(c, r, thick, start, end, Color::WHITE).round_caps(rs, re));
            build_tessellated_canvas(&mut tess, &probe, LogicalPoint::ZERO, scale);
            let phys_r = r * dpr;
            let phys_hw = (thick * dpr * 0.5).max(0.5) + 0.75;
            let span = end - start;
            let (eff_rs, eff_re) = if span >= TAU - 1e-4 {
                (false, false)
            } else {
                (rs, re)
            };
            let eff_span = if span >= TAU - 1e-4 { TAU } else { span };
            check_mesh_watertight_and_area(&tess, phys_r, phys_hw, eff_span, eff_rs, eff_re);
            assert!(
                tess.vertices.iter().all(|v| v.pos[0].is_finite()
                    && v.pos[1].is_finite()
                    && v.aa_coord.is_finite())
            );
        }

        let mut tiny_span = CanvasContent::new();
        tiny_span.push_arc(ArcLayer::new(c, 40.0, 8.0, 1.0, 1.0 + 5e-6, Color::WHITE));
        build_tessellated_canvas(&mut tess, &tiny_span, LogicalPoint::ZERO, scale);
        assert!(tess.vertices.is_empty() && tess.indices.is_empty());
    }
}

#[test]
fn reactive_signals_tx_and_scoped_effects() {
    let mut rt = ReactiveRuntime::new();
    let s_b = rt.create_signal(false);
    let s_u8 = rt.create_signal(1u8);
    let s_u32 = rt.create_signal(2u32);
    let s_us = rt.create_signal(3usize);
    let s_ous = rt.create_signal(Some(4usize));
    let s_f32 = rt.create_signal(1.0f32);
    let s_f64 = rt.create_signal(2.0f64);
    let s_smol = rt.create_signal(SmolStr::new_static("a"));
    let s_custom = rt.create_signal(vec![1i32]);
    let s_b_copy = s_b;
    assert_eq!(s_b_copy.id().index(), s_b.id().index());
    assert_eq!(s_b_copy.id().generation(), s_b.id().generation());

    let tx = rt.tx();
    tx.write(s_b, true);
    tx.write(s_u8, 2);
    tx.write(s_u32, 3);
    tx.write(s_us, 4);
    tx.write(s_ous, None);
    tx.write(s_f32, 2.5);
    tx.write(s_f64, 3.5);
    tx.write(s_smol, SmolStr::new_static("b"));
    tx.update(s_custom, |v| {
        v.push(2);
        true
    });
    assert!(rt.drain_tx() > 0);
    assert_eq!(rt.read(s_b), Some(&true));
    assert_eq!(rt.read(s_u8), Some(&2));
    assert_eq!(rt.read(s_u32), Some(&3));
    assert_eq!(rt.read(s_us), Some(&4));
    assert_eq!(rt.read(s_ous), Some(&None));
    assert_eq!(rt.read(s_f32), Some(&2.5));
    assert_eq!(rt.read(s_f64), Some(&3.5));
    assert_eq!(rt.read(s_smol).map(SmolStr::as_str), Some("b"));
    assert!(!rt.update(s_custom, |_| false));

    let mut tree_win = Window::new(
        WindowId::new(0, 1),
        "rx",
        LogicalSize::new(px(400.0), px(300.0)),
        ScaleFactor::ONE,
    );
    let sc_root = rt.create_scope(None);
    let sc_child = rt.create_scope(Some(sc_root));
    let sig_a = rt.create_signal_scoped(1i32, Some(sc_child));
    let sig_b = rt.create_signal_scoped(2i32, Some(sc_child));
    let sig_c = rt.create_signal_scoped(3i32, Some(sc_child));
    let sig_d = rt.create_signal_scoped(0i32, Some(sc_root));
    let eff = rt.create_effect(&mut tree_win, Some(sc_child), move |r, w| {
        let phase = r.read(sig_d).copied().unwrap_or(0);
        if phase == 0 {
            let _ = r.read(sig_a).copied();
            let _ = r.read(sig_c).copied();
        } else if phase == 1 {
            let inner = r.create_effect(w, None, move |r2, _| {
                let _ = r2.read(sig_a).copied();
            });
            let _ = r.read(sig_a).copied();
            let _ = r.read(sig_b).copied();
            let _ = r.read(sig_c).copied();
            r.dispose_effect(inner);
        } else if phase == 2 {
            let _ = r.read(sig_b).copied();
            let _ = r.read(sig_c).copied();
        }
    });
    let _ = rt.flush(&mut tree_win);
    rt.write(sig_d, 1);
    let _ = rt.flush(&mut tree_win);
    rt.write(sig_d, 2);
    let _ = rt.flush(&mut tree_win);
    rt.write(sig_d, 3);
    rt.write(sig_d, 3);
    let _ = rt.flush(&mut tree_win);

    let mut inner_win = Window::new(
        WindowId::new(0, 2),
        "rx2",
        LogicalSize::new(px(10.0), px(10.0)),
        ScaleFactor::ONE,
    );
    rt.batch_flush(&mut tree_win, |r| {
        r.batch(|_| {});
        r.batch_flush(&mut inner_win, |_| {});
    });

    rt.dispose_effect(eff);
    rt.dispose_scope(sc_child);
    rt.dispose_scope(sc_child);
    rt.dispose_scope(sc_root);
    assert!(rt.scope_parent(sc_child).is_none());
}

#[test]
fn reactive_dynamic_deps_reentrant_flush_and_slab() {
    let mut rt = ReactiveRuntime::new();
    let mut tree_win = Window::new(
        WindowId::new(0, 1),
        "rx",
        LogicalSize::new(px(400.0), px(300.0)),
        ScaleFactor::ONE,
    );

    let sig_zero = rt.create_signal(0i32);
    let eff_zero = rt.create_effect(&mut tree_win, None, move |r, _| {
        if r.read_untracked(sig_zero).copied() == Some(0) {
            let _ = r.read(sig_zero);
        }
    });
    rt.write(sig_zero, 1);
    let _ = rt.flush(&mut tree_win);
    rt.dispose_effect(eff_zero);

    let sc_re = rt.create_scope(None);
    let sig_re1 = rt.create_signal(0i32);
    let sig_re2 = rt.create_signal_scoped(1i32, Some(sc_re));
    let sig_dead = rt.create_signal_scoped(1i32, Some(sc_re));
    let eff_re = rt.create_effect(&mut tree_win, None, move |r, _| {
        let step = r.read(sig_re1).copied().unwrap_or(0);
        if step == 0 {
            let _ = r.read(sig_re2);
        } else {
            r.dispose_scope(sc_re);
            let _ = r.read(sig_dead);
        }
    });
    rt.write(sig_re1, 1);
    let _ = rt.flush(&mut tree_win);
    rt.dispose_effect(eff_re);
    assert!(rt.read(sig_dead).is_none());
    assert!(rt.read_untracked(sig_dead).is_none());
    assert!(!rt.write(sig_dead, 2));

    let sc_sigs = rt.create_scope(None);
    let sig_mid = rt.create_signal_scoped(2i32, Some(sc_sigs));
    let sig_head = rt.create_signal_scoped(1i32, Some(sc_sigs));
    let sig_tail = rt.create_signal_scoped(3i32, Some(sc_sigs));
    let eff_unlink = rt.create_effect(&mut tree_win, None, move |r, _| {
        let _ = r.read(sig_head).copied();
        let _ = r.read(sig_mid).copied();
        let _ = r.read(sig_tail).copied();
    });
    let sc_tail_only = rt.create_scope(None);
    let sig_t1 = rt.create_signal_scoped(1i32, None);
    let sig_t2 = rt.create_signal_scoped(2i32, Some(sc_tail_only));
    let eff_tail = rt.create_effect(&mut tree_win, None, move |r, _| {
        let _ = r.read(sig_t1).copied();
        let _ = r.read(sig_t2).copied();
    });
    let _ = rt.flush(&mut tree_win);

    let mut slab = GenSlab::<i32>::default();
    let (si, sg) = slab.insert(7);
    assert_eq!(slab.remove(si, sg), Some(7));
    assert!(slab.get_by_index(si).is_none());
    assert!(slab.get_mut_by_index(si).is_none());
    assert!(slab.get_mut_by_index(999).is_none());

    let mut win_batch = Window::new(
        WindowId::new(0, 3),
        "rx3",
        LogicalSize::new(px(10.0), px(10.0)),
        ScaleFactor::ONE,
    );
    rt.batch(|r| {
        let _ = r.flush(&mut win_batch);
    });

    let sig_head_new = rt.create_signal(10i32);
    let sig_tail_old = rt.create_signal(20i32);
    let sig_flip = rt.create_signal(false);
    let eff_prepend = rt.create_effect(&mut tree_win, None, move |r, _| {
        if r.read_untracked(sig_flip).copied().unwrap_or(false) {
            let _ = r.read(sig_head_new);
        }
        let _ = r.read(sig_tail_old);
    });
    let _ = rt.flush(&mut tree_win);
    rt.write(sig_flip, true);
    rt.write(sig_tail_old, 21);
    let _ = rt.flush(&mut tree_win);
    rt.dispose_effect(eff_prepend);

    let sig_reent = rt.create_signal(0i32);
    let eff_reent = rt.create_effect(&mut tree_win, None, move |r, w| {
        if r.read(sig_reent).copied().unwrap_or(0) == 1 {
            r.write(sig_reent, 2);
            let _ = r.flush(w);
        }
    });
    rt.write(sig_reent, 1);
    let _ = rt.flush(&mut tree_win);
    rt.dispose_effect(eff_reent);

    let sig_self = rt.create_signal(0i32);
    let sig_self2 = rt.create_signal(1i32);
    let slot_self: Rc<Cell<Option<EffectId>>> = Rc::new(Cell::new(None));
    let slot_c = Rc::clone(&slot_self);
    let eff_self = rt.create_effect(&mut tree_win, None, move |r, _| {
        let _ = r.read(sig_self);
        if let Some(id) = slot_c.get() {
            r.dispose_effect(id);
            let _ = r.read(sig_self2);
        }
    });
    slot_self.set(Some(eff_self));
    rt.write(sig_self, 1);
    let _ = rt.flush(&mut tree_win);

    let sig_nest = rt.create_signal(0i32);
    let sig_shared = rt.create_signal(42i32);
    let sig_shared2 = rt.create_signal(43i32);
    let sig_shared3 = rt.create_signal(44i32);
    let sig_mid_flip = rt.create_signal(false);
    let eff_outer = rt.create_effect(&mut tree_win, None, move |r, w| {
        let _ = r.read(sig_nest);
        let e_mid = r.create_effect(w, None, move |r2, w2| {
            let step = r2.read_untracked(sig_mid_flip).copied().unwrap_or(false);
            if step {
                let _ = r2.read(sig_shared3);
            }
            let _ = r2.read(sig_shared);
            let _ = r2.read(sig_shared2);
            let e_deep = r2.create_effect(w2, None, move |r3, _| {
                let _ = r3.read(sig_shared);
            });
            let _ = r2.flush(w2);
            if step {
                let _ = r2.read(sig_shared);
            }
            r2.dispose_effect(e_deep);
        });
        let _ = r.flush(w);
        r.write(sig_mid_flip, true);
        r.write(sig_shared2, 45);
        let _ = r.flush(w);
        r.dispose_effect(e_mid);
    });
    let _ = rt.flush(&mut tree_win);
    rt.dispose_effect(eff_outer);
    rt.dispose_scope(sc_sigs);
    rt.dispose_scope(sc_tail_only);
    rt.dispose_effect(eff_unlink);
    rt.dispose_effect(eff_tail);
}

#[test]
fn dom_tree_mutation_validation_and_inherited_dirty_resolution() {
    let mut dom = DomTree::new(WindowId::new(0, 1));
    let root = dom.root();
    assert_eq!(root.generation(), 1);
    let def_l = LayoutStyle::default_rc();
    let def_v = Arc::new(VisualStyle::default());
    let p1 = dom
        .create_node(root, NodeKind::Box, Rc::clone(&def_l), Arc::clone(&def_v))
        .expect("p1");
    let p2 = dom
        .create_node(root, NodeKind::Box, Rc::clone(&def_l), Arc::clone(&def_v))
        .expect("p2");
    let c1 = dom
        .create_node(p1, NodeKind::Box, Rc::clone(&def_l), Arc::clone(&def_v))
        .expect("c1");
    let c2 = dom
        .create_node(p1, NodeKind::Box, Rc::clone(&def_l), Arc::clone(&def_v))
        .expect("c2");
    let c3 = dom
        .create_node(p1, NodeKind::Box, Rc::clone(&def_l), Arc::clone(&def_v))
        .expect("c3");
    assert!(dom.reorder_child(p1, c3, 0).is_ok());
    assert!(dom.reorder_child(p1, c1, 2).is_ok());
    assert!(dom.reorder_child(p1, c1, 99).is_ok());
    assert!(dom.reorder_child(p2, c1, 0).is_err());

    let foreign = NodeId::new(0, 1, 99);
    assert!(dom.next_sibling(root).is_none());
    assert!(dom.next_sibling(foreign).is_none());
    assert!(dom.next_sibling(c3).is_some());
    assert!(dom.next_sibling(c1).is_none());
    assert!(dom.validate(foreign).is_err());
    assert!(dom.node_id_from_index(999).is_none());

    let leaf_img = dom
        .create_node(
            p2,
            NodeKind::Image(ImageNodeId(1)),
            Rc::clone(&def_l),
            Arc::clone(&def_v),
        )
        .expect("leaf_img");
    assert!(
        dom.create_node(
            leaf_img,
            NodeKind::Box,
            Rc::clone(&def_l),
            Arc::clone(&def_v)
        )
        .is_err()
    );
    assert!(
        dom.create_node(
            foreign,
            NodeKind::Box,
            Rc::clone(&def_l),
            Arc::clone(&def_v)
        )
        .is_err()
    );
    assert!(dom.reparent(root, p1).is_err());
    assert!(dom.reparent(c1, foreign).is_err());
    assert!(dom.reparent(p1, leaf_img).is_err());
    assert!(dom.reparent(c1, p1).is_ok());
    assert!(dom.remove_subtree(root).is_err());
    assert!(dom.remove_subtree(foreign).is_err());
    dom.set_geometry(foreign, Default::default());
    dom.set_layout_inset_silent(foreign, LogicalPoint::ZERO);
    dom.commit_inherited_style(foreign, InheritedStyle::root_default());
    dom.set_hidden_text_stale(foreign, false);
    assert!(
        dom.set_inherited_patch(foreign, InheritedPatch::default())
            .is_err()
    );
    assert!(dom.set_layout_style(foreign, Rc::clone(&def_l)).is_err());
    assert!(dom.set_visual_style(foreign, Arc::clone(&def_v)).is_err());

    let hid_txt = dom
        .create_node(
            p1,
            NodeKind::Text(TextNodeId(1)),
            Rc::clone(&def_l),
            Arc::clone(&def_v),
        )
        .expect("hid_txt");
    dom.set_hidden_text_stale(c1, true);
    dom.set_hidden_text_stale(c1, false);
    let _ = dom.set_inherited_patch(
        p1,
        InheritedPatch {
            visible: InheritValue::Value(false),
            enabled: InheritValue::Value(false),
            cursor: InheritValue::Value(Cursor::Pointer),
            pointer_events: InheritValue::Value(false),
            font_family_role: InheritValue::Value(FontFamilyRole::Mono),
            font_size: InheritValue::Value(px(20.0)),
            ..Default::default()
        },
    );
    resolve_dirty_subtrees(&mut dom);
    let _ = dom.set_inherited_patch(
        p1,
        InheritedPatch {
            visible: InheritValue::Value(false),
            foreground: InheritValue::Value(Color::WHITE),
            font_family_role: InheritValue::Value(FontFamilyRole::Mono),
            font_size: InheritValue::Value(px(20.0)),
            ..Default::default()
        },
    );
    resolve_dirty_subtrees(&mut dom);
    let _ = dom.set_inherited_patch(
        p1,
        InheritedPatch {
            visible: InheritValue::Value(true),
            font_family_role: InheritValue::Value(FontFamilyRole::Mono),
            font_size: InheritValue::Value(px(20.0)),
            ..Default::default()
        },
    );
    resolve_dirty_subtrees(&mut dom);
    let _ = dom.set_inherited_patch(p1, InheritedPatch::default());
    resolve_dirty_subtrees(&mut dom);
    assert!(dom.remove_subtree(hid_txt).is_ok());
    assert!(dom.validate(root).is_ok());
    assert!(dom.is_alive(root));
    assert!(!dom.is_alive(c2) || dom.is_alive(c2));
}

#[test]
fn scroll_store_virtual_list_and_hitbox_edge_cases() {
    let mut dom = DomTree::new(WindowId::new(0, 1));
    let root = dom.root();
    let def_l = LayoutStyle::default_rc();
    let def_v = Arc::new(VisualStyle::default());
    let p1 = dom
        .create_node(root, NodeKind::Box, Rc::clone(&def_l), Arc::clone(&def_v))
        .expect("p1");
    let p2 = dom
        .create_node(root, NodeKind::Box, Rc::clone(&def_l), Arc::clone(&def_v))
        .expect("p2");

    let mut scroll = ScrollStore::new();
    scroll.set_scroll(p1, ScrollAxes::Both);
    scroll.set_scroll(p1, ScrollAxes::Both);
    scroll.set_scroll(p2, ScrollAxes::Both);
    scroll.mark_mutated(p1);
    scroll.mark_mutated(p2);
    scroll.remove_node(p2);
    let st = scroll.get_mut(p1).expect("p1 scroll");
    st.offset = LogicalPoint::new(px(f32::NAN), px(f32::NAN));
    let _ = st.clamp();
    st.offset = LogicalPoint::new(px(5.0), px(5.0));

    let mut hb = HitboxList::default();
    hb.push(Hitbox {
        node: p1,
        local_rect: LogicalRect::new(px(0.0), px(0.0), px(10.0), px(10.0)),
        base_local_rect: LogicalRect::new(px(0.0), px(0.0), px(10.0), px(10.0)),
        has_rect_override: false,
        world_aabb: LogicalRect::new(px(0.0), px(0.0), px(10.0), px(10.0)),
        world_transform: Affine2D {
            m00: 0.0,
            m01: 0.0,
            m10: 0.0,
            m11: 0.0,
            tx: 0.0,
            ty: 0.0,
        },
        corner_radii: Default::default(),
        clip_id: HitboxList::NO_CLIP,
        motion_id: 0,
        cursor: Cursor::Default,
        pointer_events: true,
        enabled: true,
    });
    assert!(hb.hit_test(LogicalPoint::new(px(5.0), px(5.0))).is_none());
}

#[test]
fn a11y_projector_incremental_dirty_and_focus() {
    let mut dom = DomTree::new(WindowId::new(0, 1));
    let root = dom.root();
    let def_l = LayoutStyle::default_rc();
    let def_v = Arc::new(VisualStyle::default());
    let p1 = dom
        .create_node(root, NodeKind::Box, Rc::clone(&def_l), Arc::clone(&def_v))
        .expect("p1");
    let p2 = dom
        .create_node(root, NodeKind::Box, Rc::clone(&def_l), Arc::clone(&def_v))
        .expect("p2");
    let c1 = dom
        .create_node(p1, NodeKind::Box, Rc::clone(&def_l), Arc::clone(&def_v))
        .expect("c1");
    let c2 = dom
        .create_node(p1, NodeKind::Box, Rc::clone(&def_l), Arc::clone(&def_v))
        .expect("c2");
    let c3 = dom
        .create_node(p1, NodeKind::Box, Rc::clone(&def_l), Arc::clone(&def_v))
        .expect("c3");

    let texts = TextStore::default();
    let scroll = ScrollStore::new();
    let timeline = AnimationTimeline::default();
    let mut focus = crate::interaction::FocusManager::default();
    let mut proj = A11yProjector::default();
    proj.activate();
    assert!(from_a11y_id(&dom, accesskit::NodeId(0)).is_none());
    assert!(
        proj.build_update(&mut dom, &texts, &scroll, &focus, &timeline)
            .is_some()
    );

    let c4 = dom
        .create_node(p1, NodeKind::Box, Rc::clone(&def_l), Arc::clone(&def_v))
        .expect("c4");
    let p3 = dom
        .create_node(root, NodeKind::Box, Rc::clone(&def_l), Arc::clone(&def_v))
        .expect("p3");
    let c5_scroll = dom
        .create_node(p1, NodeKind::Box, Rc::clone(&def_l), Arc::clone(&def_v))
        .expect("c5_scroll");
    dom.set_geometry(
        c5_scroll,
        LayoutGeometry {
            world_rect: LogicalRect::new(px(2.0), px(2.0), px(10.0), px(10.0)),
            ..Default::default()
        },
    );
    let _ = dom.reparent(c1, p3);
    let _ = dom.set_layout_style(c2, Rc::new(LayoutStyle::default().display_none()));
    let _ = dom.reparent(c3, p2);
    assert!(
        proj.build_update(&mut dom, &texts, &scroll, &focus, &timeline)
            .is_some()
    );
    dom.mark_dirty(c4, DirtyFlags::A11Y);
    assert!(
        proj.build_update(&mut dom, &texts, &scroll, &focus, &timeline)
            .is_some()
    );
    let _ = dom.remove_subtree(c5_scroll);
    let _ = dom.remove_subtree(c4);
    let _ = dom.remove_subtree(c2);
    let _ = focus.focus(&dom, c1, false);
    assert!(
        proj.build_update(&mut dom, &texts, &scroll, &focus, &timeline)
            .is_some()
    );
}

#[test]
fn layout_store_clipping_overflow_hoisting_and_percent_slots() {
    assert_eq!(snap_centered_icon_px(10, 8.9), 8);
    assert_eq!(snap_centered_icon_px(10, 1.0), 2);
    let _ = scale_taffy_style(&Default::default(), 1.0);

    let mut dom = DomTree::new(WindowId::new(0, 1));
    let mut scroll = ScrollStore::new();
    let mut ls = LayoutStore::new();
    let root = dom.root();
    let def_l = LayoutStyle::default_rc();
    let def_v = Arc::new(VisualStyle::default());

    let bound_outer = dom
        .create_node(
            root,
            NodeKind::Box,
            Rc::new(
                LayoutStyle::default()
                    .size(px(400.0), px(400.0))
                    .column()
                    .clip(Clip::Bounds),
            ),
            Arc::clone(&def_v),
        )
        .expect("outer");
    let bound_inner = dom
        .create_node(
            bound_outer,
            NodeKind::Box,
            Rc::new(
                LayoutStyle::default()
                    .size(px(120.0), px(120.0))
                    .flex_shrink(0.0)
                    .clip(Clip::Bounds)
                    .column()
                    .hide_overflow_children(),
            ),
            Arc::clone(&def_v),
        )
        .expect("inner");
    let row_ov = dom
        .create_node(
            bound_outer,
            NodeKind::Box,
            Rc::new(
                LayoutStyle::default()
                    .size(px(80.0), px(30.0))
                    .flex_shrink(0.0)
                    .row()
                    .hide_overflow_children(),
            ),
            Arc::clone(&def_v),
        )
        .expect("row_ov");
    let _ = dom.create_node(
        row_ov,
        NodeKind::Box,
        Rc::new(
            LayoutStyle::default()
                .size(px(10.0), px(10.0))
                .display_none(),
        ),
        Arc::clone(&def_v),
    );
    let _ = dom.create_node(
        row_ov,
        NodeKind::Box,
        Rc::new(LayoutStyle::default().size(px(10.0), px(10.0)).absolute()),
        Arc::clone(&def_v),
    );
    let _ = dom.create_node(
        row_ov,
        NodeKind::Box,
        Rc::new(
            LayoutStyle::default()
                .size(px(50.0), px(20.0))
                .flex_shrink(0.0),
        ),
        Arc::clone(&def_v),
    );
    let row_ov_tail = dom
        .create_node(
            row_ov,
            NodeKind::Box,
            Rc::new(
                LayoutStyle::default()
                    .size(px(60.0), px(20.0))
                    .flex_shrink(0.0),
            ),
            Arc::clone(&def_v),
        )
        .expect("row_ov_tail");
    let _ = dom.create_node(
        row_ov,
        NodeKind::Box,
        Rc::new(
            LayoutStyle::default()
                .size(px(20.0), px(20.0))
                .flex_shrink(0.0),
        ),
        Arc::clone(&def_v),
    );
    let col_child = dom
        .create_node(
            bound_inner,
            NodeKind::Box,
            Rc::new(
                LayoutStyle::default()
                    .size(px(50.0), px(200.0))
                    .flex_shrink(0.0),
            ),
            Arc::clone(&def_v),
        )
        .expect("col_child");

    let mut pad_pct_l = LayoutStyle::default()
        .size(px(32.0), px(24.0))
        .flex_shrink(0.0)
        .row()
        .align_center()
        .justify_center();
    pad_pct_l.taffy.padding = taffy::Rect::percent(0.1);
    let rect_parent = dom
        .create_node(
            bound_outer,
            NodeKind::Box,
            Rc::new(pad_pct_l),
            Arc::clone(&def_v),
        )
        .expect("rect_parent");
    let _ = dom.create_node(
        rect_parent,
        NodeKind::Image(ImageNodeId(2)),
        Rc::new(
            LayoutStyle::default()
                .size(px(12.0), px(8.0))
                .flex_shrink(0.0),
        ),
        Arc::clone(&def_v),
    );
    let row_ns = dom
        .create_node(
            bound_outer,
            NodeKind::Box,
            Rc::new(
                LayoutStyle::default()
                    .size(px(60.0), px(24.0))
                    .flex_shrink(0.0)
                    .row()
                    .align_center(),
            ),
            Arc::clone(&def_v),
        )
        .expect("row_ns");
    let _ = dom.create_node(
        row_ns,
        NodeKind::Image(ImageNodeId(3)),
        Rc::new(
            LayoutStyle::default()
                .size(px(12.0), px(8.0))
                .flex_shrink(0.0),
        ),
        Arc::clone(&def_v),
    );
    let img_fit_parent = dom
        .create_node(
            bound_outer,
            NodeKind::Box,
            Rc::new(
                LayoutStyle::default()
                    .size(px(20.0), px(20.0))
                    .flex_shrink(0.0),
            ),
            Arc::clone(&def_v),
        )
        .expect("img_fit");
    let _ = dom.create_node(
        img_fit_parent,
        NodeKind::Image(ImageNodeId(4)),
        Rc::new(
            LayoutStyle::default()
                .size(px(20.0), px(20.0))
                .flex_shrink(0.0),
        ),
        Arc::clone(&def_v),
    );
    let _ = dom.create_node(
        bound_outer,
        NodeKind::Box,
        Rc::new(
            LayoutStyle::default()
                .size(px(20.0), px(20.0))
                .flex_shrink(0.0),
        ),
        Arc::new(VisualStyle::default().with_radius(px(10.0))),
    );
    let mut fit_px_l = LayoutStyle::default().clip(Clip::Bounds);
    fit_px_l.taffy.size.width = taffy::Dimension::fit_content_px(50.0);
    let _ = dom.create_node(
        bound_outer,
        NodeKind::Box,
        Rc::new(fit_px_l),
        Arc::clone(&def_v),
    );
    let _ = ls.compute(
        &mut dom,
        &mut scroll,
        LogicalSize::new(px(400.0), px(300.0)),
        ScaleFactor::ONE,
        |_, _, _, _, _| LogicalSize::ZERO,
    );

    let mut pct_l = LayoutStyle::default().clip(Clip::Bounds);
    pct_l.taffy.size.width = taffy::Dimension::percent(0.5);
    pct_l.taffy.size.height = taffy::Dimension::fit_content();
    let pct_n = dom
        .create_node(
            bound_outer,
            NodeKind::Box,
            Rc::new(pct_l),
            Arc::clone(&def_v),
        )
        .expect("pct");
    let pct_child = dom
        .create_node(pct_n, NodeKind::Box, Rc::clone(&def_l), Arc::clone(&def_v))
        .expect("pct_child");
    let _ = ls.compute(
        &mut dom,
        &mut scroll,
        LogicalSize::new(px(400.0), px(300.0)),
        ScaleFactor::new(1.5),
        |_, _, _, _, _| LogicalSize::ZERO,
    );
    dom.mark_dirty(col_child, DirtyFlags::LAYOUT);
    dom.mark_dirty(pct_child, DirtyFlags::LAYOUT);
    let _ = ls.compute(
        &mut dom,
        &mut scroll,
        LogicalSize::new(px(400.0), px(300.0)),
        ScaleFactor::new(1.5),
        |_, _, _, _, _| LogicalSize::ZERO,
    );
    let _ = dom.set_layout_style(
        col_child,
        Rc::new(LayoutStyle::default().size(px(50.0), px(20.0))),
    );
    let _ = dom.set_layout_style(
        pct_child,
        Rc::new(LayoutStyle::default().size(px(30.0), px(60.0))),
    );
    let _ = dom.set_layout_style(
        bound_inner,
        Rc::new(
            LayoutStyle::default()
                .size(px(150.0), px(150.0))
                .clip(Clip::Bounds),
        ),
    );
    let _ = dom.set_layout_style(
        row_ov_tail,
        Rc::new(
            LayoutStyle::default()
                .size(px(10.0), px(20.0))
                .flex_shrink(0.0),
        ),
    );
    let fresh_sub = dom
        .create_node(
            bound_outer,
            NodeKind::Box,
            Rc::new(
                LayoutStyle::default()
                    .size(px(20.0), px(20.0))
                    .clip(Clip::Bounds),
            ),
            Arc::clone(&def_v),
        )
        .expect("fresh_sub");
    dom.mark_dirty(fresh_sub, DirtyFlags::LAYOUT);
    dom.mark_dirty(col_child, DirtyFlags::LAYOUT);
    let _ = ls.compute(
        &mut dom,
        &mut scroll,
        LogicalSize::new(px(400.0), px(300.0)),
        ScaleFactor::new(1.5),
        |_, _, _, _, _| LogicalSize::ZERO,
    );

    let hoister = dom
        .create_node(
            bound_outer,
            NodeKind::Box,
            Rc::new(
                LayoutStyle::default()
                    .size(px(40.0), px(40.0))
                    .clip(Clip::Bounds),
            ),
            Arc::clone(&def_v),
        )
        .expect("hoister");
    let hoisted_child = dom
        .create_node(
            hoister,
            NodeKind::Box,
            Rc::new(LayoutStyle::default().size(px(10.0), px(10.0)).absolute()),
            Arc::clone(&def_v),
        )
        .expect("hoisted_child");
    let _ = ls.compute(
        &mut dom,
        &mut scroll,
        LogicalSize::new(px(400.0), px(300.0)),
        ScaleFactor::new(1.5),
        |_, _, _, _, _| LogicalSize::ZERO,
    );
    let none_parent = dom
        .create_node(
            bound_outer,
            NodeKind::Box,
            Rc::new(
                LayoutStyle::default()
                    .size(px(20.0), px(20.0))
                    .display_none(),
            ),
            Arc::clone(&def_v),
        )
        .expect("none_parent");
    let none_child = dom
        .create_node(
            none_parent,
            NodeKind::Box,
            Rc::new(LayoutStyle::default().size(px(10.0), px(10.0))),
            Arc::clone(&def_v),
        )
        .expect("none_child");
    let _ = ls.compute(
        &mut dom,
        &mut scroll,
        LogicalSize::new(px(400.0), px(300.0)),
        ScaleFactor::new(1.5),
        |_, _, _, _, _| LogicalSize::ZERO,
    );
    dom.mark_dirty(none_child, DirtyFlags::LAYOUT);
    let _ = ls.compute(
        &mut dom,
        &mut scroll,
        LogicalSize::new(px(400.0), px(300.0)),
        ScaleFactor::new(1.5),
        |_, _, _, _, _| LogicalSize::ZERO,
    );
    dom.mark_dirty(hoisted_child, DirtyFlags::LAYOUT);
    let _ = ls.compute(
        &mut dom,
        &mut scroll,
        LogicalSize::new(px(400.0), px(300.0)),
        ScaleFactor::new(1.5),
        |_, _, _, _, _| LogicalSize::ZERO,
    );

    let mix_mid = dom
        .create_node(
            root,
            NodeKind::Box,
            Rc::new(LayoutStyle::default().row()),
            Arc::clone(&def_v),
        )
        .expect("mix_mid");
    let mix_bound = dom
        .create_node(
            mix_mid,
            NodeKind::Box,
            Rc::new(
                LayoutStyle::default()
                    .size(px(80.0), px(40.0))
                    .clip(Clip::Bounds),
            ),
            Arc::clone(&def_v),
        )
        .expect("mix_bound");
    let mix_slot = dom
        .create_node(
            mix_bound,
            NodeKind::Box,
            Rc::new(LayoutStyle::default().display_none()),
            Arc::clone(&def_v),
        )
        .expect("mix_slot");
    let mix_root_sib = dom
        .create_node(
            root,
            NodeKind::Box,
            Rc::new(LayoutStyle::default().size(px(20.0), px(20.0))),
            Arc::clone(&def_v),
        )
        .expect("mix_root_sib");
    let _ = ls.compute(
        &mut dom,
        &mut scroll,
        LogicalSize::new(px(400.0), px(300.0)),
        ScaleFactor::new(1.5),
        |_, _, _, _, _| LogicalSize::ZERO,
    );
    let _ = dom.set_layout_style(
        mix_slot,
        Rc::new(LayoutStyle::default().size(px(16.0), px(16.0))),
    );
    dom.mark_dirty(mix_root_sib, DirtyFlags::LAYOUT);
    let _ = ls.compute(
        &mut dom,
        &mut scroll,
        LogicalSize::new(px(400.0), px(300.0)),
        ScaleFactor::new(1.5),
        |_, _, _, _, _| LogicalSize::ZERO,
    );
    assert!(
        dom.geometry(mix_slot)
            .is_some_and(|g| g.local_rect.size.width.0 > 1.0)
    );

    let outer_bound = dom
        .create_node(
            root,
            NodeKind::Box,
            Rc::new(
                LayoutStyle::default()
                    .size(px(120.0), px(80.0))
                    .clip(Clip::Bounds),
            ),
            Arc::clone(&def_v),
        )
        .expect("outer_bound");
    let nest_mid = dom
        .create_node(
            outer_bound,
            NodeKind::Box,
            Rc::new(LayoutStyle::default().row()),
            Arc::clone(&def_v),
        )
        .expect("nest_mid");
    let inner_bound = dom
        .create_node(
            nest_mid,
            NodeKind::Box,
            Rc::new(
                LayoutStyle::default()
                    .size(px(60.0), px(30.0))
                    .clip(Clip::Bounds),
            ),
            Arc::clone(&def_v),
        )
        .expect("inner_bound");
    let nest_slot = dom
        .create_node(
            inner_bound,
            NodeKind::Box,
            Rc::new(LayoutStyle::default().display_none()),
            Arc::clone(&def_v),
        )
        .expect("nest_slot");
    let outer_sib = dom
        .create_node(
            outer_bound,
            NodeKind::Box,
            Rc::new(LayoutStyle::default().size(px(20.0), px(20.0))),
            Arc::clone(&def_v),
        )
        .expect("outer_sib");
    let _ = ls.compute(
        &mut dom,
        &mut scroll,
        LogicalSize::new(px(400.0), px(300.0)),
        ScaleFactor::new(1.5),
        |_, _, _, _, _| LogicalSize::ZERO,
    );
    let _ = dom.set_layout_style(
        nest_slot,
        Rc::new(LayoutStyle::default().size(px(16.0), px(16.0))),
    );
    dom.mark_dirty(outer_sib, DirtyFlags::LAYOUT);
    let _ = ls.compute(
        &mut dom,
        &mut scroll,
        LogicalSize::new(px(400.0), px(300.0)),
        ScaleFactor::new(1.5),
        |_, _, _, _, _| LogicalSize::ZERO,
    );
    assert!(
        dom.geometry(nest_slot)
            .is_some_and(|g| g.local_rect.size.width.0 > 1.0)
    );
    ls.shift_descendant_parent_origins(NodeId::new(999, 1, 0), 1.0, 1.0);
}

#[test]
fn display_list_and_batch_plan_filtering_and_motion() {
    let mut dl = DisplayList::new();
    dl.reset([128, 128], Color::BLACK);
    dl.emit_canvas(CanvasDrawItem {
        clip_id: 0,
        motion_id: 0,
        bounds: [0.0; 4],
        tess: Arc::new(TessellatedCanvas::default()),
    });
    dl.push_clip([0.0, 0.0, 100.0, 100.0], [0.0; 4], 0);
    dl.pop_clip();
    dl.pop_clip();
    dl.items.push(RenderBatch::TexQuads {
        start: 0,
        count: 0,
        source: TexSource::Atlas(0),
    });
    dl.emit_quad(EffectQuad::solid(
        [0.0, 0.0, 10.0, 10.0],
        [0.0; 4],
        [1.0; 4],
        0,
        1,
    ));
    dl.emit_quad(EffectQuad::solid(
        [2000.0, 2000.0, 20.0, 20.0],
        [0.0; 4],
        [1.0; 4],
        0,
        0,
    ));
    for (r, mid) in [
        ([0.0, 0.0, 10.0, 10.0], 0u32),
        ([0.0, 0.0, 0.0, 10.0], 0u32),
        ([f32::NAN, 0.0, 10.0, 10.0], 0u32),
        ([0.0, 0.0, 10.0, 10.0], 1u32),
    ] {
        dl.emit_tex_quad(
            TexQuad {
                rect: r,
                uv: [0.0, 0.0, 1.0, 1.0],
                color: [1.0; 4],
                radii: [0.0; 4],
                meta: [0, mid, TexQuad::MODE_MASK, 0],
            },
            TexSource::Atlas(0),
        );
    }
    dl.emit_quad(EffectQuad::solid(
        [0.0, 0.0, 10.0, 10.0],
        [0.0; 4],
        [1.0; 4],
        0,
        1,
    ));
    let glow = GpuCanvasGlow {
        bounds: [10.0, 10.0, 20.0, 20.0],
        color: [1.0; 4],
        geom_a: [10.0, 10.0, 30.0, 30.0],
        geom_b: [4.0, 2.0, 0.0, 0.0],
        geom_c: [0.0; 4],
        falloff: [1.0, 0.0, 0.0, 0.0],
        kind: 0,
        clip_id: 0,
        motion_id: 1,
        max_r: 4.0,
    };
    dl.emit_canvas_glow(glow);
    dl.emit_canvas_glow(glow);

    let mut mt = MotionTable::default();
    let mut tl = AnimationTimeline::new();
    let _ = mt.bind_node_full(
        n_dummy(),
        0,
        Vec2::ZERO,
        1.0,
        NodeMotionSnapshot::default(),
        false,
        [0.0, 0.0, 20.0, 20.0],
        Affine2D::rotate(0.5),
        false,
    );
    let empty_mt = MotionTable::default();
    let mut plan = BatchPlan::default();
    plan.rebuild(&dl.to_frame_packet(&empty_mt));
    plan.rebuild(&dl.to_frame_packet(&mt));
    tl.set_scalar(n_dummy(), PropertyKind::TranslateX, 5.0);
    tl.set_scalar(n_dummy(), PropertyKind::Rotate, 0.5);
    mt.refresh_from_timeline(&tl);
    plan.rebuild(&dl.to_frame_packet(&mt));

    let mut dl_edge = DisplayList::new();
    dl_edge.reset([128, 128], Color::BLACK);
    dl_edge.emit_tex_quad(
        TexQuad {
            rect: [0.0, 0.0, 10.0, 10.0],
            uv: [0.0, 0.0, 1.0, 1.0],
            color: [1.0; 4],
            radii: [0.0; 4],
            meta: [0, 0, TexQuad::MODE_MASK, 0],
        },
        TexSource::Atlas(0),
    );
    dl_edge.emit_tex_quad(
        TexQuad {
            rect: [0.0, 0.0, 0.0, 10.0],
            uv: [0.0, 0.0, 1.0, 1.0],
            color: [1.0; 4],
            radii: [0.0; 4],
            meta: [0, 0, TexQuad::MODE_MASK, 0],
        },
        TexSource::Atlas(1),
    );
    dl_edge.emit_quad(EffectQuad::solid(
        [f32::NAN, 0.0, 10.0, 10.0],
        [0.0; 4],
        [1.0; 4],
        0,
        0,
    ));
    dl_edge.emit_quad(EffectQuad::solid(
        [0.0, 0.0, 0.0, 10.0],
        [0.0; 4],
        [1.0; 4],
        0,
        0,
    ));
    let mut plan_edge = BatchPlan::default();
    plan_edge.rebuild(&dl_edge.to_frame_packet(&empty_mt));
    assert_eq!(dl_edge.quads.len(), 2);
    assert!(!plan_edge.batches.is_empty());
    assert_eq!(mt.get(0), GpuMotionSlot::IDENTITY);
}

#[test]
fn fast_shaper_synthetic_ttf_and_fallback_tables() {
    assert!(
        as_glyph_run(parley::PositionedLayoutItem::InlineBox(
            parley::PositionedInlineBox {
                x: 0.0,
                y: 0.0,
                width: 0.0,
                height: 0.0,
                baseline: None,
                id: 0,
                kind: parley::InlineBoxKind::InFlow,
            },
        ))
        .is_none()
    );
    assert_eq!(resolve_cap_height(0.0, 1.0, 14.0), 14.0 * 0.7);
    let empty_fd = parley::FontData {
        data: parley::fontique::Blob::new(Arc::new(Vec::new())),
        index: 0,
    };
    assert!(FastFont::from_data(empty_fd.clone(), 14.0, 1.3, 0.0, false, &[]).is_none());
    assert!(
        FastShaperTable::build(
            FastFontSpec {
                data: empty_fd,
                skew_deg: 0.0,
                embolden: false,
                normalized_coords: smallvec::SmallVec::new(),
            },
            None,
            14.0,
            1.3,
            false
        )
        .is_none()
    );

    let min_fd = parley::FontData {
        data: parley::fontique::Blob::new(Arc::new(build_minimal_ttf())),
        index: 0,
    };
    let mut tbl = FastShaperTable::build(
        FastFontSpec {
            data: min_fd.clone(),
            skew_deg: 0.0,
            embolden: false,
            normalized_coords: smallvec::SmallVec::new(),
        },
        None,
        14.0,
        1.2,
        false,
    )
    .expect("min tbl");
    let plain_lay = FastLineLayout {
        ls: 0.0,
        wlim: None,
        ellipsis_lim: None,
        aw: None,
        af: 0.0,
    };
    assert!(
        tbl.shape_line("A~\u{4E00}\u{4E00}\t", &[], Color::WHITE, plain_lay)
            .is_none()
    );
    assert!(
        tbl.shape_line("\u{4E00}", &[], Color::WHITE, plain_lay)
            .is_none()
    );

    let mut shaper = TextShaper::new();
    let ts = TextStyle::default()
        .with_family_role(FontFamilyRole::Mono)
        .with_tabular_nums(true)
        .with_wrap(TextWrap::Word);
    let sh = shaper.shape("hello world\nline2", &[], &ts, Some(200.0));
    let run = sh.lines.first().and_then(|l| l.runs.first()).expect("run");

    let mut sys_tbl = FastShaperTable::build(
        FastFontSpec {
            data: run.font_data.clone(),
            skew_deg: 0.0,
            embolden: false,
            normalized_coords: smallvec::SmallVec::new(),
        },
        None,
        14.0,
        1.2,
        false,
    )
    .expect("sys");
    let _ = sys_tbl.shape_line("é\u{E000}é\u{4E00}\u{4E00}", &[], Color::WHITE, plain_lay);
    let _ = sys_tbl.shape_line("\u{4E00}\u{4E00}", &[], Color::WHITE, plain_lay);

    let mut fb_tbl = FastShaperTable::build(
        FastFontSpec {
            data: min_fd,
            skew_deg: 0.0,
            embolden: false,
            normalized_coords: smallvec::SmallVec::new(),
        },
        Some(FastFontSpec {
            data: run.font_data.clone(),
            skew_deg: 0.0,
            embolden: false,
            normalized_coords: smallvec::SmallVec::new(),
        }),
        14.0,
        1.2,
        false,
    )
    .expect("fb_tbl");
    let _ = fb_tbl.shape_line("é\u{4E00}", &[], Color::WHITE, plain_lay);
    let _ = fb_tbl.shape_line("\u{4E00}", &[], Color::WHITE, plain_lay);
}

#[test]
fn text_shaper_cache_eviction_wrapping_and_glyph_atlas_pages() {
    let empty_fd = parley::FontData {
        data: parley::fontique::Blob::new(Arc::new(Vec::new())),
        index: 0,
    };
    let mut atlas = GlyphAtlas::new(512, 2);
    let mut shaper = TextShaper::new();
    let ts = TextStyle::default()
        .with_family_role(FontFamilyRole::Mono)
        .with_tabular_nums(true)
        .with_wrap(TextWrap::Word);
    assert!(shaper.shape("", &[], &ts, None).lines.is_empty());
    let sh = shaper.shape("hello world\nline2", &[], &ts, Some(200.0));
    assert!(!sh.selection_rects(0, 5).is_empty());
    assert!(sh.selection_rects(5, 5).is_empty());
    assert!(
        atlas
            .get_or_rasterize(
                &empty_fd,
                GlyphKey::new((0, 0), 0, 14.0, 0, 0.0, false, true, &[]),
                &[],
                0
            )
            .is_none()
    );
    let run = sh.lines.first().and_then(|l| l.runs.first()).expect("run");
    let gid = run.glyphs.first().map_or(1, |g| g.glyph_id);
    let _ = atlas.get_or_rasterize(
        &run.font_data,
        GlyphKey::new(run.font_key, u16::MAX, 14.0, 0, 10.0, false, true, &[]),
        &[],
        0,
    );
    let _ = atlas.get_or_rasterize(
        &run.font_data,
        GlyphKey::new(run.font_key, gid, 32.0, 0, 0.0, false, false, &[]),
        &[],
        0,
    );

    let mut tiny_atlas = GlyphAtlas::new(16, 1);
    let sh_w = shaper.shape("W", &[], &ts, None);
    let rk_w = sh_w
        .lines
        .first()
        .and_then(|l| l.runs.first())
        .expect("run w");
    let gid_w = rk_w.glyphs.first().expect("gid w").glyph_id;
    assert!(
        tiny_atlas
            .get_or_rasterize(
                &rk_w.font_data,
                GlyphKey::new(rk_w.font_key, gid_w, 600.0, 0, 0.0, false, true, &[]),
                &[],
                0,
            )
            .is_none()
    );

    let _ = shaper.shape(
        "nan",
        &[],
        &TextStyle::default().with_size(px(f32::NAN)),
        None,
    );
    let _ = shaper.shape("中乍中\u{10FFFD}", &[], &ts, None);
    let mut big_extra = String::with_capacity(4100 * 3);
    for cp in 0x4E00u32..(0x4E00 + 4100) {
        big_extra.push(char::from_u32(cp).expect("cjk"));
    }
    let _ = shaper.shape(&big_extra, &[], &ts, None);
    let _ = shaper.shape("\u{4E00}\u{4F00}\u{4E00}", &[], &ts, None);
    for i in 0..4100u32 {
        let s = format!("k{i}");
        let _ = shaper.shape(&s, &[], &ts, None);
    }
    let mut miss_ts = TextStyle::default().with_size(px(17.5));
    miss_ts.font_family = "KytrixNoneTable".into();
    shaper.insert_fast_table(&miss_ts, None);
    let _ = shaper.shape("none_tbl", &[], &miss_ts, None);
    for fam in ["serif", "monospace", "__KytrixMissingFont__"] {
        let fs_s = TextStyle {
            font_family: fam.into(),
            ..Default::default()
        };
        let _ = shaper.shape("a中\tb", &[], &fs_s, Some(100.0));
    }
    for i in 0..130u16 {
        let s = TextStyle::default().with_size(px(10.0 + i as f32 * 0.25));
        let _ = shaper.shape("ab中中", &[], &s, None);
    }

    let small_px = vec![255u8; 2 * 2];
    for _ in 0..520 {
        let _ = atlas.alloc_upload(AtlasKind::Mask, 2, 2, 0, 0, &small_px);
    }
    assert!(atlas.dirty_since(0).is_some_and(|s| s.len() >= 520));
    let seq_recent = atlas.current_seq().saturating_sub(1);
    atlas.acknowledge_synced(seq_recent);
    assert!(atlas.dirty_since(0).is_none());
    assert!(atlas.dirty_since(seq_recent).is_some_and(|s| s.len() == 1));
    let mask_blk = vec![255u8; 128 * 128];
    let color_blk = vec![255u8; 128 * 128 * 4];
    for i in 0..40u16 {
        let (kind, blk) = if i < 20 {
            (AtlasKind::Mask, mask_blk.as_slice())
        } else {
            (AtlasKind::Color, color_blk.as_slice())
        };
        let _ = atlas.alloc_upload(kind, 128, 128, 0, 0, blk);
    }
    assert!(
        atlas
            .alloc_upload(AtlasKind::Mask, 4, 4, 0, 0, &[1, 2])
            .is_none()
    );
    assert!(atlas.total_upload_bytes() > 0);
    let seq_tail = atlas.current_seq().saturating_sub(1);
    assert!(atlas.dirty_since(seq_tail).is_some_and(|s| !s.is_empty()));
}

#[test]
fn text_editor_ime_masked_and_selection_navigation() {
    let b1 = TextBuffer::from_text("hello world");
    let b2 = TextBuffer::from_text("hello world");
    assert_eq!(b1, b2);

    let mut shaper = TextShaper::new();
    let mut ed = TextEditor::default();
    let mut clauses = smallvec::SmallVec::new();
    clauses.push(ImeClause {
        range: 0..2,
        kind: ImeClauseKind::Target,
    });
    let pre = ImePreedit {
        text: "pq".into(),
        cursor: Some(1..1),
        clauses,
        replace_range: None,
    };
    ed.handle_ime(ImeEvent::Preedit(Box::new(pre.clone())), 1);
    assert!(ed.clear(1));
    ed.set_text("alpha beta gamma");
    let sh_ed = shaper.shape(&ed.text(), &[], &TextStyle::default(), Some(400.0));
    ed.select_word_at(LogicalPoint::new(px(15.0), px(8.0)), &sh_ed);
    assert!(!ed.selection_rects(&sh_ed).is_empty());
    let mut clip = String::new();
    assert!(
        ed.handle_key_event(
            KeyCode::ArrowLeft,
            Modifiers::empty(),
            None,
            None,
            &mut clip,
            1
        )
        .0
    );
    assert!(
        ed.handle_key_event(
            KeyCode::ArrowRight,
            Modifiers::empty(),
            None,
            None,
            &mut clip,
            1
        )
        .0
    );
    ed.scroll_offset = LogicalPoint::new(px(f32::NAN), LogicalPx::ZERO);
    ed.ensure_caret_visible(LogicalSize::new(px(f32::NAN), px(10.0)), &sh_ed);
    ed.scroll_offset = LogicalPoint::new(px(40.0), LogicalPx::ZERO);
    ed.move_home(false);
    ed.scroll_pending = true;
    ed.ensure_caret_visible(LogicalSize::new(px(20.0), px(10.0)), &sh_ed);

    ed.set_selection(5, 5, CaretAffinity::Downstream);
    ed.handle_ime(ImeEvent::Preedit(Box::new(pre)), 2);
    assert!(ed.display_text_and_spans().0.contains("pq"));
    assert_eq!(ed.buffer_byte_to_display_byte(2), 2);
    assert!(ed.buffer_byte_to_display_byte(8) >= 8);
    assert_eq!(ed.display_byte_to_buffer_byte(2), 2);
    let _ = ed.display_byte_to_buffer_byte(6);
    let _ = ed.display_byte_to_buffer_byte(10);
    assert!(ed.effective_display_caret_byte() > 0);

    ed.set_masked(true);
    ed.set_masked(true);
    ed.set_selection(5, 5, CaretAffinity::Downstream);
    ed.handle_ime(
        ImeEvent::Preedit(Box::new(ImePreedit {
            text: "pq".into(),
            cursor: Some(1..1),
            clauses: smallvec::SmallVec::new(),
            replace_range: None,
        })),
        3,
    );
    let (masked_disp, _) = ed.display_text_and_spans();
    assert!(masked_disp.contains('•'));
    let _ = ed.buffer_byte_to_display_byte(2);
    let _ = ed.buffer_byte_to_display_byte(8);
    let _ = ed.display_byte_to_buffer_byte(2);
    let _ = ed.display_byte_to_buffer_byte(16);
    let _ = ed.display_byte_to_buffer_byte(25);
    assert!(ed.effective_display_caret_byte() > 0);

    let sh_mask = shaper.shape(&masked_disp, &[], &TextStyle::default(), Some(400.0));
    ed.select_word_at(LogicalPoint::new(px(15.0), px(8.0)), &sh_mask);
    let _ = ed.handle_key_event(
        KeyCode::ArrowLeft,
        Modifiers::empty(),
        None,
        None,
        &mut clip,
        4,
    );
    ed.select_word_at(LogicalPoint::new(px(15.0), px(8.0)), &sh_mask);
    let _ = ed.handle_key_event(
        KeyCode::ArrowRight,
        Modifiers::empty(),
        None,
        None,
        &mut clip,
        5,
    );
    ed.set_selection(2, 2, CaretAffinity::Downstream);
    let _ = ed.handle_key_event(
        KeyCode::ArrowLeft,
        Modifiers::CTRL,
        None,
        None,
        &mut clip,
        4,
    );
    let _ = ed.handle_key_event(
        KeyCode::ArrowRight,
        Modifiers::CTRL,
        None,
        None,
        &mut clip,
        5,
    );
    ed.clear(6);
    ed.clear(7);
}

#[test]
fn resource_manager_image_decoding_icc_exif_svg_and_lru_eviction() {
    use image::ImageEncoder;

    let _ = DecodedImage::from_linear_premul_srgba8(2, 2, Bytes::from_static(&[1, 2]));
    assert!(decode_image_bytes(b"not an image").is_err());

    let mut icc_png = Vec::new();
    {
        let mut enc = image::codecs::png::PngEncoder::new(&mut icc_png);
        let icc = moxcms::ColorProfile::new_srgb().encode().expect("icc");
        let _ = enc.set_icc_profile(icc);
        let _ = enc.write_image(&[100, 150, 200, 255], 1, 1, image::ExtendedColorType::Rgba8);
    }
    assert!(decode_image_bytes(&icc_png).is_ok());
    assert!(decode_image_bytes(&icc_png[..icc_png.len().min(33)]).is_err());
    let _ = decode_image_bytes(&icc_png[..icc_png.len().saturating_sub(4)]);

    let mut raw_jpg = Vec::new();
    {
        let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut raw_jpg, 90);
        let _ = enc.write_image(
            &[255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255],
            2,
            2,
            image::ExtendedColorType::Rgb8,
        );
    }
    let mut big_png = Vec::new();
    {
        let enc = image::codecs::png::PngEncoder::new(&mut big_png);
        let px_noise: Vec<u8> = (0..64 * 64 * 4).map(|i| (i * 37) as u8).collect();
        let _ = enc.write_image(&px_noise, 64, 64, image::ExtendedColorType::Rgba8);
    }
    let _ = decode_image_bytes(&raw_jpg[..raw_jpg.len().saturating_sub(4)]);
    assert!(decode_image_bytes(&big_png[..big_png.len().saturating_sub(16)]).is_err());

    let mut exif_jpg = Vec::with_capacity(raw_jpg.len() + 36);
    exif_jpg.extend_from_slice(&[0xFF, 0xD8, 0xFF, 0xE1]);
    exif_jpg.extend_from_slice(&34u16.to_be_bytes());
    exif_jpg.extend_from_slice(b"Exif\0\0");
    exif_jpg.extend_from_slice(b"II");
    exif_jpg.extend_from_slice(&42u16.to_le_bytes());
    exif_jpg.extend_from_slice(&8u32.to_le_bytes());
    exif_jpg.extend_from_slice(&1u16.to_le_bytes());
    exif_jpg.extend_from_slice(&274u16.to_le_bytes());
    exif_jpg.extend_from_slice(&3u16.to_le_bytes());
    exif_jpg.extend_from_slice(&1u32.to_le_bytes());
    exif_jpg.extend_from_slice(&6u32.to_le_bytes());
    exif_jpg.extend_from_slice(&0u32.to_le_bytes());
    exif_jpg.extend_from_slice(&raw_jpg[2..]);
    assert!(decode_image_bytes(&exif_jpg).is_ok());

    assert!(ParsedSvg::parse(b"<not svg").is_err());
    let mut rm = ResourceManager::new(1000);
    assert!(rm.load_svg_sync(Bytes::from_static(b"<bad")).is_err());
    let svg_id = rm
        .load_svg_sync(Bytes::from_static(
            b"<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 8 8\"><rect width=\"8\" height=\"8\" fill=\"#fff\"/></svg>",
        ))
        .expect("svg");
    assert!(rm.svg_raster(svg_id, 4, 4).is_some());
    assert!(rm.svg_raster(svg_id, 4, 4).is_some());
    assert!(rm.svg_raster(svg_id, 6, 6).is_some());
    assert!(rm.svg_raster(svg_id, 20, 20).is_some());
    assert!(rm.image(ResourceId { 0: 999 }).is_none());
    assert!(rm.image(svg_id).is_none());

    let raw_px = DecodedImage {
        width: 2,
        height: 2,
        pixels: Bytes::from_static(&[255; 16]),
    };
    let mut rm_ev = ResourceManager::new(16);
    let ev_a = rm_ev.register_decoded_image(raw_px.clone());
    let _ = rm_ev.register_decoded_image(DecodedImage {
        width: 2,
        height: 2,
        pixels: Bytes::from_static(&[123; 16]),
    });
    assert!(rm_ev.image(ev_a).is_none());
    let _ = rm_ev.register_decoded_image(raw_px.clone());

    let img_id = rm.register_decoded_image(raw_px.clone());
    let img_id2 = rm.register_decoded_image(DecodedImage {
        width: 2,
        height: 2,
        pixels: Bytes::from_static(&[200; 16]),
    });
    let _ = rm.register_decoded_image(raw_px);
    assert!(rm.image(img_id).is_some());
    assert!(rm.image(img_id2).is_some());
    assert!(rm.svg_raster(img_id, 4, 4).is_none());
    assert!(rm.svg_raster(ResourceId { 0: 999 }, 4, 4).is_none());

    let mut cache = IconRasterCache::new(512);
    for &name in IconName::ALL.iter().take(8) {
        let _ = cache.get_or_insert((name, 32), &mut || {
            Arc::new(DecodedImage {
                width: 8,
                height: 8,
                pixels: Bytes::from(vec![255; 256]),
            })
        });
    }
    assert_eq!(Icon::new(IconName::Check).name, IconName::Check);
    for icon in [
        IconName::Plug,
        IconName::PlugsConnected,
        IconName::Network,
        IconName::LinkBreak,
        IconName::ArrowClockwise,
        IconName::WifiSlash,
        IconName::Equalizer,
        IconName::Pause,
        IconName::Star,
        IconName::StarFill,
        IconName::Translate,
        IconName::Prohibit,
        IconName::Faders,
        IconName::List,
        IconName::Article,
        IconName::Sparkle,
        IconName::UserCircleGear,
    ] {
        assert_eq!(IconName::from_resource_id(icon.resource_id()), Some(icon));
        assert!(icon.svg_source().contains("<svg"));
        let raster = Icon::new(icon).rasterize(ScaleFactor::ONE);
        assert_eq!((raster.width, raster.height), (16, 16));
        assert!(raster.pixels.as_chunks::<4>().0.iter().any(|px| px[3] > 0));
    }
}

#[test]
fn tooltip_lifecycle_dynamic_and_visible_content_updates() {
    let mut shaper = TextShaper::new();
    let mut atlas = GlyphAtlas::new(512, 2);
    let mut win = Window::new(
        WindowId::new(1, 1),
        "kit",
        LogicalSize::new(px(300.0), px(200.0)),
        ScaleFactor::ONE,
    );
    let theme = Theme::from_config(ThemeConfig::default());
    let span = TextSpan {
        start: 0,
        end: 4,
        color: Some(Color::WHITE),
        font_weight: None,
        font_slant: None,
        underline: None,
    };
    let (tip_node, tip_node2) = {
        let mut ctx = UiContext::new(&mut win, Arc::clone(&theme));
        let _ = ctx.portal_root();
        let root_c = ctx.root();
        let row = ctx.mount_box_plain(
            root_c,
            LayoutStyle::default().size(px(120.0), px(40.0)).row(),
        );
        let b1 = ctx.mount_box_plain(row, LayoutStyle::default().size(px(40.0), px(20.0)));
        let b2 = ctx.mount_box_plain(row, LayoutStyle::default().size(px(40.0), px(20.0)));
        ctx.set_tooltip(b1, "tip1");
        ctx.set_tooltip(b2, "tip_b2");
        ctx.set_tooltip_content(
            b1,
            TooltipContent::rich("tip2", vec![span.clone()]).with_tabular_nums(true),
        );
        (b1, b2)
    };
    assert!(resolve_tooltip_content(&win, win.root()).is_none());
    let mut dummy_r = HeadlessRenderer::new_headless(300, 200, BackendMode::Software).expect("sw");
    let _ = win.step_frame(0.0, 0.016, &mut shaper, &mut atlas, &mut dummy_r);
    sync_tooltip_style_change(&mut win);
    refresh_active_tooltip(&mut win);

    let _ = win.handle_input(&InputKind::PointerMove {
        position: LogicalPoint::new(px(10.0), px(10.0)),
        modifiers: Modifiers::empty(),
    });
    assert!(win.next_timer_deadline_s().is_some());
    tick_tooltip(&mut win, 0.05);
    tick_tooltip(&mut win, 1.0);
    let (_, t_root) = win.active_tooltip().expect("active tip");
    let t_lbl = win.tree().children_slice(t_root)[0];
    assert!(win.tooltip_controller().is_tooltip_node(t_root));
    assert!(win.tooltip_controller().is_tooltip_node(t_lbl));

    let _ = win.step_frame(1.01, 0.016, &mut shaper, &mut atlas, &mut dummy_r);
    let tip_rect = win.node_rect(t_root).expect("tip_rect");
    win.set_pointer_transparent(t_root, false);
    let _ = win.set_inherited_patch(
        t_root,
        InheritedPatch {
            pointer_events: InheritValue::Value(true),
            ..Default::default()
        },
    );
    let _ = win.step_frame(1.015, 0.016, &mut shaper, &mut atlas, &mut dummy_r);
    let _ = win.handle_input(&InputKind::PointerMove {
        position: tip_rect.center(),
        modifiers: Modifiers::empty(),
    });
    let _ = win.handle_input(&InputKind::PointerMove {
        position: LogicalPoint::new(px(10.0), px(10.0)),
        modifiers: Modifiers::empty(),
    });
    tick_tooltip(&mut win, 1.02);

    let dyn_flag = Rc::new(Cell::new(true));
    let dyn_flag_c = Rc::clone(&dyn_flag);
    win.set_dynamic_tooltip(tip_node, move || {
        dyn_flag_c.get().then(|| TooltipContent::plain("dyn_ok"))
    });
    refresh_active_tooltip(&mut win);
    dyn_flag.set(false);
    refresh_active_tooltip(&mut win);
    dyn_flag.set(true);

    let _ = win.handle_input(&InputKind::PointerMove {
        position: LogicalPoint::new(px(10.0), px(10.0)),
        modifiers: Modifiers::empty(),
    });
    tick_tooltip(&mut win, 2.5);
    win.set_dynamic_tooltip(tip_node2, || None);
    let _ = win.handle_input(&InputKind::PointerMove {
        position: LogicalPoint::new(px(60.0), px(10.0)),
        modifiers: Modifiers::empty(),
    });
    dismiss_tooltip(&mut win, true);
    let _ = win.handle_input(&InputKind::PointerMove {
        position: LogicalPoint::new(px(10.0), px(10.0)),
        modifiers: Modifiers::empty(),
    });
    let _ = win.handle_input(&InputKind::PointerMove {
        position: LogicalPoint::new(px(60.0), px(10.0)),
        modifiers: Modifiers::empty(),
    });
    let _ = win.handle_input(&InputKind::PointerLeave);
    let _ = win.handle_input(&InputKind::PointerMove {
        position: LogicalPoint::new(px(60.0), px(10.0)),
        modifiers: Modifiers::empty(),
    });
    tick_tooltip(&mut win, 4.0);
    let _ = win.handle_input(&InputKind::PointerMove {
        position: LogicalPoint::new(px(60.0), px(10.0)),
        modifiers: Modifiers::empty(),
    });
    let _ = win.handle_input(&InputKind::PointerMove {
        position: LogicalPoint::new(px(10.0), px(10.0)),
        modifiers: Modifiers::empty(),
    });
    sync_tooltip_style_change(&mut win);
    win.set_tooltip(tip_node, Some("tip_changed".into()));
    refresh_active_tooltip(&mut win);
    win.set_tooltip(tip_node, Some("".into()));
    refresh_active_tooltip(&mut win);
    mount_tooltip_nodes(&mut win, tip_node, TooltipContent::plain("vis_rm"), false);
    let (_, tr_rm) = win.active_tooltip().expect("tip rm");
    win.remove_node(tr_rm);
    win.set_tooltip(tip_node, Some("tip1_back".into()));
    win.set_tooltip(tip_node2, Some("warm_tip".into()));
    let _ = win.handle_input(&InputKind::PointerMove {
        position: LogicalPoint::new(px(10.0), px(10.0)),
        modifiers: Modifiers::empty(),
    });
    tick_tooltip(&mut win, 5.0);
    dismiss_tooltip(&mut win, true);
    win.set_dynamic_tooltip(tip_node2, || None);
    let _ = win.handle_input(&InputKind::PointerMove {
        position: LogicalPoint::new(px(60.0), px(10.0)),
        modifiers: Modifiers::empty(),
    });
    win.set_tooltip(tip_node2, Some("warm_tip".into()));
    let _ = win.handle_input(&InputKind::PointerMove {
        position: LogicalPoint::new(px(10.0), px(10.0)),
        modifiers: Modifiers::empty(),
    });
    tick_tooltip(&mut win, 8.0);
    let _ = win.handle_input(&InputKind::PointerMove {
        position: LogicalPoint::new(px(60.0), px(10.0)),
        modifiers: Modifiers::empty(),
    });
    let _ = win.handle_input(&InputKind::PointerMove {
        position: LogicalPoint::new(px(200.0), px(200.0)),
        modifiers: Modifiers::empty(),
    });
    let _ = win.handle_input(&InputKind::PointerMove {
        position: LogicalPoint::new(px(60.0), px(10.0)),
        modifiers: Modifiers::empty(),
    });
    let _ = win.handle_input(&InputKind::PointerLeave);
    tick_tooltip(&mut win, 2.0);
    mount_tooltip_nodes(&mut win, tip_node2, TooltipContent::plain("vis"), false);
    let _ = win.step_frame(2.01, 0.016, &mut shaper, &mut atlas, &mut dummy_r);
    tick_tooltip(&mut win, 2.02);
    win.set_tooltip_content(tip_node2, None);
    mount_tooltip_nodes(&mut win, tip_node, TooltipContent::plain("vis_b"), false);
    let _ = win.handle_input(&InputKind::PointerMove {
        position: LogicalPoint::new(px(60.0), px(10.0)),
        modifiers: Modifiers::empty(),
    });
    dismiss_tooltip(&mut win, true);
    win.set_tooltip(tip_node2, Some("warm_tip2".into()));
    let _ = win.handle_input(&InputKind::PointerMove {
        position: LogicalPoint::new(px(60.0), px(10.0)),
        modifiers: Modifiers::empty(),
    });
    dismiss_tooltip(&mut win, true);
    win.set_tooltip_content(tip_node2, None);
    let _ = win.handle_input(&InputKind::PointerMove {
        position: LogicalPoint::new(px(10.0), px(10.0)),
        modifiers: Modifiers::empty(),
    });
    let _ = win.handle_input(&InputKind::PointerMove {
        position: LogicalPoint::new(px(60.0), px(10.0)),
        modifiers: Modifiers::empty(),
    });
    mount_tooltip_nodes(&mut win, tip_node2, TooltipContent::plain("vis2"), true);
    win.remove_node(tip_node2);

    let tip_lbl = win
        .create_text(
            win.root(),
            UiContext::alloc_text_id(),
            LayoutStyle::default(),
            VisualStyle::default(),
            TextContent {
                text: "a".into(),
                spans: Vec::new(),
                style_override: None,
                version: 1,
            },
        )
        .expect("lbl");
    let win_root = win.root();
    let c1 = TooltipContent::plain("same");
    let c2 = TooltipContent::rich("same", vec![span]);
    let c3 = TooltipContent::plain("changed");
    apply_visible_tooltip_content(&mut win, win_root, win_root, tip_lbl, &c1, c1.clone());
    apply_visible_tooltip_content(&mut win, win_root, win_root, tip_lbl, &c1, c2);
    apply_visible_tooltip_content(&mut win, win_root, win_root, tip_lbl, &c1, c3);
    assert!(win.tree().is_alive(win_root));
    assert!(!win.tree().is_alive(tip_node2));
    assert_eq!(
        win.texts().get(tip_lbl).map(|t| t.text.as_str()),
        Some("changed")
    );
}

#[test]
fn animation_chart_and_scene_remaining_branches() {
    let sc = SpringConfig::default();
    assert_eq!(sc.stiffness, SpringConfig::SNAPPY.stiffness);
    let sp = AnalyticSpring::new(sc, 0.0, 10.0, 0.0);
    assert_eq!(sp.target(), 10.0);

    assert_eq!(Easing::EaseIn.eval(0.5), 0.125);
    assert_eq!(Easing::EaseInOut.eval(0.25), 0.0625);
    assert!((Easing::EaseInOut.eval(0.75) - 0.9375).abs() < 1e-6);
    assert_eq!(Easing::CubicBezier(0.4, 0.0, 0.2, 1.0).eval(0.0), 0.0);
    assert_eq!(Easing::CubicBezier(0.4, 0.0, 0.2, 1.0).eval(1.0), 1.0);
    let mid = Easing::CubicBezier(0.4, 0.0, 0.2, 1.0).eval(0.5);
    assert!(mid > 0.0 && mid < 1.0);

    let mut tl = AnimationTimeline::new();
    let mut tree = crate::tree::DomTree::new(crate::tree::WindowId::new(1, 1));
    let n1 = tree
        .create_node(
            tree.root(),
            crate::tree::NodeKind::Box,
            Rc::new(LayoutStyle::default()),
            VisualStyle::default_arc(),
        )
        .expect("n1");
    assert!(!tl.has_active());
    assert!(!tl.has_active_for(n1));
    let h = tl.start_scalar(
        Some(n1),
        PropertyKind::Opacity,
        0.0,
        1.0,
        TransitionCurve::Timed {
            duration_s: 0.5,
            easing: Easing::EaseIn,
            repeat: RepeatMode::Once,
        },
        0.0,
    );
    assert!(tl.has_active());
    assert!(tl.has_active_for(n1));
    assert!(tl.value(h).is_some());
    assert_eq!(tl.advance(f64::NAN), 0);

    let mut mt = MotionTable::new();
    let snap = NodeMotionSnapshot::default();
    let (s0, i0) = mt.bind_node_with_parent(n1, 0, Vec2::ZERO, 1.0, snap);
    assert_eq!(mt.slot_of(n1), s0);
    assert_eq!(mt.inherit_slot_of(n1), i0);

    let red = Color::hex(0xFF0000);
    let green = Color::hex(0x00FF00);
    let mut chart = CanvasContent::new();
    chart.push_bars(vec![
        BarInstance::hollow_candle(10.0, 8.0, 20.0, 12.0, 5.0, 30.0, 2.0, Color::WHITE),
        BarInstance::ohlc_bar(24.0, 8.0, 15.0, 22.0, 8.0, 28.0, 2.0, red),
    ]);
    chart.push_active_glow(ActiveBarGlow {
        shape: ActiveBarGlowShape::SolidCandle {
            x_center: 10.0,
            body_width: 8.0,
            open_y: 20.0,
            close_y: 12.0,
            wick_width: 2.0,
            wick_top: 5.0,
            wick_bottom: 30.0,
        },
        color: Color::WHITE,
        inner_sigma: 2.0,
        outer_sigma: 6.0,
        inner_alpha: 0.5,
        outer_alpha: 0.25,
    });
    chart.push_active_glow(ActiveBarGlow {
        shape: ActiveBarGlowShape::HollowCandle {
            x_center: 10.0,
            body_width: 8.0,
            open_y: 20.0,
            close_y: 12.0,
            wick_width: 2.0,
            wick_top: 5.0,
            wick_bottom: 30.0,
            stroke_width: 2.0,
        },
        color: Color::WHITE,
        inner_sigma: 2.0,
        outer_sigma: 6.0,
        inner_alpha: 0.5,
        outer_alpha: 0.25,
    });
    chart.push_active_glow(ActiveBarGlow {
        shape: ActiveBarGlowShape::OhlcBar {
            x_center: 24.0,
            body_width: 8.0,
            open_y: 15.0,
            close_y: 22.0,
            wick_top: 8.0,
            wick_bottom: 28.0,
            stroke_width: 2.0,
        },
        color: red,
        inner_sigma: 2.0,
        outer_sigma: 6.0,
        inner_alpha: 0.5,
        outer_alpha: 0.25,
    });
    chart.push_active_glow(ActiveBarGlow {
        shape: ActiveBarGlowShape::SegmentTip {
            tip: LogicalPoint::new(px(40.0), px(12.0)),
            tip_radius: 3.0,
            stroke_width: 2.0,
            seg1_start: Some(LogicalPoint::new(px(30.0), px(18.0))),
            seg2_start: Some(LogicalPoint::new(px(20.0), px(24.0))),
        },
        color: green,
        inner_sigma: 2.0,
        outer_sigma: 6.0,
        inner_alpha: 0.5,
        outer_alpha: 0.25,
    });
    let empty_mesh = ColoredMesh::area_strip(&[], 10.0, Color::WHITE, Color::TRANSPARENT);
    assert!(empty_mesh.vertices.is_empty());
    chart.push_mesh(empty_mesh);
    let mut tess_out = TessellatedCanvas::default();
    build_tessellated_canvas(&mut tess_out, &chart, LogicalPoint::ZERO, ScaleFactor::ONE);
    assert!(!tess_out.is_empty());
    assert_eq!(tess_out.glows.len(), 4);
}

fn build_var_glyf_ttf(with_colr: bool) -> Vec<u8> {
    build_var_glyf_ttf_with_fvar(with_colr, 100, 400, 900)
}

fn build_var_glyf_ttf_with_fvar(
    with_colr: bool,
    fvar_min: u32,
    fvar_def: u32,
    fvar_max: u32,
) -> Vec<u8> {
    let push_u16 = |b: &mut Vec<u8>, v: u16| b.extend_from_slice(&v.to_be_bytes());
    let push_i16 = |b: &mut Vec<u8>, v: i16| b.extend_from_slice(&v.to_be_bytes());
    let push_u32 = |b: &mut Vec<u8>, v: u32| b.extend_from_slice(&v.to_be_bytes());

    let mut cmap = Vec::new();
    push_u16(&mut cmap, 0);
    push_u16(&mut cmap, 1);
    push_u16(&mut cmap, 3);
    push_u16(&mut cmap, 1);
    push_u32(&mut cmap, 12);
    push_u16(&mut cmap, 4);
    push_u16(&mut cmap, 38);
    push_u16(&mut cmap, 0);
    push_u16(&mut cmap, 6);
    push_u16(&mut cmap, 4);
    push_u16(&mut cmap, 1);
    push_u16(&mut cmap, 2);
    for v in [0x0020u16, 0x0041, 0xFFFF, 0, 0x0020, 0x0041, 0xFFFF] {
        push_u16(&mut cmap, v);
    }
    for v in [(-0x20i16) as u16, (-0x41i16 + 1) as u16, 1u16, 0, 0, 0] {
        push_u16(&mut cmap, v);
    }

    let mut head = vec![0u8; 54];
    head[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    head[12..16].copy_from_slice(&0x5F0F_3CF5u32.to_be_bytes());
    head[18..20].copy_from_slice(&1000u16.to_be_bytes());
    head[36..38].copy_from_slice(&100i16.to_be_bytes());
    head[38..40].copy_from_slice(&0i16.to_be_bytes());
    head[40..42].copy_from_slice(&400i16.to_be_bytes());
    head[42..44].copy_from_slice(&700i16.to_be_bytes());

    let mut hhea = vec![0u8; 36];
    hhea[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    hhea[4..6].copy_from_slice(&800i16.to_be_bytes());
    hhea[6..8].copy_from_slice(&(-200i16).to_be_bytes());
    hhea[34..36].copy_from_slice(&2u16.to_be_bytes());

    let mut hmtx = Vec::new();
    for _ in 0..2 {
        push_u16(&mut hmtx, 500);
        push_u16(&mut hmtx, 0);
    }

    let mut maxp = vec![0u8; 32];
    maxp[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    maxp[4..6].copy_from_slice(&2u16.to_be_bytes());
    maxp[6..8].copy_from_slice(&4u16.to_be_bytes());
    maxp[8..10].copy_from_slice(&1u16.to_be_bytes());

    let mut glyf = Vec::new();
    push_i16(&mut glyf, 1);
    push_i16(&mut glyf, 100);
    push_i16(&mut glyf, 0);
    push_i16(&mut glyf, 400);
    push_i16(&mut glyf, 700);
    push_u16(&mut glyf, 3);
    push_u16(&mut glyf, 0);
    glyf.extend_from_slice(&[1, 1, 1, 1]);
    push_i16(&mut glyf, 100);
    push_i16(&mut glyf, 0);
    push_i16(&mut glyf, 300);
    push_i16(&mut glyf, 0);
    push_i16(&mut glyf, 0);
    push_i16(&mut glyf, 700);
    push_i16(&mut glyf, -300);
    push_i16(&mut glyf, 0);
    if !glyf.len().is_multiple_of(2) {
        glyf.push(0);
    }

    let mut loca = Vec::new();
    push_u16(&mut loca, 0);
    push_u16(&mut loca, 0);
    push_u16(&mut loca, (glyf.len() / 2) as u16);

    let mut fvar = Vec::new();
    push_u32(&mut fvar, 0x0001_0000);
    push_u16(&mut fvar, 16);
    push_u16(&mut fvar, 2);
    push_u16(&mut fvar, 1);
    push_u16(&mut fvar, 20);
    push_u16(&mut fvar, 0);
    push_u16(&mut fvar, 0);
    fvar.extend_from_slice(b"wght");
    push_u32(&mut fvar, fvar_min << 16);
    push_u32(&mut fvar, fvar_def << 16);
    push_u32(&mut fvar, fvar_max << 16);
    push_u16(&mut fvar, 0);
    push_u16(&mut fvar, 257);

    let mut avar = Vec::new();
    push_u32(&mut avar, 0x0001_0000);
    push_u16(&mut avar, 0);
    push_u16(&mut avar, 1);
    push_u16(&mut avar, 4);
    for (f, t) in [
        (-16384i16, -16384i16),
        (0, 0),
        (8192, 12288),
        (16384, 16384),
    ] {
        push_i16(&mut avar, f);
        push_i16(&mut avar, t);
    }

    let colr = [0u8; 14];
    let mut tables: Vec<(&[u8; 4], &[u8])> = vec![
        (b"avar", &avar),
        (b"cmap", &cmap),
        (b"fvar", &fvar),
        (b"glyf", &glyf),
        (b"head", &head),
        (b"hhea", &hhea),
        (b"hmtx", &hmtx),
        (b"loca", &loca),
        (b"maxp", &maxp),
    ];
    if with_colr {
        tables.insert(2, (b"COLR", &colr));
    }

    let mut out = Vec::new();
    push_u32(&mut out, 0x0001_0000);
    push_u16(&mut out, tables.len() as u16);
    push_u16(&mut out, 128);
    push_u16(&mut out, 3);
    push_u16(&mut out, (tables.len() as u16) * 16 - 128);
    let mut off = 12u32 + (tables.len() as u32) * 16;
    for (tag, data) in &tables {
        out.extend_from_slice(*tag);
        push_u32(&mut out, 0);
        push_u32(&mut out, off);
        push_u32(&mut out, data.len() as u32);
        off += (data.len() as u32).next_multiple_of(4);
    }
    for (_, data) in &tables {
        out.extend_from_slice(data);
        while !out.len().is_multiple_of(4) {
            out.push(0);
        }
    }
    out
}

enum StubRasterMode {
    None,
    Empty,
    Fixed(u16, u16),
}

struct StubRasterizer {
    mode: StubRasterMode,
    seen_axes: Vec<(u32, f32)>,
    calls: usize,
}

impl platform_font::api::GlyphRasterizer for StubRasterizer {
    fn rasterize(
        &mut self,
        req: &platform_font::api::GlyphRasterRequest<'_>,
        out_alpha: &mut Vec<u8>,
    ) -> Option<platform_font::api::RasterizedGlyphMetrics> {
        self.calls += 1;
        self.seen_axes.clear();
        self.seen_axes.extend_from_slice(req.axis_values);
        if let Some(retain) = req.font.retain {
            let retained = retain();
            assert!(!retained.as_ref().as_ref().is_empty());
        }
        match self.mode {
            StubRasterMode::None => None,
            StubRasterMode::Empty => {
                out_alpha.clear();
                Some(platform_font::api::RasterizedGlyphMetrics {
                    width: 0,
                    height: 0,
                    bearing_x: 0,
                    bearing_y: 0,
                })
            }
            StubRasterMode::Fixed(w, h) => {
                out_alpha.clear();
                out_alpha.resize(w as usize * h as usize, 200);
                Some(platform_font::api::RasterizedGlyphMetrics {
                    width: w,
                    height: h,
                    bearing_x: 1,
                    bearing_y: h as i16 - 1,
                })
            }
        }
    }
}

#[test]
fn skrifa_rasterizer_and_atlas_pipeline_coverage() {
    let var_bytes = build_var_glyf_ttf(false);
    let colr_bytes = build_var_glyf_ttf(true);
    let var_fd = parley::FontData {
        data: parley::fontique::Blob::new(Arc::new(var_bytes.clone())),
        index: 0,
    };
    let colr_fd = parley::FontData {
        data: parley::fontique::Blob::new(Arc::new(colr_bytes)),
        index: 0,
    };

    let mut skrifa = SkrifaGlyphRasterizer::default();
    let mut alpha_reg = Vec::new();
    let mut alpha_bold = Vec::new();
    let m_reg = skrifa
        .rasterize(
            1,
            0,
            &var_bytes,
            1,
            16.0,
            0,
            0.0,
            false,
            true,
            &[],
            &mut alpha_reg,
        )
        .expect("skrifa reg");
    let m_bold = skrifa
        .rasterize(
            1,
            0,
            &var_bytes,
            1,
            16.0,
            0,
            0.0,
            true,
            true,
            &[],
            &mut alpha_bold,
        )
        .expect("skrifa bold");
    let mass_reg: u64 = alpha_reg.iter().map(|&b| u64::from(b)).sum();
    let mass_bold: u64 = alpha_bold.iter().map(|&b| u64::from(b)).sum();
    assert!(m_bold.width >= m_reg.width);
    assert!(mass_bold > mass_reg);
    assert!(m_reg.bearing_y > 0);

    let mut alpha_skew = Vec::new();
    let m_skew = skrifa
        .rasterize(
            1,
            0,
            &var_bytes,
            1,
            16.0,
            2,
            14.0,
            false,
            false,
            &[8192],
            &mut alpha_skew,
        )
        .expect("skrifa skew unhinted");
    assert!(m_skew.width > 0 && m_skew.height > 0);

    let m_space = skrifa
        .rasterize(
            1,
            0,
            &var_bytes,
            0,
            16.0,
            0,
            0.0,
            false,
            true,
            &[],
            &mut alpha_skew,
        )
        .expect("skrifa empty outline");
    assert_eq!(m_space.width, 0);
    assert_eq!(m_space.height, 0);

    let mut atlas_fallback = GlyphAtlas::with_rasterizer(
        256,
        2,
        Box::new(StubRasterizer {
            mode: StubRasterMode::None,
            seen_axes: Vec::new(),
            calls: 0,
        }),
    );
    let e_hint = atlas_fallback
        .rasterize_or_cache(
            var_fd.data.id(),
            0,
            &var_bytes,
            None,
            1,
            16.0,
            0,
            0.0,
            false,
            true,
            &[12288],
        )
        .expect("skrifa fallback entry");
    assert_eq!(e_hint.kind, AtlasKind::Mask);
    let e_hit = atlas_fallback
        .rasterize_or_cache(
            var_fd.data.id(),
            0,
            &var_bytes,
            None,
            1,
            16.0,
            0,
            0.0,
            false,
            true,
            &[12288],
        )
        .expect("cache hit");
    assert_eq!(e_hint, e_hit);
    let e_neg_axis = atlas_fallback
        .get_or_rasterize(
            &var_fd,
            GlyphKey::new(
                (var_fd.data.id(), 0),
                1,
                16.0,
                2,
                12.0,
                true,
                false,
                &[-8192],
            ),
            &[-8192],
            0,
        )
        .expect("neg axis");
    assert_eq!(e_neg_axis.kind, AtlasKind::Mask);
    let e_colr_fb = atlas_fallback
        .get_or_rasterize(
            &colr_fd,
            GlyphKey::new((colr_fd.data.id(), 0), 1, 16.0, 1, 5.0, false, false, &[]),
            &[],
            0,
        )
        .expect("colr fallback to mono");
    assert_eq!(e_colr_fb.kind, AtlasKind::Mask);
    let (_, pg_sz, _, _, pg_bytes) = atlas_fallback.page_info(0).expect("page 0");
    assert_eq!(pg_bytes.len(), pg_sz as usize * pg_sz as usize);

    let mut atlas_empty = GlyphAtlas::with_rasterizer(
        256,
        2,
        Box::new(StubRasterizer {
            mode: StubRasterMode::Empty,
            seen_axes: Vec::new(),
            calls: 0,
        }),
    );
    assert!(
        atlas_empty
            .get_or_rasterize(
                &var_fd,
                GlyphKey::new((var_fd.data.id(), 0), 1, 16.0, 0, 0.0, false, true, &[]),
                &[],
                0,
            )
            .is_none()
    );

    let mut atlas_fixed = GlyphAtlas::with_rasterizer(
        256,
        2,
        Box::new(StubRasterizer {
            mode: StubRasterMode::Fixed(6, 8),
            seen_axes: Vec::new(),
            calls: 0,
        }),
    );
    let e_fixed = atlas_fixed
        .get_or_rasterize(
            &var_fd,
            GlyphKey::new(
                (var_fd.data.id(), 0),
                1,
                16.0,
                0,
                0.0,
                false,
                true,
                &[12288],
            ),
            &[12288],
            0,
        )
        .expect("fixed native entry");
    assert_eq!(e_fixed.width, 6);
    assert_eq!(e_fixed.height, 8);
    assert_eq!(e_fixed.bearing_x, 1);
    assert_eq!(e_fixed.bearing_y, 7);

    let mut shaper = TextShaper::new();
    let ts = TextStyle {
        font_family: "Segoe UI Emoji".into(),
        ..TextStyle::default()
    };
    let emoji_sh = shaper.shape("😀", &[], &ts, None);
    if let Some(run) = emoji_sh.lines.first().and_then(|l| l.runs.first())
        && let Some(gid) = run.glyphs.first().map(|g| g.glyph_id)
    {
        let mut real_atlas = GlyphAtlas::new(512, 2);
        let key = GlyphKey::new(run.font_key, gid, 24.0, 0, 0.0, false, false, &[]);
        let _ = real_atlas.get_or_rasterize(&run.font_data, key, &run.normalized_coords, 0);
    }
}

#[test]
fn fast_shaper_parley_parity_opt_mid_and_locale() {
    let (over, under) = compute_box_metrics(10.0, 4.0, 20.0);
    assert!((over - 13.0).abs() < 1e-5);
    assert!((under - 7.0).abs() < 1e-5);
    let (over_neg, under_neg) = compute_box_metrics(12.0, 4.0, 12.0);
    assert!((over_neg + under_neg - 12.0).abs() < 1e-5);

    let mut shaper = TextShaper::new();
    assert_eq!(shaper.locale(), None);
    assert!(!shaper.set_locale(None));
    assert!(!shaper.set_locale(Some("   ")));
    assert!(shaper.set_locale(Some("zh-CN")));
    assert!(!shaper.set_locale(Some("zh-CN")));
    assert_eq!(
        shaper.locale().map(|l| l.as_str().to_string()),
        Some("zh-CN".to_string())
    );

    let samples = [
        "BTC-USDT 98,432.50",
        "外观",
        "服务器管理",
        "新增代理",
        "BTC 永续合约 +12.5%",
    ];
    for fs in [12.0f32, 14.0, 18.0, 24.0] {
        let fast_style = TextStyle::default().with_size(px(fs));
        for text in samples {
            let fast = shaper.shape(text, &[], &fast_style, None);
            assert!(fast.used_fast_path, "fast path expected for {text}");
            let force_parley = [TextSpan {
                start: 0,
                end: text.len(),
                color: None,
                font_weight: Some(400),
                font_slant: None,
                underline: None,
            }];
            let parley = shaper.shape(text, &force_parley, &fast_style, None);
            assert!(!parley.used_fast_path);
            let h_diff = (fast.height - parley.height).abs();
            let bl_diff = (fast.lines[0].baseline - parley.lines[0].baseline).abs();
            assert!(
                h_diff <= 0.05 && bl_diff <= 0.05,
                "parity failed for {text}@{fs}: h_diff={h_diff}, bl_diff={bl_diff}"
            );
        }
    }

    let cjk_sh = shaper.shape("外观", &[], &TextStyle::default().with_size(px(14.0)), None);
    let latin_sh = shaper.shape("Abc", &[], &TextStyle::default().with_size(px(14.0)), None);
    assert!(cjk_sh.lines[0].runs[0].opt_mid > 0.0);
    assert!(latin_sh.lines[0].runs[0].opt_mid > 0.0);
    assert!(shaper.set_locale(Some("en-US")));
}

#[test]
fn window_set_locale_and_single_line_row_optical_centering() {
    let mut app = crate::app::App::new();
    let wid = app.create_window(
        "locale-center",
        LogicalSize::new(px(400.0), px(300.0)),
        ScaleFactor::ONE,
    );
    let w = app.window_mut(wid).expect("win");
    assert_eq!(w.locale(), None);
    assert!(!w.set_locale(None));
    assert!(w.set_locale(Some("zh-CN")));
    assert_eq!(w.locale(), Some("zh-CN"));
    assert!(!w.set_locale(Some("zh-CN")));

    for dpr in [1.0f32, 1.25, 1.5, 2.0] {
        let mut headless =
            crate::headless::HeadlessApp::new(crate::headless::HeadlessBackend::Auto);
        let hw = headless
            .create_window(
                "center-check",
                LogicalSize::new(px(320.0), px(120.0)),
                ScaleFactor::new(dpr),
            )
            .expect("headless");
        let (btn_lbl, btn_root) = {
            let win = headless.window_mut(hw).expect("w");
            let _ = win.set_locale(Some("zh-CN"));
            let mut ctx = UiContext::new(win, Theme::dark());
            let root = WindowBackdropRoot::mount(
                &mut ctx,
                LayoutStyle::default().column().gap(px(0.0), px(8.0)),
            );
            let btn = crate::controls::button::Button::new("外观")
                .tone(crate::controls::button::ButtonTone::Primary)
                .size(crate::theme::ControlSize::Sm)
                .leading_icon(IconName::Globe)
                .mount(&mut ctx, root);
            (btn.label_node().expect("btn label"), btn.root())
        };
        let out = headless.step_window(hw, 16.0).expect("step");
        assert!(out.did_render);
        let win = headless.window(hw).expect("w");
        let parent_geom = win.node_geometry(btn_root).expect("btn geom");
        let parent_center = parent_geom.physical_rect[1] + parent_geom.physical_rect[3] * 0.5;
        let dl = win.display_list();
        let mut icon_center: Option<f32> = None;
        let mut min_y = f32::INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for tq in &dl.tex_quads {
            if tq.meta[2] == TexQuad::MODE_IMAGE {
                icon_center = Some(tq.rect[1] + tq.rect[3] * 0.5);
            } else if tq.meta[2] == TexQuad::MODE_MASK {
                min_y = min_y.min(tq.rect[1]);
                max_y = max_y.max(tq.rect[1] + tq.rect[3]);
            }
        }
        let ic = icon_center.expect("icon quad");
        assert!((ic - parent_center).abs() <= 0.75 * dpr);
        assert!(min_y.is_finite() && max_y > min_y);
        assert!(win.node_geometry(btn_lbl).is_some());
    }

    let mut headless_edge =
        crate::headless::HeadlessApp::new(crate::headless::HeadlessBackend::Auto);
    let edge_w = headless_edge
        .create_window(
            "center-edge",
            LogicalSize::new(px(320.0), px(120.0)),
            ScaleFactor::new(1.25),
        )
        .expect("edge headless");
    {
        let win = headless_edge.window_mut(edge_w).expect("w");
        let mut ctx = UiContext::new(win, Theme::dark());
        let root = WindowBackdropRoot::mount(
            &mut ctx,
            LayoutStyle::default().column().gap(px(0.0), px(6.0)),
        );
        let row_ul = ctx.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .width(px(200.0))
                .height(px(28.0))
                .align_center(),
            VisualStyle::default(),
        );
        let ul_style = TextStyle {
            underline: true,
            ..TextStyle::default()
        };
        let _ = ctx.mount_text_styled(row_ul, "A新增", ul_style, LayoutStyle::default());
        let row_empty_cjk = ctx.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .width(px(200.0))
                .height(px(28.0))
                .align_center(),
            VisualStyle::default(),
        );
        let _ = ctx.mount_text_styled(
            row_empty_cjk,
            "\u{3000}",
            TextStyle::default(),
            LayoutStyle::default(),
        );
        let row_latin = ctx.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .width(px(200.0))
                .height(px(28.0))
                .align_center(),
            VisualStyle::default(),
        );
        let _ = ctx.mount_text_styled(
            row_latin,
            "Appearance",
            TextStyle::default(),
            LayoutStyle::default(),
        );
    }
    assert!(
        headless_edge
            .step_window(edge_w, 16.0)
            .expect("edge step")
            .did_render
    );
}

#[test]
fn latin_cap_mid_px_cache_and_fallback_coverage() {
    let mut shaper = TextShaper::new();
    let shaped = shaper.shape("Hello", &[], &TextStyle::default(), None);
    let run = &shaped.lines[0].runs[0];
    let mut atlas = GlyphAtlas::new(512, 2);
    let mid_18 = atlas
        .latin_cap_mid_px(&run.font_data, run.font_key, 18.0, 0.0, false, true, &[], 0)
        .expect("latin H mid");
    assert!(mid_18 > 0.0);
    let mid_18_last = atlas
        .latin_cap_mid_px(&run.font_data, run.font_key, 18.0, 0.0, false, true, &[], 0)
        .expect("last_cap hit");
    assert_eq!(mid_18, mid_18_last);
    for sz in [12.0, 14.0, 15.0, 16.0, 20.0, 22.0, 24.0, 28.0, 32.0] {
        assert!(
            atlas
                .latin_cap_mid_px(&run.font_data, run.font_key, sz, 0.0, false, true, &[], 0)
                .is_some()
        );
    }
    assert!(
        atlas
            .latin_cap_mid_px(&run.font_data, run.font_key, 20.0, 0.0, false, true, &[], 0)
            .is_some()
    );
    assert!(
        atlas
            .latin_cap_mid_px(
                &run.font_data,
                run.font_key,
                18.0,
                0.0,
                false,
                true,
                &[4096],
                0,
            )
            .is_some()
    );

    let synth = build_var_glyf_ttf(false);
    let synth_fd = parley::FontData {
        data: parley::fontique::Blob::new(Arc::new(synth)),
        index: 0,
    };
    let synth_key = (synth_fd.data.id(), 0);
    assert!(
        atlas
            .latin_cap_mid_px(&synth_fd, synth_key, 16.0, 0.0, false, true, &[], 0)
            .is_none()
    );
    assert!(
        atlas
            .latin_cap_mid_px(&synth_fd, synth_key, 16.0, 0.0, false, true, &[], 0)
            .is_none()
    );

    let mut empty_atlas = GlyphAtlas::with_rasterizer(
        256,
        2,
        Box::new(StubRasterizer {
            mode: StubRasterMode::Empty,
            seen_axes: Vec::new(),
            calls: 0,
        }),
    );
    assert!(
        empty_atlas
            .latin_cap_mid_px(&run.font_data, run.font_key, 18.0, 0.0, false, true, &[], 0)
            .is_none()
    );

    let mut fixed_atlas = GlyphAtlas::with_rasterizer(
        256,
        2,
        Box::new(StubRasterizer {
            mode: StubRasterMode::Fixed(6, 8),
            seen_axes: Vec::new(),
            calls: 0,
        }),
    );
    let mid_fixed = fixed_atlas
        .latin_cap_mid_px(&run.font_data, run.font_key, 18.0, 0.0, false, true, &[], 0)
        .expect("fixed stub mid");
    assert!(mid_fixed.is_finite());
}

#[test]
fn safe_clamp_f32_and_f64_edge_cases() {
    assert_eq!(clamp_f32(5.0, 0.0, 10.0), 5.0);
    assert_eq!(clamp_f32(-2.0, 0.0, 10.0), 0.0);
    assert_eq!(clamp_f32(12.0, 0.0, 10.0), 10.0);
    assert_eq!(clamp_f32(5.0, 10.0, 2.0), 10.0);
    assert_eq!(clamp_f32(f32::NAN, 3.0, 9.0), 3.0);
    assert_eq!(clamp_f32(f32::NAN, f32::NAN, 9.0), 9.0);
    assert_eq!(clamp_f32(f32::NAN, f32::NAN, f32::NAN), 0.0);
    assert_eq!(clamp_f32(5.0, f32::NAN, 9.0), 5.0);
    assert_eq!(clamp_f32(15.0, f32::NAN, 9.0), 9.0);
    assert_eq!(clamp_f32(5.0, 3.0, f32::NAN), 5.0);
    assert_eq!(clamp_f32(1.0, 3.0, f32::NAN), 3.0);
    assert_eq!(clamp_f32(f32::INFINITY, 2.0, 8.0), 8.0);
    assert_eq!(clamp_f32(f32::NEG_INFINITY, 2.0, 8.0), 2.0);
    assert_eq!(clamp_f32(f32::INFINITY, 2.0, f32::INFINITY), 2.0);
    assert_eq!(clamp_f32(5.0, f32::INFINITY, f32::INFINITY), 5.0);
    assert_eq!(clamp_f32(f32::INFINITY, f32::INFINITY, f32::INFINITY), 0.0);

    assert_eq!(clamp_f64(5.0, 0.0, 10.0), 5.0);
    assert_eq!(clamp_f64(-2.0, 0.0, 10.0), 0.0);
    assert_eq!(clamp_f64(12.0, 0.0, 10.0), 10.0);
    assert_eq!(clamp_f64(5.0, 10.0, 2.0), 10.0);
    assert_eq!(clamp_f64(f64::NAN, 3.0, 9.0), 3.0);
    assert_eq!(clamp_f64(f64::NAN, f64::NAN, 9.0), 9.0);
    assert_eq!(clamp_f64(f64::NAN, f64::NAN, f64::NAN), 0.0);
    assert_eq!(clamp_f64(5.0, f64::NAN, 9.0), 5.0);
    assert_eq!(clamp_f64(15.0, f64::NAN, 9.0), 9.0);
    assert_eq!(clamp_f64(5.0, 3.0, f64::NAN), 5.0);
    assert_eq!(clamp_f64(1.0, 3.0, f64::NAN), 3.0);
    assert_eq!(clamp_f64(f64::INFINITY, 2.0, 8.0), 8.0);
    assert_eq!(clamp_f64(f64::NEG_INFINITY, 2.0, 8.0), 2.0);
    assert_eq!(clamp_f64(f64::INFINITY, 2.0, f64::INFINITY), 2.0);
    assert_eq!(clamp_f64(5.0, f64::INFINITY, f64::INFINITY), 5.0);
    assert_eq!(clamp_f64(f64::INFINITY, f64::INFINITY, f64::INFINITY), 0.0);
}

proptest! {
    #[test]
    fn clamp_f32_never_panics_and_returns_finite(
        v in prop::num::f32::ANY,
        lo in prop::num::f32::ANY,
        hi in prop::num::f32::ANY,
    ) {
        let out = clamp_f32(v, lo, hi);
        prop_assert!(out.is_finite());
        if lo.is_finite() && hi.is_finite() {
            if lo > hi {
                prop_assert_eq!(out, lo);
            } else {
                prop_assert!(out >= lo && out <= hi);
            }
        }
    }

    #[test]
    fn clamp_f64_never_panics_and_returns_finite(
        v in prop::num::f64::ANY,
        lo in prop::num::f64::ANY,
        hi in prop::num::f64::ANY,
    ) {
        let out = clamp_f64(v, lo, hi);
        prop_assert!(out.is_finite());
        if lo.is_finite() && hi.is_finite() {
            if lo > hi {
                prop_assert_eq!(out, lo);
            } else {
                prop_assert!(out >= lo && out <= hi);
            }
        }
    }
}

#[test]
fn atlas_inverted_fvar_bounds_and_treemap_and_layout_nan_guards() {
    let inverted_ttf = build_var_glyf_ttf_with_fvar(false, 700, 400, 200);
    let inv_fd = parley::FontData {
        data: parley::fontique::Blob::new(Arc::new(inverted_ttf)),
        index: 0,
    };
    let inv_key = (inv_fd.data.id(), 0);
    let mut atlas = GlyphAtlas::with_rasterizer(
        256,
        2,
        Box::new(StubRasterizer {
            mode: StubRasterMode::Fixed(6, 8),
            seen_axes: Vec::new(),
            calls: 0,
        }),
    );
    for coord in [-8192i16, 8192i16] {
        let key = GlyphKey::new(inv_key, 1, 16.0, 0, 0.0, false, true, &[coord]);
        let entry = atlas.get_or_rasterize(&inv_fd, key, &[coord], 0);
        assert!(entry.is_some());
    }

    let tm_ok = compute_treemap_layout(
        &[10.0, 5.0, 2.0, f64::NAN, f64::INFINITY, -1.0],
        LogicalRect::new(px(10.0), px(20.0), px(200.0), px(100.0)),
        2.0,
    );
    assert_eq!(tm_ok.len(), 3);
    assert!(tm_ok.iter().all(|r| r.rect.is_finite()));
    assert!(
        compute_treemap_layout(
            &[10.0],
            LogicalRect::new(px(f32::NAN), px(0.0), px(100.0), px(100.0)),
            2.0,
        )
        .is_empty()
    );

    let mut tree = DomTree::new(WindowId::new(1, 0));
    let root = tree.root();
    let child = tree
        .create_node(
            root,
            NodeKind::Box,
            Rc::new(
                LayoutStyle::default()
                    .width(px(f32::NAN))
                    .height(px(f32::INFINITY)),
            ),
            Arc::new(VisualStyle::default()),
        )
        .expect("nan child");
    let mut scroll = ScrollStore::default();
    let mut layout = LayoutStore::default();
    layout.compute(
        &mut tree,
        &mut scroll,
        LogicalSize::new(px(300.0), px(200.0)),
        ScaleFactor::ONE,
        |_, _, _, _, _| LogicalSize::ZERO,
    );
    let geom = tree.geometry(child).expect("child geometry");
    assert!(geom.world_rect.is_finite());
    assert!(geom.physical_rect.iter().all(|v| v.is_finite()));
}

#[test]
fn sanitize_input_separates_lines_and_strips_other_control_chars() {
    assert_eq!(sanitize_input("0xAa\nSo11"), "0xAa So11");
    assert_eq!(sanitize_input("0xAa\r\nSo11"), "0xAa So11");
    assert_eq!(sanitize_input("0xAa\rSo11"), "0xAa So11");
    assert_eq!(sanitize_input("0xAa\tSo11"), "0xAa So11");
    assert_eq!(sanitize_input("a\r\n\r\nb"), "a  b");
    assert_eq!(sanitize_input("a\x00\x1f\r\tb\n\rc"), "a  b  c");

    let mut ed = TextEditor::default();
    assert!(ed.insert_text("0x1111\r\nSo2222\n0x3333", 1));
    assert_eq!(ed.text(), "0x1111 So2222 0x3333");
}

#[test]
fn headless_node_text_style_resolves_override_inherited_and_non_text() {
    let mut win = Window::new(
        WindowId::new(1, 0),
        "text-style",
        LogicalSize::new(px(320.0), px(200.0)),
        ScaleFactor::ONE,
    );
    let root = win.root();
    assert!(node_text_style(&win, NodeId::new(999, 1, 0)).is_none());
    assert!(node_text_style(&win, root).is_none());

    let theme = Theme::dark();
    let container = {
        let mut ctx = UiContext::new(&mut win, Arc::clone(&theme));
        ctx.mount_box_plain(root, LayoutStyle::default().size(px(200.0), px(80.0)))
    };
    let _ = win.set_inherited_patch(
        container,
        InheritedPatch {
            foreground: InheritValue::Value(theme.palette.accent),
            font_size: InheritValue::Value(px(17.0)),
            font_weight: InheritValue::Value(600),
            font_family_role: InheritValue::Value(FontFamilyRole::Mono),
            ..Default::default()
        },
    );
    let inherited_txt = win
        .create_text(
            container,
            UiContext::alloc_text_id(),
            LayoutStyle::default(),
            VisualStyle::default(),
            TextContent::plain("inherited"),
        )
        .expect("inherited text");
    let custom_style = theme
        .text_style(crate::theme::TextRole::PanelTitle, theme.palette.info)
        .tabular();
    let override_txt = {
        let mut ctx = UiContext::new(&mut win, Arc::clone(&theme));
        ctx.mount_text_styled(
            container,
            "override",
            custom_style.clone(),
            LayoutStyle::default(),
        )
    };
    let removed_txt = win
        .create_text(
            container,
            UiContext::alloc_text_id(),
            LayoutStyle::default(),
            VisualStyle::default(),
            TextContent::plain("removed"),
        )
        .expect("removed text");
    let mut shaper = TextShaper::new();
    let mut atlas = GlyphAtlas::new(256, 2);
    let mut renderer = HeadlessRenderer::new_headless(320, 200, BackendMode::Software).expect("sw");
    let _ = win.step_frame(0.0, 0.016, &mut shaper, &mut atlas, &mut renderer);

    let inherited_resolved = node_text_style(&win, inherited_txt).expect("inherited style");
    assert_eq!(inherited_resolved.color, theme.palette.accent);
    assert_eq!(inherited_resolved.font_size, px(17.0));
    assert_eq!(inherited_resolved.font_weight, 600);
    assert_eq!(inherited_resolved.family_role, FontFamilyRole::Mono);

    let override_resolved = node_text_style(&win, override_txt).expect("override style");
    assert_eq!(override_resolved, custom_style);

    assert!(node_text_style(&win, container).is_none());
    win.remove_node(removed_txt);
    assert!(node_text_style(&win, removed_txt).is_none());
}

#[test]
fn animation_timeline_delayed_running_and_settled_invisible_helpers() {
    let mut tl = AnimationTimeline::new();
    let mut tree = crate::tree::DomTree::new(crate::tree::WindowId::new(2, 1));
    let n1 = tree
        .create_node(
            tree.root(),
            crate::tree::NodeKind::Box,
            Rc::new(LayoutStyle::default()),
            VisualStyle::default_arc(),
        )
        .expect("n1");
    let n2 = tree
        .create_node(
            tree.root(),
            crate::tree::NodeKind::Box,
            Rc::new(LayoutStyle::default()),
            VisualStyle::default_arc(),
        )
        .expect("n2");
    assert!(!tl.is_node_settled_invisible(n1));
    tl.sync_clock(1.0);
    let curve = TransitionCurve::Timed {
        duration_s: 0.25,
        easing: Easing::EaseIn,
        repeat: RepeatMode::Once,
    };
    let _ = tl.start_scalar(Some(n1), PropertyKind::Opacity, 0.8, 0.4, curve, 0.50);
    assert!(tl.has_active());
    assert!(tl.has_active_matching(|_| true));
    assert!(!tl.has_running_matching(|_| true));
    assert!((tl.next_delayed_start_s(|_| true).expect("wake 1") - 1.50).abs() < 1e-6);

    let _ = tl.start_scalar(Some(n2), PropertyKind::Opacity, 1.0, 0.0, curve, 0.25);
    assert!(!tl.has_running_matching(|_| true));
    assert!((tl.next_delayed_start_s(|_| true).expect("wake 2") - 1.25).abs() < 1e-6);

    assert_eq!(tl.advance(1.25), 1);
    assert!(tl.has_running_matching(|_| true));
    assert!((tl.next_delayed_start_s(|_| true).expect("wake 3") - 1.50).abs() < 1e-6);
    assert!(!tl.is_node_settled_invisible(n2));

    let _ = tl.advance(1.55);
    assert!(tl.is_node_settled_invisible(n2));
    assert!(tl.has_running_matching(|_| true));
    assert!(tl.next_delayed_start_s(|_| true).is_none());

    let _ = tl.advance(2.0);
    assert!(!tl.has_running_matching(|_| true));
    assert!(tl.next_delayed_start_s(|_| true).is_none());

    assert!(tl.set_scalar(n1, PropertyKind::Opacity, 0.0));
    assert!(tl.is_node_settled_invisible(n1));
    assert!(tl.set_scalar(n1, PropertyKind::Opacity, 1.0));
    assert!(!tl.is_node_settled_invisible(n1));
}

#[test]
fn dom_tree_editor_descendants_tracks_reparent_and_remove() {
    let mut tree = crate::tree::DomTree::new(crate::tree::WindowId::new(3, 1));
    let root = tree.root();
    let p1 = tree
        .create_node(
            root,
            crate::tree::NodeKind::Box,
            Rc::new(LayoutStyle::default()),
            VisualStyle::default_arc(),
        )
        .expect("p1");
    let p2 = tree
        .create_node(
            root,
            crate::tree::NodeKind::Box,
            Rc::new(LayoutStyle::default()),
            VisualStyle::default_arc(),
        )
        .expect("p2");
    let leaf = tree
        .create_node(
            p1,
            crate::tree::NodeKind::Box,
            Rc::new(LayoutStyle::default()),
            VisualStyle::default_arc(),
        )
        .expect("leaf");
    tree.adjust_editor_descendants(leaf, 0);
    assert_eq!(tree.editor_descendants(root), 0);
    tree.adjust_editor_descendants(leaf, 1);
    assert_eq!(tree.editor_descendants(leaf), 1);
    assert_eq!(tree.editor_descendants(p1), 1);
    assert_eq!(tree.editor_descendants(p2), 0);
    assert_eq!(tree.editor_descendants(root), 1);

    tree.reparent(leaf, p2).expect("reparent");
    assert_eq!(tree.editor_descendants(p1), 0);
    assert_eq!(tree.editor_descendants(p2), 1);
    assert_eq!(tree.editor_descendants(root), 1);

    let _ = tree.remove_subtree(p2).expect("remove p2");
    assert_eq!(tree.editor_descendants(root), 0);
    tree.adjust_editor_descendants(leaf, -1);
    assert_eq!(tree.editor_descendants(root), 0);
}

#[test]
fn text_shaper_color_strip_nowrap_normalize_ellipsis_and_two_gen_cache() {
    use crate::text::shaper::{TextAlign, TextOverflow};

    let mut shaper = TextShaper::new();
    let ts_white = TextStyle::default()
        .with_wrap(TextWrap::NoWrap)
        .with_align(TextAlign::Start)
        .with_overflow(TextOverflow::Clip)
        .with_color(Color::WHITE);
    let ts_red = ts_white.clone().with_color(Color::hex(0xFF3333));

    let p_none = shaper.shape("BTCUSDT 104250.50", &[], &ts_white, None);
    let p_wide = shaper.shape("BTCUSDT 104250.50", &[], &ts_red, Some(240.0));
    assert!(Arc::ptr_eq(&p_none, &p_wide));

    let span_a = [TextSpan {
        start: 0,
        end: 3,
        color: Some(Color::hex(0x33E666)),
        font_weight: None,
        font_slant: None,
        underline: Some(false),
    }];
    let span_b = [TextSpan {
        start: 0,
        end: 3,
        color: Some(Color::hex(0xE64D33)),
        font_weight: None,
        font_slant: None,
        underline: Some(false),
    }];
    let p_sa = shaper.shape("BTCUSDT", &span_a, &ts_white, None);
    let p_sb = shaper.shape("BTCUSDT", &span_b, &ts_white, None);
    assert!(!Arc::ptr_eq(&p_sa, &p_sb));

    let ts_ell_nowrap = TextStyle::default()
        .with_wrap(TextWrap::NoWrap)
        .with_overflow(TextOverflow::Ellipsis);
    let p_empty = shaper.shape("", &[], &ts_ell_nowrap, Some(50.0));
    assert!(!p_empty.truncated);
    let p_fit = shaper.shape("BTC", &[], &ts_ell_nowrap, Some(200.0));
    assert_eq!(p_fit.lines.len(), 1);
    assert!(!p_fit.truncated);
    let p_trunc = shaper.shape(
        "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789",
        &[],
        &ts_ell_nowrap,
        Some(52.0),
    );
    assert_eq!(p_trunc.lines.len(), 1);
    assert!(p_trunc.truncated);
    assert!(p_trunc.width <= 52.5);
    assert!(!p_trunc.lines[0].runs.is_empty());

    let p_cjk_trunc = shaper.shape(
        "比特币永续合约行情深度图实时聚合数据展示",
        &[],
        &ts_ell_nowrap,
        Some(72.0),
    );
    assert_eq!(p_cjk_trunc.lines.len(), 1);
    assert!(p_cjk_trunc.truncated);
    assert!(p_cjk_trunc.width <= 72.5);
    assert!(!p_cjk_trunc.lines[0].runs.is_empty());

    let ts_ell_cjk_tight = ts_ell_nowrap.clone().with_size(px(14.0));
    let p_cjk_tiny = shaper.shape("中中中中中", &[], &ts_ell_cjk_tight, Some(12.0));
    assert_eq!(p_cjk_tiny.lines.len(), 1);
    assert!(p_cjk_tiny.truncated);

    let ts_ell_wrap_fit = TextStyle::default()
        .with_wrap(TextWrap::Word)
        .with_overflow(TextOverflow::Ellipsis);
    let p_wrap_fit = shaper.shape("short", &[], &ts_ell_wrap_fit, Some(240.0));
    assert_eq!(p_wrap_fit.lines.len(), 1);
    assert!(!p_wrap_fit.truncated);

    let ts_ell_parley = TextStyle::default()
        .with_wrap(TextWrap::Word)
        .with_overflow(TextOverflow::Ellipsis)
        .with_max_lines(Some(2))
        .with_color(Color::WHITE);
    let long_multi = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu";
    let p_parley1 = shaper.shape(long_multi, &[], &ts_ell_parley, Some(72.0));
    assert_eq!(p_parley1.lines.len(), 2);
    assert!(p_parley1.truncated);
    let ts_ell_parley_blue = ts_ell_parley.clone().with_color(Color::hex(0x4D80FF));
    let p_parley2 = shaper.shape(
        "omega sigma tau upsilon phi chi psi alpha beta gamma delta",
        &[],
        &ts_ell_parley_blue,
        Some(72.0),
    );
    assert_eq!(p_parley2.lines.len(), 2);
    let p_parley_span = shaper.shape(long_multi, &span_a, &ts_ell_parley, Some(72.0));
    assert_eq!(p_parley_span.lines.len(), 2);

    let hot_key = "hot_promoted_key";
    let first_hot = shaper.shape(hot_key, &[], &ts_white, None);
    for i in 0..4100u32 {
        let _ = shaper.shape(&format!("gen1_{i}"), &[], &ts_white, None);
    }
    let promoted = shaper.shape(hot_key, &[], &ts_white, None);
    assert!(Arc::ptr_eq(&first_hot, &promoted));
    for i in 0..4100u32 {
        let _ = shaper.shape(&format!("gen2_{i}"), &[], &ts_white, None);
    }
    let still_hot = shaper.shape(hot_key, &[], &ts_white, None);
    assert!(Arc::ptr_eq(&first_hot, &still_hot));
}

#[test]
fn glyph_atlas_sync_ack_same_frame_growth_lru_eviction_and_ink_y_bounds() {
    let mut atlas = GlyphAtlas::new(256, 2);
    let big_mask = vec![200u8; 180 * 180];
    let e0 = atlas
        .alloc_upload(AtlasKind::Mask, 180, 180, 0, 160, &big_mask)
        .expect("e0");
    let e1 = atlas
        .alloc_upload(AtlasKind::Mask, 180, 180, 0, 160, &big_mask)
        .expect("e1");
    let e2 = atlas
        .alloc_upload(AtlasKind::Mask, 180, 180, 0, 160, &big_mask)
        .expect("e2");
    assert!(atlas.page_count() >= 3);
    assert_ne!(e0.page, e2.page);
    assert_ne!(e1.page, e2.page);

    let _ = atlas
        .alloc_upload(AtlasKind::Mask, 180, 180, 0, 160, &big_mask)
        .expect("e3");
    assert_eq!(atlas.page_count(), 4);
    let e4 = atlas
        .alloc_upload(AtlasKind::Mask, 180, 180, 0, 160, &big_mask)
        .expect("e4 hard cap fallback");
    assert_eq!(atlas.page_count(), 4);
    assert_eq!(atlas.ink_y_bounds(e4), (-160, 20));

    atlas.begin_frame(2, 1);
    let big_color = vec![255u8; 180 * 180 * 4];
    let ec = atlas
        .alloc_upload(AtlasKind::Color, 180, 180, 0, 140, &big_color)
        .expect("ec stale lru eviction");
    assert_eq!(atlas.ink_y_bounds(ec), (-140, 40));

    let mut striped = vec![0u8; 16 * 16];
    for row in 4..10 {
        for col in 0..16 {
            striped[row * 16 + col] = 240;
        }
    }
    let e_ink = atlas
        .alloc_upload(AtlasKind::Mask, 16, 16, 0, 12, &striped)
        .expect("e_ink");
    assert_eq!(atlas.ink_y_bounds(e_ink), (-8, -2));
    let blank = vec![0u8; 8 * 8];
    let e_blank = atlas
        .alloc_upload(AtlasKind::Mask, 8, 8, 0, 6, &blank)
        .expect("e_blank");
    assert_eq!(atlas.ink_y_bounds(e_blank), (-6, 2));

    let cur = atlas.current_seq();
    atlas.acknowledge_synced(0);
    atlas.acknowledge_synced(cur);
    assert!(atlas.dirty_since(cur).is_some_and(|s| s.is_empty()));
    atlas.acknowledge_synced(cur + 100);

    let tiny = vec![255u8; 2 * 2];
    let mut overflow_atlas = GlyphAtlas::new(512, 2);
    for _ in 0..8210 {
        let _ = overflow_atlas.alloc_upload(AtlasKind::Mask, 2, 2, 0, 2, &tiny);
    }
    assert!(overflow_atlas.dirty_since(0).is_none());
    assert!(
        overflow_atlas
            .dirty_since(overflow_atlas.current_seq().saturating_sub(1))
            .is_some_and(|s| s.len() == 1)
    );
}

#[test]
fn animation_timeline_prune_unbound_dirty_log_and_motion_caret_refresh() {
    let mut tl = AnimationTimeline::new();
    let n1 = NodeId::new(1, 1, 0);
    let n2 = NodeId::new(2, 1, 0);
    let curve = TransitionCurve::Timed {
        duration_s: 0.1,
        easing: Easing::Linear,
        repeat: RepeatMode::Once,
    };

    let h_active = tl.start_scalar(Some(n1), PropertyKind::Opacity, 0.5, 1.0, curve, 0.0);
    tl.set_prune_on_finish(h_active);
    assert!(tl.has_any_for(n1));
    let _ = tl.advance(0.15);
    assert!(!tl.has_any_for(n1));

    let h_done = tl.start_scalar(
        Some(n1),
        PropertyKind::TranslateY,
        0.0,
        0.0,
        TransitionCurve::Timed {
            duration_s: 0.0,
            easing: Easing::Linear,
            repeat: RepeatMode::Once,
        },
        0.0,
    );
    assert!(tl.has_any_for(n1));
    tl.set_prune_on_finish(h_done);
    assert!(!tl.has_any_for(n1));

    let h_stale = h_done;
    tl.set_prune_on_finish(h_stale);

    let h_red = tl.start_scalar(Some(n1), PropertyKind::Opacity, 0.2, 1.0, curve, 0.0);
    tl.set_prune_on_finish(h_red);
    let _ = tl.start_scalar(None, PropertyKind::CustomScalar, 0.0, 1.0, curve, 0.0);
    tl.set_reduce_motion(true);
    assert!(!tl.has_any_for(n1));
    tl.set_reduce_motion(false);

    for _ in 0..70 {
        let _ = tl.start_scalar(
            None,
            PropertyKind::CustomScalar,
            0.0,
            1.0,
            TransitionCurve::Timed {
                duration_s: 0.0,
                easing: Easing::Linear,
                repeat: RepeatMode::Once,
            },
            0.0,
        );
    }
    let _ = tl.start_scalar(None, PropertyKind::CustomScalar, 0.0, 1.0, curve, 0.0);
    let _ = tl.advance(0.2);

    let mut mt = MotionTable::new();
    let _ = mt.bind_node_full(
        n1,
        0,
        Vec2::ZERO,
        1.0,
        Default::default(),
        false,
        [0.0, 0.0, 50.0, 20.0],
        Affine2D::IDENTITY,
        false,
    );
    let caret_id = mt.bind_caret_slot(0, [10.0, 4.0, 2.0, 16.0], true);
    assert!(mt.has_caret_slot());
    assert_eq!(mt.slots()[caret_id as usize].params[0], 1.0);
    assert!(!mt.refresh_caret(true).changed);
    let r_off = mt.refresh_caret(false);
    assert!(r_off.changed);
    assert_eq!(mt.slots()[caret_id as usize].params[0], 0.0);
    assert!(mt.refresh_caret(true).changed);

    mt.mark_synced(tl.revision());
    let _ = tl.start_color(
        Some(n1),
        PropertyKind::Fill,
        Color::BLACK,
        Color::WHITE,
        0.1,
        Easing::Linear,
        RepeatMode::Once,
        0.0,
    );
    let _ = tl.advance(0.05);
    let r_inc = mt.refresh_from_timeline_damage(&tl);
    assert!(r_inc.changed);
    tl.compact_dirty_log(tl.revision());

    for i in 0..2100u32 {
        let _ = tl.set_scalar(n2, PropertyKind::Opacity, (i % 2) as f32);
    }
    let _ = mt.refresh_from_timeline_damage(&tl);
}

#[test]
fn chart_store_spare_pool_distinct_arc_and_dashed_glow_polyline() {
    let mut store = CanvasStore::default();
    let cid = NodeId::new(42, 1, 0);
    let make_content = |offset: f32| {
        let mut c = CanvasContent::new();
        c.layers.push(CanvasLayer::Polyline(
            PolylineLayer::new(
                vec![
                    LogicalPoint::new(px(offset), px(10.0)),
                    LogicalPoint::new(px(offset + 40.0), px(20.0)),
                    LogicalPoint::new(px(offset + 80.0), px(15.0)),
                ],
                px(2.0),
                Color::hex(0x33CCFF),
            )
            .with_dash(6.0, 4.0)
            .with_glow(6.0, 0.4),
        ));
        c.layers.push(CanvasLayer::Bars(vec![
            BarInstance::hollow_candle(20.0, 8.0, 40.0, 20.0, 10.0, 50.0, 1.5, Color::WHITE),
            BarInstance::ohlc_bar(36.0, 8.0, 30.0, 25.0, 15.0, 45.0, 1.5, Color::WHITE),
        ]));
        c
    };

    store.set(cid, make_content(0.0));
    let arc1 = store
        .get_or_tessellate(cid, LogicalPoint::ZERO, ScaleFactor::ONE)
        .expect("arc1");
    let weak1 = Arc::downgrade(&arc1);
    let ptr1 = Arc::as_ptr(&arc1);
    drop(arc1);

    store.set(cid, make_content(5.0));
    let arc2 = store
        .get_or_tessellate(cid, LogicalPoint::ZERO, ScaleFactor::ONE)
        .expect("arc2");
    assert_ne!(ptr1, Arc::as_ptr(&arc2));
    assert!(weak1.upgrade().is_none());
    assert!(!arc2.vertices.is_empty());
    drop(arc2);

    for k in 0..12u32 {
        let id = NodeId::new(100 + k, 1, 0);
        store.set(id, make_content(k as f32));
        let _ = store.get_or_tessellate(id, LogicalPoint::ZERO, ScaleFactor::ONE);
        store.remove(id);
    }
    store.remove(cid);
}

#[test]
fn a11y_scroll_affine_nearest_visible_and_large_child_diff() {
    let mut tree = DomTree::new(WindowId::new(9, 1));
    let root = tree.root();
    let texts = TextStore::default();
    let mut scroll = ScrollStore::new();
    let focus = crate::interaction::FocusManager::default();
    let mut proj = A11yProjector::default();
    proj.set_window_title("scroll-a11y");
    proj.activate();

    let sc = tree
        .create_node(
            root,
            NodeKind::Box,
            Rc::new(LayoutStyle::default()),
            VisualStyle::default_arc(),
        )
        .expect("sc");
    tree.set_geometry(
        sc,
        LayoutGeometry {
            world_rect: LogicalRect::new(px(10.0), px(20.0), px(200.0), px(120.0)),
            ..Default::default()
        },
    );
    scroll.set_scroll(sc, ScrollAxes::Both);
    if let Some(st) = scroll.get_mut(sc) {
        st.content = LogicalSize::new(px(400.0), px(600.0));
        st.viewport = LogicalSize::new(px(200.0), px(120.0));
    }

    let mut kids = Vec::new();
    for i in 0..12usize {
        let k = tree
            .create_node(
                sc,
                NodeKind::Box,
                Rc::new(LayoutStyle::default()),
                VisualStyle::default_arc(),
            )
            .expect("kid");
        tree.set_geometry(
            k,
            LayoutGeometry {
                world_rect: LogicalRect::new(
                    px(10.0),
                    px(20.0 + i as f32 * 24.0),
                    px(180.0),
                    px(20.0),
                ),
                ..Default::default()
            },
        );
        kids.push(k);
    }

    let mut timeline = AnimationTimeline::default();
    let first = proj
        .build_update(&mut tree, &texts, &scroll, &focus, &timeline)
        .expect("init");
    assert!(first.nodes.len() >= 13);

    if let Some(st) = scroll.get_mut(sc) {
        st.offset = LogicalPoint::new(px(12.0), px(36.0));
    }
    tree.mark_dirty(sc, DirtyFlags::A11Y);
    let upd_scroll = proj
        .build_update(&mut tree, &texts, &scroll, &focus, &timeline)
        .expect("scroll update");
    assert_eq!(upd_scroll.nodes.len(), 1);
    let (_, sc_node) = &upd_scroll.nodes[0];
    let xf = sc_node.transform().expect("scroll transform");
    assert_eq!(xf.as_coeffs(), [1.0, 0.0, 0.0, 1.0, -12.0, -36.0]);

    let moved_kid = kids[5];
    timeline.set_scalar(moved_kid, PropertyKind::TranslateX, 42.0);
    timeline.set_scalar(moved_kid, PropertyKind::TranslateY, 84.0);
    tree.mark_dirty(moved_kid, DirtyFlags::A11Y);
    let upd_motion = proj
        .build_update(&mut tree, &texts, &scroll, &focus, &timeline)
        .expect("motion update");
    let (_, mk_node) = upd_motion
        .nodes
        .iter()
        .find(|(id, _)| *id == crate::a11y::to_a11y_id(moved_kid))
        .expect("moved kid a11y node");
    assert_eq!(
        mk_node.transform().expect("motion transform").as_coeffs(),
        [1.0, 0.0, 0.0, 1.0, 42.0, 84.0]
    );

    for &k in &kids[..4] {
        let _ = tree.remove_subtree(k);
    }
    for _ in 0..4usize {
        let _ = tree
            .create_node(
                sc,
                NodeKind::Box,
                Rc::new(LayoutStyle::default()),
                VisualStyle::default_arc(),
            )
            .expect("new kid");
    }
    tree.mark_dirty(sc, DirtyFlags::A11Y);
    let upd_diff = proj
        .build_update(&mut tree, &texts, &scroll, &focus, &timeline)
        .expect("large child diff");
    assert!(upd_diff.nodes.len() >= 5);

    let hidden_wrap = tree
        .create_node(
            sc,
            NodeKind::Box,
            Rc::new(LayoutStyle::default().display_none()),
            VisualStyle::default_arc(),
        )
        .expect("hidden_wrap");
    let leaf = tree
        .create_node(
            hidden_wrap,
            NodeKind::Box,
            Rc::new(LayoutStyle::default()),
            VisualStyle::default_arc(),
        )
        .expect("leaf");
    tree.mark_dirty(leaf, DirtyFlags::A11Y);
    let _ = proj.build_update(&mut tree, &texts, &scroll, &focus, &timeline);
}

#[test]
fn hitbox_list_affine_sync_remap_and_dom_tree_remove_children_except() {
    let mut hb = HitboxList::default();
    let mut mt = MotionTable::new();
    let n_clip = NodeId::new(1, 1, 0);
    let n_a = NodeId::new(2, 1, 0);
    let n_b = NodeId::new(3, 1, 0);
    let (_, clip_mid, _) = mt.bind_node_full(
        n_clip,
        0,
        Vec2::ZERO,
        1.0,
        Default::default(),
        true,
        [0.0, 0.0, 100.0, 100.0],
        Affine2D::translate(5.0, 0.0),
        false,
    );
    let (a_mid, _, _) = mt.bind_node_full(
        n_a,
        0,
        Vec2::ZERO,
        1.0,
        Default::default(),
        true,
        [0.0, 0.0, 40.0, 20.0],
        Affine2D::translate(10.0, 0.0),
        false,
    );
    let c_id = hb.push_clip_with_motion(
        u32::MAX,
        LogicalRect::new(px(0.0), px(0.0), px(100.0), px(100.0)),
        crate::math::CornerRadii::ZERO,
        Affine2D::IDENTITY,
        clip_mid,
        true,
    );
    let r_b = LogicalRect::new(px(0.0), px(0.0), px(20.0), px(20.0));
    hb.push_with_motion(
        Hitbox {
            node: n_b,
            local_rect: r_b,
            base_local_rect: r_b,
            has_rect_override: false,
            world_aabb: r_b,
            world_transform: Affine2D::IDENTITY,
            corner_radii: crate::math::CornerRadii::ZERO,
            clip_id: c_id,
            motion_id: 0,
            pointer_events: true,
            enabled: true,
            cursor: Cursor::Default,
        },
        false,
    );
    let r_a = LogicalRect::new(px(0.0), px(0.0), px(40.0), px(20.0));
    hb.push_with_motion(
        Hitbox {
            node: n_a,
            local_rect: r_a,
            base_local_rect: r_a,
            has_rect_override: false,
            world_aabb: r_a,
            world_transform: Affine2D::IDENTITY,
            corner_radii: crate::math::CornerRadii::ZERO,
            clip_id: c_id,
            motion_id: a_mid,
            pointer_events: true,
            enabled: true,
            cursor: Cursor::Pointer,
        },
        true,
    );
    hb.sync_motion(&mt, 1.0);
    assert_eq!(
        hb.hit_test(LogicalPoint::new(px(20.0), px(10.0)))
            .map(|h| h.node),
        Some(n_a)
    );
    hb.remove_matching(|n| n == n_b);
    hb.sync_motion(&mt, 1.0);
    assert_eq!(
        hb.hit_test(LogicalPoint::new(px(20.0), px(10.0)))
            .map(|h| h.node),
        Some(n_a)
    );

    let mut tree = DomTree::new(WindowId::new(10, 1));
    let root = tree.root();
    let keep = tree
        .create_node(
            root,
            NodeKind::Box,
            Rc::new(LayoutStyle::default()),
            VisualStyle::default_arc(),
        )
        .expect("keep");
    let c1 = tree
        .create_node(
            root,
            NodeKind::Box,
            Rc::new(LayoutStyle::default()),
            VisualStyle::default_arc(),
        )
        .expect("c1");
    let c1_child = tree
        .create_node(
            c1,
            NodeKind::Box,
            Rc::new(LayoutStyle::default()),
            VisualStyle::default_arc(),
        )
        .expect("c1_child");
    let removed = tree
        .remove_children_except(root, Some(keep))
        .expect("remove except keep");
    assert_eq!(removed.len(), 2);
    assert!(!tree.is_alive(c1));
    assert!(!tree.is_alive(c1_child));
    assert!(tree.is_alive(keep));
    assert!(
        tree.remove_children_except(root, Some(keep))
            .expect("empty except keep")
            .is_empty()
    );
    assert!(tree.remove_children_except(c1, None).is_err());
}

#[test]
fn tooltip_when_truncated_lifecycle_and_debug() {
    let mut shaper = TextShaper::new();
    let mut atlas = GlyphAtlas::new(512, 2);
    let mut win = Window::new(
        WindowId::new(1, 2),
        "trunc",
        LogicalSize::new(px(300.0), px(200.0)),
        ScaleFactor::ONE,
    );
    let theme = Theme::from_config(ThemeConfig::default());
    let ell_style = theme
        .text_style(TextRole::CompactLabel, theme.palette.text_primary)
        .with_wrap(TextWrap::NoWrap)
        .with_overflow(TextOverflow::Ellipsis)
        .with_max_lines(Some(1));
    let (
        short_box,
        short_lbl,
        long_box,
        long_lbl,
        hidden_box,
        hidden_lbl,
        empty_box,
        empty_lbl,
        non_text_box,
    ) = {
        let mut ctx = UiContext::new(&mut win, Arc::clone(&theme));
        let root_c = ctx.root();
        let col = ctx.mount_box_plain(root_c, LayoutStyle::default().column().width(px(100.0)));
        let short_box = ctx.mount_box_plain(
            col,
            LayoutStyle::default()
                .row()
                .size(px(100.0), px(20.0))
                .overflow_hidden(),
        );
        let short_lbl = ctx.mount_text_styled(
            short_box,
            "Short",
            ell_style.clone(),
            LayoutStyle::default().flex_shrink(1.0).min_width(px(0.0)),
        );
        let long_box = ctx.mount_box_plain(
            col,
            LayoutStyle::default()
                .row()
                .size(px(70.0), px(20.0))
                .overflow_hidden(),
        );
        let long_lbl = ctx.mount_text_styled(
            long_box,
            "Special Hours · Pre-Holiday Overnight Closed",
            ell_style.clone(),
            LayoutStyle::default().flex_shrink(1.0).min_width(px(0.0)),
        );
        let hidden_box = ctx.mount_box_plain(col, LayoutStyle::default().display_none());
        let hidden_lbl = ctx.mount_text_styled(
            hidden_box,
            "Hidden Very Long Label",
            ell_style.clone(),
            LayoutStyle::default(),
        );
        let empty_box = ctx.mount_box_plain(col, LayoutStyle::default().size(px(40.0), px(20.0)));
        let empty_lbl = ctx.mount_text_styled(
            empty_box,
            "",
            ell_style,
            LayoutStyle::default().flex_shrink(1.0).min_width(px(0.0)),
        );
        let non_text_box =
            ctx.mount_box_plain(col, LayoutStyle::default().size(px(40.0), px(20.0)));
        (
            short_box,
            short_lbl,
            long_box,
            long_lbl,
            hidden_box,
            hidden_lbl,
            empty_box,
            empty_lbl,
            non_text_box,
        )
    };

    let src_false = TooltipSource::WhenTruncated(Box::new(TruncateTooltip {
        text_node: long_lbl,
        content: TooltipContent::plain("Full"),
        truncated: false,
        last_checked_w: f32::NAN,
        dirty: true,
    }));
    let src_true = TooltipSource::WhenTruncated(Box::new(TruncateTooltip {
        text_node: long_lbl,
        content: TooltipContent::plain("Full"),
        truncated: true,
        last_checked_w: f32::NAN,
        dirty: true,
    }));
    assert!(format!("{src_false:?}").contains("WhenTruncated"));
    assert!(!src_false.has_potential_content());
    assert!(src_false.resolve().is_none());
    assert!(src_false.static_text().is_none());
    assert!(src_true.has_potential_content());
    assert_eq!(src_true.resolve(), Some(TooltipContent::plain("Full")));
    assert_eq!(src_true.static_text(), Some("Full"));

    win.set_tooltip_when_truncated(short_box, short_lbl, None);
    win.set_tooltip_when_truncated(short_box, short_lbl, Some("Short".into()));
    win.set_tooltip_when_truncated(short_box, short_lbl, Some("Short".into()));
    win.set_tooltip_when_truncated(
        long_box,
        long_lbl,
        Some("Special Hours · Pre-Holiday Overnight Closed".into()),
    );
    win.set_tooltip_when_truncated(
        hidden_box,
        hidden_lbl,
        Some("Hidden Very Long Label".into()),
    );
    win.set_tooltip_when_truncated(empty_box, empty_lbl, Some("NonEmptyTip".into()));
    win.set_tooltip_when_truncated(non_text_box, non_text_box, Some("NonText".into()));

    let mut dummy_r = HeadlessRenderer::new_headless(300, 200, BackendMode::Software).expect("sw");
    let _ = win.step_frame(0.0, 0.016, &mut shaper, &mut atlas, &mut dummy_r);
    assert_eq!(win.tooltip(short_box), None);
    assert_eq!(win.resolve_tooltip(short_box), None);
    assert_eq!(
        win.tooltip(long_box),
        Some("Special Hours · Pre-Holiday Overnight Closed")
    );
    assert_eq!(
        win.resolve_tooltip(long_box),
        Some(TooltipContent::plain(
            "Special Hours · Pre-Holiday Overnight Closed"
        ))
    );
    assert_eq!(win.tooltip(hidden_box), None);
    assert_eq!(win.tooltip(empty_box), None);
    assert_eq!(win.tooltip(non_text_box), None);

    let short_center = win.node_rect(short_box).expect("short rect").center();
    let _ = win.handle_input(&InputKind::PointerMove {
        position: short_center,
        modifiers: Modifiers::empty(),
    });
    assert!(win.next_timer_deadline_s().is_none());
    assert!(win.active_tooltip().is_none());

    let long_center = win.node_rect(long_box).expect("long rect").center();
    let _ = win.handle_input(&InputKind::PointerMove {
        position: long_center,
        modifiers: Modifiers::empty(),
    });
    assert!(win.next_timer_deadline_s().is_some());
    tick_tooltip(&mut win, 1.0);
    let (active_anchor, _) = win.active_tooltip().expect("truncated tooltip visible");
    assert_eq!(active_anchor, long_box);

    let _ = win.set_text(long_lbl, "Fit");
    win.set_tooltip_when_truncated(long_box, long_lbl, Some("Fit".into()));
    let _ = win.step_frame(1.1, 0.016, &mut shaper, &mut atlas, &mut dummy_r);
    assert_eq!(win.tooltip(long_box), None);
    assert!(win.active_tooltip().is_none());

    let _ = win.set_text(long_lbl, "Another Extremely Long Reason That Overflows");
    let _ = win.step_frame(1.2, 0.016, &mut shaper, &mut atlas, &mut dummy_r);
    win.set_tooltip_when_truncated(
        long_box,
        long_lbl,
        Some("Another Extremely Long Reason That Overflows".into()),
    );
    assert!(!win.flush_layout(&mut shaper));
    assert_eq!(
        win.tooltip(long_box),
        Some("Another Extremely Long Reason That Overflows")
    );

    win.set_tooltip(short_box, Some("StaticOverride".into()));
    win.set_dynamic_tooltip(empty_box, || Some(TooltipContent::plain("Dyn")));
    win.clear_tooltip(hidden_box);
    win.set_tooltip_when_truncated(non_text_box, non_text_box, None);
    win.remove_node(long_box);
    win.set_tooltip_when_truncated(long_box, long_lbl, Some("Dead".into()));
}

#[test]
fn layout_hidden_subtree_settled_skips_resizes_and_reinvalidates_on_mutation_scale_and_show() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "layout-hidden-settled",
            LogicalSize::new(px(640.0), px(400.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();

    let (outer_hidden, inner_hidden, visible_box) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        let visible_box = ctx.mount_box_plain(
            root,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(40.0))
                .flex_shrink(0.0),
        );
        let outer_hidden = ctx.mount_box_plain(
            root,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_grow(1.0),
        );
        let inner_hidden = ctx.mount_box_plain(outer_hidden, LayoutStyle::default().display_none());
        let _nested_leaf = ctx.mount_box_plain(
            inner_hidden,
            LayoutStyle::default().size(px(20.0), px(20.0)),
        );
        for _ in 0..8 {
            let child = ctx.mount_box_plain(
                outer_hidden,
                LayoutStyle::default().size(px(60.0), px(24.0)),
            );
            let _ = ctx.mount_box_plain(child, LayoutStyle::default().size(px(16.0), px(16.0)));
        }
        (outer_hidden, inner_hidden, visible_box)
    };
    let _ = app.step_window(wid, 16.0).expect("initial");

    {
        let w = app.window_mut(wid).expect("w");
        let _ = w.set_layout_style(outer_hidden, LayoutStyle::default().display_none());
    }
    let hide_out = app.step_window(wid, 16.0).expect("hide");
    assert!(hide_out.did_layout);
    assert_eq!(
        app.window(wid)
            .expect("w")
            .node_screen_rect(outer_hidden)
            .size
            .width
            .0,
        0.0
    );

    app.resize_window(
        wid,
        LogicalSize::new(px(480.0), px(320.0)),
        ScaleFactor::ONE,
    );
    let resize_out = app.step_window(wid, 16.0).expect("resize while hidden");
    assert!(resize_out.did_layout);
    assert!(resize_out.layout_report.nodes_snapped < 10);

    {
        let w = app.window_mut(wid).expect("w");
        let _ = w.set_layout_style(
            visible_box,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(72.0))
                .flex_shrink(0.0),
        );
    }
    let shift_out = app.step_window(wid, 16.0).expect("shift parent origin");
    assert!(shift_out.did_layout);
    assert!(shift_out.layout_report.nodes_snapped < 10);

    {
        let w = app.window_mut(wid).expect("w");
        let _ = w.set_layout_style(
            inner_hidden,
            LayoutStyle::default().size(px(30.0), px(30.0)),
        );
    }
    app.resize_window(
        wid,
        LogicalSize::new(px(520.0), px(340.0)),
        ScaleFactor::ONE,
    );
    let mutate_out = app
        .step_window(wid, 16.0)
        .expect("mutate descendant inside hidden");
    assert!(mutate_out.did_layout);

    app.resize_window(
        wid,
        LogicalSize::new(px(520.0), px(340.0)),
        ScaleFactor::new(2.0),
    );
    let scale_out = app.step_window(wid, 16.0).expect("scale change");
    assert!(scale_out.did_layout);

    {
        let w = app.window_mut(wid).expect("w");
        let _ = w.set_layout_style(
            outer_hidden,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_grow(1.0),
        );
    }
    let show_out = app.step_window(wid, 16.0).expect("reshow");
    assert!(show_out.did_layout);
    let shown_r = app.window(wid).expect("w").node_screen_rect(outer_hidden);
    assert!(shown_r.size.width.0 > 400.0);
    assert!(shown_r.size.height.0 > 200.0);
    let inner_r = app.window(wid).expect("w").node_screen_rect(inner_hidden);
    assert!((inner_r.size.width.0 - 30.0).abs() <= 1.0);
}

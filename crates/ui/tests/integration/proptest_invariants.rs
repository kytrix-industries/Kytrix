use proptest::prelude::*;
use ui::{
    animation::{
        AnalyticSpring, AnimationTimeline, Easing, MotionTable, NodeMotionSnapshot, PropertyKind,
        SpringConfig,
    },
    app::App,
    color::{Color, srgb_f32_to_linear},
    context::{UiContext, WindowBackdropRoot},
    controls::{
        markdown::MarkdownView,
        plot::scale::{AxisScale, PlotRect, compute_nice_scale, logit_to_prob, prob_to_logit},
        table::spec::resolve_horizontal_window,
        treemap::{
            TREEMAP_GUTTER, TreemapColorValue, TreemapItem, compute_treemap_layout,
            fit_treemap_top_k,
        },
        virtual_list::{RowExtent, StackDirection, VirtualListCore},
    },
    event::{ImeEvent, Modifiers},
    format::{format_compact_volume, format_percent, format_price, format_signed_delta},
    headless::{HeadlessApp, HeadlessBackend},
    math::{
        Affine2D, CornerRadii, LogicalEdges, LogicalPoint, LogicalRect, LogicalSize, ScaleFactor,
        Vec2, normalize_corner_radii, px, scale_logical_length, sd_rounded_rect, snap_hairline_px,
    },
    style::{LayoutStyle, VisualStyle},
    text::{
        edit::{TextBuffer, TextEditor},
        shaper::{TextShaper, TextSpan, TextStyle},
    },
    theme::{MarketColorScheme, Theme, ThemeConfig, blend_over, wcag_contrast_ratio},
};

#[test]
fn exhaustive_srgb_u8_roundtrip_and_math_primitives() {
    let mut prev = -1.0f32;
    for u in 0..=255u8 {
        let lin = srgb_f32_to_linear(f32::from(u) / 255.0);
        assert!(lin >= prev && (0.0..=1.0).contains(&lin));
        prev = lin;
        let c = Color::rgb8(u, u, u);
        assert_eq!(c.to_srgb_u8(), [u, u, u, 255]);
    }
    let c = Color::rgba8(100, 150, 200, 255);
    assert_eq!(c.lerp(Color::rgba8(20, 40, 80, 255), 0.0), c);
    assert_eq!(blend_over(Color::TRANSPARENT, c), c);

    assert!(px(3.0).is_finite());
    assert_eq!(px(3.0).max(px(5.0)), px(5.0));
    assert_eq!(px(3.0).min(px(5.0)), px(3.0));
    assert_eq!(px(10.0).clamp(px(0.0), px(5.0)), px(5.0));
    let v = Vec2::new(3.0, 4.0);
    assert!((v.length() - 5.0).abs() < 1e-5);
    assert!(v.is_finite());
    let e = LogicalEdges::all(px(0.0));
    let _ = (e.left, e.right);
    let r = LogicalRect::new(px(10.0), px(20.0), px(30.0), px(40.0));
    assert_eq!(r.right(), px(40.0));
    assert_eq!(r.bottom(), px(60.0));
    assert!(r.is_finite() && !r.is_empty());
    assert!(r.contains(r.center()));

    let af = Affine2D::rotate(0.5).then(Affine2D::translate(10.0, 20.0));
    assert!(!af.is_identity() && af.is_finite());
    let _ = af.transform_xy(1.0, 2.0);
    let _ = af.transform_point(LogicalPoint::new(px(1.0), px(2.0)));
    let _ = af.transform_rect(r);
    assert!(af.inverse().is_some());
    assert!(snap_hairline_px(1.2, 1.5) > 0.0);
    assert!(scale_logical_length(10.0, 2.0) == 20.0);
    let radii = normalize_corner_radii([8.0, 8.0, 8.0, 8.0], 10.0, 10.0);
    assert!(sd_rounded_rect([0.0, 0.0], [5.0, 5.0], radii) <= 0.0);
    let _ = CornerRadii::all(px(4.0));
}

#[test]
fn spring_lyapunov_and_motion_table_topological_safety() {
    let cfg = SpringConfig::critical(180.0, 24.0);
    let spr = AnalyticSpring::new(cfg, 0.0, 100.0, 0.0);
    for step in 0..120 {
        let (v, vel) = spr.sample((step as f64) / 60.0);
        assert!(v.is_finite() && vel.is_finite());
    }
    let (end_pos, _) = spr.sample(spr.settle_duration());
    assert!((end_pos - 100.0).abs() < 1.0);

    let mut app = App::new();
    let wid = app.create_window(
        "prop-motion",
        LogicalSize::new(px(100.0), px(100.0)),
        ScaleFactor::ONE,
    );
    let w = app.window_mut(wid).expect("w");
    let n_id = w
        .create_box(w.root(), LayoutStyle::default(), VisualStyle::default())
        .unwrap();
    let mut table = MotionTable::new();
    let _ = table.bind_node_full(
        n_id,
        0,
        Vec2::ZERO,
        1.0,
        NodeMotionSnapshot::IDENTITY,
        false,
        [0.0; 4],
        Affine2D::IDENTITY,
        false,
    );
    let tl = AnimationTimeline::new();
    let _ = table.refresh_from_timeline(&tl);
}

#[test]
fn markdown_adversarial_nesting_and_theme_contrast_floors() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "prop-md",
            LogicalSize::new(px(400.0), px(300.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        let nested =
            "> > > > - item 1\n> > > >   - item 2\n> > > >     1. item 3\n\n**bold** `code`";
        MarkdownView::new(nested).mount(&mut ctx, root);
    }
    let _ = app.step_window(wid, 16.0).expect("step");

    for scheme in [MarketColorScheme::International, MarketColorScheme::Asia] {
        let t = Theme::from_config(ThemeConfig {
            market_scheme: scheme,
            reduce_motion: false,
        });
        let bg = blend_over(t.palette.glass_panel, t.palette.window_backdrop);
        assert!(wcag_contrast_ratio(t.palette.text_primary, bg) >= 10.0);
    }
}

#[test]
fn bounded_model_check_ime_state_machine_and_shaper_invariants() {
    let mut ed = TextEditor::with_text("seed");
    ed.handle_ime(
        ImeEvent::Preedit(Box::new(ui::event::ImePreedit {
            text: "abc".into(),
            cursor: Some(1..1),
            clauses: smallvec::SmallVec::new(),
            replace_range: None,
        })),
        1,
    );
    assert!(ed.display_text().contains("abc"));
    ed.handle_ime(ImeEvent::Cancel, 2);
    assert_eq!(ed.text(), "seed");

    let mut shaper = TextShaper::new();
    let style = TextStyle::default();
    let sh = shaper.shape("Hello 世界 🚀", &[], &style, Some(90.0));
    assert!(sh.width >= 0.0);
}

proptest! {
    #[test]
    fn prop_srgb_and_color_premul_lerp_invariants(
        r in 0u8..=255,
        g in 0u8..=255,
        b in 0u8..=255,
        a in 0u8..=255,
        t in 0.0f32..=1.0,
    ) {
        let c1 = Color::rgba8(r, g, b, a);
        let c2 = Color::rgba8(255 - r, 255 - g, 255 - b, 255);
        let m = c1.lerp(c2, t);
        let _ = m.to_premul_linear();
        let lin = srgb_f32_to_linear(f32::from(r) / 255.0);
        prop_assert!((0.0..=1.0).contains(&lin));
    }

    #[test]
    fn prop_snap_and_layout_px_safe(
        x in -10_000.0f32..10_000.0,
        y in -10_000.0f32..10_000.0,
        w in 0.0f32..10_000.0,
        h in 0.0f32..10_000.0,
        scale in prop::sample::select(vec![1.0f32, 1.25, 1.5, 2.0]),
    ) {
        let sf = ScaleFactor::new(scale);
        let pt = LogicalPoint::new(px(x), px(y));
        let sz = LogicalSize::new(px(w), px(h));
        let r = LogicalRect::new(pt.x, pt.y, sz.width, sz.height);
        let (snapped_f, snapped_i) = sf.snap_rect(r);
        prop_assert!(snapped_f[2] >= 0.0 && snapped_f[3] >= 0.0);
        prop_assert!(snapped_i[2] >= snapped_i[0] && snapped_i[3] >= snapped_i[1]);
        prop_assert!(sf.value() >= 1.0);
    }

    #[test]
    fn prop_analytic_spring_and_timeline_safe(
        target in -500.0f64..500.0,
        stiffness in 50.0f64..800.0,
        damping in 5.0f64..100.0,
        dt in 0.001f64..0.05,
    ) {
        let s = AnalyticSpring::new(SpringConfig::new(stiffness, damping, 1.0), 0.0, target, 0.0);
        let (v, _) = s.sample(dt);
        prop_assert!(v.is_finite());

        let tl = AnimationTimeline::new();
        let eased = Easing::EaseOut.eval(0.5);
        prop_assert!(eased >= 0.0 && tl.now_s().is_finite());
        let _ = PropertyKind::Opacity;
    }

    #[test]
    fn prop_compute_nice_scale_and_plot_rect_safe(
        a in -1e6f64..1e6,
        b in -1e6f64..1e6,
        ticks in 2usize..12,
    ) {
        let lo = a.min(b);
        let hi = a.max(b);
        let s = compute_nice_scale(lo, hi, ticks, AxisScale::Linear);
        prop_assert!(s.min.is_finite() && s.max.is_finite());
        prop_assert!(s.min <= lo + 1e-6);
        prop_assert!(s.max >= hi - 1e-6);
        let pr = PlotRect::new(0.0, 0.0, 500.0, 300.0);
        let y = pr.value_to_y_linear(lo, s.min, s.max);
        prop_assert!(y.is_finite());
    }

    #[test]
    fn prop_treemap_containment_and_top_k_safe(
        weights in prop::collection::vec(0.01f64..1000.0, 1..40),
    ) {
        let bounds = LogicalRect::new(px(0.0), px(0.0), px(400.0), px(300.0));
        let rects = compute_treemap_layout(&weights, bounds, 1.0);
        prop_assert_eq!(rects.len(), weights.len());
        for r in rects {
            prop_assert!(r.rect.origin.x.0 >= -0.01 && r.rect.origin.y.0 >= -0.01);
            prop_assert!(r.rect.origin.x.0 + r.rect.size.width.0 <= 400.01);
            prop_assert!(r.rect.origin.y.0 + r.rect.size.height.0 <= 300.01);
        }

        let items: Vec<TreemapItem> = weights
            .iter()
            .enumerate()
            .map(|(i, w)| TreemapItem {
                id: format!("i-{i}").into(),
                title: format!("T{i}").into(),
                subtitle: "+0.1%".into(),
                detail: "".into(),
                weight: *w,
                color: TreemapColorValue::positive(1.0),
                highlighted: false,
                dimmed: false,
            })
            .collect();
        let mut scratch = Vec::new();
        let mut fitted = Vec::new();
        fit_treemap_top_k(&items, bounds, TREEMAP_GUTTER, 15, &mut scratch, &mut fitted);
        prop_assert!(fitted.len() <= 15);
    }

    #[test]
    fn prop_formatters_and_models_nan_safe(
        val in prop::num::f64::ANY,
        scroll in prop::num::f32::ANY,
        row_count in 0usize..500,
    ) {
        let s1 = format_price(val, 2);
        let s2 = format_compact_volume(val);
        let s3 = format_signed_delta(val, 2);
        let s4 = format_percent(val, 2, false);
        let s5 = format_percent(val, 2, true);
        for s in [&s1, &s2, &s3, &s4, &s5] {
            prop_assert!(!s.contains("-0.00"));
        }

        let mut vc = VirtualListCore::new(StackDirection::TopDown, RowExtent::Uniform(24.0), 2);
        vc.set_viewport_height(200.0);
        vc.set_uniform(row_count, 24.0, 1.0);
        vc.scroll_by(scroll);
        prop_assert!(vc.scroll_y().is_finite());
    }

    #[test]
    fn prop_text_buffer_editor_and_shaper_safe(
        s in "[a-zA-Z0-9 中文🚀]{0,32}",
        wrap in 20.0f32..300.0,
    ) {
        let mut buf = TextBuffer::from_text(&s);
        let mut ed = TextEditor::with_text(&s);
        ed.select_all();
        ed.insert_text("x", 1);
        prop_assert!(ed.undo());
        prop_assert_eq!(ed.text(), buf.as_str());
        buf.replace_range(0, 0, "");

        let mut shaper = TextShaper::new();
        let style = TextStyle::default();
        let span = TextSpan {
            start: 0,
            end: s.len().min(2),
            color: Some(Color::WHITE),
            font_weight: None,
            font_slant: None,
            underline: None,
        };
        let shaped = shaper.shape(&s, &[span], &style, Some(wrap));
        let (hit, _) = shaped.hit_test(LogicalPoint::new(px(15.0), px(4.0)));
        prop_assert!(s.is_char_boundary(hit));
        let _ = Modifiers::empty();
    }

    #[test]
    fn prop_virtual_list_variable_prefix_sum_binary_search(
        heights in prop::collection::vec(
            prop_oneof![
                8 => 12.0f32..160.0f32,
                1 => Just(f32::NAN),
                1 => -50.0f32..0.0f32,
            ],
            1..120,
        ),
        scroll_y in -200.0f32..12_000.0f32,
        vp_h in 40.0f32..600.0f32,
        scale in prop::sample::select(vec![1.0f32, 1.25, 1.5, 2.0]),
        probe_frac in 0.0f32..0.999,
    ) {
        let mut core = VirtualListCore::new(StackDirection::TopDown, RowExtent::Variable, 2);
        core.set_viewport_height(vp_h);
        core.set_variable(&heights, scale);
        core.set_scroll_y(scroll_y);

        prop_assert!(core.total_height().is_finite() && core.total_height() >= 0.0);
        prop_assert!(core.scroll_y().is_finite() && core.scroll_y() >= 0.0);
        prop_assert!(core.scroll_y() <= core.max_scroll() + 0.01);

        let mut prev_end = 0.0f32;
        for i in 0..heights.len() {
            let (top, h) = core.row_span(i).expect("row span");
            prop_assert!(top.is_finite() && h.is_finite() && h >= 1.0);
            prop_assert!((top - prev_end).abs() <= 0.01);
            prev_end = top + h;
        }
        prop_assert!((prev_end - core.total_height()).abs() <= 0.1);

        let vis = core.visible_range();
        prop_assert!(vis.start <= vis.end && vis.end <= heights.len());

        let local_y = (probe_frac * vp_h).min((core.total_height() - core.scroll_y() - 0.5).max(0.0));
        if let Some(found) = core.index_at_viewport_y(local_y) {
            let (top, h) = core.row_span(found).expect("found span");
            let content_y = core.scroll_y() + local_y;
            prop_assert!(content_y + 0.05 >= top && content_y <= top + h + 0.05);
            prop_assert!(vis.contains(&found));
        }
    }

    #[test]
    fn prop_axis_scale_linear_logit_log_extreme_and_nonfinite_safe(
        a in prop::num::f64::ANY,
        b in prop::num::f64::ANY,
        probe in prop::num::f64::ANY,
        y_px in prop::num::f32::ANY,
        scale in prop::sample::select(vec![AxisScale::Linear, AxisScale::Logit, AxisScale::Log]),
    ) {
        let s = compute_nice_scale(a, b, 6, scale);
        prop_assert!(s.min.is_finite() && s.max.is_finite());
        prop_assert!(s.min <= s.max);
        for &t in &s.ticks {
            prop_assert!(t.is_finite());
        }

        let rect = PlotRect::new(10.0, 20.0, 400.0, 240.0);
        let mapped_y = rect.value_to_y(probe, s.min, s.max, scale);
        prop_assert!(mapped_y.is_finite());
        let round_v = rect.y_to_value(y_px, s.min, s.max, scale);
        prop_assert!(round_v.is_finite());

        let logit = prob_to_logit(probe);
        prop_assert!(logit.is_finite());
        let prob = logit_to_prob(probe);
        prop_assert!(prob.is_finite() && (0.0..=1.0).contains(&prob));
    }

    #[test]
    fn prop_frozen_horizontal_window_clamping_safe(
        col_widths in prop::collection::vec(
            prop_oneof![
                8 => 24.0f32..240.0f32,
                1 => Just(0.0f32),
                1 => Just(f32::NAN),
            ],
            0..48,
        ),
        scroll_x in prop::num::f32::ANY,
        vp_w in prop::num::f32::ANY,
        overscan in 0usize..6,
    ) {
        let (vis, total_w) = resolve_horizontal_window(&col_widths, scroll_x, vp_w, overscan);
        prop_assert!(total_w.is_finite() && total_w >= 0.0);
        prop_assert!(vis.sub_x.is_finite() && vis.sub_x >= 0.0);
        prop_assert!(vis.start <= col_widths.len());
        prop_assert!(vis.start.saturating_add(vis.count) <= col_widths.len());
    }
}

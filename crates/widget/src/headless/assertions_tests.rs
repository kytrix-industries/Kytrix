use ui::{
    animation::PropertyKind,
    canvas::{CanvasContent, CanvasLayer, PolylineLayer},
    headless::{HeadlessApp, HeadlessBackend},
    interaction::OverlayLayer,
    math::{LogicalEdges, LogicalPoint, LogicalSize, ScaleFactor, px},
    style::{Clip, GradientKind, GradientStyle, LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextContent, TextStyle},
    theme::{TextRole, Theme},
    tree::{CanvasNodeId, NodeId, TextNodeId, WindowId},
};

use crate::headless::assertions::{
    BarAnchor, ColAlign, assert_column_headers_aligned, assert_column_right_ink_aligned,
    assert_edge_anchored_bar, assert_no_visible_text_overlap, assert_no_zero_size_canvases,
    assert_rendered_text_integrity,
};

fn new_window(w: f32, h: f32) -> (HeadlessApp, WindowId) {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "assertions-test",
            LogicalSize::new(px(w), px(h)),
            ScaleFactor::ONE,
        )
        .expect("window");
    (app, win)
}

fn plain_style(theme: &Theme, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Body, theme.palette.text_primary);
    ts.align = align;
    ts
}

#[test]
fn rendered_text_integrity_passes_on_clean_layout_and_skips_hidden_or_separate_portals() {
    let theme = Theme::dark();
    let p = theme.palette;
    let (mut app, win) = new_window(640.0, 400.0);
    {
        let w = app.window_mut(win).expect("win");
        let root = w.root();
        let col = w
            .create_box(
                root,
                LayoutStyle::default()
                    .column()
                    .gap(px(0.0), px(8.0))
                    .padding(LogicalEdges::all(px(12.0))),
                VisualStyle::default().with_background(p.window_backdrop),
            )
            .expect("col");
        let pill = w
            .create_box(
                col,
                LayoutStyle::default()
                    .row()
                    .padding(LogicalEdges::xy(px(8.0), px(4.0)))
                    .align_center(),
                VisualStyle::default().with_background(p.control),
            )
            .expect("pill");
        let _t1 = w
            .create_text(
                pill,
                TextNodeId(1),
                LayoutStyle::default(),
                VisualStyle::default(),
                TextContent::styled("65.4%", plain_style(&theme, TextAlign::Start)),
            )
            .expect("t1");
        let hidden_txt = w
            .create_text(
                pill,
                TextNodeId(2),
                LayoutStyle::default().absolute().inset_xy(px(0.0), px(0.0)),
                VisualStyle::default(),
                TextContent::styled("HIDDEN_OVERLAP", plain_style(&theme, TextAlign::Start)),
            )
            .expect("hidden");
        w.set_motion_scalar(hidden_txt, PropertyKind::Opacity, 0.0);
        let popup = w.mount_in_portal(
            OverlayLayer::HoverCard,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(12.0), px(12.0))
                .padding(LogicalEdges::xy(px(8.0), px(4.0))),
            VisualStyle::default().with_background(p.glass_floating),
        );
        let _portal_txt = w
            .create_text(
                popup,
                TextNodeId(3),
                LayoutStyle::default(),
                VisualStyle::default(),
                TextContent::styled("Overlay 65.4%", plain_style(&theme, TextAlign::Start)),
            )
            .expect("portal_txt");
    }
    app.step_window(win, 16.6).expect("step");
    assert_rendered_text_integrity(&mut app, win);
    assert_no_visible_text_overlap(app.window(win).expect("win"));
}

#[test]
#[should_panic(expected = "zero-size paint-only text node")]
fn rendered_text_integrity_catches_zero_size_set_text_paint_only() {
    let theme = Theme::dark();
    let (mut app, win) = new_window(480.0, 300.0);
    let txt = {
        let w = app.window_mut(win).expect("win");
        let root = w.root();
        let pill = w
            .create_box(
                root,
                LayoutStyle::default()
                    .row()
                    .padding(LogicalEdges::xy(px(5.0), px(4.0)))
                    .align_center(),
                VisualStyle::default().with_background(theme.palette.control),
            )
            .expect("pill");
        w.create_text(
            pill,
            TextNodeId(1),
            LayoutStyle::default(),
            VisualStyle::default(),
            TextContent::styled("", plain_style(&theme, TextAlign::Start)),
        )
        .expect("txt")
    };
    app.step_window(win, 16.6).expect("step1");
    app.window_mut(win)
        .expect("win")
        .set_text_paint_only(txt, "65.4%");
    app.step_window(win, 16.6).expect("step2");
    assert_rendered_text_integrity(&mut app, win);
}

#[test]
#[should_panic(expected = "unclipped glyph horizontal overflow")]
fn rendered_text_integrity_catches_paint_only_width_overflow() {
    let theme = Theme::dark();
    let (mut app, win) = new_window(480.0, 300.0);
    let txt = {
        let w = app.window_mut(win).expect("win");
        let root = w.root();
        let host = w
            .create_box(
                root,
                LayoutStyle::default()
                    .row()
                    .padding(LogicalEdges::all(px(12.0))),
                VisualStyle::default(),
            )
            .expect("host");
        w.create_text(
            host,
            TextNodeId(1),
            LayoutStyle::default(),
            VisualStyle::default(),
            TextContent::styled("1%", plain_style(&theme, TextAlign::Start)),
        )
        .expect("txt")
    };
    app.step_window(win, 16.6).expect("step1");
    app.window_mut(win)
        .expect("win")
        .set_text_paint_only(txt, "$12,345,678.90 (+99.9%)");
    app.step_window(win, 16.6).expect("step2");
    assert_rendered_text_integrity(&mut app, win);
}

#[test]
#[should_panic(expected = "rendered glyphs escape unclipped background")]
fn rendered_text_integrity_catches_collapsed_pill_background_escape() {
    let theme = Theme::dark();
    let (mut app, win) = new_window(480.0, 300.0);
    {
        let w = app.window_mut(win).expect("win");
        let root = w.root();
        let pill = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(20.0), px(20.0))
                    .size(px(10.0), px(22.0)),
                VisualStyle::default().with_background(theme.palette.control),
            )
            .expect("pill");
        let _txt = w
            .create_text(
                pill,
                TextNodeId(1),
                LayoutStyle::default().size(px(80.0), px(18.0)),
                VisualStyle::default(),
                TextContent::styled("65.4% YES", plain_style(&theme, TextAlign::Start)),
            )
            .expect("txt");
    }
    app.step_window(win, 16.6).expect("step");
    assert_rendered_text_integrity(&mut app, win);
}

#[test]
#[should_panic(expected = "overlapping rendered glyphs")]
fn rendered_text_integrity_catches_gpu_translated_glyph_overlap() {
    let theme = Theme::dark();
    let (mut app, win) = new_window(480.0, 300.0);
    let b = {
        let w = app.window_mut(win).expect("win");
        let root = w.root();
        let row = w
            .create_box(
                root,
                LayoutStyle::default().row().gap(px(24.0), px(0.0)),
                VisualStyle::default(),
            )
            .expect("row");
        let _a = w
            .create_text(
                row,
                TextNodeId(1),
                LayoutStyle::default(),
                VisualStyle::default(),
                TextContent::styled("Alpha 100", plain_style(&theme, TextAlign::Start)),
            )
            .expect("a");
        w.create_text(
            row,
            TextNodeId(2),
            LayoutStyle::default(),
            VisualStyle::default(),
            TextContent::styled("Beta 200", plain_style(&theme, TextAlign::Start)),
        )
        .expect("b")
    };
    app.step_window(win, 16.6).expect("step1");
    app.window_mut(win)
        .expect("win")
        .set_motion_scalar(b, PropertyKind::TranslateX, -60.0);
    app.step_window(win, 16.6).expect("step2");
    assert_rendered_text_integrity(&mut app, win);
}

#[test]
fn edge_anchored_bar_passes_left_and_right_rect_override_bars() {
    let theme = Theme::dark();
    let up = theme.palette.market_up;
    let (mut app, win) = new_window(400.0, 200.0);
    let (row, left_bar, right_bar) = {
        let w = app.window_mut(win).expect("win");
        let root = w.root();
        let row = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(20.0), px(30.0))
                    .size(px(200.0), px(24.0)),
                VisualStyle::default(),
            )
            .expect("row");
        let grad = VisualStyle::default().with_gradient(GradientStyle {
            kind: GradientKind::Horizontal,
            start: up.with_opacity(0.08),
            end: up.with_opacity(0.35),
        });
        let left_bar = w
            .create_box(row, LayoutStyle::default().absolute(), grad.clone())
            .expect("left_bar");
        let right_bar = w
            .create_box(row, LayoutStyle::default().absolute(), grad)
            .expect("right_bar");
        w.set_motion_rect(left_bar, [20.0, 32.0, 80.0, 20.0]);
        w.set_motion_scalar(left_bar, PropertyKind::Opacity, 1.0);
        w.set_motion_rect(right_bar, [140.0, 32.0, 80.0, 20.0]);
        w.set_motion_scalar(right_bar, PropertyKind::Opacity, 1.0);
        (row, left_bar, right_bar)
    };
    app.step_window(win, 16.6).expect("step");
    let w = app.window(win).expect("win");
    assert_edge_anchored_bar(w, left_bar, row, BarAnchor::Left, 0.4, 0.45, 1.0);
    assert_edge_anchored_bar(w, right_bar, row, BarAnchor::Right, 0.4, 0.45, 1.0);
}

#[test]
#[should_panic(expected = "must not use center-pivoted ScaleX")]
fn edge_anchored_bar_catches_center_pivoted_scale_x() {
    let theme = Theme::dark();
    let (mut app, win) = new_window(400.0, 200.0);
    let (row, bar) = {
        let w = app.window_mut(win).expect("win");
        let root = w.root();
        let row = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(20.0), px(30.0))
                    .size(px(200.0), px(24.0)),
                VisualStyle::default(),
            )
            .expect("row");
        let bar = w
            .create_box(
                row,
                LayoutStyle::default().absolute().inset_all(px(0.0)),
                VisualStyle::default().with_background(theme.palette.market_up.with_opacity(0.25)),
            )
            .expect("bar");
        w.set_motion_scalar(bar, PropertyKind::ScaleX, 0.4);
        (row, bar)
    };
    app.step_window(win, 16.6).expect("step");
    assert_edge_anchored_bar(
        app.window(win).expect("win"),
        bar,
        row,
        BarAnchor::Right,
        0.4,
        0.45,
        1.0,
    );
}

#[test]
#[should_panic(expected = "exceeds max_opacity")]
fn edge_anchored_bar_catches_opaque_flash_contrast_violation() {
    let theme = Theme::dark();
    let (mut app, win) = new_window(400.0, 200.0);
    let (row, bar) = {
        let w = app.window_mut(win).expect("win");
        let root = w.root();
        let row = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(20.0), px(30.0))
                    .size(px(200.0), px(24.0)),
                VisualStyle::default(),
            )
            .expect("row");
        let bar = w
            .create_box(
                row,
                LayoutStyle::default().absolute(),
                VisualStyle::default().with_background(theme.palette.market_up),
            )
            .expect("bar");
        w.set_motion_rect(bar, [120.0, 30.0, 100.0, 24.0]);
        w.set_motion_scalar(bar, PropertyKind::Opacity, 1.0);
        (row, bar)
    };
    app.step_window(win, 16.6).expect("step");
    assert_edge_anchored_bar(
        app.window(win).expect("win"),
        bar,
        row,
        BarAnchor::Right,
        0.5,
        0.45,
        1.0,
    );
}

#[test]
fn column_headers_aligned_and_right_ink_aligned_pass_on_valid_table() {
    let theme = Theme::dark();
    let (mut app, win) = new_window(420.0, 200.0);
    let (headers, rows, amount_cells) = {
        let w = app.window_mut(win).expect("win");
        let root = w.root();
        let tbl = w
            .create_box(
                root,
                LayoutStyle::default()
                    .column()
                    .width(px(360.0))
                    .padding(LogicalEdges::all(px(12.0)))
                    .gap(px(0.0), px(4.0)),
                VisualStyle::default().with_background(theme.palette.window_backdrop),
            )
            .expect("tbl");
        let mut next_id = 1u32;
        let mut make_row = |w: &mut ui::app::Window, vals: [&str; 3]| -> [NodeId; 3] {
            let r = w
                .create_box(
                    tbl,
                    LayoutStyle::default()
                        .row()
                        .width_percent(1.0)
                        .height(px(22.0))
                        .align_center(),
                    VisualStyle::default(),
                )
                .expect("row");
            let c0 = w
                .create_text(
                    r,
                    TextNodeId(next_id),
                    LayoutStyle::default().width(px(110.0)),
                    VisualStyle::default(),
                    TextContent::styled(vals[0], plain_style(&theme, TextAlign::Start)),
                )
                .expect("c0");
            next_id += 1;
            let c1 = w
                .create_text(
                    r,
                    TextNodeId(next_id),
                    LayoutStyle::default().width(px(110.0)),
                    VisualStyle::default(),
                    TextContent::styled(vals[1], plain_style(&theme, TextAlign::Center)),
                )
                .expect("c1");
            next_id += 1;
            let c2 = w
                .create_text(
                    r,
                    TextNodeId(next_id),
                    LayoutStyle::default().width(px(110.0)),
                    VisualStyle::default(),
                    TextContent::styled(vals[2], plain_style(&theme, TextAlign::End)),
                )
                .expect("c2");
            next_id += 1;
            [c0, c1, c2]
        };
        let hdr = make_row(w, ["Price", "Side", "Total"]);
        let r0 = make_row(w, ["52.0c", "BID", "125.50"]);
        let r1 = make_row(w, ["51.5c", "BID", "9.00"]);
        (
            vec![
                (hdr[0], ColAlign::Start),
                (hdr[1], ColAlign::Center),
                (hdr[2], ColAlign::End),
            ],
            vec![r0.to_vec(), r1.to_vec()],
            vec![r0[2], r1[2]],
        )
    };
    app.step_window(win, 16.6).expect("step");
    let img = app.readback(win).expect("readback");
    let w = app.window(win).expect("win");
    assert_column_headers_aligned(w, &headers, &rows, 1.5);
    assert_column_right_ink_aligned(w, &img, &amount_cells, 3);
}

#[test]
#[should_panic(expected = "does not match header count")]
fn column_headers_aligned_catches_three_headers_over_six_columns() {
    let (mut app, win) = new_window(420.0, 200.0);
    let (headers, rows) = {
        let w = app.window_mut(win).expect("win");
        let root = w.root();
        let h0 = w
            .create_box(
                root,
                LayoutStyle::default().size(px(80.0), px(20.0)),
                VisualStyle::default(),
            )
            .expect("h0");
        let h1 = w
            .create_box(
                root,
                LayoutStyle::default().size(px(80.0), px(20.0)),
                VisualStyle::default(),
            )
            .expect("h1");
        let h2 = w
            .create_box(
                root,
                LayoutStyle::default().size(px(80.0), px(20.0)),
                VisualStyle::default(),
            )
            .expect("h2");
        (
            vec![
                (h0, ColAlign::Start),
                (h1, ColAlign::End),
                (h2, ColAlign::End),
            ],
            vec![vec![h0, h1, h2, h0, h1, h2]],
        )
    };
    app.step_window(win, 16.6).expect("step");
    assert_column_headers_aligned(app.window(win).expect("win"), &headers, &rows, 1.5);
}

#[test]
fn no_zero_size_charts_passes_filled_chart_and_skips_hidden_zero_chart() {
    let theme = Theme::dark();
    let (mut app, win) = new_window(400.0, 240.0);
    {
        let cap = app.canvas_capability();
        let w = app.window_mut(win).expect("win");
        let root = w.root();
        let mut chart = CanvasContent::new();
        chart.layers.push(CanvasLayer::Polyline(PolylineLayer {
            points: vec![
                LogicalPoint::new(px(0.0), px(10.0)),
                LogicalPoint::new(px(100.0), px(40.0)),
            ],
            color: theme.palette.accent,
            stroke_width: px(1.5),
            closed: false,
            dash: None,
            glow: None,
        }));
        let host = w
            .create_box(
                root,
                LayoutStyle::default().size(px(400.0), px(240.0)),
                VisualStyle::default(),
            )
            .expect("host");
        let _filled = w
            .create_canvas(
                host,
                CanvasNodeId(1),
                LayoutStyle::default().fill(),
                VisualStyle::default(),
                chart.clone(),
                cap,
            )
            .expect("filled");
        let hidden = w
            .create_canvas(
                host,
                CanvasNodeId(2),
                LayoutStyle::default().absolute().inset_xy(px(0.0), px(0.0)),
                VisualStyle::default(),
                chart,
                cap,
            )
            .expect("hidden");
        w.set_motion_scalar(hidden, PropertyKind::Opacity, 0.0);
    }
    app.step_window(win, 16.6).expect("step");
    assert_no_zero_size_canvases(app.window(win).expect("win"));
}

#[test]
#[should_panic(expected = "has zero/degenerate size")]
fn no_zero_size_charts_catches_visible_zero_size_chart() {
    let (mut app, win) = new_window(400.0, 240.0);
    {
        let cap = app.canvas_capability();
        let w = app.window_mut(win).expect("win");
        let root = w.root();
        let _bad = w
            .create_canvas(
                root,
                CanvasNodeId(1),
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(0.0), px(0.0))
                    .clip(Clip::None),
                VisualStyle::default(),
                CanvasContent::new(),
                cap,
            )
            .expect("bad");
    }
    app.step_window(win, 16.6).expect("step");
    assert_no_zero_size_canvases(app.window(win).expect("win"));
}

use ui::{
    app::Window,
    headless::{
        DomDumpNode, HeadlessApp, RenderedTextSample, RgbaImage, dump_dom_nodes, effective_opacity,
        node_effective_screen_rect,
    },
    math::LogicalRect,
    tree::{NodeId, WindowId},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BarAnchor {
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColAlign {
    Start,
    Center,
    End,
}

pub fn dom_nodes(window: &Window) -> Vec<DomDumpNode> {
    dump_dom_nodes(window)
}

pub fn visible_texts(window: &Window) -> Vec<String> {
    dump_dom_nodes(window)
        .into_iter()
        .filter(|n| n.visible)
        .filter_map(|n| n.text)
        .filter(|t| !t.is_empty())
        .collect()
}

pub fn find_node_by_text(window: &Window, needle: &str) -> Option<DomDumpNode> {
    dump_dom_nodes(window)
        .into_iter()
        .find(|n| n.visible && n.text.as_deref().is_some_and(|t| t.contains(needle)))
}

pub fn find_node_by_a11y(
    window: &Window,
    role: accesskit::Role,
    label_needle: &str,
) -> Option<DomDumpNode> {
    dump_dom_nodes(window).into_iter().find(|n| {
        n.visible
            && n.a11y_role == Some(role)
            && n.a11y_label
                .as_deref()
                .is_some_and(|l| l.contains(label_needle))
    })
}

pub fn assert_contains_text(window: &Window, needle: &str) {
    let texts = visible_texts(window);
    assert!(
        texts.iter().any(|t| t.contains(needle)),
        "expected visible DOM text containing {needle:?}, got: {texts:?}"
    );
}

pub fn assert_not_contains_text(window: &Window, needle: &str) {
    let texts = visible_texts(window);
    assert!(
        !texts.iter().any(|t| t.contains(needle)),
        "did not expect visible DOM text containing {needle:?}, got: {texts:?}"
    );
}

pub fn assert_non_zero_area(window: &Window, node: NodeId) {
    let geom = window
        .node_geometry(node)
        .expect("node must have computed geometry");
    assert!(
        geom.world_rect.size.width.value() > 0.5 && geom.world_rect.size.height.value() > 0.5,
        "expected non-zero area for {node:?}, got {:?}",
        geom.world_rect
    );
}

pub fn assert_contained_within(window: &Window, child: NodeId, container: NodeId, tolerance: f32) {
    let cg = window.node_geometry(child).expect("child geometry");
    let pg = window.node_geometry(container).expect("container geometry");
    let cr = cg.world_rect;
    let pr = pg.world_rect;
    assert!(
        cr.origin.x.value() + tolerance >= pr.origin.x.value()
            && cr.origin.y.value() + tolerance >= pr.origin.y.value()
            && cr.origin.x.value() + cr.size.width.value()
                <= pr.origin.x.value() + pr.size.width.value() + tolerance
            && cr.origin.y.value() + cr.size.height.value()
                <= pr.origin.y.value() + pr.size.height.value() + tolerance,
        "child {child:?} rect {:?} escapes container {container:?} rect {:?}",
        cr,
        pr
    );
}

pub fn assert_no_visible_text_overlap(window: &Window) {
    let all_nodes = dump_dom_nodes(window);
    let node_map: ahash::AHashMap<NodeId, (Option<NodeId>, i32)> = all_nodes
        .iter()
        .map(|n| (n.id, (n.parent, n.z_index)))
        .collect();
    let texts: Vec<(DomDumpNode, [f32; 4])> = all_nodes
        .into_iter()
        .filter(|n| {
            n.visible
                && n.kind == "Text"
                && effective_opacity(window, n.id) > 0.001
                && n.text.as_deref().is_some_and(|t| !t.trim().is_empty())
        })
        .filter_map(|n| {
            let eff = node_effective_screen_rect(window, n.id)?;
            if eff.size.width.0 <= 1.0 || eff.size.height.0 <= 1.0 {
                return None;
            }
            clipped_rect_for_node(window, n.id, eff).map(|r| (n, r))
        })
        .collect();

    for i in 0..texts.len() {
        for j in (i + 1)..texts.len() {
            let (a, ar) = &texts[i];
            let (b, br) = &texts[j];
            if a.z_index != b.z_index {
                continue;
            }
            if has_higher_z_ancestor(&node_map, a.id) != has_higher_z_ancestor(&node_map, b.id) {
                continue;
            }
            let ox = ar[2].min(br[2]) - ar[0].max(br[0]);
            let oy = ar[3].min(br[3]) - ar[1].max(br[1]);
            assert!(
                ox <= 1.5 || oy <= 1.5,
                "overlapping visible texts: {:?} ({:.1},{:.1} {:.1}x{:.1}) vs {:?} ({:.1},{:.1} {:.1}x{:.1})",
                a.text,
                ar[0],
                ar[1],
                ar[2] - ar[0],
                ar[3] - ar[1],
                b.text,
                br[0],
                br[1],
                br[2] - br[0],
                br[3] - br[1]
            );
        }
    }
}

pub fn assert_rendered_text_integrity(headless: &mut HeadlessApp, win: WindowId) {
    let samples = headless.inspect_rendered_texts(win);
    assert_rendered_text_samples(&samples);
}

fn assert_rendered_text_samples(samples: &[RenderedTextSample]) {
    let mut visible_glyphs: Vec<(&RenderedTextSample, LogicalRect)> = Vec::new();
    for s in samples {
        let Some(clipped) = s.clipped_glyph_rect else {
            continue;
        };
        if s.glyph_rect.size.width.0 > 1.0 && s.glyph_rect.size.height.0 > 1.0 {
            assert!(
                s.layout_rect.size.width.0 > 0.5 && s.layout_rect.size.height.0 > 0.5,
                "zero-size paint-only text node {:?} ({:?}): layout_rect={:?} glyph_rect={:?}",
                s.id,
                s.text,
                s.layout_rect,
                s.glyph_rect
            );
        }
        if !s.is_editor {
            let horiz_unclipped = s.glyph_rect.origin.x.0 >= s.clip_rect.origin.x.0 - 0.5
                && s.glyph_rect.right().0 <= s.clip_rect.right().0 + 0.5;
            if horiz_unclipped && !s.is_truncated {
                assert!(
                    s.glyph_rect.size.width.0 <= s.layout_rect.size.width.0 + 2.5,
                    "unclipped glyph horizontal overflow on {:?} ({:?}): glyph_w={:.1} > layout_w={:.1} (layout={:?}, glyph={:?})",
                    s.id,
                    s.text,
                    s.glyph_rect.size.width.0,
                    s.layout_rect.size.width.0,
                    s.layout_rect,
                    s.glyph_rect
                );
            }
            let vert_unclipped = s.glyph_rect.origin.y.0 >= s.clip_rect.origin.y.0 - 0.5
                && s.glyph_rect.bottom().0 <= s.clip_rect.bottom().0 + 0.5;
            if vert_unclipped && !s.is_truncated {
                assert!(
                    s.glyph_rect.size.height.0 <= s.layout_rect.size.height.0 + 3.0,
                    "unclipped glyph vertical overflow on {:?} ({:?}): glyph_h={:.1} > layout_h={:.1} (layout={:?}, glyph={:?})",
                    s.id,
                    s.text,
                    s.glyph_rect.size.height.0,
                    s.layout_rect.size.height.0,
                    s.layout_rect,
                    s.glyph_rect
                );
            }
            if let Some(bg) = s.nearest_bg_rect
                && !s.nearest_bg_clips
                && bg.size.width.0 > 0.5
                && bg.size.height.0 > 0.5
            {
                assert!(
                    clipped.origin.x.0 >= bg.origin.x.0 - 2.5
                        && clipped.right().0 <= bg.right().0 + 2.5
                        && clipped.origin.y.0 >= bg.origin.y.0 - 3.0
                        && clipped.bottom().0 <= bg.bottom().0 + 3.0,
                    "rendered glyphs escape unclipped background {:?} on {:?} ({:?}): clipped_glyph={:?} bg_rect={:?}",
                    s.nearest_bg_node,
                    s.id,
                    s.text,
                    clipped,
                    bg
                );
            }
        }
        if clipped.size.width.0 > 1.0 && clipped.size.height.0 > 1.0 {
            visible_glyphs.push((s, clipped));
        }
    }

    for i in 0..visible_glyphs.len() {
        for j in (i + 1)..visible_glyphs.len() {
            let (a, ar) = visible_glyphs[i];
            let (b, br) = visible_glyphs[j];
            if a.stacking_key != b.stacking_key {
                continue;
            }
            let ox = ar.right().0.min(br.right().0) - ar.origin.x.0.max(br.origin.x.0);
            let oy = ar.bottom().0.min(br.bottom().0) - ar.origin.y.0.max(br.origin.y.0);
            assert!(
                ox <= 1.5 || oy <= 1.5,
                "overlapping rendered glyphs: {:?} ({:?} @ {:.1},{:.1} {:.1}x{:.1}) vs {:?} ({:?} @ {:.1},{:.1} {:.1}x{:.1})",
                a.id,
                a.text,
                ar.origin.x.0,
                ar.origin.y.0,
                ar.size.width.0,
                ar.size.height.0,
                b.id,
                b.text,
                br.origin.x.0,
                br.origin.y.0,
                br.size.width.0,
                br.size.height.0
            );
        }
    }
}

pub fn assert_edge_anchored_bar(
    window: &Window,
    bar: NodeId,
    row: NodeId,
    anchor: BarAnchor,
    expected_ratio: f32,
    max_opacity: f32,
    tol_px: f32,
) {
    let motion = window.node_motion(bar);
    assert!(
        (motion.scale.x - 1.0).abs() <= 1e-4,
        "depth bar {:?} must not use center-pivoted ScaleX (got scale.x={})",
        bar,
        motion.scale.x
    );
    let bar_rect = node_effective_screen_rect(window, bar).expect("bar effective rect");
    let row_rect = node_effective_screen_rect(window, row).expect("row effective rect");
    assert!(
        row_rect.size.width.0 > 1.0 && row_rect.size.height.0 > 1.0,
        "row {:?} has empty rect {:?}",
        row,
        row_rect
    );

    let fill_alpha = bar_fill_alpha(window, bar);
    let rendered_alpha = fill_alpha * effective_opacity(window, bar);
    assert!(
        rendered_alpha <= max_opacity + 1e-4,
        "depth bar {:?} rendered alpha {:.3} exceeds max_opacity {:.3} (fill_alpha={:.3}, eff_op={:.3})",
        bar,
        rendered_alpha,
        max_opacity,
        fill_alpha,
        effective_opacity(window, bar)
    );

    let clamped_ratio = expected_ratio.clamp(0.0, 1.0);
    let expected_w = row_rect.size.width.0 * clamped_ratio;
    assert!(
        (bar_rect.size.width.0 - expected_w).abs() <= tol_px,
        "depth bar {:?} width {:.2} != expected {:.2} (ratio={:.3}, row_w={:.2})",
        bar,
        bar_rect.size.width.0,
        expected_w,
        clamped_ratio,
        row_rect.size.width.0
    );
    match anchor {
        BarAnchor::Left => {
            assert!(
                (bar_rect.origin.x.0 - row_rect.origin.x.0).abs() <= tol_px,
                "left-anchored bar {:?} left {:.2} drifted from row {:?} left {:.2}",
                bar,
                bar_rect.origin.x.0,
                row,
                row_rect.origin.x.0
            );
        }
        BarAnchor::Right => {
            assert!(
                (bar_rect.right().0 - row_rect.right().0).abs() <= tol_px,
                "right-anchored bar {:?} right {:.2} drifted from row {:?} right {:.2}",
                bar,
                bar_rect.right().0,
                row,
                row_rect.right().0
            );
        }
    }
    assert!(
        bar_rect.origin.y.0 >= row_rect.origin.y.0 - tol_px
            && bar_rect.bottom().0 <= row_rect.bottom().0 + tol_px,
        "depth bar {:?} vertical span [{:.2}, {:.2}] escapes row {:?} [{:.2}, {:.2}]",
        bar,
        bar_rect.origin.y.0,
        bar_rect.bottom().0,
        row,
        row_rect.origin.y.0,
        row_rect.bottom().0
    );
}

fn bar_fill_alpha(window: &Window, bar: NodeId) -> f32 {
    let mut alpha = 0.0f32;
    if let Some(vis) = window.visual_style(bar) {
        alpha = alpha.max(vis.background.alpha());
        if let Some(g) = vis.gradient {
            alpha = alpha.max(g.start.alpha()).max(g.end.alpha());
        }
    }
    if let Some(fill) = window.node_motion(bar).fill {
        alpha = alpha.max(fill.alpha());
    }
    alpha
}

pub fn assert_column_headers_aligned(
    window: &Window,
    headers: &[(NodeId, ColAlign)],
    rows: &[Vec<NodeId>],
    tol_px: f32,
) {
    assert!(!headers.is_empty(), "column headers list must not be empty");
    assert!(!rows.is_empty(), "column rows list must not be empty");
    let hdr_rects: Vec<(NodeId, ColAlign, LogicalRect)> = headers
        .iter()
        .map(|&(id, align)| {
            let r = node_effective_screen_rect(window, id).expect("header rect");
            (id, align, r)
        })
        .collect();

    for (row_idx, row) in rows.iter().enumerate() {
        assert_eq!(
            row.len(),
            hdr_rects.len(),
            "row {row_idx} column count {} does not match header count {}",
            row.len(),
            hdr_rects.len()
        );
        for (col_idx, (&cell_id, &(hdr_id, align, hdr_r))) in row.iter().zip(&hdr_rects).enumerate()
        {
            let cell_r = node_effective_screen_rect(window, cell_id).expect("cell rect");
            match align {
                ColAlign::Start => {
                    assert!(
                        (cell_r.origin.x.0 - hdr_r.origin.x.0).abs() <= tol_px,
                        "row {row_idx} col {col_idx} cell {:?} start {:.2} misaligned with header {:?} start {:.2}",
                        cell_id,
                        cell_r.origin.x.0,
                        hdr_id,
                        hdr_r.origin.x.0
                    );
                }
                ColAlign::Center => {
                    let cell_cx = cell_r.origin.x.0 + cell_r.size.width.0 * 0.5;
                    let hdr_cx = hdr_r.origin.x.0 + hdr_r.size.width.0 * 0.5;
                    assert!(
                        (cell_cx - hdr_cx).abs() <= tol_px,
                        "row {row_idx} col {col_idx} cell {:?} center {:.2} misaligned with header {:?} center {:.2}",
                        cell_id,
                        cell_cx,
                        hdr_id,
                        hdr_cx
                    );
                }
                ColAlign::End => {
                    assert!(
                        (cell_r.right().0 - hdr_r.right().0).abs() <= tol_px,
                        "row {row_idx} col {col_idx} cell {:?} end {:.2} misaligned with header {:?} end {:.2}",
                        cell_id,
                        cell_r.right().0,
                        hdr_id,
                        hdr_r.right().0
                    );
                }
            }
        }
    }
}

pub fn assert_column_right_ink_aligned(
    window: &Window,
    img: &RgbaImage,
    cells: &[NodeId],
    max_drift_px: u32,
) {
    assert!(!cells.is_empty(), "column ink cells must not be empty");
    let dpr = window.scale().value().max(1.0);
    let mut rightmost_xs: Vec<(NodeId, u32)> = Vec::with_capacity(cells.len());
    for &cell in cells {
        let r = node_effective_screen_rect(window, cell).expect("cell rect");
        let x0 = ((r.origin.x.0 * dpr).floor().max(0.0) as u32).min(img.width.saturating_sub(1));
        let x1 = ((r.right().0 * dpr).ceil().max(0.0) as u32).min(img.width);
        let y0 = ((r.origin.y.0 * dpr).floor().max(0.0) as u32).min(img.height.saturating_sub(1));
        let y1 = ((r.bottom().0 * dpr).ceil().max(0.0) as u32).min(img.height);
        assert!(x1 > x0 && y1 > y0, "empty pixel rect for cell {:?}", cell);
        let bg_luma = region_mean_luma(img, x0, y0, (x0 + 6).min(x1), y1);
        let mut rightmost = 0u32;
        for y in y0..y1 {
            for x in x0..x1 {
                let p = img.pixel_at(x, y);
                let luma = 0.2126 * p[0] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[2] as f32;
                if (luma - bg_luma).abs() > 18.0 {
                    rightmost = rightmost.max(x);
                }
            }
        }
        assert!(rightmost > x0, "no rendered ink found in cell {:?}", cell);
        rightmost_xs.push((cell, rightmost));
    }
    let min_x = rightmost_xs.iter().map(|&(_, x)| x).min().unwrap_or(0);
    let max_x = rightmost_xs.iter().map(|&(_, x)| x).max().unwrap_or(0);
    assert!(
        max_x.saturating_sub(min_x) <= max_drift_px,
        "right-aligned ink drifted by {}px > {}px: {:?}",
        max_x.saturating_sub(min_x),
        max_drift_px,
        rightmost_xs
    );
}

fn region_mean_luma(img: &RgbaImage, x0: u32, y0: u32, x1: u32, y1: u32) -> f32 {
    let mut sum = 0.0f32;
    let mut count = 0usize;
    for y in y0..y1 {
        for x in x0..x1 {
            let p = img.pixel_at(x, y);
            sum += 0.2126 * p[0] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[2] as f32;
            count += 1;
        }
    }
    if count == 0 { 0.0 } else { sum / count as f32 }
}

pub fn assert_no_zero_size_canvases(window: &Window) {
    for node in dump_dom_nodes(window) {
        if !node.visible || node.kind != "Canvas" {
            continue;
        }
        if effective_opacity(window, node.id) <= 0.001 {
            continue;
        }
        let rect = node_effective_screen_rect(window, node.id).unwrap_or(LogicalRect::ZERO);
        assert!(
            rect.size.width.0 > 1.0 && rect.size.height.0 > 1.0,
            "visible Chart node {:?} has zero/degenerate size {:?}",
            node.id,
            rect
        );
    }
}

fn clipped_rect_for_node(window: &Window, node: NodeId, eff: LogicalRect) -> Option<[f32; 4]> {
    let mut x0 = eff.origin.x.0;
    let mut y0 = eff.origin.y.0;
    let mut x1 = eff.right().0;
    let mut y1 = eff.bottom().0;
    let mut cur = window.parent(node);
    while let Some(anc) = cur {
        if let Some(ls) = window.layout_style(anc)
            && !matches!(ls.clip, ui::style::Clip::None)
            && let Some(r) = node_effective_screen_rect(window, anc)
        {
            x0 = x0.max(r.origin.x.0);
            y0 = y0.max(r.origin.y.0);
            x1 = x1.min(r.right().0);
            y1 = y1.min(r.bottom().0);
        }
        cur = window.parent(anc);
    }
    ((x1 - x0) > 1.0 && (y1 - y0) > 1.0).then_some([x0, y0, x1, y1])
}

fn has_higher_z_ancestor(
    node_map: &ahash::AHashMap<NodeId, (Option<NodeId>, i32)>,
    mut node: NodeId,
) -> i32 {
    let mut best = 0i32;
    while let Some(&(parent, z)) = node_map.get(&node) {
        if z > best {
            best = z;
        }
        let Some(p) = parent else {
            break;
        };
        node = p;
    }
    best
}

pub fn assert_has_a11y_role(window: &Window, role: accesskit::Role, label_needle: &str) {
    assert!(
        find_node_by_a11y(window, role, label_needle).is_some(),
        "expected visible a11y node with role {role:?} containing {label_needle:?}"
    );
}

pub fn assert_not_blank(img: &RgbaImage) {
    assert!(img.width > 0 && img.height > 0);
    let first = img.pixel_at(0, 0);
    let mut distinct = 0usize;
    let step_x = (img.width / 64).max(1);
    let step_y = (img.height / 64).max(1);
    let mut y = 0;
    while y < img.height {
        let mut x = 0;
        while x < img.width {
            if img.pixel_at(x, y) != first {
                distinct += 1;
            }
            x += step_x;
        }
        y += step_y;
    }
    assert!(
        distinct > 8,
        "rendered frame appears blank/uniform (only {distinct} distinct sampled pixels)"
    );
}

pub fn assert_region_non_uniform(img: &RgbaImage, rect: LogicalRect) {
    let x0 = (rect.origin.x.value().floor().max(0.0) as u32).min(img.width.saturating_sub(1));
    let y0 = (rect.origin.y.value().floor().max(0.0) as u32).min(img.height.saturating_sub(1));
    let x1 = ((rect.origin.x.value() + rect.size.width.value())
        .ceil()
        .max(0.0) as u32)
        .min(img.width);
    let y1 = ((rect.origin.y.value() + rect.size.height.value())
        .ceil()
        .max(0.0) as u32)
        .min(img.height);
    assert!(x1 > x0 && y1 > y0, "empty region {:?}", rect);
    let first = img.pixel_at(x0, y0);
    let mut changed = 0usize;
    for y in (y0..y1).step_by(2) {
        for x in (x0..x1).step_by(2) {
            if img.pixel_at(x, y) != first {
                changed += 1;
            }
        }
    }
    assert!(
        changed > 4,
        "region {:?} is visually uniform ({changed} differing pixels)",
        rect
    );
}

pub fn region_diff_ratio(a: &RgbaImage, b: &RgbaImage, rect: LogicalRect, tol: u8) -> f32 {
    assert_eq!((a.width, a.height), (b.width, b.height));
    let x0 = (rect.origin.x.value().floor().max(0.0) as u32).min(a.width);
    let y0 = (rect.origin.y.value().floor().max(0.0) as u32).min(a.height);
    let x1 = ((rect.origin.x.value() + rect.size.width.value())
        .ceil()
        .max(0.0) as u32)
        .min(a.width);
    let y1 = ((rect.origin.y.value() + rect.size.height.value())
        .ceil()
        .max(0.0) as u32)
        .min(a.height);
    let mut total = 0usize;
    let mut diff = 0usize;
    for y in y0..y1 {
        for x in x0..x1 {
            total += 1;
            let pa = a.pixel_at(x, y);
            let pb = b.pixel_at(x, y);
            let m = pa[0]
                .abs_diff(pb[0])
                .max(pa[1].abs_diff(pb[1]))
                .max(pa[2].abs_diff(pb[2]))
                .max(pa[3].abs_diff(pb[3]));
            if m > tol {
                diff += 1;
            }
        }
    }
    if total == 0 {
        0.0
    } else {
        diff as f32 / total as f32
    }
}

pub fn assert_region_changed(a: &RgbaImage, b: &RgbaImage, rect: LogicalRect, min_ratio: f32) {
    let ratio = region_diff_ratio(a, b, rect, 2);
    assert!(
        ratio >= min_ratio,
        "expected region {:?} pixel diff >= {:.4}, got {:.4}",
        rect,
        min_ratio,
        ratio
    );
}

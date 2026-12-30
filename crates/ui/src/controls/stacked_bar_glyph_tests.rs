use std::sync::Arc;

use crate::{
    canvas::{TessellatedCanvas, build_tessellated_canvas},
    context::{UiContext, WindowBackdropRoot},
    controls::stacked_bar_glyph::{StackedBarGlyph, StackedBarRow, StackedBarSplit},
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    style::LayoutStyle,
    theme::Theme,
};

#[test]
fn stacked_bar_glyph_mounts_updates_and_is_micro_batchable() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "stacked-bar-glyph",
            LogicalSize::new(px(200.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let rows_a = [
        StackedBarRow::new(theme.palette.market_down, theme.palette.text_secondary),
        StackedBarRow::new(theme.palette.market_down, theme.palette.text_secondary),
        StackedBarRow::new(theme.palette.market_up, theme.palette.text_secondary),
        StackedBarRow::new(theme.palette.market_up, theme.palette.text_secondary),
    ];
    let rows_b = [StackedBarRow::new(theme.palette.market_up, theme.palette.market_down); 4];
    let mut glyph = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().row());
        let _nan = StackedBarGlyph::new(rows_a)
            .size(px(f32::NAN))
            .mount(&mut ctx, root);
        StackedBarGlyph::new(rows_a)
            .split(StackedBarSplit::Asymmetric)
            .size(px(16.0))
            .mount(&mut ctx, root)
    };
    let _ = app.step_window(wid, 16.0).expect("init");
    assert_eq!(glyph.rows(), rows_a);
    assert_eq!(glyph.split(), StackedBarSplit::Asymmetric);
    {
        let w = app.window(wid).expect("w");
        let content = w.canvas_content(glyph.node()).expect("canvas");
        let mut tess = TessellatedCanvas::default();
        build_tessellated_canvas(&mut tess, content, LogicalPoint::ZERO, ScaleFactor::ONE);
        assert!(tess.is_micro_batchable());
    }
    {
        let w = app.window_mut(wid).expect("w");
        assert!(!glyph.set_rows(w, rows_a, StackedBarSplit::Asymmetric));
        assert!(glyph.set_rows(w, rows_b, StackedBarSplit::Equal));
        assert_eq!(glyph.split(), StackedBarSplit::Equal);
        w.remove_node(glyph.node());
        assert!(!glyph.set_rows(w, rows_a, StackedBarSplit::Asymmetric));
    }
}

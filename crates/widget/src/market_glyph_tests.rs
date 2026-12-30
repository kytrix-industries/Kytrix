use std::sync::Arc;

use ui::{
    context::{UiContext, WindowBackdropRoot},
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalSize, ScaleFactor, px},
    style::LayoutStyle,
    theme::{MarketColorScheme, Theme, ThemeConfig},
};

use crate::market_glyph::{MarketModeGlyph, MarketModeGlyphKind};

#[test]
fn market_mode_glyph_maps_all_variants_and_syncs_scheme() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "market-glyph",
            LogicalSize::new(px(240.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme_intl = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::International,
        reduce_motion: true,
    });
    let theme_asia = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::Asia,
        reduce_motion: true,
    });
    let mut glyphs = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme_intl));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().row());
        [
            MarketModeGlyphKind::OrderBookBoth,
            MarketModeGlyphKind::StreamUnified,
            MarketModeGlyphKind::StreamSplit,
            MarketModeGlyphKind::UpOnly,
            MarketModeGlyphKind::DownOnly,
        ]
        .map(|kind| {
            MarketModeGlyph::new(kind)
                .active(true)
                .mount(&mut ctx, root)
        })
    };
    let _ = app.step_window(wid, 16.0).expect("init");
    assert_eq!(glyphs[0].kind(), MarketModeGlyphKind::OrderBookBoth);
    assert!(glyphs[0].active());
    {
        let w = app.window_mut(wid).expect("w");
        assert!(!glyphs[0].sync(w, &theme_intl, true));
        assert!(glyphs[0].sync(w, &theme_intl, false));
        assert!(!glyphs[0].active());
        assert!(glyphs[0].sync(w, &theme_asia, false));
        w.remove_node(glyphs[0].node());
        assert!(!glyphs[0].sync(w, &theme_intl, true));
    }
}

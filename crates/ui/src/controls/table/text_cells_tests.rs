use std::sync::Arc;

use crate::{
    context::{UiContext, WindowBackdropRoot},
    controls::{
        feedback::BadgeTone,
        icon::IconName,
        table::text_cells::{BadgeCell, CompoundLabelCell, NumericCell, TextCell},
        text::RetainedTextUpdate,
    },
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalSize, ScaleFactor, px},
    style::LayoutStyle,
    text::shaper::TextAlign,
    theme::{IconSize, TextRole, Theme},
};

#[test]
fn table_text_numeric_badge_and_compound_cells_update_without_churn() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "text-cells",
            LogicalSize::new(px(480.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();

    let (mut t_cell, mut n_cell, mut b_cell, mut c_cell, mut c_no_icon) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().row());
        let p = ctx.theme.palette;

        let t = TextCell::new(TextRole::Body, p.text_primary)
            .align(TextAlign::Center)
            .tabular(true)
            .layout(LayoutStyle::default().width(px(80.0)))
            .mount(&mut ctx, root, "Hello");
        let n = NumericCell::new(p.market_up)
            .role(TextRole::Numeric)
            .align(TextAlign::End)
            .layout(LayoutStyle::default().width(px(90.0)))
            .mount(&mut ctx, root, "123.45");
        let b = BadgeCell::new(BadgeTone::Success)
            .align(TextAlign::Center)
            .tabular(true)
            .truncate(true)
            .layout(LayoutStyle::default().width(px(70.0)))
            .mount(&mut ctx, root, "OPEN");
        let c = CompoundLabelCell::default()
            .leading_icon(IconName::BrandBinance)
            .icon_size(IconSize::Xs)
            .icon_color(p.accent)
            .primary_role(TextRole::ControlLabel)
            .secondary_role(TextRole::Meta)
            .show_secondary(true)
            .layout(LayoutStyle::default().width(px(120.0)))
            .mount(&mut ctx, root, "BTC", "Bitcoin");
        let c2 = CompoundLabelCell::new()
            .show_secondary(false)
            .mount(&mut ctx, root, "ETH", "");
        (t, n, b, c, c2)
    };
    let _ = app.step_window(wid, 16.0).expect("init");

    {
        let w = app.window_mut(wid).expect("w");
        assert!(w.is_alive(t_cell.node()));
        assert_eq!(t_cell.set_text(w, "World"), RetainedTextUpdate::PaintOnly);
        assert_eq!(
            t_cell.set_color(w, theme.palette.accent),
            RetainedTextUpdate::PaintOnly
        );
        assert_eq!(
            t_cell.set_text_and_color(w, "World", theme.palette.accent),
            RetainedTextUpdate::Unchanged
        );
        assert_eq!(
            t_cell.set_text_and_color(w, "Next", theme.palette.text_secondary),
            RetainedTextUpdate::PaintOnly
        );
        t_cell.sync_theme(w, &theme, theme.palette.text_primary);

        assert!(w.is_alive(n_cell.node()));
        assert_eq!(n_cell.set_text(w, "456.78"), RetainedTextUpdate::PaintOnly);
        assert_eq!(
            n_cell.set_dimmed_decimal(
                w,
                "456.7800",
                theme.palette.market_up,
                theme.palette.text_muted
            ),
            RetainedTextUpdate::PaintOnly
        );
        assert_eq!(
            n_cell.set_color(w, theme.palette.market_down),
            RetainedTextUpdate::PaintOnly
        );
        assert_eq!(
            n_cell.set_text_and_color(w, "789.01", theme.palette.market_up),
            RetainedTextUpdate::PaintOnly
        );
        assert_eq!(
            n_cell.set_text_and_color(w, "789.01", theme.palette.market_up),
            RetainedTextUpdate::Unchanged
        );
        n_cell.sync_theme(w, &theme, theme.palette.text_primary);

        assert!(w.is_alive(b_cell.root()) && w.is_alive(b_cell.badge_node()));
        b_cell.set_content(w, "CLOSED", BadgeTone::Danger, &theme);
        assert!(b_cell.set_visible(w, false));
        assert!(!b_cell.set_visible(w, false));
        assert!(b_cell.set_visible(w, true));
        b_cell.sync_theme(w, &theme);

        assert!(
            w.is_alive(c_cell.root())
                && w.is_alive(c_cell.primary_node())
                && w.is_alive(c_cell.secondary_node())
        );
        let (u1, u2) = c_cell.set_texts(w, "SOL", "Solana");
        assert_eq!(u1, RetainedTextUpdate::PaintOnly);
        assert_eq!(u2, RetainedTextUpdate::PaintOnly);
        assert_eq!(
            c_cell.set_primary_color(w, theme.palette.accent),
            RetainedTextUpdate::PaintOnly
        );
        assert_eq!(
            c_cell.set_secondary_color(w, theme.palette.text_secondary),
            RetainedTextUpdate::PaintOnly
        );
        assert!(c_cell.set_secondary_visible(w, false));
        assert!(!c_cell.set_secondary_visible(w, false));
        assert!(c_cell.set_secondary_visible(w, true));
        assert!(c_cell.set_icon(w, IconName::BrandOkx, theme.palette.text_primary));
        assert!(!c_cell.set_icon(w, IconName::BrandOkx, theme.palette.text_primary));
        c_cell.sync_theme(w, &theme);

        assert!(!c_no_icon.set_icon(w, IconName::BrandOkx, theme.palette.text_primary));
        c_no_icon.sync_theme(w, &theme);
    }
    let _ = app.step_window(wid, 16.0).expect("after");
}

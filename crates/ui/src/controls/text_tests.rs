use std::sync::Arc;

use crate::{
    color::Color,
    context::{UiContext, WindowBackdropRoot},
    controls::text::{RetainedText, RetainedTextHandle, RetainedTextMode, RetainedTextUpdate},
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalSize, ScaleFactor, px},
    style::LayoutStyle,
    text::shaper::{
        TextAlign, TextContent, TextOverflow, TextWrap, same_mono_width_shape,
        same_tabular_width_shape,
    },
    theme::{TextRole, Theme},
};

#[test]
fn retained_text_three_modes_dimmed_decimal_and_theme_sync() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "retained-text",
            LogicalSize::new(px(400.0), px(240.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let (mut fixed, mut mono, mut sans, mut adopted) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        let fixed = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::Numeric,
            theme.palette.text_primary,
        )
        .align(TextAlign::End)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Ellipsis)
        .max_lines(Some(1))
        .font_weight(600)
        .tabular(true)
        .pointer_transparent(true)
        .a11y_hidden(true)
        .layout(LayoutStyle::default().size(px(120.0), px(20.0)))
        .mount(&mut ctx, root, "100.00");

        let mono = RetainedText::new(
            RetainedTextMode::IntrinsicMono,
            TextRole::Numeric,
            theme.palette.text_primary,
        )
        .mount(&mut ctx, root, "+1.23");

        let sans = RetainedText::new(
            RetainedTextMode::IntrinsicTabularSans,
            TextRole::ControlLabel,
            theme.palette.text_primary,
        )
        .mount(&mut ctx, root, "+1.23");

        let raw_style = theme.text_style(TextRole::Body, theme.palette.text_secondary);
        let raw_node = ctx.mount_text_styled(
            root,
            "raw",
            raw_style.clone(),
            LayoutStyle::default().size(px(80.0), px(20.0)),
        );
        let adopted = RetainedTextHandle::adopt(
            raw_node,
            RetainedTextMode::FixedBox,
            TextRole::Body,
            "raw".into(),
            raw_style,
        );
        (fixed, mono, sans, adopted)
    };
    let _ = app.step_window(wid, 16.0).expect("init");

    assert_eq!(fixed.mode(), RetainedTextMode::FixedBox);
    assert_eq!(fixed.last_text(), "100.00");

    {
        let w = app.window_mut(wid).expect("w");
        assert_eq!(fixed.set_text(w, "100.00"), RetainedTextUpdate::Unchanged);
        assert_eq!(fixed.set_text(w, "99999.99"), RetainedTextUpdate::PaintOnly);
        assert_eq!(
            fixed.set_color(w, theme.palette.text_primary),
            RetainedTextUpdate::Unchanged
        );
        assert_eq!(
            fixed.set_color(w, theme.palette.accent),
            RetainedTextUpdate::PaintOnly
        );
        assert_eq!(
            fixed.set_dimmed_decimal(
                w,
                "12.3400",
                theme.palette.text_primary,
                theme.palette.text_dim
            ),
            RetainedTextUpdate::PaintOnly
        );
        assert_eq!(
            fixed.set_dimmed_decimal(
                w,
                "12.3400",
                theme.palette.text_primary,
                theme.palette.text_dim
            ),
            RetainedTextUpdate::Unchanged
        );
        assert_eq!(
            fixed.set_dimmed_decimal(
                w,
                "12.34",
                theme.palette.text_primary,
                theme.palette.text_dim
            ),
            RetainedTextUpdate::PaintOnly
        );
        assert_eq!(
            fixed.set_dimmed_decimal(
                w,
                "12.3400",
                theme.palette.text_primary,
                theme.palette.text_dim
            ),
            RetainedTextUpdate::PaintOnly
        );
        fixed.sync_theme(w, &theme, theme.palette.accent);
        assert_eq!(fixed.set_text(w, "55.5"), RetainedTextUpdate::PaintOnly);
        assert_eq!(
            fixed.set_text_and_color(w, "55.5", theme.palette.accent),
            RetainedTextUpdate::Unchanged
        );
        assert_eq!(
            fixed.set_text_and_color(w, "66.6", theme.palette.accent),
            RetainedTextUpdate::PaintOnly
        );
        assert_eq!(
            fixed.set_text_and_color(w, "66.6", theme.palette.market_up),
            RetainedTextUpdate::PaintOnly
        );
        assert_eq!(
            fixed.set_text_and_color(w, "77.7", theme.palette.market_down),
            RetainedTextUpdate::PaintOnly
        );
        fixed.invalidate_style();
        assert_eq!(
            fixed.set_text_and_color(w, "88.8", theme.palette.market_up),
            RetainedTextUpdate::Relayout
        );

        assert_eq!(mono.set_text(w, "-9.87"), RetainedTextUpdate::PaintOnly);
        assert_eq!(mono.set_text(w, "123456"), RetainedTextUpdate::Relayout);

        assert!(same_mono_width_shape("52.3¢", "48.1¢"));
        assert!(same_mono_width_shape("abc", "abc"));
        assert!(!same_mono_width_shape("", "a"));
        assert!(!same_mono_width_shape("52.3¢", "52.3%"));
        assert!(!same_mono_width_shape("12", "123"));
        assert!(same_tabular_width_shape("52.3%", "48.1%"));
        assert!(!same_tabular_width_shape("5秒", "4秒"));
        assert!(!same_tabular_width_shape("", "a"));
        assert!(!same_tabular_width_shape("+1.2", "-1.2"));
        assert!(!same_tabular_width_shape("12", "123"));

        assert_eq!(sans.set_text(w, "+9.87"), RetainedTextUpdate::PaintOnly);
        assert_eq!(sans.set_text(w, "-9.87"), RetainedTextUpdate::Relayout);

        let same_content = TextContent::styled(
            "raw",
            theme.text_style(TextRole::Body, theme.palette.text_secondary),
        );
        assert_eq!(
            adopted.set_text_content(w, same_content),
            RetainedTextUpdate::Unchanged
        );
        let next_content = TextContent::styled(
            "next",
            theme.text_style(TextRole::Body, theme.palette.accent),
        );
        assert_eq!(
            adopted.set_text_content(w, next_content),
            RetainedTextUpdate::PaintOnly
        );
        adopted.invalidate_style();
        assert_eq!(adopted.set_text(w, "after"), RetainedTextUpdate::Relayout);
        adopted.sync_theme(w, &theme, Color::WHITE);

        w.remove_node(adopted.node());
        assert_eq!(adopted.set_text(w, "dead"), RetainedTextUpdate::Unchanged);
        assert_eq!(
            adopted.set_color(w, Color::WHITE),
            RetainedTextUpdate::Unchanged
        );
        assert_eq!(
            adopted.set_text_and_color(w, "dead", Color::WHITE),
            RetainedTextUpdate::Unchanged
        );
        assert_eq!(
            adopted.set_text_content(w, TextContent::plain("dead")),
            RetainedTextUpdate::Unchanged
        );
        assert_eq!(
            adopted.set_dimmed_decimal(w, "1.00", Color::WHITE, Color::BLACK),
            RetainedTextUpdate::Unchanged
        );
        adopted.sync_theme(w, &theme, Color::WHITE);
    }
}

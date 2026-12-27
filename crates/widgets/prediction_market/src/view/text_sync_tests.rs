use smol_str::SmolStr;
use ui::{
    headless::{HeadlessApp, HeadlessBackend},
    kit::context::UiContext,
    math::{LogicalSize, ScaleFactor, px},
    style::{FontFamilyRole, LayoutStyle, VisualStyle},
    theme::{TextRole, Theme},
};

use super::text_sync::{
    FixedBoxText, IntrinsicText, TextMetricSig, TextSyncOutcome, same_advance_shape,
};

#[test]
fn same_advance_shape_distinguishes_mono_vs_sans_tabular_vs_sans_proportional() {
    assert!(same_advance_shape(
        "52.3%",
        "48.1%",
        FontFamilyRole::Mono,
        true
    ));
    assert!(same_advance_shape(
        "+1.2pp",
        "-9.8pp",
        FontFamilyRole::Mono,
        true
    ));
    assert!(same_advance_shape(
        "$12.4K",
        "$99.9M",
        FontFamilyRole::Mono,
        true
    ));
    assert!(same_advance_shape(
        "52.3¢",
        "48.1¢",
        FontFamilyRole::Mono,
        true
    ));
    assert!(!same_advance_shape(
        "52.3%",
        "52.3¢",
        FontFamilyRole::Mono,
        true
    ));
    assert!(!same_advance_shape(
        "52.3%",
        "100%",
        FontFamilyRole::Mono,
        true
    ));
    assert!(!same_advance_shape("", "52.3%", FontFamilyRole::Mono, true));
    assert!(!same_advance_shape("52.3%", "", FontFamilyRole::Mono, true));

    assert!(same_advance_shape(
        "52.3%",
        "48.1%",
        FontFamilyRole::Sans,
        true
    ));
    assert!(!same_advance_shape(
        "+1.2pp",
        "-1.2pp",
        FontFamilyRole::Sans,
        true
    ));
    assert!(!same_advance_shape(
        "$12.4K",
        "$12.4M",
        FontFamilyRole::Sans,
        true
    ));
    assert!(!same_advance_shape(
        "52.3%",
        "48.1%",
        FontFamilyRole::Sans,
        false
    ));
    assert!(same_advance_shape(
        "Open",
        "Open",
        FontFamilyRole::Sans,
        false
    ));
    assert!(!same_advance_shape(
        "Open",
        "Done",
        FontFamilyRole::Sans,
        false
    ));
}

#[test]
fn fixed_box_text_enforces_has_box_and_metric_sig() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "text-sync-fixed",
            LogicalSize::new(px(400.0), px(200.0)),
            ScaleFactor::ONE,
        )
        .expect("window");
    let theme = Theme::dark();
    let style_a = theme.text_style(TextRole::Numeric, theme.palette.text_primary);
    let style_color = theme.text_style(TextRole::Numeric, theme.palette.market_up);
    let style_weight = theme.text_style(TextRole::DisplayKpi, theme.palette.text_primary);

    let node = {
        let (window, _) = app.window_and_reactive_mut(win).expect("window");
        let mut ui = UiContext::new(window, theme);
        let root = ui.root();
        let box_node = ui.mount_box(
            root,
            LayoutStyle::default().width(px(80.0)).height(px(24.0)),
            VisualStyle::default(),
        );
        ui.mount_text_styled(
            box_node,
            SmolStr::new_static("50.0%"),
            style_a.clone(),
            LayoutStyle::default()
                .width_percent(1.0)
                .height_percent(1.0),
        )
    };

    let mut slot = FixedBoxText::new(node, SmolStr::new_static("50.0%"), &style_a);
    {
        let (window, _) = app.window_and_reactive_mut(win).expect("window");
        let outcome = slot.sync_text(window, SmolStr::new_static("60.0%"));
        assert_eq!(outcome, TextSyncOutcome::Relayout);
    }

    let _ = app.step_window(win, 16.6).expect("step");

    {
        let (window, _) = app.window_and_reactive_mut(win).expect("window");
        assert_eq!(
            slot.sync_text(window, SmolStr::new_static("60.0%")),
            TextSyncOutcome::Unchanged
        );
        assert_eq!(
            slot.sync_text(window, SmolStr::new_static("100.0%")),
            TextSyncOutcome::PaintOnly
        );
        assert_eq!(
            slot.sync_styled(window, SmolStr::new_static("99.5%"), style_color),
            TextSyncOutcome::PaintOnly
        );
        assert_eq!(
            slot.sync_styled(window, SmolStr::new_static("99.5%"), style_weight),
            TextSyncOutcome::Relayout
        );
    }
    let out = app.step_window(win, 16.6).expect("step");
    assert!(out.did_layout);
}

#[test]
fn intrinsic_text_enforces_all_four_guards() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "text-sync-intrinsic",
            LogicalSize::new(px(400.0), px(200.0)),
            ScaleFactor::ONE,
        )
        .expect("window");
    let theme = Theme::dark();
    let style_mono = theme.text_style(TextRole::NumericCompact, theme.palette.text_primary);
    let style_mono_alt = theme.text_style(TextRole::NumericCompact, theme.palette.market_down);
    let style_sans_tab = theme
        .text_style(TextRole::CompactLabel, theme.palette.text_primary)
        .tabular();

    let node = {
        let (window, _) = app.window_and_reactive_mut(win).expect("window");
        let mut ui = UiContext::new(window, theme);
        let root = ui.root();
        ui.mount_text_styled(
            root,
            SmolStr::new_static(""),
            style_mono.clone(),
            LayoutStyle::default(),
        )
    };

    let mut slot = IntrinsicText::new(node, SmolStr::new_static(""), &style_mono);
    assert_eq!(
        TextMetricSig::from_style(&style_mono),
        TextMetricSig::from_style(&style_mono_alt)
    );
    assert_ne!(
        TextMetricSig::from_style(&style_mono),
        TextMetricSig::from_style(&style_sans_tab)
    );

    {
        let (window, _) = app.window_and_reactive_mut(win).expect("window");
        assert_eq!(
            slot.sync_text(window, SmolStr::new_static("52.3%")),
            TextSyncOutcome::Relayout
        );
    }
    let _ = app.step_window(win, 16.6).expect("step");

    {
        let (window, _) = app.window_and_reactive_mut(win).expect("window");
        assert_eq!(
            slot.sync_text(window, SmolStr::new_static("48.9%")),
            TextSyncOutcome::PaintOnly
        );
    }
    let out_paint = app.step_window(win, 16.6).expect("step");
    assert!(!out_paint.did_layout);

    {
        let (window, _) = app.window_and_reactive_mut(win).expect("window");
        assert_eq!(
            slot.sync_text(window, SmolStr::new_static("100.0%")),
            TextSyncOutcome::Relayout
        );
    }
    let out_len = app.step_window(win, 16.6).expect("step");
    assert!(out_len.did_layout);

    {
        let (window, _) = app.window_and_reactive_mut(win).expect("window");
        assert_eq!(
            slot.sync_styled(window, SmolStr::new_static("99.9%"), style_sans_tab),
            TextSyncOutcome::Relayout
        );
    }
    let _ = app.step_window(win, 16.6).expect("step");

    {
        let (window, _) = app.window_and_reactive_mut(win).expect("window");
        assert_eq!(
            slot.sync_text(window, SmolStr::new_static("12.3%")),
            TextSyncOutcome::PaintOnly
        );
        assert_eq!(
            slot.sync_text(window, SmolStr::new_static("")),
            TextSyncOutcome::Relayout
        );
    }
}

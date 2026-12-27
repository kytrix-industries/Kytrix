use data_core::time::UnixMillis;
use i18n::locale::Locale;
use kytrix_model::domains::{
    XMedia, XPost, XPostContent, XPostReference, XRepostedPost, XTextSegment,
};
use smol_str::SmolStr;
use ui::{
    math::{LogicalPoint, LogicalRect, px},
    text::shaper::TextShaper,
    theme::Theme,
};

use crate::text::{
    COMPACT_GUTTER_BREAKPOINT_PX, DAY_HEADER_HEIGHT_PX, DOCK_INSPECTOR_MAX_WIDTH_PX,
    DOCK_INSPECTOR_MIN_WIDTH_PX, GUTTER_BADGE_GAP_PX, GUTTER_BADGE_H_PX, GUTTER_BADGES_TOP_GAP_PX,
    GUTTER_TIME_BASE_H_PX, MAX_GUTTER_KEYWORD_BADGES, ROW_DIVIDER_PX, ROW_PAD_Y_PX,
    RichTextPalette, RowMeasureInput, RowShapeFlags, RowShapeKey, SPARKLINE_BREAKPOINT_PX,
    TIMESTAMP_GUTTER_W_PX, build_rich_text_spans, compute_dock_width, compute_row_columns,
    day_header_metrics, estimate_row_height, flatten_segments, measure_row_height_exact,
    point_in_rect, post_display_parts, post_effective_media, post_row_metrics, post_x_url,
    text_needs_translation,
};

fn make_content(post_id: u64, user_id: u64, text: &str, media: Vec<XMedia>) -> XPostContent {
    XPostContent {
        post_id,
        timestamp_ms: UnixMillis::new(1_766_137_267_000).expect("ts"),
        x_user_id: user_id,
        text_segments: vec![XTextSegment {
            text: SmolStr::new(text),
            url: None,
        }],
        media,
    }
}

#[test]
fn responsive_columns_and_dock_width_follow_breakpoints() {
    let wide = compute_row_columns(SPARKLINE_BREAKPOINT_PX + 100.0, true);
    assert!(wide.show_sparkline_rail);
    assert!(!wide.compact_gutter);

    let med = compute_row_columns(SPARKLINE_BREAKPOINT_PX - 10.0, true);
    assert!(!med.show_sparkline_rail);
    assert!(!med.compact_gutter);

    let narrow = compute_row_columns(COMPACT_GUTTER_BREAKPOINT_PX - 20.0, true);
    assert!(!narrow.show_sparkline_rail);
    assert!(narrow.compact_gutter);

    let no_spark = compute_row_columns(900.0, false);
    assert!(!no_spark.show_sparkline_rail);
    assert!(no_spark.center_width_px > wide.center_width_px);

    assert_eq!(compute_dock_width(f32::NAN), DOCK_INSPECTOR_MIN_WIDTH_PX);
    assert!(compute_dock_width(1400.0) <= DOCK_INSPECTOR_MAX_WIDTH_PX);
    assert!(compute_dock_width(640.0) >= DOCK_INSPECTOR_MIN_WIDTH_PX);
}

#[test]
fn display_parts_effective_media_and_rich_spans_work_cleanly() {
    let img = XMedia::Image {
        image_url: SmolStr::new_static("https://pbs.twimg.com/media/abc.jpg"),
        width: 800,
        height: 600,
    };
    let quoted = make_content(20, 2, "Quoted body", vec![img.clone()]);
    let repost = XPost {
        content: make_content(10, 1, "", vec![]),
        edit_root_id: 0,
        is_self_thread: false,
        is_backfill: false,
        stage: 0,
        reference: Some(Box::new(XPostReference::Repost(XRepostedPost {
            content: make_content(15, 3, "Original body", vec![]),
            quote: Some(quoted),
        }))),
    };
    let parts = post_display_parts(&repost);
    assert!(parts.is_repost);
    assert_eq!(parts.reposter_user_id, Some(1));
    assert_eq!(parts.primary_content.post_id, 15);
    assert_eq!(parts.quoted_content.map(|q| q.post_id), Some(20));
    assert_eq!(post_effective_media(&repost), std::slice::from_ref(&img));

    assert_eq!(
        post_x_url("@vitalik", 123).as_str(),
        "https://x.com/vitalik/status/123"
    );
    assert_eq!(
        post_x_url("", 123).as_str(),
        "https://x.com/i/web/status/123"
    );

    let flat = flatten_segments(&[
        XTextSegment {
            text: SmolStr::new_static("Check "),
            url: None,
        },
        XTextSegment {
            text: SmolStr::new_static(""),
            url: Some(SmolStr::new_static("https://x.com/test")),
        },
    ]);
    assert_eq!(flat.as_str(), "Check https://x.com/test");

    let theme = Theme::dark();
    let palette = RichTextPalette::from_theme(&theme);
    let sample = "Alert @satoshi $BTC #Bitcoin https://example.com/a breaking news";
    let spans = build_rich_text_spans(
        sample,
        "breaking",
        &[SmolStr::new_static("bitcoin")],
        palette,
    );
    assert!(spans.len() >= 5);
    for pair in spans.windows(2) {
        assert!(pair[0].end <= pair[1].start);
    }
    for sp in &spans {
        assert!(sample.is_char_boundary(sp.start));
        assert!(sample.is_char_boundary(sp.end));
        assert!(sp.start < sp.end);
    }

    assert!(text_needs_translation(
        "Bitcoin ETF flows surge",
        Locale::ZhCn
    ));
    assert!(!text_needs_translation(
        "Bitcoin ETF flows surge",
        Locale::En
    ));
    assert!(text_needs_translation(
        "比特币现货 ETF 净流入大增",
        Locale::En
    ));
    assert!(!text_needs_translation(
        "比特币现货 ETF 净流入大增",
        Locale::ZhCn
    ));
}

#[test]
fn row_height_estimator_exact_shaper_and_hit_test_are_consistent() {
    assert_eq!(TIMESTAMP_GUTTER_W_PX, 72.0);
    assert_eq!(MAX_GUTTER_KEYWORD_BADGES, 3);
    assert_eq!(day_header_metrics().total_h, DAY_HEADER_HEIGHT_PX);
    let theme = Theme::dark();
    let cols = compute_row_columns(720.0, true);
    let input = RowMeasureInput {
        body_text: "BTC breaks above key resistance with strong spot inflows across venues today.",
        quote_text: Some("Quoted market commentary from desk."),
        flags: RowShapeFlags {
            has_repost: true,
            has_quote: true,
            has_thumbnail: true,
            has_chips: true,
            show_sparkline_rail: cols.show_sparkline_rail,
            compact_gutter: cols.compact_gutter,
            gutter_keyword_badges: 2,
        },
        center_width_px: cols.center_width_px,
        quote_text_width_px: cols.quote_text_width_px,
    };
    let est = estimate_row_height(&input, &theme);
    let mut shaper = TextShaper::new();
    let exact = measure_row_height_exact(&mut shaper, &input, &theme);
    assert!(est.total_h > 180.0);
    assert!(exact.total_h > 180.0);
    assert!(matches!(
        exact.shape,
        RowShapeKey::Post {
            gutter_keyword_badges: 2,
            ..
        }
    ));

    let r = LogicalRect::new(px(10.0), px(20.0), px(100.0), px(40.0));
    assert!(point_in_rect(LogicalPoint::new(px(50.0), px(30.0)), r));
    assert!(!point_in_rect(LogicalPoint::new(px(5.0), px(30.0)), r));
    assert!(!point_in_rect(LogicalPoint::new(px(f32::NAN), px(30.0)), r));
}

#[test]
fn gutter_keyword_badges_pack_bits_and_expand_short_post_height() {
    let base_flags = RowShapeFlags {
        has_repost: false,
        has_quote: false,
        has_thumbnail: false,
        has_chips: false,
        show_sparkline_rail: false,
        compact_gutter: false,
        gutter_keyword_badges: 0,
    };
    let mut seen_bits = Vec::new();
    for count in 0..=3u8 {
        let f = RowShapeFlags {
            gutter_keyword_badges: count,
            ..base_flags
        };
        let bits = f.pack_bits();
        assert_eq!(bits >> 6, count);
        assert_eq!(bits & 0x3F, 0);
        seen_bits.push(bits);
    }
    assert_eq!(
        RowShapeFlags {
            gutter_keyword_badges: 5,
            ..base_flags
        }
        .pack_bits(),
        seen_bits[3]
    );

    let m0 = post_row_metrics(base_flags, 17.0, 0.0);
    let m1 = post_row_metrics(
        RowShapeFlags {
            gutter_keyword_badges: 1,
            ..base_flags
        },
        17.0,
        0.0,
    );
    let m3 = post_row_metrics(
        RowShapeFlags {
            gutter_keyword_badges: 3,
            ..base_flags
        },
        17.0,
        0.0,
    );
    let m5 = post_row_metrics(
        RowShapeFlags {
            gutter_keyword_badges: 5,
            ..base_flags
        },
        17.0,
        0.0,
    );
    let expected_1 = 2.0 * ROW_PAD_Y_PX
        + (GUTTER_TIME_BASE_H_PX + GUTTER_BADGES_TOP_GAP_PX + GUTTER_BADGE_H_PX)
        + ROW_DIVIDER_PX;
    let expected_3 = 2.0 * ROW_PAD_Y_PX
        + (GUTTER_TIME_BASE_H_PX
            + GUTTER_BADGES_TOP_GAP_PX
            + 3.0 * GUTTER_BADGE_H_PX
            + 2.0 * GUTTER_BADGE_GAP_PX)
        + ROW_DIVIDER_PX;
    assert!(m1.total_h > m0.total_h);
    assert!((m1.total_h - expected_1).abs() < 1e-4);
    assert!((m3.total_h - expected_3).abs() < 1e-4);
    assert_eq!(m5.total_h, m3.total_h);
    assert!(matches!(
        m5.shape,
        RowShapeKey::Post {
            gutter_keyword_badges: 3,
            ..
        }
    ));

    let compact = post_row_metrics(
        RowShapeFlags {
            compact_gutter: true,
            gutter_keyword_badges: 3,
            ..base_flags
        },
        17.0,
        0.0,
    );
    assert_eq!(compact.total_h, m0.total_h);
    assert!(matches!(
        compact.shape,
        RowShapeKey::Post {
            compact_gutter: true,
            gutter_keyword_badges: 0,
            ..
        }
    ));
}

use i18n::locale::Locale;
use proptest::prelude::*;
use ui::theme::Theme;

use super::text::*;
use crate::config::NewsViewMode;

#[test]
fn dedup_fingerprint_matches_cross_channel_near_duplicates_and_cjk() {
    let fp_a = compute_fingerprint(
        Some("[BREAKING] Fed cuts interest rates by 25 bps"),
        "The Federal Reserve lowered its benchmark rate by 25 basis points today https://t.me/news/1",
    );
    let fp_b = compute_fingerprint(
        None,
        "*Fed cuts interest rates by 25 bps; The Federal Reserve lowered its benchmark rate by 25 basis points today https://t.me/macro/2",
    );
    assert!(fingerprints_match(&fp_a, &fp_b));

    let fp_other = compute_fingerprint(
        Some("Ethereum staking deposits reach new monthly high"),
        "Validators added 120,000 ETH over the past 48 hours.",
    );
    assert!(!fingerprints_match(&fp_a, &fp_other));

    let fp_zh_a = compute_fingerprint(None, "快讯：比特币突破十万美元大关，市场情绪高涨");
    let fp_zh_b = compute_fingerprint(None, "比特币突破十万美元大关，市场情绪高涨 https://x.com/1");
    assert!(fingerprints_match(&fp_zh_a, &fp_zh_b));
}

#[test]
fn translation_language_detector_respects_locale_ratios() {
    assert!(text_needs_translation(
        "Federal Reserve cuts 25bps",
        Locale::ZhCn
    ));
    assert!(!text_needs_translation("美联储降息25个基点", Locale::ZhCn));
    assert!(!text_needs_translation("SEC批准BTC现货ETF", Locale::ZhCn));

    assert!(text_needs_translation("美联储降息25个基点", Locale::En));
    assert!(text_needs_translation("SEC批准BTC现货ETF", Locale::En));
    assert!(!text_needs_translation(
        "Federal Reserve cuts 25bps",
        Locale::En
    ));
    assert!(!text_needs_translation(
        "12345 https://example.com",
        Locale::En
    ));
    assert!(!text_needs_translation(
        "12345 https://example.com",
        Locale::ZhCn
    ));

    let (needs_en, needs_zh) = text_translation_flags(Some("FOMC"), "美联储降息25个基点");
    assert!(needs_en);
    assert!(needs_zh);
}

#[test]
fn search_highlight_spans_handle_unicode_case_folding() {
    let theme = Theme::dark();
    let search_color = theme.palette.accent;

    let text = "İstanbul FED Kelvin fed";
    let spans = build_search_highlight_spans(text, "fed", search_color);
    assert_eq!(spans.len(), 2);
    for s in &spans {
        assert!(text.is_char_boundary(s.start));
        assert!(text.is_char_boundary(s.end));
        assert_eq!(s.color, Some(search_color));
        assert!(s.font_weight.is_none());
        assert!(s.font_slant.is_none());
        assert!(s.underline.is_none());
    }
    assert_eq!(&text[spans[0].start..spans[0].end], "FED");
    assert_eq!(&text[spans[1].start..spans[1].end], "fed");

    let turkish = build_search_highlight_spans("İstanbul market", "İSTANBUL", search_color);
    assert_eq!(turkish.len(), 1);
    assert_eq!(
        &"İstanbul market"[turkish[0].start..turkish[0].end],
        "İstanbul"
    );

    let decomposed = "i\u{307}stanbul market";
    let decomposed_spans =
        build_search_highlight_spans(decomposed, &"İSTANBUL".to_lowercase(), search_color);
    assert_eq!(decomposed_spans.len(), 1);
    assert_eq!(
        &decomposed[decomposed_spans[0].start..decomposed_spans[0].end],
        "i\u{307}stanbul"
    );

    assert!(build_search_highlight_spans("abc", "", search_color).is_empty());
    assert!(build_search_highlight_spans("", "abc", search_color).is_empty());
}

#[test]
fn ascii_highlight_fast_path_handles_overlapping_and_case_insensitive_matches() {
    let theme = Theme::dark();
    let c = theme.palette.accent;
    let overlap = build_search_highlight_spans("AAA baaAA", "aa", c);
    assert_eq!(overlap.len(), 2);
    assert_eq!((overlap[0].start, overlap[0].end), (0, 3));
    assert_eq!((overlap[1].start, overlap[1].end), (5, 9));

    let too_long = build_search_highlight_spans("btc", "bitcoin", c);
    assert!(too_long.is_empty());

    let mixed = build_search_highlight_spans("Fed cuts CPI rate by 25bps", "cPi", c);
    assert_eq!(mixed.len(), 1);
    assert_eq!(
        &"Fed cuts CPI rate by 25bps"[mixed[0].start..mixed[0].end],
        "CPI"
    );
}

#[test]
fn geometry_constants_and_row_shape_estimator_match_contract() {
    let theme = Theme::dark();

    assert_eq!(DAY_HEADER_HEIGHT_PX, 28.0);
    assert_eq!(HEADLINES_ITEM_HEIGHT_PX, 52.0);

    let hdr = day_header_metrics();
    assert_eq!(hdr.shape, RowShapeKey::DayHeader);
    assert_eq!(hdr.total_h, DAY_HEADER_HEIGHT_PX);

    let compact = estimate_row_shape(
        NewsViewMode::Headlines,
        400.0,
        44.0,
        Some("Title"),
        "Long body text that wraps many times in feed mode",
        &theme,
    );
    let compact2 = estimate_row_shape(NewsViewMode::Headlines, 900.0, 64.0, None, "Short", &theme);
    assert_eq!(compact.shape, RowShapeKey::HeadlinesItem);
    assert_eq!(compact, compact2);
    assert_eq!(compact.total_h, HEADLINES_ITEM_HEIGHT_PX);

    let feed_titleless = estimate_row_shape(
        NewsViewMode::Feed,
        800.0,
        48.0,
        None,
        "Short headline",
        &theme,
    );
    assert_eq!(feed_titleless.body_h, 0.0);
    assert!(matches!(
        feed_titleless.shape,
        RowShapeKey::FeedItem {
            has_title: false,
            body_h_px: 0,
            ..
        }
    ));

    let feed_long = estimate_row_shape(
        NewsViewMode::Feed,
        320.0,
        48.0,
        Some("A long multi-line title about macro policy and treasury yields"),
        "A very long body paragraph repeated many times so that it wraps across multiple lines in a narrow viewport width without clipping any glyph content.",
        &theme,
    );
    assert!(feed_long.total_h > feed_titleless.total_h);
    assert!(matches!(
        feed_long.shape,
        RowShapeKey::FeedItem {
            has_title: true,
            ..
        }
    ));

    let nan_safe = estimate_row_shape(
        NewsViewMode::Feed,
        f32::NAN,
        f32::INFINITY,
        Some("Title"),
        "Body",
        &theme,
    );
    assert!(nan_safe.total_h.is_finite());
    assert!(nan_safe.primary_h >= BADGE_HEIGHT_PX);
    assert!(nan_safe.body_h >= FEED_BODY_MIN_HEIGHT_PX);

    let nan_metrics = feed_row_metrics(true, f32::NAN, f32::NEG_INFINITY);
    assert_eq!(nan_metrics.primary_h, BADGE_HEIGHT_PX);
    assert_eq!(nan_metrics.body_h, FEED_BODY_MIN_HEIGHT_PX);
    assert!(nan_metrics.total_h.is_finite());
}

proptest! {
    #[test]
    fn prop_search_highlight_spans_utf8_safe_sorted_non_overlapping_color_only(
        text in "([a-zA-Z0-9 İKß中比特币\\s]{0,64})",
        search in "([a-zA-Z0-9 iK中比]{0,8})",
    ) {
        let theme = Theme::dark();
        let spans = build_search_highlight_spans(&text, &search, theme.palette.accent);
        let mut prev_end = 0usize;
        for span in &spans {
            prop_assert!(span.start < span.end);
            prop_assert!(span.end <= text.len());
            prop_assert!(span.start >= prev_end);
            prop_assert!(text.is_char_boundary(span.start));
            prop_assert!(text.is_char_boundary(span.end));
            prop_assert!(span.color.is_some());
            prop_assert!(span.font_weight.is_none());
            prop_assert!(span.font_slant.is_none());
            prop_assert!(span.underline.is_none());
            prev_end = span.end;
        }
    }

    #[test]
    fn prop_estimate_row_shape_bounds_are_finite_and_ordered(
        feed_w in prop::num::f32::ANY,
        badge_w in prop::num::f32::ANY,
        has_title in any::<bool>(),
        title_text in "[a-zA-Z0-9 ]{0,80}",
        body_text in "[a-zA-Z0-9 \n]{1,200}",
    ) {
        let theme = Theme::dark();
        let metrics = estimate_row_shape(
            NewsViewMode::Feed,
            feed_w,
            badge_w,
            has_title.then_some(title_text.as_str()),
            &body_text,
            &theme,
        );
        prop_assert!(metrics.primary_h.is_finite());
        prop_assert!(metrics.body_h.is_finite());
        prop_assert!(metrics.total_h.is_finite());
        prop_assert!(metrics.primary_h >= BADGE_HEIGHT_PX);
        prop_assert!(metrics.total_h >= 2.0 * ROW_PAD_Y_PX + BADGE_HEIGHT_PX + ROW_V_GAP_PX + META_ROW_HEIGHT_PX + ROW_DIVIDER_PX);
    }

    #[test]
    fn prop_dedup_fingerprint_reflexive_symmetric_and_url_invariant(
        words in prop::collection::vec("[a-z]{3,8}", 2..16),
    ) {
        let body = words.join(" ");
        let body_with_marker = format!("[BREAKING] {body} https://example.com/x");
        let fp_a = compute_fingerprint(None, &body);
        let fp_b = compute_fingerprint(None, &body_with_marker);
        prop_assert!(fingerprints_match(&fp_a, &fp_a));
        prop_assert!(fingerprints_match(&fp_a, &fp_b));
        prop_assert_eq!(fingerprints_match(&fp_a, &fp_b), fingerprints_match(&fp_b, &fp_a));
    }
}

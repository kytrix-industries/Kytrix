use i18n::locale::Locale;
use kytrix_model::domains::NewsSource;
use proptest::prelude::*;
use smol_str::SmolStr;
use ui::theme::Theme;

use super::text::*;
use crate::config::NewsViewMode;

#[test]
fn url_extraction_dedups_strips_punctuation_and_caps_at_six() {
    let urls = extract_all_urls(
        Some("https://example.com/lead,"),
        "Check (https://example.com/lead), https://a.io/1! http://b.org/2?x=1; \
         https://c.net/3 https://d.dev/4 https://e.co/5 https://f.ai/6 https://g.me/7 \
         http://bad host https://not_a_host",
    );
    assert_eq!(urls.len(), MAX_EXTRACTED_URLS);
    assert_eq!(urls[0], "https://example.com/lead");
    assert_eq!(urls[1], "https://a.io/1");
    assert_eq!(urls[2], "http://b.org/2?x=1");
    assert_eq!(urls[3], "https://c.net/3");
    assert_eq!(urls[4], "https://d.dev/4");
    assert_eq!(urls[5], "https://e.co/5");
}

#[test]
fn keyword_rules_and_breaking_markers_match_accurately() {
    let rules = CompiledKeywordRules::compile(
        &[
            SmolStr::new_static("  FED "),
            SmolStr::new_static("bitcoin"),
            SmolStr::new_static("fed"),
            SmolStr::new_static(""),
        ],
        &[
            SmolStr::new_static("Sponsored"),
            SmolStr::new_static("promo"),
        ],
    );
    assert_eq!(rules.watch_keywords(), &["fed", "bitcoin"]);
    assert_eq!(rules.excluded_keywords(), &["sponsored", "promo"]);
    assert!(!rules.is_excluded("fed cuts rates today"));
    assert!(rules.is_excluded("this is a sponsored post"));

    let matched = rules.matched_watch_keywords("fed signals bitcoin liquidity boost");
    assert_eq!(matched.as_slice(), &["fed", "bitcoin"]);

    assert!(detect_breaking_marker(
        Some("[BREAKING] CPI"),
        "Core CPI 3.0%",
        NewsSource::Telegram
    ));
    assert!(detect_breaking_marker(
        None,
        "URGENT: Emergency meeting called",
        NewsSource::Telegram
    ));
    assert!(detect_breaking_marker(
        None,
        "JUST IN: Rate decision out",
        NewsSource::Telegram
    ));
    assert!(detect_breaking_marker(
        None,
        "ALERT: Exchange halt",
        NewsSource::Telegram
    ));
    assert!(detect_breaking_marker(
        None,
        "*FED CUTS 25BPS",
        NewsSource::FinancialJuice
    ));
    assert!(!detect_breaking_marker(
        None,
        "*Not financial juice marker",
        NewsSource::Telegram
    ));
    assert!(!detect_breaking_marker(
        None,
        "Non-breaking update on yields",
        NewsSource::Telegram
    ));
}

#[test]
fn dedup_fingerprint_matches_cross_source_near_duplicates_and_cjk() {
    let fp_tg = compute_fingerprint(
        Some("[BREAKING] Fed cuts interest rates by 25 bps"),
        "The Federal Reserve lowered its benchmark rate by 25 basis points today https://t.me/news/1",
    );
    let fp_fj = compute_fingerprint(
        None,
        "*Fed cuts interest rates by 25 bps; The Federal Reserve lowered its benchmark rate by 25 basis points today https://fj.com/2",
    );
    assert!(fingerprints_match(&fp_tg, &fp_fj));

    let fp_other = compute_fingerprint(
        Some("Ethereum staking deposits reach new monthly high"),
        "Validators added 120,000 ETH over the past 48 hours.",
    );
    assert!(!fingerprints_match(&fp_tg, &fp_other));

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
}

#[test]
fn highlight_spans_handle_unicode_case_folding_and_search_precedence() {
    let theme = Theme::dark();
    let search_color = theme.palette.accent;
    let watch_color = theme.palette.warning;

    let text = "İstanbul FED Kelvin fed";
    let watch = [SmolStr::new_static("istanbul"), SmolStr::new_static("fed")];
    let spans = build_highlight_spans(text, "fed", &watch, search_color, watch_color);
    assert_eq!(spans.len(), 3);
    for s in &spans {
        assert!(text.is_char_boundary(s.start));
        assert!(text.is_char_boundary(s.end));
        assert!(s.font_weight.is_none());
        assert!(s.font_slant.is_none());
        assert!(s.underline.is_none());
    }
    assert_eq!(&text[spans[0].start..spans[0].end], "İstanbul");
    assert_eq!(spans[0].color, Some(watch_color));
    assert_eq!(&text[spans[1].start..spans[1].end], "FED");
    assert_eq!(spans[1].color, Some(search_color));
    assert_eq!(&text[spans[2].start..spans[2].end], "fed");
    assert_eq!(spans[2].color, Some(search_color));

    let partial = build_highlight_spans(
        "Istanbul market",
        "tan",
        &[SmolStr::new_static("istanbul")],
        search_color,
        watch_color,
    );
    assert_eq!(partial.len(), 3);
    assert_eq!(&"Istanbul market"[partial[0].start..partial[0].end], "Is");
    assert_eq!(partial[0].color, Some(watch_color));
    assert_eq!(&"Istanbul market"[partial[1].start..partial[1].end], "tan");
    assert_eq!(partial[1].color, Some(search_color));
    assert_eq!(&"Istanbul market"[partial[2].start..partial[2].end], "bul");
    assert_eq!(partial[2].color, Some(watch_color));

    let pre_lower_watch = [SmolStr::new("İSTANBUL".to_lowercase())];
    let turkish_watch_spans = build_highlight_spans(
        "İstanbul market",
        "",
        &pre_lower_watch,
        search_color,
        watch_color,
    );
    assert_eq!(turkish_watch_spans.len(), 1);
    assert_eq!(
        &"İstanbul market"[turkish_watch_spans[0].start..turkish_watch_spans[0].end],
        "İstanbul"
    );
    assert_eq!(turkish_watch_spans[0].color, Some(watch_color));

    let turkish_search_spans = build_highlight_spans(
        "İstanbul market",
        "İSTANBUL",
        &[],
        search_color,
        watch_color,
    );
    assert_eq!(turkish_search_spans.len(), 1);
    assert_eq!(
        &"İstanbul market"[turkish_search_spans[0].start..turkish_search_spans[0].end],
        "İstanbul"
    );
    assert_eq!(turkish_search_spans[0].color, Some(search_color));

    let decomposed_text = "i\u{307}stanbul market";
    let decomposed_spans = build_highlight_spans(
        decomposed_text,
        &"İSTANBUL".to_lowercase(),
        &[],
        search_color,
        watch_color,
    );
    assert_eq!(decomposed_spans.len(), 1);
    assert_eq!(
        &decomposed_text[decomposed_spans[0].start..decomposed_spans[0].end],
        "i\u{307}stanbul"
    );
}

#[test]
fn row_shape_estimator_derives_theme_heights_and_bounds_lines() {
    let theme = Theme::dark();
    let hdr = day_header_shape(&theme);
    assert_eq!(hdr.key, RowShapeKey::DayHeader);
    assert_eq!(hdr.height_px, theme.chrome.row_height.0);
    assert_eq!(
        day_header_shape_for_mode(NewsViewMode::Feed, 800.0, &theme),
        hdr
    );

    let compact = estimate_row_shape(
        NewsViewMode::Headlines,
        400.0,
        Some("Title"),
        "Long body text that wraps many times in feed mode",
        true,
        &theme,
    );
    let compact2 = estimate_row_shape(NewsViewMode::Headlines, 900.0, None, "Short", false, &theme);
    assert_eq!(compact.key, compact2.key);
    assert_eq!(compact.height_px, compact2.height_px);
    let compact_hdr = day_header_shape_for_mode(NewsViewMode::Headlines, 400.0, &theme);
    assert_eq!(compact_hdr.key, RowShapeKey::DayHeader);
    assert_eq!(compact_hdr.height_px, compact.height_px);

    let feed_short = estimate_row_shape(
        NewsViewMode::Feed,
        800.0,
        None,
        "Short headline",
        false,
        &theme,
    );
    let feed_long = estimate_row_shape(
        NewsViewMode::Feed,
        320.0,
        Some("A long multi-line title about macro policy and treasury yields"),
        "A very long body paragraph repeated many times so that it wraps across multiple lines in a narrow viewport width without clipping any glyph content.",
        true,
        &theme,
    );
    assert!(feed_long.height_px > feed_short.height_px);
    assert!(matches!(
        feed_long.key,
        RowShapeKey::Item {
            mode: NewsViewMode::Feed,
            title_lines: 1..=2,
            body_lines: 1..=4,
            has_footer: true,
        }
    ));

    let urls_body = "Links https://a.example.com/1 https://b.example.com/2 https://c.example.com/3 https://d.example.com/4 https://e.example.com/5 https://f.example.com/6 https://g.example.com/7";
    let feed_urls = estimate_row_shape(
        NewsViewMode::Feed,
        920.0,
        Some("Multi-link story"),
        urls_body,
        true,
        &theme,
    );
    assert!(matches!(
        feed_urls.key,
        RowShapeKey::Item {
            mode: NewsViewMode::Feed,
            title_lines: 1,
            body_lines: 2..=4,
            has_footer: true,
        }
    ));
    assert!(feed_urls.height_px >= 100.0);
}

proptest! {
    #[test]
    fn prop_highlight_spans_utf8_safe_sorted_non_overlapping_color_only(
        text in "([a-zA-Z0-9 İKß中比特币\\s]{0,64})",
        search in "([a-zA-Z0-9 iK中比]{0,8})",
        watches in prop::collection::vec("([a-zA-Z0-9 iK中比]{0,8})", 0..4),
    ) {
        let theme = Theme::dark();
        let watch_smol: Vec<SmolStr> = watches.into_iter().map(SmolStr::new).collect();
        let spans = build_highlight_spans(
            &text,
            &search,
            &watch_smol,
            theme.palette.accent,
            theme.palette.warning,
        );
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
    fn prop_extract_all_urls_bounded_unique_and_trimmed(
        prefix in "[a-zA-Z0-9 ]{0,20}",
        hosts in prop::collection::vec("[a-z]{3,8}", 0..10),
    ) {
        let mut text = prefix;
        for (i, host) in hosts.iter().enumerate() {
            text.push_str(&format!(" https://{host}.com/p{i}), "));
        }
        let urls = extract_all_urls(None, &text);
        prop_assert!(urls.len() <= MAX_EXTRACTED_URLS);
        for (idx, u) in urls.iter().enumerate() {
            prop_assert!(u.starts_with("http://") || u.starts_with("https://"));
            prop_assert!(!u.ends_with(['.', ',', ';', ':', '!', '?', ')', '"', '\'']));
            for other in &urls[idx + 1..] {
                prop_assert_ne!(u, other);
            }
        }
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

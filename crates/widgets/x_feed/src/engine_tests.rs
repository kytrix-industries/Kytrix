use data_core::time::UnixMillis;
use kytrix_model::domains::{
    XFeedEvent, XMedia, XPost, XPostContent, XPostReference, XPostsBatch, XRepostedPost,
    XTextSegment, XUserProfile,
};
use proptest::prelude::*;
use smol_str::SmolStr;
use ui::{text::shaper::TextShaper, theme::Theme};

use super::engine::*;
use crate::{
    config::{AccountScope, ContentFilterMask, FeedLayoutMode, MediaDisplayMode, XFeedConfig},
    flash::FlashTier,
    translate::{TranslationCache, TranslationEntry, TranslationStatus},
};

fn profile(id: u64, username: &str, display_name: &str) -> XUserProfile {
    XUserProfile {
        x_user_id: id,
        username: SmolStr::new(username),
        display_name: SmolStr::new(display_name),
        avatar_url: SmolStr::new(format!("https://pbs.twimg.com/profile/{id}.jpg")),
        verified: true,
        revision: 1,
        description: SmolStr::new_static("Bio"),
        followers_count: 1_000,
        following_count: 100,
        protected: false,
    }
}

fn content(post_id: u64, ts: i64, user_id: u64, text: &str) -> XPostContent {
    XPostContent {
        post_id,
        timestamp_ms: UnixMillis::new(ts).expect("ts"),
        x_user_id: user_id,
        text_segments: vec![XTextSegment {
            text: SmolStr::new(text),
            url: None,
        }],
        media: Vec::new(),
    }
}

#[test]
fn ring_buffer_dedups_orders_desc_and_evicts_at_500() {
    let mut engine = XFeedEngine::new();
    let filter = CompiledFilter::from_config(&XFeedConfig::default(), "");

    let mut posts = Vec::with_capacity(550);
    for i in 1..=550_u64 {
        posts.push(XPost {
            content: content(i, 1_700_000_000_000 + i as i64 * 1_000, 10, "Alpha"),
            reference: None,
        });
    }
    let batch = XPostsBatch {
        posts,
        profiles: vec![profile(10, "alice", "Alice")],
    };
    engine.accept_batch(batch, &filter, false, false);
    assert_eq!(engine.len(), MAX_TWEETS);
    assert_eq!(engine.visible_len(), MAX_TWEETS);
    assert_eq!(engine.all_posts.front().expect("head").outer_post_id, 550);
    assert_eq!(engine.all_posts.back().expect("tail").outer_post_id, 51);

    let dup = engine.accept_live_event(
        XFeedEvent::Post {
            post: XPost {
                content: content(550, 1_700_000_550_000, 10, "Alpha"),
                reference: None,
            },
            profiles: Vec::new(),
        },
        &filter,
        false,
    );
    assert!(dup.inserted_ids.is_empty());
    assert_eq!(engine.len(), MAX_TWEETS);
}

#[test]
fn repost_quote_unwrapping_fallback_profiles_and_url_safety_match_contract() {
    let mut engine = XFeedEngine::new();
    let repost = XPost {
        content: content(900, 2_000, 1, ""),
        reference: Some(XPostReference::Repost(XRepostedPost {
            content: XPostContent {
                post_id: 901,
                timestamp_ms: UnixMillis::new(1_900).expect("ts"),
                x_user_id: 2,
                text_segments: vec![
                    XTextSegment {
                        text: SmolStr::new_static("BTC rally "),
                        url: None,
                    },
                    XTextSegment {
                        text: SmolStr::new_static("link"),
                        url: Some(SmolStr::new_static("https://example.com")),
                    },
                ],
                media: vec![XMedia::Video {
                    playback_url: SmolStr::new_static("https://video.twimg.com/v.mp4"),
                    thumbnail_url: SmolStr::new_static("https://pbs.twimg.com/thumb.jpg"),
                    width: 1280,
                    height: 720,
                }],
            },
            quote: Some(content(902, 1_800, 3, "Quoted ETH note")),
        })),
    };

    let cfg = XFeedConfig::default();
    let filter = CompiledFilter::from_config(&cfg, "");
    engine.accept_batch(
        XPostsBatch {
            posts: vec![repost],
            profiles: vec![profile(1, "reposter", "Reposter")],
        },
        &filter,
        false,
        false,
    );

    let indexed = engine.post(900).expect("indexed");
    assert!(indexed.is_repost);
    assert!(indexed.has_quote);
    assert!(indexed.has_media);
    assert_eq!(indexed.outer_user_id, 1);
    assert_eq!(indexed.primary_user_id, 2);
    assert_eq!(indexed.primary_post_id, 901);
    assert_eq!(indexed.quote_post_id, Some(902));
    assert_eq!(indexed.quote_user_id, Some(3));

    let missing = engine.author(2);
    assert!(missing.is_fallback);
    assert_eq!(missing.username, "user_2");
    assert_eq!(missing.permalink(901), "https://x.com/i/web/status/901");

    let present = engine.author(1);
    assert!(!present.is_fallback);
    assert_eq!(present.permalink(900), "https://x.com/reposter/status/900");

    assert!(is_safe_http_url("https://x.com/reposter/status/900"));
    assert!(is_safe_http_url("http://example.com/a"));
    assert!(!is_safe_http_url("javascript:alert(1)"));
    assert!(!is_safe_http_url("file:///etc/passwd"));
    assert!(!is_safe_http_url("https://bad url.com"));
}

#[test]
fn compiled_filter_evaluates_scope_muted_content_mask_keywords_and_search() {
    let mut engine = XFeedEngine::new();
    let p_repost = XPost {
        content: content(1, 10_000, 10, ""),
        reference: Some(XPostReference::Repost(XRepostedPost {
            content: content(11, 9_000, 20, "Bitcoin ETF inflow"),
            quote: None,
        })),
    };
    let p_muted = XPost {
        content: content(2, 11_000, 30, "Airdrop spam link"),
        reference: None,
    };
    let p_vip = XPost {
        content: content(3, 12_000, 40, "Macro CPI surprise"),
        reference: None,
    };

    let default_filter = CompiledFilter::from_config(&XFeedConfig::default(), "");
    engine.accept_batch(
        XPostsBatch {
            posts: vec![p_repost, p_muted, p_vip],
            profiles: vec![
                profile(10, "alice", "Alice"),
                profile(20, "bob", "Bob"),
                profile(30, "spammer", "Spammer"),
                profile(40, "macro_vip", "Macro VIP"),
            ],
        },
        &default_filter,
        false,
        false,
    );

    let mut cfg = XFeedConfig {
        account_scope: AccountScope::Selected(vec![10, 40]),
        vip_accounts: vec![40],
        muted_accounts: vec![30],
        content_mask: ContentFilterMask::DEFAULT.without(ContentFilterMask::REPOSTS),
        highlight_keywords: vec![SmolStr::new_static("CPI")],
        discard_keywords: vec![SmolStr::new_static("spam")],
        match_highlight_only: true,
        ..XFeedConfig::default()
    };
    let filter = CompiledFilter::from_config(&cfg, "macro");
    engine.rebuild_visible(&filter);
    assert_eq!(engine.visible_len(), 1);
    assert_eq!(engine.visible_rows[0].tweet_id, 3);
    assert!(engine.visible_rows[0].match_info.is_vip);
    assert!(engine.visible_rows[0].match_info.has_keyword_hit);

    cfg.content_mask = ContentFilterMask::DEFAULT;
    cfg.match_highlight_only = false;
    let filter_with_repost = CompiledFilter::from_config(&cfg, "etf");
    engine.rebuild_visible(&filter_with_repost);
    assert_eq!(engine.visible_len(), 1);
    assert_eq!(engine.visible_rows[0].tweet_id, 1);
}

#[test]
fn frozen_pending_unread_queues_without_mutating_visible_rows_until_flush() {
    let mut engine = XFeedEngine::new();
    let cfg = XFeedConfig {
        vip_accounts: vec![2],
        highlight_keywords: vec![SmolStr::new_static("urgent")],
        ..XFeedConfig::default()
    };
    let filter = CompiledFilter::from_config(&cfg, "");

    engine.accept_batch(
        XPostsBatch {
            posts: vec![XPost {
                content: content(1, 1_000, 1, "Initial"),
                reference: None,
            }],
            profiles: vec![profile(1, "u1", "U1"), profile(2, "u2", "U2")],
        },
        &filter,
        false,
        false,
    );
    assert_eq!(engine.visible_len(), 1);

    let out1 = engine.accept_live_event(
        XFeedEvent::Post {
            post: XPost {
                content: content(2, 2_000, 1, "Normal frozen"),
                reference: None,
            },
            profiles: Vec::new(),
        },
        &filter,
        true,
    );
    let out2 = engine.accept_live_event(
        XFeedEvent::Post {
            post: XPost {
                content: content(3, 3_000, 2, "VIP urgent"),
                reference: None,
            },
            profiles: Vec::new(),
        },
        &filter,
        true,
    );

    assert!(!out1.visible_changed);
    assert!(!out2.visible_changed);
    assert_eq!(engine.visible_len(), 1);
    assert_eq!(engine.pending_unread.total, 2);
    assert_eq!(engine.pending_unread.priority_count, 1);

    let flushed = engine.flush_pending(&filter);
    assert_eq!(
        flushed,
        vec![(2, FlashTier::Normal), (3, FlashTier::Priority)]
    );
    assert!(engine.pending_unread.is_empty());
    assert_eq!(engine.visible_len(), 3);
    assert_eq!(engine.visible_rows[0].tweet_id, 3);
}

#[test]
fn unicode_safe_highlight_and_link_merging_handles_multibyte_and_turkish_i() {
    let text = "İstanbul BTC rally https://t.co/btc 中国比特币";
    let link_start = text.find("https://").expect("link");
    let link_end = link_start + "https://t.co/btc".len();
    let links = vec![TweetTextLink {
        range: link_start..link_end,
        url: SmolStr::new_static("https://t.co/btc"),
    }];
    let needles = vec![
        SmolStr::new_static("btc"),
        SmolStr::new_static("i\u{307}stanbul"),
        SmolStr::new_static("比特币"),
    ];
    let highlights = find_highlight_ranges(text, &needles);
    assert!(!highlights.is_empty());
    for r in &highlights {
        assert!(text.is_char_boundary(r.start));
        assert!(text.is_char_boundary(r.end));
    }

    let merged = merge_links_and_highlights(text, &links, &highlights);
    assert!(
        merged
            .iter()
            .any(|s| s.kind == SpanKind::LinkAndHighlight && s.url.is_some())
    );
    for w in merged.windows(2) {
        assert!(w[0].end <= w[1].start);
    }
    for s in &merged {
        assert!(text.is_char_boundary(s.start));
        assert!(text.is_char_boundary(s.end));
    }
}

#[test]
fn row_height_table_maintains_monotone_offsets_visible_range_and_incremental_deltas() {
    let mut engine = XFeedEngine::new();
    let filter = CompiledFilter::from_config(&XFeedConfig::default(), "");
    let mut posts = Vec::new();
    for i in 1..=20_u64 {
        let body = if i % 2 == 0 {
            "Short post"
        } else {
            "Longer post with multiple lines of text that wraps across several lines in narrow viewports to verify variable height prefix sums"
        };
        posts.push(XPost {
            content: content(i, 1_000_000 + i as i64 * 1_000, 1, body),
            reference: None,
        });
    }
    engine.accept_batch(
        XPostsBatch {
            posts,
            profiles: vec![profile(1, "alice", "Alice")],
        },
        &filter,
        false,
        false,
    );

    let mut shaper = TextShaper::new();
    let theme = Theme::dark();
    let mut translations = TranslationCache::default();
    translations.finish_ready(20, "zh", SmolStr::new_static("你好"), None);

    engine.height_table.rebuild_heights(
        &engine.visible_rows,
        &engine.posts_by_id,
        380.0,
        FeedLayoutMode::Card,
        MediaDisplayMode::Show,
        &translations,
        &mut shaper,
        &theme,
    );
    assert_eq!(engine.height_table.row_heights.len(), 20);
    assert!(engine.height_table.total_height > 1_000.0);
    for w in engine.height_table.row_offsets.windows(2) {
        assert!(w[0] < w[1]);
    }

    let range = engine.height_table.visible_range(200.0, 300.0, 2);
    assert!(!range.is_empty());
    assert!(range.end <= 20);

    let prev_total = engine.height_table.total_height;
    let prev_row5_offset = engine.height_table.row_offsets[5];
    let delta = engine.height_table.update_single_row_height(2, 250.0);
    assert!((engine.height_table.total_height - (prev_total + delta)).abs() < 1e-3);
    assert!((engine.height_table.row_offsets[5] - (prev_row5_offset + delta)).abs() < 1e-3);

    let wire_h = measure_row_height(
        engine.post(19).expect("post"),
        380.0,
        false,
        FeedLayoutMode::CompactWire,
        MediaDisplayMode::Collapsed,
        Some(&TranslationEntry {
            status: TranslationStatus::Loading,
            collapsed: false,
            revision: 1,
        }),
        &mut shaper,
        &theme,
    );
    assert!(wire_h >= 46.0);
}

#[test]
fn repost_translation_uses_primary_post_id_in_height_table() {
    let mut engine = XFeedEngine::new();
    let filter = CompiledFilter::from_config(&XFeedConfig::default(), "");
    let repost = XPost {
        content: content(9_000, 1_750_000_000_000, 1, ""),
        reference: Some(XPostReference::Repost(XRepostedPost {
            content: content(9_001, 1_750_000_000_000, 2, "Federal Reserve announcement"),
            quote: None,
        })),
    };
    engine.accept_batch(
        XPostsBatch {
            posts: vec![repost],
            profiles: vec![
                profile(1, "reposter", "Reposter"),
                profile(2, "author", "Author"),
            ],
        },
        &filter,
        false,
        false,
    );

    let mut shaper = TextShaper::new();
    let theme = Theme::dark();
    let mut translations = TranslationCache::new(16, "zh");

    engine.height_table.rebuild_heights(
        &engine.visible_rows,
        &engine.posts_by_id,
        380.0,
        FeedLayoutMode::Card,
        MediaDisplayMode::Show,
        &translations,
        &mut shaper,
        &theme,
    );
    let untranslated_h = engine.height_table.row_heights[0];

    assert!(translations.finish_ready(
        9_001,
        "zh",
        SmolStr::new_static("美联储声明：利率维持不变，市场情绪显著波动。"),
        None,
    ));
    engine.height_table.rebuild_heights(
        &engine.visible_rows,
        &engine.posts_by_id,
        380.0,
        FeedLayoutMode::Card,
        MediaDisplayMode::Show,
        &translations,
        &mut shaper,
        &theme,
    );
    let translated_h = engine.height_table.row_heights[0];
    assert!(translated_h > untranslated_h);
}

#[test]
fn frozen_wraparound_at_500_keeps_visible_rows_and_height_table_in_sync() {
    let mut engine = XFeedEngine::new();
    let filter = CompiledFilter::from_config(&XFeedConfig::default(), "");
    let mut posts = Vec::with_capacity(MAX_TWEETS);
    for i in 1..=MAX_TWEETS as u64 {
        posts.push(XPost {
            content: content(i, 1_700_000_000_000 + i as i64 * 1_000, 10, "Post"),
            reference: None,
        });
    }
    engine.accept_batch(
        XPostsBatch {
            posts,
            profiles: vec![profile(10, "alice", "Alice")],
        },
        &filter,
        false,
        false,
    );
    let mut shaper = TextShaper::new();
    let theme = Theme::dark();
    let translations = TranslationCache::default();
    engine.height_table.rebuild_heights(
        &engine.visible_rows,
        &engine.posts_by_id,
        420.0,
        FeedLayoutMode::Card,
        MediaDisplayMode::Show,
        &translations,
        &mut shaper,
        &theme,
    );
    assert_eq!(engine.visible_rows.len(), MAX_TWEETS);
    assert_eq!(engine.height_table.row_heights.len(), MAX_TWEETS);

    let outcome = engine.accept_live_event(
        XFeedEvent::Post {
            post: XPost {
                content: content(501, 1_700_000_501_000, 10, "Live 501"),
                reference: None,
            },
            profiles: Vec::new(),
        },
        &filter,
        true,
    );
    assert!(
        outcome.visible_changed
            || engine.visible_rows.len() == engine.height_table.row_heights.len()
    );
}

#[test]
fn unicode_case_folding_expansion_and_max_keyword_bytes_truncation_do_not_panic() {
    let mut cfg = XFeedConfig::default();
    let long_turkish = "İ".repeat(40);
    let long_cjk = format!("中{}", "🚀".repeat(20));
    cfg.highlight_keywords = vec![
        SmolStr::new(long_turkish),
        SmolStr::new(long_cjk),
        SmolStr::new_static("SS"),
        SmolStr::new_static("İ"),
        SmolStr::new_static("   "),
    ];
    cfg.normalize();
    for kw in &cfg.highlight_keywords {
        assert!(kw.len() <= crate::config::MAX_KEYWORD_BYTES);
        assert!(std::str::from_utf8(kw.as_bytes()).is_ok());
    }

    let filter = CompiledFilter::from_config(&cfg, "");
    let text = "Straße SS 🚀 İstanbul 中🚀";
    let ranges = find_highlight_ranges(text, &filter.highlight_needles);
    assert!(!ranges.is_empty());
    for r in &ranges {
        assert!(text.is_char_boundary(r.start));
        assert!(text.is_char_boundary(r.end));
    }
    let links = vec![TweetTextLink {
        range: 0..text.len(),
        url: SmolStr::new_static("https://example.com"),
    }];
    let merged = merge_links_and_highlights(text, &links, &ranges);
    for s in &merged {
        assert!(text.is_char_boundary(s.start));
        assert!(text.is_char_boundary(s.end));
    }
    assert!(merged.iter().any(|s| s.kind == SpanKind::LinkAndHighlight));
}

#[test]
fn selection_data_indexes_by_user_id_and_matches_lower_needle() {
    let mut hints = ahash::AHashMap::new();
    hints.insert(202, SmolStr::new_static("GhostHandle"));
    let s1 = kytrix_model::domains::XSelection {
        x_user_id: 101,
        status: kytrix_model::domains::XSelectionStatus::Active,
        created_at_ms: UnixMillis::ZERO,
        updated_at_ms: UnixMillis::ZERO,
        profile: Some(profile(101, "MacroDesk", "Global Macro")),
    };
    let s2 = kytrix_model::domains::XSelection {
        x_user_id: 202,
        status: kytrix_model::domains::XSelectionStatus::Paused,
        created_at_ms: UnixMillis::ZERO,
        updated_at_ms: UnixMillis::ZERO,
        profile: None,
    };
    let data = SelectionData::from_vec(vec![s1.clone(), s2.clone()]);
    assert!(data.contains_user_id(101));
    assert!(data.contains_user_id(202));
    assert!(!data.contains_user_id(999));
    assert_eq!(
        data.status_for_user(101),
        Some(kytrix_model::domains::XSelectionStatus::Active)
    );
    assert_eq!(
        data.status_for_user(202),
        Some(kytrix_model::domains::XSelectionStatus::Paused)
    );
    assert_eq!(
        data.get_by_user_id(101)
            .and_then(|s| s.profile.as_ref())
            .map(|p| p.username.as_str()),
        Some("MacroDesk")
    );
    assert!(selection_matches_lower_needle(&s1, &hints, "101"));
    assert!(selection_matches_lower_needle(&s1, &hints, "macrodesk"));
    assert!(selection_matches_lower_needle(&s1, &hints, "global"));
    assert!(!selection_matches_lower_needle(&s1, &hints, "crypto"));
    assert!(selection_matches_lower_needle(&s2, &hints, "ghosthandle"));
}

#[test]
fn compiled_filter_set_search_query_matches_pre_lowercased_link_urls() {
    let mut engine = XFeedEngine::new();
    let mut post_content = content(1, 10_000, 10, "Read full report");
    post_content.text_segments.push(XTextSegment {
        text: SmolStr::new_static(" report"),
        url: Some(SmolStr::new_static(
            "https://Research.Example.COM/FOMC-Report",
        )),
    });
    let mut filter = CompiledFilter::from_config(&XFeedConfig::default(), "");
    engine.accept_batch(
        XPostsBatch {
            posts: vec![XPost {
                content: post_content,
                reference: None,
            }],
            profiles: vec![profile(10, "alice", "Alice")],
        },
        &filter,
        false,
        false,
    );
    filter.set_search_query("FOMC-REPORT");
    engine.rebuild_visible(&filter);
    assert_eq!(engine.visible_len(), 1);

    filter.set_search_query("nonexistent-url-token");
    engine.rebuild_visible(&filter);
    assert_eq!(engine.visible_len(), 0);
}

#[test]
fn row_height_table_lazy_visible_measurement_and_live_batch_coalescing() {
    let mut engine = XFeedEngine::new();
    let filter = CompiledFilter::from_config(&XFeedConfig::default(), "");
    let events = vec![
        XFeedEvent::Post {
            post: XPost {
                content: content(
                    1,
                    1_750_000_001_000,
                    10,
                    "Long wrapped text across multiple lines to trigger exact vs estimated delta on narrow viewports",
                ),
                reference: None,
            },
            profiles: vec![
                profile(10, "alice", "Alice"),
                profile(999, "orphan", "Orphan"),
            ],
        },
        XFeedEvent::Post {
            post: XPost {
                content: content(2, 1_750_000_002_000, 11, "Second live post"),
                reference: None,
            },
            profiles: vec![profile(11, "bob", "Bob")],
        },
    ];
    let outcome = engine.accept_live_events(events, &filter, false);
    assert_eq!(outcome.inserted_ids.len(), 2);
    assert!(engine.author_ref(10).is_some());
    assert!(engine.author_ref(11).is_some());
    assert!(engine.author_ref(999).is_none());

    let mut shaper = TextShaper::new();
    let theme = Theme::dark();
    let translations = TranslationCache::default();
    engine.height_table.rebuild_heights(
        &engine.visible_rows,
        &engine.posts_by_id,
        320.0,
        FeedLayoutMode::Card,
        MediaDisplayMode::Show,
        &translations,
        &mut shaper,
        &theme,
    );
    let ver_before = engine.height_table.version();
    let (_delta, changed) = engine.height_table.measure_visible_range(
        VisibleMeasureArgs {
            rows: &engine.visible_rows,
            posts: &engine.posts_by_id,
            range: 0..2,
            first_visible_row_idx: 0,
            width: 320.0,
            layout_mode: FeedLayoutMode::Card,
            media_display: MediaDisplayMode::Show,
            translations: &translations,
            theme: &theme,
        },
        &mut shaper,
    );
    if changed {
        assert!(engine.height_table.version() > ver_before);
    }
    let (_, changed_again) = engine.height_table.measure_visible_range(
        VisibleMeasureArgs {
            rows: &engine.visible_rows,
            posts: &engine.posts_by_id,
            range: 0..2,
            first_visible_row_idx: 0,
            width: 320.0,
            layout_mode: FeedLayoutMode::Card,
            media_display: MediaDisplayMode::Show,
            translations: &translations,
            theme: &theme,
        },
        &mut shaper,
    );
    assert!(!changed_again);
    assert_eq!(RowHeightTable::width_px(320.4), 320);
    assert_eq!(RowHeightTable::width_px(320.6), 321);
}

proptest! {
    #[test]
    fn prop_merge_links_and_highlights_never_splits_utf8_or_overlaps(
        text in "\\PC{0,120}",
        needles in prop::collection::vec("\\PC{1,8}", 0..4),
        link_a in 0_usize..160,
        link_b in 0_usize..160,
    ) {
        let links = if !text.is_empty() {
            let (s, e) = (link_a.min(link_b), link_a.max(link_b));
            vec![TweetTextLink {
                range: s..e,
                url: SmolStr::new_static("https://x.com/i/web/status/1"),
            }]
        } else {
            Vec::new()
        };
        let lower_needles: Vec<SmolStr> = needles
            .iter()
            .map(|s| SmolStr::new(s.to_lowercase()))
            .filter(|s| !s.is_empty())
            .collect();
        let highlights = find_highlight_ranges(&text, &lower_needles);
        let merged = merge_links_and_highlights(&text, &links, &highlights);
        let mut prev_end = 0usize;
        for span in merged {
            prop_assert!(span.start < span.end);
            prop_assert!(span.start >= prev_end);
            prop_assert!(span.end <= text.len());
            prop_assert!(text.is_char_boundary(span.start));
            prop_assert!(text.is_char_boundary(span.end));
            prev_end = span.end;
        }
    }
}

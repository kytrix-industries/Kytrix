use data_core::{decimal::Decimal, time::UnixMillis};
use i18n::locale::Locale;
use kytrix_model::domains::{
    XMedia, XPost, XPostContent, XPostReference, XRepostedPost, XSelection, XSelectionStatus,
    XTextSegment, XUserProfile,
};
use market_model::{
    instrument::{CatalogSnapshot, Instrument, ListingInfo, ListingStatus, QuantityKind},
    venue::{BINANCE_SPOT, CapabilityId, CapabilitySet, VenueId, VenueMask, VenueRoute},
};
use smallvec::SmallVec;
use smol_str::SmolStr;
use time::UtcOffset;
use ui::theme::Theme;

use crate::{
    config::{XFeedConfig, XFeedMarketConfig},
    engine::{DisplayRow, MAX_SESSION_POSTS, XFeedEngine, exact_height_key},
    entities::SpotCatalogIndex,
    text::{
        COMPACT_GUTTER_BREAKPOINT_PX, DAY_HEADER_HEIGHT_PX, ExactRowMetrics, RowShapeFlags,
        RowShapeKey,
    },
    translation::XFeedTranslationController,
};

fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms).expect("ts")
}

fn make_profile(id: u64, username: &str) -> XUserProfile {
    XUserProfile {
        x_user_id: id,
        username: SmolStr::new(username),
        display_name: SmolStr::new(format!("{username} Desk")),
        avatar_url: SmolStr::default(),
        verified: true,
        revision: 1,
        description: SmolStr::default(),
        followers_count: 100,
        following_count: 10,
        protected: false,
    }
}

fn make_selection(
    id: u64,
    status: XSelectionStatus,
    profile: Option<XUserProfile>,
    base_ts: i64,
) -> XSelection {
    XSelection {
        x_user_id: id,
        status,
        swaps_used_30d: 3,
        swaps_limit_30d: 10,
        created_at_ms: ts(base_ts),
        updated_at_ms: ts(base_ts),
        profile,
    }
}

fn make_post(id: u64, edit_root_id: u64, user_id: u64, timestamp_ms: i64, text: &str) -> XPost {
    XPost {
        content: XPostContent {
            post_id: id,
            timestamp_ms: ts(timestamp_ms),
            x_user_id: user_id,
            text_segments: vec![XTextSegment {
                text: SmolStr::new(text),
                url: None,
            }],
            media: Vec::new(),
        },
        edit_root_id,
        is_self_thread: false,
        is_backfill: false,
        stage: 0,
        reference: None,
    }
}

fn btc_index(generation: u64) -> SpotCatalogIndex {
    let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let inst = Instrument::Spot {
        base: SmolStr::new_static("BTC"),
        quote: SmolStr::new_static("USDT"),
        disambiguator: None,
    };
    let info = ListingInfo {
        key: inst.listing_key(route),
        instrument: inst,
        status: ListingStatus::Trading,
        description: None,
        native_symbol: SmolStr::new_static("BTCUSDT"),
        price_tick: Decimal::new(1, 2),
        qty_step: Decimal::new(1, 4),
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: CapabilitySet::EMPTY.with(CapabilityId::Tickers),
    };
    let snap = CatalogSnapshot::new(generation, vec![], vec![info]);
    SpotCatalogIndex::build(
        &snap,
        VenueMask::single(VenueId::Binance),
        &XFeedMarketConfig::default(),
        generation,
    )
}

#[test]
fn engine_handles_edit_upsert_ring_eviction_and_entity_invalidation() {
    let mut engine = XFeedEngine::new();
    let empty_idx = SpotCatalogIndex::empty(1);

    let base_ts = 1_766_137_200_000;
    let out1 = engine.ingest_posts(
        vec![make_post(100, 100, 1, base_ts, "Original $BTC draft")],
        vec![make_profile(1, "alice")],
        UtcOffset::UTC,
        &empty_idx,
    );
    assert_eq!(out1.inserted_post_ids, vec![100]);
    assert!(
        engine
            .get_by_id(100)
            .expect("p100")
            .entities
            .primary_ticker
            .is_none()
    );

    let out_edit = engine.ingest_posts(
        vec![make_post(105, 100, 1, base_ts, "Edited $BTC final")],
        vec![],
        UtcOffset::UTC,
        &empty_idx,
    );
    assert!(out_edit.inserted_post_ids.is_empty());
    assert_eq!(out_edit.updated_post_ids, vec![100]);
    let edited = engine.get_by_id(100).expect("edited");
    assert!(edited.raw.is_edited());
    assert_eq!(edited.body_text.as_str(), "Edited $BTC final");

    let live_idx = btc_index(2);
    assert!(engine.refresh_entities_if_needed(&live_idx));
    assert_eq!(
        engine
            .get_by_id(100)
            .expect("refreshed")
            .entities
            .primary_ticker
            .as_ref()
            .map(|t| t.symbol.as_str()),
        Some("BTC")
    );

    let batch: Vec<XPost> = (0..(MAX_SESSION_POSTS + 25))
        .map(|i| make_post(10_000 + i as u64, 0, 1, base_ts + i as i64 * 1_000, "msg"))
        .collect();
    let out_cap = engine.ingest_posts(batch, vec![], UtcOffset::UTC, &live_idx);
    assert_eq!(out_cap.total_posts, MAX_SESSION_POSTS);
    assert_eq!(out_cap.evicted_post_ids.len(), 26);
    assert!(engine.get_by_id(100).is_none());
}

#[test]
fn engine_filters_groups_by_day_tracks_sticky_anchor_unseen_and_exact_heights() {
    let mut engine = XFeedEngine::new();
    let idx = btc_index(1);
    let theme = Theme::dark();
    let tr = XFeedTranslationController::new();

    let day2_ts = 1_766_137_200_000;
    let day1_ts = day2_ts - 86_400_000;

    engine.set_quota_limit(5);
    engine.set_selections(vec![
        make_selection(
            1,
            XSelectionStatus::Active,
            Some(make_profile(1, "alice")),
            day1_ts,
        ),
        make_selection(
            2,
            XSelectionStatus::PausedByQuota,
            Some(make_profile(2, "bob")),
            day1_ts,
        ),
        make_selection(
            4,
            XSelectionStatus::Active,
            Some(make_profile(4, "spammer")),
            day1_ts,
        ),
    ]);

    let mut media_post = make_post(1, 0, 1, day2_ts + 5_000, "Normal media post $BTC");
    media_post.content.media.push(XMedia::Image {
        image_url: SmolStr::new_static("https://pbs.twimg.com/media/1.jpg"),
        width: 800,
        height: 600,
    });
    let repost = XPost {
        content: XPostContent {
            post_id: 2,
            timestamp_ms: ts(day2_ts + 3_000),
            x_user_id: 2,
            text_segments: vec![],
            media: vec![],
        },
        edit_root_id: 0,
        is_self_thread: false,
        is_backfill: false,
        stage: 0,
        reference: Some(XPostReference::Repost(XRepostedPost {
            content: XPostContent {
                post_id: 99,
                timestamp_ms: ts(day2_ts + 2_000),
                x_user_id: 3,
                text_segments: vec![XTextSegment {
                    text: SmolStr::new_static("Urgent ETF approval"),
                    url: None,
                }],
                media: vec![],
            },
            quote: None,
        })),
    };
    let muted_post = make_post(3, 0, 4, day1_ts + 1_000, "Spam giveaway");
    let older_post = make_post(4, 0, 1, day1_ts, "Yesterday macro note");

    engine.ingest_posts(
        vec![media_post, repost, muted_post, older_post],
        vec![make_profile(3, "carol")],
        UtcOffset::UTC,
        &idx,
    );

    let mut cfg = XFeedConfig::default();
    cfg.toggle_starred_user(1);
    cfg.filter.add_highlight_keyword("etf");
    cfg.toggle_muted_user(4);

    engine.rebuild_projection(&cfg, "", None, 720.0, &tr, &theme, Locale::En);
    assert_eq!(engine.matched_count, 3);
    assert_eq!(engine.day_headers.len(), 2);
    assert!(matches!(
        engine.rows[0],
        DisplayRow::DayHeader { count: 2, .. }
    ));
    assert!(matches!(
        engine.rows[1],
        DisplayRow::Post {
            post_id: 1,
            is_starred: true,
            gutter_keyword_badges: 0,
        }
    ));
    assert!(matches!(
        engine.rows[2],
        DisplayRow::Post {
            post_id: 2,
            is_starred: false,
            gutter_keyword_badges: 1,
        }
    ));

    let sticky0 = engine.sticky_day_header(0.0).expect("sticky");
    assert_eq!(sticky0.count, 2);
    assert_eq!(sticky0.push_y, 0.0);

    let second_hdr_y = engine.row_offsets[engine.day_headers[1].0];
    let sticky_push = engine.sticky_day_header(second_hdr_y - 10.0).expect("push");
    assert!(sticky_push.push_y < 0.0 && sticky_push.push_y >= -DAY_HEADER_HEIGHT_PX);

    let anchor_scroll = engine.row_offsets[2] + 5.0;
    let anchor = engine.current_anchor(anchor_scroll).expect("anchor");
    assert_eq!(anchor.post_id, 2);

    let out_new = engine.ingest_posts(
        vec![
            make_post(50, 0, 1, day2_ts + 15_000, "Fresh starred update"),
            make_post(51, 0, 2, day2_ts + 16_000, "ETF keyword alert"),
        ],
        vec![],
        UtcOffset::UTC,
        &idx,
    );
    engine.rebuild_projection(&cfg, "", None, 720.0, &tr, &theme, Locale::En);
    engine.record_unseen_above(&out_new.inserted_post_ids, Some(anchor.post_id));
    assert_eq!(engine.unseen_above_count, 2);
    assert_eq!(engine.unseen_starred_count, 2);
    assert_eq!(engine.unseen_starred_count(), 2);

    let restored_y = engine.restore_anchor(anchor, 80.0).expect("restored");
    let post2_row = engine
        .rows
        .iter()
        .position(|r| matches!(r, DisplayRow::Post { post_id: 2, .. }))
        .expect("row");
    assert!((engine.row_offsets[post2_row] - restored_y - anchor.rel_offset).abs() < 0.05);

    let flags = RowShapeFlags {
        has_repost: false,
        has_quote: false,
        has_thumbnail: false,
        has_chips: false,
        show_sparkline_rail: false,
        compact_gutter: false,
        gutter_keyword_badges: 0,
    };
    let key = exact_height_key(50, 720.0, tr.revision(), Locale::En, flags);
    let old_h = engine.row_heights[2];
    let delta = engine.reconcile_exact_height(
        2,
        key,
        ExactRowMetrics {
            shape: RowShapeKey::Post {
                has_repost: false,
                has_quote: false,
                has_thumbnail: false,
                has_chips: false,
                show_sparkline_rail: false,
                compact_gutter: false,
                gutter_keyword_badges: 0,
                body_h_px: 48,
                quote_h_px: 0,
            },
            body_h: 48.0,
            quote_h: 0.0,
            total_h: old_h + 20.0,
        },
        3,
    );
    assert!((delta - 20.0).abs() < 0.01);

    cfg.filter.show_reposts = false;
    cfg.filter.media_only = true;
    engine.rebuild_projection(&cfg, "btc", Some(1), 720.0, &tr, &theme, Locale::En);
    assert_eq!(engine.matched_count, 1);

    let summary = engine.selections_summary();
    assert_eq!(summary.total, 3);
    assert_eq!(summary.active, 2);
    assert_eq!(summary.paused_by_quota, 1);
    assert_eq!(summary.quota_limit, 5);
    assert_eq!(summary.swaps_used_30d, 3);
    assert_eq!(summary.swaps_limit_30d, 10);
}

#[test]
fn engine_enforces_monitored_only_ownership_and_splits_starred_from_keywords() {
    let mut engine = XFeedEngine::new();
    let idx = SpotCatalogIndex::empty(1);
    let theme = Theme::dark();
    let tr = XFeedTranslationController::new();
    let base_ts = 1_766_137_200_000;

    engine.set_selections(vec![
        make_selection(
            10,
            XSelectionStatus::Active,
            Some(make_profile(10, "elonmusk")),
            base_ts,
        ),
        make_selection(
            11,
            XSelectionStatus::Active,
            Some(make_profile(11, "desk")),
            base_ts,
        ),
    ]);

    let repost_of_unmonitored = XPost {
        content: XPostContent {
            post_id: 200,
            timestamp_ms: ts(base_ts + 5_000),
            x_user_id: 10,
            text_segments: vec![],
            media: vec![],
        },
        edit_root_id: 0,
        is_self_thread: false,
        is_backfill: false,
        stage: 0,
        reference: Some(XPostReference::Repost(XRepostedPost {
            content: XPostContent {
                post_id: 900,
                timestamp_ms: ts(base_ts + 4_000),
                x_user_id: 99,
                text_segments: vec![XTextSegment {
                    text: SmolStr::new_static("Alpha beta gamma delta epsilon"),
                    url: None,
                }],
                media: vec![],
            },
            quote: None,
        })),
    };
    let unmonitored_post = make_post(201, 0, 99, base_ts + 3_000, "Unmonitored direct post");
    let keyword_only_post = make_post(
        202,
        0,
        11,
        base_ts + 2_000,
        "Alpha and gamma break with delta and epsilon and beta",
    );

    engine.ingest_posts(
        vec![repost_of_unmonitored, unmonitored_post, keyword_only_post],
        vec![make_profile(99, "mikepat711")],
        UtcOffset::UTC,
        &idx,
    );

    let p200 = engine.get_by_id(200).expect("p200");
    assert_eq!(p200.author_user_id, 99);
    assert_eq!(p200.reposter_user_id, Some(10));
    assert_eq!(p200.monitored_owner_id(), 10);

    let mut cfg = XFeedConfig::default();
    cfg.toggle_starred_user(99);
    cfg.toggle_muted_user(99);
    for kw in ["alpha", "beta", "gamma", "delta", "epsilon"] {
        cfg.filter.add_highlight_keyword(kw);
    }

    assert!(!engine.is_post_starred_account(p200, &cfg));
    assert!(!engine.is_post_muted(p200, &cfg));
    assert_eq!(
        engine.count_matched_highlight_keywords_capped(p200, &cfg),
        3
    );
    assert!(engine.is_post_alert_priority(p200, &cfg));

    {
        let mut matched: SmallVec<[&str; 4]> = SmallVec::new();
        engine.collect_matched_highlight_keywords(p200, &cfg, &mut matched);
        assert_eq!(
            matched.as_slice(),
            &["alpha", "beta", "gamma", "delta", "epsilon"]
        );
    }

    let p201 = engine.get_by_id(201).expect("p201");
    assert!(!engine.is_post_starred_account(p201, &cfg));
    assert!(!engine.is_post_muted(p201, &cfg));

    cfg.toggle_starred_user(10);
    assert!(engine.is_post_starred_account(p200, &cfg));

    engine.rebuild_projection(&cfg, "", Some(99), 720.0, &tr, &theme, Locale::En);
    assert_eq!(engine.matched_count, 1);
    assert!(matches!(
        engine.rows[1],
        DisplayRow::Post { post_id: 201, .. }
    ));

    engine.rebuild_projection(&cfg, "", Some(10), 720.0, &tr, &theme, Locale::En);
    assert_eq!(engine.matched_count, 1);
    assert!(matches!(
        engine.rows[1],
        DisplayRow::Post {
            post_id: 200,
            is_starred: true,
            gutter_keyword_badges: 3,
        }
    ));

    cfg.filter.starred_only = true;
    engine.rebuild_projection(&cfg, "", None, 720.0, &tr, &theme, Locale::En);
    assert_eq!(engine.matched_count, 1);
    assert!(matches!(
        engine.rows[1],
        DisplayRow::Post {
            post_id: 200,
            is_starred: true,
            gutter_keyword_badges: 3,
        }
    ));

    cfg.filter.starred_only = false;
    engine.rebuild_projection(
        &cfg,
        "",
        None,
        COMPACT_GUTTER_BREAKPOINT_PX - 20.0,
        &tr,
        &theme,
        Locale::En,
    );
    assert!(engine.rows.iter().all(|r| !matches!(
        r,
        DisplayRow::Post {
            gutter_keyword_badges,
            ..
        } if *gutter_keyword_badges > 0
    )));
}

use data_core::time::UnixMillis;
use i18n::locale::Locale;
use kytrix_model::domains::{NewsItem, NewsKind, NewsSource};
use proptest::prelude::*;
use smol_str::SmolStr;
use time::UtcOffset;
use ui::theme::Theme;

use super::engine::*;
use crate::{
    config::{NewsConfig, NewsViewMode, WARM_MAX_ITEMS},
    text::{CompiledKeywordRules, RowShapeKey},
    translation::NewsTranslationController,
};

fn make_news(
    id: &str,
    ts_ms: i64,
    kind: NewsKind,
    source: NewsSource,
    channel: Option<&str>,
    title: Option<&str>,
    content: &str,
) -> NewsItem {
    NewsItem {
        id: SmolStr::new(id),
        kind,
        source,
        channel: channel.map(SmolStr::new),
        title: title.map(SmolStr::new),
        content: SmolStr::new(content),
        url: None,
        published_at_ms: UnixMillis::new(ts_ms).expect("ts"),
    }
}

#[test]
fn snapshot_and_live_ingest_sort_evict_and_cleanup_registries() {
    let mut engine = NewsEngine::new();
    let rules = CompiledKeywordRules::default();
    let base_ts = 1_750_000_000_000_i64;

    let initial: Vec<NewsItem> = (0..1_000)
        .map(|i| {
            make_news(
                &format!("w_{i}"),
                base_ts + i * 1_000,
                NewsKind::General,
                NewsSource::Telegram,
                Some(if i < 10 { "OldChannel" } else { "MainChan" }),
                None,
                &format!("Headline {i}"),
            )
        })
        .collect();

    let snap_out = engine.ingest_snapshot(initial, UtcOffset::UTC, &rules);
    assert_eq!(snap_out.total_items, MAX_SESSION_ITEMS);
    assert_eq!(engine.items[0].wire_id, "w_999");
    assert_eq!(engine.items[999].wire_id, "w_0");
    let old_cid = engine.channel_registry.id_for("oldchannel").expect("old");
    assert_eq!(engine.channel_registry.count_of(old_cid), 10);

    let extra: Vec<NewsItem> = (1_000..1_010)
        .map(|i| {
            make_news(
                &format!("w_{i}"),
                base_ts + i * 1_000,
                NewsKind::Crypto,
                NewsSource::FinancialJuice,
                Some("MainChan"),
                None,
                &format!("Breaking {i}"),
            )
        })
        .collect();
    let live_out = engine.ingest_live(extra, UtcOffset::UTC, &rules);
    assert_eq!(live_out.total_items, MAX_SESSION_ITEMS);
    assert_eq!(live_out.evicted_wire_ids.len(), 10);
    assert_eq!(engine.channel_registry.count_of(old_cid), 0);
    for i in 0..10 {
        assert!(engine.get_by_id(&format!("w_{i}")).is_none());
    }
    assert_eq!(engine.items[0].wire_id, "w_1009");
}

#[test]
fn cross_source_dedup_clustering_and_eviction_promotion_work() {
    let mut engine = NewsEngine::new();
    let rules = CompiledKeywordRules::default();
    let theme = Theme::dark();
    let tr = NewsTranslationController::new();
    let t0 = 1_750_000_000_000_i64;

    let item_tg = make_news(
        "tg_1",
        t0,
        NewsKind::General,
        NewsSource::Telegram,
        Some("AlphaWire"),
        Some("[BREAKING] Federal Reserve holds benchmark rate steady at 5.25%"),
        "Policymakers unanimously voted to maintain the current target range today.",
    );
    let item_fj = make_news(
        "fj_1",
        t0 + 1_800,
        NewsKind::General,
        NewsSource::FinancialJuice,
        Some("FinancialJuice"),
        Some("Federal Reserve holds benchmark rate steady at 5.25%"),
        "*Policymakers unanimously voted to maintain the current target range today.",
    );

    let _ = engine.ingest_snapshot(vec![item_tg, item_fj], UtcOffset::UTC, &rules);
    let cluster = engine.cluster_for("tg_1").expect("cluster");
    assert_eq!(cluster.head_wire_id, "tg_1");
    assert_eq!(cluster.sources.len(), 2);
    assert_eq!(cluster.sources[0].delta_ms, 0);
    assert_eq!(cluster.sources[1].delta_ms, 1_800);

    let mut cfg = NewsConfig::default();
    let _ = engine.rebuild_projection(
        &cfg,
        "",
        800.0,
        UtcOffset::UTC,
        &tr,
        &theme,
        None,
        Locale::En,
    );
    assert_eq!(engine.matched_count, 1);
    assert!(matches!(
        engine.rows[1],
        DisplayRow::Item {
            cluster_count: 2,
            ..
        }
    ));

    cfg.dedup_enabled = false;
    let _ = engine.rebuild_projection(
        &cfg,
        "",
        800.0,
        UtcOffset::UTC,
        &tr,
        &theme,
        None,
        Locale::En,
    );
    assert_eq!(engine.matched_count, 2);
}

#[test]
fn stage_paused_caps_at_1000_and_flush_paused_ingests_cleanly() {
    let mut engine = NewsEngine::new();
    let rules = CompiledKeywordRules::default();
    let t0 = 1_750_000_000_000_i64;

    engine.set_paused(true);
    let batch: Vec<NewsItem> = (0..1_050)
        .map(|i| {
            make_news(
                &format!("p_{i}"),
                t0 + i * 100,
                NewsKind::Crypto,
                NewsSource::Telegram,
                None,
                None,
                &format!("Paused story {i}"),
            )
        })
        .collect();
    let staged = engine.stage_paused(batch, UtcOffset::UTC, &rules);
    assert_eq!(staged.len(), 1_050);
    assert_eq!(engine.paused_staging.len(), MAX_PAUSED_STAGING);
    assert_eq!(engine.items.len(), 0);
    assert_eq!(
        engine.paused_staging.front().expect("front").wire_id,
        "p_50"
    );

    let outcome = engine.flush_paused(UtcOffset::UTC, &rules);
    assert!(!engine.paused);
    assert_eq!(outcome.total_items, MAX_SESSION_ITEMS);
    assert_eq!(engine.paused_staging.len(), 0);
}

#[test]
fn scroll_anchor_lock_sticky_headers_and_warm_roundtrip_work() {
    let mut engine = NewsEngine::new();
    let rules = CompiledKeywordRules::default();
    let theme = Theme::dark();
    let tr = NewsTranslationController::new();
    let cfg = NewsConfig::default();

    let t_day1 = 1_747_200_000_000_i64;
    let t_day2 = t_day1 + 86_400_000;
    let _ = engine.ingest_snapshot(
        vec![
            make_news(
                "d2_top",
                t_day2 + 5_000,
                NewsKind::General,
                NewsSource::Telegram,
                Some("DeskA"),
                None,
                "Day 2 top story",
            ),
            make_news(
                "d2_anchor",
                t_day2 + 3_000,
                NewsKind::General,
                NewsSource::Telegram,
                Some("DeskA"),
                None,
                "Day 2 reading anchor",
            ),
            make_news(
                "d1_old",
                t_day1 + 1_000,
                NewsKind::General,
                NewsSource::Telegram,
                Some("DeskB"),
                None,
                "Day 1 older story",
            ),
        ],
        UtcOffset::UTC,
        &rules,
    );

    let _ = engine.rebuild_projection(
        &cfg,
        "",
        700.0,
        UtcOffset::UTC,
        &tr,
        &theme,
        None,
        Locale::En,
    );
    let anchor_row_idx = engine
        .rows
        .iter()
        .position(|r| matches!(r, DisplayRow::Item { wire_id, .. } if wire_id == "d2_anchor"))
        .expect("anchor");
    let prev_anchor_y = engine.row_offsets[anchor_row_idx];

    let below_out = engine.ingest_live(
        vec![make_news(
            "d2_below",
            t_day2 + 2_000,
            NewsKind::General,
            NewsSource::Telegram,
            Some("DeskA"),
            None,
            "Inserted below anchor",
        )],
        UtcOffset::UTC,
        &rules,
    );
    let delta_below = engine
        .rebuild_projection(
            &cfg,
            "",
            700.0,
            UtcOffset::UTC,
            &tr,
            &theme,
            Some(("d2_anchor", prev_anchor_y)),
            Locale::En,
        )
        .expect("delta");
    assert_eq!(delta_below, 0.0);
    assert_eq!(
        engine.update_unseen_above_for_arrivals(&below_out.inserted_wire_ids, Some("d2_anchor")),
        0
    );
    assert_eq!(engine.unseen_above_count, 0);

    let above_out = engine.ingest_live(
        vec![make_news(
            "d2_above",
            t_day2 + 6_000,
            NewsKind::General,
            NewsSource::Telegram,
            Some("DeskA"),
            None,
            "Inserted above anchor",
        )],
        UtcOffset::UTC,
        &rules,
    );
    let delta_above = engine
        .rebuild_projection(
            &cfg,
            "",
            700.0,
            UtcOffset::UTC,
            &tr,
            &theme,
            Some(("d2_anchor", prev_anchor_y)),
            Locale::En,
        )
        .expect("delta");
    assert!(delta_above > 0.0);
    assert_eq!(
        engine.update_unseen_above_for_arrivals(&above_out.inserted_wire_ids, Some("d2_anchor")),
        1
    );
    assert_eq!(engine.unseen_above_count, 1);

    let d1_hdr_idx = engine.day_headers[1].0;
    let push_scroll = engine.row_offsets[d1_hdr_idx] - 10.0;
    let sticky = engine.sticky_day_header_at(push_scroll).expect("sticky");
    assert_eq!(sticky.date, engine.day_headers[0].1);
    assert!((sticky.push_y - (-18.0)).abs() < 1e-4);

    assert!(engine.toggle_bookmark("d2_anchor"));
    assert!(engine.is_bookmarked("d2_anchor"));
    let warm = engine.dehydrate_warm(
        SmolStr::new_static("acct_1"),
        Some(SmolStr::new_static("d2_anchor")),
        prev_anchor_y + delta_above,
        SmolStr::new_static("anchor"),
    );
    assert!(warm.items.len() <= WARM_MAX_ITEMS);
    assert_eq!(warm.bookmarked_ids, vec![SmolStr::new_static("d2_anchor")]);

    let mut restored = NewsEngine::new();
    assert!(!restored.hydrate_warm(&warm, Some("acct_2"), UtcOffset::UTC, &rules));
    assert!(restored.hydrate_warm(&warm, Some("acct_1"), UtcOffset::UTC, &rules));
    assert!(restored.is_bookmarked("d2_anchor"));
    assert_eq!(restored.items.len(), engine.items.len());

    restored.clear();
    assert!(restored.items.is_empty());
    assert!(restored.bookmarked_ids.is_empty());
}

#[test]
fn translation_pending_and_ready_enable_row_footer() {
    let mut engine = NewsEngine::new();
    let rules = CompiledKeywordRules::default();
    let theme = Theme::dark();
    let cfg = NewsConfig::default();
    let mut tr = NewsTranslationController::new();

    let _ = engine.ingest_snapshot(
        vec![make_news(
            "plain_1",
            1_750_000_000_000,
            NewsKind::General,
            NewsSource::Telegram,
            Some("Wire"),
            None,
            "Plain headline without urls or special marker",
        )],
        UtcOffset::UTC,
        &rules,
    );

    let _ = engine.rebuild_projection(
        &cfg,
        "",
        700.0,
        UtcOffset::UTC,
        &tr,
        &theme,
        None,
        Locale::ZhCn,
    );
    assert!(matches!(
        engine.row_shapes[1],
        RowShapeKey::Item {
            has_footer: false,
            ..
        }
    ));

    tr.enqueue_manual(SmolStr::new_static("plain_1"), Locale::ZhCn);
    let batch = tr
        .take_next_batch(Locale::ZhCn, |id| {
            engine
                .get_by_id(id)
                .map(|it| (it.raw.title.clone(), it.raw.content.clone()))
        })
        .expect("batch");
    let _ = engine.rebuild_projection(
        &cfg,
        "",
        700.0,
        UtcOffset::UTC,
        &tr,
        &theme,
        None,
        Locale::ZhCn,
    );
    assert!(matches!(
        engine.row_shapes[1],
        RowShapeKey::Item {
            has_footer: true,
            ..
        }
    ));

    assert!(tr.apply_batch_result(
        batch.generation,
        Locale::ZhCn,
        &batch.wire_ids,
        Ok(vec![(
            SmolStr::new_static("plain_1:c"),
            "普通新闻标题".to_owned()
        )]),
    ));
    let _ = engine.rebuild_projection(
        &cfg,
        "",
        700.0,
        UtcOffset::UTC,
        &tr,
        &theme,
        None,
        Locale::ZhCn,
    );
    assert!(matches!(
        engine.row_shapes[1],
        RowShapeKey::Item {
            has_footer: true,
            ..
        }
    ));

    tr.set_show_original("plain_1", true);
    let _ = engine.rebuild_projection(
        &cfg,
        "",
        700.0,
        UtcOffset::UTC,
        &tr,
        &theme,
        None,
        Locale::ZhCn,
    );
    assert!(matches!(
        engine.row_shapes[1],
        RowShapeKey::Item {
            has_footer: true,
            ..
        }
    ));
}

#[test]
fn insert_raw_batch_and_flush_paused_preserve_all_newer_items_at_capacity() {
    let mut engine = NewsEngine::new();
    let rules = CompiledKeywordRules::default();

    let initial: Vec<NewsItem> = (1_000_i64..2_000)
        .map(|ts| {
            make_news(
                &format!("id_{ts}"),
                ts,
                NewsKind::General,
                NewsSource::Telegram,
                Some("Wire"),
                None,
                &format!("Story {ts}"),
            )
        })
        .collect();
    let _ = engine.ingest_snapshot(initial, UtcOffset::UTC, &rules);
    assert_eq!(engine.items.len(), MAX_SESSION_ITEMS);

    let out = engine.ingest_live(
        vec![
            make_news(
                "id_2010",
                2_010,
                NewsKind::General,
                NewsSource::Telegram,
                Some("Wire"),
                None,
                "Story 2010",
            ),
            make_news(
                "id_2005",
                2_005,
                NewsKind::General,
                NewsSource::Telegram,
                Some("Wire"),
                None,
                "Story 2005",
            ),
        ],
        UtcOffset::UTC,
        &rules,
    );
    assert_eq!(out.total_items, MAX_SESSION_ITEMS);
    assert!(engine.get_by_id("id_2010").is_some());
    assert!(engine.get_by_id("id_2005").is_some());
    assert!(engine.get_by_id("id_1000").is_none());
    assert!(engine.get_by_id("id_1001").is_none());

    engine.set_paused(true);
    let _ = engine.stage_paused(
        vec![
            make_news(
                "id_2030",
                2_030,
                NewsKind::General,
                NewsSource::Telegram,
                Some("Wire"),
                None,
                "Story 2030",
            ),
            make_news(
                "id_2025",
                2_025,
                NewsKind::General,
                NewsSource::Telegram,
                Some("Wire"),
                None,
                "Story 2025",
            ),
        ],
        UtcOffset::UTC,
        &rules,
    );
    let flush_out = engine.flush_paused(UtcOffset::UTC, &rules);
    assert_eq!(flush_out.total_items, MAX_SESSION_ITEMS);
    assert!(engine.get_by_id("id_2030").is_some());
    assert!(engine.get_by_id("id_2025").is_some());
    assert!(engine.get_by_id("id_1002").is_none());
    assert!(engine.get_by_id("id_1003").is_none());
}

#[test]
fn only_priority_filter_respects_breaking_enabled_flag() {
    let mut engine = NewsEngine::new();
    let theme = Theme::dark();
    let tr = NewsTranslationController::new();
    let mut cfg = NewsConfig {
        only_priority: true,
        watch_keywords: vec![SmolStr::new_static("fomc")],
        ..NewsConfig::default()
    };
    cfg.alerts.breaking_enabled = false;
    cfg.normalize();
    let rules = CompiledKeywordRules::from_config(&cfg);

    let _ = engine.ingest_snapshot(
        vec![
            make_news(
                "brk_no_watch",
                1_750_000_001_000,
                NewsKind::General,
                NewsSource::Telegram,
                Some("Wire"),
                Some("[BREAKING] Surprise speech"),
                "Central bank remarks",
            ),
            make_news(
                "watch_hit",
                1_750_000_002_000,
                NewsKind::General,
                NewsSource::Telegram,
                Some("Wire"),
                None,
                "FOMC statement due",
            ),
        ],
        UtcOffset::UTC,
        &rules,
    );

    let _ = engine.rebuild_projection(
        &cfg,
        "",
        700.0,
        UtcOffset::UTC,
        &tr,
        &theme,
        None,
        Locale::En,
    );
    assert_eq!(engine.matched_count, 1);
    assert!(engine.get_by_id("watch_hit").is_some());
    assert!(
        !engine.rows.iter().any(
            |row| matches!(row, DisplayRow::Item { wire_id, .. } if wire_id == "brk_no_watch")
        )
    );

    cfg.alerts.breaking_enabled = true;
    let _ = engine.rebuild_projection(
        &cfg,
        "",
        700.0,
        UtcOffset::UTC,
        &tr,
        &theme,
        None,
        Locale::En,
    );
    assert_eq!(engine.matched_count, 2);
}

proptest! {
    #[test]
    fn prop_ring_cap_1000_keeps_sorted_newest_first_and_consistent_indices(
        timestamps in prop::collection::vec(1_700_000_000_000_i64..1_800_000_000_000_i64, 1..1_150)
    ) {
        let mut engine = NewsEngine::new();
        let rules = CompiledKeywordRules::default();
        let items: Vec<NewsItem> = timestamps
            .into_iter()
            .enumerate()
            .map(|(i, ts)| {
                make_news(
                    &format!("prop_{i}"),
                    ts,
                    NewsKind::General,
                    NewsSource::Telegram,
                    Some(if i % 2 == 0 { "ChanA" } else { "ChanB" }),
                    None,
                    &format!("Unique payload number {i} for prop test"),
                )
            })
            .collect();
        let _ = engine.ingest_live(items, UtcOffset::UTC, &rules);
        prop_assert!(engine.items.len() <= MAX_SESSION_ITEMS);
        prop_assert_eq!(engine.id_index.len(), engine.items.len());
        for w in engine.items.windows(2) {
            prop_assert!(w[0].raw.published_at_ms >= w[1].raw.published_at_ms);
        }
        for (idx, it) in engine.items.iter().enumerate() {
            prop_assert_eq!(engine.id_index.get(it.wire_id.as_str()), Some(&idx));
        }
    }

    #[test]
    fn prop_visible_window_sticky_header_and_anchor_delta_invariants(
        count in 5_usize..45,
        scroll_y in 0.0_f32..1_500.0_f32,
        vp_h in 120.0_f32..600.0_f32,
    ) {
        let mut engine = NewsEngine::new();
        let rules = CompiledKeywordRules::default();
        let theme = Theme::dark();
        let tr = NewsTranslationController::new();
        let cfg = NewsConfig {
            view_mode: NewsViewMode::Feed,
            ..NewsConfig::default()
        };
        let t0 = 1_750_000_000_000_i64;

        let items: Vec<NewsItem> = (0..count)
            .map(|i| {
                make_news(
                    &format!("r_{i}"),
                    t0 + (i as i64) * 3_600_000,
                    NewsKind::General,
                    NewsSource::Telegram,
                    Some("Wire"),
                    None,
                    &format!("Item {i} distinctive message text"),
                )
            })
            .collect();
        let _ = engine.ingest_snapshot(items, UtcOffset::UTC, &rules);
        let _ = engine.rebuild_projection(&cfg, "", 600.0, UtcOffset::UTC, &tr, &theme, None, Locale::En);

        let vis = engine.visible_window(scroll_y, vp_h, 1);
        prop_assert!(vis.start <= vis.end);
        prop_assert!(vis.end <= engine.rows.len());
        for idx in 0..engine.rows.len() {
            let top = engine.row_offsets[idx];
            let bot = top + engine.row_heights[idx];
            if bot > scroll_y && top < scroll_y + vp_h {
                prop_assert!(vis.contains(&idx));
            }
        }
        if let Some(sticky) = engine.sticky_day_header_at(scroll_y) {
            prop_assert!(sticky.push_y <= 0.0);
        }

        let anchor_id = format!("r_{}", count / 2);
        let anchor_row = engine
            .rows
            .iter()
            .position(|r| matches!(r, DisplayRow::Item { wire_id, .. } if wire_id == &anchor_id))
            .expect("anchor");
        let prev_y = engine.row_offsets[anchor_row];
        let _ = engine.ingest_live(
            vec![make_news(
                "new_below",
                t0 - 1_000,
                NewsKind::General,
                NewsSource::Telegram,
                Some("Wire"),
                None,
                "Below anchor",
            )],
            UtcOffset::UTC,
            &rules,
        );
        let delta_below = engine
            .rebuild_projection(
                &cfg,
                "",
                600.0,
                UtcOffset::UTC,
                &tr,
                &theme,
                Some((anchor_id.as_str(), prev_y)),
                Locale::En,
            )
            .expect("delta");
        prop_assert_eq!(delta_below, 0.0);

        let _ = engine.ingest_live(
            vec![make_news(
                "new_above",
                t0 + (count as i64 + 2) * 3_600_000,
                NewsKind::General,
                NewsSource::Telegram,
                Some("Wire"),
                None,
                "Above anchor",
            )],
            UtcOffset::UTC,
            &rules,
        );
        let delta_above = engine
            .rebuild_projection(
                &cfg,
                "",
                600.0,
                UtcOffset::UTC,
                &tr,
                &theme,
                Some((anchor_id.as_str(), prev_y)),
                Locale::En,
            )
            .expect("delta");
        prop_assert!(delta_above > 0.0);
    }
}

#[test]
fn recluster_dedup_rebuilds_clusters_deterministically() {
    let mut engine = NewsEngine::new();
    let cfg = NewsConfig::default();
    let rules = CompiledKeywordRules::from_config(&cfg);
    let base = 1_750_000_000_000_i64;
    let _ = engine.ingest_snapshot(
        vec![
            make_news(
                "d1",
                base,
                NewsKind::Crypto,
                NewsSource::FinancialJuice,
                Some("FinJuice"),
                None,
                "Bitcoin spot ETF inflows surge past record billion threshold today",
            ),
            make_news(
                "d2",
                base + 2_000,
                NewsKind::Crypto,
                NewsSource::Telegram,
                Some("AlphaWire"),
                None,
                "[BREAKING] Bitcoin spot ETF inflows surge past record billion threshold today",
            ),
            make_news(
                "d3",
                base + 5_000,
                NewsKind::General,
                NewsSource::Telegram,
                Some("MacroPulse"),
                None,
                "European central bank holds policy rate unchanged in frankfurt",
            ),
        ],
        UtcOffset::UTC,
        &rules,
    );
    let count = engine.recluster_dedup();
    assert_eq!(count, 2);
    let cluster = engine.cluster_for("d1").expect("cluster");
    assert_eq!(cluster.sources.len(), 2);
    assert_eq!(cluster.head_wire_id.as_str(), "d1");
}

#[test]
fn sticky_day_header_handles_negative_and_nan_row_heights() {
    let mut engine = NewsEngine::new();
    let cfg = NewsConfig {
        view_mode: NewsViewMode::Feed,
        ..NewsConfig::default()
    };
    let rules = CompiledKeywordRules::from_config(&cfg);
    let theme = Theme::dark();
    let tr = NewsTranslationController::new();
    let day1 = 1_750_000_000_000_i64;
    let day2 = day1 + 86_400_000;
    let _ = engine.ingest_snapshot(
        vec![
            make_news(
                "n_day1",
                day1,
                NewsKind::General,
                NewsSource::Telegram,
                Some("Wire"),
                None,
                "Day one headline",
            ),
            make_news(
                "n_day2",
                day2,
                NewsKind::General,
                NewsSource::Telegram,
                Some("Wire"),
                None,
                "Day two headline",
            ),
        ],
        UtcOffset::UTC,
        &rules,
    );
    let _ = engine.rebuild_projection(
        &cfg,
        "",
        600.0,
        UtcOffset::UTC,
        &tr,
        &theme,
        None,
        Locale::En,
    );
    assert!(engine.day_headers.len() >= 2);
    let h0_row = engine.day_headers[0].0;
    let h1_y = engine.row_offsets[engine.day_headers[1].0];

    for bad_h in [-28.0_f32, f32::NAN, f32::NEG_INFINITY] {
        engine.row_heights[h0_row] = bad_h;
        let sticky = engine
            .sticky_day_header_at((h1_y - 10.0).max(0.0))
            .expect("sticky header");
        assert!(sticky.push_y.is_finite());
        let sticky_past = engine
            .sticky_day_header_at(h1_y + 5.0)
            .expect("sticky header past");
        assert!(sticky_past.push_y.is_finite());
    }
}

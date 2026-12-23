use data_core::time::UnixMillis;
use i18n::locale::Locale;
use kytrix_model::domains::{NewsItem, NewsKind};
use proptest::prelude::*;
use smol_str::SmolStr;
use time::UtcOffset;
use ui::theme::Theme;

use super::engine::*;
use crate::{
    config::{CategoryMask, NewsConfig, NewsViewMode, WARM_MAX_ITEMS},
    text::{DAY_HEADER_HEIGHT_PX, HEADLINES_ITEM_HEIGHT_PX, RowShapeKey, feed_row_metrics},
    translation::NewsTranslationController,
};

fn make_news(
    id: &str,
    ts_ms: i64,
    kind: NewsKind,
    channel: Option<&str>,
    title: Option<&str>,
    content: &str,
) -> NewsItem {
    NewsItem {
        id: SmolStr::new(id),
        kind,
        channel: channel.map(SmolStr::new),
        title: title.map(SmolStr::new),
        content: SmolStr::new(content),
        url: None,
        published_at_ms: UnixMillis::new(ts_ms).expect("ts"),
    }
}

#[test]
fn snapshot_and_live_ingest_sort_and_evict_at_1000_cap() {
    let mut engine = NewsEngine::new();
    let base_ts = 1_750_000_000_000_i64;

    let initial: Vec<NewsItem> = (0..1_000)
        .map(|i| {
            make_news(
                &format!("w_{i}"),
                base_ts + i * 1_000,
                NewsKind::General,
                Some("MainChan"),
                None,
                &format!("Headline {i}"),
            )
        })
        .collect();

    let snap_out = engine.ingest_snapshot(initial, UtcOffset::UTC);
    assert_eq!(snap_out.total_items, MAX_SESSION_ITEMS);
    assert_eq!(engine.items[0].wire_id, "w_999");
    assert_eq!(engine.items[999].wire_id, "w_0");

    let extra: Vec<NewsItem> = (1_000..1_010)
        .map(|i| {
            make_news(
                &format!("w_{i}"),
                base_ts + i * 1_000,
                NewsKind::Crypto,
                Some("MainChan"),
                None,
                &format!("Story {i}"),
            )
        })
        .collect();
    let live_out = engine.ingest_live(extra, UtcOffset::UTC);
    assert_eq!(live_out.total_items, MAX_SESSION_ITEMS);
    assert_eq!(live_out.evicted_wire_ids.len(), 10);
    for i in 0..10 {
        assert!(engine.get_by_id(&format!("w_{i}")).is_none());
    }
    assert_eq!(engine.items[0].wire_id, "w_1009");
}

#[test]
fn silent_dedup_hides_duplicates_and_search_excludes_channel() {
    let mut engine = NewsEngine::new();
    let theme = Theme::dark();
    let tr = NewsTranslationController::new();
    let t0 = 1_750_000_000_000_i64;

    let item_a = make_news(
        "tg_1",
        t0,
        NewsKind::General,
        Some("AlphaWire"),
        Some("[BREAKING] Federal Reserve holds benchmark rate steady at 5.25%"),
        "Policymakers unanimously voted to maintain the current target range today.",
    );
    let item_b = make_news(
        "tg_2",
        t0 + 1_800,
        NewsKind::General,
        Some("MacroDesk"),
        Some("Federal Reserve holds benchmark rate steady at 5.25%"),
        "*Policymakers unanimously voted to maintain the current target range today.",
    );
    let item_pol = make_news(
        "pol_1",
        t0 + 5_000,
        NewsKind::Political,
        Some("SecretChannelName"),
        Some("Senate committee schedules hearing"),
        "Lawmakers will discuss banking supervision next week.",
    );

    let _ = engine.ingest_snapshot(vec![item_a, item_b, item_pol], UtcOffset::UTC);
    assert_eq!(engine.cluster_head_for("tg_1"), Some("tg_1"));
    assert_eq!(engine.cluster_head_for("tg_2"), Some("tg_1"));
    assert_eq!(engine.cluster_len_for("tg_1"), 2);

    let mut cfg = NewsConfig::default();
    let _ = engine.rebuild_projection(&cfg, "", 800.0, 48.0, &tr, &theme, None, Locale::En);
    assert_eq!(engine.matched_count, 2);
    assert!(matches!(
        engine.rows[0],
        DisplayRow::DayHeader { count: 2, .. }
    ));
    assert!(matches!(engine.rows[1], DisplayRow::Item { ref wire_id } if wire_id == "pol_1"));
    assert!(matches!(engine.rows[2], DisplayRow::Item { ref wire_id } if wire_id == "tg_1"));

    let _ = engine.rebuild_projection(
        &cfg,
        "SecretChannelName",
        800.0,
        48.0,
        &tr,
        &theme,
        None,
        Locale::En,
    );
    assert_eq!(engine.matched_count, 0);

    let _ = engine.rebuild_projection(&cfg, "Telegram", 800.0, 48.0, &tr, &theme, None, Locale::En);
    assert_eq!(engine.matched_count, 0);

    let _ = engine.rebuild_projection(
        &cfg,
        "MacroDesk",
        800.0,
        48.0,
        &tr,
        &theme,
        None,
        Locale::En,
    );
    assert_eq!(engine.matched_count, 0);

    let _ = engine.rebuild_projection(&cfg, "Senate", 800.0, 48.0, &tr, &theme, None, Locale::En);
    assert_eq!(engine.matched_count, 1);

    cfg.categories = CategoryMask::GENERAL;
    let _ = engine.rebuild_projection(&cfg, "", 800.0, 48.0, &tr, &theme, None, Locale::En);
    assert_eq!(engine.matched_count, 1);
    assert!(matches!(engine.rows[1], DisplayRow::Item { ref wire_id } if wire_id == "tg_1"));
}

#[test]
fn scroll_anchor_lock_sticky_headers_count_and_warm_roundtrip_work() {
    let mut engine = NewsEngine::new();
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
                Some("DeskA"),
                None,
                "Day 2 top story",
            ),
            make_news(
                "d2_anchor",
                t_day2 + 3_000,
                NewsKind::General,
                Some("DeskA"),
                None,
                "Day 2 reading anchor",
            ),
            make_news(
                "d1_old",
                t_day1 + 1_000,
                NewsKind::General,
                Some("DeskB"),
                None,
                "Day 1 older story",
            ),
        ],
        UtcOffset::UTC,
    );

    let _ = engine.rebuild_projection(&cfg, "", 700.0, 48.0, &tr, &theme, None, Locale::En);
    let anchor_row_idx = engine
        .rows
        .iter()
        .position(|r| matches!(r, DisplayRow::Item { wire_id } if wire_id == "d2_anchor"))
        .expect("anchor");
    let prev_anchor_y = engine.row_offsets[anchor_row_idx];

    let below_out = engine.ingest_live(
        vec![make_news(
            "d2_below",
            t_day2 + 2_000,
            NewsKind::General,
            Some("DeskA"),
            None,
            "Inserted below anchor",
        )],
        UtcOffset::UTC,
    );
    let delta_below = engine
        .rebuild_projection(
            &cfg,
            "",
            700.0,
            48.0,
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
            Some("DeskA"),
            None,
            "Inserted above anchor",
        )],
        UtcOffset::UTC,
    );
    let delta_above = engine
        .rebuild_projection(
            &cfg,
            "",
            700.0,
            48.0,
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
    assert_eq!(sticky.count, 4);
    assert!((sticky.push_y - (-18.0)).abs() < 1e-4);

    let warm = engine.dehydrate_warm(
        SmolStr::new_static("acct_1"),
        Some(SmolStr::new_static("d2_anchor")),
        prev_anchor_y + delta_above,
        SmolStr::new_static("anchor"),
    );
    assert!(warm.items.len() <= WARM_MAX_ITEMS);
    assert_eq!(warm.selected_wire_id.as_deref(), Some("d2_anchor"));

    let mut restored = NewsEngine::new();
    assert!(!restored.hydrate_warm(&warm, Some("acct_2"), UtcOffset::UTC));
    assert!(restored.hydrate_warm(&warm, Some("acct_1"), UtcOffset::UTC));
    assert_eq!(restored.items.len(), engine.items.len());

    restored.clear();
    assert!(restored.items.is_empty());
}

#[test]
fn headlines_mode_uses_exact_fixed_heights_and_exact_cache_is_bounded() {
    let mut engine = NewsEngine::new();
    let theme = Theme::dark();
    let tr = NewsTranslationController::new();
    let cfg = NewsConfig {
        view_mode: NewsViewMode::Headlines,
        ..NewsConfig::default()
    };

    let _ = engine.ingest_snapshot(
        vec![make_news(
            "h1",
            1_750_000_000_000,
            NewsKind::Crypto,
            None,
            Some("Headline Title"),
            "Body text that does not alter headlines row height",
        )],
        UtcOffset::UTC,
    );
    let _ = engine.rebuild_projection(&cfg, "", 600.0, 48.0, &tr, &theme, None, Locale::En);
    assert_eq!(
        engine.row_heights,
        vec![DAY_HEADER_HEIGHT_PX, HEADLINES_ITEM_HEIGHT_PX]
    );
    assert_eq!(
        engine.row_shapes,
        vec![RowShapeKey::DayHeader, RowShapeKey::HeadlinesItem]
    );

    let sample_metrics = feed_row_metrics(true, 30.0, 34.0);
    let h1_key = exact_height_key(SmolStr::new_static("h1"), 480.0, 0, Locale::En);
    engine.cache_exact_height(h1_key, sample_metrics);
    {
        let h1_item = engine.get_by_id("h1").expect("h1");
        assert_eq!(
            engine.lookup_exact_height(h1_item, 480.0, 0, Locale::En),
            Some(sample_metrics)
        );
        assert_eq!(
            engine.lookup_exact_height(h1_item, 320.0, 0, Locale::En),
            None
        );
        assert_eq!(
            engine.lookup_exact_height(h1_item, 480.0, 1, Locale::En),
            None
        );
    }

    let feed_cfg = NewsConfig::default();
    let _ = engine.rebuild_projection(&feed_cfg, "", 480.0, 48.0, &tr, &theme, None, Locale::En);
    assert_eq!(engine.row_heights[1], sample_metrics.total_h);

    engine.clear_exact_heights();
    {
        let h1_item = engine.get_by_id("h1").expect("h1");
        assert_eq!(
            engine.lookup_exact_height(h1_item, 480.0, 0, Locale::En),
            None
        );
    }

    for i in 0..(MAX_EXACT_HEIGHT_CACHE + 128) {
        let key = exact_height_key(SmolStr::new(format!("ghost_{i}")), 480.0, 0, Locale::En);
        engine.cache_exact_height(key, sample_metrics);
    }
    assert!(engine.exact_heights.len() <= MAX_EXACT_HEIGHT_CACHE);
}

#[test]
fn l2_exact_heights_cache_hits_across_width_and_translation_toggles() {
    let mut engine = NewsEngine::new();
    let theme = Theme::dark();
    let mut tr = NewsTranslationController::new();
    let cfg = NewsConfig::default();

    let _ = engine.ingest_snapshot(
        vec![make_news(
            "w1",
            1_750_000_000_000,
            NewsKind::General,
            None,
            Some("Macro headline"),
            "Federal Reserve rate decision body",
        )],
        UtcOffset::UTC,
    );

    let closed_orig = feed_row_metrics(true, 22.0, 24.0);
    let docked_orig = feed_row_metrics(true, 36.0, 42.0);
    let closed_tr = feed_row_metrics(true, 28.0, 30.0);

    engine.cache_exact_height(
        exact_height_key(SmolStr::new_static("w1"), 900.0, 0, Locale::En),
        closed_orig,
    );
    engine.cache_exact_height(
        exact_height_key(SmolStr::new_static("w1"), 560.0, 0, Locale::En),
        docked_orig,
    );
    engine.cache_exact_height(
        exact_height_key(SmolStr::new_static("w1"), 900.0, 1, Locale::En),
        closed_tr,
    );

    {
        let item = engine.get_by_id("w1").expect("w1");
        assert_eq!(
            engine.lookup_exact_height(item, 900.0, 0, Locale::En),
            Some(closed_orig)
        );
        assert_eq!(
            engine.lookup_exact_height(item, 560.0, 0, Locale::En),
            Some(docked_orig)
        );
        assert_eq!(
            engine.lookup_exact_height(item, 900.0, 1, Locale::En),
            Some(closed_tr)
        );
    }

    let _ = engine.rebuild_projection(&cfg, "", 900.0, 48.0, &tr, &theme, None, Locale::En);
    assert_eq!(engine.row_heights[1], closed_orig.total_h);

    let _ = engine.rebuild_projection(&cfg, "", 560.0, 48.0, &tr, &theme, None, Locale::En);
    assert_eq!(engine.row_heights[1], docked_orig.total_h);

    tr.enqueue_manual(SmolStr::new_static("w1"), Locale::En);
    let batch = tr
        .take_next_batch(Locale::En, |id| {
            engine
                .get_by_id(id)
                .map(|it| (it.raw.title.clone(), it.raw.content.clone()))
        })
        .expect("batch");
    assert!(tr.apply_batch_result(
        batch.generation,
        Locale::En,
        &batch.wire_ids,
        Ok(vec![
            (SmolStr::new_static("w1:t"), "Translated title".to_owned()),
            (SmolStr::new_static("w1:c"), "Translated body".to_owned()),
        ]),
    ));

    let _ = engine.rebuild_projection(&cfg, "", 900.0, 48.0, &tr, &theme, None, Locale::En);
    assert_eq!(engine.row_heights[1], closed_tr.total_h);

    tr.set_show_original("w1", true);
    let _ = engine.rebuild_projection(&cfg, "", 900.0, 48.0, &tr, &theme, None, Locale::En);
    assert_eq!(engine.row_heights[1], closed_orig.total_h);
}

#[test]
fn recluster_dedup_rebuilds_clusters_deterministically() {
    let mut engine = NewsEngine::new();
    let base = 1_750_000_000_000_i64;
    let _ = engine.ingest_snapshot(
        vec![
            make_news(
                "d1",
                base,
                NewsKind::Crypto,
                Some("MacroDesk"),
                None,
                "Bitcoin spot ETF inflows surge past record billion threshold today",
            ),
            make_news(
                "d2",
                base + 2_000,
                NewsKind::Crypto,
                Some("AlphaWire"),
                None,
                "[BREAKING] Bitcoin spot ETF inflows surge past record billion threshold today",
            ),
            make_news(
                "d3",
                base + 5_000,
                NewsKind::General,
                Some("MacroPulse"),
                None,
                "European central bank holds policy rate unchanged in frankfurt",
            ),
        ],
        UtcOffset::UTC,
    );
    let count = engine.recluster_dedup();
    assert_eq!(count, 2);
    assert_eq!(engine.cluster_len_for("d1"), 2);
    assert_eq!(engine.cluster_head_for("d1"), Some("d1"));
    assert_eq!(engine.cluster_head_for("d2"), Some("d1"));
}

#[test]
fn sticky_day_header_handles_negative_and_nan_row_heights() {
    let mut engine = NewsEngine::new();
    let cfg = NewsConfig::default();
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
                Some("Wire"),
                None,
                "Day one headline",
            ),
            make_news(
                "n_day2",
                day2,
                NewsKind::General,
                Some("Wire"),
                None,
                "Day two headline",
            ),
        ],
        UtcOffset::UTC,
    );
    let _ = engine.rebuild_projection(&cfg, "", 600.0, 48.0, &tr, &theme, None, Locale::En);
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

#[test]
fn exact_heights_overflow_preserves_active_width_and_targeted_translation_update_works() {
    let mut engine = NewsEngine::new();
    let theme = Theme::dark();
    let mut tr = NewsTranslationController::new();
    let cfg = NewsConfig::default();
    let base = 1_750_000_000_000_i64;
    let items: Vec<NewsItem> = (0..10)
        .map(|i| {
            make_news(
                &format!("t_{i}"),
                base + (i as i64) * 1_000,
                NewsKind::General,
                None,
                Some(&format!("Distinct headline alpha_{i}")),
                &format!("Unique payload number {i} for translation row update check"),
            )
        })
        .collect();
    let _ = engine.ingest_snapshot(items, UtcOffset::UTC);
    let _ = engine.rebuild_projection(&cfg, "", 600.0, 48.0, &tr, &theme, None, Locale::ZhCn);

    let keep_metrics = feed_row_metrics(true, 26.0, 32.0);
    engine.cache_exact_height(
        exact_height_key(SmolStr::new_static("t_9"), 600.0, 0, Locale::ZhCn),
        keep_metrics,
    );
    for w in 0..(MAX_EXACT_HEIGHT_CACHE + 16) {
        let width = 300.0 + (w % 40) as f32 * 4.0;
        let id = format!("t_{}", w % 10);
        engine.cache_exact_height(
            exact_height_key(SmolStr::new(id), width, (w / 40) as u64 + 2, Locale::ZhCn),
            keep_metrics,
        );
    }
    engine.cache_exact_height(
        exact_height_key(SmolStr::new_static("t_8"), 600.0, 0, Locale::ZhCn),
        keep_metrics,
    );
    assert!(engine.exact_heights.len() <= MAX_EXACT_HEIGHT_CACHE);
    assert_eq!(
        engine.lookup_exact_height(
            engine.get_by_id("t_8").expect("t_8"),
            600.0,
            0,
            Locale::ZhCn
        ),
        Some(keep_metrics)
    );

    let prev_total = engine.total_height;
    let prev_row3_y = engine.row_offsets[3];
    tr.enqueue_manual(SmolStr::new_static("t_9"), Locale::ZhCn);
    let batch = tr
        .take_next_batch(Locale::ZhCn, |id| {
            engine
                .get_by_id(id)
                .map(|it| (it.raw.title.clone(), it.raw.content.clone()))
        })
        .expect("batch");
    let long_tr = "这是一个非常长的中文翻译正文内容，用于在窄宽视口中产生多行换行，从而显著改变行高和前缀和偏移量。".repeat(3);
    assert!(tr.apply_batch_result(
        batch.generation,
        Locale::ZhCn,
        &batch.wire_ids,
        Ok(vec![
            (
                SmolStr::new_static("t_9:t"),
                "翻译后的长标题内容".to_owned()
            ),
            (SmolStr::new_static("t_9:c"), long_tr),
        ]),
    ));
    let delta = engine.update_rows_for_translations(
        &[SmolStr::new_static("t_9")],
        600.0,
        48.0,
        &tr,
        &theme,
        Locale::ZhCn,
        3,
    );
    assert!(delta > 0.0);
    assert!((engine.total_height - (prev_total + delta)).abs() < 0.01);
    assert!((engine.row_offsets[3] - (prev_row3_y + delta)).abs() < 0.01);
}

proptest! {
    #[test]
    fn prop_ring_cap_1000_keeps_sorted_newest_first_and_consistent_indices(
        timestamps in prop::collection::vec(1_700_000_000_000_i64..1_800_000_000_000_i64, 1..1_150)
    ) {
        let mut engine = NewsEngine::new();
        let items: Vec<NewsItem> = timestamps
            .into_iter()
            .enumerate()
            .map(|(i, ts)| {
                make_news(
                    &format!("prop_{i}"),
                    ts,
                    NewsKind::General,
                    Some(if i % 2 == 0 { "ChanA" } else { "ChanB" }),
                    None,
                    &format!("Unique payload number {i} for prop test"),
                )
            })
            .collect();
        let _ = engine.ingest_live(items, UtcOffset::UTC);
        prop_assert!(engine.items.len() <= MAX_SESSION_ITEMS);
        prop_assert_eq!(engine.id_index.len(), engine.items.len());
        for idx in 0..engine.items.len().saturating_sub(1) {
            prop_assert!(
                engine.items[idx].raw.published_at_ms
                    >= engine.items[idx + 1].raw.published_at_ms
            );
        }
        for (idx, it) in engine.items.iter().enumerate() {
            prop_assert_eq!(engine.index_of(it.wire_id.as_str()), Some(idx));
        }
    }

    #[test]
    fn prop_reconcile_visible_heights_preserves_prefix_sum_and_zero_jump_scroll_delta(
        count in 6_usize..32,
        updates_raw in prop::collection::vec((0_usize..40, 20.0_f32..140.0_f32), 0..16),
        first_vis_raw in 0_usize..40,
    ) {
        let mut engine = NewsEngine::new();
        let theme = Theme::dark();
        let tr = NewsTranslationController::new();
        let cfg = NewsConfig::default();
        let t0 = 1_750_000_000_000_i64;
        let items: Vec<NewsItem> = (0..count)
            .map(|i| {
                make_news(
                    &format!("h_{i}"),
                    t0 + (i as i64) * 60_000,
                    NewsKind::General,
                    None,
                    Some(&format!("Title {i}")),
                    &format!("Distinct body content for item {i}"),
                )
            })
            .collect();
        let _ = engine.ingest_snapshot(items, UtcOffset::UTC);
        let _ = engine.rebuild_projection(&cfg, "", 520.0, 48.0, &tr, &theme, None, Locale::En);

        let first_vis = first_vis_raw.min(engine.rows.len().saturating_sub(1));
        let prev_first_vis_y = engine.row_offsets[first_vis];

        let updates: Vec<(usize, _)> = updates_raw
            .into_iter()
            .filter_map(|(idx, raw_h)| {
                let row = engine.rows.get(idx)?;
                if matches!(row, DisplayRow::Item { .. }) {
                    Some((idx, feed_row_metrics(true, raw_h, 34.0)))
                } else {
                    None
                }
            })
            .collect();

        let scroll_delta = engine.reconcile_visible_heights(&updates, first_vis);
        prop_assert!(scroll_delta.is_finite());

        let new_first_vis_y = engine.row_offsets[first_vis];
        prop_assert!(((new_first_vis_y - prev_first_vis_y) - scroll_delta).abs() < 0.01);

        prop_assert_eq!(engine.row_offsets[0], 0.0);
        for i in 0..engine.row_offsets.len().saturating_sub(1) {
            let expected = engine.row_offsets[i] + engine.row_heights[i];
            prop_assert!((engine.row_offsets[i + 1] - expected).abs() < 0.01);
        }
        let last = engine.row_offsets.len() - 1;
        let expected_total = engine.row_offsets[last] + engine.row_heights[last];
        prop_assert!((engine.total_height - expected_total).abs() < 0.01);
    }

    #[test]
    fn prop_visible_window_sticky_header_and_anchor_delta_invariants(
        count in 5_usize..45,
        scroll_y in 0.0_f32..1_500.0_f32,
        vp_h in 120.0_f32..600.0_f32,
    ) {
        let mut engine = NewsEngine::new();
        let theme = Theme::dark();
        let tr = NewsTranslationController::new();
        let cfg = NewsConfig::default();
        let t0 = 1_750_000_000_000_i64;

        let items: Vec<NewsItem> = (0..count)
            .map(|i| {
                make_news(
                    &format!("r_{i}"),
                    t0 + (i as i64) * 3_600_000,
                    NewsKind::General,
                    Some("Wire"),
                    None,
                    &format!("Item {i} distinctive message text"),
                )
            })
            .collect();
        let _ = engine.ingest_snapshot(items, UtcOffset::UTC);
        let _ = engine.rebuild_projection(&cfg, "", 600.0, 48.0, &tr, &theme, None, Locale::En);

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
            prop_assert!(sticky.count >= 1);
        }

        let anchor_id = format!("r_{}", count / 2);
        let anchor_row = engine
            .rows
            .iter()
            .position(|r| matches!(r, DisplayRow::Item { wire_id } if wire_id == &anchor_id))
            .expect("anchor");
        let prev_y = engine.row_offsets[anchor_row];
        let _ = engine.ingest_live(
            vec![make_news(
                "new_below",
                t0 - 1_000,
                NewsKind::General,
                Some("Wire"),
                None,
                "Below anchor",
            )],
            UtcOffset::UTC,
        );
        let delta_below = engine
            .rebuild_projection(
                &cfg,
                "",
                600.0,
                48.0,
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
                Some("Wire"),
                None,
                "Above anchor",
            )],
            UtcOffset::UTC,
        );
        let delta_above = engine
            .rebuild_projection(
                &cfg,
                "",
                600.0,
                48.0,
                &tr,
                &theme,
                Some((anchor_id.as_str(), prev_y)),
                Locale::En,
            )
            .expect("delta");
        prop_assert!(delta_above > 0.0);
    }
}

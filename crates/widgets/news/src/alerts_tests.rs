use data_core::time::UnixMillis;
use i18n::{locale::Locale, translate::Translate};
use i18n_locales::catalog::embedded;
use kytrix_model::domains::{NewsItem, NewsKind, NewsSource};
use smol_str::SmolStr;
use time::UtcOffset;
use ui::controls::feedback::ToastTone;

use super::alerts::*;
use crate::{
    config::{NewsAlertScope, NewsConfig},
    engine::IndexedNewsItem,
    flash::NewsFlashKind,
    sound::NewsTone,
    text::CompiledKeywordRules,
};

fn test_tr() -> Translate {
    Translate::new(embedded(), Locale::En)
}

fn make_indexed(
    id: &str,
    kind: NewsKind,
    source: NewsSource,
    channel: Option<&str>,
    title: Option<&str>,
    content: &str,
    seq: u64,
) -> IndexedNewsItem {
    let raw = NewsItem {
        id: SmolStr::new(id),
        kind,
        source,
        channel: channel.map(SmolStr::new),
        title: title.map(SmolStr::new),
        content: SmolStr::new(content),
        url: None,
        published_at_ms: UnixMillis::new(1_750_000_000_000 + seq as i64 * 1_000).expect("ts"),
    };
    IndexedNewsItem::index_item(raw, seq, None, UtcOffset::UTC)
}

#[test]
fn baseline_seeding_suppresses_initial_and_reconnect_alerts() {
    let mut alerts = NewsAlertEngine::new();
    let tr = test_tr();
    let cfg = NewsConfig::default();
    let rules = CompiledKeywordRules::default();

    alerts.seed_baseline(["w1", "w2"]);
    assert!(alerts.is_seen("w1"));
    assert_eq!(alerts.seen_len(), 2);

    let w1 = make_indexed(
        "w1",
        NewsKind::Crypto,
        NewsSource::Telegram,
        None,
        Some("[BREAKING] Old"),
        "Already seen",
        1,
    );
    let out = alerts.evaluate_live_batch(&[&w1], &cfg, &rules, &tr);
    assert_eq!(out, NewsAlertBatch::default());

    alerts.reset();
    assert_eq!(alerts.seen_len(), 0);
}

#[test]
fn priority_matching_scope_exclusions_and_toast_coalescing_work() {
    let mut alerts = NewsAlertEngine::new();
    let tr = test_tr();
    let mut cfg = NewsConfig {
        watch_keywords: vec![SmolStr::new_static("fomc")],
        excluded_keywords: vec![SmolStr::new_static("sponsored")],
        blocked_channels: vec![SmolStr::new_static("spam")],
        ..NewsConfig::default()
    };
    cfg.normalize();
    let rules = CompiledKeywordRules::from_config(&cfg);

    let excluded = make_indexed(
        "ex1",
        NewsKind::Crypto,
        NewsSource::Telegram,
        Some("Alpha"),
        None,
        "Sponsored FOMC giveaway",
        1,
    );
    let blocked = make_indexed(
        "blk1",
        NewsKind::Crypto,
        NewsSource::Telegram,
        Some("Spam"),
        None,
        "Breaking FOMC news",
        2,
    );
    let standard = make_indexed(
        "std1",
        NewsKind::General,
        NewsSource::Telegram,
        Some("Desk"),
        Some("Macro note"),
        "Yields little changed",
        3,
    );
    let priority = make_indexed(
        "pri1",
        NewsKind::General,
        NewsSource::FinancialJuice,
        Some("FinancialJuice"),
        Some("FOMC minutes released"),
        "Officials discussed inflation trajectory",
        4,
    );

    let batch = alerts.evaluate_live_batch(
        &[&excluded, &blocked, &standard, &priority],
        &cfg,
        &rules,
        &tr,
    );
    assert_eq!(batch.highest_tone, Some(NewsTone::Priority));
    assert_eq!(
        batch.flash_items,
        vec![
            (SmolStr::new_static("std1"), NewsFlashKind::Standard),
            (SmolStr::new_static("pri1"), NewsFlashKind::Priority),
        ]
    );
    let toast = batch.toast.expect("coalesced toast");
    assert_eq!(toast.tone, ToastTone::Warning);
    assert!(toast.title.contains("1 priority news alerts"));

    cfg.alerts.scope = NewsAlertScope::PriorityOnly;
    let std2 = make_indexed(
        "std2",
        NewsKind::General,
        NewsSource::Telegram,
        Some("Desk"),
        None,
        "Regular update",
        5,
    );
    let pri2 = make_indexed(
        "pri2",
        NewsKind::General,
        NewsSource::Telegram,
        Some("Desk"),
        Some("[BREAKING] Rate cut"),
        "Emergency cut",
        6,
    );
    let out_pri = alerts.evaluate_live_batch(&[&std2, &pri2], &cfg, &rules, &tr);
    assert_eq!(
        out_pri.flash_items,
        vec![(SmolStr::new_static("pri2"), NewsFlashKind::Priority)]
    );
    let single_toast = out_pri.toast.expect("single priority toast");
    assert_eq!(single_toast.tone, ToastTone::Warning);
    assert!(single_toast.title.contains("[BREAKING] Rate cut"));

    cfg.alerts.scope = NewsAlertScope::AllMatched;
    cfg.alerts.sound_enabled = false;
    cfg.alerts.toast_enabled = true;
    let std3 = make_indexed(
        "std3",
        NewsKind::General,
        NewsSource::Telegram,
        Some("Desk"),
        None,
        "Normal item 1",
        7,
    );
    let std4 = make_indexed(
        "std4",
        NewsKind::General,
        NewsSource::Telegram,
        Some("Desk"),
        None,
        "Normal item 2",
        8,
    );
    let out_std = alerts.evaluate_live_batch(&[&std3, &std4], &cfg, &rules, &tr);
    assert_eq!(out_std.highest_tone, None);
    let std_toast = out_std.toast.expect("standard batch toast");
    assert_eq!(std_toast.tone, ToastTone::Info);
    assert!(std_toast.title.contains("2 new items"));
}

#[test]
fn seen_id_set_evicts_fifo_at_4096_cap() {
    let mut alerts = NewsAlertEngine::new();
    for i in 0..(MAX_ALERT_SEEN_IDS + 20) {
        alerts.seed_baseline([format!("id_{i}").as_str()]);
    }
    assert_eq!(alerts.seen_len(), MAX_ALERT_SEEN_IDS);
    assert!(!alerts.is_seen("id_0"));
    assert!(alerts.is_seen(&format!("id_{}", MAX_ALERT_SEEN_IDS + 19)));
}

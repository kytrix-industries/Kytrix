use data_core::time::UnixMillis;
use i18n::{locale::Locale, translate::Translate};
use i18n_locales::catalog::embedded;
use kytrix_model::domains::{NewsItem, NewsKind, NewsSource};
use smol_str::SmolStr;
use time::UtcOffset;
use ui::controls::feedback::ToastTone;

use super::alerts::*;
use crate::{
    config::{CategoryMask, NewsConfig},
    engine::IndexedNewsItem,
};

fn test_tr() -> Translate {
    Translate::new(embedded(), Locale::En)
}

fn make_indexed(
    id: &str,
    kind: NewsKind,
    source: NewsSource,
    title: Option<&str>,
    content: &str,
    seq: u64,
) -> IndexedNewsItem {
    let raw = NewsItem {
        id: SmolStr::new(id),
        kind,
        source,
        channel: Some(SmolStr::new_static("Desk")),
        title: title.map(SmolStr::new),
        content: SmolStr::new(content),
        url: None,
        published_at_ms: UnixMillis::new(1_750_000_000_000 + seq as i64 * 1_000).expect("ts"),
    };
    IndexedNewsItem::index_item(raw, seq, UtcOffset::UTC)
}

#[test]
fn baseline_seeding_suppresses_initial_and_reconnect_alerts() {
    let mut alerts = NewsAlertEngine::new();
    let tr = test_tr();
    let cfg = NewsConfig::default();

    alerts.seed_baseline(["w1", "w2"]);
    assert!(alerts.is_seen("w1"));
    assert_eq!(alerts.seen_len(), 2);

    let w1 = make_indexed(
        "w1",
        NewsKind::Crypto,
        NewsSource::Telegram,
        Some("[BREAKING] Old"),
        "Already seen",
        1,
    );
    let out = alerts.evaluate_live_batch(&[&w1], &cfg, &tr);
    assert_eq!(out, NewsAlertBatch::default());

    alerts.reset();
    assert_eq!(alerts.seen_len(), 0);
}

#[test]
fn category_filtering_independent_switches_and_toast_coalescing_work() {
    let mut alerts = NewsAlertEngine::new();
    let tr = test_tr();
    let mut cfg = NewsConfig {
        categories: CategoryMask::GENERAL.with(NewsKind::Crypto),
        ..NewsConfig::default()
    };

    let filtered_pol = make_indexed(
        "pol_1",
        NewsKind::Political,
        NewsSource::Telegram,
        Some("[BREAKING] Policy bill"),
        "Should be filtered out by category",
        1,
    );
    let single_gen = make_indexed(
        "gen_1",
        NewsKind::General,
        NewsSource::FinancialJuice,
        Some("[BREAKING] Rate cut"),
        "Central bank lowered rates",
        2,
    );

    let single_batch = alerts.evaluate_live_batch(&[&filtered_pol, &single_gen], &cfg, &tr);
    assert!(single_batch.should_play_sound);
    assert_eq!(single_batch.flash_ids, vec![SmolStr::new_static("gen_1")]);
    let single_toast = single_batch.toast.expect("single toast");
    assert_eq!(single_toast.tone, ToastTone::Info);
    assert_eq!(single_toast.title, "News: [BREAKING] Rate cut");

    cfg.alerts.sound_enabled = false;
    cfg.alerts.toast_enabled = true;
    let item2 = make_indexed(
        "cry_1",
        NewsKind::Crypto,
        NewsSource::Telegram,
        None,
        "Bitcoin ETF inflows rise",
        3,
    );
    let item3 = make_indexed(
        "gen_2",
        NewsKind::General,
        NewsSource::Telegram,
        Some("CPI release"),
        "Inflation cools",
        4,
    );
    let multi_batch = alerts.evaluate_live_batch(&[&item2, &item3], &cfg, &tr);
    assert!(!multi_batch.should_play_sound);
    assert_eq!(
        multi_batch.flash_ids,
        vec![SmolStr::new_static("cry_1"), SmolStr::new_static("gen_2")]
    );
    let multi_toast = multi_batch.toast.expect("batch toast");
    assert_eq!(multi_toast.tone, ToastTone::Info);
    assert_eq!(multi_toast.title, "2 new items");
    assert_eq!(
        multi_toast.detail.as_deref(),
        Some("Bitcoin ETF inflows rise")
    );

    cfg.alerts.sound_enabled = true;
    cfg.alerts.toast_enabled = false;
    let item4 = make_indexed(
        "gen_3",
        NewsKind::General,
        NewsSource::Telegram,
        None,
        "Sound only item",
        5,
    );
    let sound_only = alerts.evaluate_live_batch(&[&item4], &cfg, &tr);
    assert!(sound_only.should_play_sound);
    assert!(sound_only.toast.is_none());
    assert_eq!(sound_only.flash_ids, vec![SmolStr::new_static("gen_3")]);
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

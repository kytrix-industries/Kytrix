use ahash::AHashMap;
use data_core::time::UnixMillis;
use i18n::{locale::Locale, translate::Translate};
use kytrix_model::domains::{XPost, XPostContent, XTextSegment, XUserProfile};
use smol_str::SmolStr;
use time::UtcOffset;
use ui::controls::feedback::ToastTone;

use crate::{
    alerts::{MAX_ALERT_SEEN_IDS, XFeedAlertEngine},
    config::XFeedConfig,
    engine::IndexedPost,
    entities::SpotCatalogIndex,
};

fn indexed_post(id: u64, user_id: u64, text: &str, is_backfill: bool) -> IndexedPost {
    let raw = XPost {
        content: XPostContent {
            post_id: id,
            timestamp_ms: UnixMillis::new(1_766_137_267_000).expect("ts"),
            x_user_id: user_id,
            text_segments: vec![XTextSegment {
                text: SmolStr::new(text),
                url: None,
            }],
            media: vec![],
        },
        edit_root_id: 0,
        is_self_thread: false,
        is_backfill,
        stage: 0,
        reference: None,
    };
    IndexedPost::from_raw(raw, id, UtcOffset::UTC, &SpotCatalogIndex::empty(1))
}

#[test]
fn alert_engine_suppresses_backfill_distinguishes_priority_and_coalesces_toasts() {
    let tr = Translate::new(i18n_locales::catalog::embedded(), Locale::En);
    let mut profiles = AHashMap::new();
    profiles.insert(
        1,
        XUserProfile {
            x_user_id: 1,
            username: SmolStr::new_static("tier10k"),
            display_name: SmolStr::new_static("Tree News"),
            avatar_url: SmolStr::default(),
            verified: true,
            revision: 1,
            description: SmolStr::default(),
            followers_count: 100,
            following_count: 10,
            protected: false,
        },
    );

    let mut cfg = XFeedConfig::default();
    cfg.toggle_priority_user(1);

    let mut alerts = XFeedAlertEngine::new();
    let backfill = indexed_post(10, 1, "Backfill item", true);
    let bf_batch = alerts.evaluate_live_batch(&[&backfill], &profiles, &cfg, &tr);
    assert!(!bf_batch.play_normal_sound);
    assert!(!bf_batch.play_priority_sound);
    assert!(bf_batch.toast.is_none());
    assert!(bf_batch.flash_post_ids.is_empty());
    assert!(alerts.is_seen(10));

    let normal = indexed_post(20, 2, "Routine update", false);
    let n_batch = alerts.evaluate_live_batch(&[&normal], &profiles, &cfg, &tr);
    assert!(n_batch.play_normal_sound);
    assert!(!n_batch.play_priority_sound);
    assert_eq!(
        n_batch.toast.as_ref().map(|t| t.tone),
        Some(ToastTone::Info)
    );
    assert_eq!(n_batch.flash_post_ids, vec![20]);

    cfg.alerts.priority_sound_only = true;
    let normal2 = indexed_post(21, 2, "Another routine update", false);
    let n2_batch = alerts.evaluate_live_batch(&[&normal2], &profiles, &cfg, &tr);
    assert!(!n2_batch.play_normal_sound);
    assert!(!n2_batch.play_priority_sound);

    let prio = indexed_post(30, 1, "Breaking BTC ETF news", false);
    let normal3 = indexed_post(31, 2, "Follow-up", false);
    let combo = alerts.evaluate_live_batch(&[&normal3, &prio], &profiles, &cfg, &tr);
    assert!(combo.play_priority_sound);
    assert!(!combo.play_normal_sound);
    let toast = combo.toast.expect("coalesced toast");
    assert_eq!(toast.tone, ToastTone::Warning);
    assert!(toast.title.contains("Tree News"));
    assert!(toast.title.contains("1"));
    assert_eq!(combo.flash_post_ids, vec![31, 30]);
}

#[test]
fn alert_engine_caps_seen_ids() {
    let mut alerts = XFeedAlertEngine::new();
    alerts.seed_baseline(1..=(MAX_ALERT_SEEN_IDS as u64 + 100));
    assert_eq!(alerts.seen_len(), MAX_ALERT_SEEN_IDS);
    assert!(!alerts.is_seen(1));
    assert!(alerts.is_seen(MAX_ALERT_SEEN_IDS as u64 + 100));
}

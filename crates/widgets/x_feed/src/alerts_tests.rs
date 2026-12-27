use ahash::AHashMap;
use data_core::time::UnixMillis;
use i18n::{locale::Locale, translate::Translate};
use kytrix_model::domains::{
    XPost, XPostContent, XPostReference, XRepostedPost, XSelection, XSelectionStatus, XTextSegment,
    XUserProfile,
};
use smol_str::SmolStr;
use time::UtcOffset;
use ui::controls::feedback::ToastTone;

use crate::{
    alerts::{MAX_ALERT_SEEN_IDS, XFeedAlertEngine},
    config::{XFeedAlertConfig, XFeedConfig},
    engine::IndexedPost,
    entities::SpotCatalogIndex,
};

fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms).expect("ts")
}

fn make_selection(id: u64) -> XSelection {
    XSelection {
        x_user_id: id,
        status: XSelectionStatus::Active,
        swaps_used_30d: 0,
        swaps_limit_30d: 10,
        created_at_ms: ts(1_766_137_267_000),
        updated_at_ms: ts(1_766_137_267_000),
        profile: None,
    }
}

fn make_profile(id: u64, username: &str, display_name: &str) -> XUserProfile {
    XUserProfile {
        x_user_id: id,
        username: SmolStr::new(username),
        display_name: SmolStr::new(display_name),
        avatar_url: SmolStr::default(),
        verified: true,
        revision: 1,
        description: SmolStr::default(),
        followers_count: 100,
        following_count: 10,
        protected: false,
    }
}

fn indexed_post(id: u64, user_id: u64, text: &str, is_backfill: bool) -> IndexedPost {
    let raw = XPost {
        content: XPostContent {
            post_id: id,
            timestamp_ms: ts(1_766_137_267_000),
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

fn indexed_repost(id: u64, reposter_id: u64, author_id: u64, text: &str) -> IndexedPost {
    let raw = XPost {
        content: XPostContent {
            post_id: id,
            timestamp_ms: ts(1_766_137_267_000),
            x_user_id: reposter_id,
            text_segments: vec![],
            media: vec![],
        },
        edit_root_id: 0,
        is_self_thread: false,
        is_backfill: false,
        stage: 0,
        reference: Some(Box::new(XPostReference::Repost(XRepostedPost {
            content: XPostContent {
                post_id: id + 10_000,
                timestamp_ms: ts(1_766_137_267_000),
                x_user_id: author_id,
                text_segments: vec![XTextSegment {
                    text: SmolStr::new(text),
                    url: None,
                }],
                media: vec![],
            },
            quote: None,
        }))),
    };
    IndexedPost::from_raw(raw, id, UtcOffset::UTC, &SpotCatalogIndex::empty(1))
}

#[test]
fn alert_engine_suppresses_backfill_and_prioritizes_toasts() {
    let tr = Translate::new(i18n_locales::catalog::embedded(), Locale::En);
    let mut profiles = AHashMap::new();
    profiles.insert(1, make_profile(1, "tier10k", "Tree News"));
    profiles.insert(2, make_profile(2, "desk", "Macro Desk"));
    let selections = vec![make_selection(1), make_selection(2)];

    let mut cfg = XFeedConfig::default();
    cfg.toggle_starred_user(1);
    cfg.filter.add_highlight_keyword("etf");

    let mut alerts = XFeedAlertEngine::new();
    let backfill = indexed_post(10, 1, "Backfill item", true);
    let bf_batch = alerts.evaluate_live_batch(&[&backfill], &profiles, &selections, &cfg, &tr);
    assert!(!bf_batch.play_normal_sound);
    assert!(!bf_batch.play_starred_sound);
    assert!(!bf_batch.play_keyword_sound);
    assert!(bf_batch.toast.is_none());
    assert!(bf_batch.flash_post_ids.is_empty());
    assert!(alerts.is_seen(10));

    let normal = indexed_post(20, 2, "Routine update", false);
    let n_batch = alerts.evaluate_live_batch(&[&normal], &profiles, &selections, &cfg, &tr);
    assert!(n_batch.play_normal_sound);
    assert!(!n_batch.play_starred_sound);
    assert!(!n_batch.play_keyword_sound);
    let n_toast = n_batch.toast.expect("normal toast");
    assert_eq!(n_toast.tone, ToastTone::Info);
    assert!(n_toast.title.contains("New post from Macro Desk"));
    assert_eq!(n_batch.flash_post_ids, vec![20]);

    let kw_only = indexed_post(21, 2, "Spot ETF filing submitted", false);
    let kw_batch = alerts.evaluate_live_batch(&[&kw_only], &profiles, &selections, &cfg, &tr);
    assert!(!kw_batch.play_normal_sound);
    assert!(!kw_batch.play_starred_sound);
    assert!(kw_batch.play_keyword_sound);
    let kw_toast = kw_batch.toast.expect("keyword toast");
    assert_eq!(kw_toast.tone, ToastTone::Warning);
    assert!(kw_toast.title.contains("Keyword match from Macro Desk"));

    let starred_and_kw = indexed_post(22, 1, "Breaking ETF approval now", false);
    let sk_batch =
        alerts.evaluate_live_batch(&[&starred_and_kw], &profiles, &selections, &cfg, &tr);
    assert!(!sk_batch.play_normal_sound);
    assert!(sk_batch.play_starred_sound);
    assert!(!sk_batch.play_keyword_sound);
    let sk_toast = sk_batch.toast.expect("starred toast");
    assert_eq!(sk_toast.tone, ToastTone::Warning);
    assert!(sk_toast.title.contains("Starred post from Tree News"));

    let normal2 = indexed_post(30, 2, "Follow-up", false);
    let kw2 = indexed_post(31, 2, "ETF flow chart", false);
    let starred2 = indexed_post(32, 1, "Starred headline", false);
    let combo = alerts.evaluate_live_batch(
        &[&normal2, &kw2, &starred2],
        &profiles,
        &selections,
        &cfg,
        &tr,
    );
    assert!(combo.play_normal_sound);
    assert!(combo.play_keyword_sound);
    assert!(combo.play_starred_sound);
    let combo_toast = combo.toast.expect("coalesced toast");
    assert_eq!(combo_toast.tone, ToastTone::Warning);
    assert!(combo_toast.title.contains("Tree News"));
    assert!(combo_toast.title.contains("2"));
    assert_eq!(combo.flash_post_ids, vec![30, 31, 32]);
}

#[test]
fn alert_engine_covers_all_eight_sound_switch_combinations_and_master_mute() {
    let tr = Translate::new(i18n_locales::catalog::embedded(), Locale::En);
    let mut profiles = AHashMap::new();
    profiles.insert(1, make_profile(1, "starred_acc", "Starred"));
    profiles.insert(2, make_profile(2, "normal_acc", "Normal"));
    let selections = vec![make_selection(1), make_selection(2)];

    let mut next_id = 100u64;
    for normal_sound in [false, true] {
        for starred_sound in [false, true] {
            for keyword_sound in [false, true] {
                let mut cfg = XFeedConfig {
                    alerts: XFeedAlertConfig {
                        sound_enabled: true,
                        normal_sound,
                        starred_sound,
                        keyword_sound,
                        toast_enabled: true,
                    },
                    ..XFeedConfig::default()
                };
                cfg.toggle_starred_user(1);
                cfg.filter.add_highlight_keyword("etf");

                let mut alerts = XFeedAlertEngine::new();

                next_id += 1;
                let p_norm = indexed_post(next_id, 2, "Plain market note", false);
                let b_norm =
                    alerts.evaluate_live_batch(&[&p_norm], &profiles, &selections, &cfg, &tr);
                assert!(!b_norm.play_starred_sound);
                assert!(!b_norm.play_keyword_sound);
                assert_eq!(b_norm.play_normal_sound, normal_sound);

                next_id += 1;
                let p_star = indexed_post(next_id, 1, "Starred market note", false);
                let b_star =
                    alerts.evaluate_live_batch(&[&p_star], &profiles, &selections, &cfg, &tr);
                assert_eq!(b_star.play_starred_sound, starred_sound);
                assert!(!b_star.play_keyword_sound);
                assert_eq!(b_star.play_normal_sound, !starred_sound && normal_sound);

                next_id += 1;
                let p_kw = indexed_post(next_id, 2, "Breaking ETF news", false);
                let b_kw = alerts.evaluate_live_batch(&[&p_kw], &profiles, &selections, &cfg, &tr);
                assert!(!b_kw.play_starred_sound);
                assert_eq!(b_kw.play_keyword_sound, keyword_sound);
                assert_eq!(b_kw.play_normal_sound, !keyword_sound && normal_sound);

                next_id += 1;
                let p_both = indexed_post(next_id, 1, "Starred ETF breaking", false);
                let b_both =
                    alerts.evaluate_live_batch(&[&p_both], &profiles, &selections, &cfg, &tr);
                let exp_starred = starred_sound;
                let exp_keyword = !exp_starred && keyword_sound;
                let exp_normal = !exp_starred && !exp_keyword && normal_sound;
                assert_eq!(b_both.play_starred_sound, exp_starred);
                assert_eq!(b_both.play_keyword_sound, exp_keyword);
                assert_eq!(b_both.play_normal_sound, exp_normal);
                assert!(
                    u8::from(b_both.play_starred_sound)
                        + u8::from(b_both.play_keyword_sound)
                        + u8::from(b_both.play_normal_sound)
                        <= 1
                );
            }
        }
    }

    let mut muted_cfg = XFeedConfig {
        alerts: XFeedAlertConfig {
            sound_enabled: false,
            normal_sound: true,
            starred_sound: true,
            keyword_sound: true,
            toast_enabled: true,
        },
        ..XFeedConfig::default()
    };
    muted_cfg.toggle_starred_user(1);
    muted_cfg.filter.add_highlight_keyword("etf");
    let mut alerts = XFeedAlertEngine::new();
    let both = indexed_post(9_001, 1, "Starred ETF while master muted", false);
    let res = alerts.evaluate_live_batch(&[&both], &profiles, &selections, &muted_cfg, &tr);
    assert!(!res.play_normal_sound);
    assert!(!res.play_starred_sound);
    assert!(!res.play_keyword_sound);
    assert!(res.toast.is_some());
    assert_eq!(res.flash_post_ids, vec![9_001]);
}

#[test]
fn alert_engine_enforces_unmonitored_author_immunity_and_starred_only_filter() {
    let tr = Translate::new(i18n_locales::catalog::embedded(), Locale::En);
    let mut profiles = AHashMap::new();
    profiles.insert(10, make_profile(10, "elonmusk", "Elon Musk"));
    profiles.insert(99, make_profile(99, "mikepat711", "Mike Pat"));
    let selections = vec![make_selection(10)];

    let mut cfg = XFeedConfig::default();
    cfg.toggle_starred_user(99);
    cfg.toggle_muted_user(99);
    cfg.filter.add_highlight_keyword("etf");

    let mut alerts = XFeedAlertEngine::new();

    let repost_from_monitored = indexed_repost(500, 10, 99, "Plain repost body");
    let b_rep =
        alerts.evaluate_live_batch(&[&repost_from_monitored], &profiles, &selections, &cfg, &tr);
    assert!(!b_rep.play_starred_sound);
    assert!(!b_rep.play_keyword_sound);
    assert!(b_rep.play_normal_sound);
    assert_eq!(b_rep.flash_post_ids, vec![500]);

    let direct_unmonitored = indexed_post(501, 99, "Direct post from unmonitored", false);
    let b_dir =
        alerts.evaluate_live_batch(&[&direct_unmonitored], &profiles, &selections, &cfg, &tr);
    assert!(!b_dir.play_starred_sound);
    assert!(b_dir.play_normal_sound);
    assert_eq!(b_dir.flash_post_ids, vec![501]);

    cfg.filter.starred_only = true;
    let kw_unstarred = indexed_post(502, 10, "ETF update from unstarred monitored", false);
    let b_filtered =
        alerts.evaluate_live_batch(&[&kw_unstarred], &profiles, &selections, &cfg, &tr);
    assert!(b_filtered.flash_post_ids.is_empty());
    assert!(!b_filtered.play_keyword_sound);
    assert!(b_filtered.toast.is_none());

    cfg.toggle_starred_user(10);
    let starred_repost = indexed_repost(503, 10, 99, "Repost by starred monitored owner");
    let b_star_rep =
        alerts.evaluate_live_batch(&[&starred_repost], &profiles, &selections, &cfg, &tr);
    assert!(b_star_rep.play_starred_sound);
    assert!(!b_star_rep.play_normal_sound);
    let toast = b_star_rep.toast.expect("starred repost toast");
    assert!(toast.title.contains("Starred post from Elon Musk"));
}

#[test]
fn alert_engine_caps_seen_ids() {
    let mut alerts = XFeedAlertEngine::new();
    alerts.seed_baseline(1..=(MAX_ALERT_SEEN_IDS as u64 + 100));
    assert_eq!(alerts.seen_len(), MAX_ALERT_SEEN_IDS);
    assert!(!alerts.is_seen(1));
    assert!(alerts.is_seen(MAX_ALERT_SEEN_IDS as u64 + 100));
}

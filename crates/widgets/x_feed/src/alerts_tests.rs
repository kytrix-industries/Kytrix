use i18n::{locale::Locale, translate::Translate};
use i18n_locales::catalog::embedded;
use smol_str::SmolStr;
use ui::controls::feedback::ToastTone;

use super::alerts::*;
use crate::{
    config::{AlertConfig, AlertScope},
    sound::XFeedTone,
};

fn test_translate() -> Translate {
    Translate::new(embedded(), Locale::En)
}

fn candidate(id: u64, handle: &str, vip: bool, kw: bool) -> AlertCandidate {
    AlertCandidate {
        post_id: id,
        edit_root_id: id,
        author_handle: SmolStr::new(handle),
        is_vip: vip,
        has_keyword_hit: kw,
    }
}

#[test]
fn cold_start_gap_resync_and_warm_suppress_all_alerts() {
    let tr = test_translate();
    let cfg = AlertConfig {
        sound_enabled: true,
        toast_enabled: true,
        scope: AlertScope::AllMatched,
    };
    let mut engine = AlertEngine::new();
    assert!(!engine.is_initialized());

    let cold = engine.evaluate_live(&[candidate(1, "@alice", true, false)], &cfg, 1_000, &tr);
    assert_eq!(cold.triggered_count, 0);
    assert!(cold.toast.is_none());
    assert!(cold.chime.is_none());
    assert!(engine.is_initialized());

    let dup = engine.evaluate_live(&[candidate(1, "@alice", true, false)], &cfg, 2_000, &tr);
    assert_eq!(dup.triggered_count, 0);

    engine.mark_reconnecting();
    assert!(!engine.is_initialized());
    engine.seed_baseline([2, 3]);
    assert!(engine.is_initialized());

    let after_seed = engine.evaluate_live(&[candidate(2, "@bob", true, true)], &cfg, 3_000, &tr);
    assert_eq!(after_seed.triggered_count, 0);
}

#[test]
fn alert_scopes_gate_normal_vs_priority_posts() {
    let tr = test_translate();
    let mut engine = AlertEngine::new();
    engine.seed_baseline(std::iter::empty());

    let off_cfg = AlertConfig {
        sound_enabled: true,
        toast_enabled: true,
        scope: AlertScope::Off,
    };
    let out_off = engine.evaluate_live(&[candidate(10, "@vip", true, true)], &off_cfg, 1_000, &tr);
    assert_eq!(out_off.triggered_count, 0);

    let vip_cfg = AlertConfig {
        sound_enabled: true,
        toast_enabled: true,
        scope: AlertScope::VipAndKeywordOnly,
    };
    let out_normal_ignored = engine.evaluate_live(
        &[candidate(11, "@norm", false, false)],
        &vip_cfg,
        2_000,
        &tr,
    );
    assert_eq!(out_normal_ignored.triggered_count, 0);

    let out_kw = engine.evaluate_live(&[candidate(12, "@kw", false, true)], &vip_cfg, 3_000, &tr);
    assert_eq!(out_kw.triggered_count, 1);
    assert_eq!(out_kw.priority_count, 1);
    assert_eq!(out_kw.chime, Some(XFeedTone::Priority));
    let toast = out_kw.toast.expect("toast");
    assert_eq!(toast.tone, ToastTone::Warning);
    assert!(toast.title.contains("@kw"));
}

#[test]
fn burst_coalescing_prioritizes_vip_and_throttles_dual_sound_tracks() {
    let tr = test_translate();
    let cfg = AlertConfig {
        sound_enabled: true,
        toast_enabled: true,
        scope: AlertScope::AllMatched,
    };
    let mut engine = AlertEngine::new();
    engine.seed_baseline(std::iter::empty());

    let out_normal =
        engine.evaluate_live(&[candidate(100, "@alice", false, false)], &cfg, 1_000, &tr);
    assert_eq!(out_normal.chime, Some(XFeedTone::Normal));
    assert_eq!(
        out_normal.toast.as_ref().map(|t| t.tone),
        Some(ToastTone::Info)
    );

    let out_burst = engine.evaluate_live(
        &[
            candidate(101, "@bob", false, false),
            candidate(102, "@whale_vip", true, false),
            candidate(103, "@carol", false, false),
        ],
        &cfg,
        1_200,
        &tr,
    );
    assert_eq!(out_burst.triggered_count, 3);
    assert_eq!(out_burst.priority_count, 1);
    assert_eq!(out_burst.chime, Some(XFeedTone::Priority));
    let toast = out_burst.toast.expect("coalesced toast");
    assert_eq!(toast.tone, ToastTone::Warning);
    assert!(toast.title.contains("@whale_vip"));
    assert!(toast.title.contains('2'));

    let out_throttled =
        engine.evaluate_live(&[candidate(104, "@dave", false, false)], &cfg, 1_500, &tr);
    assert_eq!(out_throttled.triggered_count, 1);
    assert_eq!(out_throttled.chime, None);
    assert!(out_throttled.toast.is_some());
}

#[test]
fn dedup_set_remains_bounded_at_max_dedup() {
    let tr = test_translate();
    let cfg = AlertConfig {
        sound_enabled: false,
        toast_enabled: false,
        scope: AlertScope::AllMatched,
    };
    let mut engine = AlertEngine::new();
    engine.seed_baseline(0..u64::try_from(MAX_DEDUP).expect("fit"));
    assert_eq!(engine.dedup_len(), MAX_DEDUP);

    for id in 3_000..3_500 {
        let out = engine.evaluate_live(&[candidate(id, "@u", false, false)], &cfg, 10_000, &tr);
        assert_eq!(out.triggered_count, 1);
        assert_eq!(engine.dedup_len(), MAX_DEDUP);
    }

    let still_deduped =
        engine.evaluate_live(&[candidate(3_499, "@u", false, false)], &cfg, 11_000, &tr);
    assert_eq!(still_deduped.triggered_count, 0);

    engine.reset_all();
    assert!(!engine.is_initialized());
    assert_eq!(engine.dedup_len(), 0);
}

#[test]
fn edit_root_id_dedup_suppresses_edits_and_record_silent_backfills() {
    let tr = test_translate();
    let cfg = AlertConfig {
        sound_enabled: true,
        toast_enabled: true,
        scope: AlertScope::AllMatched,
    };
    let mut engine = AlertEngine::new();
    engine.seed_baseline(std::iter::empty());

    let first = engine.evaluate_live(&[candidate(100, "@alice", true, false)], &cfg, 1_000, &tr);
    assert_eq!(first.triggered_count, 1);

    let edit = AlertCandidate {
        post_id: 101,
        edit_root_id: 100,
        author_handle: SmolStr::new_static("@alice"),
        is_vip: true,
        has_keyword_hit: true,
    };
    let out_edit = engine.evaluate_live(&[edit], &cfg, 2_000, &tr);
    assert_eq!(out_edit.triggered_count, 0);
    assert!(out_edit.toast.is_none());
    assert!(out_edit.chime.is_none());

    engine.record_silent(300);
    let backfill_edit = AlertCandidate {
        post_id: 301,
        edit_root_id: 300,
        author_handle: SmolStr::new_static("@bob"),
        is_vip: true,
        has_keyword_hit: false,
    };
    let out_bf = engine.evaluate_live(&[backfill_edit], &cfg, 3_000, &tr);
    assert_eq!(out_bf.triggered_count, 0);
    assert!(out_bf.toast.is_none());
    assert!(out_bf.chime.is_none());
}

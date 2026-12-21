use audio::{catalog::DEFAULT_PRESET, types::AudioPriority};

use super::sound::*;

#[test]
fn cue_descriptors_match_v2_audio_contract() {
    assert_eq!(NewsTone::Standard.cue_id(), CUE_NEWS_ALERT);
    assert_eq!(NewsTone::Priority.cue_id(), CUE_NEWS_PRIORITY);
    assert_eq!(CUE_NEWS_ALERT.as_str(), "news.alert");
    assert_eq!(CUE_NEWS_PRIORITY.as_str(), "news.priority");

    assert_eq!(NEWS_SOUND_CUES.len(), 2);
    let std_cue = NEWS_SOUND_CUES[0];
    assert_eq!(std_cue.cue_id, CUE_NEWS_ALERT);
    assert_eq!(std_cue.label_key, "audio.cue.news_alert");
    assert_eq!(std_cue.default_preset, DEFAULT_PRESET);
    assert_eq!(std_cue.priority, AudioPriority::Normal);

    let pri_cue = NEWS_SOUND_CUES[1];
    assert_eq!(pri_cue.cue_id, CUE_NEWS_PRIORITY);
    assert_eq!(pri_cue.label_key, "audio.cue.news_priority");
    assert_eq!(pri_cue.default_preset, DEFAULT_PRESET);
    assert_eq!(pri_cue.priority, AudioPriority::High);
}

#[test]
fn throttle_tracks_standard_and_priority_independently() {
    let mut throttle = NewsSoundThrottle::new();

    assert!(throttle.allow(NewsTone::Standard, 1_000));
    assert!(throttle.allow_and_record(NewsTone::Standard, 1_000));
    assert!(!throttle.allow(NewsTone::Standard, 3_999));
    assert!(throttle.allow(NewsTone::Standard, 4_000));

    assert!(throttle.allow(NewsTone::Priority, 1_050));
    assert!(throttle.allow_and_record(NewsTone::Priority, 1_050));
    assert!(!throttle.allow(NewsTone::Priority, 2_249));
    assert!(throttle.allow(NewsTone::Priority, 2_250));

    throttle.reset();
    assert!(throttle.allow(NewsTone::Standard, 1_500));
    assert!(throttle.allow(NewsTone::Priority, 1_500));
}

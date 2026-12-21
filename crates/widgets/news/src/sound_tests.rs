use audio::types::AudioPriority;

use super::sound::*;

#[test]
fn cue_descriptor_matches_v3_single_cue_audio_contract() {
    assert_eq!(CUE_NEWS_ALERT.as_str(), "news.alert");
    assert_eq!(NEWS_SOUND_CUES.len(), 1);
    let cue = NEWS_SOUND_CUES[0];
    assert_eq!(cue.cue_id, CUE_NEWS_ALERT);
    assert_eq!(cue.label_key, "audio.cue.news_alert");
    assert_eq!(cue.default_preset, DEFAULT_PRESET);
    assert_eq!(cue.priority, AudioPriority::Normal);
}

#[test]
fn throttle_enforces_single_standard_cooldown_and_resets() {
    let mut throttle = NewsSoundThrottle::new();

    assert!(throttle.allow(1_000));
    assert!(throttle.allow_and_record(1_000));
    assert!(!throttle.allow(3_999));
    assert!(!throttle.allow_and_record(3_999));
    assert!(throttle.allow(4_000));
    assert!(throttle.allow_and_record(4_000));

    throttle.reset();
    assert!(throttle.allow(4_100));
}

use audio::{catalog::preset_index, types::AudioPriority};

use crate::sound::{
    CUE_X_FEED_KEYWORD, CUE_X_FEED_POST, CUE_X_FEED_STARRED, DEFAULT_PRESET, SOUND_COOLDOWN_MS,
    X_FEED_SOUND_CUES, XFeedSoundThrottle,
};

#[test]
fn sound_cues_match_registry_contract() {
    assert_eq!(X_FEED_SOUND_CUES.len(), 3);

    assert_eq!(X_FEED_SOUND_CUES[0].cue_id, CUE_X_FEED_POST);
    assert_eq!(X_FEED_SOUND_CUES[0].label_key, "audio.cue.x_feed_post");
    assert_eq!(X_FEED_SOUND_CUES[0].default_preset, DEFAULT_PRESET);
    assert_eq!(X_FEED_SOUND_CUES[0].priority, AudioPriority::Normal);

    assert_eq!(X_FEED_SOUND_CUES[1].cue_id, CUE_X_FEED_STARRED);
    assert_eq!(X_FEED_SOUND_CUES[1].label_key, "audio.cue.x_feed_starred");
    assert_eq!(X_FEED_SOUND_CUES[1].default_preset, DEFAULT_PRESET);
    assert_eq!(X_FEED_SOUND_CUES[1].priority, AudioPriority::High);

    assert_eq!(X_FEED_SOUND_CUES[2].cue_id, CUE_X_FEED_KEYWORD);
    assert_eq!(X_FEED_SOUND_CUES[2].label_key, "audio.cue.x_feed_keyword");
    assert_eq!(X_FEED_SOUND_CUES[2].default_preset, DEFAULT_PRESET);
    assert_eq!(X_FEED_SOUND_CUES[2].priority, AudioPriority::High);

    for cue in X_FEED_SOUND_CUES {
        assert!(preset_index(cue.default_preset).is_some());
    }
}

#[test]
fn sound_throttle_enforces_three_second_normal_cooldown() {
    let mut throttle = XFeedSoundThrottle::new();
    assert!(throttle.allow_normal(1_000));

    assert!(throttle.allow_and_record_normal(1_000));
    assert!(!throttle.allow_normal(1_000 + SOUND_COOLDOWN_MS - 1));
    assert!(!throttle.allow_and_record_normal(1_000 + SOUND_COOLDOWN_MS - 1));

    assert!(throttle.allow_normal(1_000 + SOUND_COOLDOWN_MS));
    assert!(throttle.allow_and_record_normal(1_000 + SOUND_COOLDOWN_MS));

    throttle.record_normal(10_000);
    assert!(!throttle.allow_normal(10_000 + SOUND_COOLDOWN_MS - 1));
    assert!(throttle.allow_normal(10_000 + SOUND_COOLDOWN_MS));

    throttle.reset();
    assert!(throttle.allow_normal(0));
}

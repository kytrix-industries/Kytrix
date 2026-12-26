use audio::{catalog::preset_index, types::AudioPriority};

use crate::sound::{
    CUE_X_FEED_POST, CUE_X_FEED_PRIORITY, DEFAULT_PRESET, SOUND_COOLDOWN_MS, X_FEED_SOUND_CUES,
    XFeedSoundThrottle,
};

#[test]
fn sound_cues_match_registry_contract() {
    assert_eq!(X_FEED_SOUND_CUES.len(), 2);
    assert_eq!(X_FEED_SOUND_CUES[0].cue_id, CUE_X_FEED_POST);
    assert_eq!(X_FEED_SOUND_CUES[0].label_key, "audio.cue.x_feed_post");
    assert_eq!(X_FEED_SOUND_CUES[0].default_preset, DEFAULT_PRESET);
    assert_eq!(X_FEED_SOUND_CUES[0].priority, AudioPriority::Normal);

    assert_eq!(X_FEED_SOUND_CUES[1].cue_id, CUE_X_FEED_PRIORITY);
    assert_eq!(X_FEED_SOUND_CUES[1].label_key, "audio.cue.x_feed_priority");
    assert_eq!(X_FEED_SOUND_CUES[1].default_preset, DEFAULT_PRESET);
    assert_eq!(X_FEED_SOUND_CUES[1].priority, AudioPriority::High);

    for cue in X_FEED_SOUND_CUES {
        assert!(preset_index(cue.default_preset).is_some());
    }
}

#[test]
fn sound_throttle_enforces_independent_three_second_lanes() {
    let mut throttle = XFeedSoundThrottle::new();
    assert!(throttle.allow(false, 1_000));
    assert!(throttle.allow(true, 1_000));

    assert!(throttle.allow_and_record(false, 1_000));
    assert!(!throttle.allow_and_record(false, 1_000 + SOUND_COOLDOWN_MS - 1));
    assert!(throttle.allow_and_record(true, 1_500));
    assert!(!throttle.allow_and_record(true, 1_500 + SOUND_COOLDOWN_MS - 1));

    assert!(throttle.allow_and_record(false, 1_000 + SOUND_COOLDOWN_MS));
    assert!(throttle.allow_and_record(true, 1_500 + SOUND_COOLDOWN_MS));

    throttle.reset();
    assert!(throttle.allow(false, 0));
    assert!(throttle.allow(true, 0));
}

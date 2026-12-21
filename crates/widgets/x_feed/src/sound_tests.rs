use std::time::{Duration, Instant};

use audio::{catalog::DEFAULT_PRESET, types::AudioPriority};

use super::sound::*;

#[test]
fn sound_cues_descriptor_table_matches_contract() {
    assert_eq!(X_FEED_SOUND_CUES.len(), 2);

    assert_eq!(XFeedTone::Normal.cue_id(), CUE_X_FEED_POST);
    assert_eq!(XFeedTone::Priority.cue_id(), CUE_X_FEED_PRIORITY);
    assert_eq!(CUE_X_FEED_POST.as_str(), "x_feed.post");
    assert_eq!(CUE_X_FEED_PRIORITY.as_str(), "x_feed.priority");

    let post = X_FEED_SOUND_CUES[0];
    assert_eq!(post.cue_id, CUE_X_FEED_POST);
    assert_eq!(post.label_key, "audio.cue.x_feed_post");
    assert_eq!(post.default_preset, DEFAULT_PRESET);
    assert_eq!(post.priority, AudioPriority::Normal);

    let priority = X_FEED_SOUND_CUES[1];
    assert_eq!(priority.cue_id, CUE_X_FEED_PRIORITY);
    assert_eq!(priority.label_key, "audio.cue.x_feed_priority");
    assert_eq!(priority.default_preset, DEFAULT_PRESET);
    assert_eq!(priority.priority, AudioPriority::High);
}

#[test]
fn dual_track_throttle_enforces_cooldowns_and_lets_priority_bypass_normal() {
    let mut throttle = XFeedSoundThrottle::new();

    assert!(throttle.allows_ms(XFeedTone::Normal, 1_000));
    assert!(!throttle.allows_ms(XFeedTone::Normal, 3_499));
    assert!(throttle.allows_ms(XFeedTone::Priority, 1_100));
    assert!(!throttle.allows_ms(XFeedTone::Priority, 1_899));
    assert!(throttle.allows_ms(XFeedTone::Priority, 1_900));
    assert!(throttle.allows_ms(XFeedTone::Normal, 3_500));

    throttle.reset();
    let t0 = Instant::now();
    assert!(throttle.allows(XFeedTone::Normal, t0));
    assert!(!throttle.allows(XFeedTone::Normal, t0 + Duration::from_millis(2_499)));
    assert!(throttle.allows(XFeedTone::Priority, t0 + Duration::from_millis(50)));
    assert!(!throttle.allows(XFeedTone::Priority, t0 + Duration::from_millis(849)));
    assert!(throttle.allows(XFeedTone::Priority, t0 + Duration::from_millis(850)));
    assert!(throttle.allows(XFeedTone::Normal, t0 + Duration::from_millis(2_500)));
}

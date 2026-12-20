use std::time::{Duration, Instant};

use audio::{
    catalog::{PRESET_CRYSTAL_PING, PRESET_SONAR_PULSE},
    types::{AudioBus, AudioPriority},
};

use super::sound::{
    CUE_CALENDAR_LIVE_RELEASE, CUE_CALENDAR_PRE_RELEASE, CalendarSoundThrottle, CalendarTone,
    ECONOMIC_CALENDAR_SOUND_CUES,
};

#[test]
fn calendar_tones_map_to_expected_cue_ids() {
    assert_eq!(CalendarTone::PreRelease.cue_id(), CUE_CALENDAR_PRE_RELEASE);
    assert_eq!(
        CalendarTone::LiveRelease.cue_id(),
        CUE_CALENDAR_LIVE_RELEASE
    );
    assert_eq!(
        CalendarTone::PreRelease.cue_id().as_str(),
        "economic_calendar.pre_release"
    );
    assert_eq!(
        CalendarTone::LiveRelease.cue_id().as_str(),
        "economic_calendar.live_release"
    );
}

#[test]
fn sound_cues_descriptor_table_matches_contract() {
    assert_eq!(ECONOMIC_CALENDAR_SOUND_CUES.len(), 2);

    let pre = ECONOMIC_CALENDAR_SOUND_CUES[0];
    assert_eq!(pre.cue_id, CUE_CALENDAR_PRE_RELEASE);
    assert_eq!(pre.label_key, "audio.cue.calendar_pre_release");
    assert_eq!(pre.default_preset, PRESET_SONAR_PULSE);
    assert_eq!(pre.bus, AudioBus::Alerts);
    assert_eq!(pre.priority, AudioPriority::Normal);

    let live = ECONOMIC_CALENDAR_SOUND_CUES[1];
    assert_eq!(live.cue_id, CUE_CALENDAR_LIVE_RELEASE);
    assert_eq!(live.label_key, "audio.cue.calendar_live_release");
    assert_eq!(live.default_preset, PRESET_CRYSTAL_PING);
    assert_eq!(live.bus, AudioBus::Alerts);
    assert_eq!(live.priority, AudioPriority::High);
}

#[test]
fn throttle_enforces_800ms_cooldown() {
    let mut throttle = CalendarSoundThrottle::new();
    let t0 = Instant::now();
    assert!(throttle.allows(t0));
    assert!(!throttle.allows(t0 + Duration::from_millis(799)));
    assert!(throttle.allows(t0 + Duration::from_millis(800)));

    throttle.reset();
    assert!(throttle.allows_ms(1_000));
    assert!(!throttle.allows_ms(1_799));
    assert!(throttle.allows_ms(1_800));
}

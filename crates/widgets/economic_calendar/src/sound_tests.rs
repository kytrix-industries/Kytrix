use std::{
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};

use super::sound::*;

struct CountingPlayer {
    pre: AtomicUsize,
    live: AtomicUsize,
}

impl CountingPlayer {
    fn new() -> Self {
        Self {
            pre: AtomicUsize::new(0),
            live: AtomicUsize::new(0),
        }
    }
}

impl CalendarSoundPlayer for CountingPlayer {
    fn play_pre_release(&self) {
        self.pre.fetch_add(1, Ordering::Relaxed);
    }

    fn play_live_release(&self) {
        self.live.fetch_add(1, Ordering::Relaxed);
    }
}

#[test]
fn handles_and_rodio_player_never_panic_without_audio_device() {
    let silent = CalendarSoundPlayerHandle::new(SilentCalendarSoundPlayer);
    silent.play(CalendarTone::PreRelease);
    silent.play(CalendarTone::LiveRelease);

    let counter = std::sync::Arc::new(CountingPlayer::new());
    let handle = CalendarSoundPlayerHandle::from_arc(counter.clone());
    handle.play_pre_release();
    handle.play_live_release();
    assert_eq!(counter.pre.load(Ordering::Relaxed), 1);
    assert_eq!(counter.live.load(Ordering::Relaxed), 1);

    let rodio_player = RodioCalendarSoundPlayer::new();
    rodio_player.play_pre_release();
    rodio_player.play_live_release();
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

#[cfg(feature = "audio")]
#[test]
fn synthesized_chimes_have_valid_stereo_pcm() {
    for tone in [CalendarTone::PreRelease, CalendarTone::LiveRelease] {
        let (channels, sample_rate, samples) = synthesize_chime_samples(tone);
        assert_eq!(channels.get(), 2);
        assert_eq!(sample_rate.get(), 44_100);
        assert!(!samples.is_empty());
        assert_eq!(samples.len() % 2, 0);
        assert!(
            samples
                .iter()
                .all(|s| s.is_finite() && (-1.0..=1.0).contains(s))
        );
    }
}

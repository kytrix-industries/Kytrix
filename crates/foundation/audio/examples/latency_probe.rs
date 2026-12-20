use std::sync::Arc;

use audio::{
    catalog::{PRESET_CRYSTAL_PING, PRESET_NEWS_CHIME, preset_index},
    hub::AudioHub,
    types::{AudioBus, AudioPolicyConfig, AudioPriority, CueRoute, SoundCueId},
};
use platform_audio::native::NativeAudioBackend;

fn main() {
    let cues = vec![
        (
            SoundCueId::new("probe.news"),
            CueRoute {
                preset_idx: preset_index(PRESET_NEWS_CHIME).unwrap_or(0),
                bus: AudioBus::Alerts,
                priority: AudioPriority::High,
            },
        ),
        (
            SoundCueId::new("probe.crystal"),
            CueRoute {
                preset_idx: preset_index(PRESET_CRYSTAL_PING).unwrap_or(0),
                bus: AudioBus::Ui,
                priority: AudioPriority::Normal,
            },
        ),
    ];

    let hub = AudioHub::new(
        Arc::new(NativeAudioBackend::new()),
        cues,
        AudioPolicyConfig::default(),
    )
    .expect("initialize audio hub");

    let telemetry = hub.telemetry();
    println!(
        "backend={} spec={:?} running={} muted={}",
        telemetry.backend_name, telemetry.stream_spec, telemetry.running, telemetry.suspended_muted
    );
    let triggered = hub.play_cue("probe.news");
    println!("play_cue(probe.news)={triggered}");
}

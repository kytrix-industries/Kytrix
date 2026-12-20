use std::sync::Arc;

use audio::{
    catalog::{BUILTIN_PRESETS, DEFAULT_PRESET, preset_index},
    hub::AudioHub,
    types::{AudioPolicyConfig, AudioPriority, CueRoute, SoundCueId},
};
use platform_audio::native::NativeAudioBackend;

fn main() {
    let second_preset = BUILTIN_PRESETS.get(1).unwrap_or(&BUILTIN_PRESETS[0]).id;
    let cues = vec![
        (
            SoundCueId::new("probe.default"),
            CueRoute {
                preset_idx: preset_index(DEFAULT_PRESET).unwrap_or(0),
                priority: AudioPriority::High,
            },
        ),
        (
            SoundCueId::new("probe.secondary"),
            CueRoute {
                preset_idx: preset_index(second_preset).unwrap_or(0),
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
    let triggered = hub.play_cue("probe.default");
    println!("play_cue(probe.default)={triggered}");
}

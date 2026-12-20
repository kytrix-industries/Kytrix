use std::sync::Arc;

use audio::{
    catalog::{PRESET_CRYSTAL_PING, PRESET_NEWS_CHIME, preset_index},
    hub::AudioHub,
    types::{AudioBus, AudioPolicyConfig, AudioPriority, CueRoute, SoundCueId},
};
use i18n::{locale::Locale, translate::Translate};
use platform_audio::api::{MemoryAudioBackend, NullAudioBackend};
use ui::{
    headless::{HeadlessApp, HeadlessBackend},
    kit::icon::IconName,
    runtime::types::Dispatcher,
    theme::{ThemeConfig, ThemeSignal},
};
use widget::{
    descriptor::{SoundCueDescriptor, WidgetCategory, WidgetDescriptor},
    identity::WidgetId,
    persistence::WidgetConfigSchemaVersion,
    services::WidgetHost,
};

const TEST_CUE_ALERT: SoundCueId = SoundCueId::new("test.alert");
const TEST_CUE_PING: SoundCueId = SoundCueId::new("test.ping");

const TEST_SOUND_CUES: &[SoundCueDescriptor] = &[
    SoundCueDescriptor {
        cue_id: TEST_CUE_ALERT,
        label_key: "audio.cue.test_alert",
        default_preset: PRESET_NEWS_CHIME,
        bus: AudioBus::Alerts,
        priority: AudioPriority::High,
    },
    SoundCueDescriptor {
        cue_id: TEST_CUE_PING,
        label_key: "audio.cue.test_ping",
        default_preset: PRESET_CRYSTAL_PING,
        bus: AudioBus::Ui,
        priority: AudioPriority::Normal,
    },
];

#[test]
fn widget_descriptor_sound_cues_defaults_to_empty_and_preserves_metadata() {
    let default_desc = WidgetDescriptor::new(
        WidgetId::new_static("test.default_audio"),
        "widget.names.news",
        WidgetCategory::Intelligence,
        IconName::Bell,
        WidgetConfigSchemaVersion::V1,
    );
    assert!(default_desc.sound_cues.is_empty());

    let configured_desc = default_desc.with_sound_cues(TEST_SOUND_CUES);
    assert_eq!(configured_desc.sound_cues, TEST_SOUND_CUES);
    assert_eq!(configured_desc.sound_cues.len(), 2);
    assert_eq!(configured_desc.sound_cues[0].cue_id, TEST_CUE_ALERT);
    assert_eq!(
        configured_desc.sound_cues[0].label_key,
        "audio.cue.test_alert"
    );
    assert_eq!(
        configured_desc.sound_cues[0].default_preset,
        PRESET_NEWS_CHIME
    );
    assert_eq!(configured_desc.sound_cues[0].bus, AudioBus::Alerts);
    assert_eq!(configured_desc.sound_cues[0].priority, AudioPriority::High);
    assert_eq!(configured_desc.sound_cues[1].cue_id, TEST_CUE_PING);
    assert_eq!(configured_desc.sound_cues[1].bus, AudioBus::Ui);
    assert_eq!(
        configured_desc.sound_cues[1].priority,
        AudioPriority::Normal
    );
}

#[test]
fn widget_host_audio_returns_inserted_hub() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let theme = ThemeSignal::new(headless.reactive_mut(), ThemeConfig::default());
    let translate = Translate::new(i18n_locales::catalog::embedded(), Locale::En);
    let host = WidgetHost::new(
        headless.reactive_mut(),
        rt.handle().clone(),
        Dispatcher::new(),
        theme,
        translate,
    );

    assert!(host.audio().is_none());

    let null_hub = Arc::new(
        AudioHub::new(
            Arc::new(NullAudioBackend),
            Vec::new(),
            AudioPolicyConfig::default(),
        )
        .expect("null audio hub"),
    );
    host.services.insert(Arc::clone(&null_hub));
    let got_null = host.audio().expect("audio hub should be present");
    assert!(Arc::ptr_eq(&got_null, &null_hub));
    assert_eq!(got_null.telemetry().backend_name, "null");

    let mem_backend = Arc::new(MemoryAudioBackend::new());
    let cue_route = CueRoute {
        preset_idx: preset_index(PRESET_NEWS_CHIME).expect("preset idx"),
        bus: AudioBus::Alerts,
        priority: AudioPriority::High,
    };
    let mem_hub = Arc::new(
        AudioHub::new(
            mem_backend,
            vec![(TEST_CUE_ALERT, cue_route)],
            AudioPolicyConfig::default(),
        )
        .expect("memory audio hub")
        .with_cue_recording(),
    );
    host.services.insert(Arc::clone(&mem_hub));
    let got_mem = host.audio().expect("memory audio hub should be present");
    assert!(Arc::ptr_eq(&got_mem, &mem_hub));
    assert_eq!(got_mem.telemetry().backend_name, "memory");
    assert!(got_mem.play_cue(TEST_CUE_ALERT.as_str()));
    assert_eq!(got_mem.count_cue(TEST_CUE_ALERT.as_str()), 1);
}

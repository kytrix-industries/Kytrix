use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use audio::{
    catalog::{
        BUILTIN_PRESETS, DEFAULT_PRESET, decode_master_bank, prepare_bank_for_rate, preset_index,
    },
    hub::AudioHub,
    mixer::{RtMixer, SharedGains},
    types::{AudioPolicyConfig, AudioPriority, CueRoute, PlayRequest, SoundCueId},
};
use crossbeam_queue::ArrayQueue;
use platform_audio::api::{MemoryAudioBackend, RenderStatus};

struct CountingAlloc;

static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);
static DEALLOCATIONS: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        DEALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

#[test]
fn hot_paths_perform_zero_heap_allocations_or_deallocations() {
    let backend = Arc::new(MemoryAudioBackend::new());
    let controller = backend.controller();
    let default_idx = preset_index(DEFAULT_PRESET).unwrap();
    let cues = vec![
        (
            SoundCueId::new("news.alert"),
            CueRoute {
                preset_idx: default_idx,
                priority: AudioPriority::High,
            },
        ),
        (
            SoundCueId::new("widget.prediction_market.cue.whale_trade"),
            CueRoute {
                preset_idx: default_idx,
                priority: AudioPriority::Critical,
            },
        ),
        (
            SoundCueId::new("audio.cue.wallet_in_whale"),
            CueRoute {
                preset_idx: default_idx,
                priority: AudioPriority::High,
            },
        ),
    ];

    let hub = AudioHub::new(backend, cues, AudioPolicyConfig::default()).unwrap();

    assert!(hub.play_cue("news.alert"));
    assert!(hub.play_cue("widget.prediction_market.cue.whale_trade"));
    assert!(hub.play_preset(DEFAULT_PRESET, AudioPriority::Normal));
    let _ = controller.pump_frames(128);
    std::thread::sleep(std::time::Duration::from_millis(25));

    let allocs_before_hub = ALLOCATIONS.load(Ordering::SeqCst);
    let deallocs_before_hub = DEALLOCATIONS.load(Ordering::SeqCst);

    for _ in 0..32 {
        assert!(hub.play_cue("news.alert"));
        assert!(hub.play_cue("widget.prediction_market.cue.whale_trade"));
        assert!(hub.play_preset(DEFAULT_PRESET, AudioPriority::Normal));
    }
    assert!(!hub.play_cue("missing.cue"));

    let allocs_after_hub = ALLOCATIONS.load(Ordering::SeqCst);
    let deallocs_after_hub = DEALLOCATIONS.load(Ordering::SeqCst);

    assert_eq!(
        allocs_after_hub - allocs_before_hub,
        0,
        "play_cue and play_preset must perform zero heap allocations"
    );
    assert_eq!(
        deallocs_after_hub - deallocs_before_hub,
        0,
        "play_cue and play_preset must perform zero heap deallocations"
    );

    drop(hub);

    let master = decode_master_bank().unwrap();
    let allocs_before_48k = ALLOCATIONS.load(Ordering::SeqCst);
    let bank_48k = prepare_bank_for_rate(&master, 48_000);
    let allocs_after_48k = ALLOCATIONS.load(Ordering::SeqCst);
    assert_eq!(
        allocs_after_48k - allocs_before_48k,
        0,
        "prepare_bank_for_rate(48_000) must perform zero heap allocations"
    );
    for i in 0..master.len() {
        assert!(std::ptr::eq(
            master.clip(i).unwrap().samples.as_ptr(),
            bank_48k.clip(i as u16).unwrap().as_ptr()
        ));
    }
    let bank_44k = prepare_bank_for_rate(&master, 44_100);
    let bank_96k = prepare_bank_for_rate(&master, 96_000);
    let bank_32k = prepare_bank_for_rate(&master, 32_000);
    let bank_24k = prepare_bank_for_rate(&master, 24_000);
    let bank_22k = prepare_bank_for_rate(&master, 22_050);
    let bank_16k = prepare_bank_for_rate(&master, 16_000);
    assert!(!BUILTIN_PRESETS.is_empty());

    let cmd_rx = Arc::new(ArrayQueue::new(64));
    let bank_rx = Arc::new(ArrayQueue::new(8));
    let reclaim_tx = Arc::new(ArrayQueue::new(1));
    let shared_gains = Arc::new(SharedGains::new(1.0, 1.0, false));
    let active_metric = Arc::new(AtomicUsize::new(0));
    let mut mixer = RtMixer::new(
        bank_48k,
        Arc::clone(&cmd_rx),
        Arc::clone(&bank_rx),
        Arc::clone(&reclaim_tx),
        Arc::clone(&shared_gains),
        active_metric,
    );

    let mut out = [0.0f32; 256];
    assert_eq!(
        mixer.render_interleaved(&mut out, 48_000),
        RenderStatus::Silent
    );
    assert!(
        cmd_rx
            .push(PlayRequest {
                stop_generation: shared_gains.stop_generation(),
                gain: 1.0,
                preset_idx: default_idx,
                priority: AudioPriority::High,
            })
            .is_ok()
    );
    assert_eq!(
        mixer.render_interleaved(&mut out, 48_000),
        RenderStatus::Active
    );
    shared_gains.trigger_stop_all();
    assert_eq!(
        mixer.render_interleaved(&mut out, 48_000),
        RenderStatus::Silent
    );

    let allocs_before_rt = ALLOCATIONS.load(Ordering::SeqCst);
    let deallocs_before_rt = DEALLOCATIONS.load(Ordering::SeqCst);

    for _ in 0..32 {
        assert_eq!(
            mixer.render_interleaved(&mut out, 48_000),
            RenderStatus::Silent
        );
    }

    let stop_gen = shared_gains.stop_generation();
    for _ in 0..8 {
        assert!(
            cmd_rx
                .push(PlayRequest {
                    stop_generation: stop_gen,
                    gain: 0.75,
                    preset_idx: default_idx,
                    priority: AudioPriority::High,
                })
                .is_ok()
        );
    }
    for _ in 0..16 {
        assert_eq!(
            mixer.render_interleaved(&mut out, 48_000),
            RenderStatus::Active
        );
    }

    shared_gains.set_gains(0.5, 0.5, false);
    let mut long_out = [0.0f32; 600];
    for _ in 0..16 {
        assert_eq!(
            mixer.render_interleaved(&mut long_out, 48_000),
            RenderStatus::Active
        );
    }

    for bank in [bank_44k, bank_96k, bank_32k, bank_24k, bank_22k, bank_16k] {
        assert!(bank_rx.push(bank).is_ok());
    }
    assert_eq!(
        mixer.render_interleaved(&mut out, 16_000),
        RenderStatus::Active
    );
    assert_eq!(reclaim_tx.len(), 1);
    assert_eq!(mixer.deferred_reclaim_count(), 4);
    assert_eq!(bank_rx.len(), 1);

    let allocs_after_rt = ALLOCATIONS.load(Ordering::SeqCst);
    let deallocs_after_rt = DEALLOCATIONS.load(Ordering::SeqCst);

    assert_eq!(
        allocs_after_rt - allocs_before_rt,
        0,
        "RtMixer::render_interleaved must perform zero heap allocations"
    );
    assert_eq!(
        deallocs_after_rt - deallocs_before_rt,
        0,
        "RtMixer::render_interleaved must perform zero heap deallocations even when bank swaps saturate reclaim"
    );

    while !reclaim_tx.is_empty() || !bank_rx.is_empty() || mixer.deferred_reclaim_count() > 0 {
        while reclaim_tx.pop().is_some() {}
        let _ = mixer.render_interleaved(&mut out, 16_000);
    }
    assert_eq!(mixer.bank_sample_rate(), 16_000);
    assert_eq!(mixer.deferred_reclaim_count(), 0);
    while reclaim_tx.pop().is_some() {}
}

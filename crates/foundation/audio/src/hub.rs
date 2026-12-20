use std::{
    collections::{BTreeMap, VecDeque},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    thread::JoinHandle,
};

use arc_swap::ArcSwap;
use crossbeam_queue::ArrayQueue;
use parking_lot::{Condvar, Mutex};
use platform_audio::api::{AudioOutputBackend, AudioOutputStream, OutputDeviceEvent, StreamSpec};
use smol_str::SmolStr;

use crate::{
    catalog::{
        MasterSoundBank, SoundBankSnapshot, decode_master_bank, prepare_bank_for_rate,
        preset_index, preset_index_by_str,
    },
    dsp::volume_percent_to_gain,
    error::AudioError,
    mixer::{RtMixer, SharedGains},
    types::{
        AudioBus, AudioPolicyConfig, AudioPriority, AudioTelemetry, CueRoute, PlayRequest,
        SoundCueId, SoundPresetId,
    },
};

const COMMAND_QUEUE_CAPACITY: usize = 256;
const BANK_QUEUE_CAPACITY: usize = 4;
const RECLAIM_QUEUE_CAPACITY: usize = 16;
const PREFERRED_PERIOD_FRAMES: u32 = 128;

#[derive(Clone, Debug, Default)]
struct CueRoutingTable {
    entries: Vec<(SmolStr, CueRoute)>,
}

impl CueRoutingTable {
    fn from_policy(
        base_cues: &BTreeMap<SmolStr, CueRoute>,
        overrides: &BTreeMap<SmolStr, SmolStr>,
    ) -> Self {
        let mut entries = Vec::with_capacity(base_cues.len());
        for (cue_id, base_route) in base_cues {
            let mut resolved = *base_route;
            if let Some(override_preset) = overrides.get(cue_id.as_str()) {
                if let Some(idx) = preset_index_by_str(override_preset.as_str()) {
                    resolved.preset_idx = idx;
                } else {
                    log::warn!(
                        "ignoring unknown audio preset override `{}` for cue `{}`",
                        override_preset,
                        cue_id
                    );
                }
            }
            entries.push((cue_id.clone(), resolved));
        }
        Self { entries }
    }

    fn get(&self, cue_id: &str) -> Option<CueRoute> {
        let idx = self
            .entries
            .binary_search_by(|(key, _)| key.as_str().cmp(cue_id))
            .ok()?;
        Some(self.entries[idx].1)
    }
}

struct PolicyState {
    base_cues: BTreeMap<SmolStr, CueRoute>,
    last_policy: AudioPolicyConfig,
}

enum ControlEvent {
    MuteChanged(bool),
    DeviceEvent(OutputDeviceEvent),
}

struct ControlQueueState {
    events: VecDeque<ControlEvent>,
    shutdown: bool,
}

struct ControlSignal {
    state: Mutex<ControlQueueState>,
    cv: Condvar,
}

impl ControlSignal {
    fn new() -> Self {
        Self {
            state: Mutex::new(ControlQueueState {
                events: VecDeque::new(),
                shutdown: false,
            }),
            cv: Condvar::new(),
        }
    }

    fn push(&self, event: ControlEvent) {
        let mut guard = self.state.lock();
        if !guard.shutdown {
            guard.events.push_back(event);
            self.cv.notify_one();
        }
    }

    fn request_shutdown(&self) {
        let mut guard = self.state.lock();
        guard.shutdown = true;
        self.cv.notify_one();
    }
}

struct HubControlContext {
    backend: Arc<dyn AudioOutputBackend>,
    master_bank: Arc<MasterSoundBank>,
    bank_48k: Arc<SoundBankSnapshot>,
    cmd_queue: Arc<ArrayQueue<PlayRequest>>,
    bank_queue: Arc<ArrayQueue<Arc<SoundBankSnapshot>>>,
    reclaim_queue: Arc<ArrayQueue<Arc<SoundBankSnapshot>>>,
    shared_gains: Arc<SharedGains>,
    active_voices: Arc<AtomicUsize>,
    running: Arc<AtomicBool>,
    hot_swap_count: Arc<AtomicU64>,
    telemetry_spec: Arc<Mutex<Option<StreamSpec>>>,
    signal: Arc<ControlSignal>,
}

pub struct AudioHub {
    backend: Arc<dyn AudioOutputBackend>,
    routing_table: Arc<ArcSwap<CueRoutingTable>>,
    policy_state: Mutex<PolicyState>,
    cmd_queue: Arc<ArrayQueue<PlayRequest>>,
    shared_gains: Arc<SharedGains>,
    active_voices: Arc<AtomicUsize>,
    dropped_commands: Arc<AtomicU64>,
    hot_swap_count: Arc<AtomicU64>,
    running: Arc<AtomicBool>,
    telemetry_spec: Arc<Mutex<Option<StreamSpec>>>,
    signal: Arc<ControlSignal>,
    control_thread: Option<JoinHandle<()>>,
    recording: Option<Arc<Mutex<Vec<SmolStr>>>>,
}

impl AudioHub {
    pub fn new(
        backend: Arc<dyn AudioOutputBackend>,
        initial_cues: Vec<(SoundCueId, CueRoute)>,
        initial_policy: AudioPolicyConfig,
    ) -> Result<Self, AudioError> {
        let master_bank = Arc::new(decode_master_bank()?);

        let mut base_cues = BTreeMap::new();
        for (cue_id, route) in initial_cues {
            base_cues.insert(SmolStr::new_static(cue_id.as_str()), route);
        }

        let routing = CueRoutingTable::from_policy(&base_cues, &initial_policy.cue_overrides);
        let routing_table = Arc::new(ArcSwap::from_pointee(routing));

        let shared_gains = Arc::new(SharedGains::new(
            volume_percent_to_gain(initial_policy.master_volume),
            volume_percent_to_gain(initial_policy.alerts_volume),
            volume_percent_to_gain(initial_policy.ui_volume),
            initial_policy.muted,
        ));
        let cmd_queue = Arc::new(ArrayQueue::new(COMMAND_QUEUE_CAPACITY));
        let bank_queue = Arc::new(ArrayQueue::new(BANK_QUEUE_CAPACITY));
        let reclaim_queue = Arc::new(ArrayQueue::new(RECLAIM_QUEUE_CAPACITY));
        let active_voices = Arc::new(AtomicUsize::new(0));
        let dropped_commands = Arc::new(AtomicU64::new(0));
        let hot_swap_count = Arc::new(AtomicU64::new(0));
        let running = Arc::new(AtomicBool::new(false));
        let signal = Arc::new(ControlSignal::new());

        let bank_48k = prepare_bank_for_rate(&master_bank, 48_000);
        let (initial_stream, initial_spec) = open_and_start_stream(
            &backend,
            &master_bank,
            &cmd_queue,
            &bank_queue,
            &reclaim_queue,
            &shared_gains,
            &active_voices,
            &signal,
            Arc::clone(&bank_48k),
            initial_policy.muted,
            &running,
        );
        let telemetry_spec = Arc::new(Mutex::new(initial_spec));

        let ctx = HubControlContext {
            backend: Arc::clone(&backend),
            master_bank,
            bank_48k,
            cmd_queue: Arc::clone(&cmd_queue),
            bank_queue,
            reclaim_queue,
            shared_gains: Arc::clone(&shared_gains),
            active_voices: Arc::clone(&active_voices),
            running: Arc::clone(&running),
            hot_swap_count: Arc::clone(&hot_swap_count),
            telemetry_spec: Arc::clone(&telemetry_spec),
            signal: Arc::clone(&signal),
        };

        let control_thread = std::thread::Builder::new()
            .name("kytrix-audio-ctrl".to_owned())
            .spawn(move || run_control_loop(ctx, initial_stream))
            .map_err(|err| {
                AudioError::InvalidFlac(format!("failed to spawn audio control thread: {err}"))
            })?;

        Ok(Self {
            backend,
            routing_table,
            policy_state: Mutex::new(PolicyState {
                base_cues,
                last_policy: initial_policy,
            }),
            cmd_queue,
            shared_gains,
            active_voices,
            dropped_commands,
            hot_swap_count,
            running,
            telemetry_spec,
            signal,
            control_thread: Some(control_thread),
            recording: None,
        })
    }

    pub fn with_cue_recording(mut self) -> Self {
        self.recording = Some(Arc::new(Mutex::new(Vec::new())));
        self
    }

    pub fn recorded_cues(&self) -> Vec<SmolStr> {
        match &self.recording {
            Some(rec) => rec.lock().clone(),
            None => Vec::new(),
        }
    }

    pub fn clear_recorded_cues(&self) {
        if let Some(rec) = &self.recording {
            rec.lock().clear();
        }
    }

    pub fn count_cue(&self, cue_id: &str) -> usize {
        match &self.recording {
            Some(rec) => rec.lock().iter().filter(|id| id.as_str() == cue_id).count(),
            None => 0,
        }
    }

    pub fn play_cue(&self, cue_id: &str) -> bool {
        if self.shared_gains.is_muted() {
            return false;
        }
        let table = self.routing_table.load();
        let Some(route) = table.get(cue_id) else {
            return false;
        };
        if let Some(rec) = &self.recording {
            rec.lock().push(SmolStr::new(cue_id));
        }
        let req = PlayRequest {
            preset_idx: route.preset_idx,
            bus: route.bus,
            priority: route.priority,
            gain: 1.0,
        };
        if self.cmd_queue.push(req).is_err() {
            self.dropped_commands.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        true
    }

    pub fn play_preset(
        &self,
        preset_id: SoundPresetId,
        bus: AudioBus,
        priority: AudioPriority,
    ) -> bool {
        if self.shared_gains.is_muted() {
            return false;
        }
        let Some(preset_idx) = preset_index(preset_id) else {
            return false;
        };
        let req = PlayRequest {
            preset_idx,
            bus,
            priority,
            gain: 1.0,
        };
        if self.cmd_queue.push(req).is_err() {
            self.dropped_commands.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        true
    }

    pub fn apply_policy(&self, policy: &AudioPolicyConfig) {
        let was_muted = self.shared_gains.is_muted();
        self.shared_gains.set_gains(
            volume_percent_to_gain(policy.master_volume),
            volume_percent_to_gain(policy.alerts_volume),
            volume_percent_to_gain(policy.ui_volume),
            policy.muted,
        );

        if !was_muted && policy.muted {
            self.shared_gains.trigger_stop_all();
            self.signal.push(ControlEvent::MuteChanged(true));
        } else if was_muted && !policy.muted {
            self.signal.push(ControlEvent::MuteChanged(false));
        }

        let mut state = self.policy_state.lock();
        state.last_policy = policy.clone();
        let next_table = CueRoutingTable::from_policy(&state.base_cues, &policy.cue_overrides);
        self.routing_table.store(Arc::new(next_table));
    }

    pub fn register_cues(&self, cues: &[(SoundCueId, CueRoute)]) {
        let mut state = self.policy_state.lock();
        for (cue_id, route) in cues {
            state
                .base_cues
                .insert(SmolStr::new_static(cue_id.as_str()), *route);
        }
        let next_table =
            CueRoutingTable::from_policy(&state.base_cues, &state.last_policy.cue_overrides);
        self.routing_table.store(Arc::new(next_table));
    }

    pub fn telemetry(&self) -> AudioTelemetry {
        AudioTelemetry {
            backend_name: self.backend.name(),
            stream_spec: *self.telemetry_spec.lock(),
            running: self.running.load(Ordering::Acquire),
            suspended_muted: self.shared_gains.is_muted(),
            dropped_commands: self.dropped_commands.load(Ordering::Relaxed),
            hot_swap_count: self.hot_swap_count.load(Ordering::Acquire),
            active_voices: self.active_voices.load(Ordering::Relaxed),
        }
    }
}

impl Drop for AudioHub {
    fn drop(&mut self) {
        self.signal.request_shutdown();
        if let Some(handle) = self.control_thread.take() {
            let _ = handle.join();
        }
    }
}

fn open_and_start_stream(
    backend: &Arc<dyn AudioOutputBackend>,
    master_bank: &Arc<MasterSoundBank>,
    cmd_queue: &Arc<ArrayQueue<PlayRequest>>,
    bank_queue: &Arc<ArrayQueue<Arc<SoundBankSnapshot>>>,
    reclaim_queue: &Arc<ArrayQueue<Arc<SoundBankSnapshot>>>,
    shared_gains: &Arc<SharedGains>,
    active_voices: &Arc<AtomicUsize>,
    signal: &Arc<ControlSignal>,
    initial_bank: Arc<SoundBankSnapshot>,
    muted: bool,
    running: &Arc<AtomicBool>,
) -> (Option<Box<dyn AudioOutputStream>>, Option<StreamSpec>) {
    while bank_queue.pop().is_some() {}
    let mut mixer = RtMixer::new(
        initial_bank,
        Arc::clone(cmd_queue),
        Arc::clone(bank_queue),
        Arc::clone(reclaim_queue),
        Arc::clone(shared_gains),
        Arc::clone(active_voices),
    );
    let signal_cb = Arc::clone(signal);
    let render_cb = Box::new(move |out: &mut [f32], spec: StreamSpec| {
        mixer.render_interleaved(out, spec.sample_rate)
    });
    let event_cb = Box::new(move |event: OutputDeviceEvent| {
        signal_cb.push(ControlEvent::DeviceEvent(event));
    });

    match backend.open_default_stream(PREFERRED_PERIOD_FRAMES, render_cb, event_cb) {
        Ok(mut stream) => {
            let spec = stream.spec();
            if spec.sample_rate != 48_000 {
                while reclaim_queue.pop().is_some() {}
                while bank_queue.pop().is_some() {}
                let resampled = prepare_bank_for_rate(master_bank, spec.sample_rate);
                let _ = bank_queue.push(resampled);
            }
            if !muted && let Err(err) = stream.start() {
                log::warn!("failed to start audio output stream: {err}");
            }
            running.store(stream.is_running(), Ordering::Release);
            (Some(stream), Some(spec))
        }
        Err(err) => {
            log::warn!("failed to open default audio output stream; running headless: {err}");
            running.store(false, Ordering::Release);
            (None, None)
        }
    }
}

fn run_control_loop(ctx: HubControlContext, mut stream: Option<Box<dyn AudioOutputStream>>) {
    let mut pending = Vec::new();
    loop {
        let should_exit = {
            let mut guard = ctx.signal.state.lock();
            while guard.events.is_empty() && !guard.shutdown {
                ctx.signal.cv.wait(&mut guard);
            }
            while let Some(ev) = guard.events.pop_front() {
                pending.push(ev);
            }
            guard.shutdown
        };

        while ctx.reclaim_queue.pop().is_some() {}

        for event in pending.drain(..) {
            match event {
                ControlEvent::MuteChanged(muted) => {
                    if let Some(active_stream) = stream.as_mut() {
                        let res = if muted {
                            active_stream.stop()
                        } else {
                            active_stream.start()
                        };
                        if let Err(err) = res {
                            log::warn!("failed to update stream mute state ({muted}): {err}");
                        }
                        ctx.running
                            .store(active_stream.is_running(), Ordering::Release);
                    }
                }
                ControlEvent::DeviceEvent(_device_event) => {
                    while ctx.reclaim_queue.pop().is_some() {}
                    if let Some(mut old_stream) = stream.take() {
                        let _ = old_stream.stop();
                    }
                    while ctx.reclaim_queue.pop().is_some() {}

                    let muted = ctx.shared_gains.is_muted();
                    let (next_stream, next_spec) = open_and_start_stream(
                        &ctx.backend,
                        &ctx.master_bank,
                        &ctx.cmd_queue,
                        &ctx.bank_queue,
                        &ctx.reclaim_queue,
                        &ctx.shared_gains,
                        &ctx.active_voices,
                        &ctx.signal,
                        Arc::clone(&ctx.bank_48k),
                        muted,
                        &ctx.running,
                    );
                    stream = next_stream;
                    *ctx.telemetry_spec.lock() = next_spec;
                    ctx.hot_swap_count.fetch_add(1, Ordering::Release);
                }
            }
        }

        if should_exit {
            break;
        }
    }

    if let Some(mut active_stream) = stream.take() {
        let _ = active_stream.stop();
    }
    while ctx.bank_queue.pop().is_some() {}
    while ctx.reclaim_queue.pop().is_some() {}
    ctx.running.store(false, Ordering::Release);
}

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    thread::JoinHandle,
    time::Instant,
};

use ahash::AHashMap;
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
        AudioPolicyConfig, AudioPriority, AudioTelemetry, CueRoute, PlayRequest, SoundCueId,
        SoundPresetId,
    },
};

const COMMAND_QUEUE_CAPACITY: usize = 256;
const BANK_QUEUE_CAPACITY: usize = 4;
const RECLAIM_QUEUE_CAPACITY: usize = 16;
const PREFERRED_PERIOD_FRAMES: u32 = 128;
const MAX_CACHED_RATE_BANKS: usize = 4;
const HEADLESS_REPROBE_INTERVAL_MS: u64 = 2_000;
const INLINE_ROUTE_CAP: usize = 32;
const DEFAULT_ROUTE: CueRoute = CueRoute {
    preset_idx: 0,
    priority: AudioPriority::Normal,
};

const _: () = assert!(RECLAIM_QUEUE_CAPACITY >= BANK_QUEUE_CAPACITY + 4);

#[derive(Clone, Debug)]
struct CueRoutingTable {
    index: Arc<AHashMap<&'static str, u32>>,
    inline_routes: [CueRoute; INLINE_ROUTE_CAP],
    extra_routes: Box<[CueRoute]>,
}

impl CueRoutingTable {
    fn build<'a>(
        index: Arc<AHashMap<&'static str, u32>>,
        base_routes: &[CueRoute],
        overrides: impl Iterator<Item = (&'a str, &'a str)>,
    ) -> Self {
        let len = base_routes.len();
        let mut inline_routes = [DEFAULT_ROUTE; INLINE_ROUTE_CAP];
        let inline_len = len.min(INLINE_ROUTE_CAP);
        inline_routes[..inline_len].copy_from_slice(&base_routes[..inline_len]);
        let mut extra_routes = if len > INLINE_ROUTE_CAP {
            base_routes[INLINE_ROUTE_CAP..].to_vec().into_boxed_slice()
        } else {
            Box::new([])
        };

        for (cue_id, override_preset) in overrides {
            if let Some(&slot) = index.get(cue_id) {
                if let Some(idx) = preset_index_by_str(override_preset) {
                    let slot = slot as usize;
                    if slot < INLINE_ROUTE_CAP {
                        inline_routes[slot].preset_idx = idx;
                    } else {
                        extra_routes[slot - INLINE_ROUTE_CAP].preset_idx = idx;
                    }
                } else {
                    log::warn!(
                        "ignoring unknown audio preset override `{}` for cue `{}`",
                        override_preset,
                        cue_id
                    );
                }
            }
        }

        Self {
            index,
            inline_routes,
            extra_routes,
        }
    }

    #[inline]
    fn get(&self, cue_id: &str) -> Option<CueRoute> {
        let slot = (*self.index.get(cue_id)?) as usize;
        if slot < INLINE_ROUTE_CAP {
            Some(self.inline_routes[slot])
        } else {
            self.extra_routes.get(slot - INLINE_ROUTE_CAP).copied()
        }
    }
}

struct PolicyState {
    cue_index: Arc<AHashMap<&'static str, u32>>,
    base_routes: Vec<CueRoute>,
    last_muted: bool,
    last_overrides: Vec<(SmolStr, SmolStr)>,
}

impl PolicyState {
    fn register_cue(&mut self, cue_id: &'static str, route: CueRoute) {
        if let Some(&slot) = self.cue_index.get(cue_id) {
            self.base_routes[slot as usize] = route;
        } else {
            let slot = self.base_routes.len() as u32;
            self.base_routes.push(route);
            Arc::make_mut(&mut self.cue_index).insert(cue_id, slot);
        }
    }
}

#[repr(align(64))]
struct HubControlCounters {
    dropped_commands: AtomicU64,
    hot_swap_count: AtomicU64,
    running: AtomicBool,
    has_stream: AtomicBool,
    last_reprobe_ms: AtomicU64,
}

impl HubControlCounters {
    fn new() -> Self {
        Self {
            dropped_commands: AtomicU64::new(0),
            hot_swap_count: AtomicU64::new(0),
            running: AtomicBool::new(false),
            has_stream: AtomicBool::new(false),
            last_reprobe_ms: AtomicU64::new(0),
        }
    }
}

struct ControlQueueState {
    mute_dirty: bool,
    device_dirty: bool,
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
                mute_dirty: false,
                device_dirty: false,
                shutdown: false,
            }),
            cv: Condvar::new(),
        }
    }

    fn mark_mute_dirty(&self) {
        let mut guard = self.state.lock();
        if !guard.shutdown {
            guard.mute_dirty = true;
            self.cv.notify_one();
        }
    }

    fn mark_device_dirty(&self) {
        let mut guard = self.state.lock();
        if !guard.shutdown {
            guard.device_dirty = true;
            self.cv.notify_one();
        }
    }

    fn request_shutdown(&self) {
        let mut guard = self.state.lock();
        guard.shutdown = true;
        self.cv.notify_one();
    }
}

struct RateBankCache {
    entries: Vec<(u32, Arc<SoundBankSnapshot>)>,
}

impl RateBankCache {
    fn new(bank_48k: Arc<SoundBankSnapshot>) -> Self {
        Self {
            entries: vec![(48_000, bank_48k)],
        }
    }

    fn get_or_prepare(&mut self, master: &MasterSoundBank, rate: u32) -> Arc<SoundBankSnapshot> {
        let eff_rate = if rate == 0 { 48_000 } else { rate };
        if let Some(pos) = self.entries.iter().position(|(r, _)| *r == eff_rate) {
            let entry = self.entries.remove(pos);
            let snap = Arc::clone(&entry.1);
            self.entries.push(entry);
            return snap;
        }
        let prepared = prepare_bank_for_rate(master, eff_rate);
        if self.entries.len() >= MAX_CACHED_RATE_BANKS {
            if let Some(evict_pos) = self.entries.iter().position(|(r, _)| *r != 48_000) {
                self.entries.remove(evict_pos);
            } else {
                self.entries.remove(0);
            }
        }
        self.entries.push((eff_rate, Arc::clone(&prepared)));
        prepared
    }
}

struct HubControlContext {
    backend: Arc<dyn AudioOutputBackend>,
    master_bank: Arc<MasterSoundBank>,
    rate_cache: RateBankCache,
    cmd_queue: Arc<ArrayQueue<PlayRequest>>,
    bank_queue: Arc<ArrayQueue<Arc<SoundBankSnapshot>>>,
    reclaim_queue: Arc<ArrayQueue<Arc<SoundBankSnapshot>>>,
    shared_gains: Arc<SharedGains>,
    active_voices: Arc<AtomicUsize>,
    counters: Arc<HubControlCounters>,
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
    counters: Arc<HubControlCounters>,
    telemetry_spec: Arc<Mutex<Option<StreamSpec>>>,
    signal: Arc<ControlSignal>,
    created_at: Instant,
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

        let mut policy_state = PolicyState {
            cue_index: Arc::new(AHashMap::with_capacity(initial_cues.len())),
            base_routes: Vec::with_capacity(initial_cues.len()),
            last_muted: initial_policy.muted,
            last_overrides: initial_policy
                .cue_overrides
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        };
        for (cue_id, route) in initial_cues {
            policy_state.register_cue(cue_id.as_str(), route);
        }

        let routing = CueRoutingTable::build(
            Arc::clone(&policy_state.cue_index),
            &policy_state.base_routes,
            initial_policy
                .cue_overrides
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str())),
        );
        let routing_table = Arc::new(ArcSwap::from_pointee(routing));

        let shared_gains = Arc::new(SharedGains::new(
            volume_percent_to_gain(initial_policy.master_volume),
            volume_percent_to_gain(initial_policy.alerts_volume),
            initial_policy.muted,
        ));
        let cmd_queue = Arc::new(ArrayQueue::new(COMMAND_QUEUE_CAPACITY));
        let bank_queue = Arc::new(ArrayQueue::new(BANK_QUEUE_CAPACITY));
        let reclaim_queue = Arc::new(ArrayQueue::new(RECLAIM_QUEUE_CAPACITY));
        let active_voices = Arc::new(AtomicUsize::new(0));
        let counters = Arc::new(HubControlCounters::new());
        let signal = Arc::new(ControlSignal::new());

        let bank_48k = prepare_bank_for_rate(&master_bank, 48_000);
        let mut rate_cache = RateBankCache::new(bank_48k);
        let (initial_stream, initial_spec) = open_and_start_stream(
            &backend,
            &master_bank,
            &mut rate_cache,
            &cmd_queue,
            &bank_queue,
            &reclaim_queue,
            &shared_gains,
            &active_voices,
            &signal,
            initial_policy.muted,
            &counters,
        );
        let telemetry_spec = Arc::new(Mutex::new(initial_spec));

        let ctx = HubControlContext {
            backend: Arc::clone(&backend),
            master_bank,
            rate_cache,
            cmd_queue: Arc::clone(&cmd_queue),
            bank_queue,
            reclaim_queue,
            shared_gains: Arc::clone(&shared_gains),
            active_voices: Arc::clone(&active_voices),
            counters: Arc::clone(&counters),
            telemetry_spec: Arc::clone(&telemetry_spec),
            signal: Arc::clone(&signal),
        };

        let control_thread = std::thread::Builder::new()
            .name("kytrix-audio-ctrl".to_owned())
            .spawn(move || run_control_loop(ctx, initial_stream))
            .map_err(|err| AudioError::ControlThreadSpawn(err.to_string()))?;

        Ok(Self {
            backend,
            routing_table,
            policy_state: Mutex::new(policy_state),
            cmd_queue,
            shared_gains,
            active_voices,
            counters,
            telemetry_spec,
            signal,
            created_at: Instant::now(),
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

    #[inline]
    fn maybe_reprobe_headless(&self) {
        if !self.counters.has_stream.load(Ordering::Relaxed) {
            self.reprobe_headless_slow();
        }
    }

    #[cold]
    #[inline(never)]
    fn reprobe_headless_slow(&self) {
        let now_ms = (self.created_at.elapsed().as_millis() as u64).saturating_add(1);
        let prev_ms = self.counters.last_reprobe_ms.load(Ordering::Relaxed);
        if (prev_ms == 0 || now_ms.saturating_sub(prev_ms) >= HEADLESS_REPROBE_INTERVAL_MS)
            && self
                .counters
                .last_reprobe_ms
                .compare_exchange(prev_ms, now_ms, Ordering::AcqRel, Ordering::Relaxed)
                .is_ok()
        {
            self.signal.mark_device_dirty();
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
        self.maybe_reprobe_headless();
        let req = PlayRequest {
            stop_generation: self.shared_gains.stop_generation(),
            gain: 1.0,
            preset_idx: route.preset_idx,
            priority: route.priority,
        };
        if self.cmd_queue.push(req).is_err() {
            self.counters
                .dropped_commands
                .fetch_add(1, Ordering::Relaxed);
            return false;
        }
        true
    }

    pub fn play_preset(&self, preset_id: SoundPresetId, priority: AudioPriority) -> bool {
        if self.shared_gains.is_muted() {
            return false;
        }
        let Some(preset_idx) = preset_index(preset_id) else {
            return false;
        };
        self.maybe_reprobe_headless();
        let req = PlayRequest {
            stop_generation: self.shared_gains.stop_generation(),
            gain: 1.0,
            preset_idx,
            priority,
        };
        if self.cmd_queue.push(req).is_err() {
            self.counters
                .dropped_commands
                .fetch_add(1, Ordering::Relaxed);
            return false;
        }
        true
    }

    pub fn apply_policy(&self, policy: &AudioPolicyConfig) {
        let mut state = self.policy_state.lock();
        let was_muted = state.last_muted;
        let overrides_changed = state.last_overrides.len() != policy.cue_overrides.len()
            || state
                .last_overrides
                .iter()
                .zip(policy.cue_overrides.iter())
                .any(|((lk, lv), (pk, pv))| lk != pk || lv != pv);
        self.shared_gains.set_gains(
            volume_percent_to_gain(policy.master_volume),
            volume_percent_to_gain(policy.alerts_volume),
            policy.muted,
        );

        if !was_muted && policy.muted {
            self.shared_gains.trigger_stop_all();
            self.signal.mark_mute_dirty();
        } else if was_muted && !policy.muted {
            self.signal.mark_mute_dirty();
        }
        state.last_muted = policy.muted;

        if overrides_changed {
            let next_table = CueRoutingTable::build(
                Arc::clone(&state.cue_index),
                &state.base_routes,
                policy
                    .cue_overrides
                    .iter()
                    .map(|(k, v)| (k.as_str(), v.as_str())),
            );
            self.routing_table.store(Arc::new(next_table));
            state.last_overrides.clear();
            for (k, v) in &policy.cue_overrides {
                state.last_overrides.push((k.clone(), v.clone()));
            }
        }
    }

    pub fn register_cues(&self, cues: &[(SoundCueId, CueRoute)]) {
        let mut state = self.policy_state.lock();
        for (cue_id, route) in cues {
            state.register_cue(cue_id.as_str(), *route);
        }
        let next_table = CueRoutingTable::build(
            Arc::clone(&state.cue_index),
            &state.base_routes,
            state
                .last_overrides
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str())),
        );
        self.routing_table.store(Arc::new(next_table));
    }

    pub fn telemetry(&self) -> AudioTelemetry {
        AudioTelemetry {
            backend_name: self.backend.name(),
            stream_spec: *self.telemetry_spec.lock(),
            running: self.counters.running.load(Ordering::Acquire),
            suspended_muted: self.shared_gains.is_muted(),
            dropped_commands: self.counters.dropped_commands.load(Ordering::Relaxed),
            hot_swap_count: self.counters.hot_swap_count.load(Ordering::Acquire),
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
    rate_cache: &mut RateBankCache,
    cmd_queue: &Arc<ArrayQueue<PlayRequest>>,
    bank_queue: &Arc<ArrayQueue<Arc<SoundBankSnapshot>>>,
    reclaim_queue: &Arc<ArrayQueue<Arc<SoundBankSnapshot>>>,
    shared_gains: &Arc<SharedGains>,
    active_voices: &Arc<AtomicUsize>,
    signal: &Arc<ControlSignal>,
    muted: bool,
    counters: &Arc<HubControlCounters>,
) -> (Option<Box<dyn AudioOutputStream>>, Option<StreamSpec>) {
    while reclaim_queue.pop().is_some() {}
    while bank_queue.pop().is_some() {}
    let initial_bank = rate_cache.get_or_prepare(master_bank, 48_000);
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
    let event_cb = Box::new(move |_event: OutputDeviceEvent| {
        signal_cb.mark_device_dirty();
    });

    match backend.open_default_stream(PREFERRED_PERIOD_FRAMES, render_cb, event_cb) {
        Ok(mut stream) => {
            let spec = stream.spec();
            if spec.sample_rate != 48_000 {
                while reclaim_queue.pop().is_some() {}
                while bank_queue.pop().is_some() {}
                let resampled = rate_cache.get_or_prepare(master_bank, spec.sample_rate);
                let _ = bank_queue.push(resampled);
            }
            if !muted && let Err(err) = stream.start() {
                log::warn!("failed to start audio output stream: {err}");
            }
            counters.has_stream.store(true, Ordering::Release);
            counters
                .running
                .store(stream.is_running(), Ordering::Release);
            (Some(stream), Some(spec))
        }
        Err(err) => {
            log::warn!("failed to open default audio output stream; running headless: {err}");
            counters.has_stream.store(false, Ordering::Release);
            counters.running.store(false, Ordering::Release);
            (None, None)
        }
    }
}

fn run_control_loop(mut ctx: HubControlContext, mut stream: Option<Box<dyn AudioOutputStream>>) {
    loop {
        let (device_dirty, mute_dirty, should_exit) = {
            let mut guard = ctx.signal.state.lock();
            while !guard.device_dirty && !guard.mute_dirty && !guard.shutdown {
                ctx.signal.cv.wait(&mut guard);
            }
            let d = std::mem::take(&mut guard.device_dirty);
            let m = std::mem::take(&mut guard.mute_dirty);
            (d, m, guard.shutdown)
        };

        while ctx.reclaim_queue.pop().is_some() {}

        if device_dirty {
            if let Some(mut old_stream) = stream.take() {
                let _ = old_stream.stop();
            }
            ctx.active_voices.store(0, Ordering::Relaxed);
            while ctx.reclaim_queue.pop().is_some() {}

            let muted = ctx.shared_gains.is_muted();
            let (next_stream, next_spec) = open_and_start_stream(
                &ctx.backend,
                &ctx.master_bank,
                &mut ctx.rate_cache,
                &ctx.cmd_queue,
                &ctx.bank_queue,
                &ctx.reclaim_queue,
                &ctx.shared_gains,
                &ctx.active_voices,
                &ctx.signal,
                muted,
                &ctx.counters,
            );
            stream = next_stream;
            *ctx.telemetry_spec.lock() = next_spec;
            ctx.counters.hot_swap_count.fetch_add(1, Ordering::Release);
        } else if mute_dirty && let Some(active_stream) = stream.as_mut() {
            let muted = ctx.shared_gains.is_muted();
            let res = if muted {
                active_stream.stop()
            } else {
                active_stream.start()
            };
            if let Err(err) = res {
                log::warn!("failed to update stream mute state ({muted}): {err}");
            }
            ctx.counters
                .running
                .store(active_stream.is_running(), Ordering::Release);
        }

        if should_exit {
            break;
        }
    }

    if let Some(mut active_stream) = stream.take() {
        let _ = active_stream.stop();
    }
    ctx.active_voices.store(0, Ordering::Relaxed);
    while ctx.bank_queue.pop().is_some() {}
    while ctx.reclaim_queue.pop().is_some() {}
    ctx.counters.has_stream.store(false, Ordering::Release);
    ctx.counters.running.store(false, Ordering::Release);
}

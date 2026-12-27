use std::{
    fmt, io,
    path::{Path, PathBuf},
    sync::Arc,
    thread::{self, JoinHandle},
};

use arc_swap::{ArcSwap, Guard};
use parking_lot::{Condvar, Mutex};
use smol_str::SmolStr;
use tokio::sync::watch;

use crate::{
    error::ConfigError,
    schema::{AppConfig, AudioSettings, NetworkSettings, VenueSettings},
    secret::SecretStore,
    storage::{RecoveryInfo, load_or_recover_validated, save_atomic},
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkSnapshot {
    pub settings: NetworkSettings,
    pub generation: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VenuesSnapshot {
    pub settings: VenueSettings,
    pub generation: u64,
    pub longbridge_credentials_generation: u64,
    pub kalshi_credentials_generation: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PinnedMarketsSnapshot {
    pub mics: Arc<[SmolStr]>,
    pub generation: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AudioSnapshot {
    pub settings: AudioSettings,
    pub generation: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PersistError {
    pub seq: u64,
    pub message: SmolStr,
}

struct PersistState {
    pending: Option<(u64, Arc<AppConfig>)>,
    enqueued_seq: u64,
    completed_seq: u64,
    last_error: Option<SmolStr>,
    shutdown: bool,
    worker_exited: bool,
}

struct PersistShared {
    path: PathBuf,
    state: Mutex<PersistState>,
    cv_work: Condvar,
    cv_done: Condvar,
    error_tx: watch::Sender<Option<PersistError>>,
}

struct WorkerExitGuard {
    shared: Arc<PersistShared>,
}

impl Drop for WorkerExitGuard {
    fn drop(&mut self) {
        let mut state = self.shared.state.lock();
        state.worker_exited = true;
        self.shared.cv_done.notify_all();
    }
}

struct PersistWriter {
    shared: Arc<PersistShared>,
    handle: Mutex<Option<JoinHandle<()>>>,
}

impl PersistWriter {
    fn spawn(path: PathBuf) -> Result<Self, ConfigError> {
        let (error_tx, _) = watch::channel(None);
        let shared = Arc::new(PersistShared {
            path: path.clone(),
            state: Mutex::new(PersistState {
                pending: None,
                enqueued_seq: 0,
                completed_seq: 0,
                last_error: None,
                shutdown: false,
                worker_exited: false,
            }),
            cv_work: Condvar::new(),
            cv_done: Condvar::new(),
            error_tx,
        });
        let worker_shared = Arc::clone(&shared);
        let handle = thread::Builder::new()
            .name("kytrix-config-writer".to_owned())
            .spawn(move || run_persist_worker(worker_shared))
            .map_err(|source| ConfigError::Io { path, source })?;
        Ok(Self {
            shared,
            handle: Mutex::new(Some(handle)),
        })
    }

    fn enqueue(&self, snapshot: Arc<AppConfig>) {
        let mut state = self.shared.state.lock();
        state.enqueued_seq += 1;
        let seq = state.enqueued_seq;
        state.pending = Some((seq, snapshot));
        self.shared.cv_work.notify_one();
    }

    fn flush(&self) -> Result<(), ConfigError> {
        let mut state = self.shared.state.lock();
        let target = state.enqueued_seq;
        while state.completed_seq < target && !state.worker_exited {
            self.shared.cv_done.wait(&mut state);
        }
        if state.completed_seq < target {
            return Err(ConfigError::Io {
                path: self.shared.path.clone(),
                source: io::Error::other("config persist worker exited unexpectedly"),
            });
        }
        match &state.last_error {
            Some(msg) => Err(ConfigError::Io {
                path: self.shared.path.clone(),
                source: io::Error::other(msg.as_str()),
            }),
            None => Ok(()),
        }
    }
}

impl Drop for PersistWriter {
    fn drop(&mut self) {
        {
            let mut state = self.shared.state.lock();
            state.shutdown = true;
            self.shared.cv_work.notify_one();
        }
        if let Some(handle) = self.handle.lock().take() {
            let _ = handle.join();
        }
    }
}

fn run_persist_worker(shared: Arc<PersistShared>) {
    let _exit_guard = WorkerExitGuard {
        shared: Arc::clone(&shared),
    };
    loop {
        let item = {
            let mut state = shared.state.lock();
            while state.pending.is_none() && !state.shutdown {
                shared.cv_work.wait(&mut state);
            }
            match state.pending.take() {
                Some(entry) => entry,
                None => break,
            }
        };

        let (seq, snapshot) = item;
        let result = save_atomic(&shared.path, snapshot.as_ref());
        let formatted_err = match result {
            Ok(()) => {
                if shared.error_tx.borrow().is_some() {
                    let _ = shared.error_tx.send(None);
                }
                None
            }
            Err(err) => {
                log::error!(
                    "failed to persist config at {}: {err}",
                    shared.path.display()
                );
                let message = SmolStr::new(err.to_string());
                let _ = shared.error_tx.send(Some(PersistError {
                    seq,
                    message: message.clone(),
                }));
                Some(message)
            }
        };

        let mut state = shared.state.lock();
        state.completed_seq = seq;
        state.last_error = formatted_err;
        shared.cv_done.notify_all();
    }
}

struct HubWriteState {
    network_generation: u64,
    venues_generation: u64,
    longbridge_credentials_generation: u64,
    kalshi_credentials_generation: u64,
    pinned_markets_generation: u64,
    audio_generation: u64,
}

pub struct ConfigHub {
    path: PathBuf,
    current: ArcSwap<AppConfig>,
    write_state: Mutex<HubWriteState>,
    writer: PersistWriter,
    config_tx: watch::Sender<Arc<AppConfig>>,
    network_tx: watch::Sender<Arc<NetworkSnapshot>>,
    venues_tx: watch::Sender<Arc<VenuesSnapshot>>,
    pinned_markets_tx: watch::Sender<Arc<PinnedMarketsSnapshot>>,
    audio_tx: watch::Sender<Arc<AudioSnapshot>>,
    secrets: Arc<dyn SecretStore>,
}

impl ConfigHub {
    pub fn open_at(
        path: PathBuf,
        secrets: Arc<dyn SecretStore>,
    ) -> Result<(Self, Option<RecoveryInfo>), ConfigError> {
        let (config, recovery) =
            load_or_recover_validated::<AppConfig, _>(&path, |cfg| cfg.validate())?;
        let writer = PersistWriter::spawn(path.clone())?;

        let shared = Arc::new(config);
        let initial_network = Arc::new(NetworkSnapshot {
            settings: shared.network.clone(),
            generation: 1,
        });
        let initial_venues = Arc::new(VenuesSnapshot {
            settings: shared.venues.clone(),
            generation: 1,
            longbridge_credentials_generation: 1,
            kalshi_credentials_generation: 1,
        });
        let initial_pinned_markets = Arc::new(PinnedMarketsSnapshot {
            mics: Arc::from(shared.pinned_markets.as_slice()),
            generation: 1,
        });
        let initial_audio = Arc::new(AudioSnapshot {
            settings: shared.audio.clone(),
            generation: 1,
        });

        let (config_tx, _) = watch::channel(Arc::clone(&shared));
        let (network_tx, _) = watch::channel(initial_network);
        let (venues_tx, _) = watch::channel(initial_venues);
        let (pinned_markets_tx, _) = watch::channel(initial_pinned_markets);
        let (audio_tx, _) = watch::channel(initial_audio);

        let hub = Self {
            path,
            current: ArcSwap::from(shared),
            write_state: Mutex::new(HubWriteState {
                network_generation: 1,
                venues_generation: 1,
                longbridge_credentials_generation: 1,
                kalshi_credentials_generation: 1,
                pinned_markets_generation: 1,
                audio_generation: 1,
            }),
            writer,
            config_tx,
            network_tx,
            venues_tx,
            pinned_markets_tx,
            audio_tx,
            secrets,
        };
        Ok((hub, recovery))
    }

    #[inline]
    pub fn load(&self) -> Guard<Arc<AppConfig>> {
        self.current.load()
    }

    #[inline]
    pub fn current(&self) -> Arc<AppConfig> {
        self.current.load_full()
    }

    pub fn update(
        &self,
        mutate: impl FnOnce(&mut AppConfig) -> Result<(), ConfigError>,
    ) -> Result<Arc<AppConfig>, ConfigError> {
        let mut once = Some(mutate);
        self.update_dyn(&mut |cfg| (once.take().expect("update closure invoked once"))(cfg))
    }

    fn update_dyn(
        &self,
        mutate: &mut dyn FnMut(&mut AppConfig) -> Result<(), ConfigError>,
    ) -> Result<Arc<AppConfig>, ConfigError> {
        let mut state = self.write_state.lock();
        let previous = self.current.load_full();
        let mut candidate = (*previous).clone();
        mutate(&mut candidate)?;
        candidate.validate()?;
        if candidate == *previous {
            return Ok(previous);
        }

        let network_changed = candidate.network != previous.network;
        let venues_changed = candidate.venues != previous.venues;
        let pinned_markets_changed = candidate.pinned_markets != previous.pinned_markets;
        let audio_changed = candidate.audio != previous.audio;
        let next = Arc::new(candidate);
        self.writer.enqueue(Arc::clone(&next));
        self.current.store(Arc::clone(&next));
        let _ = self.config_tx.send(Arc::clone(&next));

        if network_changed {
            state.network_generation += 1;
            let snapshot = Arc::new(NetworkSnapshot {
                settings: next.network.clone(),
                generation: state.network_generation,
            });
            let _ = self.network_tx.send(snapshot);
        }

        if venues_changed {
            state.venues_generation += 1;
            if next.venues.longbridge_has_credentials != previous.venues.longbridge_has_credentials
            {
                state.longbridge_credentials_generation += 1;
            }
            if next.venues.kalshi_has_credentials != previous.venues.kalshi_has_credentials {
                state.kalshi_credentials_generation += 1;
            }
            let snapshot = Arc::new(VenuesSnapshot {
                settings: next.venues.clone(),
                generation: state.venues_generation,
                longbridge_credentials_generation: state.longbridge_credentials_generation,
                kalshi_credentials_generation: state.kalshi_credentials_generation,
            });
            let _ = self.venues_tx.send(snapshot);
        }

        if pinned_markets_changed {
            state.pinned_markets_generation += 1;
            let snapshot = Arc::new(PinnedMarketsSnapshot {
                mics: Arc::from(next.pinned_markets.as_slice()),
                generation: state.pinned_markets_generation,
            });
            let _ = self.pinned_markets_tx.send(snapshot);
        }

        if audio_changed {
            state.audio_generation += 1;
            let snapshot = Arc::new(AudioSnapshot {
                settings: next.audio.clone(),
                generation: state.audio_generation,
            });
            let _ = self.audio_tx.send(snapshot);
        }

        Ok(next)
    }

    pub fn bump_longbridge_credentials(&self) -> u64 {
        let mut state = self.write_state.lock();
        state.venues_generation += 1;
        state.longbridge_credentials_generation += 1;
        let current = self.current.load();
        let snapshot = Arc::new(VenuesSnapshot {
            settings: current.venues.clone(),
            generation: state.venues_generation,
            longbridge_credentials_generation: state.longbridge_credentials_generation,
            kalshi_credentials_generation: state.kalshi_credentials_generation,
        });
        let _ = self.venues_tx.send(snapshot);
        state.longbridge_credentials_generation
    }

    pub fn bump_kalshi_credentials(&self) -> u64 {
        let mut state = self.write_state.lock();
        state.venues_generation += 1;
        state.kalshi_credentials_generation += 1;
        let current = self.current.load();
        let snapshot = Arc::new(VenuesSnapshot {
            settings: current.venues.clone(),
            generation: state.venues_generation,
            longbridge_credentials_generation: state.longbridge_credentials_generation,
            kalshi_credentials_generation: state.kalshi_credentials_generation,
        });
        let _ = self.venues_tx.send(snapshot);
        state.kalshi_credentials_generation
    }

    pub fn bump_network_secrets(&self) -> u64 {
        let mut state = self.write_state.lock();
        state.network_generation += 1;
        let current = self.current.load();
        let snapshot = Arc::new(NetworkSnapshot {
            settings: current.network.clone(),
            generation: state.network_generation,
        });
        let _ = self.network_tx.send(snapshot);
        state.network_generation
    }

    pub fn subscribe_config(&self) -> watch::Receiver<Arc<AppConfig>> {
        self.config_tx.subscribe()
    }

    pub fn subscribe_network(&self) -> watch::Receiver<Arc<NetworkSnapshot>> {
        self.network_tx.subscribe()
    }

    pub fn subscribe_venues(&self) -> watch::Receiver<Arc<VenuesSnapshot>> {
        self.venues_tx.subscribe()
    }

    pub fn subscribe_pinned_markets(&self) -> watch::Receiver<Arc<PinnedMarketsSnapshot>> {
        self.pinned_markets_tx.subscribe()
    }

    pub fn subscribe_audio(&self) -> watch::Receiver<Arc<AudioSnapshot>> {
        self.audio_tx.subscribe()
    }

    pub fn subscribe_persist_errors(&self) -> watch::Receiver<Option<PersistError>> {
        self.writer.shared.error_tx.subscribe()
    }

    pub fn flush(&self) -> Result<(), ConfigError> {
        self.writer.flush()
    }

    pub fn secrets(&self) -> &Arc<dyn SecretStore> {
        &self.secrets
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl fmt::Debug for ConfigHub {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConfigHub")
            .field("path", &self.path)
            .finish()
    }
}

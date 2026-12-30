use std::{
    borrow::Borrow,
    fmt,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use ahash::AHashSet;
use arc_swap::{ArcSwap, Guard};
use data_core::address::EvmAddress;
use parking_lot::{Condvar, Mutex};
use serde::{Deserialize, Serialize};
use smol_str::{SmolStr, format_smolstr};
use tempfile::NamedTempFile;
use thiserror::Error;
use tokio::sync::watch;
use ui::runtime::types::Dispatcher;
use uuid::Uuid;

pub const ADDRESS_BOOK_SCHEMA_VERSION: u16 = 1;
pub const MAX_WALLETS: usize = 50;
pub const MAX_REALTIME_WS_SLOTS: usize = 8;
pub const MAX_BUNDLES: usize = 32;
pub const MAX_ALIAS_CHARS: usize = 24;
pub const MAX_NOTE_CHARS: usize = 160;
pub const MAX_TAGS_PER_WALLET: usize = 8;
pub const MAX_TAG_CHARS: usize = 24;
pub const MAX_BUNDLE_NAME_CHARS: usize = 32;
pub const MAX_ADDRESS_BOOK_BYTES: usize = 2 * 1024 * 1024;
pub const COLOR_SLOT_COUNT: u8 = 9;

const MAX_CORRUPT_BACKUPS: u16 = 1000;
const WINDOWS_PERSIST_RETRIES: u32 = 5;

const fn default_true() -> bool {
    true
}

const fn default_schema_version() -> u16 {
    ADDRESS_BOOK_SCHEMA_VERSION
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ReorderPlacement {
    Before,
    After,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum MutationKind {
    None,
    MetadataOrOrder,
    Membership,
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WalletStreamMode {
    RealtimeWs,
    #[default]
    RestPoll,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WalletEntry {
    pub address: EvmAddress,
    #[serde(default)]
    pub alias: SmolStr,
    #[serde(default)]
    pub note: SmolStr,
    #[serde(default)]
    pub tags: Vec<SmolStr>,
    #[serde(default)]
    pub color_slot: u8,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub stream_mode: WalletStreamMode,
    #[serde(default = "default_true")]
    pub alerts_enabled: bool,
    #[serde(default)]
    pub created_at_ms: i64,
}

impl WalletEntry {
    pub fn display_name(&self) -> SmolStr {
        let trimmed = self.alias.trim();
        if !trimmed.is_empty() {
            SmolStr::new(trimmed)
        } else {
            short_hex(self.address)
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WalletDraft {
    pub address: EvmAddress,
    pub alias: SmolStr,
    pub note: SmolStr,
    pub tags: Vec<SmolStr>,
    pub color_slot: Option<u8>,
    pub pinned: bool,
    pub stream_mode: Option<WalletStreamMode>,
    pub alerts_enabled: bool,
    pub created_at_ms: i64,
}

impl WalletDraft {
    pub fn new(address: EvmAddress) -> Self {
        Self {
            address,
            alias: SmolStr::default(),
            note: SmolStr::default(),
            tags: Vec::new(),
            color_slot: None,
            pinned: false,
            stream_mode: None,
            alerts_enabled: true,
            created_at_ms: 0,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WalletEdit {
    pub alias: SmolStr,
    pub note: SmolStr,
    pub tags: Vec<SmolStr>,
    pub color_slot: u8,
    pub alerts_enabled: bool,
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BundleId(SmolStr);

impl BundleId {
    pub fn generate() -> Self {
        Self(format_smolstr!("{}", Uuid::new_v4()))
    }

    pub fn new(value: impl Into<SmolStr>) -> Self {
        Self(value.into())
    }

    pub const fn new_static(value: &'static str) -> Self {
        Self(SmolStr::new_static(value))
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

impl Borrow<str> for BundleId {
    fn borrow(&self) -> &str {
        self.0.as_str()
    }
}

impl fmt::Display for BundleId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0.as_str())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WalletBundle {
    pub id: BundleId,
    pub name: SmolStr,
    #[serde(default)]
    pub color_slot: u8,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub members: Vec<EvmAddress>,
    #[serde(default)]
    pub include_sub_accounts: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BundleDraft {
    pub name: SmolStr,
    pub color_slot: u8,
    pub members: Vec<EvmAddress>,
    pub include_sub_accounts: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BundleEdit {
    pub name: SmolStr,
    pub color_slot: u8,
    pub members: Vec<EvmAddress>,
    pub include_sub_accounts: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AddressBookDocument {
    #[serde(default = "default_schema_version")]
    pub schema_version: u16,
    pub wallets: Vec<WalletEntry>,
    pub bundles: Vec<WalletBundle>,
}

impl Default for AddressBookDocument {
    fn default() -> Self {
        Self {
            schema_version: ADDRESS_BOOK_SCHEMA_VERSION,
            wallets: Vec::new(),
            bundles: Vec::new(),
        }
    }
}

impl AddressBookDocument {
    pub fn validate_and_normalize(&mut self) -> Result<(), AddressBookError> {
        if self.schema_version != ADDRESS_BOOK_SCHEMA_VERSION {
            return Err(AddressBookError::UnsupportedSchema {
                found: self.schema_version,
                expected: ADDRESS_BOOK_SCHEMA_VERSION,
            });
        }

        let mut seen_wallets = AHashSet::with_capacity(self.wallets.len().min(MAX_WALLETS));
        let mut normalized_wallets = Vec::with_capacity(self.wallets.len().min(MAX_WALLETS));
        let mut ws_used = 0usize;

        for mut entry in self.wallets.drain(..) {
            if normalized_wallets.len() >= MAX_WALLETS {
                break;
            }
            if !seen_wallets.insert(entry.address) {
                continue;
            }
            entry.alias = sanitize_text(&entry.alias, MAX_ALIAS_CHARS);
            entry.note = sanitize_text(&entry.note, MAX_NOTE_CHARS);
            entry.tags = sanitize_tags(&entry.tags);
            entry.color_slot %= COLOR_SLOT_COUNT;
            if entry.stream_mode == WalletStreamMode::RealtimeWs {
                if ws_used < MAX_REALTIME_WS_SLOTS {
                    ws_used += 1;
                } else {
                    entry.stream_mode = WalletStreamMode::RestPoll;
                }
            }
            normalized_wallets.push(entry);
        }
        self.wallets = normalized_wallets;

        let mut seen_bundle_ids = AHashSet::with_capacity(self.bundles.len().min(MAX_BUNDLES));
        let mut seen_bundle_names = AHashSet::with_capacity(self.bundles.len().min(MAX_BUNDLES));
        let mut normalized_bundles = Vec::with_capacity(self.bundles.len().min(MAX_BUNDLES));

        for mut bundle in self.bundles.drain(..) {
            if normalized_bundles.len() >= MAX_BUNDLES {
                break;
            }
            bundle.name = sanitize_text(&bundle.name, MAX_BUNDLE_NAME_CHARS);
            if bundle.name.is_empty() {
                continue;
            }
            let lower_name = bundle.name.to_ascii_lowercase();
            if !seen_bundle_names.insert(lower_name) {
                continue;
            }
            if bundle.id.as_str().trim().is_empty() || !seen_bundle_ids.insert(bundle.id.clone()) {
                bundle.id = BundleId::generate();
                seen_bundle_ids.insert(bundle.id.clone());
            }
            bundle.color_slot %= COLOR_SLOT_COUNT;
            let mut seen_members = AHashSet::with_capacity(bundle.members.len());
            bundle
                .members
                .retain(|addr| seen_wallets.contains(addr) && seen_members.insert(*addr));
            normalized_bundles.push(bundle);
        }
        self.bundles = normalized_bundles;

        Ok(())
    }

    pub fn permanent_ws_count(&self) -> usize {
        self.wallets
            .iter()
            .filter(|w| w.stream_mode == WalletStreamMode::RealtimeWs)
            .count()
    }

    pub fn rest_wallet_count(&self) -> usize {
        self.wallets
            .iter()
            .filter(|w| w.stream_mode == WalletStreamMode::RestPoll)
            .count()
    }

    pub fn rest_capacity(&self) -> usize {
        MAX_WALLETS.saturating_sub(self.permanent_ws_count())
    }

    pub fn permanent_ws_addresses(&self) -> Vec<EvmAddress> {
        self.wallets
            .iter()
            .filter(|w| w.stream_mode == WalletStreamMode::RealtimeWs)
            .map(|w| w.address)
            .collect()
    }

    pub fn wallet(&self, address: EvmAddress) -> Option<&WalletEntry> {
        self.wallets.iter().find(|w| w.address == address)
    }

    pub fn bundle(&self, id: &BundleId) -> Option<&WalletBundle> {
        self.bundles.iter().find(|b| &b.id == id)
    }

    pub fn ordered_wallets(&self) -> Vec<&WalletEntry> {
        let mut items: Vec<&WalletEntry> = self.wallets.iter().collect();
        items.sort_by_key(|w| !w.pinned);
        items
    }

    pub fn ordered_bundles(&self) -> Vec<&WalletBundle> {
        let mut items: Vec<&WalletBundle> = self.bundles.iter().collect();
        items.sort_by_key(|b| !b.pinned);
        items
    }

    pub fn all_tags(&self) -> Vec<SmolStr> {
        let mut seen = AHashSet::new();
        let mut tags = Vec::new();
        for wallet in &self.wallets {
            for tag in &wallet.tags {
                let key = tag.to_ascii_lowercase();
                if seen.insert(key) {
                    tags.push(tag.clone());
                }
            }
        }
        tags.sort_by_key(|a| a.to_ascii_lowercase());
        tags
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AddressBookSnapshot {
    pub document: AddressBookDocument,
    pub generation: u64,
    pub membership_gen: u64,
}

impl AddressBookSnapshot {
    pub fn permanent_ws_count(&self) -> usize {
        self.document.permanent_ws_count()
    }

    pub fn rest_wallet_count(&self) -> usize {
        self.document.rest_wallet_count()
    }

    pub fn rest_capacity(&self) -> usize {
        self.document.rest_capacity()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AddressBookRecovery {
    pub backup_path: PathBuf,
    pub reason: SmolStr,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AddressBookPersistError {
    pub seq: u64,
    pub message: SmolStr,
}

#[derive(Debug, Error)]
pub enum AddressBookError {
    #[error("invalid ethereum wallet address")]
    InvalidAddress,
    #[error("wallet address already exists: {0}")]
    DuplicateAddress(EvmAddress),
    #[error("wallet address not found: {0}")]
    WalletNotFound(EvmAddress),
    #[error("wallet limit reached ({max})")]
    WalletLimitReached { max: usize },
    #[error("realtime ws slot limit reached ({max})")]
    WsSlotLimitReached {
        max: usize,
        active_ws: Vec<EvmAddress>,
    },
    #[error("invalid ws slot swap: upgrade {upgrade}, downgrade {downgrade}")]
    InvalidSwap {
        upgrade: EvmAddress,
        downgrade: EvmAddress,
    },
    #[error("bundle limit reached ({max})")]
    BundleLimitReached { max: usize },
    #[error("bundle name must not be empty")]
    InvalidBundleName,
    #[error("duplicate bundle name: {0}")]
    DuplicateBundleName(SmolStr),
    #[error("bundle not found: {0}")]
    BundleNotFound(BundleId),
    #[error("unsupported address book schema version {found}, expected {expected}")]
    UnsupportedSchema { found: u16, expected: u16 },
    #[error("io error at {path:?}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
}

struct PersistState {
    pending: Option<(u64, Arc<AddressBookDocument>)>,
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
    error_tx: watch::Sender<Option<AddressBookPersistError>>,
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

struct FilePersistWorker {
    shared: Arc<PersistShared>,
    handle: Mutex<Option<JoinHandle<()>>>,
}

impl FilePersistWorker {
    fn spawn(path: PathBuf) -> Result<Self, AddressBookError> {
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
            .name("kytrix-hl-wallets-writer".to_owned())
            .spawn(move || run_persist_worker(worker_shared))
            .map_err(|source| AddressBookError::Io { path, source })?;
        Ok(Self {
            shared,
            handle: Mutex::new(Some(handle)),
        })
    }

    fn enqueue(&self, doc: Arc<AddressBookDocument>) {
        let mut state = self.shared.state.lock();
        if state.shutdown {
            return;
        }
        state.enqueued_seq = state.enqueued_seq.saturating_add(1);
        let seq = state.enqueued_seq;
        state.pending = Some((seq, doc));
        self.shared.cv_work.notify_one();
    }

    fn flush_blocking(&self) -> Result<(), AddressBookError> {
        let mut state = self.shared.state.lock();
        let target = state.enqueued_seq;
        while state.completed_seq < target && !state.worker_exited {
            self.shared.cv_done.wait(&mut state);
        }
        if state.completed_seq < target {
            return Err(AddressBookError::Io {
                path: self.shared.path.clone(),
                source: io::Error::other("address book persist worker exited unexpectedly"),
            });
        }
        match &state.last_error {
            Some(msg) => Err(AddressBookError::Io {
                path: self.shared.path.clone(),
                source: io::Error::other(msg.as_str()),
            }),
            None => Ok(()),
        }
    }

    fn shutdown(&self) -> Result<(), AddressBookError> {
        let flush_res = self.flush_blocking();
        {
            let mut state = self.shared.state.lock();
            state.shutdown = true;
            self.shared.cv_work.notify_one();
        }
        if let Some(handle) = self.handle.lock().take() {
            let _ = handle.join();
        }
        flush_res
    }
}

impl Drop for FilePersistWorker {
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

        let (seq, doc) = item;
        let result = save_atomic(&shared.path, doc.as_ref());
        let formatted_err = match result {
            Ok(()) => {
                if shared.error_tx.borrow().is_some() {
                    let _ = shared.error_tx.send(None);
                }
                None
            }
            Err(err) => {
                log::error!(
                    "failed to persist hyperliquid address book at {}: {err}",
                    shared.path.display()
                );
                let message = SmolStr::new(err.to_string());
                let _ = shared.error_tx.send(Some(AddressBookPersistError {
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

enum PersistenceBackend {
    InMemory {
        error_tx: watch::Sender<Option<AddressBookPersistError>>,
    },
    File(FilePersistWorker),
}

struct RegisteredWaker {
    id: u64,
    dispatcher: Dispatcher,
}

pub struct AddressBookWakerGuard {
    id: u64,
    wakers: Arc<Mutex<Vec<RegisteredWaker>>>,
}

impl Drop for AddressBookWakerGuard {
    fn drop(&mut self) {
        self.wakers.lock().retain(|w| w.id != self.id);
    }
}

pub struct HyperliquidAddressBookStore {
    path: Option<PathBuf>,
    current: ArcSwap<AddressBookSnapshot>,
    write_lock: Mutex<(u64, u64)>,
    membership_gen: AtomicU64,
    watch_tx: watch::Sender<Arc<AddressBookSnapshot>>,
    wakers: Arc<Mutex<Vec<RegisteredWaker>>>,
    next_waker_id: AtomicU64,
    backend: PersistenceBackend,
}

impl HyperliquidAddressBookStore {
    pub fn open_at(path: PathBuf) -> Result<(Self, Option<AddressBookRecovery>), AddressBookError> {
        let (doc, recovery) = load_or_recover(&path)?;
        let worker = FilePersistWorker::spawn(path.clone())?;
        let snapshot = Arc::new(AddressBookSnapshot {
            document: doc,
            generation: 1,
            membership_gen: 1,
        });
        let (watch_tx, _) = watch::channel(Arc::clone(&snapshot));
        Ok((
            Self {
                path: Some(path),
                current: ArcSwap::from(snapshot),
                write_lock: Mutex::new((1, 1)),
                membership_gen: AtomicU64::new(1),
                watch_tx,
                wakers: Arc::new(Mutex::new(Vec::new())),
                next_waker_id: AtomicU64::new(1),
                backend: PersistenceBackend::File(worker),
            },
            recovery,
        ))
    }

    pub fn in_memory(mut seed: AddressBookDocument) -> Result<Self, AddressBookError> {
        seed.validate_and_normalize()?;
        let snapshot = Arc::new(AddressBookSnapshot {
            document: seed,
            generation: 1,
            membership_gen: 1,
        });
        let (watch_tx, _) = watch::channel(Arc::clone(&snapshot));
        let (error_tx, _) = watch::channel(None);
        Ok(Self {
            path: None,
            current: ArcSwap::from(snapshot),
            write_lock: Mutex::new((1, 1)),
            membership_gen: AtomicU64::new(1),
            watch_tx,
            wakers: Arc::new(Mutex::new(Vec::new())),
            next_waker_id: AtomicU64::new(1),
            backend: PersistenceBackend::InMemory { error_tx },
        })
    }

    pub fn in_memory_empty() -> Self {
        let snapshot = Arc::new(AddressBookSnapshot {
            document: AddressBookDocument::default(),
            generation: 1,
            membership_gen: 1,
        });
        let (watch_tx, _) = watch::channel(Arc::clone(&snapshot));
        let (error_tx, _) = watch::channel(None);
        Self {
            path: None,
            current: ArcSwap::from(snapshot),
            write_lock: Mutex::new((1, 1)),
            membership_gen: AtomicU64::new(1),
            watch_tx,
            wakers: Arc::new(Mutex::new(Vec::new())),
            next_waker_id: AtomicU64::new(1),
            backend: PersistenceBackend::InMemory { error_tx },
        }
    }

    #[inline]
    pub fn load(&self) -> Guard<Arc<AddressBookSnapshot>> {
        self.current.load()
    }

    #[inline]
    pub fn snapshot(&self) -> Arc<AddressBookSnapshot> {
        self.current.load_full()
    }

    #[inline]
    pub fn generation(&self) -> u64 {
        self.current.load().generation
    }

    #[inline]
    pub fn membership_gen(&self) -> u64 {
        self.membership_gen.load(Ordering::Acquire)
    }

    pub fn permanent_ws_count(&self) -> usize {
        self.current.load().permanent_ws_count()
    }

    pub fn rest_wallet_count(&self) -> usize {
        self.current.load().rest_wallet_count()
    }

    pub fn rest_capacity(&self) -> usize {
        self.current.load().rest_capacity()
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn subscribe(&self) -> watch::Receiver<Arc<AddressBookSnapshot>> {
        self.watch_tx.subscribe()
    }

    pub fn subscribe_persist_errors(&self) -> watch::Receiver<Option<AddressBookPersistError>> {
        match &self.backend {
            PersistenceBackend::InMemory { error_tx } => error_tx.subscribe(),
            PersistenceBackend::File(worker) => worker.shared.error_tx.subscribe(),
        }
    }

    pub fn register_waker(&self, dispatcher: Dispatcher) -> AddressBookWakerGuard {
        let id = self.next_waker_id.fetch_add(1, Ordering::Relaxed);
        self.wakers.lock().push(RegisteredWaker { id, dispatcher });
        AddressBookWakerGuard {
            id,
            wakers: Arc::clone(&self.wakers),
        }
    }

    pub fn add_wallet(&self, draft: WalletDraft) -> Result<WalletEntry, AddressBookError> {
        self.mutate(|doc| {
            if doc.wallets.iter().any(|w| w.address == draft.address) {
                return Err(AddressBookError::DuplicateAddress(draft.address));
            }
            if doc.wallets.len() >= MAX_WALLETS {
                return Err(AddressBookError::WalletLimitReached { max: MAX_WALLETS });
            }
            let ws_count = doc.permanent_ws_count();
            let stream_mode = match draft.stream_mode {
                Some(WalletStreamMode::RealtimeWs) => {
                    if ws_count >= MAX_REALTIME_WS_SLOTS {
                        return Err(AddressBookError::WsSlotLimitReached {
                            max: MAX_REALTIME_WS_SLOTS,
                            active_ws: doc.permanent_ws_addresses(),
                        });
                    }
                    WalletStreamMode::RealtimeWs
                }
                Some(WalletStreamMode::RestPoll) => WalletStreamMode::RestPoll,
                None => {
                    if ws_count < MAX_REALTIME_WS_SLOTS {
                        WalletStreamMode::RealtimeWs
                    } else {
                        WalletStreamMode::RestPoll
                    }
                }
            };
            let color_slot = draft
                .color_slot
                .unwrap_or((doc.wallets.len() as u8) % COLOR_SLOT_COUNT)
                % COLOR_SLOT_COUNT;
            let entry = WalletEntry {
                address: draft.address,
                alias: sanitize_text(&draft.alias, MAX_ALIAS_CHARS),
                note: sanitize_text(&draft.note, MAX_NOTE_CHARS),
                tags: sanitize_tags(&draft.tags),
                color_slot,
                pinned: draft.pinned,
                stream_mode,
                alerts_enabled: draft.alerts_enabled,
                created_at_ms: draft.created_at_ms,
            };
            doc.wallets.push(entry.clone());
            Ok((entry, MutationKind::Membership))
        })
    }

    pub fn update_wallet(
        &self,
        address: EvmAddress,
        edit: WalletEdit,
    ) -> Result<WalletEntry, AddressBookError> {
        self.mutate(|doc| {
            let Some(entry) = doc.wallets.iter_mut().find(|w| w.address == address) else {
                return Err(AddressBookError::WalletNotFound(address));
            };
            let next_alias = sanitize_text(&edit.alias, MAX_ALIAS_CHARS);
            let next_note = sanitize_text(&edit.note, MAX_NOTE_CHARS);
            let next_tags = sanitize_tags(&edit.tags);
            let next_color = edit.color_slot % COLOR_SLOT_COUNT;
            let changed = entry.alias != next_alias
                || entry.note != next_note
                || entry.tags != next_tags
                || entry.color_slot != next_color
                || entry.alerts_enabled != edit.alerts_enabled;
            if changed {
                entry.alias = next_alias;
                entry.note = next_note;
                entry.tags = next_tags;
                entry.color_slot = next_color;
                entry.alerts_enabled = edit.alerts_enabled;
            }
            Ok((
                entry.clone(),
                if changed {
                    MutationKind::MetadataOrOrder
                } else {
                    MutationKind::None
                },
            ))
        })
    }

    pub fn set_pinned(&self, address: EvmAddress, pinned: bool) -> Result<bool, AddressBookError> {
        self.mutate(|doc| {
            let Some(entry) = doc.wallets.iter_mut().find(|w| w.address == address) else {
                return Err(AddressBookError::WalletNotFound(address));
            };
            if entry.pinned == pinned {
                return Ok((false, MutationKind::None));
            }
            entry.pinned = pinned;
            Ok((true, MutationKind::MetadataOrOrder))
        })
    }

    pub fn set_alerts_enabled(
        &self,
        address: EvmAddress,
        enabled: bool,
    ) -> Result<WalletEntry, AddressBookError> {
        self.mutate(|doc| {
            let Some(entry) = doc.wallets.iter_mut().find(|w| w.address == address) else {
                return Err(AddressBookError::WalletNotFound(address));
            };
            if entry.alerts_enabled == enabled {
                return Ok((entry.clone(), MutationKind::None));
            }
            entry.alerts_enabled = enabled;
            Ok((entry.clone(), MutationKind::MetadataOrOrder))
        })
    }

    pub fn set_stream_mode(
        &self,
        address: EvmAddress,
        mode: WalletStreamMode,
    ) -> Result<bool, AddressBookError> {
        self.mutate(|doc| {
            let Some(pos) = doc.wallets.iter().position(|w| w.address == address) else {
                return Err(AddressBookError::WalletNotFound(address));
            };
            if doc.wallets[pos].stream_mode == mode {
                return Ok((false, MutationKind::None));
            }
            if mode == WalletStreamMode::RealtimeWs
                && doc.permanent_ws_count() >= MAX_REALTIME_WS_SLOTS
            {
                return Err(AddressBookError::WsSlotLimitReached {
                    max: MAX_REALTIME_WS_SLOTS,
                    active_ws: doc.permanent_ws_addresses(),
                });
            }
            doc.wallets[pos].stream_mode = mode;
            Ok((true, MutationKind::Membership))
        })
    }

    pub fn swap_ws_slot(
        &self,
        upgrade: EvmAddress,
        downgrade: EvmAddress,
    ) -> Result<Arc<AddressBookSnapshot>, AddressBookError> {
        self.mutate_with_snapshot(|doc| {
            if upgrade == downgrade {
                return Err(AddressBookError::InvalidSwap { upgrade, downgrade });
            }
            let Some(up_idx) = doc.wallets.iter().position(|w| w.address == upgrade) else {
                return Err(AddressBookError::WalletNotFound(upgrade));
            };
            let Some(down_idx) = doc.wallets.iter().position(|w| w.address == downgrade) else {
                return Err(AddressBookError::WalletNotFound(downgrade));
            };
            if doc.wallets[up_idx].stream_mode != WalletStreamMode::RestPoll
                || doc.wallets[down_idx].stream_mode != WalletStreamMode::RealtimeWs
            {
                return Err(AddressBookError::InvalidSwap { upgrade, downgrade });
            }
            doc.wallets[down_idx].stream_mode = WalletStreamMode::RestPoll;
            doc.wallets[up_idx].stream_mode = WalletStreamMode::RealtimeWs;
            Ok(MutationKind::Membership)
        })
    }

    pub fn remove_wallet(&self, address: EvmAddress) -> Result<WalletEntry, AddressBookError> {
        self.mutate(|doc| {
            let Some(pos) = doc.wallets.iter().position(|w| w.address == address) else {
                return Err(AddressBookError::WalletNotFound(address));
            };
            let removed = doc.wallets.remove(pos);
            for bundle in &mut doc.bundles {
                bundle.members.retain(|member| *member != address);
            }
            Ok((removed, MutationKind::Membership))
        })
    }

    pub fn create_bundle(&self, draft: BundleDraft) -> Result<WalletBundle, AddressBookError> {
        self.mutate(|doc| {
            let name = sanitize_text(&draft.name, MAX_BUNDLE_NAME_CHARS);
            if name.is_empty() {
                return Err(AddressBookError::InvalidBundleName);
            }
            if doc.bundles.len() >= MAX_BUNDLES {
                return Err(AddressBookError::BundleLimitReached { max: MAX_BUNDLES });
            }
            let lower = name.to_ascii_lowercase();
            if doc
                .bundles
                .iter()
                .any(|b| b.name.to_ascii_lowercase() == lower)
            {
                return Err(AddressBookError::DuplicateBundleName(name));
            }
            let members = sanitize_bundle_members(&doc.wallets, draft.members);
            let bundle = WalletBundle {
                id: BundleId::generate(),
                name,
                color_slot: draft.color_slot % COLOR_SLOT_COUNT,
                pinned: false,
                members,
                include_sub_accounts: draft.include_sub_accounts,
            };
            doc.bundles.push(bundle.clone());
            Ok((bundle, MutationKind::Membership))
        })
    }

    pub fn update_bundle(
        &self,
        id: &BundleId,
        edit: BundleEdit,
    ) -> Result<WalletBundle, AddressBookError> {
        self.mutate(|doc| {
            let Some(pos) = doc.bundles.iter().position(|b| &b.id == id) else {
                return Err(AddressBookError::BundleNotFound(id.clone()));
            };
            let name = sanitize_text(&edit.name, MAX_BUNDLE_NAME_CHARS);
            if name.is_empty() {
                return Err(AddressBookError::InvalidBundleName);
            }
            let lower = name.to_ascii_lowercase();
            for (idx, b) in doc.bundles.iter().enumerate() {
                if idx != pos && b.name.to_ascii_lowercase() == lower {
                    return Err(AddressBookError::DuplicateBundleName(name));
                }
            }
            let members = sanitize_bundle_members(&doc.wallets, edit.members);
            let color_slot = edit.color_slot % COLOR_SLOT_COUNT;
            let target = &mut doc.bundles[pos];
            let next = WalletBundle {
                id: target.id.clone(),
                name,
                color_slot,
                pinned: target.pinned,
                members,
                include_sub_accounts: edit.include_sub_accounts,
            };
            if *target == next {
                return Ok((next, MutationKind::None));
            }
            let membership_changed = target.members != next.members
                || target.include_sub_accounts != next.include_sub_accounts;
            *target = next.clone();
            Ok((
                next,
                if membership_changed {
                    MutationKind::Membership
                } else {
                    MutationKind::MetadataOrOrder
                },
            ))
        })
    }

    pub fn set_bundle_pinned(&self, id: &BundleId, pinned: bool) -> Result<bool, AddressBookError> {
        self.mutate(|doc| {
            let Some(bundle) = doc.bundles.iter_mut().find(|b| &b.id == id) else {
                return Err(AddressBookError::BundleNotFound(id.clone()));
            };
            if bundle.pinned == pinned {
                return Ok((false, MutationKind::None));
            }
            bundle.pinned = pinned;
            Ok((true, MutationKind::MetadataOrOrder))
        })
    }

    pub fn delete_bundle(&self, id: &BundleId) -> Result<WalletBundle, AddressBookError> {
        self.mutate(|doc| {
            let Some(pos) = doc.bundles.iter().position(|b| &b.id == id) else {
                return Err(AddressBookError::BundleNotFound(id.clone()));
            };
            let removed = doc.bundles.remove(pos);
            Ok((removed, MutationKind::Membership))
        })
    }

    pub fn reorder_wallet_within_band(
        &self,
        source: EvmAddress,
        anchor: EvmAddress,
        placement: ReorderPlacement,
    ) -> Result<bool, AddressBookError> {
        self.mutate(|doc| {
            let Some(src_idx) = doc.wallets.iter().position(|w| w.address == source) else {
                return Err(AddressBookError::WalletNotFound(source));
            };
            let Some(anc_idx) = doc.wallets.iter().position(|w| w.address == anchor) else {
                return Err(AddressBookError::WalletNotFound(anchor));
            };
            if src_idx == anc_idx || doc.wallets[src_idx].pinned != doc.wallets[anc_idx].pinned {
                return Ok((false, MutationKind::None));
            }
            let moved = reorder_vec_item(&mut doc.wallets, src_idx, anc_idx, placement);
            Ok((
                moved,
                if moved {
                    MutationKind::MetadataOrOrder
                } else {
                    MutationKind::None
                },
            ))
        })
    }

    pub fn reorder_bundle_within_band(
        &self,
        source: &BundleId,
        anchor: &BundleId,
        placement: ReorderPlacement,
    ) -> Result<bool, AddressBookError> {
        self.mutate(|doc| {
            let Some(src_idx) = doc.bundles.iter().position(|b| &b.id == source) else {
                return Err(AddressBookError::BundleNotFound(source.clone()));
            };
            let Some(anc_idx) = doc.bundles.iter().position(|b| &b.id == anchor) else {
                return Err(AddressBookError::BundleNotFound(anchor.clone()));
            };
            if src_idx == anc_idx || doc.bundles[src_idx].pinned != doc.bundles[anc_idx].pinned {
                return Ok((false, MutationKind::None));
            }
            let moved = reorder_vec_item(&mut doc.bundles, src_idx, anc_idx, placement);
            Ok((
                moved,
                if moved {
                    MutationKind::MetadataOrOrder
                } else {
                    MutationKind::None
                },
            ))
        })
    }

    pub fn flush_blocking(&self) -> Result<(), AddressBookError> {
        match &self.backend {
            PersistenceBackend::InMemory { .. } => Ok(()),
            PersistenceBackend::File(worker) => worker.flush_blocking(),
        }
    }

    pub fn shutdown(&self) -> Result<(), AddressBookError> {
        match &self.backend {
            PersistenceBackend::InMemory { .. } => Ok(()),
            PersistenceBackend::File(worker) => worker.shutdown(),
        }
    }

    fn mutate<T>(
        &self,
        f: impl FnOnce(&mut AddressBookDocument) -> Result<(T, MutationKind), AddressBookError>,
    ) -> Result<T, AddressBookError> {
        let mut gen_lock = self.write_lock.lock();
        let previous = self.current.load_full();
        let mut candidate = previous.document.clone();
        let (out, kind) = f(&mut candidate)?;
        if kind != MutationKind::None {
            let _ = self.commit_locked(&mut gen_lock, candidate, kind);
        }
        Ok(out)
    }

    fn mutate_with_snapshot(
        &self,
        f: impl FnOnce(&mut AddressBookDocument) -> Result<MutationKind, AddressBookError>,
    ) -> Result<Arc<AddressBookSnapshot>, AddressBookError> {
        let mut gen_lock = self.write_lock.lock();
        let previous = self.current.load_full();
        let mut candidate = previous.document.clone();
        let kind = f(&mut candidate)?;
        if kind != MutationKind::None {
            Ok(self.commit_locked(&mut gen_lock, candidate, kind))
        } else {
            Ok(previous)
        }
    }

    fn commit_locked(
        &self,
        gen_lock: &mut (u64, u64),
        document: AddressBookDocument,
        kind: MutationKind,
    ) -> Arc<AddressBookSnapshot> {
        gen_lock.0 = gen_lock.0.saturating_add(1);
        if kind == MutationKind::Membership {
            gen_lock.1 = gen_lock.1.saturating_add(1);
            self.membership_gen.store(gen_lock.1, Ordering::Release);
        }
        let (generation, membership_gen) = *gen_lock;
        if let PersistenceBackend::File(worker) = &self.backend {
            worker.enqueue(Arc::new(document.clone()));
        }
        let next = Arc::new(AddressBookSnapshot {
            document,
            generation,
            membership_gen,
        });
        self.current.store(Arc::clone(&next));
        let _ = self.watch_tx.send(Arc::clone(&next));
        let wakers: Vec<Dispatcher> = self
            .wakers
            .lock()
            .iter()
            .map(|w| w.dispatcher.clone())
            .collect();
        for dispatcher in wakers {
            dispatcher.wake();
        }
        next
    }
}

fn reorder_vec_item<T>(
    items: &mut Vec<T>,
    src_idx: usize,
    anc_idx: usize,
    placement: ReorderPlacement,
) -> bool {
    let raw_target = match placement {
        ReorderPlacement::Before => anc_idx,
        ReorderPlacement::After => anc_idx + 1,
    };
    let insert_idx = if src_idx < raw_target {
        raw_target - 1
    } else {
        raw_target
    };
    if insert_idx == src_idx {
        return false;
    }
    let item = items.remove(src_idx);
    items.insert(insert_idx, item);
    true
}

impl fmt::Debug for HyperliquidAddressBookStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HyperliquidAddressBookStore")
            .field("path", &self.path)
            .field("generation", &self.generation())
            .finish()
    }
}

pub fn parse_single_evm_address(raw: &str) -> Result<EvmAddress, AddressBookError> {
    if raw.contains(['\n', '\r', '\u{0085}', '\u{2028}', '\u{2029}']) {
        return Err(AddressBookError::InvalidAddress);
    }
    let trimmed = raw.trim();
    let Some(hex_str) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    else {
        return Err(AddressBookError::InvalidAddress);
    };
    if hex_str.len() != 40 || !hex_str.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(AddressBookError::InvalidAddress);
    }
    EvmAddress::parse_case_insensitive(trimmed).map_err(|_| AddressBookError::InvalidAddress)
}

fn sanitize_bundle_members(wallets: &[WalletEntry], members: Vec<EvmAddress>) -> Vec<EvmAddress> {
    let valid_wallets: AHashSet<EvmAddress> = wallets.iter().map(|w| w.address).collect();
    let mut seen_members = AHashSet::with_capacity(members.len());
    members
        .into_iter()
        .filter(|addr| valid_wallets.contains(addr) && seen_members.insert(*addr))
        .collect()
}

pub fn parse_tags_csv(raw: &str) -> Vec<SmolStr> {
    let items: Vec<SmolStr> = raw.split(',').map(SmolStr::new).collect();
    sanitize_tags(&items)
}

fn sanitize_text(raw: &str, max_chars: usize) -> SmolStr {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return SmolStr::default();
    }
    let filtered: String = trimmed
        .chars()
        .filter(|c| !c.is_control())
        .take(max_chars)
        .collect();
    SmolStr::new(filtered.trim())
}

fn sanitize_tags(tags: &[SmolStr]) -> Vec<SmolStr> {
    let mut seen = AHashSet::with_capacity(tags.len().min(MAX_TAGS_PER_WALLET));
    let mut out = Vec::with_capacity(tags.len().min(MAX_TAGS_PER_WALLET));
    for tag in tags {
        if out.len() >= MAX_TAGS_PER_WALLET {
            break;
        }
        let clean = sanitize_text(tag, MAX_TAG_CHARS);
        if clean.is_empty() {
            continue;
        }
        let key = clean.to_ascii_lowercase();
        if seen.insert(key) {
            out.push(clean);
        }
    }
    out
}

fn short_hex(address: EvmAddress) -> SmolStr {
    let buf = address.encode_hex_buf();
    let hex = std::str::from_utf8(&buf).unwrap_or("");
    if hex.len() >= 10 {
        format_smolstr!("{}…{}", &hex[..6], &hex[hex.len() - 4..])
    } else {
        SmolStr::new(hex)
    }
}

fn map_io(path: &Path, source: io::Error) -> AddressBookError {
    AddressBookError::Io {
        path: path.to_path_buf(),
        source,
    }
}

fn parent_dir(path: &Path) -> &Path {
    match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    }
}

fn is_transient_sharing_error(err: &io::Error) -> bool {
    matches!(err.raw_os_error(), Some(5 | 32))
}

fn retry_sharing_io<S, F>(mut state: S, max_retries: u32, mut op: F) -> io::Result<()>
where
    F: FnMut(S) -> Result<(), (S, io::Error)>,
{
    let mut attempt = 0u32;
    loop {
        match op(state) {
            Ok(()) => return Ok(()),
            Err((returned, err)) => {
                if attempt < max_retries && is_transient_sharing_error(&err) {
                    state = returned;
                    let delay_ms = 2u64 << attempt;
                    attempt += 1;
                    thread::sleep(Duration::from_millis(delay_ms));
                    continue;
                }
                return Err(err);
            }
        }
    }
}

fn persist_with_retry(tmp: NamedTempFile, path: &Path) -> io::Result<()> {
    let retries = if cfg!(windows) {
        WINDOWS_PERSIST_RETRIES
    } else {
        0
    };
    retry_sharing_io(tmp, retries, |file| {
        file.persist(path)
            .map(|_| ())
            .map_err(|e| (e.file, e.error))
    })
}

#[cfg(unix)]
fn sync_parent_dir(parent: &Path) {
    if let Ok(dir) = File::open(parent) {
        let _ = dir.sync_all();
    }
}

#[cfg(not(unix))]
fn sync_parent_dir(_parent: &Path) {}

fn save_atomic(path: &Path, doc: &AddressBookDocument) -> Result<(), AddressBookError> {
    let parent = parent_dir(path);
    let mut tmp = fs::create_dir_all(parent)
        .and_then(|()| NamedTempFile::new_in(parent))
        .map_err(|source| map_io(path, source))?;
    {
        let mut writer = io::BufWriter::new(tmp.as_file_mut());
        serde_json::to_writer_pretty(&mut writer, doc)?;
        writer
            .write_all(b"\n")
            .and_then(|()| writer.flush())
            .map_err(|source| map_io(path, source))?;
    }
    tmp.as_file()
        .sync_all()
        .and_then(|()| persist_with_retry(tmp, path))
        .map_err(|source| map_io(path, source))?;
    sync_parent_dir(parent);
    Ok(())
}

fn read_optional_file(path: &Path) -> Result<Option<Vec<u8>>, AddressBookError> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(source) => return Err(map_io(path, source)),
    };
    let mut bytes = Vec::new();
    let cap = (MAX_ADDRESS_BOOK_BYTES as u64).saturating_add(1);
    file.take(cap)
        .read_to_end(&mut bytes)
        .map_err(|source| map_io(path, source))?;
    Ok(Some(bytes))
}

fn copy_backup_exclusive(src: &Path, dst: &Path) -> io::Result<()> {
    let mut input = File::open(src)?;
    let mut output = OpenOptions::new().write(true).create_new(true).open(dst)?;
    io::copy(&mut input, &mut output)?;
    output.sync_all()
}

fn create_backup_file(path: &Path) -> Result<PathBuf, AddressBookError> {
    for index in 1..=MAX_CORRUPT_BACKUPS {
        let mut raw = path.as_os_str().to_os_string();
        raw.push(format!(".corrupt-{index}.bak"));
        let candidate = PathBuf::from(raw);
        let res = fs::hard_link(path, &candidate).or_else(|err| {
            if matches!(
                err.kind(),
                io::ErrorKind::AlreadyExists | io::ErrorKind::NotFound
            ) {
                Err(err)
            } else {
                copy_backup_exclusive(path, &candidate)
            }
        });
        match res {
            Ok(()) => {
                sync_parent_dir(parent_dir(&candidate));
                return Ok(candidate);
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(source) => return Err(map_io(path, source)),
        }
    }
    Err(map_io(
        path,
        io::Error::new(
            io::ErrorKind::AlreadyExists,
            "exhausted corrupt backup slots",
        ),
    ))
}

fn load_or_recover(
    path: &Path,
) -> Result<(AddressBookDocument, Option<AddressBookRecovery>), AddressBookError> {
    let Some(bytes) = read_optional_file(path)? else {
        return Ok((AddressBookDocument::default(), None));
    };

    let failure_reason = if bytes.len() > MAX_ADDRESS_BOOK_BYTES {
        SmolStr::new(format!(
            "address book exceeds maximum size of {MAX_ADDRESS_BOOK_BYTES} bytes"
        ))
    } else {
        match serde_json::from_slice::<AddressBookDocument>(&bytes) {
            Ok(mut doc) => match doc.validate_and_normalize() {
                Ok(()) => return Ok((doc, None)),
                Err(err) => SmolStr::new(err.to_string()),
            },
            Err(err) => SmolStr::new(err.to_string()),
        }
    };

    let default_doc = AddressBookDocument::default();
    let backup_path = create_backup_file(path)?;
    save_atomic(path, &default_doc)?;
    Ok((
        default_doc,
        Some(AddressBookRecovery {
            backup_path,
            reason: failure_reason,
        }),
    ))
}

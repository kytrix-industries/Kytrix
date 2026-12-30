use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use audio::hub::AudioHub;
use bytes::Bytes;
use config::{
    error::SecretError,
    hub::ConfigHub,
    secret::{InMemorySecretStore, SecretFuture, SecretKey, SecretStore},
};
use data_core::{
    decimal::parse_decimal,
    download::{
        BoxFuture, DownloadFailure, DownloadId, DownloadManager, DownloadRequest, DownloadStatus,
        DownloadTask, ReleaseFetchError, ReleaseFetcher, ReleaseFormat, ReleaseManifest,
    },
    translation::LocalTranslator,
};
use jiff::{Timestamp, tz::TimeZone};
use kytrix::{
    app::{
        ai_runtime::SwappableLocalTranslator,
        services::{FilePicker, ShellServices, audio_policy_from_settings},
        shell::ShellApp,
    },
    updater::{
        controller::UpdaterController,
        install::{InstallError, InstallerBackend},
    },
};
use kytrix_client::avatar::{AvatarMediaStore, AvatarStoreConfig};
use kytrix_model::{
    error::KytrixError,
    memory::InMemoryKytrixHub,
    ports::{KytrixAuthService, KytrixDataSource, MarketCalendarSource, MediaStore},
    session::{AccountIdentity, AuthSessionState, LoginFlowStarted},
};
use market_model::{
    error::{MarketError, VenueLoadState},
    instrument::{Instrument, InstrumentKind, ListingInfo, QuantityKind},
    memory::InMemoryMarketHub,
    ports::{CatalogReader, HyperliquidWalletSource, MarketDataSource, VenueDirectory},
    venue::{CapabilityId, CapabilitySet, VenueId, VenueRoute},
};
use parking_lot::Mutex;
use platform_audio::api::{AudioOutputBackend, MemoryAudioBackend, MemoryAudioController};
use platform_desktop_window::file_dialog::OpenFileDialogSpec;
use semver::Version;
use smol_str::{SmolStr, format_smolstr};
use tempfile::TempDir;
use tokio::sync::{oneshot, watch};
use tokio_util::sync::CancellationToken;
use transport::{
    http::HostAllowlist,
    hub::{TransportHub, TransportPolicy},
};
use ui::{
    app::Window,
    color::Color,
    event::{InputKind, KeyCode, KeyState, Modifiers, PointerButton},
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    runtime::types::Dispatcher,
    tree::{NodeId, WindowId},
};
use zeroize::Zeroizing;

pub(crate) struct FakeReleaseFetcher {
    response: Mutex<Result<Option<ReleaseManifest>, ReleaseFetchError>>,
}

impl FakeReleaseFetcher {
    pub(crate) fn with_manifest(manifest: Option<ReleaseManifest>) -> Self {
        Self {
            response: Mutex::new(Ok(manifest)),
        }
    }
}

impl ReleaseFetcher for FakeReleaseFetcher {
    fn fetch_latest<'a>(
        &'a self,
        _current_version: &'a Version,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Option<ReleaseManifest>, ReleaseFetchError>> {
        let res = self.response.lock().clone();
        Box::pin(async move { res })
    }
}

pub(crate) struct FakeDownloadManager {
    tasks: Mutex<Vec<DownloadTask>>,
    tx: watch::Sender<Arc<[DownloadTask]>>,
}

impl FakeDownloadManager {
    pub(crate) fn new() -> Self {
        let (tx, _) = watch::channel(Arc::from(Vec::<DownloadTask>::new()));
        Self {
            tasks: Mutex::new(Vec::new()),
            tx,
        }
    }

    fn publish(&self) {
        let snap: Arc<[DownloadTask]> = Arc::from(self.tasks.lock().clone());
        let _ = self.tx.send(snap);
    }

    pub(crate) fn set_progress(&self, id: DownloadId, downloaded: u64, total: u64, speed: f32) {
        let mut guard = self.tasks.lock();
        if let Some(t) = guard.iter_mut().find(|t| t.id == id) {
            t.downloaded_bytes = downloaded;
            t.total_bytes = Some(total);
            t.bytes_per_second = (f64::from(speed.max(0.0)) * 1_048_576.0).round() as u64;
            t.status = DownloadStatus::Downloading;
        }
        drop(guard);
        self.publish();
    }

    pub(crate) fn complete(&self, id: DownloadId) {
        let mut guard = self.tasks.lock();
        if let Some(t) = guard.iter_mut().find(|t| t.id == id) {
            t.status = DownloadStatus::Completed;
            if let Some(tot) = t.total_bytes {
                t.downloaded_bytes = tot;
            }
            let _ = std::fs::write(&t.destination, b"installer-payload");
        }
        drop(guard);
        self.publish();
    }
}

impl DownloadManager for FakeDownloadManager {
    fn enqueue(&self, request: DownloadRequest) -> BoxFuture<'_, Result<(), DownloadFailure>> {
        let mut guard = self.tasks.lock();
        guard.push(DownloadTask {
            id: request.id,
            url: request.url,
            destination: request.destination,
            status: DownloadStatus::Downloading,
            downloaded_bytes: 0,
            total_bytes: Some(1_000_000),
            bytes_per_second: (12.5 * 1_048_576.0) as u64,
        });
        drop(guard);
        self.publish();
        Box::pin(async { Ok(()) })
    }

    fn pause(&self, id: DownloadId) -> BoxFuture<'_, ()> {
        let mut guard = self.tasks.lock();
        if let Some(t) = guard.iter_mut().find(|t| t.id == id) {
            t.status = DownloadStatus::Paused;
            t.bytes_per_second = 0;
        }
        drop(guard);
        self.publish();
        Box::pin(async {})
    }

    fn resume(&self, id: DownloadId) -> BoxFuture<'_, ()> {
        let mut guard = self.tasks.lock();
        if let Some(t) = guard.iter_mut().find(|t| t.id == id) {
            t.status = DownloadStatus::Downloading;
            t.bytes_per_second = 14 * 1_048_576;
        }
        drop(guard);
        self.publish();
        Box::pin(async {})
    }

    fn delete(&self, id: DownloadId) -> BoxFuture<'_, ()> {
        self.tasks.lock().retain(|t| t.id != id);
        self.publish();
        Box::pin(async {})
    }

    fn tasks(&self) -> Vec<DownloadTask> {
        self.tasks.lock().clone()
    }

    fn subscribe(&self) -> watch::Receiver<Arc<[DownloadTask]>> {
        self.tx.subscribe()
    }
}

pub struct FakeInstallerBackend {
    pub installed: AtomicBool,
}

impl FakeInstallerBackend {
    pub(crate) fn new() -> Self {
        Self {
            installed: AtomicBool::new(false),
        }
    }
}

impl InstallerBackend for FakeInstallerBackend {
    fn is_supported(&self, _format: ReleaseFormat) -> bool {
        true
    }

    fn install(&self, _installer_path: &Path, _format: ReleaseFormat) -> Result<(), InstallError> {
        self.installed.store(true, Ordering::Release);
        Ok(())
    }
}

pub(crate) struct FakeFilePicker {
    responses: Mutex<VecDeque<Option<PathBuf>>>,
    specs: Mutex<Vec<OpenFileDialogSpec>>,
}

impl FakeFilePicker {
    pub(crate) fn new() -> Self {
        Self {
            responses: Mutex::new(VecDeque::new()),
            specs: Mutex::new(Vec::new()),
        }
    }

    pub(crate) fn push_response(&self, path: Option<PathBuf>) {
        self.responses.lock().push_back(path);
    }

    pub(crate) fn specs(&self) -> Vec<OpenFileDialogSpec> {
        self.specs.lock().clone()
    }
}

impl FilePicker for FakeFilePicker {
    fn pick_open_file(&self, spec: OpenFileDialogSpec) -> BoxFuture<'_, Option<PathBuf>> {
        self.specs.lock().push(spec);
        let next = self.responses.lock().pop_front().flatten();
        Box::pin(async move { next })
    }
}

pub(crate) struct FakeLocalTranslator;

impl LocalTranslator for FakeLocalTranslator {
    fn translate_batch<'a>(
        &'a self,
        target_language: &'a str,
        items: Vec<(SmolStr, String)>,
    ) -> BoxFuture<'a, Result<Vec<(SmolStr, String)>, SmolStr>> {
        let lang = target_language.to_owned();
        Box::pin(async move {
            Ok(items
                .into_iter()
                .map(|(k, v)| (k, format!("[{lang}] {v}")))
                .collect())
        })
    }
}

pub struct FaultySecretStore {
    inner: InMemorySecretStore,
    pub fail_delete: AtomicBool,
}

impl FaultySecretStore {
    pub(crate) fn new() -> Self {
        Self {
            inner: InMemorySecretStore::new(),
            fail_delete: AtomicBool::new(false),
        }
    }
}

impl SecretStore for FaultySecretStore {
    fn get(&self, key: &SecretKey) -> SecretFuture<'_, Option<Zeroizing<String>>> {
        self.inner.get(key)
    }

    fn set(&self, key: &SecretKey, value: Zeroizing<String>) -> SecretFuture<'_, ()> {
        self.inner.set(key, value)
    }

    fn delete(&self, key: &SecretKey) -> SecretFuture<'_, ()> {
        if self.fail_delete.load(Ordering::Acquire) {
            return Box::pin(async {
                Err(SecretError::Unavailable {
                    reason: SmolStr::new_static("simulated keyring delete failure"),
                })
            });
        }
        self.inner.delete(key)
    }
}

struct HarnessVenueDirectory {
    market: Arc<InMemoryMarketHub>,
    config: Arc<ConfigHub>,
}

impl VenueDirectory for HarnessVenueDirectory {
    fn venues(&self) -> Vec<VenueId> {
        self.market.venues()
    }

    fn venue_state(&self, venue: VenueId) -> VenueLoadState {
        self.market.venue_state(venue)
    }

    fn is_loaded(&self, venue: VenueId) -> bool {
        self.market.is_loaded(venue)
    }

    fn subscribe_states(&self) -> watch::Receiver<Arc<[(VenueId, VenueLoadState)]>> {
        self.market.subscribe_states()
    }

    fn needs_credentials(&self, venue: VenueId) -> bool {
        let venues = &self.config.current().venues;
        if (venue == VenueId::Longbridge && venues.longbridge_has_credentials)
            || (venue == VenueId::Kalshi && venues.kalshi_has_credentials)
        {
            false
        } else {
            self.market.needs_credentials(venue)
        }
    }

    fn load(&self, venue: VenueId) -> BoxFuture<'_, Result<(), MarketError>> {
        let venues = &self.config.current().venues;
        if venue == VenueId::Longbridge && venues.longbridge_has_credentials {
            self.market
                .state
                .write()
                .credentials_needed
                .insert(VenueId::Longbridge, false);
        } else if venue == VenueId::Kalshi && venues.kalshi_has_credentials {
            self.market
                .state
                .write()
                .credentials_needed
                .insert(VenueId::Kalshi, false);
        }
        self.market.load(venue)
    }

    fn cancel_load(&self, venue: VenueId) {
        self.market.cancel_load(venue);
    }

    fn disconnect(&self, venue: VenueId) -> BoxFuture<'_, ()> {
        self.market.disconnect(venue)
    }

    fn probe_idle_venues(&self) {
        self.market.probe_idle_venues();
    }
}

pub(crate) struct ControllableAuthService {
    portal_url: SmolStr,
    session_tx: watch::Sender<AuthSessionState>,
    pending_completion: Mutex<Option<oneshot::Sender<Result<AccountIdentity, KytrixError>>>>,
    start_calls: std::sync::atomic::AtomicUsize,
    cancel_calls: std::sync::atomic::AtomicUsize,
}

impl ControllableAuthService {
    pub(crate) fn new(initial: AuthSessionState) -> Self {
        let (session_tx, _) = watch::channel(initial);
        Self {
            portal_url: SmolStr::new_static("https://account.kytrix.xyz"),
            session_tx,
            pending_completion: Mutex::new(None),
            start_calls: std::sync::atomic::AtomicUsize::new(0),
            cancel_calls: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    pub(crate) fn start_calls(&self) -> usize {
        self.start_calls.load(Ordering::Acquire)
    }

    pub(crate) fn cancel_calls(&self) -> usize {
        self.cancel_calls.load(Ordering::Acquire)
    }

    pub(crate) fn complete_login(&self, outcome: Result<AccountIdentity, KytrixError>) {
        if let Ok(identity) = &outcome {
            let _ = self
                .session_tx
                .send_replace(AuthSessionState::SignedIn(identity.clone()));
        }
        if let Some(tx) = self.pending_completion.lock().take() {
            let _ = tx.send(outcome);
        }
    }
}

impl KytrixAuthService for ControllableAuthService {
    fn session_state(&self) -> AuthSessionState {
        self.session_tx.borrow().clone()
    }

    fn subscribe_session(&self) -> watch::Receiver<AuthSessionState> {
        self.session_tx.subscribe()
    }

    fn account_portal_url(&self) -> &str {
        self.portal_url.as_str()
    }

    fn start_browser_login(
        &self,
    ) -> BoxFuture<'_, Result<(LoginFlowStarted, kytrix_model::ports::LoginCompletion), KytrixError>>
    {
        self.start_calls.fetch_add(1, Ordering::AcqRel);
        let (tx, rx) = oneshot::channel();
        *self.pending_completion.lock() = Some(tx);
        let url = SmolStr::new(format!("{}/login", self.portal_url));
        Box::pin(async move {
            let started = LoginFlowStarted { authorize_url: url };
            let completion: kytrix_model::ports::LoginCompletion = Box::pin(async move {
                match rx.await {
                    Ok(res) => res,
                    Err(_) => Err(KytrixError::Cancelled),
                }
            });
            Ok((started, completion))
        })
    }

    fn cancel_pending_login(&self) {
        self.cancel_calls.fetch_add(1, Ordering::AcqRel);
        if let Some(tx) = self.pending_completion.lock().take() {
            let _ = tx.send(Err(KytrixError::Cancelled));
        }
    }

    fn restore_session(&self) -> BoxFuture<'_, Result<AuthSessionState, KytrixError>> {
        let state = self.session_tx.borrow().clone();
        Box::pin(async move { Ok(state) })
    }

    fn dashboard_handoff_url(&self) -> BoxFuture<'_, Result<SmolStr, KytrixError>> {
        let url = SmolStr::new(format!("{}/account#test", self.portal_url));
        Box::pin(async move { Ok(url) })
    }

    fn sign_out(&self) -> BoxFuture<'_, Result<(), KytrixError>> {
        let _ = self.session_tx.send_replace(AuthSessionState::SignedOut);
        Box::pin(async { Ok(()) })
    }
}

pub(crate) fn encode_solid_png(width: u32, height: u32, rgba: [u8; 4]) -> Bytes {
    let mut pixmap = resvg::tiny_skia::Pixmap::new(width, height).expect("pixmap");
    let color = resvg::tiny_skia::Color::from_rgba8(rgba[0], rgba[1], rgba[2], rgba[3]);
    pixmap.fill(color);
    Bytes::from(pixmap.encode_png().expect("encode png"))
}

pub(crate) fn build_loopback_avatar_store(
    cache_dir: PathBuf,
    allowed_host: SmolStr,
) -> Arc<AvatarMediaStore> {
    let transport = Arc::new(TransportHub::new(TransportPolicy {
        allow_plaintext: true,
        ..TransportPolicy::default()
    }));
    let allowlist: HostAllowlist = Arc::new(move |url| {
        url.scheme() == "http" && url.host_str() == Some(allowed_host.as_str())
    });
    Arc::new(AvatarMediaStore::with_config(
        transport,
        cache_dir,
        AvatarStoreConfig {
            url_allowlist: allowlist,
            ..AvatarStoreConfig::default()
        },
    ))
}

struct HarnessBuildSpec {
    corrupt_config: bool,
    corrupt_hyperliquid_wallets: bool,
    manifest: Option<ReleaseManifest>,
    clock_ts: Timestamp,
    initial_doc: Option<widget::persistence::WorkspacesDocument>,
    custom_avatar_store: Option<Arc<dyn MediaStore>>,
    custom_auth: Option<Arc<dyn KytrixAuthService>>,
}

pub struct TestHarness {
    tmp: TempDir,
    pub rt: tokio::runtime::Runtime,
    pub headless: HeadlessApp,
    pub win_id: WindowId,
    pub shell: ShellApp,
    pub market: Arc<InMemoryMarketHub>,
    pub kytrix: Arc<InMemoryKytrixHub>,
    pub secrets: Arc<FaultySecretStore>,
    pub downloads: Arc<FakeDownloadManager>,
    pub installer: Arc<FakeInstallerBackend>,
    pub file_picker: Arc<FakeFilePicker>,
    pub audio: MemoryAudioController,
    pub market_ws_tx: watch::Sender<Arc<[data_core::ws_metrics::WsConnectionMetrics]>>,
    pub kytrix_ws_tx: watch::Sender<Option<data_core::ws_metrics::WsConnectionMetrics>>,
    clock: Arc<Mutex<Timestamp>>,
}

impl TestHarness {
    pub(crate) fn build(
        corrupt_config: bool,
        manifest: Option<ReleaseManifest>,
        clock_ts: Timestamp,
    ) -> Self {
        Self::build_with_workspaces(corrupt_config, manifest, clock_ts, None)
    }

    pub(crate) fn build_with_workspaces(
        corrupt_config: bool,
        manifest: Option<ReleaseManifest>,
        clock_ts: Timestamp,
        workspace_count: Option<usize>,
    ) -> Self {
        let initial_doc = workspace_count.map(|count| {
            let mut entries = Vec::with_capacity(count);
            for idx in 1..=count {
                entries.push(widget::persistence::WorkspaceEntry {
                    id: widget::persistence::WorkspaceId::generate(),
                    name: format_smolstr!("Workspace {idx}"),
                    layout: widget::persistence::WorkspaceLayout::Pane {
                        pane: widget::persistence::PaneSpec::empty(),
                    },
                });
            }
            widget::persistence::WorkspacesDocument {
                schema_version: widget::persistence::WORKSPACES_SCHEMA_VERSION,
                active: entries.first().map(|e| e.id.clone()),
                entries,
                widget_defaults: Default::default(),
            }
        });
        Self::build_with_document(corrupt_config, manifest, clock_ts, initial_doc)
    }

    pub(crate) fn build_with_document(
        corrupt_config: bool,
        manifest: Option<ReleaseManifest>,
        clock_ts: Timestamp,
        initial_doc: Option<widget::persistence::WorkspacesDocument>,
    ) -> Self {
        Self::build_with_setup(corrupt_config, manifest, clock_ts, initial_doc, |_| {})
    }

    pub(crate) fn build_with_setup(
        corrupt_config: bool,
        manifest: Option<ReleaseManifest>,
        clock_ts: Timestamp,
        initial_doc: Option<widget::persistence::WorkspacesDocument>,
        setup_market: impl FnOnce(&InMemoryMarketHub),
    ) -> Self {
        let tmp = TempDir::new().expect("tempdir");
        Self::build_in_dir(
            tmp,
            HarnessBuildSpec {
                corrupt_config,
                corrupt_hyperliquid_wallets: false,
                manifest,
                clock_ts,
                initial_doc,
                custom_avatar_store: None,
                custom_auth: None,
            },
            setup_market,
        )
    }

    pub(crate) fn build_with_corrupt_hyperliquid_wallets(clock_ts: Timestamp) -> Self {
        let tmp = TempDir::new().expect("tempdir");
        Self::build_in_dir(
            tmp,
            HarnessBuildSpec {
                corrupt_config: false,
                corrupt_hyperliquid_wallets: true,
                manifest: None,
                clock_ts,
                initial_doc: None,
                custom_avatar_store: None,
                custom_auth: None,
            },
            |_| {},
        )
    }

    pub(crate) fn build_with_avatar_store(
        manifest: Option<ReleaseManifest>,
        clock_ts: Timestamp,
        avatar_store: Arc<dyn MediaStore>,
    ) -> Self {
        let tmp = TempDir::new().expect("tempdir");
        Self::build_in_dir(
            tmp,
            HarnessBuildSpec {
                corrupt_config: false,
                corrupt_hyperliquid_wallets: false,
                manifest,
                clock_ts,
                initial_doc: None,
                custom_avatar_store: Some(avatar_store),
                custom_auth: None,
            },
            |_| {},
        )
    }

    pub(crate) fn build_with_auth(clock_ts: Timestamp, auth: Arc<dyn KytrixAuthService>) -> Self {
        let tmp = TempDir::new().expect("tempdir");
        Self::build_in_dir(
            tmp,
            HarnessBuildSpec {
                corrupt_config: false,
                corrupt_hyperliquid_wallets: false,
                manifest: None,
                clock_ts,
                initial_doc: None,
                custom_avatar_store: None,
                custom_auth: Some(auth),
            },
            |_| {},
        )
    }

    fn build_in_dir(
        tmp: TempDir,
        spec: HarnessBuildSpec,
        setup_market: impl FnOnce(&InMemoryMarketHub),
    ) -> Self {
        let HarnessBuildSpec {
            corrupt_config,
            corrupt_hyperliquid_wallets,
            manifest,
            clock_ts,
            initial_doc,
            custom_avatar_store,
            custom_auth,
        } = spec;
        let cfg_path = tmp.path().join("config.json");
        let ws_path = tmp.path().join("workspaces.json");
        let hl_wallets_path = tmp.path().join("hyperliquid_wallets.json");
        if corrupt_config {
            std::fs::write(&cfg_path, "{broken json!!!").expect("write corrupt config");
        }
        if corrupt_hyperliquid_wallets {
            std::fs::write(&hl_wallets_path, "{broken hl wallets!!!")
                .expect("write corrupt hyperliquid wallets");
        }
        if let Some(doc) = initial_doc {
            std::fs::write(
                &ws_path,
                serde_json::to_string_pretty(&doc).expect("serialize workspaces"),
            )
            .expect("write workspaces");
        }

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("tokio runtime");
        let handle = rt.handle().clone();

        let secrets = Arc::new(FaultySecretStore::new());
        let (config_hub, config_recovery) =
            ConfigHub::open_at(cfg_path, Arc::clone(&secrets) as Arc<dyn SecretStore>)
                .expect("config hub");
        let config = Arc::new(config_hub);

        let market = Arc::new(InMemoryMarketHub::new());
        setup_market(&market);
        let kytrix = Arc::new(InMemoryKytrixHub::new());
        let downloads = Arc::new(FakeDownloadManager::new());
        let fetcher: Arc<dyn ReleaseFetcher> =
            Arc::new(FakeReleaseFetcher::with_manifest(manifest));
        let installer = Arc::new(FakeInstallerBackend::new());
        let file_picker = Arc::new(FakeFilePicker::new());
        let updater = UpdaterController::new(
            handle.clone(),
            Version::new(0, 0, 3),
            fetcher,
            Arc::clone(&downloads) as Arc<dyn DownloadManager>,
            Arc::clone(&installer) as Arc<dyn InstallerBackend>,
        );
        let ai_translator = SwappableLocalTranslator::new(handle.clone(), Arc::clone(&config));
        let audio_backend = Arc::new(MemoryAudioBackend::new());
        let audio_ctrl = audio_backend.controller();
        let audio = Arc::new(
            AudioHub::new(
                audio_backend as Arc<dyn AudioOutputBackend>,
                Vec::new(),
                audio_policy_from_settings(&config.current().audio),
            )
            .expect("audio hub")
            .with_cue_recording(),
        );
        let audio_sync = Arc::clone(&audio);
        let mut audio_rx = config.subscribe_audio();
        handle.spawn(async move {
            while audio_rx.changed().await.is_ok() {
                let snap = audio_rx.borrow_and_update().clone();
                audio_sync.apply_policy(&audio_policy_from_settings(&snap.settings));
            }
        });
        let (market_ws_tx, market_ws_metrics) = watch::channel(Arc::from(Vec::<
            data_core::ws_metrics::WsConnectionMetrics,
        >::new()));
        let (kytrix_ws_tx, kytrix_ws_metrics) = watch::channel(None);

        let venue_directory: Arc<dyn VenueDirectory> = Arc::new(HarnessVenueDirectory {
            market: Arc::clone(&market),
            config: Arc::clone(&config),
        });

        let clock = Arc::new(Mutex::new(clock_ts));
        let clock_reader = Arc::clone(&clock);
        let auth = custom_auth.unwrap_or_else(|| Arc::clone(&kytrix) as Arc<dyn KytrixAuthService>);
        let avatar_store =
            custom_avatar_store.unwrap_or_else(|| Arc::clone(&kytrix) as Arc<dyn MediaStore>);
        let services = ShellServices {
            runtime: handle,
            clock: Arc::new(move || *clock_reader.lock()),
            local_time_zone: TimeZone::UTC,
            config,
            config_recovery,
            workspaces_path: ws_path,
            hyperliquid_wallets_path: hl_wallets_path,
            secrets: Arc::clone(&secrets) as Arc<dyn SecretStore>,
            transport: None,
            venue_directory,
            catalog: Arc::clone(&market) as Arc<dyn CatalogReader>,
            market_data: Arc::clone(&market) as Arc<dyn MarketDataSource>,
            hl_wallet: Arc::clone(&market) as Arc<dyn HyperliquidWalletSource>,
            auth,
            kytrix_data: Arc::clone(&kytrix) as Arc<dyn KytrixDataSource>,
            media_store: Arc::clone(&kytrix) as Arc<dyn MediaStore>,
            avatar_store,
            market_calendar: Arc::clone(&kytrix) as Arc<dyn MarketCalendarSource>,
            downloads: Arc::clone(&downloads) as Arc<dyn DownloadManager>,
            updater,
            ai_translator,
            audio,
            file_picker: Arc::clone(&file_picker) as Arc<dyn FilePicker>,
            market_ws_metrics,
            kytrix_ws_metrics,
        };

        let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
        let win_id = headless
            .create_window(
                "Kytrix Test",
                LogicalSize::new(px(1024.0), px(640.0)),
                ScaleFactor::ONE,
            )
            .expect("headless window");
        let dispatcher = Dispatcher::new();
        let canvas_cap = headless.canvas_capability();
        let shell = {
            let (win, reactive) = headless
                .window_and_reactive_mut(win_id)
                .expect("window + reactive");
            ShellApp::mount(win, reactive, services, dispatcher, None, canvas_cap)
        };

        let mut h = Self {
            tmp,
            rt,
            headless,
            win_id,
            shell,
            market,
            kytrix,
            secrets,
            downloads,
            installer,
            file_picker,
            audio: audio_ctrl,
            market_ws_tx,
            kytrix_ws_tx,
            clock,
        };
        h.step_ms(16.0);
        h
    }

    pub(crate) fn restart_with(mut self, setup_market: impl FnOnce(&InMemoryMarketHub)) -> Self {
        let clock_ts = *self.clock.lock();
        self.shell.shutdown();
        drop(self.shell);
        drop(self.headless);
        Self::build_in_dir(
            self.tmp,
            HarnessBuildSpec {
                corrupt_config: false,
                corrupt_hyperliquid_wallets: false,
                manifest: None,
                clock_ts,
                initial_doc: None,
                custom_avatar_store: None,
                custom_auth: None,
            },
            setup_market,
        )
    }

    pub(crate) fn resize(&mut self, width: f32, height: f32) {
        self.headless.resize_window(
            self.win_id,
            LogicalSize::new(px(width), px(height)),
            ScaleFactor::ONE,
        );
        for _ in 0..4 {
            self.step_ms(16.0);
        }
    }

    pub(crate) fn step_ms(&mut self, dt_ms: f64) -> bool {
        let anim = {
            let (win, reactive) = self
                .headless
                .window_and_reactive_mut(self.win_id)
                .expect("window");
            self.shell.tick_frame(win, reactive, dt_ms / 1000.0)
        };
        self.headless
            .step_window(self.win_id, dt_ms)
            .expect("step window");
        anim
    }

    pub(crate) fn key_down(&mut self, code: KeyCode, modifiers: Modifiers) -> bool {
        let input = InputKind::Key {
            code,
            state: KeyState::Down,
            modifiers,
            repeat: false,
            text: None,
        };
        let (win, reactive) = self
            .headless
            .window_and_reactive_mut(self.win_id)
            .expect("window");
        self.shell.handle_input(win, reactive, &input)
    }

    pub(crate) fn type_text(&mut self, text: &str) {
        let input = InputKind::Key {
            code: KeyCode::KeyA,
            state: KeyState::Down,
            modifiers: Modifiers::default(),
            repeat: false,
            text: Some(SmolStr::new(text)),
        };
        let (win, reactive) = self
            .headless
            .window_and_reactive_mut(self.win_id)
            .expect("window");
        let _ = self.shell.handle_input(win, reactive, &input);
    }

    pub(crate) fn set_clock(&self, ts: Timestamp) {
        *self.clock.lock() = ts;
    }

    pub(crate) fn node_center(&self, node: NodeId) -> LogicalPoint {
        let rect = self
            .headless
            .window(self.win_id)
            .expect("win")
            .node_geometry(node)
            .expect("node geometry")
            .world_rect;
        LogicalPoint::new(
            px(rect.origin.x.0 + rect.size.width.0 * 0.5),
            px(rect.origin.y.0 + rect.size.height.0 * 0.5),
        )
    }

    pub(crate) fn move_pointer(&mut self, position: LogicalPoint) {
        let (win, reactive) = self
            .headless
            .window_and_reactive_mut(self.win_id)
            .expect("window");
        let _ = self.shell.handle_input(
            win,
            reactive,
            &InputKind::PointerMove {
                position,
                modifiers: Modifiers::default(),
            },
        );
    }

    pub(crate) fn pointer_down(&mut self, position: LogicalPoint) {
        let (win, reactive) = self
            .headless
            .window_and_reactive_mut(self.win_id)
            .expect("window");
        let _ = self.shell.handle_input(
            win,
            reactive,
            &InputKind::PointerDown {
                position,
                button: PointerButton::Primary,
                modifiers: Modifiers::default(),
            },
        );
    }

    pub(crate) fn pointer_up(&mut self, position: LogicalPoint) {
        let (win, reactive) = self
            .headless
            .window_and_reactive_mut(self.win_id)
            .expect("window");
        let _ = self.shell.handle_input(
            win,
            reactive,
            &InputKind::PointerUp {
                position,
                button: PointerButton::Primary,
                modifiers: Modifiers::default(),
            },
        );
    }

    pub(crate) fn click_point(&mut self, position: LogicalPoint) {
        self.move_pointer(position);
        self.pointer_down(position);
        self.pointer_up(position);
    }

    pub(crate) fn click_node(&mut self, node: NodeId) {
        let center = self.node_center(node);
        self.click_point(center);
    }

    pub(crate) fn collect_subtree_texts(&self, root: NodeId) -> Vec<(NodeId, SmolStr)> {
        let win = self.headless.window(self.win_id).expect("win");
        let mut stack = vec![root];
        let mut out = Vec::new();
        while let Some(node) = stack.pop() {
            if let Some(content) = win.text_content(node) {
                out.push((node, content.text.clone()));
            }
            for child in win.children(node) {
                stack.push(child);
            }
        }
        out
    }

    pub(crate) fn sync_config(&mut self) {
        let (win, reactive) = self
            .headless
            .window_and_reactive_mut(self.win_id)
            .expect("window");
        self.shell.sync_theme_and_locale(win, reactive);
    }

    pub(crate) fn wait_until(&mut self, max: Duration, mut pred: impl FnMut(&mut Self) -> bool) {
        let start = std::time::Instant::now();
        while start.elapsed() < max {
            self.step_ms(16.0);
            if pred(self) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("condition not satisfied within {:?}", max);
    }
}

pub(crate) fn spot_caps() -> CapabilitySet {
    CapabilitySet::EMPTY
        .with(CapabilityId::Candlesticks)
        .with(CapabilityId::OrderBook)
        .with(CapabilityId::MarketTrade)
        .with(CapabilityId::Tickers)
}

pub(crate) fn perp_caps() -> CapabilitySet {
    spot_caps()
        .with(CapabilityId::OpenInterest)
        .with(CapabilityId::ForceOrder)
}

pub(crate) fn make_listing(
    route: VenueRoute,
    native_symbol: &str,
    base: &str,
    kind: InstrumentKind,
) -> ListingInfo {
    let instrument = match kind {
        InstrumentKind::Perpetual => Instrument::Perpetual {
            base: SmolStr::new(base),
            quote: SmolStr::new_static("USDT"),
            settle: SmolStr::new_static("USDT"),
        },
        _ => Instrument::Spot {
            base: SmolStr::new(base),
            quote: SmolStr::new_static("USDT"),
            disambiguator: None,
        },
    };
    ListingInfo::new(
        instrument.listing_key(route),
        instrument,
        SmolStr::new(native_symbol),
        parse_decimal("0.01").expect("dec"),
        parse_decimal("0.001").expect("dec"),
        QuantityKind::BaseUnits,
        if kind == InstrumentKind::Perpetual {
            perp_caps()
        } else {
            spot_caps()
        },
    )
    .with_contract_size(
        (kind == InstrumentKind::Perpetual).then(|| parse_decimal("1").expect("dec")),
    )
}

pub(crate) fn find_node_by_a11y_label(win: &Window, root: NodeId, label: &str) -> Option<NodeId> {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if win.a11y_label(node) == Some(label) {
            return Some(node);
        }
        stack.extend(win.children(node));
    }
    None
}

pub(crate) fn is_descendant(win: &Window, mut node: NodeId, anc: NodeId) -> bool {
    loop {
        if node == anc {
            return true;
        }
        let Some(p) = win.parent(node) else {
            return false;
        };
        node = p;
    }
}

pub(crate) fn find_visible_button_by_text(
    win: &Window,
    root: NodeId,
    label: &str,
) -> Option<NodeId> {
    for n in widget::headless::assertions::dom_nodes(win) {
        if !n.visible
            || n.a11y_role != Some(accesskit::Role::Button)
            || !is_descendant(win, n.id, root)
        {
            continue;
        }
        if n.a11y_label.as_deref() == Some(label) {
            return Some(n.id);
        }
        let mut text_stack = vec![n.id];
        while let Some(t) = text_stack.pop() {
            if win
                .text_content(t)
                .is_some_and(|c| c.text.as_str() == label)
            {
                return Some(n.id);
            }
            text_stack.extend(win.children(t));
        }
    }
    None
}

pub(crate) fn assert_color_close(actual: Color, expected: Color) {
    let a = actual.to_srgb_u8();
    let e = expected.to_srgb_u8();
    for i in 0..4 {
        assert!(
            a[i].abs_diff(e[i]) <= 4,
            "color mismatch channel {i}: actual={a:?}, expected={e:?}"
        );
    }
}

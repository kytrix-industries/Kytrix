use std::{path::PathBuf, sync::Arc};

use ahash::AHashMap;
use audio::{hub::AudioHub, types::AudioPolicyConfig};
use config::{
    hub::ConfigHub,
    schema::{
        AppConfig, AudioSettings, MarketColorScheme, NetworkSettings, ProxyProtocol, ProxyRoute,
    },
    secret::{KeyringSecretStore, SecretKey, SecretStore},
    storage::RecoveryInfo,
};
use data_core::{
    download::{BoxFuture, DownloadManager, ReleaseFetcher},
    ws_metrics::WsConnectionMetrics,
};
use download::{provider::DownloadProvider, release::HttpReleaseFetcher};
use jiff::{Timestamp, tz::TimeZone};
use kytrix_client::{
    auth::service::AuthClient,
    avatar::AvatarMediaStore,
    endpoints::{KytrixEndpoints, ROUTE_ACCOUNT, ROUTE_KYTRIX},
    media::XMediaStore,
    publish::calendar::MarketCalendarStore,
    ws::client::KytrixClient,
};
use kytrix_model::ports::{KytrixAuthService, KytrixDataSource, MarketCalendarSource, MediaStore};
use market_model::{
    ports::{CatalogReader, HyperliquidWalletSource, MarketDataSource, VenueDirectory},
    venue::VenueId,
};
use market_runtime::{adapter::VenueAdapter, hub::MarketHub, ws_pool::ReconnectPolicy};
use parking_lot as _;
use platform_audio::{api::NullAudioBackend, native::NativeAudioBackend};
use platform_desktop_window::file_dialog::{OpenFileDialogSpec, open_file_dialog};
use semver::Version;
use smol_str::SmolStr;
use tokio::{runtime::Handle, sync::watch};
use transport::{
    hub::{TransportHub, TransportPolicy},
    proxy::router::{ProxyAuth, ProxyEndpoint, ProxyRule, ProxyTable, RouteKey, Socks5Endpoint},
};
use ui::theme::{MarketColorScheme as KitMarketColorScheme, ThemeConfig};
use venue_binance::adapter::BinanceAdapter;
use venue_hyperliquid::adapter::HyperliquidAdapter;
use venue_kalshi::adapter::KalshiAdapter;
use venue_longbridge::adapter::LongbridgeAdapter;
use venue_okx::adapter::OkxAdapter;
use venue_polymarket::adapter::PolymarketAdapter;
use zeroize::Zeroizing;

use crate::{
    app::ai_runtime::SwappableLocalTranslator,
    updater::{
        controller::{ROUTE_UPDATER, UpdaterController},
        install::{InstallerBackend, NativeInstallerBackend},
    },
};

pub const ROUTE_BINANCE: &str = "venue:binance";
pub const ROUTE_OKX: &str = "venue:okx";
pub const ROUTE_HYPERLIQUID: &str = "venue:hyperliquid";
pub const ROUTE_LONGBRIDGE: &str = "venue:longbridge";
pub const ROUTE_LONGBRIDGE_SYMDIR: &str = "venue:longbridge:symdir";
pub const ROUTE_POLYMARKET: &str = "venue:polymarket";
pub const ROUTE_KALSHI: &str = "venue:kalshi";
pub const ROUTE_MODEL_DOWNLOAD: &str = "model_download";

pub trait FilePicker: Send + Sync {
    fn pick_open_file(&self, spec: OpenFileDialogSpec) -> BoxFuture<'_, Option<PathBuf>>;
}

pub struct DesktopFilePicker {
    runtime: Handle,
}

impl DesktopFilePicker {
    pub const fn new(runtime: Handle) -> Self {
        Self { runtime }
    }
}

impl FilePicker for DesktopFilePicker {
    fn pick_open_file(&self, spec: OpenFileDialogSpec) -> BoxFuture<'_, Option<PathBuf>> {
        let runtime = self.runtime.clone();
        Box::pin(async move {
            runtime
                .spawn_blocking(move || open_file_dialog(&spec))
                .await
                .ok()
                .flatten()
        })
    }
}

#[derive(Clone)]
pub struct ShellServices {
    pub runtime: Handle,
    pub clock: Arc<dyn Fn() -> Timestamp + Send + Sync>,
    pub local_time_zone: TimeZone,
    pub config: Arc<ConfigHub>,
    pub config_recovery: Option<RecoveryInfo>,
    pub workspaces_path: PathBuf,
    pub hyperliquid_wallets_path: PathBuf,
    pub secrets: Arc<dyn SecretStore>,
    pub transport: Option<Arc<TransportHub>>,
    pub venue_directory: Arc<dyn VenueDirectory>,
    pub catalog: Arc<dyn CatalogReader>,
    pub market_data: Arc<dyn MarketDataSource>,
    pub hl_wallet: Arc<dyn HyperliquidWalletSource>,
    pub auth: Arc<dyn KytrixAuthService>,
    pub kytrix_data: Arc<dyn KytrixDataSource>,
    pub media_store: Arc<dyn MediaStore>,
    pub avatar_store: Arc<dyn MediaStore>,
    pub market_calendar: Arc<dyn MarketCalendarSource>,
    pub downloads: Arc<dyn DownloadManager>,
    pub updater: Arc<UpdaterController>,
    pub ai_translator: Arc<SwappableLocalTranslator>,
    pub audio: Arc<AudioHub>,
    pub file_picker: Arc<dyn FilePicker>,
    pub market_ws_metrics: watch::Receiver<Arc<[WsConnectionMetrics]>>,
    pub kytrix_ws_metrics: watch::Receiver<Option<WsConnectionMetrics>>,
}

pub fn build_production_services(
    runtime: Handle,
) -> Result<ShellServices, config::error::ConfigError> {
    let secrets: Arc<dyn SecretStore> = Arc::new(KeyringSecretStore::new(runtime.clone()));
    let (config_hub, config_recovery) =
        ConfigHub::open_at(config::paths::config_file(), Arc::clone(&secrets))?;
    let config = Arc::new(config_hub);

    let transport = Arc::new(TransportHub::new(TransportPolicy {
        allow_plaintext: !cfg!(feature = "production"),
        ..TransportPolicy::default()
    }));

    let net_initial = config.current().network.clone();
    let rt_sync = runtime.clone();
    let transport_sync = Arc::clone(&transport);
    let secrets_sync = Arc::clone(&secrets);
    let mut net_rx = config.subscribe_network();
    rt_sync.spawn(async move {
        let initial_table = build_proxy_table(&net_initial, secrets_sync.as_ref()).await;
        transport_sync.router().update_table(initial_table);
        while net_rx.changed().await.is_ok() {
            let snap = net_rx.borrow_and_update().clone();
            let next_table = build_proxy_table(&snap.settings, secrets_sync.as_ref()).await;
            let outcome = transport_sync.router().update_table(next_table);
            if outcome.changed {
                transport_sync.evict_stale();
            }
        }
    });

    let adapters: Vec<Arc<dyn VenueAdapter>> = vec![
        Arc::new(BinanceAdapter::new()),
        Arc::new(OkxAdapter::new()),
        Arc::new(HyperliquidAdapter::new()),
        Arc::new(LongbridgeAdapter::new()),
        Arc::new(PolymarketAdapter::new()),
        Arc::new(KalshiAdapter::new()),
    ];
    let market_hub = Arc::new(MarketHub::new(
        runtime.clone(),
        Arc::clone(&transport),
        config.subscribe_venues(),
        Arc::clone(&secrets),
        adapters,
        ReconnectPolicy::default(),
    ));
    let market_ws_metrics = market_hub.subscribe_ws_metrics();

    let endpoints = KytrixEndpoints::default_for_build();
    let auth_client = Arc::new(AuthClient::new(
        endpoints.clone(),
        Arc::clone(&transport),
        Arc::clone(&secrets),
        runtime.clone(),
    ));
    let kytrix_client = Arc::new(KytrixClient::new(
        Arc::clone(&auth_client),
        Arc::clone(&transport),
        endpoints.clone(),
        runtime.clone(),
    ));
    let kytrix_ws_metrics = kytrix_client.subscribe_ws_metrics();
    let media_store: Arc<dyn MediaStore> = Arc::new(XMediaStore::new(Arc::clone(&transport)));
    let avatar_store: Arc<dyn MediaStore> = Arc::new(AvatarMediaStore::new(Arc::clone(&transport)));
    let market_calendar: Arc<dyn MarketCalendarSource> = Arc::new(MarketCalendarStore::new(
        endpoints,
        Arc::clone(&transport),
        runtime.clone(),
    ));

    let downloads: Arc<dyn DownloadManager> = Arc::new(DownloadProvider::new(
        runtime.clone(),
        Arc::clone(&transport),
    ));
    let release_fetcher: Arc<dyn ReleaseFetcher> = Arc::new(HttpReleaseFetcher::with_default_url(
        Arc::clone(&transport),
        RouteKey::new_static(ROUTE_UPDATER),
    ));
    let installer: Arc<dyn InstallerBackend> = Arc::new(NativeInstallerBackend);
    let version =
        Version::parse(env!("CARGO_PKG_VERSION")).unwrap_or_else(|_| Version::new(0, 0, 1));
    let updater = UpdaterController::new(
        runtime.clone(),
        version,
        release_fetcher,
        Arc::clone(&downloads),
        installer,
    );
    let ai_translator = SwappableLocalTranslator::new(runtime.clone(), Arc::clone(&config));
    let initial_audio_policy = audio_policy_from_settings(&config.current().audio);
    let audio_hub = match AudioHub::new(
        Arc::new(NativeAudioBackend::new()),
        Vec::new(),
        initial_audio_policy.clone(),
    ) {
        Ok(hub) => hub,
        Err(err) => {
            log::warn!("failed to initialize native audio hub: {err}; falling back to null");
            AudioHub::new(Arc::new(NullAudioBackend), Vec::new(), initial_audio_policy)
                .expect("null audio hub")
        }
    };
    let audio = Arc::new(audio_hub);
    let audio_sync = Arc::clone(&audio);
    let mut audio_rx = config.subscribe_audio();
    runtime.spawn(async move {
        while audio_rx.changed().await.is_ok() {
            let snap = audio_rx.borrow_and_update().clone();
            audio_sync.apply_policy(&audio_policy_from_settings(&snap.settings));
        }
    });

    let auth_restore = Arc::clone(&auth_client);
    runtime.spawn(async move {
        let _ = auth_restore.restore_session().await;
    });

    let file_picker: Arc<dyn FilePicker> = Arc::new(DesktopFilePicker::new(runtime.clone()));

    Ok(ShellServices {
        runtime,
        clock: Arc::new(Timestamp::now),
        local_time_zone: TimeZone::system(),
        config,
        config_recovery,
        workspaces_path: config::paths::workspaces_file(),
        hyperliquid_wallets_path: config::paths::config_dir().join("hyperliquid_wallets.json"),
        secrets,
        transport: Some(transport),
        venue_directory: Arc::clone(&market_hub) as Arc<dyn VenueDirectory>,
        catalog: Arc::clone(&market_hub) as Arc<dyn CatalogReader>,
        market_data: Arc::clone(&market_hub) as Arc<dyn MarketDataSource>,
        hl_wallet: market_hub as Arc<dyn HyperliquidWalletSource>,
        auth: auth_client as Arc<dyn KytrixAuthService>,
        kytrix_data: kytrix_client as Arc<dyn KytrixDataSource>,
        media_store,
        avatar_store,
        market_calendar,
        downloads,
        updater,
        ai_translator,
        audio,
        file_picker,
        market_ws_metrics,
        kytrix_ws_metrics,
    })
}

pub async fn build_proxy_table(
    settings: &NetworkSettings,
    secrets: &dyn SecretStore,
) -> ProxyTable {
    let mut passwords: AHashMap<SmolStr, Zeroizing<String>> =
        AHashMap::with_capacity(settings.proxies.len());
    for (name, cfg) in &settings.proxies {
        if cfg.has_password
            && let Ok(Some(pw)) = secrets.get(&SecretKey::ProxyPassword(name.clone())).await
        {
            passwords.insert(name.clone(), pw);
        }
    }

    let default = resolve_rule(&settings.default_route, settings, &passwords);
    let mut overrides = AHashMap::with_capacity(settings.route_overrides.len());
    for (key, route) in &settings.route_overrides {
        overrides.insert(
            RouteKey::new(key.clone()),
            resolve_rule(route, settings, &passwords),
        );
    }

    ProxyTable { default, overrides }
}

fn resolve_rule(
    route: &ProxyRoute,
    settings: &NetworkSettings,
    passwords: &AHashMap<SmolStr, Zeroizing<String>>,
) -> ProxyRule {
    match route {
        ProxyRoute::Direct => ProxyRule::Direct,
        ProxyRoute::System => ProxyRule::System,
        ProxyRoute::Named { name } => {
            let Some(cfg) = settings.proxies.get(name) else {
                return ProxyRule::Direct;
            };
            let auth = cfg.username.as_ref().map(|user| {
                ProxyAuth::from_zeroizing(
                    user.clone(),
                    passwords.get(name).cloned().unwrap_or_default(),
                )
            });
            match cfg.protocol {
                ProxyProtocol::Http => ProxyRule::Http(ProxyEndpoint {
                    host: cfg.host.clone(),
                    port: cfg.port,
                    auth,
                }),
                ProxyProtocol::Socks5 => ProxyRule::Socks5(Socks5Endpoint {
                    host: cfg.host.clone(),
                    port: cfg.port,
                    auth,
                    resolve_dns_at_remote: cfg.resolve_dns_at_remote,
                }),
            }
        }
    }
}

pub fn audio_policy_from_settings(settings: &AudioSettings) -> AudioPolicyConfig {
    AudioPolicyConfig {
        muted: settings.muted,
        master_volume: settings.master_volume,
        alerts_volume: settings.alerts_volume,
        cue_overrides: settings.cue_overrides.clone(),
    }
}

pub fn theme_config_from_app_config(cfg: &AppConfig) -> ThemeConfig {
    let market_scheme = match cfg.market_color_scheme {
        MarketColorScheme::International => KitMarketColorScheme::International,
        MarketColorScheme::Asia => KitMarketColorScheme::Asia,
    };
    ThemeConfig {
        market_scheme,
        reduce_motion: cfg.reduce_motion,
    }
}

pub fn venue_display_name(venue: VenueId, tr: &i18n::translate::Translate) -> SmolStr {
    let key = match venue {
        VenueId::Binance => "venue.binance",
        VenueId::Okx => "venue.okx",
        VenueId::Hyperliquid => "venue.hyperliquid",
        VenueId::Longbridge => "venue.longbridge",
        VenueId::Polymarket => "venue.polymarket",
        VenueId::Kalshi => "venue.kalshi",
    };
    tr.try_text(key)
        .unwrap_or_else(|| SmolStr::new_static(venue.as_str()))
}

pub const ROUTE_GROUP_KYTRIX_CLOUD: &[&str] = &[ROUTE_ACCOUNT, ROUTE_KYTRIX];
pub const ROUTE_GROUP_LONGBRIDGE: &[&str] = &[ROUTE_LONGBRIDGE, ROUTE_LONGBRIDGE_SYMDIR];

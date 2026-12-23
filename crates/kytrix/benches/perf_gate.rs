use std::{
    convert::Infallible,
    hint::black_box,
    net::SocketAddr,
    path::Path,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering},
    },
    task::{Context, Poll},
    time::{Duration, Instant},
};

use audio::{hub::AudioHub, types::AudioPolicyConfig};
use bytes::Bytes;
use config::{
    hub::{ConfigHub, NetworkSnapshot, PinnedMarketsSnapshot, VenuesSnapshot},
    schema::{
        AppConfig, DEFAULT_PINNED_MARKETS, NamedProxyConfig, NetworkSettings, ProxyProtocol,
        ProxyRoute, VenueSettings,
    },
    secret::{InMemorySecretStore, SecretStore},
};
use data_core::{
    decimal::parse_decimal,
    download::{
        BoxFuture, DownloadFailure, DownloadId, DownloadManager, DownloadRequest, DownloadStatus,
        DownloadTask, ReleaseFetchError, ReleaseFetcher, ReleaseFormat, ReleaseManifest,
    },
    time::UnixMillis,
    ws_metrics::{WsConnectionMetrics, WsConnectionState, WsMetricKind},
};
use futures::{SinkExt, StreamExt};
use http::HeaderMap;
use hyper::{
    body::{Body, Frame as HyperFrame, Incoming, SizeHint},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use jiff::{Timestamp, tz::TimeZone};
use kytrix::{
    app::{
        ai_runtime::{AiModelRuntimeState, SwappableLocalTranslator},
        avatar::AvatarController,
        services::{FilePicker, ROUTE_BINANCE, ShellServices},
        shell::ShellApp,
    },
    chrome::{
        kytrix_popover::{KytrixPopover, KytrixPopoverInput},
        statusbar::{STATUSBAR_HEIGHT, StatusBar, StatusBarSources},
        titlebar::{TITLEBAR_HEIGHT, TitleBar, TitleBarState},
        workspace_popover::{WorkspacePopover, WorkspacePopoverInput},
    },
    selector::{prediction::PredictionSelector, trading::TradingSelector},
    settings::{
        modal::{SettingsContext, SettingsModal},
        search::SettingsPageId,
    },
    updater::{
        controller::{UpdaterController, UpdaterPhase},
        install::{InstallError, InstallerBackend},
    },
};
use kytrix_model::{
    memory::InMemoryKytrixHub,
    ports::{KytrixAuthService, KytrixDataSource, MarketCalendarSource, MediaStore},
    session::{AccountIdentity, AuthSessionState, LinkedIdentity, OAuthProvider, PlanCode},
};
use market_model::{
    error::{MarketError, VenueLoadState},
    instrument::{
        CatalogSnapshot, Instrument, InstrumentKind, InstrumentSelection, ListingInfo, ListingKey,
        ListingStatus, QuantityKind,
    },
    market::{Adjustment, TimeFrame},
    memory::InMemoryMarketHub,
    ports::{CatalogReader, HyperliquidWalletSource, MarketDataSource, VenueDirectory},
    prediction::{
        PredictionCategory, PredictionEventCard, PredictionEventRef, PredictionEventsPage,
        PredictionOptionSummary,
    },
    venue::{
        BINANCE_SPOT, BINANCE_USD_M_PERP, CapabilityId, CapabilitySet, HYPERLIQUID_CORE_PERP,
        LONGBRIDGE_US, OKX_SPOT, OKX_SWAP, POLYMARKET_PREDICT, ScopeDescriptor, VenueId,
        VenueRoute,
    },
};
use market_runtime::{
    adapter::{
        HyperliquidWalletAdapter, LoadedCatalog, MarketFeedAdapter, PerpStatsAdapter,
        PredictionAdapter, VenueAdapter, VenueContext,
    },
    hub::MarketHub,
    ws_pool::{ReconnectPolicy, WsConnKey, WsConnectionPool},
};
use parking_lot::Mutex;
use platform_audio::api::NullAudioBackend;
use platform_desktop_window::file_dialog::OpenFileDialogSpec;
use semver::Version;
use smol_str::{SmolStr, format_smolstr};
use tempfile::TempDir;
use tokio::{net::TcpListener, runtime::Handle, sync::watch};
use tokio_util::sync::CancellationToken;
use transport::{
    error::TransportError,
    http::HttpProfile,
    hub::{TransportHub, TransportPolicy},
    proxy::router::{
        ProxyEndpoint, ProxyRouter, ProxyRule, ProxyTable, ResolvedProxy, RouteCheck, RouteKey,
        Socks5Endpoint, SystemProxyProvider,
    },
    rtt::{RttFilter, WsRttAction, WsRttConfig, WsRttProber},
};
use ui::{
    headless::{HeadlessApp, HeadlessBackend},
    kit::context::UiContext,
    math::{LogicalSize, px},
    perf::PerfSuite,
    runtime::types::Dispatcher,
    style::{LayoutStyle, VisualStyle},
    theme::Theme,
};
use url::Url;
use widget::{
    descriptor::{InstrumentCapabilitySpec, InstrumentKindFilter},
    instrument_tabs::{DefaultTabConfig, InstrumentTabsConfig},
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, SplitOrientation, SplitRatio, VersionedWidgetConfig,
        WORKSPACES_SCHEMA_VERSION, WorkspaceEntry, WorkspaceId, WorkspaceLayout,
        WorkspacesDocument,
    },
    registry::WidgetRegistry,
    services::{InstrumentPickerPurpose, InstrumentPickerRequest},
};
use yawc::frame::{Frame, OpCode};

struct BenchCountingSysProxy {
    resolve_calls: AtomicUsize,
}

impl BenchCountingSysProxy {
    fn new() -> Self {
        Self {
            resolve_calls: AtomicUsize::new(0),
        }
    }

    fn resolve_calls(&self) -> usize {
        self.resolve_calls.load(Ordering::Relaxed)
    }
}

impl SystemProxyProvider for BenchCountingSysProxy {
    fn resolve(&self, _target: &Url) -> Result<ResolvedProxy, TransportError> {
        self.resolve_calls.fetch_add(1, Ordering::Relaxed);
        Ok(ResolvedProxy::Direct)
    }

    fn fingerprint(&self) -> u64 {
        1
    }
}

struct BenchEmptyBody;

impl Body for BenchEmptyBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
    ) -> Poll<Option<Result<HyperFrame<Self::Data>, Self::Error>>> {
        Poll::Ready(None)
    }

    fn is_end_stream(&self) -> bool {
        true
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(0)
    }
}

async fn spawn_bench_ws_server(
    rt: Handle,
    cancel: CancellationToken,
) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind bench ws");
    let addr = listener.local_addr().expect("bench ws addr");
    let accept_rt = rt.clone();
    let handle = rt.spawn(async move {
        loop {
            let stream = tokio::select! {
                biased;
                _ = cancel.cancelled() => break,
                res = listener.accept() => match res {
                    Ok((s, _)) => s,
                    Err(_) => break,
                }
            };
            let conn_rt = accept_rt.clone();
            let conn_cancel = cancel.clone();
            accept_rt.spawn(async move {
                let io = TokioIo::new(stream);
                let _ = http1::Builder::new()
                    .serve_connection(
                        io,
                        service_fn(move |mut req: hyper::Request<Incoming>| {
                            let conn_rt = conn_rt.clone();
                            let conn_cancel = conn_cancel.clone();
                            async move {
                                let (resp, fut) = yawc::WebSocket::upgrade(&mut req)
                                    .expect("bench ws upgrade");
                                conn_rt.spawn(async move {
                                    let Ok(mut ws) = fut.await else {
                                        return;
                                    };
                                    loop {
                                        tokio::select! {
                                            biased;
                                            _ = conn_cancel.cancelled() => break,
                                            next = ws.next() => {
                                                let Some(frame) = next else {
                                                    break;
                                                };
                                                if frame.opcode() == OpCode::Close {
                                                    break;
                                                }
                                                if frame.opcode() == OpCode::Ping {
                                                    let _ = ws.send(Frame::pong(frame.into_payload())).await;
                                                }
                                            }
                                        }
                                    }
                                });
                                Ok::<_, hyper::Error>(resp.map(|_| BenchEmptyBody))
                            }
                        }),
                    )
                    .with_upgrades()
                    .await;
            });
        }
    });
    (addr, handle)
}

struct StubReleaseFetcher;

impl ReleaseFetcher for StubReleaseFetcher {
    fn fetch_latest<'a>(
        &'a self,
        _current_version: &'a Version,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Option<ReleaseManifest>, ReleaseFetchError>> {
        Box::pin(async { Ok(None) })
    }
}

struct StubDownloadManager {
    tx: watch::Sender<Arc<[DownloadTask]>>,
}

impl StubDownloadManager {
    fn new() -> Self {
        let (tx, _) = watch::channel(Arc::from(Vec::<DownloadTask>::new()));
        Self { tx }
    }
}

impl DownloadManager for StubDownloadManager {
    fn enqueue(&self, request: DownloadRequest) -> BoxFuture<'_, Result<(), DownloadFailure>> {
        let _ = request.id;
        Box::pin(async { Ok(()) })
    }

    fn pause(&self, _id: DownloadId) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }

    fn resume(&self, _id: DownloadId) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }

    fn delete(&self, _id: DownloadId) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }

    fn tasks(&self) -> Vec<DownloadTask> {
        Vec::new()
    }

    fn subscribe(&self) -> watch::Receiver<Arc<[DownloadTask]>> {
        self.tx.subscribe()
    }
}

struct StubInstallerBackend;

impl InstallerBackend for StubInstallerBackend {
    fn is_supported(&self, _format: ReleaseFormat) -> bool {
        true
    }

    fn install(&self, _installer_path: &Path, _format: ReleaseFormat) -> Result<(), InstallError> {
        Ok(())
    }
}

struct StubFilePicker;

impl FilePicker for StubFilePicker {
    fn pick_open_file(
        &self,
        _spec: OpenFileDialogSpec,
    ) -> BoxFuture<'_, Option<std::path::PathBuf>> {
        Box::pin(async { None })
    }
}

struct CatalogOnlyStubAdapter {
    id: VenueId,
    catalog: LoadedCatalog,
}

impl VenueAdapter for CatalogOnlyStubAdapter {
    fn venue_id(&self) -> VenueId {
        self.id
    }

    fn load_catalog<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<LoadedCatalog, MarketError>> {
        let out = self.catalog.clone();
        Box::pin(async move { Ok(out) })
    }

    fn disconnect(&self) {}

    fn supported_timeframes(&self, _route: &VenueRoute) -> Result<Vec<TimeFrame>, MarketError> {
        Ok(vec![TimeFrame::Minute1])
    }

    fn supported_adjustments(&self, _route: &VenueRoute) -> Result<Vec<Adjustment>, MarketError> {
        Ok(vec![Adjustment::None])
    }

    fn order_book_depth(&self, _route: &VenueRoute) -> Result<u16, MarketError> {
        Ok(20)
    }

    fn market_feed(&self) -> Option<&dyn MarketFeedAdapter> {
        None
    }

    fn perp_stats(&self) -> Option<&dyn PerpStatsAdapter> {
        None
    }

    fn prediction_feed(&self) -> Option<&dyn PredictionAdapter> {
        None
    }

    fn hyperliquid_wallet(&self) -> Option<&dyn HyperliquidWalletAdapter> {
        None
    }
}

fn spot_caps() -> CapabilitySet {
    CapabilitySet::EMPTY
        .with(CapabilityId::Candlesticks)
        .with(CapabilityId::OrderBook)
        .with(CapabilityId::MarketTrade)
        .with(CapabilityId::Tickers)
        .with(CapabilityId::AllTickers)
}

fn perp_caps() -> CapabilitySet {
    spot_caps()
        .with(CapabilityId::OpenInterest)
        .with(CapabilityId::TopTraderAccountRatio)
        .with(CapabilityId::TopTraderPositionRatio)
        .with(CapabilityId::LongShortAccountRatio)
        .with(CapabilityId::TakerVolume)
        .with(CapabilityId::ForceOrder)
}

fn make_listing(
    route: VenueRoute,
    native_symbol: &str,
    base: &str,
    quote: &str,
    kind: InstrumentKind,
) -> ListingInfo {
    let instrument = match kind {
        InstrumentKind::Perpetual => Instrument::Perpetual {
            base: SmolStr::new(base),
            quote: SmolStr::new(quote),
            settle: SmolStr::new(quote),
        },
        _ => Instrument::Spot {
            base: SmolStr::new(base),
            quote: SmolStr::new(quote),
            disambiguator: None,
        },
    };
    ListingInfo {
        key: instrument.listing_key(route),
        instrument,
        status: ListingStatus::Trading,
        description: None,
        native_symbol: SmolStr::new(native_symbol),
        price_tick: parse_decimal("0.01").expect("dec"),
        qty_step: parse_decimal("0.001").expect("dec"),
        contract_size: (kind == InstrumentKind::Perpetual)
            .then(|| parse_decimal("1").expect("dec")),
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: if kind == InstrumentKind::Perpetual {
            perp_caps()
        } else {
            spot_caps()
        },
    }
}

fn build_2k_listings_for_venue(
    venue: VenueId,
    spot_scope: &'static str,
    perp_scope: &'static str,
    count: usize,
) -> (Vec<ScopeDescriptor>, Vec<ListingInfo>) {
    let spot_route = VenueRoute::new_static(venue, spot_scope);
    let perp_route = VenueRoute::new_static(venue, perp_scope);
    let scopes = vec![
        ScopeDescriptor {
            route: spot_route.clone(),
            capabilities: spot_caps(),
            has_catalog: true,
        },
        ScopeDescriptor {
            route: perp_route.clone(),
            capabilities: perp_caps(),
            has_catalog: true,
        },
    ];
    let prefixes = ["BTC", "ETH", "SOL", "ADA", "DOGE", "XRP", "AVAX", "LINK"];
    let mut listings = Vec::with_capacity(count);
    for i in 0..count {
        let prefix = prefixes[i % prefixes.len()];
        let base = format_smolstr!("{prefix}{i}");
        let is_perp = i % 2 == 1;
        let route = if is_perp {
            perp_route.clone()
        } else {
            spot_route.clone()
        };
        let kind = if is_perp {
            InstrumentKind::Perpetual
        } else {
            InstrumentKind::Spot
        };
        let native = format_smolstr!("{base}USDT");
        listings.push(make_listing(
            route,
            native.as_str(),
            base.as_str(),
            "USDT",
            kind,
        ));
    }
    (scopes, listings)
}

fn build_2k_catalog() -> (Vec<ScopeDescriptor>, Vec<ListingInfo>) {
    let (mut scopes, mut listings) =
        build_2k_listings_for_venue(VenueId::Binance, BINANCE_SPOT, BINANCE_USD_M_PERP, 1_500);
    let (okx_scopes, okx_listings) =
        build_2k_listings_for_venue(VenueId::Okx, OKX_SPOT, OKX_SWAP, 500);
    scopes.extend(okx_scopes);
    listings.extend(okx_listings);
    (scopes, listings)
}

fn ws_metric(
    id: &'static str,
    label: &'static str,
    scope: &'static str,
    state: WsConnectionState,
    rtt_ms: Option<u32>,
) -> WsConnectionMetrics {
    WsConnectionMetrics {
        id: SmolStr::new_static(id),
        label: SmolStr::new_static(label),
        short_label: SmolStr::new_static(label),
        scope: SmolStr::new_static(scope),
        kind: WsMetricKind::ActiveStream,
        state,
        rtt_ms,
        updated_at: UnixMillis::new(1_784_125_800_000).expect("ts"),
    }
}

fn make_ws_burst(base_rtt: u32) -> Arc<[WsConnectionMetrics]> {
    Arc::from(vec![
        ws_metric(
            "binance:spot",
            "Binance",
            "spot",
            WsConnectionState::Connected,
            Some(base_rtt),
        ),
        ws_metric(
            "binance:usdm",
            "Binance",
            "usd-m",
            WsConnectionState::Connected,
            Some(base_rtt + 12),
        ),
        ws_metric(
            "okx:spot",
            "OKX",
            "spot",
            WsConnectionState::Connected,
            Some(base_rtt + 4),
        ),
        ws_metric(
            "okx:swap",
            "OKX",
            "swap",
            WsConnectionState::Connected,
            Some(base_rtt + 19),
        ),
        ws_metric(
            "hyperliquid:perp",
            "Hyperliquid",
            "perp",
            WsConnectionState::Connected,
            Some(base_rtt + 27),
        ),
        ws_metric(
            "hyperliquid:spot",
            "Hyperliquid",
            "spot",
            WsConnectionState::Connected,
            Some(base_rtt + 9),
        ),
        ws_metric(
            "longbridge:us",
            "Longbridge",
            "us",
            WsConnectionState::Connected,
            Some(base_rtt + 33),
        ),
        ws_metric(
            "polymarket:predict",
            "Polymarket",
            "predict",
            WsConnectionState::Connected,
            Some(base_rtt + 15),
        ),
    ])
}

fn make_4pane_workspace() -> WorkspacesDocument {
    let binance_spot = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let okx_swap = VenueRoute::new_static(VenueId::Okx, OKX_SWAP);
    let sel_btc = InstrumentSelection::new(ListingKey::new(binance_spot, "BTC0/USDT"));
    let sel_eth = InstrumentSelection::new(ListingKey::new(okx_swap, "ETH1/USDT:USDT"));

    let candle_cfg = VersionedWidgetConfig::encode(
        &InstrumentTabsConfig::<DefaultTabConfig>::single(sel_btc.clone()),
    )
    .expect("encode");
    let ob_cfg =
        VersionedWidgetConfig::encode(&InstrumentTabsConfig::<DefaultTabConfig>::single(sel_eth))
            .expect("encode");
    let trades_cfg =
        VersionedWidgetConfig::encode(&InstrumentTabsConfig::<DefaultTabConfig>::single(sel_btc))
            .expect("encode");

    let layout = WorkspaceLayout::Split {
        orientation: SplitOrientation::Horizontal,
        ratio: SplitRatio::HALF,
        head: Box::new(WorkspaceLayout::Split {
            orientation: SplitOrientation::Vertical,
            ratio: SplitRatio::HALF,
            head: Box::new(WorkspaceLayout::Pane {
                pane: PaneSpec {
                    id: PaneId::new_static("p-candle"),
                    content: PaneContentSpec::Widget {
                        widget_id: SmolStr::new_static("kytrix.candlestick"),
                        config: Some(candle_cfg),
                    },
                    follow_group: None,
                },
            }),
            tail: Box::new(WorkspaceLayout::Pane {
                pane: PaneSpec {
                    id: PaneId::new_static("p-ob"),
                    content: PaneContentSpec::Widget {
                        widget_id: SmolStr::new_static("kytrix.order_book"),
                        config: Some(ob_cfg),
                    },
                    follow_group: None,
                },
            }),
        }),
        tail: Box::new(WorkspaceLayout::Split {
            orientation: SplitOrientation::Vertical,
            ratio: SplitRatio::HALF,
            head: Box::new(WorkspaceLayout::Pane {
                pane: PaneSpec {
                    id: PaneId::new_static("p-trades"),
                    content: PaneContentSpec::Widget {
                        widget_id: SmolStr::new_static("kytrix.market_trades"),
                        config: Some(trades_cfg),
                    },
                    follow_group: None,
                },
            }),
            tail: Box::new(WorkspaceLayout::Pane {
                pane: PaneSpec::widget("kytrix.watchlist", None),
            }),
        }),
    };

    let ws_id = WorkspaceId::new_static("ws-4pane");
    WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("4-Pane"),
            layout,
        }],
        widget_defaults: Default::default(),
    }
}

fn split_balanced(panes: Vec<PaneSpec>) -> WorkspaceLayout {
    if panes.len() == 1 {
        return WorkspaceLayout::Pane {
            pane: panes.into_iter().next().expect("pane"),
        };
    }
    let mid = panes.len() / 2;
    let mut left = panes;
    let right = left.split_off(mid);
    let orientation = if left.len().is_multiple_of(2) {
        SplitOrientation::Horizontal
    } else {
        SplitOrientation::Vertical
    };
    WorkspaceLayout::Split {
        orientation,
        ratio: SplitRatio::HALF,
        head: Box::new(split_balanced(left)),
        tail: Box::new(split_balanced(right)),
    }
}

fn make_12pane_workspace() -> WorkspacesDocument {
    let routes = [
        (
            "kytrix.candlestick",
            VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
            "BTC/USDT",
        ),
        (
            "kytrix.order_book",
            VenueRoute::new_static(VenueId::Okx, OKX_SWAP),
            "BTC/USDT:USDT",
        ),
        (
            "kytrix.market_trades",
            VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP),
            "BTC/USDC:USDC",
        ),
        (
            "kytrix.perpetual_metrics",
            VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP),
            "ETH/USDT:USDT",
        ),
        (
            "kytrix.candlestick",
            VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US),
            "AAPL/USD",
        ),
        (
            "kytrix.order_book",
            VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
            "SOL/USDT",
        ),
        (
            "kytrix.market_trades",
            VenueRoute::new_static(VenueId::Okx, OKX_SPOT),
            "ETH/USDT",
        ),
        (
            "kytrix.perpetual_metrics",
            VenueRoute::new_static(VenueId::Okx, OKX_SWAP),
            "SOL/USDT:USDT",
        ),
    ];
    let mut panes = Vec::with_capacity(12);
    for (idx, (widget_id, route, sym)) in routes.into_iter().enumerate() {
        let cfg = VersionedWidgetConfig::encode(&InstrumentTabsConfig::<DefaultTabConfig>::single(
            InstrumentSelection::new(ListingKey::new(route, sym)),
        ))
        .expect("encode");
        panes.push(PaneSpec {
            id: PaneId::new(format_smolstr!("p12-{idx}")),
            content: PaneContentSpec::Widget {
                widget_id: SmolStr::new_static(widget_id),
                config: Some(cfg),
            },
            follow_group: None,
        });
    }
    panes.push(PaneSpec {
        id: PaneId::new_static("p12-8"),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new_static("kytrix.watchlist"),
            config: None,
        },
        follow_group: None,
    });
    panes.push(PaneSpec {
        id: PaneId::new_static("p12-9"),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new_static("kytrix.liquidations"),
            config: None,
        },
        follow_group: None,
    });
    panes.push(PaneSpec {
        id: PaneId::new_static("p12-10"),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new_static("kytrix.volume_heatmap"),
            config: None,
        },
        follow_group: None,
    });
    panes.push(PaneSpec {
        id: PaneId::new_static("p12-11"),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new_static("kytrix.prediction_market"),
            config: None,
        },
        follow_group: None,
    });

    let ws_id = WorkspaceId::new_static("ws-12pane");
    WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("12-Pane"),
            layout: split_balanced(panes),
        }],
        widget_defaults: Default::default(),
    }
}

struct BenchShell {
    tmp: TempDir,
    _rt: tokio::runtime::Runtime,
    headless: HeadlessApp,
    win_id: ui::tree::WindowId,
    shell: ShellApp,
    services: ShellServices,
    market: Arc<InMemoryMarketHub>,
    market_ws_tx: watch::Sender<Arc<[WsConnectionMetrics]>>,
    kytrix_ws_tx: watch::Sender<Option<WsConnectionMetrics>>,
    clock_sec: Arc<AtomicI64>,
}

impl BenchShell {
    fn new(doc: WorkspacesDocument, setup_market: impl FnOnce(&InMemoryMarketHub)) -> Self {
        let tmp = TempDir::new().expect("tempdir");
        let cfg_path = tmp.path().join("config.json");
        let ws_path = tmp.path().join("workspaces.json");
        std::fs::write(
            &ws_path,
            serde_json::to_string(&doc).expect("serialize workspaces"),
        )
        .expect("write workspaces");

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("rt");
        let handle = rt.handle().clone();

        let secrets: Arc<dyn SecretStore> = Arc::new(InMemorySecretStore::new());
        let (config_hub, config_recovery) =
            ConfigHub::open_at(cfg_path, Arc::clone(&secrets)).expect("config hub");
        let config = Arc::new(config_hub);
        let _ = config.update(|cfg: &mut AppConfig| {
            cfg.network.proxies.insert(
                SmolStr::new_static("hk-edge"),
                NamedProxyConfig {
                    protocol: ProxyProtocol::Http,
                    host: SmolStr::new_static("127.0.0.1"),
                    port: 7890,
                    username: None,
                    has_password: false,
                    resolve_dns_at_remote: true,
                },
            );
            cfg.network.route_overrides.insert(
                SmolStr::new_static(ROUTE_BINANCE),
                ProxyRoute::Named {
                    name: SmolStr::new_static("hk-edge"),
                },
            );
            Ok(())
        });

        let market = Arc::new(InMemoryMarketHub::new());
        setup_market(&market);
        let kytrix = Arc::new(InMemoryKytrixHub::new());
        let downloads: Arc<dyn DownloadManager> = Arc::new(StubDownloadManager::new());
        let fetcher: Arc<dyn ReleaseFetcher> = Arc::new(StubReleaseFetcher);
        let installer: Arc<dyn InstallerBackend> = Arc::new(StubInstallerBackend);
        let updater = UpdaterController::new(
            handle.clone(),
            Version::new(0, 0, 3),
            fetcher,
            Arc::clone(&downloads),
            installer,
        );
        let ai_translator = SwappableLocalTranslator::new(handle.clone());
        let audio = Arc::new(
            AudioHub::new(
                Arc::new(NullAudioBackend),
                Vec::new(),
                AudioPolicyConfig::default(),
            )
            .expect("audio hub"),
        );
        let (market_ws_tx, market_ws_metrics) =
            watch::channel(Arc::from(Vec::<WsConnectionMetrics>::new()));
        let (kytrix_ws_tx, kytrix_ws_metrics) = watch::channel(None);
        let clock_ts: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
        let clock_sec = Arc::new(AtomicI64::new(clock_ts.as_second()));
        let clock_reader = Arc::clone(&clock_sec);

        let services = ShellServices {
            runtime: handle,
            clock: Arc::new(move || {
                Timestamp::from_second(clock_reader.load(Ordering::Relaxed)).expect("ts")
            }),
            local_time_zone: TimeZone::UTC,
            config,
            config_recovery,
            workspaces_path: ws_path,
            secrets,
            transport: None,
            venue_directory: Arc::clone(&market) as Arc<dyn VenueDirectory>,
            catalog: Arc::clone(&market) as Arc<dyn CatalogReader>,
            market_data: Arc::clone(&market) as Arc<dyn MarketDataSource>,
            hl_wallet: Arc::clone(&market) as Arc<dyn HyperliquidWalletSource>,
            auth: Arc::clone(&kytrix) as Arc<dyn KytrixAuthService>,
            kytrix_data: Arc::clone(&kytrix) as Arc<dyn KytrixDataSource>,
            media_store: Arc::clone(&kytrix) as Arc<dyn MediaStore>,
            avatar_store: Arc::clone(&kytrix) as Arc<dyn MediaStore>,
            market_calendar: Arc::clone(&kytrix) as Arc<dyn MarketCalendarSource>,
            downloads,
            updater,
            ai_translator,
            audio,
            file_picker: Arc::new(StubFilePicker),
            market_ws_metrics,
            kytrix_ws_metrics,
        };

        let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
        let win_id = headless
            .create_window(
                "Kytrix Perf Gate",
                LogicalSize::new(px(1440.0), px(820.0)),
                ui::math::ScaleFactor::ONE,
            )
            .expect("win");
        let dispatcher = Dispatcher::new();
        let shell = {
            let (win, reactive) = headless
                .window_and_reactive_mut(win_id)
                .expect("window + reactive");
            ShellApp::mount(win, reactive, services.clone(), dispatcher, None)
        };

        Self {
            tmp,
            _rt: rt,
            headless,
            win_id,
            shell,
            services,
            market,
            market_ws_tx,
            kytrix_ws_tx,
            clock_sec,
        }
    }

    fn step_ms(&mut self, dt_ms: f64) -> ui::app::FrameOutcome {
        {
            let (win, reactive) = self
                .headless
                .window_and_reactive_mut(self.win_id)
                .expect("win");
            self.shell.tick_frame(win, reactive, dt_ms / 1000.0);
        }
        self.headless
            .step_window(self.win_id, dt_ms)
            .expect("step window")
    }

    fn pump_idle(&mut self) {
        for _ in 0..32 {
            let out = self.step_ms(16.6);
            if out.idle {
                break;
            }
        }
    }
}

fn prediction_events_page(route: VenueRoute) -> PredictionEventsPage {
    let cats = [
        ("macro", "Macro"),
        ("crypto", "Crypto"),
        ("politics", "Politics"),
        ("sports", "Sports"),
    ];
    let categories: Vec<PredictionCategory> = cats
        .iter()
        .map(|(k, l)| PredictionCategory {
            key: SmolStr::new_static(k),
            label: SmolStr::new_static(l),
        })
        .collect();
    let events = (0..12)
        .map(|i| PredictionEventCard {
            event: PredictionEventRef {
                route: route.clone(),
                event_id: format_smolstr!("ev-{i}"),
            },
            title: format_smolstr!("Prediction Event Title {i}"),
            category: categories[i % categories.len()].clone(),
            end_time: UnixMillis::new(1_785_500_000_000),
            volume: Some(parse_decimal("1250000").expect("dec")),
            liquidity: Some(parse_decimal("240000").expect("dec")),
            options: vec![
                PredictionOptionSummary {
                    label: SmolStr::new_static("Yes"),
                    probability: Some(parse_decimal("0.62").expect("dec")),
                },
                PredictionOptionSummary {
                    label: SmolStr::new_static("No"),
                    probability: Some(parse_decimal("0.38").expect("dec")),
                },
            ],
        })
        .collect();
    PredictionEventsPage {
        events,
        categories,
        next_cursor: None,
    }
}

fn main() {
    PerfSuite::spin_warmup_cpu();

    let (scopes_2k, listings_2k) = build_2k_catalog();
    let mut bench_shell = BenchShell::new(make_4pane_workspace(), |market| {
        market.set_catalog(scopes_2k.clone(), listings_2k.clone());
        market.set_venue_state(VenueId::Binance, VenueLoadState::Loaded);
        market.set_venue_state(VenueId::Okx, VenueLoadState::Loaded);
    });
    let _ = bench_shell.market_ws_tx.send(make_ws_burst(20));
    let _ = bench_shell.kytrix_ws_tx.send(Some(ws_metric(
        "kytrix:ws",
        "Kytrix",
        "cloud",
        WsConnectionState::Connected,
        Some(14),
    )));
    bench_shell.pump_idle();

    let backend_name = bench_shell
        .headless
        .window(bench_shell.win_id)
        .expect("win")
        .last_render_stats()
        .backend_name;
    let mut suite = PerfSuite::new(backend_name);

    suite.measure_batched_us("kytrix_shell_idle_tick_us", 10, 81, 25.0, || {
        let out = bench_shell.step_ms(16.6);
        black_box(out.did_paint);
    });

    let theme = bench_shell
        .shell
        .host()
        .current_theme(bench_shell.headless.reactive());
    let tr = bench_shell.shell.host().language.translate().clone();
    let mut burst_idx = 0u32;
    suite.measure_batched_us("kytrix_statusbar_ws_rtt_burst_us", 10, 81, 15.0, || {
        burst_idx = (burst_idx + 1) % 30;
        let _ = bench_shell.market_ws_tx.send(make_ws_burst(18 + burst_idx));
        let win = bench_shell
            .headless
            .window_mut(bench_shell.win_id)
            .expect("win");
        let dirty = bench_shell.shell.statusbar_mut().sync(win, &theme, &tr);
        black_box(dirty);
    });
    let _ = bench_shell.market_ws_tx.send(make_ws_burst(20));
    {
        let win = bench_shell
            .headless
            .window_mut(bench_shell.win_id)
            .expect("win");
        let _ = bench_shell.shell.statusbar_mut().sync(win, &theme, &tr);
    }
    bench_shell.pump_idle();

    let mut rtt_frame_idx = 0u32;
    suite.measure_us("kytrix_statusbar_rtt_tick_frame_us", 3, 25, 500.0, || {
        rtt_frame_idx = (rtt_frame_idx + 1) % 30;
        let _ = bench_shell
            .market_ws_tx
            .send(make_ws_burst(20 + rtt_frame_idx));
        {
            let win = bench_shell
                .headless
                .window_mut(bench_shell.win_id)
                .expect("win");
            let dirty = bench_shell.shell.statusbar_mut().sync(win, &theme, &tr);
            assert!(dirty);
        }
        let out = bench_shell
            .headless
            .step_window(bench_shell.win_id, 16.6)
            .expect("statusbar rtt tick frame");
        assert!(
            out.did_paint,
            "kytrix_statusbar_rtt_tick_frame_us must paint"
        );
        assert!(
            !out.did_layout,
            "kytrix_statusbar_rtt_tick_frame_us must not trigger layout"
        );
        black_box(out.render_stats.draw_calls);
    });
    bench_shell.pump_idle();

    let conn_rounds = if cfg!(debug_assertions) { 3 } else { 15 };
    suite.measure_probe_us("kytrix_connection_center_open_sync_us", 300.0, || {
        let mut samples = Vec::with_capacity(conn_rounds);
        for r in 0..conn_rounds {
            bench_shell.shell.statusbar_mut().close_popovers();
            {
                let win = bench_shell
                    .headless
                    .window_mut(bench_shell.win_id)
                    .expect("win");
                let _ = bench_shell.shell.statusbar_mut().sync(win, &theme, &tr);
            }
            for _ in 0..16 {
                let _ = bench_shell.headless.step_window(bench_shell.win_id, 20.0);
            }
            let t0 = Instant::now();
            bench_shell
                .shell
                .statusbar_mut()
                .toggle_connection_popover();
            let dirty = {
                let win = bench_shell
                    .headless
                    .window_mut(bench_shell.win_id)
                    .expect("win");
                bench_shell.shell.statusbar_mut().sync(win, &theme, &tr)
            };
            let elapsed_us = t0.elapsed().as_secs_f64() * 1_000_000.0;
            black_box(dirty);
            if r >= 2 || conn_rounds <= 3 {
                samples.push(elapsed_us);
            }
        }
        bench_shell.shell.statusbar_mut().close_popovers();
        {
            let win = bench_shell
                .headless
                .window_mut(bench_shell.win_id)
                .expect("win");
            let _ = bench_shell.shell.statusbar_mut().sync(win, &theme, &tr);
        }
        bench_shell.pump_idle();
        samples.sort_by(f64::total_cmp);
        samples[samples.len() / 2]
    });

    for v in VenueId::ALL {
        bench_shell
            .market
            .set_venue_state(v, VenueLoadState::Loaded);
    }
    bench_shell
        .shell
        .statusbar_mut()
        .toggle_connection_popover();
    {
        let win = bench_shell
            .headless
            .window_mut(bench_shell.win_id)
            .expect("win");
        let _ = bench_shell.shell.statusbar_mut().sync(win, &theme, &tr);
    }
    bench_shell.pump_idle();
    assert!(bench_shell.shell.statusbar().connection_popover_open());
    assert_eq!(
        bench_shell.shell.statusbar().loaded_venue_count(),
        VenueId::ALL.len()
    );
    let _ = bench_shell.market_ws_tx.send(make_ws_burst(18));
    let _ = bench_shell.kytrix_ws_tx.send(Some(ws_metric(
        "kytrix:ws",
        "Kytrix",
        "cloud",
        WsConnectionState::Connected,
        Some(12),
    )));
    {
        let win = bench_shell
            .headless
            .window_mut(bench_shell.win_id)
            .expect("win");
        assert!(bench_shell.shell.statusbar_mut().sync(win, &theme, &tr));
    }
    let mut open_burst_idx = 0u32;
    suite.measure_batched_us(
        "kytrix_connection_center_open_ws_rtt_burst_us",
        10,
        81,
        40.0,
        || {
            open_burst_idx = (open_burst_idx + 1) % 30;
            let _ = bench_shell
                .market_ws_tx
                .send(make_ws_burst(18 + open_burst_idx));
            let _ = bench_shell.kytrix_ws_tx.send(Some(ws_metric(
                "kytrix:ws",
                "Kytrix",
                "cloud",
                WsConnectionState::Connected,
                Some(12 + open_burst_idx),
            )));
            let win = bench_shell
                .headless
                .window_mut(bench_shell.win_id)
                .expect("win");
            let dirty = bench_shell.shell.statusbar_mut().sync(win, &theme, &tr);
            black_box(dirty);
        },
    );
    assert!(bench_shell.shell.statusbar().connection_popover_open());
    bench_shell.shell.statusbar_mut().close_popovers();
    {
        let win = bench_shell
            .headless
            .window_mut(bench_shell.win_id)
            .expect("win");
        let _ = bench_shell.shell.statusbar_mut().sync(win, &theme, &tr);
    }
    bench_shell.pump_idle();

    let sessions_rounds = if cfg!(debug_assertions) { 3 } else { 15 };
    suite.measure_probe_us("kytrix_sessions_popover_open_sync_us", 350.0, || {
        let mut samples = Vec::with_capacity(sessions_rounds);
        for r in 0..sessions_rounds {
            bench_shell.shell.statusbar_mut().close_popovers();
            {
                let win = bench_shell
                    .headless
                    .window_mut(bench_shell.win_id)
                    .expect("win");
                let _ = bench_shell.shell.statusbar_mut().sync(win, &theme, &tr);
            }
            for _ in 0..16 {
                let _ = bench_shell.headless.step_window(bench_shell.win_id, 20.0);
            }
            let t0 = Instant::now();
            bench_shell.shell.statusbar_mut().toggle_sessions_popover();
            let dirty = {
                let win = bench_shell
                    .headless
                    .window_mut(bench_shell.win_id)
                    .expect("win");
                bench_shell.shell.statusbar_mut().sync(win, &theme, &tr)
            };
            let elapsed_us = t0.elapsed().as_secs_f64() * 1_000_000.0;
            black_box(dirty);
            if r >= 2 || sessions_rounds <= 3 {
                samples.push(elapsed_us);
            }
        }
        bench_shell.shell.statusbar_mut().close_popovers();
        {
            let win = bench_shell
                .headless
                .window_mut(bench_shell.win_id)
                .expect("win");
            let _ = bench_shell.shell.statusbar_mut().sync(win, &theme, &tr);
        }
        bench_shell.pump_idle();
        samples.sort_by(f64::total_cmp);
        samples[samples.len() / 2]
    });

    bench_shell.shell.statusbar_mut().toggle_sessions_popover();
    {
        let win = bench_shell
            .headless
            .window_mut(bench_shell.win_id)
            .expect("win");
        let _ = bench_shell.shell.statusbar_mut().sync(win, &theme, &tr);
    }
    bench_shell.pump_idle();
    assert!(bench_shell.shell.statusbar().sessions_popover_open());

    let base_clock_sec = bench_shell.clock_sec.load(Ordering::Relaxed);
    let mut tick_sec_offset = 0i64;
    suite.measure_batched_us(
        "kytrix_sessions_popover_open_1hz_tick_us",
        10,
        81,
        10.0,
        || {
            tick_sec_offset = (tick_sec_offset + 1) % 50;
            bench_shell
                .clock_sec
                .store(base_clock_sec + tick_sec_offset, Ordering::Relaxed);
            let win = bench_shell
                .headless
                .window_mut(bench_shell.win_id)
                .expect("win");
            let dirty = bench_shell.shell.statusbar_mut().sync(win, &theme, &tr);
            black_box(dirty);
        },
    );

    bench_shell
        .clock_sec
        .store(base_clock_sec, Ordering::Relaxed);
    {
        let win = bench_shell
            .headless
            .window_mut(bench_shell.win_id)
            .expect("win");
        let _ = bench_shell.shell.statusbar_mut().sync(win, &theme, &tr);
    }
    bench_shell.pump_idle();

    let mut frame_sec_offset = 0i64;
    suite.measure_us(
        "kytrix_sessions_popover_1hz_frame_us",
        3,
        25,
        1_200.0,
        || {
            frame_sec_offset = (frame_sec_offset % 50) + 1;
            bench_shell
                .clock_sec
                .store(base_clock_sec + frame_sec_offset, Ordering::Relaxed);
            {
                let win = bench_shell
                    .headless
                    .window_mut(bench_shell.win_id)
                    .expect("win");
                let dirty = bench_shell.shell.statusbar_mut().sync(win, &theme, &tr);
                assert!(dirty);
            }
            let out = bench_shell
                .headless
                .step_window(bench_shell.win_id, 16.6)
                .expect("sessions popover 1hz frame");
            assert!(
                out.did_paint,
                "kytrix_sessions_popover_1hz_frame_us must paint"
            );
            assert!(
                !out.did_layout,
                "kytrix_sessions_popover_1hz_frame_us must not trigger layout"
            );
            black_box(out.render_stats.draw_calls);
        },
    );

    let mut rollover_min_idx = 0i64;
    suite.measure_batched_us(
        "kytrix_sessions_popover_minute_rollover_patch_us",
        10,
        81,
        60.0,
        || {
            rollover_min_idx = (rollover_min_idx + 1) % 30;
            bench_shell
                .clock_sec
                .store(base_clock_sec + rollover_min_idx * 60, Ordering::Relaxed);
            let win = bench_shell
                .headless
                .window_mut(bench_shell.win_id)
                .expect("win");
            let dirty = bench_shell.shell.statusbar_mut().sync(win, &theme, &tr);
            black_box(dirty);
        },
    );

    bench_shell
        .clock_sec
        .store(base_clock_sec, Ordering::Relaxed);
    bench_shell.shell.statusbar_mut().close_popovers();
    {
        let win = bench_shell
            .headless
            .window_mut(bench_shell.win_id)
            .expect("win");
        let _ = bench_shell.shell.statusbar_mut().sync(win, &theme, &tr);
    }
    bench_shell.pump_idle();

    let binance_2k_only = {
        let (sc, ls) =
            build_2k_listings_for_venue(VenueId::Binance, BINANCE_SPOT, BINANCE_USD_M_PERP, 2_000);
        Arc::new(CatalogSnapshot::new(9, sc, ls))
    };
    let trading_hub = Arc::new(InMemoryMarketHub::new());
    trading_hub.set_venue_state(VenueId::Binance, VenueLoadState::Loaded);
    trading_hub.set_venue_state(VenueId::Okx, VenueLoadState::Unloaded);

    let mut trading_selector = TradingSelector::new(
        InstrumentPickerRequest {
            pane_id: PaneId::new_static("bench-trading"),
            tab_id: None,
            capability: InstrumentCapabilitySpec {
                required_capability: CapabilityId::Candlesticks,
                kind_filter: InstrumentKindFilter::All,
                venue_only: None,
            },
            current: None,
            purpose: InstrumentPickerPurpose::ReplaceTab,
        },
        binance_2k_only,
        trading_hub as Arc<dyn VenueDirectory>,
        bench_shell.services.config.current().network.clone(),
        tr.clone(),
        Box::new(|_| {}),
    );
    {
        let win = bench_shell
            .headless
            .window_mut(bench_shell.win_id)
            .expect("win");
        trading_selector.rebuild(win, &theme, &tr);
    }

    let queries = [
        SmolStr::new_static("BTC"),
        SmolStr::new_static("ETH"),
        SmolStr::new_static("SOL"),
        SmolStr::new_static("ADA"),
        SmolStr::new_static("DOGE"),
        SmolStr::new_static(""),
    ];
    let mut q_idx = 0usize;
    suite.measure_us("kytrix_trading_selector_filter_2k_us", 5, 31, 350.0, || {
        q_idx = (q_idx + 1) % queries.len();
        trading_selector.set_query(queries[q_idx].clone());
        let win = bench_shell
            .headless
            .window_mut(bench_shell.win_id)
            .expect("win");
        trading_selector.rebuild(win, &theme, &tr);
        black_box(trading_selector.filtered_listings().len());
    });

    let binance_spot_route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let mut toggle_unloaded = false;
    suite.measure_us(
        "kytrix_trading_selector_venue_switch_us",
        5,
        31,
        400.0,
        || {
            toggle_unloaded = !toggle_unloaded;
            if toggle_unloaded {
                trading_selector.select_unloaded_venue(VenueId::Okx);
            } else {
                trading_selector.select_scope(binance_spot_route.clone());
            }
            let win = bench_shell
                .headless
                .window_mut(bench_shell.win_id)
                .expect("win");
            trading_selector.rebuild(win, &theme, &tr);
            black_box(trading_selector.mounted_modal());
        },
    );
    trading_selector.select_scope(binance_spot_route);
    trading_selector.set_query(SmolStr::new_static(""));
    {
        let win = bench_shell
            .headless
            .window_mut(bench_shell.win_id)
            .expect("win");
        trading_selector.rebuild(win, &theme, &tr);
    }
    for _ in 0..24 {
        let out = bench_shell
            .headless
            .step_window(bench_shell.win_id, 16.6)
            .expect("trading selector settle");
        if out.idle {
            break;
        }
    }

    let mut q_frame_idx = 0usize;
    suite.measure_us(
        "kytrix_trading_selector_filter_2k_frame_us",
        3,
        21,
        1_500.0,
        || {
            q_frame_idx = (q_frame_idx + 1) % queries.len();
            trading_selector.set_query(queries[q_frame_idx].clone());
            {
                let win = bench_shell
                    .headless
                    .window_mut(bench_shell.win_id)
                    .expect("win");
                trading_selector.rebuild(win, &theme, &tr);
            }
            let out = bench_shell
                .headless
                .step_window(bench_shell.win_id, 16.6)
                .expect("trading filter 2k frame");
            assert!(
                out.did_paint,
                "kytrix_trading_selector_filter_2k_frame_us must paint"
            );
            black_box((
                trading_selector.filtered_listings().len(),
                out.render_stats.draw_calls,
            ));
        },
    );
    {
        let win = bench_shell
            .headless
            .window_mut(bench_shell.win_id)
            .expect("win");
        trading_selector.unmount(win);
    }
    bench_shell.pump_idle();

    let pm_route = VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT);
    let hl_route = VenueRoute::new_static(VenueId::Hyperliquid, "outcome-core");
    bench_shell.market.set_catalog(
        vec![
            ScopeDescriptor {
                route: pm_route.clone(),
                has_catalog: true,
                capabilities: CapabilitySet::EMPTY.with(CapabilityId::PredictionEvents),
            },
            ScopeDescriptor {
                route: hl_route.clone(),
                has_catalog: true,
                capabilities: CapabilitySet::EMPTY.with(CapabilityId::PredictionEvents),
            },
        ],
        Vec::new(),
    );
    bench_shell
        .market
        .set_venue_state(VenueId::Polymarket, VenueLoadState::Loaded);
    bench_shell
        .market
        .set_venue_state(VenueId::Hyperliquid, VenueLoadState::Loaded);
    {
        let mut guard = bench_shell.market.state.write();
        guard
            .prediction_pages
            .insert(VenueId::Polymarket, Ok(prediction_events_page(pm_route)));
        guard
            .prediction_pages
            .insert(VenueId::Hyperliquid, Ok(prediction_events_page(hl_route)));
    }

    let mut pred_selector = PredictionSelector::new(
        InstrumentPickerRequest {
            pane_id: PaneId::new_static("bench-pred"),
            tab_id: None,
            capability: InstrumentCapabilitySpec {
                required_capability: CapabilityId::PredictionEvents,
                kind_filter: InstrumentKindFilter::Kind(InstrumentKind::Outcome),
                venue_only: None,
            },
            current: None,
            purpose: InstrumentPickerPurpose::ReplaceTab,
        },
        &bench_shell.services,
        Box::new(|_| {}),
    );
    while pred_selector.is_loading() {
        pred_selector.tick(&bench_shell.services, &tr, 0.016);
        std::thread::yield_now();
    }
    {
        let win = bench_shell
            .headless
            .window_mut(bench_shell.win_id)
            .expect("win");
        pred_selector.rebuild(win, &theme, &bench_shell.services, &tr);
    }

    let mut toggle_pred = false;
    suite.measure_us(
        "kytrix_prediction_selector_split_sync_us",
        5,
        31,
        600.0,
        || {
            toggle_pred = !toggle_pred;
            let next_venue = if toggle_pred {
                VenueId::Hyperliquid
            } else {
                VenueId::Polymarket
            };
            pred_selector.select_venue(next_venue, &bench_shell.services);
            while pred_selector.is_loading() {
                pred_selector.tick(&bench_shell.services, &tr, 0.016);
                std::thread::yield_now();
            }
            let win = bench_shell
                .headless
                .window_mut(bench_shell.win_id)
                .expect("win");
            pred_selector.rebuild(win, &theme, &bench_shell.services, &tr);
            black_box(pred_selector.cards().len());
        },
    );
    pred_selector.select_venue(VenueId::Polymarket, &bench_shell.services);
    while pred_selector.is_loading() {
        pred_selector.tick(&bench_shell.services, &tr, 0.016);
        std::thread::yield_now();
    }
    {
        let win = bench_shell
            .headless
            .window_mut(bench_shell.win_id)
            .expect("win");
        pred_selector.rebuild(win, &theme, &bench_shell.services, &tr);
    }
    for _ in 0..24 {
        let out = bench_shell
            .headless
            .step_window(bench_shell.win_id, 16.6)
            .expect("pred selector settle");
        if out.idle {
            break;
        }
    }
    let pred_events: Vec<PredictionEventRef> = pred_selector
        .cards()
        .iter()
        .map(|card| card.event.clone())
        .collect();
    assert!(!pred_events.is_empty());

    let mut pred_sel_idx = 0usize;
    suite.measure_us(
        "kytrix_prediction_selector_split_frame_us",
        3,
        21,
        1_200.0,
        || {
            pred_sel_idx = (pred_sel_idx + 1) % pred_events.len();
            pred_selector.select_event(pred_events[pred_sel_idx].clone());
            {
                let win = bench_shell
                    .headless
                    .window_mut(bench_shell.win_id)
                    .expect("win");
                pred_selector.rebuild(win, &theme, &bench_shell.services, &tr);
            }
            let out = bench_shell
                .headless
                .step_window(bench_shell.win_id, 16.6)
                .expect("pred split frame");
            assert!(
                out.did_paint,
                "kytrix_prediction_selector_split_frame_us must paint"
            );
            black_box((pred_selector.cards().len(), out.render_stats.draw_calls));
        },
    );
    {
        let win = bench_shell
            .headless
            .window_mut(bench_shell.win_id)
            .expect("win");
        pred_selector.unmount(win);
    }
    bench_shell.pump_idle();

    {
        let bench_models_dir = bench_shell.tmp.path().join("bench-ai-models");
        std::fs::create_dir_all(&bench_models_dir).expect("create bench models dir");
        let _ = bench_shell.services.config.update(|cfg: &mut AppConfig| {
            cfg.translation.model_directory = Some(bench_models_dir.clone());
            Ok(())
        });

        let model_size_bytes: u64 = 1_133_080_448;
        let dl_id = DownloadId::new_v4();
        let dl_url = Url::parse(
            "https://huggingface.co/tencent/Hy-MT2-1.8B-GGUF/resolve/main/Hy-MT2-Q4_K_M.gguf",
        )
        .expect("dl url");
        let dl_dest = bench_models_dir.join("HY-MT2-1.8B-Q4_K_M.gguf");
        let mut dl_task = DownloadTask {
            id: dl_id,
            url: dl_url,
            destination: dl_dest,
            status: DownloadStatus::Downloading,
            downloaded_bytes: model_size_bytes / 10,
            total_bytes: Some(model_size_bytes),
            mb_per_second: 42.5,
        };

        let settings_registry = WidgetRegistry::new();
        let mut settings_modal = SettingsModal::new();
        let mut settings_avatar = AvatarController::new();
        let auth_out = AuthSessionState::SignedOut;
        let updater_idle = UpdaterPhase::Idle;
        let ai_unloaded = AiModelRuntimeState::Unloaded;
        settings_modal.open(SettingsPageId::AiTranslation);

        let mut downloads_gen = 1u64;
        {
            let tasks = [dl_task.clone()];
            let (win, reactive) = bench_shell
                .headless
                .window_and_reactive_mut(bench_shell.win_id)
                .expect("win");
            let sctx = SettingsContext {
                services: &bench_shell.services,
                registry: &settings_registry,
                updater: &bench_shell.services.updater,
                updater_phase: &updater_idle,
                updater_gen: 1,
                auth_state: &auth_out,
                auth_gen: 1,
                entitlements: None,
                entitlements_gen: 1,
                login_error: None,
                downloads: &tasks,
                downloads_gen,
                ai_state: &ai_unloaded,
                ai_state_gen: 1,
                tr: &tr,
                viewport: win.viewport(),
            };
            settings_modal.sync(win, reactive, &theme, &sctx, &mut settings_avatar);
        }
        std::thread::sleep(Duration::from_millis(10));
        {
            let tasks = [dl_task.clone()];
            let (win, reactive) = bench_shell
                .headless
                .window_and_reactive_mut(bench_shell.win_id)
                .expect("win");
            let sctx = SettingsContext {
                services: &bench_shell.services,
                registry: &settings_registry,
                updater: &bench_shell.services.updater,
                updater_phase: &updater_idle,
                updater_gen: 1,
                auth_state: &auth_out,
                auth_gen: 1,
                entitlements: None,
                entitlements_gen: 1,
                login_error: None,
                downloads: &tasks,
                downloads_gen,
                ai_state: &ai_unloaded,
                ai_state_gen: 1,
                tr: &tr,
                viewport: win.viewport(),
            };
            let _ = settings_modal.drain_events(&sctx);
            settings_modal.sync(win, reactive, &theme, &sctx, &mut settings_avatar);
        }
        for _ in 0..32 {
            let out = bench_shell
                .headless
                .step_window(bench_shell.win_id, 20.0)
                .expect("settings ai settle");
            if out.idle {
                break;
            }
        }

        let mut dl_tick_pct: u64 = 10;
        suite.measure_us(
            "kytrix_settings_ai_download_tick_frame_us",
            3,
            25,
            900.0,
            || {
                dl_tick_pct = if dl_tick_pct >= 90 {
                    11
                } else {
                    dl_tick_pct + 1
                };
                downloads_gen = downloads_gen.wrapping_add(1);
                dl_task.downloaded_bytes = (model_size_bytes * dl_tick_pct) / 100;
                dl_task.mb_per_second = 35.0 + (dl_tick_pct % 20) as f32;
                let tasks = [dl_task.clone()];
                {
                    let (win, reactive) = bench_shell
                        .headless
                        .window_and_reactive_mut(bench_shell.win_id)
                        .expect("win");
                    let sctx = SettingsContext {
                        services: &bench_shell.services,
                        registry: &settings_registry,
                        updater: &bench_shell.services.updater,
                        updater_phase: &updater_idle,
                        updater_gen: 1,
                        auth_state: &auth_out,
                        auth_gen: 1,
                        entitlements: None,
                        entitlements_gen: 1,
                        login_error: None,
                        downloads: &tasks,
                        downloads_gen,
                        ai_state: &ai_unloaded,
                        ai_state_gen: 1,
                        tr: &tr,
                        viewport: win.viewport(),
                    };
                    settings_modal.sync(win, reactive, &theme, &sctx, &mut settings_avatar);
                }
                let out = bench_shell
                    .headless
                    .step_window(bench_shell.win_id, 16.6)
                    .expect("ai download tick frame");
                assert!(
                    out.did_paint,
                    "kytrix_settings_ai_download_tick_frame_us must paint"
                );
                black_box(out.render_stats.draw_calls);
            },
        );

        settings_modal.close();
        {
            let (win, reactive) = bench_shell
                .headless
                .window_and_reactive_mut(bench_shell.win_id)
                .expect("win");
            let sctx = SettingsContext {
                services: &bench_shell.services,
                registry: &settings_registry,
                updater: &bench_shell.services.updater,
                updater_phase: &updater_idle,
                updater_gen: 1,
                auth_state: &auth_out,
                auth_gen: 1,
                entitlements: None,
                entitlements_gen: 1,
                login_error: None,
                downloads: &[],
                downloads_gen: downloads_gen.wrapping_add(1),
                ai_state: &ai_unloaded,
                ai_state_gen: 1,
                tr: &tr,
                viewport: win.viewport(),
            };
            settings_modal.sync(win, reactive, &theme, &sctx, &mut settings_avatar);
        }
        bench_shell.pump_idle();
    }

    bench_shell.shell.shutdown();
    drop(bench_shell);

    let sb_rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("sb rt");
    let sb_market = Arc::new(InMemoryMarketHub::new());
    let sb_kytrix = Arc::new(InMemoryKytrixHub::new());
    let (_sb_mws_tx, sb_mws_rx) = watch::channel(Arc::from(Vec::<WsConnectionMetrics>::new()));
    let (_sb_kws_tx, sb_kws_rx) = watch::channel(None);
    let (_sb_net_tx, sb_net_rx) = watch::channel(Arc::new(NetworkSnapshot {
        settings: NetworkSettings::default(),
        generation: 1,
    }));
    let pin_4_mics: Arc<[SmolStr]> = Arc::from(
        DEFAULT_PINNED_MARKETS
            .into_iter()
            .map(SmolStr::new_static)
            .collect::<Vec<_>>(),
    );
    let pin_5_mics: Arc<[SmolStr]> = Arc::from(vec![
        SmolStr::new_static("XNYS"),
        SmolStr::new_static("XLON"),
        SmolStr::new_static("XSHG"),
        SmolStr::new_static("XHKG"),
        SmolStr::new_static("FX"),
    ]);
    let pin_4_init = Arc::new(PinnedMarketsSnapshot {
        mics: Arc::clone(&pin_4_mics),
        generation: 1,
    });
    let pin_5_snap = Arc::new(PinnedMarketsSnapshot {
        mics: Arc::clone(&pin_5_mics),
        generation: 2,
    });
    let pin_4_snap = Arc::new(PinnedMarketsSnapshot {
        mics: Arc::clone(&pin_4_mics),
        generation: 3,
    });
    let (sb_pin_tx, sb_pin_rx) = watch::channel(pin_4_init);
    let sb_ts_a: Timestamp = "2026-07-15T04:15:00Z".parse().expect("ts_a");
    let sb_ts_b: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts_b");
    let sb_clock_sec = Arc::new(AtomicI64::new(sb_ts_b.as_second()));
    let sb_clock_reader = Arc::clone(&sb_clock_sec);

    let mut sb_headless = HeadlessApp::new(HeadlessBackend::Auto);
    let sb_win_id = sb_headless
        .create_window(
            "Kytrix StatusBar Perf Gate",
            LogicalSize::new(px(1440.0), px(820.0)),
            ui::math::ScaleFactor::ONE,
        )
        .expect("sb win");
    let mut sb_bar = {
        let win = sb_headless.window_mut(sb_win_id).expect("sb win");
        let root = win.root();
        let _ = win.set_layout_style(root, LayoutStyle::default().column().fill());
        let mut ctx = UiContext::new(win, Arc::clone(&theme));
        let _spacer = ctx.mount_box(
            root,
            LayoutStyle::default().column().flex_grow(1.0),
            VisualStyle::default(),
        );
        let bar_slot = ctx.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(STATUSBAR_HEIGHT))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        drop(ctx);
        StatusBar::mount(
            win,
            bar_slot,
            &theme,
            StatusBarSources {
                runtime: sb_rt.handle().clone(),
                dispatcher: Dispatcher::new(),
                market_ws_rx: sb_mws_rx,
                kytrix_ws_rx: sb_kws_rx,
                venue_states_rx: sb_market.subscribe_states(),
                venue_directory: Arc::clone(&sb_market) as Arc<dyn VenueDirectory>,
                network_rx: sb_net_rx,
                market_calendar: Arc::clone(&sb_kytrix) as Arc<dyn MarketCalendarSource>,
                pinned_markets_rx: sb_pin_rx,
                clock: Arc::new(move || {
                    Timestamp::from_second(sb_clock_reader.load(Ordering::Relaxed)).expect("ts")
                }),
            },
        )
    };

    sb_bar.toggle_sessions_popover();
    {
        let win = sb_headless.window_mut(sb_win_id).expect("sb win");
        let _ = sb_bar.sync(win, &theme, &tr);
    }
    for _ in 0..32 {
        let out = sb_headless.step_window(sb_win_id, 16.6).expect("sb step");
        if out.idle {
            break;
        }
    }
    assert!(sb_bar.sessions_popover_open());
    assert_eq!(sb_bar.left_slot_item_nodes().len(), 4);

    let mut pin_toggle = false;
    suite.measure_batched_us(
        "kytrix_sessions_popover_pin_toggle_patch_us",
        10,
        81,
        40.0,
        || {
            pin_toggle = !pin_toggle;
            let next_pin = if pin_toggle {
                Arc::clone(&pin_5_snap)
            } else {
                Arc::clone(&pin_4_snap)
            };
            let _ = sb_pin_tx.send(next_pin);
            let win = sb_headless.window_mut(sb_win_id).expect("sb win");
            let dirty = sb_bar.sync(win, &theme, &tr);
            black_box(dirty);
        },
    );

    sb_bar.close_popovers();
    let pin_5_steady = Arc::new(PinnedMarketsSnapshot {
        mics: Arc::clone(&pin_5_mics),
        generation: 4,
    });
    let _ = sb_pin_tx.send(pin_5_steady);
    {
        let win = sb_headless.window_mut(sb_win_id).expect("sb win");
        let _ = sb_bar.sync(win, &theme, &tr);
    }
    for _ in 0..32 {
        let out = sb_headless.step_window(sb_win_id, 16.6).expect("sb step");
        if out.idle {
            break;
        }
    }
    assert!(!sb_bar.sessions_popover_open());
    assert_eq!(sb_bar.left_slot_item_nodes().len(), 5);

    let mut status_toggle = false;
    suite.measure_batched_us(
        "kytrix_statusbar_left_slot_5_pinned_status_patch_us",
        10,
        81,
        15.0,
        || {
            status_toggle = !status_toggle;
            let next_sec = if status_toggle {
                sb_ts_a.as_second()
            } else {
                sb_ts_b.as_second()
            };
            sb_clock_sec.store(next_sec, Ordering::Relaxed);
            let win = sb_headless.window_mut(sb_win_id).expect("sb win");
            let dirty = sb_bar.sync(win, &theme, &tr);
            black_box(dirty);
        },
    );

    drop(sb_bar);
    drop(sb_headless);
    drop(sb_rt);

    let mut shell_12 = BenchShell::new(make_12pane_workspace(), |market| {
        for v in VenueId::ALL {
            market.set_venue_state(v, VenueLoadState::Loaded);
        }
    });
    shell_12.pump_idle();

    suite.measure_batched_us(
        "kytrix_workspace_referenced_venues_scan_us",
        10,
        101,
        10.0,
        || {
            let mask = shell_12.shell.manager().active_referenced_venues();
            shell_12.shell.reconcile_workspace_venues();
            black_box(mask);
        },
    );
    shell_12.shell.shutdown();
    drop(shell_12);

    let hub_rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("hub rt");
    let transport = Arc::new(TransportHub::new(TransportPolicy {
        allow_plaintext: true,
        ..TransportPolicy::default()
    }));
    let (_venues_tx, venues_rx) = watch::channel(Arc::new(VenuesSnapshot {
        settings: VenueSettings::default(),
        generation: 1,
        longbridge_credentials_generation: 1,
        kalshi_credentials_generation: 1,
    }));
    let secrets: Arc<dyn SecretStore> = Arc::new(InMemorySecretStore::new());
    let (bn_scopes, bn_listings) =
        build_2k_listings_for_venue(VenueId::Binance, BINANCE_SPOT, BINANCE_USD_M_PERP, 2_000);
    let (okx_scopes, okx_listings) =
        build_2k_listings_for_venue(VenueId::Okx, OKX_SPOT, OKX_SWAP, 200);
    let hub = MarketHub::new(
        hub_rt.handle().clone(),
        transport,
        venues_rx,
        secrets,
        vec![
            Arc::new(CatalogOnlyStubAdapter {
                id: VenueId::Binance,
                catalog: LoadedCatalog {
                    scopes: bn_scopes,
                    listings: bn_listings,
                },
            }),
            Arc::new(CatalogOnlyStubAdapter {
                id: VenueId::Okx,
                catalog: LoadedCatalog {
                    scopes: okx_scopes,
                    listings: okx_listings,
                },
            }),
        ],
        ReconnectPolicy::default(),
    );
    hub_rt.block_on(hub.load(VenueId::Okx)).expect("load okx");

    let disconnect_rounds = if cfg!(debug_assertions) { 3 } else { 15 };
    suite.measure_probe_us("kytrix_market_hub_disconnect_venue_us", 500.0, || {
        let mut samples = Vec::with_capacity(disconnect_rounds);
        for r in 0..disconnect_rounds {
            hub_rt
                .block_on(hub.load(VenueId::Binance))
                .expect("load binance");
            hub.ws_pool().upsert_external_metric(ws_metric(
                "binance:spot",
                "Binance",
                "spot",
                WsConnectionState::Connected,
                Some(22),
            ));
            hub.ws_pool().upsert_external_metric(ws_metric(
                "binance:usdm",
                "Binance",
                "usd-m",
                WsConnectionState::Connected,
                Some(31),
            ));
            let t0 = Instant::now();
            hub_rt.block_on(hub.disconnect(VenueId::Binance));
            let elapsed_us = t0.elapsed().as_secs_f64() * 1_000_000.0;
            if r >= 2 || disconnect_rounds <= 3 {
                samples.push(elapsed_us);
            }
        }
        samples.sort_by(f64::total_cmp);
        samples[samples.len() / 2]
    });

    let mut filter = RttFilter::new();
    let rtt_base = Instant::now();
    suite.measure_batched_us(
        "transport_rtt_filter_1k_push_median_us",
        10,
        61,
        25.0,
        || {
            let mut sum = 0u64;
            for i in 0u32..1_000 {
                let now = rtt_base + Duration::from_millis(u64::from(i));
                let med = filter.push(15 + (i % 60), now);
                sum = sum.wrapping_add(u64::from(med));
            }
            black_box(sum);
        },
    );

    let mut non_pong_prober = WsRttProber::new(
        WsRttConfig::market_default(),
        0x1234_5678_9ABC_DEF0,
        rtt_base,
    );
    if let (WsRttAction::SendPing(tok), _) = non_pong_prober.poll_action(rtt_base) {
        non_pong_prober.mark_ping_sent(tok, rtt_base);
    }
    suite.measure_batched_us(
        "transport_ws_prober_10k_non_pong_frames_us",
        10,
        61,
        50.0,
        || {
            for _ in 0..10_000 {
                black_box(&mut non_pong_prober).on_non_pong_frame();
            }
            black_box(non_pong_prober.capability());
        },
    );

    let mut cycle_prober = WsRttProber::new(
        WsRttConfig::market_default(),
        0x0F1E_2D3C_4B5A_6978,
        rtt_base,
    );
    suite.measure_batched_us(
        "transport_ws_prober_1k_pong_cycle_us",
        10,
        61,
        150.0,
        || {
            cycle_prober.reset(rtt_base);
            let mut cycle_now = rtt_base;
            let mut changed_count = 0u32;
            for i in 0u32..1_000 {
                let (action, _) = cycle_prober.poll_action(cycle_now);
                if let WsRttAction::SendPing(token) = action {
                    cycle_prober.mark_ping_sent(token, cycle_now);
                    cycle_prober.on_non_pong_frame();
                    cycle_now += Duration::from_millis(12 + u64::from(i % 25));
                    let update = cycle_prober.on_pong(&token, cycle_now);
                    if update.changed {
                        changed_count += 1;
                    }
                }
                if let Some(next_at) = cycle_prober.next_deadline() {
                    cycle_now = next_at;
                }
            }
            black_box(changed_count);
        },
    );

    let router_routes: Vec<RouteKey> = (0..11)
        .map(|i| RouteKey::new(format_smolstr!("route:{i}")))
        .collect();
    let mut table_11 = ProxyTable::default().with_default(ProxyRule::System);
    for (idx, rk) in router_routes.iter().enumerate().take(10) {
        let rule = match idx % 4 {
            0 => ProxyRule::Direct,
            1 => ProxyRule::Http(ProxyEndpoint {
                host: SmolStr::new_static("127.0.0.1"),
                port: 18100 + idx as u16,
                auth: None,
            }),
            2 => ProxyRule::Socks5(Socks5Endpoint {
                host: SmolStr::new_static("127.0.0.1"),
                port: 18200 + idx as u16,
                auth: None,
                resolve_dns_at_remote: true,
            }),
            _ => ProxyRule::System,
        };
        table_11 = table_11.with_override(rk.clone(), rule);
    }
    let resolve_sys = Arc::new(BenchCountingSysProxy::new());
    let resolve_router = ProxyRouter::new(
        table_11.clone(),
        Arc::clone(&resolve_sys) as Arc<dyn SystemProxyProvider>,
    );
    let resolve_url = Url::parse("https://api.example.com/v1/ticker").expect("url");
    suite.measure_us(
        "transport_proxy_router_10k_resolve_us",
        5,
        31,
        600.0,
        || {
            let mut acc = 0u64;
            for i in 0..10_000usize {
                let rk = &router_routes[i % router_routes.len()];
                let res = resolve_router.resolve(rk, &resolve_url).expect("resolve");
                acc = acc.wrapping_add(res.route_generation);
            }
            black_box(acc);
        },
    );

    let fast_sys = Arc::new(BenchCountingSysProxy::new());
    let fast_router = ProxyRouter::new(
        table_11.clone(),
        Arc::clone(&fast_sys) as Arc<dyn SystemProxyProvider>,
    );
    let sys_route_key = router_routes[3].clone();
    let dir_route_key = router_routes[0].clone();
    let changed_key = RouteKey::new_static(ROUTE_BINANCE);
    let active_sys = fast_router
        .resolve(&sys_route_key, &resolve_url)
        .expect("active sys");
    let active_dir = fast_router
        .resolve(&dir_route_key, &resolve_url)
        .expect("active dir");
    let unrelated_outcome = fast_router.update_table(
        table_11
            .clone()
            .with_override(changed_key.clone(), ProxyRule::Direct),
    );
    assert!(unrelated_outcome.changed);
    let os_calls_before_fast = fast_sys.resolve_calls();
    suite.measure_us(
        "transport_proxy_router_10k_check_route_fast_path_us",
        5,
        31,
        300.0,
        || {
            for _ in 0..5_000 {
                let c1 = fast_router.check_route(&sys_route_key, &resolve_url, &active_sys);
                let c2 = fast_router.check_route(&dir_route_key, &resolve_url, &active_dir);
                assert_eq!(c1, RouteCheck::Unchanged);
                assert_eq!(c2, RouteCheck::Unchanged);
            }
        },
    );
    assert_eq!(fast_sys.resolve_calls(), os_calls_before_fast);

    let update_hub = TransportHub::with_system_proxy(
        TransportPolicy {
            allow_plaintext: true,
            ..TransportPolicy::default()
        },
        table_11.clone(),
        Arc::new(BenchCountingSysProxy::new()),
    );
    for rk in router_routes.iter().take(10) {
        let resolved = update_hub
            .router()
            .resolve(rk, &resolve_url)
            .expect("warm route");
        let _ = update_hub
            .http_pool()
            .client(rk, &resolved, HttpProfile::api())
            .expect("warm http");
        let _ = update_hub.ws_pool().client(rk, &resolved).expect("warm ws");
    }
    assert_eq!(update_hub.http_pool().len(), 10);
    assert_eq!(update_hub.ws_pool().len(), 10);
    let table_toggle_a = table_11.clone().with_override(
        changed_key.clone(),
        ProxyRule::Http(ProxyEndpoint {
            host: SmolStr::new_static("127.0.0.1"),
            port: 18080,
            auth: None,
        }),
    );
    let table_toggle_b = table_11.with_override(changed_key.clone(), ProxyRule::Direct);
    let mut toggle_update = false;
    suite.measure_us(
        "transport_proxy_router_1k_single_route_update_us",
        5,
        31,
        1500.0,
        || {
            for _ in 0..1_000 {
                toggle_update = !toggle_update;
                let next = if toggle_update {
                    table_toggle_a.clone()
                } else {
                    table_toggle_b.clone()
                };
                let out = update_hub.router().update_table(next);
                assert!(out.changed);
                update_hub.evict_stale();
            }
        },
    );
    assert_eq!(update_hub.http_pool().len(), 10);
    assert_eq!(update_hub.ws_pool().len(), 10);
    update_hub.lifecycle().cancel();

    let ws_bench_rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("ws bench rt");
    let ws_srv_cancel = CancellationToken::new();
    let (ws_srv_addr, ws_srv_task) = ws_bench_rt.block_on(spawn_bench_ws_server(
        ws_bench_rt.handle().clone(),
        ws_srv_cancel.clone(),
    ));
    let ws_base_table = ProxyTable::default()
        .with_default(ProxyRule::Direct)
        .with_override(changed_key.clone(), ProxyRule::Direct);
    let ws_bench_transport = Arc::new(TransportHub::with_system_proxy(
        TransportPolicy {
            allow_plaintext: true,
            ..TransportPolicy::default()
        },
        ws_base_table.clone(),
        Arc::new(BenchCountingSysProxy::new()),
    ));
    let ws_pool = WsConnectionPool::new(
        ws_bench_rt.handle().clone(),
        Arc::clone(&ws_bench_transport),
        ReconnectPolicy::default(),
    );
    let ws_conn_cancel = CancellationToken::new();
    let ws_url_str = format_smolstr!("ws://{ws_srv_addr}/ws");
    let (okx_sess, hl_sess, pm_sess) = ws_bench_rt.block_on(async {
        let s1 = ws_pool
            .get_or_connect(
                WsConnKey {
                    venue: VenueId::Okx,
                    scope: SmolStr::new_static("spot"),
                    url: ws_url_str.clone(),
                },
                RouteKey::new_static("venue:okx"),
                HeaderMap::new(),
                None,
                &ws_conn_cancel,
            )
            .await
            .expect("okx bench ws");
        let s2 = ws_pool
            .get_or_connect(
                WsConnKey {
                    venue: VenueId::Hyperliquid,
                    scope: SmolStr::new_static("core-perp"),
                    url: ws_url_str.clone(),
                },
                RouteKey::new_static("venue:hyperliquid"),
                HeaderMap::new(),
                None,
                &ws_conn_cancel,
            )
            .await
            .expect("hl bench ws");
        let s3 = ws_pool
            .get_or_connect(
                WsConnKey {
                    venue: VenueId::Polymarket,
                    scope: SmolStr::new_static("predict"),
                    url: ws_url_str,
                },
                RouteKey::new_static("venue:polymarket"),
                HeaderMap::new(),
                None,
                &ws_conn_cancel,
            )
            .await
            .expect("pm bench ws");
        (s1, s2, s3)
    });
    let ws_table_a = ws_base_table.with_override(
        changed_key,
        ProxyRule::Http(ProxyEndpoint {
            host: SmolStr::new_static("127.0.0.1"),
            port: 18081,
            auth: None,
        }),
    );
    let ws_outcome = ws_bench_transport.router().update_table(ws_table_a);
    assert!(ws_outcome.changed);
    suite.measure_us(
        "market_runtime_ws_pool_1k_isolated_route_invalidate_us",
        5,
        31,
        1000.0,
        || {
            let mut closed_total = 0usize;
            for _ in 0..1_000 {
                let mask = ws_pool.invalidate_stale_routes(ws_bench_transport.router());
                if !mask.is_empty() {
                    closed_total += 1;
                }
            }
            assert_eq!(closed_total, 0);
            black_box(closed_total);
        },
    );
    assert!(!okx_sess.is_closed());
    assert!(!hl_sess.is_closed());
    assert!(!pm_sess.is_closed());
    ws_pool.close_all();
    ws_bench_transport.lifecycle().cancel();
    ws_srv_cancel.cancel();
    let _ = ws_bench_rt.block_on(ws_srv_task);
    drop(ws_pool);
    drop(ws_bench_transport);
    drop(ws_bench_rt);

    drop(hub);
    drop(hub_rt);

    let mut chrome_headless = HeadlessApp::new(HeadlessBackend::Auto);
    let chrome_win_id = chrome_headless
        .create_window(
            "Kytrix Chrome Perf Gate",
            LogicalSize::new(px(1280.0), px(800.0)),
            ui::math::ScaleFactor::ONE,
        )
        .expect("chrome win");
    let mut titlebar = {
        let win = chrome_headless.window_mut(chrome_win_id).expect("win");
        let root = win.root();
        let _ = win.set_layout_style(root, LayoutStyle::default().column().fill());
        let mut ctx = UiContext::new(win, Arc::clone(&theme));
        let title_slot = ctx.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(TITLEBAR_HEIGHT))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        drop(ctx);
        TitleBar::mount(win, title_slot, &theme)
    };
    let tb_state_a = TitleBarState {
        active_workspace_name: SmolStr::new_static("Workspace 1"),
        active_workspace_index: 0,
        has_update_indicator: false,
        is_maximized: false,
        macos_traffic_light_inset: None,
        workspaces_open: false,
        kytrix_open: false,
    };
    let tb_state_b = TitleBarState {
        active_workspace_name: SmolStr::new_static("Workspace 10"),
        active_workspace_index: 9,
        has_update_indicator: true,
        is_maximized: true,
        macos_traffic_light_inset: None,
        workspaces_open: true,
        kytrix_open: true,
    };
    {
        let win = chrome_headless.window_mut(chrome_win_id).expect("win");
        titlebar.sync(win, &theme, &tb_state_a, &tr);
    }
    let _ = chrome_headless.step_window(chrome_win_id, 16.0);

    suite.measure_batched_us("kytrix_titlebar_sync_noop_steady_us", 10, 81, 5.0, || {
        let win = chrome_headless.window_mut(chrome_win_id).expect("win");
        titlebar.sync(win, &theme, &tb_state_a, &tr);
        black_box(titlebar.root_node());
    });

    let mut tb_toggle = false;
    suite.measure_batched_us(
        "kytrix_titlebar_state_patch_inplace_us",
        10,
        81,
        10.0,
        || {
            tb_toggle = !tb_toggle;
            let st = if tb_toggle { &tb_state_b } else { &tb_state_a };
            let win = chrome_headless.window_mut(chrome_win_id).expect("win");
            titlebar.sync(win, &theme, st, &tr);
            black_box(titlebar.root_node());
        },
    );
    {
        let win = chrome_headless.window_mut(chrome_win_id).expect("win");
        titlebar.sync(win, &theme, &tb_state_a, &tr);
    }
    let _ = chrome_headless.step_window(chrome_win_id, 16.0);

    let mut avatar_ctrl = AvatarController::new();
    let id_a = AccountIdentity {
        user_id: SmolStr::new_static("bench-user-a"),
        display_name: SmolStr::new_static("Bench Trader A"),
        plan: PlanCode::Free,
        identities: vec![LinkedIdentity {
            provider: OAuthProvider::Google,
            display_handle: Some(SmolStr::new_static("bench-a@kytrix.xyz")),
            avatar_url: None,
        }],
    };
    let id_b = AccountIdentity {
        user_id: SmolStr::new_static("bench-user-b"),
        display_name: SmolStr::new_static("Bench Trader B"),
        plan: PlanCode::Pro,
        identities: vec![LinkedIdentity {
            provider: OAuthProvider::X,
            display_handle: Some(SmolStr::new_static("@bench_b")),
            avatar_url: None,
        }],
    };
    let _ = avatar_ctrl.resolve_for_identity(&id_a, 56.0, ui::math::ScaleFactor::ONE);
    let _ = avatar_ctrl.resolve_for_identity(&id_b, 56.0, ui::math::ScaleFactor::ONE);

    suite.measure_batched_us("kytrix_avatar_l1_cache_hit_us", 10, 201, 2.0, || {
        let (res_id, img) =
            avatar_ctrl.resolve_for_identity(&id_a, 56.0, ui::math::ScaleFactor::ONE);
        black_box((res_id, img));
    });

    let auth_a = AuthSessionState::SignedIn(id_a.clone());
    let auth_b = AuthSessionState::SignedIn(id_b.clone());
    let kx_anchor = Some(titlebar.kytrix_trigger_node());
    let mut kx_popover = KytrixPopover::new();
    let kx_rounds = if cfg!(debug_assertions) { 3 } else { 15 };
    suite.measure_probe_us("kytrix_popover_open_sync_us", 100.0, || {
        let mut samples = Vec::with_capacity(kx_rounds);
        for r in 0..kx_rounds {
            kx_popover.close();
            {
                let win = chrome_headless.window_mut(chrome_win_id).expect("win");
                let _ = kx_popover.sync(
                    win,
                    &theme,
                    KytrixPopoverInput {
                        anchor: kx_anchor,
                        auth_state: &auth_a,
                        entitlements: None,
                        avatar: &mut avatar_ctrl,
                        pkg_version: "0.0.3",
                        has_actionable_update: false,
                        update_version_label: None,
                        tr: &tr,
                        animate_enter: true,
                    },
                );
            }
            for _ in 0..16 {
                let _ = chrome_headless.step_window(chrome_win_id, 20.0);
            }
            let t0 = Instant::now();
            kx_popover.open();
            let dirty = {
                let win = chrome_headless.window_mut(chrome_win_id).expect("win");
                kx_popover.sync(
                    win,
                    &theme,
                    KytrixPopoverInput {
                        anchor: kx_anchor,
                        auth_state: &auth_a,
                        entitlements: None,
                        avatar: &mut avatar_ctrl,
                        pkg_version: "0.0.3",
                        has_actionable_update: false,
                        update_version_label: None,
                        tr: &tr,
                        animate_enter: true,
                    },
                )
            };
            let elapsed_us = t0.elapsed().as_secs_f64() * 1_000_000.0;
            black_box(dirty);
            if r >= 2 || kx_rounds <= 3 {
                samples.push(elapsed_us);
            }
        }
        kx_popover.close();
        {
            let win = chrome_headless.window_mut(chrome_win_id).expect("win");
            let _ = kx_popover.sync(
                win,
                &theme,
                KytrixPopoverInput {
                    anchor: kx_anchor,
                    auth_state: &auth_a,
                    entitlements: None,
                    avatar: &mut avatar_ctrl,
                    pkg_version: "0.0.3",
                    has_actionable_update: false,
                    update_version_label: None,
                    tr: &tr,
                    animate_enter: true,
                },
            );
        }
        for _ in 0..16 {
            let _ = chrome_headless.step_window(chrome_win_id, 20.0);
        }
        samples.sort_by(f64::total_cmp);
        samples[samples.len() / 2]
    });

    kx_popover.open();
    {
        let win = chrome_headless.window_mut(chrome_win_id).expect("win");
        let _ = kx_popover.sync(
            win,
            &theme,
            KytrixPopoverInput {
                anchor: kx_anchor,
                auth_state: &auth_a,
                entitlements: None,
                avatar: &mut avatar_ctrl,
                pkg_version: "0.0.3",
                has_actionable_update: false,
                update_version_label: None,
                tr: &tr,
                animate_enter: false,
            },
        );
    }
    let mut kx_patch_toggle = false;
    suite.measure_batched_us("kytrix_popover_inplace_patch_us", 10, 81, 10.0, || {
        kx_patch_toggle = !kx_patch_toggle;
        let win = chrome_headless.window_mut(chrome_win_id).expect("win");
        let dirty = kx_popover.sync(
            win,
            &theme,
            KytrixPopoverInput {
                anchor: kx_anchor,
                auth_state: if kx_patch_toggle { &auth_b } else { &auth_a },
                entitlements: None,
                avatar: &mut avatar_ctrl,
                pkg_version: "0.0.3",
                has_actionable_update: kx_patch_toggle,
                update_version_label: kx_patch_toggle.then_some("0.2.0"),
                tr: &tr,
                animate_enter: false,
            },
        );
        black_box(dirty);
    });
    kx_popover.close();
    {
        let win = chrome_headless.window_mut(chrome_win_id).expect("win");
        let _ = kx_popover.sync(
            win,
            &theme,
            KytrixPopoverInput {
                anchor: kx_anchor,
                auth_state: &auth_a,
                entitlements: None,
                avatar: &mut avatar_ctrl,
                pkg_version: "0.0.3",
                has_actionable_update: false,
                update_version_label: None,
                tr: &tr,
                animate_enter: false,
            },
        );
    }
    for _ in 0..16 {
        let _ = chrome_headless.step_window(chrome_win_id, 20.0);
    }

    let entries_12: Vec<WorkspaceEntry> = (1..=12)
        .map(|i| WorkspaceEntry {
            id: WorkspaceId::new(format_smolstr!("ws-bench-{i}")),
            name: format_smolstr!("Workspace {i}"),
            layout: WorkspaceLayout::Pane {
                pane: PaneSpec::empty(),
            },
        })
        .collect();
    let ws_anchor = titlebar.workspace_trigger_node();
    let ws_viewport = LogicalSize::new(px(1280.0), px(800.0));
    let mut ws_popover = WorkspacePopover::mount();
    let ws_rounds = if cfg!(debug_assertions) { 3 } else { 15 };
    suite.measure_probe_us("kytrix_workspace_popover_12_open_sync_us", 250.0, || {
        let mut samples = Vec::with_capacity(ws_rounds);
        for r in 0..ws_rounds {
            ws_popover.close();
            {
                let win = chrome_headless.window_mut(chrome_win_id).expect("win");
                ws_popover.sync(
                    win,
                    &theme,
                    WorkspacePopoverInput {
                        viewport: ws_viewport,
                        anchor: ws_anchor,
                        entries: &entries_12,
                        active_id: Some(&entries_12[0].id),
                        tr: &tr,
                    },
                );
            }
            for _ in 0..16 {
                let _ = chrome_headless.step_window(chrome_win_id, 20.0);
            }
            let t0 = Instant::now();
            ws_popover.open();
            {
                let win = chrome_headless.window_mut(chrome_win_id).expect("win");
                ws_popover.sync(
                    win,
                    &theme,
                    WorkspacePopoverInput {
                        viewport: ws_viewport,
                        anchor: ws_anchor,
                        entries: &entries_12,
                        active_id: Some(&entries_12[0].id),
                        tr: &tr,
                    },
                );
            }
            let elapsed_us = t0.elapsed().as_secs_f64() * 1_000_000.0;
            black_box(ws_popover.active_card_node());
            if r >= 2 || ws_rounds <= 3 {
                samples.push(elapsed_us);
            }
        }
        ws_popover.close();
        {
            let win = chrome_headless.window_mut(chrome_win_id).expect("win");
            ws_popover.sync(
                win,
                &theme,
                WorkspacePopoverInput {
                    viewport: ws_viewport,
                    anchor: ws_anchor,
                    entries: &entries_12,
                    active_id: Some(&entries_12[0].id),
                    tr: &tr,
                },
            );
        }
        for _ in 0..16 {
            let _ = chrome_headless.step_window(chrome_win_id, 20.0);
        }
        samples.sort_by(f64::total_cmp);
        samples[samples.len() / 2]
    });

    ws_popover.open();
    {
        let win = chrome_headless.window_mut(chrome_win_id).expect("win");
        ws_popover.sync(
            win,
            &theme,
            WorkspacePopoverInput {
                viewport: ws_viewport,
                anchor: ws_anchor,
                entries: &entries_12,
                active_id: Some(&entries_12[0].id),
                tr: &tr,
            },
        );
    }
    for _ in 0..32 {
        let out = chrome_headless
            .step_window(chrome_win_id, 20.0)
            .expect("ws popover settle");
        if out.idle {
            break;
        }
    }
    assert!(ws_popover.is_open());
    suite.measure_batched_us(
        "kytrix_workspace_popover_steady_idle_frame_us",
        5,
        41,
        5.0,
        || {
            {
                let win = chrome_headless.window_mut(chrome_win_id).expect("win");
                ws_popover.sync(
                    win,
                    &theme,
                    WorkspacePopoverInput {
                        viewport: ws_viewport,
                        anchor: ws_anchor,
                        entries: &entries_12,
                        active_id: Some(&entries_12[0].id),
                        tr: &tr,
                    },
                );
            }
            let out = chrome_headless
                .step_window(chrome_win_id, 16.6)
                .expect("ws popover steady idle");
            assert!(
                !out.did_paint,
                "kytrix_workspace_popover_steady_idle_frame_us must not paint when steady"
            );
            black_box(out.idle);
        },
    );
    ws_popover.close();
    {
        let win = chrome_headless.window_mut(chrome_win_id).expect("win");
        ws_popover.sync(
            win,
            &theme,
            WorkspacePopoverInput {
                viewport: ws_viewport,
                anchor: ws_anchor,
                entries: &entries_12,
                active_id: Some(&entries_12[0].id),
                tr: &tr,
            },
        );
    }
    for _ in 0..16 {
        let _ = chrome_headless.step_window(chrome_win_id, 20.0);
    }

    drop(ws_popover);
    drop(kx_popover);
    drop(titlebar);
    drop(chrome_headless);

    let _ = Arc::new(Theme::dark());
    let _ = AtomicBool::new(false);
    let _ = Mutex::new(());
    suite.finish();
}

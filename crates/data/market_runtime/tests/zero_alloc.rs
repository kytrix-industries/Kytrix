use std::{
    alloc::{GlobalAlloc, Layout, System},
    hint::black_box,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use config::{hub::VenuesSnapshot, schema::VenueSettings, secret::InMemorySecretStore};
use data_core::{
    decimal::Decimal,
    download::BoxFuture,
    time::UnixMillis,
    ws_metrics::{WsConnectionMetrics, WsConnectionState, WsMetricKind},
};
use market_model::{
    error::MarketError,
    instrument::{Instrument, ListingInfo, QuantityKind},
    market::{Adjustment, TimeFrame},
    ports::VenueDirectory,
    venue::{BINANCE_SPOT, CapabilityId, CapabilitySet, ScopeDescriptor, VenueId, VenueRoute},
};
use market_runtime::{
    adapter::{
        HyperliquidWalletAdapter, LoadedCatalog, MarketFeedAdapter, PerpStatsAdapter,
        PredictionAdapter, VenueAdapter, VenueContext, VenueProbeTarget,
    },
    catalog::CatalogStore,
    hub::MarketHub,
    ws_pool::{ReconnectPolicy, WsConnectionPool},
};
use smol_str::SmolStr;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use transport::{
    hub::{TransportHub, TransportPolicy},
    proxy::router::RouteKey,
};
use url::Url;

struct CountingAlloc;

static ALLOCS: AtomicUsize = AtomicUsize::new(0);
static DEALLOCS: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        DEALLOCS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

fn reset_counts() {
    ALLOCS.store(0, Ordering::SeqCst);
    DEALLOCS.store(0, Ordering::SeqCst);
}

fn assert_zero_allocs(label: &str) {
    let a = ALLOCS.load(Ordering::SeqCst);
    let d = DEALLOCS.load(Ordering::SeqCst);
    assert_eq!(
        (a, d),
        (0, 0),
        "{label} performed unexpected heap traffic: allocs={a}, deallocs={d}"
    );
}

struct CooldownStubAdapter {
    url: Url,
}

impl VenueAdapter for CooldownStubAdapter {
    fn venue_id(&self) -> VenueId {
        VenueId::Binance
    }

    fn probe_target(&self, _ctx: &VenueContext) -> Option<VenueProbeTarget> {
        Some(VenueProbeTarget {
            route_key: RouteKey::new_static("venue:binance"),
            url: self.url.clone(),
            label: SmolStr::new_static("Binance"),
            short_label: SmolStr::new_static("BN"),
        })
    }

    fn load_catalog<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<LoadedCatalog, MarketError>> {
        Box::pin(async { Ok(LoadedCatalog::default()) })
    }

    fn disconnect(&self) {}

    fn supported_timeframes(&self, _route: &VenueRoute) -> Result<Vec<TimeFrame>, MarketError> {
        Ok(Vec::new())
    }

    fn supported_adjustments(&self, _route: &VenueRoute) -> Result<Vec<Adjustment>, MarketError> {
        Ok(Vec::new())
    }

    fn order_book_depth(&self, _route: &VenueRoute) -> Result<u16, MarketError> {
        Ok(0)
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

#[test]
fn market_runtime_hot_paths_zero_alloc() {
    let store = CatalogStore::new();
    let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let inst = Instrument::Spot {
        base: SmolStr::new_static("BTC"),
        quote: SmolStr::new_static("USDT"),
        disambiguator: None,
    };
    let key = inst.listing_key(route.clone());
    store.replace_venue(
        VenueId::Binance,
        LoadedCatalog {
            scopes: vec![ScopeDescriptor {
                route,
                capabilities: CapabilitySet::bit(CapabilityId::Candlesticks),
                has_catalog: true,
            }],
            listings: vec![ListingInfo::new(
                key.clone(),
                inst,
                SmolStr::new_static("BTCUSDT"),
                Decimal::new(1, 2),
                Decimal::new(1, 4),
                QuantityKind::BaseUnits,
                CapabilitySet::bit(CapabilityId::Candlesticks),
            )],
        },
    );

    let _ = black_box(store.load().get(&key));
    reset_counts();
    for _ in 0..1000 {
        let guard = store.load();
        black_box(guard.get(&key).is_some());
    }
    assert_zero_allocs("CatalogStore::load + CatalogSnapshot::get");

    let policy = ReconnectPolicy::default();
    let mut prng = 42u64;
    let _ = black_box(policy.delay_for_attempt_jittered(3, &mut prng));
    reset_counts();
    for attempt in 0..256u32 {
        black_box(policy.delay_for_attempt(attempt));
        black_box(policy.delay_for_attempt_jittered(attempt, &mut prng));
    }
    assert_zero_allocs("ReconnectPolicy::delay_for_attempt{_jittered}");

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let transport = Arc::new(TransportHub::new(TransportPolicy {
        allow_plaintext: true,
        ..TransportPolicy::default()
    }));
    let pool = WsConnectionPool::new(rt.handle().clone(), Arc::clone(&transport), policy);
    let ext_metric = WsConnectionMetrics {
        id: SmolStr::new_static("kytrix:ws"),
        label: SmolStr::new_static("Kytrix"),
        short_label: SmolStr::new_static("KYT"),
        scope: SmolStr::new_static("ws"),
        kind: WsMetricKind::ActiveStream,
        state: WsConnectionState::Connected,
        rtt_ms: Some(10),
        updated_at: UnixMillis::ZERO,
    };
    let idle_metric = WsConnectionMetrics {
        id: SmolStr::new_static("binance:probe"),
        label: SmolStr::new_static("Binance"),
        short_label: SmolStr::new_static("BN"),
        scope: SmolStr::new_static("probe"),
        kind: WsMetricKind::IdleProbe,
        state: WsConnectionState::Connected,
        rtt_ms: Some(12),
        updated_at: UnixMillis::ZERO,
    };
    pool.upsert_external_metric(ext_metric.clone());
    pool.upsert_idle_probe_metric(VenueId::Binance, idle_metric.clone());
    let _ = pool.invalidate_stale_routes(transport.router());

    reset_counts();
    for _ in 0..256 {
        black_box(pool.has_active_venue_ws(VenueId::Binance));
        black_box(pool.active_sessions());
        black_box(pool.invalidate_stale_routes(transport.router()));
        pool.upsert_external_metric(ext_metric.clone());
        pool.upsert_idle_probe_metric(VenueId::Binance, idle_metric.clone());
    }
    assert_zero_allocs("WsConnectionPool steady-state queries & unchanged metrics upsert");

    let (_vtx, vrx) = watch::channel(Arc::new(VenuesSnapshot {
        settings: VenueSettings::default(),
        generation: 1,
        longbridge_credentials_generation: 1,
        kalshi_credentials_generation: 1,
    }));
    let adapter = Arc::new(CooldownStubAdapter {
        url: Url::parse("ws://127.0.0.1:9/ws").unwrap(),
    });
    let hub = MarketHub::new(
        rt.handle().clone(),
        Arc::clone(&transport),
        vrx,
        Arc::new(InMemorySecretStore::new()),
        vec![adapter],
        policy,
    );
    rt.block_on(async {
        hub.load(VenueId::Binance).await.unwrap();
        tokio::time::sleep(Duration::from_millis(5)).await;
    });
    hub.probe_idle_venues();

    reset_counts();
    for _ in 0..256 {
        hub.probe_idle_venues();
    }
    assert_zero_allocs("MarketHub::probe_idle_venues during cooldown");

    drop(hub);
    pool.close_all();
    transport.lifecycle().cancel();
}

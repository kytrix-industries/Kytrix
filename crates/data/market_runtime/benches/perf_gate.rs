use std::{
    fmt::Write as _,
    hint::black_box,
    sync::Arc,
    time::{Duration, Instant},
};

use config::{hub::VenuesSnapshot, schema::VenueSettings, secret::InMemorySecretStore};
use data_core::{
    decimal::Decimal,
    download::BoxFuture,
    stream::DataStream,
    time::UnixMillis,
    ws_metrics::{WsConnectionMetrics, WsConnectionState, WsMetricKind},
};
use market_model::{
    error::MarketError,
    instrument::{Instrument, ListingInfo, ListingKey, QuantityKind},
    market::{
        Adjustment, Candle, CandleQuery, ForceOrder, MarketTrade, OrderBookSnapshot,
        OrderBookUpdate, Ticker, TimeFrame,
    },
    ports::{MarketDataSource, VenueDirectory},
    venue::{BINANCE_SPOT, CapabilityId, CapabilitySet, ScopeDescriptor, VenueId, VenueRoute},
};
use market_runtime::{
    adapter::{
        HyperliquidWalletAdapter, LoadedCatalog, MarketFeedAdapter, PerpStatsAdapter,
        PredictionAdapter, VenueAdapter, VenueContext, VenueProbeTarget,
    },
    catalog::CatalogStore,
    hub::MarketHub,
    ws_pool::{ReconnectPolicy, WsConnectionPool, bench_fan_out_single_and_routed},
};
use smol_str::{SmolStr, format_smolstr};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use transport::{
    hub::{TransportHub, TransportPolicy},
    proxy::router::RouteKey,
    ws::{Utf8Bytes, WsMessage},
};
use url::Url;

struct PerfMetric {
    name: &'static str,
    median_us: f64,
    ci_low_us: Option<f64>,
    ci_high_us: Option<f64>,
    max_us_redline: f64,
}

struct PerfSuite {
    os: &'static str,
    arch: &'static str,
    backend: &'static str,
    profile: String,
    rounds: usize,
    metrics: Vec<PerfMetric>,
}

impl PerfSuite {
    fn new() -> Self {
        let profile = match std::env::var("KYTRIX_PERF_PROFILE") {
            Ok(v) if !v.trim().is_empty() => v.trim().to_owned(),
            _ if cfg!(debug_assertions) => String::from("dev"),
            _ => String::from("perf-gate"),
        };
        let rounds = std::env::var("KYTRIX_PERF_ROUNDS")
            .ok()
            .and_then(|s| s.trim().parse::<usize>().ok())
            .unwrap_or(1)
            .max(1);
        Self {
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
            backend: "none",
            profile,
            rounds,
            metrics: Vec::new(),
        }
    }

    fn spin_warmup_cpu() {
        if !cfg!(debug_assertions) {
            let start = Instant::now();
            let mut acc = 0x9E37_79B9_7F4A_7C15u64;
            while start.elapsed() < Duration::from_millis(40) {
                for _ in 0..1024 {
                    acc = black_box(
                        acc.wrapping_mul(6_364_136_223_846_793_005)
                            .wrapping_add(1_442_695_040_888_963_407),
                    );
                }
            }
            black_box(acc);
        }
    }

    fn measure_batched_us(
        &mut self,
        name: &'static str,
        warmup: usize,
        iters: usize,
        max_us_redline: f64,
        mut f: impl FnMut(),
    ) {
        if self.rounds <= 1 {
            let median_us = measure_batched_once_us(warmup, iters, cfg!(debug_assertions), &mut f);
            self.metrics.push(PerfMetric {
                name,
                median_us,
                ci_low_us: None,
                ci_high_us: None,
                max_us_redline,
            });
            return;
        }
        let _ = measure_batched_once_us(warmup, iters, cfg!(debug_assertions), &mut f);
        let mut vals = Vec::with_capacity(self.rounds);
        for round_idx in 0..self.rounds {
            if round_idx > 0 {
                std::thread::sleep(Duration::from_millis(1));
            }
            vals.push(measure_batched_once_us(
                warmup,
                iters,
                cfg!(debug_assertions),
                &mut f,
            ));
        }
        let (median_us, ci_low_us, ci_high_us) = summarize_rounds(vals);
        self.metrics.push(PerfMetric {
            name,
            median_us,
            ci_low_us,
            ci_high_us,
            max_us_redline,
        });
    }

    fn to_json(&self) -> String {
        let mut out = String::with_capacity(2048);
        out.push_str("{\"os\":\"");
        push_json_escaped(&mut out, self.os);
        out.push_str("\",\"arch\":\"");
        push_json_escaped(&mut out, self.arch);
        out.push_str("\",\"backend\":\"");
        push_json_escaped(&mut out, self.backend);
        out.push_str("\",\"profile\":\"");
        push_json_escaped(&mut out, &self.profile);
        out.push_str("\",\"metrics\":[");
        for (i, m) in self.metrics.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str("{\"name\":\"");
            push_json_escaped(&mut out, m.name);
            let _ = write!(out, "\",\"median_us\":{:.3}", m.median_us);
            if let (Some(lo), Some(hi)) = (m.ci_low_us, m.ci_high_us) {
                let _ = write!(out, ",\"ci_low_us\":{lo:.3},\"ci_high_us\":{hi:.3}");
            }
            let _ = write!(out, ",\"max_us_redline\":{:.3}}}", m.max_us_redline);
        }
        out.push_str("]}");
        out
    }

    fn finish(self) {
        let xtask_mode = std::env::var_os("KYTRIX_PERF_GATE_XTASK").is_some();
        let enforce_redlines = !cfg!(debug_assertions);
        for m in &self.metrics {
            let passed = m.median_us.is_finite() && m.median_us <= m.max_us_redline;
            let tag = if passed { "PASS" } else { "FAIL" };
            println!(
                "[{tag}] {} median={:.3}us redline={:.3}us",
                m.name, m.median_us, m.max_us_redline
            );
        }
        if xtask_mode {
            println!("\nPERF_GATE_JSON:{}", self.to_json());
            return;
        }
        if enforce_redlines {
            for m in &self.metrics {
                assert!(
                    m.median_us.is_finite() && m.median_us <= m.max_us_redline,
                    "perf redline `{}` failed: median={:.2}us > {:.2}us",
                    m.name,
                    m.median_us,
                    m.max_us_redline
                );
            }
        }
    }
}

fn measure_batched_once_us(warmup: usize, iters: usize, debug: bool, f: &mut impl FnMut()) -> f64 {
    if debug {
        f();
        let mut samples = Vec::with_capacity(3);
        for _ in 0..3 {
            let t0 = Instant::now();
            f();
            samples.push(t0.elapsed().as_secs_f64() * 1_000_000.0);
        }
        samples.sort_by(f64::total_cmp);
        return samples[samples.len() / 2];
    }
    for _ in 0..warmup {
        f();
    }
    let mut batch = 1usize;
    loop {
        let t0 = Instant::now();
        for _ in 0..batch {
            f();
        }
        let elapsed_us = t0.elapsed().as_secs_f64() * 1_000_000.0;
        if elapsed_us >= 250.0 || batch >= 16_384 {
            break;
        }
        batch = (batch * 2).min(16_384);
    }
    let n = iters.max(1);
    let mut samples = Vec::with_capacity(n);
    for _ in 0..n {
        let t0 = Instant::now();
        for _ in 0..batch {
            f();
        }
        samples.push((t0.elapsed().as_secs_f64() * 1_000_000.0) / (batch as f64));
    }
    samples.sort_by(f64::total_cmp);
    samples[samples.len() / 2]
}

fn summarize_rounds(mut vals: Vec<f64>) -> (f64, Option<f64>, Option<f64>) {
    vals.sort_by(f64::total_cmp);
    let mid = vals.len() / 2;
    let median_us = if vals.len() % 2 == 1 {
        vals[mid]
    } else {
        (vals[mid - 1] + vals[mid]) * 0.5
    };
    if vals.len() >= 4 {
        (median_us, Some(vals[1]), Some(vals[vals.len() - 2]))
    } else {
        (median_us, vals.first().copied(), vals.last().copied())
    }
}

fn push_json_escaped(out: &mut String, s: &str) {
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
}

struct BenchAdapter {
    venue: VenueId,
    probe_url: Url,
}

impl VenueAdapter for BenchAdapter {
    fn venue_id(&self) -> VenueId {
        self.venue
    }

    fn probe_target(&self, _ctx: &VenueContext) -> Option<VenueProbeTarget> {
        Some(VenueProbeTarget {
            route_key: RouteKey::new_static("venue:binance"),
            url: self.probe_url.clone(),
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
        Ok(vec![TimeFrame::Minute1])
    }

    fn supported_adjustments(&self, _route: &VenueRoute) -> Result<Vec<Adjustment>, MarketError> {
        Ok(vec![Adjustment::None])
    }

    fn order_book_depth(&self, _route: &VenueRoute) -> Result<u16, MarketError> {
        Ok(100)
    }

    fn market_feed(&self) -> Option<&dyn MarketFeedAdapter> {
        Some(self)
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

impl MarketFeedAdapter for BenchAdapter {
    fn candles<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _query: CandleQuery,
    ) -> BoxFuture<'a, Result<Vec<Candle>, MarketError>> {
        Box::pin(std::future::ready(Ok(Vec::new())))
    }

    fn subscribe_candles<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _listing: ListingKey,
        _timeframe: TimeFrame,
        _adjustment: Adjustment,
    ) -> BoxFuture<'a, Result<DataStream<Candle>, MarketError>> {
        Box::pin(std::future::ready(Err(MarketError::ServiceClosed)))
    }

    fn order_book<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        listing: ListingKey,
        _depth: u16,
    ) -> BoxFuture<'a, Result<OrderBookSnapshot, MarketError>> {
        Box::pin(std::future::ready(Ok(OrderBookSnapshot {
            listing,
            sequence: 1,
            timestamp: UnixMillis::ZERO,
            bids: Vec::new(),
            asks: Vec::new(),
        })))
    }

    fn subscribe_order_book<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _listing: ListingKey,
        _depth: u16,
    ) -> BoxFuture<'a, Result<DataStream<OrderBookUpdate>, MarketError>> {
        Box::pin(std::future::ready(Err(MarketError::ServiceClosed)))
    }

    fn trades<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _listing: ListingKey,
        _limit: usize,
    ) -> BoxFuture<'a, Result<Vec<MarketTrade>, MarketError>> {
        Box::pin(std::future::ready(Ok(Vec::new())))
    }

    fn subscribe_trades<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _listing: ListingKey,
    ) -> BoxFuture<'a, Result<DataStream<MarketTrade>, MarketError>> {
        Box::pin(std::future::ready(Err(MarketError::ServiceClosed)))
    }

    fn subscribe_force_orders<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _route: VenueRoute,
    ) -> BoxFuture<'a, Result<DataStream<ForceOrder>, MarketError>> {
        Box::pin(std::future::ready(Err(MarketError::ServiceClosed)))
    }

    fn ticker<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        listing: ListingKey,
    ) -> BoxFuture<'a, Result<Ticker, MarketError>> {
        Box::pin(std::future::ready(Ok(Ticker {
            listing,
            timestamp: UnixMillis::ZERO,
            monotonic_id: None,
            open: Decimal::ONE,
            high: None,
            low: None,
            last: Decimal::ONE,
            volume: Decimal::ZERO,
            quote_volume: None,
            mark_price: None,
            index_price: None,
        })))
    }

    fn all_tickers<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _route: VenueRoute,
    ) -> BoxFuture<'a, Result<Vec<Ticker>, MarketError>> {
        Box::pin(std::future::ready(Ok(Vec::new())))
    }

    fn subscribe_ticker<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _listing: ListingKey,
    ) -> BoxFuture<'a, Result<DataStream<Ticker>, MarketError>> {
        Box::pin(std::future::ready(Err(MarketError::ServiceClosed)))
    }
}

fn build_catalog_for_venue(venue: VenueId, count: usize) -> LoadedCatalog {
    let route = VenueRoute::new_static(venue, BINANCE_SPOT);
    let mut listings = Vec::with_capacity(count);
    for idx in 0..count {
        let base = format_smolstr!("SYM{idx}");
        let inst = Instrument::Spot {
            base,
            quote: SmolStr::new_static("USDT"),
            disambiguator: None,
        };
        let key = inst.listing_key(route.clone());
        listings.push(ListingInfo::new(
            key,
            inst,
            format_smolstr!("SYM{idx}USDT"),
            Decimal::new(1, 2),
            Decimal::new(1, 4),
            QuantityKind::BaseUnits,
            CapabilitySet::bit(CapabilityId::Candlesticks),
        ));
    }
    LoadedCatalog {
        scopes: vec![ScopeDescriptor {
            route,
            capabilities: CapabilitySet::bit(CapabilityId::Candlesticks),
            has_catalog: true,
        }],
        listings,
    }
}

fn main() {
    PerfSuite::spin_warmup_cpu();
    let mut suite = PerfSuite::new();

    let messages_1k: Vec<WsMessage> = (0..1000usize)
        .map(|i| {
            WsMessage::Text(Utf8Bytes::from(format!(
                "sym:{}:price=50000.5,qty=1.25",
                i % 16
            )))
        })
        .collect();

    suite.measure_batched_us(
        "market_runtime_ws_fanout_1sub_1k_frames_us",
        5,
        25,
        500.0,
        || {
            black_box(bench_fan_out_single_and_routed(1, false, &messages_1k));
        },
    );

    suite.measure_batched_us(
        "market_runtime_ws_fanout_16subs_routed_1k_frames_us",
        5,
        25,
        1500.0,
        || {
            black_box(bench_fan_out_single_and_routed(16, true, &messages_1k));
        },
    );

    let store = CatalogStore::new();
    let per_venue = 2_500usize;
    let initial_venues: Vec<(VenueId, LoadedCatalog)> = VenueId::ALL
        .iter()
        .map(|&v| (v, build_catalog_for_venue(v, per_venue)))
        .collect();
    store.replace_venues(initial_venues);
    let lookup_keys: Vec<ListingKey> = (0..1000usize)
        .map(|i| {
            let venue = VenueId::ALL[i % VenueId::ALL.len()];
            ListingKey::new(
                VenueRoute::new_static(venue, BINANCE_SPOT),
                format_smolstr!("SYM{}/USDT", (i * 7) % per_venue),
            )
        })
        .collect();

    suite.measure_batched_us(
        "market_runtime_catalog_load_get_1k_15k_us",
        5,
        25,
        200.0,
        || {
            let guard = store.load();
            let mut hits = 0usize;
            for key in &lookup_keys {
                if guard.get(key).is_some() {
                    hits += 1;
                }
            }
            black_box(hits);
        },
    );

    let kalshi_update = build_catalog_for_venue(VenueId::Kalshi, per_venue);
    suite.measure_batched_us(
        "market_runtime_catalog_rebuild_6venues_15k_us",
        2,
        11,
        25_000.0,
        || {
            let generation = store.replace_venue(VenueId::Kalshi, kalshi_update.clone());
            black_box(generation);
        },
    );

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let transport = Arc::new(TransportHub::new(TransportPolicy {
        allow_plaintext: true,
        ..TransportPolicy::default()
    }));
    let pool = WsConnectionPool::new(
        rt.handle().clone(),
        Arc::clone(&transport),
        ReconnectPolicy::default(),
    );
    let ext_metrics: Vec<WsConnectionMetrics> = (0..12usize)
        .map(|i| WsConnectionMetrics {
            id: format_smolstr!("ext:stream-{i:02}"),
            label: SmolStr::new_static("External"),
            short_label: SmolStr::new_static("EXT"),
            scope: SmolStr::new_static("stream"),
            kind: WsMetricKind::ActiveStream,
            state: WsConnectionState::Connected,
            rtt_ms: Some(15 + i as u32),
            updated_at: UnixMillis::ZERO,
        })
        .collect();
    for m in &ext_metrics {
        pool.upsert_external_metric(m.clone());
    }

    suite.measure_batched_us(
        "market_runtime_ws_metrics_upsert_12streams_unchanged_us",
        5,
        25,
        50.0,
        || {
            for m in &ext_metrics {
                pool.upsert_external_metric(m.clone());
            }
        },
    );

    let (_vtx, vrx) = watch::channel(Arc::new(VenuesSnapshot {
        settings: VenueSettings::default(),
        generation: 1,
        longbridge_credentials_generation: 1,
        kalshi_credentials_generation: 1,
    }));
    let adapter = Arc::new(BenchAdapter {
        venue: VenueId::Binance,
        probe_url: Url::parse("ws://127.0.0.1:9/ws").unwrap(),
    });
    let hub = MarketHub::new(
        rt.handle().clone(),
        Arc::clone(&transport),
        vrx,
        Arc::new(InMemorySecretStore::new()),
        vec![adapter],
        ReconnectPolicy::default(),
    );
    rt.block_on(async {
        hub.load(VenueId::Binance).await.unwrap();
    });
    hub.probe_idle_venues();

    let ticker_key = ListingKey::new(
        VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
        "BTC/USDT",
    );
    suite.measure_batched_us(
        "market_runtime_hub_dispatch_gate_1k_us",
        5,
        25,
        500.0,
        || {
            rt.block_on(async {
                let mut ok = 0usize;
                for _ in 0..1000 {
                    if hub.ticker(ticker_key.clone()).await.is_ok() {
                        ok += 1;
                    }
                }
                black_box(ok);
            });
        },
    );

    suite.measure_batched_us(
        "market_runtime_idle_probe_cooldown_skip_1k_us",
        5,
        25,
        500.0,
        || {
            for _ in 0..1000 {
                hub.probe_idle_venues();
            }
        },
    );

    drop(hub);
    pool.close_all();
    transport.lifecycle().cancel();
    suite.finish();
}

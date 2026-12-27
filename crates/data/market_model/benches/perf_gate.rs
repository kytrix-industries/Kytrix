use std::{
    fmt::Write as _,
    hint::black_box,
    time::{Duration, Instant},
};

use data_core::decimal::Decimal;
use market_model::{
    instrument::{
        CatalogSnapshot, Instrument, InstrumentKind, ListingInfo, ListingKey, QuantityKind,
    },
    venue::{
        BINANCE_SPOT, BINANCE_USD_M_PERP, CapabilityId, CapabilitySet, HYPERLIQUID_CORE_PERP,
        OKX_SPOT, ScopeDescriptor, VenueId, VenueRoute, venues_supporting_mask,
    },
};
use smol_str::SmolStr;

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
        let mut out = String::with_capacity(1024);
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

fn build_fixture() -> (
    Vec<ScopeDescriptor>,
    Vec<ListingInfo>,
    Vec<ListingKey>,
    VenueRoute,
) {
    let routes = [
        VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
        VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP),
        VenueRoute::new_static(VenueId::Okx, OKX_SPOT),
        VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP),
    ];
    let caps = CapabilitySet::bit(CapabilityId::Candlesticks)
        .with(CapabilityId::OrderBook)
        .with(CapabilityId::Tickers);
    let scopes: Vec<ScopeDescriptor> = routes
        .iter()
        .cloned()
        .map(|route| ScopeDescriptor {
            route,
            capabilities: caps,
            has_catalog: true,
        })
        .collect();
    let mut listings = Vec::with_capacity(10_000);
    let mut probe_keys = Vec::with_capacity(1_000);
    for i in 0..10_000usize {
        let route = routes[i & 3].clone();
        let base = SmolStr::new(format!("SYM{i:05}"));
        let instrument = if (i & 1) == 0 {
            Instrument::Spot {
                base,
                quote: SmolStr::new_static("USDT"),
                disambiguator: None,
            }
        } else {
            Instrument::Perpetual {
                base,
                quote: SmolStr::new_static("USDT"),
                settle: SmolStr::new_static("USDT"),
            }
        };
        let key = instrument.listing_key(route);
        if i % 10 == 0 {
            probe_keys.push(key.clone());
        }
        listings.push(ListingInfo::new(
            key,
            instrument,
            SmolStr::new_static("NATIVE"),
            Decimal::new(1, 2),
            Decimal::new(1, 4),
            QuantityKind::BaseUnits,
            caps,
        ));
    }
    let query_route = routes[1].clone();
    (scopes, listings, probe_keys, query_route)
}

fn main() {
    PerfSuite::spin_warmup_cpu();
    let mut suite = PerfSuite::new();

    let (scopes, listings, probe_keys, query_route) = build_fixture();
    suite.measure_batched_us(
        "market_model_catalog_build_10k_listings_us",
        4,
        16,
        10_000.0,
        || {
            let snap = CatalogSnapshot::new(1, scopes.clone(), listings.clone());
            black_box(snap.listings().len());
        },
    );

    let catalog = CatalogSnapshot::new(1, scopes, listings);
    suite.measure_batched_us("market_model_catalog_get_1000_us", 32, 32, 150.0, || {
        let mut acc = 0usize;
        for key in &probe_keys {
            if let Some(info) = catalog.get(black_box(key)) {
                acc += info.symbol().len();
            }
        }
        black_box(acc);
    });

    suite.measure_batched_us(
        "market_model_catalog_listings_for_route_10k_us",
        64,
        32,
        25.0,
        || {
            let mut acc = 0usize;
            for _ in 0..100 {
                acc += catalog.listings_for_route(black_box(&query_route)).len();
            }
            black_box(acc);
        },
    );

    suite.measure_batched_us("market_model_catalog_filter_10k_us", 32, 32, 100.0, || {
        let count = catalog
            .filter_iter(
                Some(CapabilityId::OrderBook),
                Some(InstrumentKind::Perpetual),
                Some(VenueId::Hyperliquid),
            )
            .count();
        black_box(count);
    });

    let sample_listings = catalog.listings_for_venue(VenueId::Binance);
    suite.measure_batched_us(
        "market_model_listing_decimals_1000_us",
        64,
        32,
        15.0,
        || {
            let mut acc = 0u32;
            for info in sample_listings.iter().take(1_000) {
                acc = acc
                    .wrapping_add(info.price_decimals())
                    .wrapping_add(info.qty_decimals());
            }
            black_box(acc);
        },
    );

    suite.measure_batched_us(
        "market_model_capability_venue_mask_10k_us",
        64,
        32,
        150.0,
        || {
            let mut acc = 0usize;
            for i in 0..10_000usize {
                let cap = CapabilityId::ALL[i % CapabilityId::ALL.len()];
                acc += venues_supporting_mask(black_box(cap)).len();
            }
            black_box(acc);
        },
    );

    suite.finish();
}

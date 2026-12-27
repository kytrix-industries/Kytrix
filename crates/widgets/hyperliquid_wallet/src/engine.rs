use std::{collections::VecDeque, sync::Arc};

use ahash::{AHashMap, AHashSet};
use bitflags::bitflags;
use data_core::{
    address::{EvmAddress, EvmTxHash},
    decimal::Decimal,
    time::UnixMillis,
};
use market_model::{
    hyperliquid::{
        HyperliquidAssetContext, HyperliquidFundingEvent, HyperliquidHistoricalOrder,
        HyperliquidLedgerEvent, HyperliquidOpenOrder, HyperliquidPerpetualState,
        HyperliquidPortfolio, HyperliquidSpotPair, HyperliquidSpotState, HyperliquidTwapSliceFill,
        HyperliquidUserFill, HyperliquidVaultEquity,
    },
    instrument::ListingKey,
    market::PositionSide,
};
use smol_str::SmolStr;
use ui::math::clamp_f64;

use crate::{
    alerts::{WalletAlertEvaluator, is_live_feed_ledger_kind},
    analytics::{
        CoinPnlAttribution, ExecutionTimelineModel, ExposureBreakdown, PortfolioAnalytics,
        PriceOracle, TraderAlphaMetrics, build_execution_timeline, compute_coin_pnl_attribution,
        compute_exposure_breakdown, compute_portfolio_analytics, compute_trader_alpha,
        fill_notional_usd, is_flip_fill, is_liquidation_fill,
    },
    config::{
        HistoryWindow, HyperliquidWalletConfig, PortfolioRange, PortfolioScope, SortDirection,
        TimelineWindow, WalletSortKey,
    },
    format::{DEFAULT_STABLE_ASSETS, DisplayPrecision, WalletError, decimal_to_f64},
};

pub const MAX_WALLET_RECORDS: usize = 2_000;
pub const MAX_TABLE_ROWS: usize = 2_000;
pub const LIVE_FEED_MAX_ITEMS: usize = 500;
const MAX_DEDUP_CAPACITY: usize = 4_096;

bitflags! {
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct WalletDirtyFlags: u16 {
        const SIDEBAR          = 1 << 0;
        const OVERVIEW         = 1 << 1;
        const LIVE_FEED        = 1 << 2;
        const DETAIL_KPI       = 1 << 3;
        const DETAIL_ANALYTICS = 1 << 4;
        const DETAIL_TABLE     = 1 << 5;
        const TOOLBAR          = 1 << 6;
        const STATUS           = 1 << 7;
    }
}

#[derive(Clone, Debug, Default)]
pub struct FastPriceBook {
    listing_prices: AHashMap<ListingKey, Decimal>,
    unique_base_listing: AHashMap<SmolStr, Option<ListingKey>>,
    preferred_spot_listing: AHashMap<SmolStr, ListingKey>,
    stable_assets: AHashSet<SmolStr>,
}

impl FastPriceBook {
    pub fn new() -> Self {
        let mut stable_assets = AHashSet::with_capacity(DEFAULT_STABLE_ASSETS.len());
        for stable in DEFAULT_STABLE_ASSETS {
            stable_assets.insert(SmolStr::new_static(stable));
        }
        Self {
            listing_prices: AHashMap::new(),
            unique_base_listing: AHashMap::new(),
            preferred_spot_listing: AHashMap::new(),
            stable_assets,
        }
    }

    pub fn sync_precision(&mut self, precision: &DisplayPrecision) {
        self.stable_assets.clear();
        for stable in DEFAULT_STABLE_ASSETS {
            self.stable_assets.insert(SmolStr::new_static(stable));
        }
        for quote in precision.quote_assets() {
            self.stable_assets.insert(quote.clone());
        }
        self.unique_base_listing.clear();
        for listing in self.listing_prices.keys() {
            if let Some(base) = precision.listing_base_asset(listing) {
                Self::record_unique_base(&mut self.unique_base_listing, base, listing);
            }
        }
    }

    fn record_unique_base(
        map: &mut AHashMap<SmolStr, Option<ListingKey>>,
        base: &str,
        listing: &ListingKey,
    ) {
        if let Some(slot) = map.get_mut(base) {
            if slot.as_ref() != Some(listing) {
                *slot = None;
            }
        } else {
            map.insert(SmolStr::new(base), Some(listing.clone()));
        }
    }

    pub fn update_spot_pairs(
        &mut self,
        pairs: &[HyperliquidSpotPair],
        precision: &DisplayPrecision,
    ) {
        self.sync_precision(precision);
        self.preferred_spot_listing.clear();
        let mut best_rank: AHashMap<SmolStr, usize> = AHashMap::with_capacity(pairs.len());
        let mut ambiguous: AHashSet<SmolStr> = AHashSet::new();

        for pair in pairs {
            let Some(rank) = precision.quote_priority(pair.quote.as_str()) else {
                continue;
            };
            let Some(listing) = precision.pair_listing(pair.base.as_str(), pair.quote.as_str())
            else {
                continue;
            };
            match best_rank.get(&pair.base).copied() {
                None => {
                    best_rank.insert(pair.base.clone(), rank);
                    self.preferred_spot_listing
                        .insert(pair.base.clone(), listing.clone());
                }
                Some(prev) if rank < prev => {
                    ambiguous.remove(&pair.base);
                    best_rank.insert(pair.base.clone(), rank);
                    self.preferred_spot_listing
                        .insert(pair.base.clone(), listing.clone());
                }
                Some(prev) if rank == prev => {
                    ambiguous.insert(pair.base.clone());
                }
                Some(_) => {}
            }
        }
        for base in ambiguous {
            self.preferred_spot_listing.remove(&base);
        }
    }

    pub fn update_contexts_indices(
        &mut self,
        contexts: &[HyperliquidAssetContext],
        precision: &DisplayPrecision,
        changed_indices: &mut Vec<usize>,
    ) -> bool {
        changed_indices.clear();
        let mut changed = false;
        for (idx, ctx) in contexts.iter().enumerate() {
            let Some(price) = ctx.mark_price.or(ctx.mid_price) else {
                continue;
            };
            if let Some(slot) = self.listing_prices.get_mut(&ctx.listing) {
                if *slot != price {
                    *slot = price;
                    changed = true;
                    changed_indices.push(idx);
                }
            } else {
                self.listing_prices.insert(ctx.listing.clone(), price);
                if let Some(base) = precision.listing_base_asset(&ctx.listing) {
                    Self::record_unique_base(&mut self.unique_base_listing, base, &ctx.listing);
                }
                changed = true;
                changed_indices.push(idx);
            }
        }
        changed
    }

    pub fn update_contexts(
        &mut self,
        contexts: &[HyperliquidAssetContext],
        precision: &DisplayPrecision,
    ) -> bool {
        let mut scratch = Vec::new();
        self.update_contexts_indices(contexts, precision, &mut scratch)
    }

    pub fn set_price(&mut self, listing: ListingKey, price: Decimal) {
        self.listing_prices.insert(listing, price);
    }
}

impl PriceOracle for FastPriceBook {
    fn listing_price(&self, listing: &ListingKey) -> Option<Decimal> {
        self.listing_prices.get(listing).copied()
    }

    fn spot_price(&self, asset: &str) -> Option<Decimal> {
        if self.is_stable(asset) {
            return Some(Decimal::ONE);
        }
        if let Some(listing) = self.preferred_spot_listing.get(asset)
            && let Some(price) = self.listing_prices.get(listing).copied()
        {
            return Some(price);
        }
        self.unique_base_listing
            .get(asset)
            .and_then(|opt| opt.as_ref())
            .and_then(|listing| self.listing_prices.get(listing).copied())
    }

    fn is_stable(&self, asset: &str) -> bool {
        self.stable_assets.contains(asset)
    }
}

#[derive(Clone, Debug)]
struct BoundedDedup<K: Eq + std::hash::Hash + Clone> {
    set: AHashSet<K>,
    order: VecDeque<K>,
    capacity: usize,
}

impl<K: Eq + std::hash::Hash + Clone> Default for BoundedDedup<K> {
    fn default() -> Self {
        Self::new(MAX_DEDUP_CAPACITY)
    }
}

impl<K: Eq + std::hash::Hash + Clone> BoundedDedup<K> {
    fn new(capacity: usize) -> Self {
        Self {
            set: AHashSet::with_capacity(capacity.min(512)),
            order: VecDeque::with_capacity(capacity.min(512)),
            capacity: capacity.max(1),
        }
    }

    fn insert(&mut self, key: K) -> bool {
        if self.set.contains(&key) {
            return false;
        }
        if self.order.len() == self.capacity
            && let Some(old) = self.order.pop_front()
        {
            self.set.remove(&old);
        }
        self.set.insert(key.clone());
        self.order.push_back(key);
        true
    }
}

#[derive(Clone, Debug)]
struct CachedExposure {
    core_rev: u64,
    vaults_rev: u64,
    price_rev: u64,
    value: Arc<ExposureBreakdown>,
}

#[derive(Clone, Debug)]
struct CachedPortfolio {
    portfolio_rev: u64,
    range: PortfolioRange,
    scope: PortfolioScope,
    value: Arc<PortfolioAnalytics>,
}

#[derive(Clone, Debug)]
struct CachedAlpha {
    fills_rev: u64,
    fundings_rev: u64,
    window: HistoryWindow,
    now_bucket_ms: i64,
    alpha: Arc<TraderAlphaMetrics>,
    coins: Arc<[CoinPnlAttribution]>,
}

#[derive(Clone, Debug)]
struct CachedTimeline {
    fills_rev: u64,
    window: TimelineWindow,
    now_bucket_ms: i64,
    bucket_count: usize,
    model: Arc<ExecutionTimelineModel>,
}

#[derive(Clone, Debug, Default)]
struct AnalyticsCache {
    exposure: Option<CachedExposure>,
    portfolio: Option<CachedPortfolio>,
    alpha: Option<CachedAlpha>,
    timeline: Option<CachedTimeline>,
}

#[derive(Clone, Debug)]
pub struct WalletAccountState {
    pub address: EvmAddress,
    pub perp: HyperliquidPerpetualState,
    pub spot: HyperliquidSpotState,
    pub vaults: Vec<HyperliquidVaultEquity>,
    pub portfolio: HyperliquidPortfolio,
    pub open_orders_by_dex: AHashMap<Option<SmolStr>, Vec<HyperliquidOpenOrder>>,
    pub merged_open_orders: Vec<HyperliquidOpenOrder>,
    pub historical_orders: Vec<HyperliquidHistoricalOrder>,
    pub fills: Vec<HyperliquidUserFill>,
    pub ledger: Vec<HyperliquidLedgerEvent>,
    pub fundings: Vec<HyperliquidFundingEvent>,
    pub twap_fills: Vec<HyperliquidTwapSliceFill>,
    fill_dedup: BoundedDedup<(u64, ListingKey, UnixMillis)>,
    ledger_dedup: BoundedDedup<(Option<EvmTxHash>, SmolStr, UnixMillis)>,
    funding_dedup: BoundedDedup<(Option<EvmTxHash>, ListingKey, UnixMillis)>,
    twap_dedup: BoundedDedup<(u64, u64, UnixMillis)>,
    pub core_rev: u64,
    pub price_rev: u64,
    pub fills_rev: u64,
    pub ledger_rev: u64,
    pub orders_rev: u64,
    pub fundings_rev: u64,
    pub twap_rev: u64,
    pub portfolio_rev: u64,
    pub vaults_rev: u64,
    pub initial_loaded: bool,
    pub suppress_alerts: bool,
    pub degraded: bool,
    pub error: Option<WalletError>,
    pub last_sync_ms: Option<i64>,
    cache: AnalyticsCache,
}

impl WalletAccountState {
    pub fn new(address: EvmAddress) -> Self {
        Self {
            address,
            perp: HyperliquidPerpetualState::default(),
            spot: HyperliquidSpotState::default(),
            vaults: Vec::new(),
            portfolio: HyperliquidPortfolio::default(),
            open_orders_by_dex: AHashMap::new(),
            merged_open_orders: Vec::new(),
            historical_orders: Vec::new(),
            fills: Vec::new(),
            ledger: Vec::new(),
            fundings: Vec::new(),
            twap_fills: Vec::new(),
            fill_dedup: BoundedDedup::default(),
            ledger_dedup: BoundedDedup::default(),
            funding_dedup: BoundedDedup::default(),
            twap_dedup: BoundedDedup::default(),
            core_rev: 0,
            price_rev: 0,
            fills_rev: 0,
            ledger_rev: 0,
            orders_rev: 0,
            fundings_rev: 0,
            twap_rev: 0,
            portfolio_rev: 0,
            vaults_rev: 0,
            initial_loaded: false,
            suppress_alerts: false,
            degraded: false,
            error: None,
            last_sync_ms: None,
            cache: AnalyticsCache::default(),
        }
    }

    pub fn set_clearinghouse(&mut self, perp: HyperliquidPerpetualState) {
        self.perp = perp;
        self.core_rev = self.core_rev.wrapping_add(1);
    }

    pub fn set_spot(&mut self, spot: HyperliquidSpotState) {
        self.spot = spot;
        self.core_rev = self.core_rev.wrapping_add(1);
    }

    pub fn set_vaults(&mut self, mut vaults: Vec<HyperliquidVaultEquity>) {
        vaults.sort_unstable_by(|a, b| {
            b.equity
                .cmp(&a.equity)
                .then_with(|| a.vault_address.cmp(&b.vault_address))
        });
        vaults.truncate(MAX_WALLET_RECORDS);
        self.vaults = vaults;
        self.vaults_rev = self.vaults_rev.wrapping_add(1);
    }

    pub fn set_portfolio(&mut self, portfolio: HyperliquidPortfolio) {
        self.portfolio = portfolio;
        self.portfolio_rev = self.portfolio_rev.wrapping_add(1);
    }

    pub fn replace_open_orders(&mut self, dex: Option<SmolStr>, orders: Vec<HyperliquidOpenOrder>) {
        self.open_orders_by_dex.insert(dex, orders);
        self.rebuild_merged_open_orders();
    }

    pub fn replace_all_open_orders(&mut self, orders: Vec<HyperliquidOpenOrder>) {
        self.open_orders_by_dex.clear();
        for order in orders {
            self.open_orders_by_dex
                .entry(order.dex.clone())
                .or_default()
                .push(order);
        }
        self.rebuild_merged_open_orders();
    }

    fn rebuild_merged_open_orders(&mut self) {
        let total: usize = self.open_orders_by_dex.values().map(Vec::len).sum();
        self.merged_open_orders.clear();
        self.merged_open_orders
            .reserve(total.min(MAX_WALLET_RECORDS));
        for list in self.open_orders_by_dex.values() {
            self.merged_open_orders.extend(list.iter().cloned());
        }
        self.merged_open_orders.sort_unstable_by(|a, b| {
            b.timestamp
                .cmp(&a.timestamp)
                .then_with(|| b.order_id.cmp(&a.order_id))
        });
        self.merged_open_orders.truncate(MAX_WALLET_RECORDS);
        self.orders_rev = self.orders_rev.wrapping_add(1);
    }

    pub fn set_historical_orders(&mut self, mut orders: Vec<HyperliquidHistoricalOrder>) {
        orders.sort_unstable_by(|a, b| {
            b.timestamp
                .cmp(&a.timestamp)
                .then_with(|| b.order_id.cmp(&a.order_id))
        });
        orders.truncate(MAX_WALLET_RECORDS);
        self.historical_orders = orders;
        self.orders_rev = self.orders_rev.wrapping_add(1);
    }

    pub fn ingest_fills(&mut self, fills: Vec<HyperliquidUserFill>) -> Vec<HyperliquidUserFill> {
        let mut incoming = Vec::new();
        for fill in fills {
            let key = (fill.tid, fill.listing.clone(), fill.timestamp);
            if self.fill_dedup.insert(key) {
                incoming.push(fill);
            }
        }
        if incoming.is_empty() {
            return incoming;
        }
        let added = incoming.clone();
        insert_sorted_records(&mut self.fills, incoming, MAX_WALLET_RECORDS, |a, b| {
            b.timestamp
                .cmp(&a.timestamp)
                .then_with(|| b.tid.cmp(&a.tid))
        });
        self.fills_rev = self.fills_rev.wrapping_add(1);
        added
    }

    pub fn ingest_ledger(
        &mut self,
        events: Vec<HyperliquidLedgerEvent>,
    ) -> Vec<HyperliquidLedgerEvent> {
        let mut incoming = Vec::new();
        for event in events {
            let key = (event.hash, event.kind.clone(), event.timestamp);
            if self.ledger_dedup.insert(key) {
                incoming.push(event);
            }
        }
        if incoming.is_empty() {
            return incoming;
        }
        let added = incoming.clone();
        insert_sorted_records(&mut self.ledger, incoming, MAX_WALLET_RECORDS, |a, b| {
            b.timestamp
                .cmp(&a.timestamp)
                .then_with(|| a.hash.cmp(&b.hash))
        });
        self.ledger_rev = self.ledger_rev.wrapping_add(1);
        added
    }

    pub fn ingest_fundings(&mut self, events: Vec<HyperliquidFundingEvent>) -> usize {
        let mut incoming = Vec::new();
        for event in events {
            let key = (event.hash, event.listing.clone(), event.timestamp);
            if self.funding_dedup.insert(key) {
                incoming.push(event);
            }
        }
        let count = incoming.len();
        if count > 0 {
            insert_sorted_records(&mut self.fundings, incoming, MAX_WALLET_RECORDS, |a, b| {
                b.timestamp
                    .cmp(&a.timestamp)
                    .then_with(|| a.hash.cmp(&b.hash))
            });
            self.fundings_rev = self.fundings_rev.wrapping_add(1);
        }
        count
    }

    pub fn ingest_twap_fills(&mut self, fills: Vec<HyperliquidTwapSliceFill>) -> usize {
        let mut incoming = Vec::new();
        for slice in fills {
            let key = (slice.twap_id, slice.fill.tid, slice.fill.timestamp);
            if self.twap_dedup.insert(key) {
                incoming.push(slice);
            }
        }
        let count = incoming.len();
        if count > 0 {
            insert_sorted_records(
                &mut self.twap_fills,
                incoming,
                MAX_WALLET_RECORDS,
                |a, b| {
                    b.fill
                        .timestamp
                        .cmp(&a.fill.timestamp)
                        .then_with(|| b.fill.tid.cmp(&a.fill.tid))
                },
            );
            self.twap_rev = self.twap_rev.wrapping_add(1);
        }
        count
    }

    pub fn mark_price_tick(&mut self) {
        self.price_rev = self.price_rev.wrapping_add(1);
    }

    pub fn exposure_arc(&mut self, oracle: &dyn PriceOracle) -> Arc<ExposureBreakdown> {
        let valid = self.cache.exposure.as_ref().is_some_and(|c| {
            c.core_rev == self.core_rev
                && c.vaults_rev == self.vaults_rev
                && c.price_rev == self.price_rev
        });
        if !valid {
            let value = Arc::new(compute_exposure_breakdown(
                &self.perp,
                &self.spot,
                &self.vaults,
                oracle,
            ));
            self.cache.exposure = Some(CachedExposure {
                core_rev: self.core_rev,
                vaults_rev: self.vaults_rev,
                price_rev: self.price_rev,
                value,
            });
        }
        Arc::clone(&self.cache.exposure.as_ref().expect("cached exposure").value)
    }

    pub fn exposure(&mut self, oracle: &dyn PriceOracle) -> &ExposureBreakdown {
        let valid = self.cache.exposure.as_ref().is_some_and(|c| {
            c.core_rev == self.core_rev
                && c.vaults_rev == self.vaults_rev
                && c.price_rev == self.price_rev
        });
        if !valid {
            let value = Arc::new(compute_exposure_breakdown(
                &self.perp,
                &self.spot,
                &self.vaults,
                oracle,
            ));
            self.cache.exposure = Some(CachedExposure {
                core_rev: self.core_rev,
                vaults_rev: self.vaults_rev,
                price_rev: self.price_rev,
                value,
            });
        }
        self.cache
            .exposure
            .as_ref()
            .expect("cached exposure")
            .value
            .as_ref()
    }

    pub fn portfolio_analytics(
        &mut self,
        range: PortfolioRange,
        scope: PortfolioScope,
    ) -> &PortfolioAnalytics {
        let valid = self.cache.portfolio.as_ref().is_some_and(|c| {
            c.portfolio_rev == self.portfolio_rev && c.range == range && c.scope == scope
        });
        if !valid {
            let value = Arc::new(compute_portfolio_analytics(&self.portfolio, range, scope));
            self.cache.portfolio = Some(CachedPortfolio {
                portfolio_rev: self.portfolio_rev,
                range,
                scope,
                value,
            });
        }
        self.cache
            .portfolio
            .as_ref()
            .expect("cached portfolio")
            .value
            .as_ref()
    }

    pub fn alpha_and_coins(
        &mut self,
        window: HistoryWindow,
        now_ms: i64,
    ) -> (&TraderAlphaMetrics, &[CoinPnlAttribution]) {
        let now_bucket_ms = now_ms / 60_000;
        let valid = self.cache.alpha.as_ref().is_some_and(|c| {
            c.fills_rev == self.fills_rev
                && c.fundings_rev == self.fundings_rev
                && c.window == window
                && c.now_bucket_ms == now_bucket_ms
        });
        if !valid {
            let start = Some(now_ms.saturating_sub(window.duration_ms()));
            let end = Some(now_ms);
            let alpha = Arc::new(compute_trader_alpha(
                &self.fills,
                &self.fundings,
                start,
                end,
            ));
            let coins: Arc<[CoinPnlAttribution]> =
                compute_coin_pnl_attribution(&self.fills, &self.fundings, start, end).into();
            self.cache.alpha = Some(CachedAlpha {
                fills_rev: self.fills_rev,
                fundings_rev: self.fundings_rev,
                window,
                now_bucket_ms,
                alpha,
                coins,
            });
        }
        let cached = self.cache.alpha.as_ref().expect("cached alpha");
        (cached.alpha.as_ref(), cached.coins.as_ref())
    }

    pub fn execution_timeline(
        &mut self,
        window: TimelineWindow,
        now_ms: i64,
        bucket_count: usize,
    ) -> &ExecutionTimelineModel {
        let now_bucket_ms = now_ms / 1_000;
        let valid = self.cache.timeline.as_ref().is_some_and(|c| {
            c.fills_rev == self.fills_rev
                && c.window == window
                && c.now_bucket_ms == now_bucket_ms
                && c.bucket_count == bucket_count
        });
        if !valid {
            let model = Arc::new(build_execution_timeline(
                &self.fills,
                window,
                now_ms,
                bucket_count,
            ));
            self.cache.timeline = Some(CachedTimeline {
                fills_rev: self.fills_rev,
                window,
                now_bucket_ms,
                bucket_count,
                model,
            });
        }
        self.cache
            .timeline
            .as_ref()
            .expect("cached timeline")
            .model
            .as_ref()
    }

    pub fn sparkline_values(&mut self, range: PortfolioRange, scope: PortfolioScope) -> Vec<f64> {
        let pa = self.portfolio_analytics(range, scope);
        pa.account_value_points.iter().map(|p| p.value).collect()
    }

    pub fn available_dexes(&self) -> Vec<SmolStr> {
        let mut set: AHashSet<SmolStr> = AHashSet::new();
        for pos in &self.perp.positions {
            if let Some(dex) = &pos.dex
                && !dex.is_empty()
            {
                set.insert(dex.clone());
            }
        }
        for ord in &self.merged_open_orders {
            if let Some(dex) = &ord.dex
                && !dex.is_empty()
            {
                set.insert(dex.clone());
            }
        }
        let mut out: Vec<SmolStr> = set.into_iter().collect();
        out.sort_unstable();
        out
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum LiveFeedCategory {
    #[default]
    All,
    FillsAndPositions,
    LiqAndFlips,
    Transfers,
}

impl LiveFeedCategory {
    pub const ALL: [Self; 4] = [
        Self::All,
        Self::FillsAndPositions,
        Self::LiqAndFlips,
        Self::Transfers,
    ];

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::All => "widget.hyperliquid_wallet.feed_cat_all",
            Self::FillsAndPositions => "widget.hyperliquid_wallet.feed_cat_fills",
            Self::LiqAndFlips => "widget.hyperliquid_wallet.feed_cat_liq_flips",
            Self::Transfers => "widget.hyperliquid_wallet.feed_cat_transfers",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LiveFeedKind {
    Fill(HyperliquidUserFill),
    Ledger(HyperliquidLedgerEvent),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveFeedEntry {
    pub wallet: EvmAddress,
    pub timestamp: UnixMillis,
    pub coin: SmolStr,
    pub notional_usd: Decimal,
    pub is_liquidation: bool,
    pub is_flip: bool,
    pub is_transfer: bool,
    pub tx_hash: Option<EvmTxHash>,
    pub kind: LiveFeedKind,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum LiveFeedDedupKey {
    Fill {
        wallet: EvmAddress,
        tid: u64,
        listing: ListingKey,
        timestamp: UnixMillis,
    },
    Ledger {
        wallet: EvmAddress,
        hash: Option<EvmTxHash>,
        kind: SmolStr,
        timestamp: UnixMillis,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LiveFeedFilter {
    pub wallet: Option<EvmAddress>,
    pub tag: Option<SmolStr>,
    pub category: LiveFeedCategory,
    pub min_notional_usd: u64,
}

#[derive(Clone, Debug)]
pub struct LiveFeedStore {
    entries: VecDeque<LiveFeedEntry>,
    dedup: AHashSet<LiveFeedDedupKey>,
    rev: u64,
}

impl Default for LiveFeedStore {
    fn default() -> Self {
        Self::new()
    }
}

impl LiveFeedStore {
    pub fn new() -> Self {
        Self {
            entries: VecDeque::with_capacity(LIVE_FEED_MAX_ITEMS),
            dedup: AHashSet::with_capacity(LIVE_FEED_MAX_ITEMS),
            rev: 0,
        }
    }

    pub const fn rev(&self) -> u64 {
        self.rev
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn entries(&self) -> &VecDeque<LiveFeedEntry> {
        &self.entries
    }

    pub fn get(&self, index: usize) -> Option<&LiveFeedEntry> {
        self.entries.get(index)
    }

    pub fn would_accept_timestamp(&self, timestamp: UnixMillis) -> bool {
        self.entries.len() < LIVE_FEED_MAX_ITEMS
            || self
                .entries
                .back()
                .is_none_or(|tail| timestamp >= tail.timestamp)
    }

    pub fn push_fill(&mut self, fill: HyperliquidUserFill) -> bool {
        if !self.would_accept_timestamp(fill.timestamp) {
            return false;
        }
        let key = LiveFeedDedupKey::Fill {
            wallet: fill.address,
            tid: fill.tid,
            listing: fill.listing.clone(),
            timestamp: fill.timestamp,
        };
        if !self.dedup.insert(key) {
            return false;
        }
        let entry = LiveFeedEntry {
            wallet: fill.address,
            timestamp: fill.timestamp,
            coin: fill.listing.symbol.clone(),
            notional_usd: fill_notional_usd(&fill),
            is_liquidation: is_liquidation_fill(&fill),
            is_flip: is_flip_fill(&fill),
            is_transfer: false,
            tx_hash: fill.hash,
            kind: LiveFeedKind::Fill(fill),
        };
        self.insert_sorted_bounded(entry);
        true
    }

    pub fn push_ledger(&mut self, event: HyperliquidLedgerEvent) -> bool {
        if !is_live_feed_ledger_kind(event.kind.as_str())
            || !self.would_accept_timestamp(event.timestamp)
        {
            return false;
        }
        let key = LiveFeedDedupKey::Ledger {
            wallet: event.address,
            hash: event.hash,
            kind: event.kind.clone(),
            timestamp: event.timestamp,
        };
        if !self.dedup.insert(key) {
            return false;
        }
        let notional_usd = event
            .value
            .or(event.amount)
            .map(|d| d.abs())
            .unwrap_or(Decimal::ZERO);
        let coin = event
            .asset
            .clone()
            .unwrap_or_else(|| SmolStr::new_static("USDC"));
        let is_liq = event.kind.as_str() == "liquidation";
        let entry = LiveFeedEntry {
            wallet: event.address,
            timestamp: event.timestamp,
            coin,
            notional_usd,
            is_liquidation: is_liq,
            is_flip: false,
            is_transfer: !is_liq,
            tx_hash: event.hash,
            kind: LiveFeedKind::Ledger(event),
        };
        self.insert_sorted_bounded(entry);
        true
    }

    fn insert_sorted_bounded(&mut self, entry: LiveFeedEntry) {
        let mut lo = 0usize;
        let mut hi = self.entries.len();
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if self.entries[mid].timestamp > entry.timestamp {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let pos = lo;
        if pos >= LIVE_FEED_MAX_ITEMS {
            self.remove_dedup(&entry);
            return;
        }
        self.entries.insert(pos, entry);
        while self.entries.len() > LIVE_FEED_MAX_ITEMS {
            if let Some(evicted) = self.entries.pop_back() {
                self.remove_dedup(&evicted);
            }
        }
        self.rev = self.rev.wrapping_add(1);
    }

    fn remove_dedup(&mut self, entry: &LiveFeedEntry) {
        let key = match &entry.kind {
            LiveFeedKind::Fill(f) => LiveFeedDedupKey::Fill {
                wallet: f.address,
                tid: f.tid,
                listing: f.listing.clone(),
                timestamp: f.timestamp,
            },
            LiveFeedKind::Ledger(e) => LiveFeedDedupKey::Ledger {
                wallet: e.address,
                hash: e.hash,
                kind: e.kind.clone(),
                timestamp: e.timestamp,
            },
        };
        self.dedup.remove(&key);
    }

    pub fn retain_wallets(&mut self, active: &AHashSet<EvmAddress>) {
        let prev_len = self.entries.len();
        let mut evicted_keys = Vec::new();
        self.entries.retain(|e| {
            let keep = active.contains(&e.wallet);
            if !keep {
                evicted_keys.push(match &e.kind {
                    LiveFeedKind::Fill(f) => LiveFeedDedupKey::Fill {
                        wallet: f.address,
                        tid: f.tid,
                        listing: f.listing.clone(),
                        timestamp: f.timestamp,
                    },
                    LiveFeedKind::Ledger(ev) => LiveFeedDedupKey::Ledger {
                        wallet: ev.address,
                        hash: ev.hash,
                        kind: ev.kind.clone(),
                        timestamp: ev.timestamp,
                    },
                });
            }
            keep
        });
        for key in evicted_keys {
            self.dedup.remove(&key);
        }
        if self.entries.len() != prev_len {
            self.rev = self.rev.wrapping_add(1);
        }
    }

    pub fn project_indices(
        &self,
        filter: &LiveFeedFilter,
        config: &HyperliquidWalletConfig,
        out: &mut Vec<usize>,
    ) {
        out.clear();
        let min_notional = Decimal::from(filter.min_notional_usd);
        for (idx, entry) in self.entries.iter().enumerate() {
            if let Some(target_wallet) = filter.wallet
                && entry.wallet != target_wallet
            {
                continue;
            }
            if let Some(tag) = &filter.tag {
                let has_tag = config
                    .entry(entry.wallet)
                    .is_some_and(|w| w.has_tag(tag.as_str()));
                if !has_tag {
                    continue;
                }
            }
            if entry.notional_usd < min_notional {
                continue;
            }
            let cat_ok = match filter.category {
                LiveFeedCategory::All => true,
                LiveFeedCategory::FillsAndPositions => !entry.is_transfer,
                LiveFeedCategory::LiqAndFlips => entry.is_liquidation || entry.is_flip,
                LiveFeedCategory::Transfers => entry.is_transfer,
            };
            if cat_ok {
                out.push(idx);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TableKind {
    PerpPositions,
    SpotBalances,
    VaultEquities,
    OpenOrders,
    HistoricalOrders,
    TwapFills,
    Fills,
    LedgerTransfers,
    FundingHistory,
    LiveFeed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TableSortColumn {
    #[default]
    Default,
    Time,
    Coin,
    Side,
    Size,
    Price,
    Value,
    Pnl,
    Roe,
    Leverage,
    LiqDistance,
    Funding,
    Fee,
    Share,
    AvgEntry,
    Status,
    Rate,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableQuery {
    pub kind: TableKind,
    pub sort_col: TableSortColumn,
    pub sort_dir: SortDirection,
    pub search_coin: SmolStr,
    pub dex_filter: Option<SmolStr>,
    pub hide_spot_dust: bool,
    pub time_bucket_filter: Option<(i64, i64)>,
}

impl TableQuery {
    pub fn for_kind(kind: TableKind) -> Self {
        Self {
            kind,
            sort_col: TableSortColumn::Default,
            sort_dir: SortDirection::Desc,
            search_coin: SmolStr::new_static(""),
            dex_filter: None,
            hide_spot_dust: false,
            time_bucket_filter: None,
        }
    }
}

pub(crate) fn contains_ci(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.len() > h.len() {
        return false;
    }
    let first = n[0];
    let limit = h.len() - n.len();
    let mut i = 0;
    while i <= limit {
        if h[i].eq_ignore_ascii_case(&first) {
            let mut ok = true;
            let mut j = 1;
            while j < n.len() {
                if !h[i + j].eq_ignore_ascii_case(&n[j]) {
                    ok = false;
                    break;
                }
                j += 1;
            }
            if ok {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn insert_sorted_records<T, F>(dest: &mut Vec<T>, mut incoming: Vec<T>, max_len: usize, mut cmp: F)
where
    F: FnMut(&T, &T) -> std::cmp::Ordering,
{
    if incoming.is_empty() {
        return;
    }
    if dest.is_empty() {
        incoming.sort_unstable_by(&mut cmp);
        incoming.truncate(max_len);
        *dest = incoming;
        return;
    }
    if incoming.len() <= 16 {
        for item in incoming {
            if dest.len() == max_len
                && let Some(last) = dest.last()
                && cmp(&item, last) != std::cmp::Ordering::Less
            {
                continue;
            }
            let pos =
                dest.partition_point(|existing| cmp(existing, &item) == std::cmp::Ordering::Less);
            if pos < max_len {
                if dest.len() == max_len {
                    dest.pop();
                }
                dest.insert(pos, item);
            }
        }
        return;
    }
    incoming.sort_unstable_by(&mut cmp);
    incoming.truncate(max_len);
    let old = std::mem::take(dest);
    let cap = (old.len() + incoming.len()).min(max_len);
    let mut merged = Vec::with_capacity(cap);
    let mut a_iter = old.into_iter().peekable();
    let mut b_iter = incoming.into_iter().peekable();
    while merged.len() < cap {
        match (a_iter.peek(), b_iter.peek()) {
            (Some(a), Some(b)) => {
                if cmp(a, b) != std::cmp::Ordering::Greater {
                    merged.push(a_iter.next().expect("a"));
                } else {
                    merged.push(b_iter.next().expect("b"));
                }
            }
            (Some(_), None) => merged.push(a_iter.next().expect("a")),
            (None, Some(_)) => merged.push(b_iter.next().expect("b")),
            (None, None) => break,
        }
    }
    *dest = merged;
}

fn matches_dex_filter(dex: Option<&SmolStr>, filter: Option<&SmolStr>) -> bool {
    match filter {
        None => true,
        Some(f) if f.is_empty() => dex.is_none_or(|d| d.is_empty()),
        Some(f) => dex.is_some_and(|d| d == f),
    }
}

fn cmp_opt_dec(a: Option<Decimal>, b: Option<Decimal>, dir: SortDirection) -> std::cmp::Ordering {
    let ord = match (a, b) {
        (Some(x), Some(y)) => x.cmp(&y),
        (Some(_), None) => std::cmp::Ordering::Greater,
        (None, Some(_)) => std::cmp::Ordering::Less,
        (None, None) => std::cmp::Ordering::Equal,
    };
    match dir {
        SortDirection::Asc => ord,
        SortDirection::Desc => ord.reverse(),
    }
}

fn cmp_opt_f64(a: Option<f64>, b: Option<f64>, dir: SortDirection) -> std::cmp::Ordering {
    let ord = match (a, b) {
        (Some(x), Some(y)) => x.total_cmp(&y),
        (Some(_), None) => std::cmp::Ordering::Greater,
        (None, Some(_)) => std::cmp::Ordering::Less,
        (None, None) => std::cmp::Ordering::Equal,
    };
    match dir {
        SortDirection::Asc => ord,
        SortDirection::Desc => ord.reverse(),
    }
}

fn cmp_dir<T: Ord>(a: &T, b: &T, dir: SortDirection) -> std::cmp::Ordering {
    let ord = a.cmp(b);
    match dir {
        SortDirection::Asc => ord,
        SortDirection::Desc => ord.reverse(),
    }
}

#[derive(Clone, Debug, Default)]
pub struct TableViewProjection {
    indices: Vec<usize>,
    keyed_dec_scratch: Vec<(Decimal, usize)>,
    cached_rev: u64,
    cached_query: Option<TableQuery>,
}

impl TableViewProjection {
    pub fn indices(&self) -> &[usize] {
        &self.indices
    }

    pub fn invalidate(&mut self) {
        self.cached_query = None;
    }

    pub fn project_wallet(
        &mut self,
        wallet: &mut WalletAccountState,
        oracle: &dyn PriceOracle,
        query: &TableQuery,
    ) -> &[usize] {
        let rev = match query.kind {
            TableKind::PerpPositions | TableKind::SpotBalances => {
                wallet.core_rev ^ wallet.price_rev.rotate_left(17)
            }
            TableKind::VaultEquities => wallet.vaults_rev,
            TableKind::OpenOrders | TableKind::HistoricalOrders => wallet.orders_rev,
            TableKind::TwapFills => wallet.twap_rev,
            TableKind::Fills => wallet.fills_rev,
            TableKind::LedgerTransfers => wallet.ledger_rev,
            TableKind::FundingHistory => wallet.fundings_rev,
            TableKind::LiveFeed => 0,
        };

        if self.cached_rev == rev && self.cached_query.as_ref() == Some(query) {
            return &self.indices;
        }

        self.indices.clear();
        let needle = query.search_coin.trim();
        let dex_f = query.dex_filter.as_ref();
        let dir = query.sort_dir;

        match query.kind {
            TableKind::PerpPositions => {
                let exposure = wallet.exposure_arc(oracle);
                for (i, pos) in wallet.perp.positions.iter().enumerate() {
                    if contains_ci(pos.listing.symbol.as_str(), needle)
                        && matches_dex_filter(pos.dex.as_ref(), dex_f)
                    {
                        self.indices.push(i);
                    }
                }
                self.indices.sort_unstable_by(|&ia, &ib| {
                    let pa = &wallet.perp.positions[ia];
                    let pb = &wallet.perp.positions[ib];
                    let va = &exposure.perp_rows[ia];
                    let vb = &exposure.perp_rows[ib];
                    match query.sort_col {
                        TableSortColumn::Coin => {
                            cmp_dir(&pa.listing.symbol, &pb.listing.symbol, dir)
                        }
                        TableSortColumn::Side => {
                            let sa = matches!(pa.side, PositionSide::Long) as u8;
                            let sb = matches!(pb.side, PositionSide::Long) as u8;
                            cmp_dir(&sa, &sb, dir)
                        }
                        TableSortColumn::Size => cmp_dir(&pa.size.abs(), &pb.size.abs(), dir),
                        TableSortColumn::Price => cmp_opt_dec(va.live_mark, vb.live_mark, dir),
                        TableSortColumn::Value | TableSortColumn::Default => {
                            cmp_dir(&va.live_notional, &vb.live_notional, dir)
                        }
                        TableSortColumn::Pnl => cmp_dir(&va.live_upnl, &vb.live_upnl, dir),
                        TableSortColumn::Roe => cmp_opt_f64(va.live_roe_pct, vb.live_roe_pct, dir),
                        TableSortColumn::Leverage => {
                            let la = pa.leverage.map(|l| l.value);
                            let lb = pb.leverage.map(|l| l.value);
                            cmp_dir(&la, &lb, dir)
                        }
                        TableSortColumn::LiqDistance => {
                            cmp_opt_f64(va.liq_distance_pct, vb.liq_distance_pct, dir)
                        }
                        TableSortColumn::Funding => {
                            cmp_dir(&pa.funding_since_open, &pb.funding_since_open, dir)
                        }
                        _ => ia.cmp(&ib),
                    }
                    .then_with(|| ia.cmp(&ib))
                });
            }
            TableKind::SpotBalances => {
                let exposure = wallet.exposure_arc(oracle);
                for (i, bal) in wallet.spot.balances.iter().enumerate() {
                    let val_row = &exposure.spot_rows[i];
                    if query.hide_spot_dust && val_row.is_dust {
                        continue;
                    }
                    if contains_ci(bal.asset.as_str(), needle) {
                        self.indices.push(i);
                    }
                }
                self.indices.sort_unstable_by(|&ia, &ib| {
                    let ba = &wallet.spot.balances[ia];
                    let bb = &wallet.spot.balances[ib];
                    let va = &exposure.spot_rows[ia];
                    let vb = &exposure.spot_rows[ib];
                    match query.sort_col {
                        TableSortColumn::Coin => cmp_dir(&ba.asset, &bb.asset, dir),
                        TableSortColumn::Size => cmp_dir(&ba.total, &bb.total, dir),
                        TableSortColumn::Price => cmp_opt_dec(va.live_price, vb.live_price, dir),
                        TableSortColumn::Value | TableSortColumn::Default => {
                            cmp_opt_dec(va.value, vb.value, dir)
                        }
                        TableSortColumn::Share => cmp_opt_f64(va.share_pct, vb.share_pct, dir),
                        TableSortColumn::AvgEntry => cmp_opt_dec(va.avg_entry, vb.avg_entry, dir),
                        TableSortColumn::Pnl => cmp_opt_dec(va.spot_upnl, vb.spot_upnl, dir),
                        TableSortColumn::Roe => cmp_opt_f64(va.spot_roe_pct, vb.spot_roe_pct, dir),
                        _ => ia.cmp(&ib),
                    }
                    .then_with(|| ia.cmp(&ib))
                });
            }
            TableKind::VaultEquities => {
                for (i, v) in wallet.vaults.iter().enumerate() {
                    let hex = v.vault_address.to_hex();
                    if contains_ci(hex.as_str(), needle) {
                        self.indices.push(i);
                    }
                }
                self.indices.sort_unstable_by(|&ia, &ib| {
                    let va = &wallet.vaults[ia];
                    let vb = &wallet.vaults[ib];
                    match query.sort_col {
                        TableSortColumn::Value | TableSortColumn::Default => {
                            cmp_dir(&va.equity, &vb.equity, dir)
                        }
                        TableSortColumn::Time => cmp_dir(&va.locked_until, &vb.locked_until, dir),
                        _ => ia.cmp(&ib),
                    }
                    .then_with(|| ia.cmp(&ib))
                });
            }
            TableKind::OpenOrders => {
                for (i, ord) in wallet.merged_open_orders.iter().enumerate() {
                    if contains_ci(ord.listing.symbol.as_str(), needle)
                        && matches_dex_filter(ord.dex.as_ref(), dex_f)
                    {
                        self.indices.push(i);
                    }
                }
                self.indices.sort_unstable_by(|&ia, &ib| {
                    let oa = &wallet.merged_open_orders[ia];
                    let ob = &wallet.merged_open_orders[ib];
                    match query.sort_col {
                        TableSortColumn::Coin => {
                            cmp_dir(&oa.listing.symbol, &ob.listing.symbol, dir)
                        }
                        TableSortColumn::Price => cmp_dir(&oa.price, &ob.price, dir),
                        TableSortColumn::Size => cmp_dir(&oa.quantity, &ob.quantity, dir),
                        TableSortColumn::Value => {
                            cmp_dir(&(oa.price * oa.quantity), &(ob.price * ob.quantity), dir)
                        }
                        TableSortColumn::Time | TableSortColumn::Default => {
                            cmp_dir(&oa.timestamp, &ob.timestamp, dir)
                        }
                        _ => ia.cmp(&ib),
                    }
                    .then_with(|| ia.cmp(&ib))
                });
            }
            TableKind::HistoricalOrders => {
                for (i, ord) in wallet.historical_orders.iter().enumerate() {
                    if contains_ci(ord.listing.symbol.as_str(), needle) {
                        self.indices.push(i);
                    }
                }
                self.indices.sort_unstable_by(|&ia, &ib| {
                    let oa = &wallet.historical_orders[ia];
                    let ob = &wallet.historical_orders[ib];
                    match query.sort_col {
                        TableSortColumn::Coin => {
                            cmp_dir(&oa.listing.symbol, &ob.listing.symbol, dir)
                        }
                        TableSortColumn::Price => cmp_dir(&oa.price, &ob.price, dir),
                        TableSortColumn::Size => cmp_dir(&oa.quantity, &ob.quantity, dir),
                        TableSortColumn::Status => cmp_dir(&oa.status, &ob.status, dir),
                        TableSortColumn::Time | TableSortColumn::Default => {
                            cmp_dir(&oa.timestamp, &ob.timestamp, dir)
                        }
                        _ => ia.cmp(&ib),
                    }
                    .then_with(|| ia.cmp(&ib))
                });
            }
            TableKind::TwapFills => {
                for (i, slice) in wallet.twap_fills.iter().enumerate() {
                    if contains_ci(slice.fill.listing.symbol.as_str(), needle) {
                        self.indices.push(i);
                    }
                }
                self.indices.sort_unstable_by(|&ia, &ib| {
                    let ta = &wallet.twap_fills[ia];
                    let tb = &wallet.twap_fills[ib];
                    match query.sort_col {
                        TableSortColumn::Coin => {
                            cmp_dir(&ta.fill.listing.symbol, &tb.fill.listing.symbol, dir)
                        }
                        TableSortColumn::Size => cmp_dir(&ta.fill.quantity, &tb.fill.quantity, dir),
                        TableSortColumn::Price => cmp_dir(&ta.fill.price, &tb.fill.price, dir),
                        TableSortColumn::Pnl => {
                            cmp_dir(&ta.fill.closed_pnl, &tb.fill.closed_pnl, dir)
                        }
                        TableSortColumn::Time | TableSortColumn::Default => {
                            cmp_dir(&ta.fill.timestamp, &tb.fill.timestamp, dir)
                        }
                        _ => ia.cmp(&ib),
                    }
                    .then_with(|| ia.cmp(&ib))
                });
            }
            TableKind::Fills => {
                if matches!(query.sort_col, TableSortColumn::Value) {
                    self.keyed_dec_scratch.clear();
                    for (i, fill) in wallet.fills.iter().enumerate() {
                        if let Some((start_ms, end_ms)) = query.time_bucket_filter {
                            let ts = fill.timestamp.as_i64();
                            if ts < start_ms || ts > end_ms {
                                continue;
                            }
                        }
                        if contains_ci(fill.listing.symbol.as_str(), needle) {
                            self.keyed_dec_scratch.push((fill_notional_usd(fill), i));
                        }
                    }
                    self.keyed_dec_scratch.sort_unstable_by(|a, b| {
                        cmp_dir(&a.0, &b.0, dir).then_with(|| a.1.cmp(&b.1))
                    });
                    self.indices
                        .extend(self.keyed_dec_scratch.iter().map(|&(_, idx)| idx));
                } else {
                    for (i, fill) in wallet.fills.iter().enumerate() {
                        if let Some((start_ms, end_ms)) = query.time_bucket_filter {
                            let ts = fill.timestamp.as_i64();
                            if ts < start_ms || ts > end_ms {
                                continue;
                            }
                        }
                        if contains_ci(fill.listing.symbol.as_str(), needle) {
                            self.indices.push(i);
                        }
                    }
                    self.indices.sort_unstable_by(|&ia, &ib| {
                        let fa = &wallet.fills[ia];
                        let fb = &wallet.fills[ib];
                        match query.sort_col {
                            TableSortColumn::Coin => {
                                cmp_dir(&fa.listing.symbol, &fb.listing.symbol, dir)
                            }
                            TableSortColumn::Size => cmp_dir(&fa.quantity, &fb.quantity, dir),
                            TableSortColumn::Price => cmp_dir(&fa.price, &fb.price, dir),
                            TableSortColumn::Pnl => cmp_dir(&fa.closed_pnl, &fb.closed_pnl, dir),
                            TableSortColumn::Fee => cmp_dir(&fa.fee, &fb.fee, dir),
                            TableSortColumn::Time | TableSortColumn::Default => {
                                cmp_dir(&fa.timestamp, &fb.timestamp, dir)
                            }
                            _ => ia.cmp(&ib),
                        }
                        .then_with(|| ia.cmp(&ib))
                    });
                }
            }
            TableKind::LedgerTransfers => {
                for (i, ev) in wallet.ledger.iter().enumerate() {
                    let asset_str = ev.asset.as_deref().unwrap_or("");
                    if contains_ci(asset_str, needle) || contains_ci(ev.kind.as_str(), needle) {
                        self.indices.push(i);
                    }
                }
                self.indices.sort_unstable_by(|&ia, &ib| {
                    let la = &wallet.ledger[ia];
                    let lb = &wallet.ledger[ib];
                    match query.sort_col {
                        TableSortColumn::Coin => cmp_dir(&la.asset, &lb.asset, dir),
                        TableSortColumn::Size => cmp_opt_dec(la.amount, lb.amount, dir),
                        TableSortColumn::Value => cmp_opt_dec(la.value, lb.value, dir),
                        TableSortColumn::Time | TableSortColumn::Default => {
                            cmp_dir(&la.timestamp, &lb.timestamp, dir)
                        }
                        _ => ia.cmp(&ib),
                    }
                    .then_with(|| ia.cmp(&ib))
                });
            }
            TableKind::FundingHistory => {
                for (i, ev) in wallet.fundings.iter().enumerate() {
                    if contains_ci(ev.listing.symbol.as_str(), needle) {
                        self.indices.push(i);
                    }
                }
                self.indices.sort_unstable_by(|&ia, &ib| {
                    let fa = &wallet.fundings[ia];
                    let fb = &wallet.fundings[ib];
                    match query.sort_col {
                        TableSortColumn::Coin => {
                            cmp_dir(&fa.listing.symbol, &fb.listing.symbol, dir)
                        }
                        TableSortColumn::Size => {
                            cmp_dir(&fa.position_size.abs(), &fb.position_size.abs(), dir)
                        }
                        TableSortColumn::Pnl | TableSortColumn::Funding => {
                            cmp_dir(&fa.usdc, &fb.usdc, dir)
                        }
                        TableSortColumn::Rate => cmp_dir(&fa.funding_rate, &fb.funding_rate, dir),
                        TableSortColumn::Time | TableSortColumn::Default => {
                            cmp_dir(&fa.timestamp, &fb.timestamp, dir)
                        }
                        _ => ia.cmp(&ib),
                    }
                    .then_with(|| ia.cmp(&ib))
                });
            }
            TableKind::LiveFeed => {}
        }

        self.indices.truncate(MAX_TABLE_ROWS);
        self.cached_rev = rev;
        self.cached_query = Some(query.clone());
        &self.indices
    }

    pub fn project_live_feed(
        &mut self,
        store: &LiveFeedStore,
        filter: &LiveFeedFilter,
        config: &HyperliquidWalletConfig,
        query: &TableQuery,
    ) -> &[usize] {
        let rev = store.rev();
        store.project_indices(filter, config, &mut self.indices);
        let needle = query.search_coin.trim();
        if !needle.is_empty() {
            self.indices.retain(|&idx| {
                store
                    .get(idx)
                    .is_some_and(|e| contains_ci(e.coin.as_str(), needle))
            });
        }
        let dir = query.sort_dir;
        if !matches!(
            query.sort_col,
            TableSortColumn::Default | TableSortColumn::Time
        ) || dir == SortDirection::Asc
        {
            self.indices.sort_unstable_by(|&ia, &ib| {
                let ea = &store.entries()[ia];
                let eb = &store.entries()[ib];
                match query.sort_col {
                    TableSortColumn::Coin => cmp_dir(&ea.coin, &eb.coin, dir),
                    TableSortColumn::Value => cmp_dir(&ea.notional_usd, &eb.notional_usd, dir),
                    TableSortColumn::Time | TableSortColumn::Default => {
                        cmp_dir(&ea.timestamp, &eb.timestamp, dir)
                    }
                    _ => ia.cmp(&ib),
                }
                .then_with(|| ia.cmp(&ib))
            });
        }
        self.indices.truncate(MAX_TABLE_ROWS);
        self.cached_rev = rev;
        self.cached_query = Some(query.clone());
        &self.indices
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MultiWalletSummary {
    pub wallet_count: usize,
    pub total_equity: Decimal,
    pub total_upnl: Decimal,
    pub total_period_pnl: Decimal,
    pub long_notional: Decimal,
    pub short_notional: Decimal,
    pub long_ratio: f64,
}

pub struct WalletEngine {
    pub price_book: FastPriceBook,
    pub precision: DisplayPrecision,
    pub wallets: AHashMap<EvmAddress, WalletAccountState>,
    pub live_feed: LiveFeedStore,
    pub alerts: WalletAlertEvaluator,
    pub dirty: WalletDirtyFlags,
    holdings_sig: Vec<(EvmAddress, u64)>,
    listing_holders: AHashMap<ListingKey, Vec<usize>>,
    spot_asset_holders: AHashMap<SmolStr, Vec<usize>>,
    changed_ctx_scratch: Vec<usize>,
    affected_wallet_flags: Vec<bool>,
}

impl Default for WalletEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl WalletEngine {
    pub fn new() -> Self {
        Self {
            price_book: FastPriceBook::new(),
            precision: DisplayPrecision::money_only(),
            wallets: AHashMap::new(),
            live_feed: LiveFeedStore::new(),
            alerts: WalletAlertEvaluator::new(),
            dirty: WalletDirtyFlags::all(),
            holdings_sig: Vec::new(),
            listing_holders: AHashMap::new(),
            spot_asset_holders: AHashMap::new(),
            changed_ctx_scratch: Vec::new(),
            affected_wallet_flags: Vec::new(),
        }
    }

    pub fn set_precision(&mut self, precision: DisplayPrecision) {
        self.precision = precision;
        self.price_book.sync_precision(&self.precision);
        self.holdings_sig.clear();
        self.dirty.insert(
            WalletDirtyFlags::SIDEBAR
                | WalletDirtyFlags::OVERVIEW
                | WalletDirtyFlags::DETAIL_KPI
                | WalletDirtyFlags::DETAIL_TABLE,
        );
    }

    pub fn sync_config(&mut self, config: &HyperliquidWalletConfig) {
        let active: AHashSet<EvmAddress> = config.wallets.iter().map(|w| w.address).collect();
        self.wallets.retain(|addr, _| active.contains(addr));
        for entry in &config.wallets {
            self.wallets
                .entry(entry.address)
                .or_insert_with(|| WalletAccountState::new(entry.address));
        }
        self.live_feed.retain_wallets(&active);
        self.holdings_sig.clear();
        self.dirty.insert(
            WalletDirtyFlags::SIDEBAR
                | WalletDirtyFlags::OVERVIEW
                | WalletDirtyFlags::LIVE_FEED
                | WalletDirtyFlags::TOOLBAR,
        );
    }

    pub fn apply_spot_pairs(&mut self, pairs: &[HyperliquidSpotPair]) {
        self.price_book.update_spot_pairs(pairs, &self.precision);
        self.holdings_sig.clear();
        for wallet in self.wallets.values_mut() {
            wallet.mark_price_tick();
        }
        self.dirty.insert(
            WalletDirtyFlags::SIDEBAR
                | WalletDirtyFlags::OVERVIEW
                | WalletDirtyFlags::DETAIL_KPI
                | WalletDirtyFlags::DETAIL_ANALYTICS
                | WalletDirtyFlags::DETAIL_TABLE,
        );
    }

    fn ensure_holdings_index(&mut self) {
        let up_to_date = self.holdings_sig.len() == self.wallets.len()
            && self
                .holdings_sig
                .iter()
                .all(|&(addr, rev)| self.wallets.get(&addr).is_some_and(|w| w.core_rev == rev));
        if up_to_date {
            return;
        }
        self.holdings_sig.clear();
        self.listing_holders.clear();
        self.spot_asset_holders.clear();
        for (&addr, state) in &self.wallets {
            let w_idx = self.holdings_sig.len();
            self.holdings_sig.push((addr, state.core_rev));
            for pos in &state.perp.positions {
                let list = self.listing_holders.entry(pos.listing.clone()).or_default();
                if list.last() != Some(&w_idx) {
                    list.push(w_idx);
                }
            }
            for bal in &state.spot.balances {
                if bal.total.is_zero() || self.price_book.is_stable(bal.asset.as_str()) {
                    continue;
                }
                let list = self
                    .spot_asset_holders
                    .entry(bal.asset.clone())
                    .or_default();
                if list.last() != Some(&w_idx) {
                    list.push(w_idx);
                }
                if let Some(pref) = self
                    .price_book
                    .preferred_spot_listing
                    .get(bal.asset.as_str())
                {
                    let plist = self.listing_holders.entry(pref.clone()).or_default();
                    if plist.last() != Some(&w_idx) {
                        plist.push(w_idx);
                    }
                }
            }
        }
    }

    pub fn apply_fast_contexts_scoped(
        &mut self,
        contexts: &[HyperliquidAssetContext],
        active_detail: Option<EvmAddress>,
        active_table_price_sensitive: bool,
    ) -> bool {
        let changed = self.price_book.update_contexts_indices(
            contexts,
            &self.precision,
            &mut self.changed_ctx_scratch,
        );
        if !changed {
            return false;
        }
        self.ensure_holdings_index();
        self.affected_wallet_flags.clear();
        self.affected_wallet_flags
            .resize(self.holdings_sig.len(), false);
        for &ctx_idx in &self.changed_ctx_scratch {
            let listing = &contexts[ctx_idx].listing;
            if let Some(holders) = self.listing_holders.get(listing) {
                for &w_idx in holders {
                    self.affected_wallet_flags[w_idx] = true;
                }
            }
            if let Some(base) = self.precision.listing_base_asset(listing)
                && let Some(holders) = self.spot_asset_holders.get(base)
            {
                for &w_idx in holders {
                    self.affected_wallet_flags[w_idx] = true;
                }
            }
        }

        let mut any_affected = false;
        let mut detail_affected = false;
        for (w_idx, &(addr, _)) in self.holdings_sig.iter().enumerate() {
            if self.affected_wallet_flags[w_idx] {
                any_affected = true;
                if let Some(wallet) = self.wallets.get_mut(&addr) {
                    wallet.mark_price_tick();
                }
                if active_detail == Some(addr) {
                    detail_affected = true;
                }
            }
        }
        if any_affected {
            self.dirty
                .insert(WalletDirtyFlags::SIDEBAR | WalletDirtyFlags::OVERVIEW);
            match active_detail {
                None => {
                    self.dirty.insert(
                        WalletDirtyFlags::DETAIL_KPI
                            | WalletDirtyFlags::DETAIL_ANALYTICS
                            | WalletDirtyFlags::DETAIL_TABLE,
                    );
                }
                Some(_) if detail_affected => {
                    self.dirty
                        .insert(WalletDirtyFlags::DETAIL_KPI | WalletDirtyFlags::DETAIL_ANALYTICS);
                    if active_table_price_sensitive {
                        self.dirty.insert(WalletDirtyFlags::DETAIL_TABLE);
                    }
                }
                Some(_) => {}
            }
        }
        true
    }

    pub fn apply_fast_contexts(&mut self, contexts: &[HyperliquidAssetContext]) -> bool {
        self.apply_fast_contexts_scoped(contexts, None, true)
    }

    pub fn sorted_filtered_wallets(&mut self, config: &HyperliquidWalletConfig) -> Vec<EvmAddress> {
        let tag_filter = config
            .tag_filter
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let mut items: Vec<(usize, EvmAddress, Decimal, Decimal, Decimal)> = Vec::new();

        for (manual_idx, entry) in config.wallets.iter().enumerate() {
            if let Some(tag) = tag_filter
                && !entry.has_tag(tag)
            {
                continue;
            }
            let (eq, upnl, ppnl) = if let Some(state) = self.wallets.get_mut(&entry.address) {
                let (eq_val, upnl_val) = {
                    let exp = state.exposure(&self.price_book);
                    (exp.total_equity, exp.perp_upnl)
                };
                let ppnl_val = state
                    .portfolio_analytics(config.portfolio_range, config.portfolio_scope)
                    .period_pnl;
                (eq_val, upnl_val, ppnl_val)
            } else {
                (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO)
            };
            items.push((manual_idx, entry.address, eq, upnl, ppnl));
        }

        let dir = config.wallet_sort_dir;
        items.sort_unstable_by(|a, b| match config.wallet_sort_key {
            WalletSortKey::Manual => a.0.cmp(&b.0),
            WalletSortKey::Equity => cmp_dir(&a.2, &b.2, dir).then_with(|| a.0.cmp(&b.0)),
            WalletSortKey::UnrealizedPnl => cmp_dir(&a.3, &b.3, dir).then_with(|| a.0.cmp(&b.0)),
            WalletSortKey::PeriodPnl => cmp_dir(&a.4, &b.4, dir).then_with(|| a.0.cmp(&b.0)),
        });

        items.into_iter().map(|(_, addr, _, _, _)| addr).collect()
    }

    pub fn aggregate_summary(&mut self, config: &HyperliquidWalletConfig) -> MultiWalletSummary {
        let tag_filter = config
            .tag_filter
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let mut summary = MultiWalletSummary::default();

        for entry in &config.wallets {
            if let Some(tag) = tag_filter
                && !entry.has_tag(tag)
            {
                continue;
            }
            summary.wallet_count += 1;
            if let Some(state) = self.wallets.get_mut(&entry.address) {
                let (total_equity, perp_upnl, long_notional, short_notional) = {
                    let exp = state.exposure(&self.price_book);
                    (
                        exp.total_equity,
                        exp.perp_upnl,
                        exp.long_notional,
                        exp.short_notional,
                    )
                };
                let ppnl = state
                    .portfolio_analytics(config.portfolio_range, config.portfolio_scope)
                    .period_pnl;
                summary.total_equity += total_equity;
                summary.total_upnl += perp_upnl;
                summary.total_period_pnl += ppnl;
                summary.long_notional += long_notional;
                summary.short_notional += short_notional;
            }
        }

        let gross = summary.long_notional + summary.short_notional;
        summary.long_ratio = if gross > Decimal::ZERO {
            clamp_f64(
                decimal_to_f64(summary.long_notional) / decimal_to_f64(gross),
                0.0,
                1.0,
            )
        } else {
            0.5
        };
        summary
    }
}

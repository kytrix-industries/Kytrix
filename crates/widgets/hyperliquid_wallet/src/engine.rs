use ahash::{AHashMap, AHashSet};
use data_core::{address::EvmAddress, time::UnixMillis};
use market_model::{
    hyperliquid::{
        HyperliquidAssetContext, HyperliquidFillDirection, HyperliquidOrderKind,
        HyperliquidPerpetualPosition, HyperliquidTimeInForce, HyperliquidTwapStatusKind,
        HyperliquidUserFill,
    },
    instrument::ListingKey,
    market::{PerpMarketSnapshot, PositionSide, TradeSide},
    venue::HYPERLIQUID_CORE_PERP,
};
use smallvec::SmallVec;
use smol_str::SmolStr;
use ui::math::clamp_f64;

use crate::{
    address_book::{AddressBookDocument, BundleId, MAX_BUNDLES, MAX_WALLETS, WalletEntry},
    analytics::{
        LiquidationSeverity, aggregate_wallet_metrics, collateral_usd_rate, compute_wallet_metrics,
        is_usd_stable_symbol, liq_distance_pct, liq_severity, live_hourly_carry_usd,
        resolve_position_mark_price, token_usd_rate,
    },
    config::{ActiveScope, DustFilter, SortDirection, SortSpec},
    flash::{SlotFlashAction, TickFlashTracker},
    model::{
        ActivityCategory, ActivityEvent, CoinId, RowKey, ScopeAggregateSnapshot,
        WalletAccountState, WalletComputedMetrics, WalletIdx, canonical_listing_key,
        canonical_spot_token_key, dec_to_f64, display_coin_label, extract_base_symbol,
        extract_quote_symbol, is_spot_listing,
    },
};

#[derive(Clone, Debug, Default)]
pub struct CoinInterner {
    to_id: AHashMap<SmolStr, CoinId>,
    symbols: Vec<SmolStr>,
}

impl CoinInterner {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn intern(&mut self, key: &str) -> CoinId {
        if let Some(&id) = self.to_id.get(key) {
            return id;
        }
        let id = CoinId(self.symbols.len() as u32);
        let sym = SmolStr::new(key);
        self.symbols.push(sym.clone());
        self.to_id.insert(sym, id);
        id
    }

    #[inline]
    pub fn lookup(&self, key: &str) -> Option<CoinId> {
        self.to_id.get(key).copied()
    }

    #[inline]
    pub fn symbol(&self, id: CoinId) -> Option<&str> {
        self.symbols.get(id.0 as usize).map(SmolStr::as_str)
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.symbols.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.symbols.is_empty()
    }
}

#[derive(Clone, Debug)]
struct FastPerpSlot {
    coin_id: CoinId,
    collateral_coin_id: CoinId,
    collateral_is_stable: bool,
    display_coin: SmolStr,
    side: PositionSide,
    signed_size: f64,
    abs_size: f64,
    entry_px: Option<f64>,
    liq_px: Option<f64>,
    fallback_upnl_quote: f64,
    last_mark: f64,
    last_collat_usd: f64,
    last_notional_usd: f64,
    last_upnl_usd: f64,
    last_carry_hr: f64,
    row_key: RowKey,
}

#[derive(Clone, Debug)]
struct FastSpotSlot {
    coin_id: CoinId,
    is_stable: bool,
    total: f64,
    entry_ntl: Option<f64>,
    last_px: f64,
    last_usd: f64,
    last_upnl: f64,
    row_key: RowKey,
}

struct WalletIndexEntry {
    address: EvmAddress,
    wallet_row_key: RowKey,
    fast_perps: Vec<FastPerpSlot>,
    fast_spots: Vec<FastSpotSlot>,
    staked_hype_qty: f64,
    non_stable_collateral_coins: SmallVec<[CoinId; 2]>,
}

#[derive(Clone, Debug, Default)]
pub struct FastTickDelta {
    pub dirty_wallets: u64,
    pub dirty_bundles: u64,
    pub changed_coins: u32,
    pub touched_positions: u32,
    pub touched_spots: u32,
    pub liq_risk_updates: SmallVec<[(EvmAddress, SmolStr, Option<f64>, f64); 8]>,
}

#[derive(Clone, Copy, Debug)]
pub enum SortKey {
    F64(f64),
    I64(i64),
    U64(u64),
}

impl SortKey {
    pub(crate) fn cmp_with(self, other: Self, dir: SortDirection) -> std::cmp::Ordering {
        let ord = match (self, other) {
            (Self::F64(a), Self::F64(b)) => a.total_cmp(&b),
            (Self::I64(a), Self::I64(b)) => a.cmp(&b),
            (Self::U64(a), Self::U64(b)) => a.cmp(&b),
            _ => std::cmp::Ordering::Equal,
        };
        match dir {
            SortDirection::Asc => ord,
            SortDirection::Desc => ord.reverse(),
        }
    }
}

#[derive(Default)]
pub struct ProjectionScratch {
    pub filtered_indices: Vec<u32>,
    pub sort_keys: Vec<(SortKey, u32)>,
    pub frozen_order: Vec<RowKey>,
    pub hover_frozen: bool,
    pub search_needle_buf: SmallVec<[u8; 64]>,
    pub visible_keys_scratch: Vec<Option<RowKey>>,
    pub prev_keys_scratch: Vec<Option<RowKey>>,
    pub flash_actions_scratch: Vec<SlotFlashAction>,
    freeze_pos_map: AHashMap<RowKey, usize>,
}

impl ProjectionScratch {
    pub fn new() -> Self {
        Self {
            filtered_indices: Vec::with_capacity(256),
            sort_keys: Vec::with_capacity(256),
            frozen_order: Vec::with_capacity(256),
            hover_frozen: false,
            search_needle_buf: SmallVec::new(),
            visible_keys_scratch: Vec::with_capacity(64),
            prev_keys_scratch: Vec::with_capacity(64),
            flash_actions_scratch: Vec::with_capacity(64),
            freeze_pos_map: AHashMap::with_capacity(256),
        }
    }

    pub fn set_hover_frozen(&mut self, frozen: bool, current_keys: &[RowKey]) {
        if frozen && !self.hover_frozen {
            self.frozen_order.clear();
            self.frozen_order.extend_from_slice(current_keys);
            self.hover_frozen = true;
        } else if !frozen {
            self.hover_frozen = false;
            self.frozen_order.clear();
        }
    }

    pub fn prepare_needle(&mut self, query: &str) -> &[u8] {
        self.search_needle_buf.clear();
        let trimmed = query.trim();
        for b in trimmed.bytes().take(64) {
            self.search_needle_buf.push(b.to_ascii_lowercase());
        }
        &self.search_needle_buf
    }

    pub fn project_indices<T>(
        &mut self,
        items: &[T],
        predicate: impl Fn(&T) -> bool,
        row_key: impl Fn(&T) -> RowKey,
        sort_key: impl Fn(&T) -> SortKey,
        direction: SortDirection,
    ) -> &[u32] {
        self.filtered_indices.clear();
        self.sort_keys.clear();

        if self.hover_frozen && !self.frozen_order.is_empty() {
            self.freeze_pos_map.clear();
            for (pos, &k) in self.frozen_order.iter().enumerate() {
                self.freeze_pos_map.insert(k, pos);
            }
            let tail_base = self.frozen_order.len() as u64;
            for (idx, item) in items.iter().enumerate() {
                if !predicate(item) {
                    continue;
                }
                let rk = row_key(item);
                let order_val = self
                    .freeze_pos_map
                    .get(&rk)
                    .map_or(tail_base + idx as u64, |&p| p as u64);
                self.sort_keys.push((SortKey::U64(order_val), idx as u32));
            }
            self.sort_keys.sort_unstable_by(|a, b| {
                a.0.cmp_with(b.0, SortDirection::Asc)
                    .then_with(|| a.1.cmp(&b.1))
            });
        } else {
            for (idx, item) in items.iter().enumerate() {
                if !predicate(item) {
                    continue;
                }
                self.sort_keys.push((sort_key(item), idx as u32));
            }
            self.sort_keys
                .sort_unstable_by(|a, b| a.0.cmp_with(b.0, direction).then_with(|| a.1.cmp(&b.1)));
        }

        self.filtered_indices.reserve(self.sort_keys.len());
        for &(_, idx) in &self.sort_keys {
            self.filtered_indices.push(idx);
        }
        &self.filtered_indices
    }
}

#[inline]
pub fn ascii_contains_ignore_case(haystack: &str, needle_lower: &[u8]) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    let h = haystack.as_bytes();
    let nlen = needle_lower.len();
    if nlen > h.len() {
        return false;
    }
    let first = needle_lower[0];
    for start in 0..=(h.len() - nlen) {
        if h[start].to_ascii_lowercase() != first {
            continue;
        }
        let mut matched = true;
        for j in 1..nlen {
            if h[start + j].to_ascii_lowercase() != needle_lower[j] {
                matched = false;
                break;
            }
        }
        if matched {
            return true;
        }
    }
    false
}

#[derive(Clone, Debug)]
pub struct PerpPositionRow {
    pub key: RowKey,
    pub wallet: EvmAddress,
    pub wallet_label: SmolStr,
    pub listing: ListingKey,
    pub coin: SmolStr,
    pub dex: Option<SmolStr>,
    pub collateral_token: SmolStr,
    pub side: PositionSide,
    pub size: f64,
    pub entry_price: Option<f64>,
    pub mark_price: f64,
    pub liq_price: Option<f64>,
    pub liq_distance_pct: Option<f64>,
    pub liq_severity: Option<LiquidationSeverity>,
    pub notional_usd: f64,
    pub upnl_usd: f64,
    pub roe_pct: f64,
    pub margin_usd: f64,
    pub leverage_value: Option<u32>,
    pub is_isolated: bool,
    pub cum_funding_usd: f64,
    pub carry_24h_usd: f64,
}

#[derive(Clone, Debug)]
pub struct SpotBalanceRow {
    pub key: RowKey,
    pub wallet: EvmAddress,
    pub wallet_label: SmolStr,
    pub asset: SmolStr,
    pub total: f64,
    pub hold: f64,
    pub available: f64,
    pub avg_cost_usd: Option<f64>,
    pub price_usd: f64,
    pub usd_value: f64,
    pub upnl_usd: f64,
    pub roe_pct: Option<f64>,
}

#[derive(Clone, Debug)]
pub struct OpenOrderRow {
    pub key: RowKey,
    pub wallet: EvmAddress,
    pub wallet_label: SmolStr,
    pub listing: ListingKey,
    pub coin: SmolStr,
    pub dex: Option<SmolStr>,
    pub order_id: u64,
    pub side: TradeSide,
    pub kind: HyperliquidOrderKind,
    pub tif: Option<HyperliquidTimeInForce>,
    pub price: f64,
    pub mark_price: Option<f64>,
    pub dist_mark_pct: Option<f64>,
    pub size: f64,
    pub orig_size: f64,
    pub filled_pct: f64,
    pub reduce_only: bool,
    pub is_position_tpsl: bool,
    pub timestamp: UnixMillis,
}

#[derive(Clone, Debug)]
pub struct TwapRow {
    pub key: RowKey,
    pub wallet: EvmAddress,
    pub wallet_label: SmolStr,
    pub listing: ListingKey,
    pub coin: SmolStr,
    pub twap_id: Option<u64>,
    pub is_active: bool,
    pub side: TradeSide,
    pub size: f64,
    pub executed_size: f64,
    pub executed_notional_usd: f64,
    pub progress_pct: f64,
    pub minutes: u32,
    pub reduce_only: bool,
    pub status: HyperliquidTwapStatusKind,
    pub timestamp: UnixMillis,
}

#[derive(Clone, Debug)]
pub struct OverviewWalletRow {
    pub key: RowKey,
    pub address: EvmAddress,
    pub alias: SmolStr,
    pub display_name: SmolStr,
    pub note: SmolStr,
    pub tags: Vec<SmolStr>,
    pub color_slot: u8,
    pub pinned: bool,
    pub alerts_enabled: bool,
    pub metrics: WalletComputedMetrics,
    pub sub_account_count: usize,
    pub has_failures: bool,
    pub is_unified_or_pm: bool,
}

#[derive(Clone, Debug)]
pub struct VaultRow {
    pub key: RowKey,
    pub wallet: EvmAddress,
    pub wallet_label: SmolStr,
    pub vault_address: EvmAddress,
    pub vault_name: SmolStr,
    pub leader: Option<EvmAddress>,
    pub equity_usd: f64,
    pub apr_pct: Option<f64>,
    pub locked_until: Option<UnixMillis>,
    pub is_closed: bool,
}

#[derive(Clone, Debug)]
pub struct BorrowLendRow {
    pub key: RowKey,
    pub wallet: EvmAddress,
    pub wallet_label: SmolStr,
    pub token_index: u32,
    pub asset: SmolStr,
    pub supply_qty: f64,
    pub supply_usd: f64,
    pub borrow_qty: f64,
    pub borrow_usd: f64,
}

#[derive(Clone, Debug)]
pub struct HistoricalOrderRow {
    pub key: RowKey,
    pub wallet: EvmAddress,
    pub wallet_label: SmolStr,
    pub listing: ListingKey,
    pub coin: SmolStr,
    pub order_id: u64,
    pub side: TradeSide,
    pub kind: HyperliquidOrderKind,
    pub tif: Option<HyperliquidTimeInForce>,
    pub price: f64,
    pub size: f64,
    pub reduce_only: bool,
    pub status: SmolStr,
    pub timestamp: UnixMillis,
}

#[derive(Clone, Debug)]
pub struct FundingRow {
    pub key: RowKey,
    pub wallet: EvmAddress,
    pub wallet_label: SmolStr,
    pub listing: ListingKey,
    pub coin: SmolStr,
    pub usdc: f64,
    pub position_size: f64,
    pub funding_rate_hr: f64,
    pub timestamp: UnixMillis,
}

#[derive(Clone, Debug)]
pub struct LedgerRow {
    pub key: RowKey,
    pub wallet: EvmAddress,
    pub wallet_label: SmolStr,
    pub kind: SmolStr,
    pub asset: Option<SmolStr>,
    pub amount: Option<f64>,
    pub usd_value: Option<f64>,
    pub transfer_direction: Option<market_model::hyperliquid::HyperliquidTransferDirection>,
    pub hash: Option<data_core::address::EvmTxHash>,
    pub timestamp: UnixMillis,
}

#[derive(Clone, Debug)]
pub struct FillRow {
    pub key: RowKey,
    pub wallet: EvmAddress,
    pub wallet_label: SmolStr,
    pub listing: ListingKey,
    pub coin: SmolStr,
    pub side: TradeSide,
    pub direction: Option<HyperliquidFillDirection>,
    pub price: f64,
    pub size: f64,
    pub notional_usd: f64,
    pub closed_pnl_usd: f64,
    pub fee_usd: f64,
    pub is_liquidation: bool,
    pub timestamp: UnixMillis,
}

pub struct WalletEngine {
    interner: CoinInterner,
    hype_token_id: CoinId,
    mark_prices: Vec<f64>,
    funding_rates_hr: Vec<f64>,
    coin_to_perp_holders: Vec<SmallVec<[(WalletIdx, u16); 8]>>,
    coin_to_spot_holders: Vec<SmallVec<[(WalletIdx, u16); 8]>>,
    coin_to_collateral_wallets: Vec<SmallVec<[WalletIdx; 4]>>,
    addr_to_idx: AHashMap<EvmAddress, WalletIdx>,
    wallets: Vec<WalletIndexEntry>,
    states: AHashMap<EvmAddress, WalletAccountState>,
    wallet_to_bundles: Vec<SmallVec<[u8; 4]>>,
    bundle_ids: Vec<BundleId>,
    bundle_members: Vec<SmallVec<[EvmAddress; 8]>>,
    bundle_include_subs: Vec<bool>,
    bundle_aggs: Vec<ScopeAggregateSnapshot>,
    all_wallets_agg: ScopeAggregateSnapshot,
    flash: TickFlashTracker,
}

impl Default for WalletEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl WalletEngine {
    pub fn new() -> Self {
        let mut interner = CoinInterner::new();
        let hype_token_id = interner.intern(canonical_spot_token_key("HYPE").as_str());
        let mut engine = Self {
            interner,
            hype_token_id,
            mark_prices: Vec::new(),
            funding_rates_hr: Vec::new(),
            coin_to_perp_holders: Vec::new(),
            coin_to_spot_holders: Vec::new(),
            coin_to_collateral_wallets: Vec::new(),
            addr_to_idx: AHashMap::with_capacity(MAX_WALLETS),
            wallets: Vec::with_capacity(MAX_WALLETS),
            states: AHashMap::with_capacity(MAX_WALLETS),
            wallet_to_bundles: Vec::with_capacity(MAX_WALLETS),
            bundle_ids: Vec::with_capacity(MAX_BUNDLES),
            bundle_members: Vec::with_capacity(MAX_BUNDLES),
            bundle_include_subs: Vec::with_capacity(MAX_BUNDLES),
            bundle_aggs: Vec::with_capacity(MAX_BUNDLES),
            all_wallets_agg: ScopeAggregateSnapshot::default(),
            flash: TickFlashTracker::new(),
        };
        engine.ensure_coin_capacity(hype_token_id);
        engine
    }

    pub fn interner(&self) -> &CoinInterner {
        &self.interner
    }

    pub fn flash(&self) -> &TickFlashTracker {
        &self.flash
    }

    pub fn flash_mut(&mut self) -> &mut TickFlashTracker {
        &mut self.flash
    }

    pub fn state(&self, address: EvmAddress) -> Option<&WalletAccountState> {
        self.states.get(&address)
    }

    pub fn all_wallets_aggregate(&self) -> ScopeAggregateSnapshot {
        self.all_wallets_agg
    }

    pub fn bundle_aggregate(&self, bundle_id: &BundleId) -> Option<ScopeAggregateSnapshot> {
        self.bundle_ids
            .iter()
            .position(|id| id == bundle_id)
            .map(|idx| self.bundle_aggs[idx])
    }

    pub fn mark_price(&self, key: &str) -> Option<f64> {
        let id = self.interner.lookup(key)?;
        self.mark_prices
            .get(id.0 as usize)
            .copied()
            .filter(|v| v.is_finite() && *v > 0.0)
    }

    pub fn funding_rate_hr(&self, key: &str) -> Option<f64> {
        let id = self.interner.lookup(key)?;
        self.funding_rates_hr
            .get(id.0 as usize)
            .copied()
            .filter(|v| v.is_finite())
    }

    pub fn set_price(&mut self, key: &str, price: f64) {
        if !(price.is_finite() && price > 0.0) {
            return;
        }
        let id = self.intern_coin(key);
        self.mark_prices[id.0 as usize] = price;
    }

    pub fn set_funding_snapshots(&mut self, snapshots: &[PerpMarketSnapshot]) {
        for snap in snapshots {
            let key = canonical_listing_key(&snap.listing);
            let id = self.intern_coin(key.as_str());
            if let Some(rate_dec) = snap.funding_rate {
                let hours = f64::from(snap.funding_interval_hours.unwrap_or(1).max(1));
                let hourly = dec_to_f64(rate_dec) / hours;
                if hourly.is_finite() {
                    self.funding_rates_hr[id.0 as usize] = hourly;
                }
            }
            if let Some(mark_dec) = snap.mark_price {
                let mark = dec_to_f64(mark_dec);
                if mark.is_finite() && mark > 0.0 {
                    self.mark_prices[id.0 as usize] = mark;
                }
            }
        }
        self.recompute_all_wallets_exact();
    }

    pub fn sync_address_book(&mut self, book: &AddressBookDocument) {
        self.addr_to_idx.clear();
        self.wallets.clear();
        self.wallet_to_bundles.clear();
        for (i, entry) in book.wallets.iter().take(MAX_WALLETS).enumerate() {
            let widx = WalletIdx(i as u16);
            self.addr_to_idx.insert(entry.address, widx);
            self.wallets.push(WalletIndexEntry {
                address: entry.address,
                wallet_row_key: RowKey::wallet(entry.address),
                fast_perps: Vec::new(),
                fast_spots: Vec::new(),
                staked_hype_qty: 0.0,
                non_stable_collateral_coins: SmallVec::new(),
            });
            self.wallet_to_bundles.push(SmallVec::new());
            self.states
                .entry(entry.address)
                .or_insert_with(|| WalletAccountState::new(entry.address));
        }

        let active_set: AHashSet<EvmAddress> = book.wallets.iter().map(|w| w.address).collect();
        self.states.retain(|addr, _| active_set.contains(addr));

        self.bundle_ids.clear();
        self.bundle_members.clear();
        self.bundle_include_subs.clear();
        self.bundle_aggs.clear();
        for (b_idx, bundle) in book.bundles.iter().take(MAX_BUNDLES).enumerate() {
            self.bundle_ids.push(bundle.id.clone());
            self.bundle_include_subs.push(bundle.include_sub_accounts);
            let mut members = SmallVec::new();
            let mut seen = AHashSet::new();
            for &m in &bundle.members {
                if active_set.contains(&m) && seen.insert(m) {
                    members.push(m);
                    if let Some(&widx) = self.addr_to_idx.get(&m) {
                        self.wallet_to_bundles[widx.0 as usize].push(b_idx as u8);
                    }
                }
            }
            self.bundle_members.push(members);
            self.bundle_aggs.push(ScopeAggregateSnapshot::default());
        }

        self.rebuild_all_indices_and_recompute();
    }

    pub fn upsert_wallet_state(&mut self, mut state: WalletAccountState) {
        let addr = state.address;
        let metrics = self.compute_metrics_for_state(&state);
        state.metrics = metrics;
        self.states.insert(addr, state);
        if let Some(&widx) = self.addr_to_idx.get(&addr) {
            self.rebuild_wallet_slots(widx);
            self.rebuild_inverted_holder_indices();
            self.recompute_aggregates_exact();
        }
    }

    pub fn update_wallet_history_from(&mut self, src: &WalletAccountState) {
        if let Some(dst) = self.states.get_mut(&src.address) {
            dst.fills = src.fills.clone();
            dst.fills_truncated = src.fills_truncated;
            dst.fills_coverage = src.fills_coverage;
            dst.funding = src.funding.clone();
            dst.funding_truncated = src.funding_truncated;
            dst.funding_coverage = src.funding_coverage;
            dst.ledger = src.ledger.clone();
            dst.ledger_truncated = src.ledger_truncated;
            dst.ledger_coverage = src.ledger_coverage;
            dst.historical_orders = src.historical_orders.clone();
            dst.orders_truncated = src.orders_truncated;
            dst.twap_history = src.twap_history.clone();
            dst.twap_slice_fills = src.twap_slice_fills.clone();
            dst.faults = src.faults.clone();
            dst.last_sync_ms = src.last_sync_ms;
        } else {
            self.upsert_wallet_state(src.clone());
        }
    }

    pub fn on_fast_asset_ctxs(
        &mut self,
        contexts: &[HyperliquidAssetContext],
        now_s: f64,
        reduce_motion: bool,
    ) -> FastTickDelta {
        let mut delta = FastTickDelta::default();
        let mut dirty_wallets_mask = 0u64;
        let mut collateral_dirty_mask = 0u64;
        let mut hype_moved = false;
        let mut old_metrics_buf: SmallVec<[(WalletIdx, WalletComputedMetrics); 16]> =
            SmallVec::new();
        let mut recorded_old_mask = 0u64;

        let mut record_old = |widx: WalletIdx,
                              states: &AHashMap<EvmAddress, WalletAccountState>,
                              wallets: &[WalletIndexEntry]| {
            let bit = 1u64 << widx.0;
            if (recorded_old_mask & bit) == 0 {
                recorded_old_mask |= bit;
                if let Some(st) = states.get(&wallets[widx.0 as usize].address) {
                    old_metrics_buf.push((widx, st.metrics));
                }
            }
        };

        for ctx in contexts {
            let Some(next_px) = ctx
                .mark_price
                .or(ctx.mid_price)
                .map(dec_to_f64)
                .filter(|v| v.is_finite() && *v > 0.0)
            else {
                continue;
            };

            let listing_key = canonical_listing_key(&ctx.listing);
            let mut updated_ids: SmallVec<[CoinId; 2]> = SmallVec::new();

            if let Some(cid) = self.interner.lookup(listing_key.as_str()) {
                let prev = self.mark_prices[cid.0 as usize];
                if (next_px - prev).abs() > 1e-12 {
                    self.mark_prices[cid.0 as usize] = next_px;
                    updated_ids.push(cid);
                }
            }

            let is_usdc_spot = is_spot_listing(&ctx.listing)
                && extract_quote_symbol(ctx.listing.symbol.as_str()) == Some("USDC");
            let is_core_perp = ctx.listing.route.scope.as_str() == HYPERLIQUID_CORE_PERP;
            if is_usdc_spot || is_core_perp {
                let base = extract_base_symbol(ctx.listing.symbol.as_str());
                let tok_key = canonical_spot_token_key(base);
                if let Some(tid) = self.interner.lookup(tok_key.as_str()) {
                    let prev = self.mark_prices[tid.0 as usize];
                    if is_usdc_spot || prev <= 0.0 || (next_px - prev).abs() > 1e-12 {
                        let should_write = is_usdc_spot || !self.has_spot_listing_price(base);
                        if should_write && (next_px - prev).abs() > 1e-12 {
                            self.mark_prices[tid.0 as usize] = next_px;
                            updated_ids.push(tid);
                            if tid == self.hype_token_id {
                                hype_moved = true;
                            }
                        }
                    }
                }
            }

            if updated_ids.is_empty() {
                continue;
            }
            delta.changed_coins = delta.changed_coins.saturating_add(1);

            for cid in updated_ids {
                let cid_idx = cid.0 as usize;
                let hourly_rate = self.funding_rates_hr[cid_idx];

                let perp_count = self.coin_to_perp_holders[cid_idx].len();
                for h_i in 0..perp_count {
                    let (widx, slot_idx) = self.coin_to_perp_holders[cid_idx][h_i];
                    record_old(widx, &self.states, &self.wallets);
                    let w_entry = &mut self.wallets[widx.0 as usize];
                    let slot = &mut w_entry.fast_perps[slot_idx as usize];
                    let prev_mark = slot.last_mark;
                    let collat = slot.last_collat_usd;
                    let new_notional = slot.abs_size * next_px * collat;
                    let new_upnl = match slot.entry_px {
                        Some(entry) if entry > 0.0 => slot.signed_size * (next_px - entry) * collat,
                        _ => slot.fallback_upnl_quote * collat,
                    };
                    let signed_ntl = match slot.side {
                        PositionSide::Long => new_notional,
                        PositionSide::Short => -new_notional,
                    };
                    let new_carry = live_hourly_carry_usd(signed_ntl, hourly_rate);

                    let d_notional = new_notional - slot.last_notional_usd;
                    let d_upnl = new_upnl - slot.last_upnl_usd;
                    let d_carry = new_carry - slot.last_carry_hr;

                    slot.last_mark = next_px;
                    slot.last_notional_usd = new_notional;
                    slot.last_upnl_usd = new_upnl;
                    slot.last_carry_hr = new_carry;
                    let row_key = slot.row_key;
                    let side = slot.side;
                    let liq_px = slot.liq_px;
                    let display_coin = slot.display_coin.clone();
                    let w_addr = w_entry.address;

                    if let Some(st) = self.states.get_mut(&w_addr) {
                        match side {
                            PositionSide::Long => st.metrics.long_exposure += d_notional,
                            PositionSide::Short => st.metrics.short_exposure += d_notional,
                        }
                        st.metrics.gross_exposure =
                            st.metrics.long_exposure + st.metrics.short_exposure;
                        st.metrics.net_exposure =
                            st.metrics.long_exposure - st.metrics.short_exposure;
                        st.metrics.perp_upnl += d_upnl;
                        st.metrics.total_upnl = st.metrics.perp_upnl + st.metrics.spot_upnl;
                        st.metrics.hourly_carry_usd += d_carry;
                        st.metrics.carry_24h_usd = st.metrics.hourly_carry_usd * 24.0;
                        if st.metrics.is_unified_or_pm {
                            st.metrics.total_equity += d_upnl;
                        }
                    }

                    if liq_px.is_some() {
                        let dist = liq_distance_pct(side, next_px, liq_px);
                        delta
                            .liq_risk_updates
                            .push((w_addr, display_coin, dist, next_px));
                    }
                    self.flash
                        .trigger(row_key, next_px >= prev_mark, now_s, reduce_motion);
                    dirty_wallets_mask |= 1u64 << widx.0;
                    delta.touched_positions = delta.touched_positions.saturating_add(1);
                }

                let spot_count = self.coin_to_spot_holders[cid_idx].len();
                for h_i in 0..spot_count {
                    let (widx, slot_idx) = self.coin_to_spot_holders[cid_idx][h_i];
                    record_old(widx, &self.states, &self.wallets);
                    let w_entry = &mut self.wallets[widx.0 as usize];
                    let slot = &mut w_entry.fast_spots[slot_idx as usize];
                    let prev_px = slot.last_px;
                    let new_usd = slot.total * next_px;
                    let new_upnl = match slot.entry_ntl {
                        Some(entry) if entry > 0.0 && !slot.is_stable => new_usd - entry,
                        _ => 0.0,
                    };
                    let d_usd = new_usd - slot.last_usd;
                    let d_upnl = new_upnl - slot.last_upnl;
                    slot.last_px = next_px;
                    slot.last_usd = new_usd;
                    slot.last_upnl = new_upnl;
                    let row_key = slot.row_key;
                    let w_addr = w_entry.address;

                    if let Some(st) = self.states.get_mut(&w_addr) {
                        let prev_spot = st.metrics.spot_equity;
                        st.metrics.spot_equity += d_usd;
                        st.metrics.spot_upnl += d_upnl;
                        st.metrics.total_upnl = st.metrics.perp_upnl + st.metrics.spot_upnl;
                        if st.metrics.is_unified_or_pm {
                            let prev_base = prev_spot.max(st.metrics.borrow_supply_usd);
                            let next_base =
                                st.metrics.spot_equity.max(st.metrics.borrow_supply_usd);
                            st.metrics.total_equity += next_base - prev_base;
                        } else {
                            st.metrics.total_equity += d_usd;
                        }
                    }

                    self.flash
                        .trigger(row_key, next_px >= prev_px, now_s, reduce_motion);
                    dirty_wallets_mask |= 1u64 << widx.0;
                    delta.touched_spots = delta.touched_spots.saturating_add(1);
                }

                let collat_count = self.coin_to_collateral_wallets[cid_idx].len();
                for c_i in 0..collat_count {
                    let widx = self.coin_to_collateral_wallets[cid_idx][c_i];
                    record_old(widx, &self.states, &self.wallets);
                    collateral_dirty_mask |= 1u64 << widx.0;
                    dirty_wallets_mask |= 1u64 << widx.0;
                }
            }
        }

        if hype_moved {
            let hype_px = self.mark_prices[self.hype_token_id.0 as usize];
            for (i, w_entry) in self.wallets.iter().enumerate() {
                if w_entry.staked_hype_qty > 0.0 {
                    let widx = WalletIdx(i as u16);
                    record_old(widx, &self.states, &self.wallets);
                    if let Some(st) = self.states.get_mut(&w_entry.address) {
                        let next_staked = w_entry.staked_hype_qty * hype_px;
                        let d_staked = next_staked - st.metrics.staked_equity;
                        st.metrics.staked_equity = next_staked;
                        st.metrics.total_equity += d_staked;
                    }
                    dirty_wallets_mask |= 1u64 << widx.0;
                }
            }
        }

        if collateral_dirty_mask != 0 {
            let mut mask = collateral_dirty_mask;
            while mask != 0 {
                let bit = mask.trailing_zeros() as usize;
                mask &= mask - 1;
                let widx = WalletIdx(bit as u16);
                let addr = self.wallets[bit].address;
                if let Some(st) = self.states.get(&addr) {
                    let recomputed = self.compute_metrics_for_state(st);
                    if let Some(st_mut) = self.states.get_mut(&addr) {
                        st_mut.metrics = recomputed;
                    }
                }
                self.rebuild_wallet_slots(widx);
            }
        }

        let mut dirty_bundles_mask = 0u64;
        for &(widx, old_m) in &old_metrics_buf {
            let w_entry = &self.wallets[widx.0 as usize];
            let addr = w_entry.address;
            if let Some(st) = self.states.get_mut(&addr) {
                let mut min_liq: Option<f64> = None;
                for slot in &w_entry.fast_perps {
                    if let Some(d) = liq_distance_pct(slot.side, slot.last_mark, slot.liq_px) {
                        min_liq = Some(match min_liq {
                            Some(prev) => prev.min(d),
                            None => d,
                        });
                    }
                }
                st.metrics.min_liq_distance_pct = min_liq;
                let margin_denom = if st.metrics.is_unified_or_pm {
                    st.metrics.total_equity.max(0.0)
                } else {
                    st.metrics.perp_equity.max(0.0)
                };
                st.metrics.margin_usage_pct = if margin_denom > 1e-9 {
                    clamp_f64(st.metrics.margin_used / margin_denom * 100.0, 0.0, 1_000.0)
                } else {
                    0.0
                };
                st.metrics.eff_leverage = if st.metrics.total_equity > 1e-9 {
                    clamp_f64(
                        st.metrics.gross_exposure / st.metrics.total_equity,
                        0.0,
                        1_000.0,
                    )
                } else {
                    0.0
                };

                let new_m = st.metrics;
                apply_metrics_delta(&mut self.all_wallets_agg, &old_m, &new_m);
                self.flash.trigger(
                    w_entry.wallet_row_key,
                    new_m.total_equity >= old_m.total_equity,
                    now_s,
                    reduce_motion,
                );
                for &b_idx in &self.wallet_to_bundles[widx.0 as usize] {
                    dirty_bundles_mask |= 1u64 << b_idx;
                    if !self.bundle_include_subs[b_idx as usize] {
                        apply_metrics_delta(&mut self.bundle_aggs[b_idx as usize], &old_m, &new_m);
                    }
                }
            }
        }

        if dirty_wallets_mask != 0 {
            self.refresh_min_liq_and_ratios_all();
            let mut bmask = dirty_bundles_mask;
            while bmask != 0 {
                let b_idx = bmask.trailing_zeros() as usize;
                bmask &= bmask - 1;
                if self.bundle_include_subs[b_idx] {
                    self.recompute_single_bundle_exact(b_idx);
                } else {
                    self.refresh_bundle_min_liq_and_ratios(b_idx);
                }
            }
        }

        delta.dirty_wallets = dirty_wallets_mask;
        delta.dirty_bundles = dirty_bundles_mask;
        delta
    }

    pub fn resolve_scope_addresses(
        &self,
        scope: &ActiveScope,
        book: &AddressBookDocument,
    ) -> SmallVec<[EvmAddress; 64]> {
        let mut seen = AHashSet::new();
        let mut out = SmallVec::new();
        match scope {
            ActiveScope::AllWallets => {
                for w in &book.wallets {
                    if seen.insert(w.address) {
                        out.push(w.address);
                    }
                }
            }
            ActiveScope::Bundle { bundle_id } => {
                if let Some(bundle) = book.bundle(bundle_id) {
                    for &member in &bundle.members {
                        if seen.insert(member) {
                            out.push(member);
                        }
                        if bundle.include_sub_accounts
                            && let Some(st) = self.states.get(&member)
                        {
                            for sub in &st.sub_accounts {
                                if seen.insert(sub.sub_account_user) {
                                    out.push(sub.sub_account_user);
                                }
                            }
                        }
                    }
                }
            }
            ActiveScope::Wallet {
                address,
                sub_account,
                merge_sub_accounts,
            } => {
                if let Some(sub) = sub_account {
                    out.push(*sub);
                } else {
                    if seen.insert(*address) {
                        out.push(*address);
                    }
                    if *merge_sub_accounts && let Some(st) = self.states.get(address) {
                        for sub in &st.sub_accounts {
                            if seen.insert(sub.sub_account_user) {
                                out.push(sub.sub_account_user);
                            }
                        }
                    }
                }
            }
        }
        out
    }

    pub fn compute_scope_aggregate(
        &self,
        scope: &ActiveScope,
        book: &AddressBookDocument,
    ) -> ScopeAggregateSnapshot {
        if matches!(scope, ActiveScope::AllWallets) {
            return self.all_wallets_agg;
        }
        let addrs = self.resolve_scope_addresses(scope, book);
        let mut metrics_list = SmallVec::<[WalletComputedMetrics; 16]>::new();
        let mut any_fills_trunc = false;
        let mut any_orders_trunc = false;
        for addr in addrs {
            if let Some(st) = self.states.get(&addr) {
                metrics_list.push(st.metrics);
                any_fills_trunc |= st.fills_truncated;
                any_orders_trunc |= st.orders_truncated;
            } else if let Some(sub_state) = self.find_sub_account_state(addr) {
                metrics_list.push(self.compute_metrics_for_state(&sub_state));
            }
        }
        aggregate_wallet_metrics(metrics_list.iter(), any_fills_trunc, any_orders_trunc)
    }

    pub fn collect_perp_rows(
        &self,
        scope: &ActiveScope,
        book: &AddressBookDocument,
        dex_filter: Option<&str>,
    ) -> Vec<PerpPositionRow> {
        let addrs = self.resolve_scope_addresses(scope, book);
        let mut out = Vec::new();
        let price_fn = |k: &str| self.mark_price(k);
        let funding_fn = |k: &str| self.funding_rate_hr(k);

        for addr in addrs {
            let label = wallet_label(book, addr);
            let owned_sub;
            let state = match self.states.get(&addr) {
                Some(st) => st,
                None => {
                    let Some(sub) = self.find_sub_account_state(addr) else {
                        continue;
                    };
                    owned_sub = sub;
                    &owned_sub
                }
            };
            let Some(perp) = &state.perp_state else {
                continue;
            };

            let core_collat_usd = collateral_usd_rate(perp.collateral_token.as_str(), &price_fn);
            if dex_filter.is_none() || dex_filter == Some("core") {
                for pos in &perp.positions {
                    if let Some(row) = build_perp_row(
                        addr,
                        &label,
                        pos,
                        None,
                        &perp.collateral_token,
                        core_collat_usd,
                        &price_fn,
                        &funding_fn,
                    ) {
                        out.push(row);
                    }
                }
            }
            for dex in &perp.dex_states {
                if dex_filter.is_some_and(|f| f != dex.dex.as_str()) {
                    continue;
                }
                let dex_collat_usd = collateral_usd_rate(dex.collateral_token.as_str(), &price_fn);
                for pos in &dex.positions {
                    if let Some(row) = build_perp_row(
                        addr,
                        &label,
                        pos,
                        Some(&dex.dex),
                        &dex.collateral_token,
                        dex_collat_usd,
                        &price_fn,
                        &funding_fn,
                    ) {
                        out.push(row);
                    }
                }
            }
        }
        out
    }

    pub fn collect_spot_rows(
        &self,
        scope: &ActiveScope,
        book: &AddressBookDocument,
        dust: DustFilter,
    ) -> Vec<SpotBalanceRow> {
        let addrs = self.resolve_scope_addresses(scope, book);
        let threshold = dust.threshold_usd();
        let price_fn = |k: &str| self.mark_price(k);
        let mut out = Vec::new();

        for addr in addrs {
            let label = wallet_label(book, addr);
            let owned_sub;
            let state = match self.states.get(&addr) {
                Some(st) => st,
                None => {
                    let Some(sub) = self.find_sub_account_state(addr) else {
                        continue;
                    };
                    owned_sub = sub;
                    &owned_sub
                }
            };
            let Some(spot) = &state.spot_state else {
                continue;
            };
            for bal in &spot.balances {
                let total = dec_to_f64(bal.total);
                if !(total.is_finite() && total.abs() > 0.0) {
                    continue;
                }
                let hold = dec_to_f64(bal.hold);
                let price_usd = token_usd_rate(bal.asset.as_str(), &price_fn);
                let usd_value = total * price_usd;
                if threshold > 0.0 && usd_value < threshold {
                    continue;
                }
                let entry_ntl = bal
                    .entry_ntl
                    .map(dec_to_f64)
                    .filter(|v| v.is_finite() && *v > 0.0);
                let avg_cost_usd = entry_ntl.map(|e| e / total.max(1e-12));
                let upnl_usd = match entry_ntl {
                    Some(e) if !is_usd_stable_symbol(&bal.asset) => usd_value - e,
                    _ => 0.0,
                };
                let roe_pct = entry_ntl
                    .filter(|e| *e > 1e-6 && !is_usd_stable_symbol(&bal.asset))
                    .map(|e| upnl_usd / e * 100.0);
                out.push(SpotBalanceRow {
                    key: RowKey::spot(addr, bal.asset.as_str()),
                    wallet: addr,
                    wallet_label: label.clone(),
                    asset: bal.asset.clone(),
                    total,
                    hold,
                    available: (total - hold).max(0.0),
                    avg_cost_usd,
                    price_usd,
                    usd_value,
                    upnl_usd,
                    roe_pct,
                });
            }
        }
        out
    }

    pub fn collect_open_order_rows(
        &self,
        scope: &ActiveScope,
        book: &AddressBookDocument,
    ) -> Vec<OpenOrderRow> {
        let addrs = self.resolve_scope_addresses(scope, book);
        let mut out = Vec::new();
        for addr in addrs {
            let Some(state) = self.states.get(&addr) else {
                continue;
            };
            let label = wallet_label(book, addr);
            for ord in &state.open_orders {
                let price = dec_to_f64(ord.price);
                let size = dec_to_f64(ord.quantity).abs();
                let orig = ord
                    .orig_quantity
                    .map(dec_to_f64)
                    .map(f64::abs)
                    .unwrap_or(size)
                    .max(size);
                let filled_pct = if orig > 1e-12 {
                    clamp_f64((orig - size) / orig * 100.0, 0.0, 100.0)
                } else {
                    0.0
                };
                let key = canonical_listing_key(&ord.listing);
                let mark_price = self.mark_price(key.as_str());
                let dist_mark_pct = mark_price
                    .filter(|m| *m > 0.0 && price > 0.0)
                    .map(|m| (price - m) / m * 100.0);
                out.push(OpenOrderRow {
                    key: RowKey::open_order(addr, ord.order_id),
                    wallet: addr,
                    wallet_label: label.clone(),
                    coin: display_coin_label(&ord.listing, ord.dex.as_deref()),
                    listing: ord.listing.clone(),
                    dex: ord.dex.clone(),
                    order_id: ord.order_id,
                    side: ord.side,
                    kind: ord.kind,
                    tif: ord.tif,
                    price,
                    mark_price,
                    dist_mark_pct,
                    size,
                    orig_size: orig,
                    filled_pct,
                    reduce_only: ord.reduce_only,
                    is_position_tpsl: ord.is_position_tpsl,
                    timestamp: ord.timestamp,
                });
            }
        }
        out
    }

    pub fn collect_twap_rows(
        &self,
        scope: &ActiveScope,
        book: &AddressBookDocument,
    ) -> Vec<TwapRow> {
        let addrs = self.resolve_scope_addresses(scope, book);
        let mut out = Vec::new();
        for addr in addrs {
            let Some(state) = self.states.get(&addr) else {
                continue;
            };
            let label = wallet_label(book, addr);
            for twap in &state.twap_states {
                let size = dec_to_f64(twap.size).abs();
                let exec = dec_to_f64(twap.executed_size).abs();
                let progress = if size > 1e-12 {
                    clamp_f64(exec / size * 100.0, 0.0, 100.0)
                } else {
                    0.0
                };
                out.push(TwapRow {
                    key: RowKey::twap_active(addr, twap.twap_id),
                    wallet: addr,
                    wallet_label: label.clone(),
                    coin: display_coin_label(&twap.listing, twap.dex.as_deref()),
                    listing: twap.listing.clone(),
                    twap_id: Some(twap.twap_id),
                    is_active: true,
                    side: twap.side,
                    size,
                    executed_size: exec,
                    executed_notional_usd: dec_to_f64(twap.executed_notional),
                    progress_pct: progress,
                    minutes: twap.minutes,
                    reduce_only: twap.reduce_only,
                    status: HyperliquidTwapStatusKind::Activated,
                    timestamp: twap.timestamp,
                });
            }
            for hist in &state.twap_history {
                let size = dec_to_f64(hist.size).abs();
                let exec = dec_to_f64(hist.executed_size).abs();
                let progress = if size > 1e-12 {
                    clamp_f64(exec / size * 100.0, 0.0, 100.0)
                } else {
                    0.0
                };
                out.push(TwapRow {
                    key: RowKey::twap_history(
                        addr,
                        hist.started_at.as_i64(),
                        hist.timestamp.as_i64(),
                        hist.listing.symbol.as_str(),
                    ),
                    wallet: addr,
                    wallet_label: label.clone(),
                    coin: display_coin_label(&hist.listing, None),
                    listing: hist.listing.clone(),
                    twap_id: None,
                    is_active: false,
                    side: hist.side,
                    size,
                    executed_size: exec,
                    executed_notional_usd: dec_to_f64(hist.executed_notional),
                    progress_pct: progress,
                    minutes: hist.minutes,
                    reduce_only: hist.reduce_only,
                    status: hist.status,
                    timestamp: hist.timestamp,
                });
            }
        }
        out
    }

    pub fn collect_fill_rows(
        &self,
        scope: &ActiveScope,
        book: &AddressBookDocument,
    ) -> Vec<FillRow> {
        let addrs = self.resolve_scope_addresses(scope, book);
        let price_fn = |k: &str| self.mark_price(k);
        let mut out = Vec::new();
        for addr in addrs {
            let Some(state) = self.states.get(&addr) else {
                continue;
            };
            let label = wallet_label(book, addr);
            for fill in &state.fills {
                out.push(build_fill_row(addr, &label, fill, &price_fn));
            }
        }
        out
    }

    pub fn collect_overview_rows(
        &self,
        scope: &ActiveScope,
        book: &AddressBookDocument,
        tag_filter: Option<&str>,
    ) -> Vec<OverviewWalletRow> {
        let allowed: AHashSet<EvmAddress> = self
            .resolve_scope_addresses(scope, book)
            .into_iter()
            .collect();
        let mut out = Vec::with_capacity(allowed.len());
        for entry in book.sorted_wallets_for_sidebar() {
            if !allowed.contains(&entry.address) {
                continue;
            }
            if let Some(tag) = tag_filter
                && !entry.tags.iter().any(|t| t.eq_ignore_ascii_case(tag))
            {
                continue;
            }
            let st = self.states.get(&entry.address);
            let metrics = st.map_or_else(WalletComputedMetrics::default, |s| s.metrics);
            out.push(OverviewWalletRow {
                key: RowKey::wallet(entry.address),
                address: entry.address,
                alias: entry.alias.clone(),
                display_name: entry.display_name(),
                note: entry.note.clone(),
                tags: entry.tags.clone(),
                color_slot: entry.color_slot,
                pinned: entry.pinned,
                alerts_enabled: entry.alerts_enabled,
                metrics,
                sub_account_count: st.map_or(0, |s| s.sub_accounts.len()),
                has_failures: st.is_some_and(|s| s.faults.has_failures()),
                is_unified_or_pm: metrics.is_unified_or_pm,
            });
        }
        out
    }

    pub fn collect_vault_rows(
        &self,
        scope: &ActiveScope,
        book: &AddressBookDocument,
    ) -> Vec<VaultRow> {
        let addrs = self.resolve_scope_addresses(scope, book);
        let mut out = Vec::new();
        for addr in addrs {
            let Some(state) = self.states.get(&addr) else {
                continue;
            };
            let label = wallet_label(book, addr);
            for v in &state.vault_equities {
                let details = state.vault_details.get(&v.vault_address);
                let vault_name = details.filter(|d| !d.name.is_empty()).map_or_else(
                    || crate::format::format_short_address(v.vault_address),
                    |d| d.name.clone(),
                );
                out.push(VaultRow {
                    key: RowKey::vault(addr, v.vault_address),
                    wallet: addr,
                    wallet_label: label.clone(),
                    vault_address: v.vault_address,
                    vault_name,
                    leader: details.map(|d| d.leader),
                    equity_usd: dec_to_f64(v.equity),
                    apr_pct: details.map(|d| dec_to_f64(d.apr) * 100.0),
                    locked_until: v.locked_until,
                    is_closed: details.is_some_and(|d| d.is_closed),
                });
            }
        }
        out
    }

    pub fn collect_borrow_lend_rows(
        &self,
        scope: &ActiveScope,
        book: &AddressBookDocument,
    ) -> Vec<BorrowLendRow> {
        let addrs = self.resolve_scope_addresses(scope, book);
        let price_fn = |k: &str| self.mark_price(k);
        let mut out = Vec::new();
        for addr in addrs {
            let Some(state) = self.states.get(&addr) else {
                continue;
            };
            let Some(bl) = &state.borrow_lend else {
                continue;
            };
            let label = wallet_label(book, addr);
            for tok in &bl.tokens {
                let px = token_usd_rate(tok.asset.as_str(), &price_fn);
                let supply_qty = dec_to_f64(tok.supply.value);
                let borrow_qty = dec_to_f64(tok.borrow.value);
                if supply_qty <= 0.0 && borrow_qty <= 0.0 {
                    continue;
                }
                out.push(BorrowLendRow {
                    key: RowKey::borrow_lend(addr, tok.token_index),
                    wallet: addr,
                    wallet_label: label.clone(),
                    token_index: tok.token_index,
                    asset: tok.asset.clone(),
                    supply_qty,
                    supply_usd: supply_qty * px,
                    borrow_qty,
                    borrow_usd: borrow_qty * px,
                });
            }
        }
        out
    }

    pub fn collect_historical_order_rows(
        &self,
        scope: &ActiveScope,
        book: &AddressBookDocument,
    ) -> Vec<HistoricalOrderRow> {
        let addrs = self.resolve_scope_addresses(scope, book);
        let mut out = Vec::new();
        for addr in addrs {
            let Some(state) = self.states.get(&addr) else {
                continue;
            };
            let label = wallet_label(book, addr);
            for ord in &state.historical_orders {
                out.push(HistoricalOrderRow {
                    key: RowKey::historical_order(addr, ord.order_id, ord.timestamp.as_i64()),
                    wallet: addr,
                    wallet_label: label.clone(),
                    coin: display_coin_label(&ord.listing, None),
                    listing: ord.listing.clone(),
                    order_id: ord.order_id,
                    side: ord.side,
                    kind: ord.kind,
                    tif: ord.tif,
                    price: dec_to_f64(ord.price),
                    size: dec_to_f64(ord.quantity).abs(),
                    reduce_only: ord.reduce_only,
                    status: ord.status.clone(),
                    timestamp: ord.timestamp,
                });
            }
        }
        out
    }

    pub fn collect_funding_rows(
        &self,
        scope: &ActiveScope,
        book: &AddressBookDocument,
    ) -> Vec<FundingRow> {
        let addrs = self.resolve_scope_addresses(scope, book);
        let mut out = Vec::new();
        for addr in addrs {
            let Some(state) = self.states.get(&addr) else {
                continue;
            };
            let label = wallet_label(book, addr);
            for ev in &state.funding {
                out.push(FundingRow {
                    key: RowKey::funding(addr, ev.timestamp.as_i64(), ev.listing.symbol.as_str()),
                    wallet: addr,
                    wallet_label: label.clone(),
                    coin: display_coin_label(&ev.listing, None),
                    listing: ev.listing.clone(),
                    usdc: dec_to_f64(ev.usdc),
                    position_size: dec_to_f64(ev.position_size),
                    funding_rate_hr: dec_to_f64(ev.funding_rate),
                    timestamp: ev.timestamp,
                });
            }
        }
        out
    }

    pub fn collect_ledger_rows(
        &self,
        scope: &ActiveScope,
        book: &AddressBookDocument,
    ) -> Vec<LedgerRow> {
        let addrs = self.resolve_scope_addresses(scope, book);
        let mut out = Vec::new();
        for addr in addrs {
            let Some(state) = self.states.get(&addr) else {
                continue;
            };
            let label = wallet_label(book, addr);
            for ev in &state.ledger {
                out.push(LedgerRow {
                    key: RowKey::ledger(addr, ev.timestamp.as_i64(), ev.kind.as_str(), ev.hash),
                    wallet: addr,
                    wallet_label: label.clone(),
                    kind: ev.kind.clone(),
                    asset: ev.asset.clone(),
                    amount: ev.amount.map(dec_to_f64),
                    usd_value: ev.value.map(dec_to_f64),
                    transfer_direction: ev.transfer_direction,
                    hash: ev.hash,
                    timestamp: ev.timestamp,
                });
            }
        }
        out
    }

    pub fn collect_scope_dexes(
        &self,
        scope: &ActiveScope,
        book: &AddressBookDocument,
    ) -> Vec<SmolStr> {
        let addrs = self.resolve_scope_addresses(scope, book);
        let mut seen = AHashSet::new();
        let mut out = Vec::new();
        for addr in addrs {
            let Some(state) = self.states.get(&addr) else {
                continue;
            };
            let Some(perp) = &state.perp_state else {
                continue;
            };
            for dex in &perp.dex_states {
                if !dex.dex.is_empty() && seen.insert(dex.dex.clone()) {
                    out.push(dex.dex.clone());
                }
            }
        }
        out.sort();
        out
    }

    pub fn filter_activity_events<'a>(
        &self,
        events: &'a [ActivityEvent],
        scope: &ActiveScope,
        book: &AddressBookDocument,
        category: Option<ActivityCategory>,
        min_notional_usd: f64,
        coin_query: &str,
        scratch: &mut ProjectionScratch,
    ) -> Vec<&'a ActivityEvent> {
        let needle = scratch.prepare_needle(coin_query).to_vec();
        match scope {
            ActiveScope::AllWallets => {
                let use_index = !self.addr_to_idx.is_empty();
                events
                    .iter()
                    .filter(|ev| {
                        let in_scope = if use_index {
                            self.addr_to_idx.contains_key(&ev.wallet)
                        } else {
                            book.wallet(ev.wallet).is_some()
                        };
                        in_scope
                            && category.is_none_or(|c| ev.category == c)
                            && ev.notional_usd >= min_notional_usd
                            && (needle.is_empty()
                                || ev
                                    .coin
                                    .as_deref()
                                    .is_some_and(|c| ascii_contains_ignore_case(c, &needle)))
                    })
                    .collect()
            }
            ActiveScope::Wallet {
                address,
                sub_account: None,
                merge_sub_accounts: false,
            } => {
                let target = *address;
                events
                    .iter()
                    .filter(|ev| {
                        ev.wallet == target
                            && category.is_none_or(|c| ev.category == c)
                            && ev.notional_usd >= min_notional_usd
                            && (needle.is_empty()
                                || ev
                                    .coin
                                    .as_deref()
                                    .is_some_and(|c| ascii_contains_ignore_case(c, &needle)))
                    })
                    .collect()
            }
            _ => {
                let allowed: AHashSet<EvmAddress> = self
                    .resolve_scope_addresses(scope, book)
                    .into_iter()
                    .collect();
                events
                    .iter()
                    .filter(|ev| {
                        allowed.contains(&ev.wallet)
                            && category.is_none_or(|c| ev.category == c)
                            && ev.notional_usd >= min_notional_usd
                            && (needle.is_empty()
                                || ev
                                    .coin
                                    .as_deref()
                                    .is_some_and(|c| ascii_contains_ignore_case(c, &needle)))
                    })
                    .collect()
            }
        }
    }

    pub fn sort_perp_rows<'a>(
        rows: &[PerpPositionRow],
        spec: SortSpec,
        query: &str,
        scratch: &'a mut ProjectionScratch,
    ) -> &'a [u32] {
        let needle = scratch.prepare_needle(query).to_vec();
        scratch.project_indices(
            rows,
            |r| {
                needle.is_empty()
                    || ascii_contains_ignore_case(r.coin.as_str(), &needle)
                    || ascii_contains_ignore_case(r.wallet_label.as_str(), &needle)
            },
            |r| r.key,
            |r| match spec.column {
                0 => SortKey::F64(r.notional_usd),
                1 => SortKey::F64(r.upnl_usd),
                2 => SortKey::F64(r.roe_pct),
                3 => SortKey::F64(r.size),
                4 => SortKey::F64(r.mark_price),
                5 => SortKey::F64(r.liq_distance_pct.unwrap_or(f64::INFINITY)),
                6 => SortKey::F64(r.margin_usd),
                7 => SortKey::F64(r.carry_24h_usd),
                8 => SortKey::F64(r.cum_funding_usd),
                _ => SortKey::F64(r.notional_usd),
            },
            spec.direction,
        )
    }

    fn find_sub_account_state(&self, sub_addr: EvmAddress) -> Option<WalletAccountState> {
        for st in self.states.values() {
            if let Some(sub) = st
                .sub_accounts
                .iter()
                .find(|s| s.sub_account_user == sub_addr)
            {
                return Some(WalletAccountState::from_sub_account(sub));
            }
        }
        None
    }

    fn has_spot_listing_price(&self, base: &str) -> bool {
        let spot_sym = format!("core-spot|{base}/USDC");
        self.mark_price(&spot_sym).is_some()
    }

    fn intern_coin(&mut self, key: &str) -> CoinId {
        let id = self.interner.intern(key);
        self.ensure_coin_capacity(id);
        id
    }

    fn ensure_coin_capacity(&mut self, id: CoinId) {
        let needed = id.0 as usize + 1;
        if self.mark_prices.len() < needed {
            self.mark_prices.resize(needed, 0.0);
            self.funding_rates_hr.resize(needed, 0.0);
            self.coin_to_perp_holders.resize_with(needed, SmallVec::new);
            self.coin_to_spot_holders.resize_with(needed, SmallVec::new);
            self.coin_to_collateral_wallets
                .resize_with(needed, SmallVec::new);
        }
    }

    fn compute_metrics_for_state(&self, state: &WalletAccountState) -> WalletComputedMetrics {
        let price_fn = |k: &str| self.mark_price(k);
        let funding_fn = |k: &str| self.funding_rate_hr(k);
        compute_wallet_metrics(state, &price_fn, &funding_fn)
    }

    fn rebuild_all_indices_and_recompute(&mut self) {
        let len = self.wallets.len();
        for i in 0..len {
            let widx = WalletIdx(i as u16);
            let addr = self.wallets[i].address;
            if let Some(st) = self.states.get(&addr) {
                let m = self.compute_metrics_for_state(st);
                if let Some(st_mut) = self.states.get_mut(&addr) {
                    st_mut.metrics = m;
                }
            }
            self.rebuild_wallet_slots(widx);
        }
        self.rebuild_inverted_holder_indices();
        self.recompute_aggregates_exact();
    }

    fn recompute_all_wallets_exact(&mut self) {
        self.rebuild_all_indices_and_recompute();
    }

    fn rebuild_wallet_slots(&mut self, widx: WalletIdx) {
        let addr = self.wallets[widx.0 as usize].address;
        let Some(state) = self.states.get(&addr).cloned() else {
            return;
        };

        let mut fast_perps = Vec::new();
        let mut fast_spots = Vec::new();
        let mut non_stable_collat = SmallVec::<[CoinId; 2]>::new();

        if let Some(perp) = &state.perp_state {
            let core_collat_token = perp.collateral_token.as_str();
            let core_collat_id =
                self.intern_coin(canonical_spot_token_key(core_collat_token).as_str());
            let core_stable = is_usd_stable_symbol(core_collat_token);
            if !core_stable && !non_stable_collat.contains(&core_collat_id) {
                non_stable_collat.push(core_collat_id);
            }
            let core_collat_usd = self.resolve_token_usd_by_id(core_collat_id, core_stable);
            for pos in &perp.positions {
                if let Some(slot) = self.make_fast_perp_slot(
                    addr,
                    pos,
                    core_collat_id,
                    core_stable,
                    core_collat_usd,
                ) {
                    fast_perps.push(slot);
                }
            }
            for dex in &perp.dex_states {
                let tok = dex.collateral_token.as_str();
                let cid = self.intern_coin(canonical_spot_token_key(tok).as_str());
                let is_st = is_usd_stable_symbol(tok);
                if !is_st && !non_stable_collat.contains(&cid) {
                    non_stable_collat.push(cid);
                }
                let collat_usd = self.resolve_token_usd_by_id(cid, is_st);
                for pos in &dex.positions {
                    if let Some(slot) = self.make_fast_perp_slot(addr, pos, cid, is_st, collat_usd)
                    {
                        fast_perps.push(slot);
                    }
                }
            }
        }

        if let Some(spot) = &state.spot_state {
            for bal in &spot.balances {
                let total = dec_to_f64(bal.total);
                if !(total.is_finite() && total.abs() > 0.0) {
                    continue;
                }
                let tok_key = canonical_spot_token_key(bal.asset.as_str());
                let cid = self.intern_coin(tok_key.as_str());
                let stable = is_usd_stable_symbol(bal.asset.as_str());
                let px = self.resolve_token_usd_by_id(cid, stable);
                let usd = total * px;
                let entry_ntl = bal
                    .entry_ntl
                    .map(dec_to_f64)
                    .filter(|v| v.is_finite() && *v > 0.0);
                let upnl = match entry_ntl {
                    Some(e) if !stable => usd - e,
                    _ => 0.0,
                };
                fast_spots.push(FastSpotSlot {
                    coin_id: cid,
                    is_stable: stable,
                    total,
                    entry_ntl,
                    last_px: px,
                    last_usd: usd,
                    last_upnl: upnl,
                    row_key: RowKey::spot(addr, bal.asset.as_str()),
                });
            }
        }

        let staked_hype_qty = state.delegator_summary.map_or(0.0, |s| {
            dec_to_f64(s.delegated)
                + dec_to_f64(s.undelegated)
                + dec_to_f64(s.total_pending_withdrawal)
        });

        let entry = &mut self.wallets[widx.0 as usize];
        entry.fast_perps = fast_perps;
        entry.fast_spots = fast_spots;
        entry.staked_hype_qty = staked_hype_qty;
        entry.non_stable_collateral_coins = non_stable_collat;
    }

    fn make_fast_perp_slot(
        &mut self,
        address: EvmAddress,
        pos: &HyperliquidPerpetualPosition,
        collateral_coin_id: CoinId,
        collateral_is_stable: bool,
        collat_usd: f64,
    ) -> Option<FastPerpSlot> {
        let abs_size = dec_to_f64(pos.size).abs();
        if !(abs_size.is_finite() && abs_size > 0.0) {
            return None;
        }
        let listing_key = canonical_listing_key(&pos.listing);
        let coin_id = self.intern_coin(listing_key.as_str());
        let signed_size = match pos.side {
            PositionSide::Long => abs_size,
            PositionSide::Short => -abs_size,
        };
        let entry_px = pos
            .entry_price
            .map(dec_to_f64)
            .filter(|v| v.is_finite() && *v > 0.0);
        let liq_px = pos
            .liquidation_price
            .map(dec_to_f64)
            .filter(|v| v.is_finite() && *v > 0.0);
        let fallback_upnl_quote = dec_to_f64(pos.unrealized_pnl);
        let fallback_notional_quote = pos.position_value.map(dec_to_f64).unwrap_or(0.0).abs();

        let mark = {
            let p = self.mark_prices[coin_id.0 as usize];
            if p > 0.0 {
                p
            } else {
                pos.mark_price
                    .map(dec_to_f64)
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .or(entry_px)
                    .unwrap_or(0.0)
            }
        };
        let notional_usd = if mark > 0.0 {
            abs_size * mark * collat_usd
        } else {
            fallback_notional_quote * collat_usd
        };
        let upnl_usd = match entry_px {
            Some(e) if mark > 0.0 => signed_size * (mark - e) * collat_usd,
            _ => fallback_upnl_quote * collat_usd,
        };
        let hourly_rate = self.funding_rates_hr[coin_id.0 as usize];
        let signed_ntl = match pos.side {
            PositionSide::Long => notional_usd,
            PositionSide::Short => -notional_usd,
        };
        let carry_hr = live_hourly_carry_usd(signed_ntl, hourly_rate);

        Some(FastPerpSlot {
            coin_id,
            collateral_coin_id,
            collateral_is_stable,
            display_coin: display_coin_label(&pos.listing, pos.dex.as_deref()),
            side: pos.side,
            signed_size,
            abs_size,
            entry_px,
            liq_px,
            fallback_upnl_quote,
            last_mark: mark,
            last_collat_usd: collat_usd,
            last_notional_usd: notional_usd,
            last_upnl_usd: upnl_usd,
            last_carry_hr: carry_hr,
            row_key: RowKey::perp(
                address,
                pos.listing.route.scope.as_str(),
                pos.listing.symbol.as_str(),
            ),
        })
    }

    fn resolve_token_usd_by_id(&self, cid: CoinId, is_stable: bool) -> f64 {
        let px = self.mark_prices.get(cid.0 as usize).copied().unwrap_or(0.0);
        if px.is_finite() && px > 0.0 {
            px
        } else if is_stable {
            1.0
        } else {
            0.0
        }
    }

    fn rebuild_inverted_holder_indices(&mut self) {
        for v in &mut self.coin_to_perp_holders {
            v.clear();
        }
        for v in &mut self.coin_to_spot_holders {
            v.clear();
        }
        for v in &mut self.coin_to_collateral_wallets {
            v.clear();
        }
        for (wi, w) in self.wallets.iter().enumerate() {
            let widx = WalletIdx(wi as u16);
            for (si, slot) in w.fast_perps.iter().enumerate() {
                self.coin_to_perp_holders[slot.coin_id.0 as usize].push((widx, si as u16));
                if !slot.collateral_is_stable {
                    let list =
                        &mut self.coin_to_collateral_wallets[slot.collateral_coin_id.0 as usize];
                    if !list.contains(&widx) {
                        list.push(widx);
                    }
                }
            }
            for (si, slot) in w.fast_spots.iter().enumerate() {
                self.coin_to_spot_holders[slot.coin_id.0 as usize].push((widx, si as u16));
            }
            for &cid in &w.non_stable_collateral_coins {
                let list = &mut self.coin_to_collateral_wallets[cid.0 as usize];
                if !list.contains(&widx) {
                    list.push(widx);
                }
            }
        }
    }

    fn recompute_aggregates_exact(&mut self) {
        let mut any_fills_trunc = false;
        let mut any_orders_trunc = false;
        let metrics_iter: Vec<WalletComputedMetrics> = self
            .wallets
            .iter()
            .filter_map(|w| {
                let st = self.states.get(&w.address)?;
                any_fills_trunc |= st.fills_truncated;
                any_orders_trunc |= st.orders_truncated;
                Some(st.metrics)
            })
            .collect();
        self.all_wallets_agg =
            aggregate_wallet_metrics(metrics_iter.iter(), any_fills_trunc, any_orders_trunc);

        for b_idx in 0..self.bundle_ids.len() {
            self.recompute_single_bundle_exact(b_idx);
        }
    }

    fn recompute_single_bundle_exact(&mut self, b_idx: usize) {
        let mut seen = AHashSet::new();
        let mut metrics = SmallVec::<[WalletComputedMetrics; 16]>::new();
        let mut any_fills = false;
        let mut any_orders = false;
        let include_subs = self.bundle_include_subs[b_idx];
        for &member in &self.bundle_members[b_idx] {
            if seen.insert(member)
                && let Some(st) = self.states.get(&member)
            {
                metrics.push(st.metrics);
                any_fills |= st.fills_truncated;
                any_orders |= st.orders_truncated;
                if include_subs {
                    for sub in &st.sub_accounts {
                        if seen.insert(sub.sub_account_user) {
                            let sub_state = WalletAccountState::from_sub_account(sub);
                            metrics.push(self.compute_metrics_for_state(&sub_state));
                        }
                    }
                }
            }
        }
        self.bundle_aggs[b_idx] = aggregate_wallet_metrics(metrics.iter(), any_fills, any_orders);
    }

    fn refresh_min_liq_and_ratios_all(&mut self) {
        let mut min_liq: Option<f64> = None;
        for w in &self.wallets {
            if let Some(st) = self.states.get(&w.address)
                && let Some(d) = st.metrics.min_liq_distance_pct
            {
                min_liq = Some(match min_liq {
                    Some(prev) => prev.min(d),
                    None => d,
                });
            }
        }
        self.all_wallets_agg.min_liq_distance_pct = min_liq;
        finalize_agg_ratios(&mut self.all_wallets_agg);
    }

    fn refresh_bundle_min_liq_and_ratios(&mut self, b_idx: usize) {
        let mut min_liq: Option<f64> = None;
        for &member in &self.bundle_members[b_idx] {
            if let Some(st) = self.states.get(&member)
                && let Some(d) = st.metrics.min_liq_distance_pct
            {
                min_liq = Some(match min_liq {
                    Some(prev) => prev.min(d),
                    None => d,
                });
            }
        }
        self.bundle_aggs[b_idx].min_liq_distance_pct = min_liq;
        finalize_agg_ratios(&mut self.bundle_aggs[b_idx]);
    }
}

fn apply_metrics_delta(
    agg: &mut ScopeAggregateSnapshot,
    old_m: &WalletComputedMetrics,
    new_m: &WalletComputedMetrics,
) {
    agg.total_equity += new_m.total_equity - old_m.total_equity;
    agg.perp_equity += new_m.perp_equity - old_m.perp_equity;
    agg.spot_equity += new_m.spot_equity - old_m.spot_equity;
    agg.vault_equity += new_m.vault_equity - old_m.vault_equity;
    agg.staked_equity += new_m.staked_equity - old_m.staked_equity;
    agg.withdrawable += new_m.withdrawable - old_m.withdrawable;
    agg.total_upnl += new_m.total_upnl - old_m.total_upnl;
    agg.perp_upnl += new_m.perp_upnl - old_m.perp_upnl;
    agg.spot_upnl += new_m.spot_upnl - old_m.spot_upnl;
    agg.gross_exposure += new_m.gross_exposure - old_m.gross_exposure;
    agg.long_exposure += new_m.long_exposure - old_m.long_exposure;
    agg.short_exposure += new_m.short_exposure - old_m.short_exposure;
    agg.net_exposure += new_m.net_exposure - old_m.net_exposure;
    agg.margin_used += new_m.margin_used - old_m.margin_used;
    agg.hourly_carry_usd += new_m.hourly_carry_usd - old_m.hourly_carry_usd;
    agg.carry_24h_usd += new_m.carry_24h_usd - old_m.carry_24h_usd;
}

fn finalize_agg_ratios(agg: &mut ScopeAggregateSnapshot) {
    if agg.total_equity > 1e-9 {
        agg.eff_leverage = clamp_f64(agg.gross_exposure / agg.total_equity, 0.0, 1_000.0);
        agg.margin_usage_pct = clamp_f64(agg.margin_used / agg.total_equity * 100.0, 0.0, 1_000.0);
    } else {
        agg.eff_leverage = 0.0;
        agg.margin_usage_pct = 0.0;
    }
}

fn wallet_label(book: &AddressBookDocument, addr: EvmAddress) -> SmolStr {
    book.wallet(addr)
        .map(WalletEntry::display_name)
        .unwrap_or_else(|| crate::format::format_short_address(addr))
}

fn build_perp_row(
    wallet: EvmAddress,
    wallet_label: &SmolStr,
    pos: &HyperliquidPerpetualPosition,
    dex: Option<&SmolStr>,
    collateral_token: &SmolStr,
    collat_usd: f64,
    price_fn: &dyn Fn(&str) -> Option<f64>,
    funding_fn: &dyn Fn(&str) -> Option<f64>,
) -> Option<PerpPositionRow> {
    let abs_size = dec_to_f64(pos.size).abs();
    if !(abs_size.is_finite() && abs_size > 0.0) {
        return None;
    }
    let signed_size = match pos.side {
        PositionSide::Long => abs_size,
        PositionSide::Short => -abs_size,
    };
    let mark_price = resolve_position_mark_price(pos, price_fn);
    let entry_price = pos.entry_price.map(dec_to_f64).filter(|v| *v > 0.0);
    let liq_price = pos.liquidation_price.map(dec_to_f64).filter(|v| *v > 0.0);
    let notional_usd = if mark_price > 0.0 {
        abs_size * mark_price * collat_usd
    } else {
        pos.position_value.map(dec_to_f64).unwrap_or(0.0).abs() * collat_usd
    };
    let upnl_usd = match entry_price {
        Some(e) if mark_price > 0.0 => signed_size * (mark_price - e) * collat_usd,
        _ => dec_to_f64(pos.unrealized_pnl) * collat_usd,
    };
    let margin_usd = pos.margin.map(dec_to_f64).unwrap_or(0.0).abs() * collat_usd;
    let roe_pct = if margin_usd > 1e-6 {
        upnl_usd / margin_usd * 100.0
    } else {
        pos.return_on_equity.map(dec_to_f64).unwrap_or(0.0) * 100.0
    };
    let liq_dist = liq_distance_pct(pos.side, mark_price, liq_price);
    let key_str = canonical_listing_key(&pos.listing);
    let hourly = funding_fn(key_str.as_str()).unwrap_or(0.0);
    let signed_ntl = match pos.side {
        PositionSide::Long => notional_usd,
        PositionSide::Short => -notional_usd,
    };
    let carry_24h_usd = live_hourly_carry_usd(signed_ntl, hourly) * 24.0;
    let (leverage_value, is_isolated) = match pos.leverage {
        Some(lev) => (
            Some(lev.value),
            lev.mode == market_model::hyperliquid::HyperliquidMarginMode::Isolated,
        ),
        None => (None, false),
    };
    Some(PerpPositionRow {
        key: RowKey::perp(
            wallet,
            pos.listing.route.scope.as_str(),
            pos.listing.symbol.as_str(),
        ),
        wallet,
        wallet_label: wallet_label.clone(),
        coin: display_coin_label(&pos.listing, dex.map(SmolStr::as_str)),
        listing: pos.listing.clone(),
        dex: dex.cloned(),
        collateral_token: collateral_token.clone(),
        side: pos.side,
        size: abs_size,
        entry_price,
        mark_price,
        liq_price,
        liq_distance_pct: liq_dist,
        liq_severity: liq_severity(liq_dist),
        notional_usd,
        upnl_usd,
        roe_pct,
        margin_usd,
        leverage_value,
        is_isolated,
        cum_funding_usd: dec_to_f64(pos.funding_since_open) * collat_usd,
        carry_24h_usd,
    })
}

fn build_fill_row(
    wallet: EvmAddress,
    wallet_label: &SmolStr,
    fill: &HyperliquidUserFill,
    price_fn: &dyn Fn(&str) -> Option<f64>,
) -> FillRow {
    let price = dec_to_f64(fill.price);
    let size = dec_to_f64(fill.quantity).abs();
    let fee_usd = dec_to_f64(fill.fee) * token_usd_rate(fill.fee_token.as_str(), price_fn)
        + fill.builder_fee.map(dec_to_f64).unwrap_or(0.0);
    FillRow {
        key: RowKey::fill(wallet, fill.tid, fill.oid),
        wallet,
        wallet_label: wallet_label.clone(),
        coin: display_coin_label(&fill.listing, None),
        listing: fill.listing.clone(),
        side: fill.side,
        direction: fill.direction,
        price,
        size,
        notional_usd: price * size,
        closed_pnl_usd: dec_to_f64(fill.closed_pnl),
        fee_usd,
        is_liquidation: fill.is_liquidation(),
        timestamp: fill.timestamp,
    }
}

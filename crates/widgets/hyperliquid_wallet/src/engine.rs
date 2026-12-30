use std::cmp::Ordering;

use ahash::{AHashMap, AHashSet};
use data_core::{address::EvmAddress, time::UnixMillis};
use market_model::{
    hyperliquid::{
        HyperliquidAssetContext, HyperliquidFillDirection, HyperliquidOrderKind,
        HyperliquidPerpetualPosition, HyperliquidPerpetualState, HyperliquidSpotState,
        HyperliquidSubAccount, HyperliquidTimeInForce, HyperliquidTwapStatusKind,
        HyperliquidUserAbstraction, HyperliquidUserFill,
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
        is_unified_or_pm, is_usd_stable_symbol, liq_distance_pct, liq_severity,
        live_hourly_carry_usd, resolve_position_mark_price, token_usd_rate,
    },
    config::{DustFilter, SortDirection, SortSpec},
    flash::{SlotFlashAction, TickFlashTracker},
    model::{
        AccountSource, ActivityCategory, ActivityEvent, CoinId, DetailTarget, MasterSortColumn,
        RowKey, ScopeAggregateSnapshot, SlotBitset, WalletAccountState, WalletComputedMetrics,
        WalletHistoryState, WalletIdx, canonical_listing_key, canonical_spot_token_key, dec_to_f64,
        display_coin_label, extract_base_symbol, extract_quote_symbol, is_spot_listing,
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

struct AccountSlotEntry {
    address: EvmAddress,
    source: AccountSource,
    wallet_row_key: RowKey,
    metrics: WalletComputedMetrics,
    fast_perps: Vec<FastPerpSlot>,
    fast_spots: Vec<FastSpotSlot>,
    staked_hype_qty: f64,
    non_stable_collateral_coins: SmallVec<[CoinId; 2]>,
    light_mounted: bool,
}

#[derive(Clone, Debug, Default)]
pub struct FastTickDelta {
    pub dirty_wallets: SlotBitset,
    pub dirty_bundles: SlotBitset,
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
    #[inline(always)]
    pub(crate) fn to_sortable_u64(self) -> u64 {
        match self {
            Self::F64(x) => {
                let b = x.to_bits();
                let mask = (((b as i64) >> 63) as u64) | (1u64 << 63);
                b ^ mask
            }
            Self::I64(x) => (x as u64) ^ (1u64 << 63),
            Self::U64(x) => x,
        }
    }

    #[inline(always)]
    pub(crate) fn cmp_asc(self, other: Self) -> Ordering {
        match (self, other) {
            (Self::F64(a), Self::F64(b)) => a.total_cmp(&b),
            (Self::I64(a), Self::I64(b)) => a.cmp(&b),
            (Self::U64(a), Self::U64(b)) => a.cmp(&b),
            _ => Ordering::Equal,
        }
    }

    #[inline(always)]
    pub(crate) fn cmp_with(self, other: Self, dir: SortDirection) -> Ordering {
        let ord = self.cmp_asc(other);
        match dir {
            SortDirection::Asc => ord,
            SortDirection::Desc => ord.reverse(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum MasterCategory {
    Bundles,
    Wallets,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum MasterRowRef {
    SectionHeader {
        category: MasterCategory,
        count: usize,
        collapsed: bool,
    },
    Bundle {
        bundle_idx: usize,
        pinned: bool,
    },
    Wallet {
        wallet_idx: usize,
        account_slot: WalletIdx,
        pinned: bool,
        sub_count: usize,
        expanded: bool,
    },
    SubAccount {
        parent_wallet_idx: usize,
        parent: EvmAddress,
        sub_idx: usize,
        sub: EvmAddress,
        account_slot: Option<WalletIdx>,
    },
}

pub struct MasterProjectionQuery<'a> {
    pub book: &'a AddressBookDocument,
    pub sort_col: Option<MasterSortColumn>,
    pub sort_dir: SortDirection,
    pub tag_filter: Option<&'a str>,
    pub search_query: &'a str,
    pub bundles_collapsed: bool,
    pub wallets_collapsed: bool,
    pub expanded_subs: Option<&'a AHashSet<EvmAddress>>,
    pub include_section_headers: bool,
}

#[derive(Clone, Debug, Default)]
pub struct MasterProjection {
    pub rows: Vec<MasterRowRef>,
    pub total_matching_bundles: usize,
    pub total_matching_wallets: usize,
    pub pinned_bundle_count: usize,
    pub pinned_wallet_count: usize,
}

#[derive(Default)]
pub struct ProjectionScratch {
    pub filtered_indices: Vec<u32>,
    sort_ord_keys: Vec<(u64, u32)>,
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
            sort_ord_keys: Vec::with_capacity(256),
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

    #[inline(always)]
    pub fn prepare_needle(&mut self, query: &str) -> &[u8] {
        self.search_needle_buf.clear();
        let trimmed = query.trim();
        for b in trimmed.bytes().take(64) {
            self.search_needle_buf.push(b.to_ascii_lowercase());
        }
        &self.search_needle_buf
    }

    #[inline(always)]
    pub fn project_indices<T>(
        &mut self,
        items: &[T],
        predicate: impl Fn(&T) -> bool,
        row_key: impl Fn(&T) -> RowKey,
        sort_key: impl Fn(&T) -> SortKey,
        direction: SortDirection,
    ) -> &[u32] {
        self.filtered_indices.clear();
        self.sort_ord_keys.clear();

        let frozen = self.hover_frozen && !self.frozen_order.is_empty();
        let dir_mask = match direction {
            SortDirection::Asc => 0u64,
            SortDirection::Desc => u64::MAX,
        };
        for (idx, item) in items.iter().enumerate() {
            if predicate(item) {
                let ord = if frozen {
                    0
                } else {
                    sort_key(item).to_sortable_u64() ^ dir_mask
                };
                self.sort_ord_keys.push((ord, idx as u32));
            }
        }
        if frozen {
            self.apply_frozen_order(items, row_key);
        }
        self.sort_ord_keys.sort_unstable();
        self.filtered_indices
            .extend(self.sort_ord_keys.iter().map(|&(_, idx)| idx));
        &self.filtered_indices
    }

    #[cold]
    #[inline(never)]
    fn apply_frozen_order<T>(&mut self, items: &[T], row_key: impl Fn(&T) -> RowKey) {
        self.freeze_pos_map.clear();
        for (pos, &k) in self.frozen_order.iter().enumerate() {
            self.freeze_pos_map.insert(k, pos);
        }
        let tail_base = self.frozen_order.len() as u64;
        for (ord, idx) in &mut self.sort_ord_keys {
            let rk = row_key(&items[*idx as usize]);
            *ord = self
                .freeze_pos_map
                .get(&rk)
                .map_or(tail_base + u64::from(*idx), |&p| p as u64);
        }
    }
}

#[inline(always)]
pub fn ascii_contains_ignore_case(haystack: &str, needle_lower: &[u8]) -> bool {
    let nlen = needle_lower.len();
    if nlen == 0 {
        return true;
    }
    let h = haystack.as_bytes();
    let hlen = h.len();
    if nlen > hlen {
        return false;
    }
    let first = needle_lower[0];
    let first_mask = if first.is_ascii_lowercase() {
        0x20u8
    } else {
        0u8
    };
    let limit = hlen - nlen;
    let s = &h[..=limit];
    if limit <= 2 {
        let hit = ((s[0] | first_mask) == first)
            | ((s[limit.min(1)] | first_mask) == first)
            | ((s[limit] | first_mask) == first);
        if !hit {
            return false;
        }
    }
    let tail = &needle_lower[1..];
    for (i, &b) in s.iter().enumerate() {
        if (b | first_mask) == first && h[i + 1..i + nlen].eq_ignore_ascii_case(tail) {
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

struct MarketPriceBook {
    interner: CoinInterner,
    hype_token_id: CoinId,
    mark_prices: Vec<f64>,
    funding_rates_hr: Vec<f64>,
    coin_to_perp_holders: Vec<SmallVec<[(WalletIdx, u16); 8]>>,
    coin_to_spot_holders: Vec<SmallVec<[(WalletIdx, u16); 8]>>,
    coin_to_collateral_wallets: Vec<SmallVec<[WalletIdx; 4]>>,
}

impl MarketPriceBook {
    fn new() -> Self {
        let mut interner = CoinInterner::new();
        let hype_token_id = interner.intern(canonical_spot_token_key("HYPE").as_str());
        let mut book = Self {
            interner,
            hype_token_id,
            mark_prices: Vec::new(),
            funding_rates_hr: Vec::new(),
            coin_to_perp_holders: Vec::new(),
            coin_to_spot_holders: Vec::new(),
            coin_to_collateral_wallets: Vec::new(),
        };
        book.ensure_coin_capacity(hype_token_id);
        book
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

    fn mark_price(&self, key: &str) -> Option<f64> {
        let id = self.interner.lookup(key)?;
        self.mark_prices
            .get(id.0 as usize)
            .copied()
            .filter(|v| v.is_finite() && *v > 0.0)
    }

    fn funding_rate_hr(&self, key: &str) -> Option<f64> {
        let id = self.interner.lookup(key)?;
        self.funding_rates_hr
            .get(id.0 as usize)
            .copied()
            .filter(|v| v.is_finite())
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

    fn has_spot_listing_price(&self, base: &str) -> bool {
        let spot_sym = format!("core-spot|{base}/USDC");
        self.mark_price(&spot_sym).is_some()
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

    fn build_fast_slots_from_parts(
        &mut self,
        address: EvmAddress,
        perp_state: Option<&HyperliquidPerpetualState>,
        spot_state: Option<&HyperliquidSpotState>,
        staked_hype_qty: f64,
    ) -> (
        Vec<FastPerpSlot>,
        Vec<FastSpotSlot>,
        SmallVec<[CoinId; 2]>,
        f64,
    ) {
        let mut fast_perps = Vec::new();
        let mut fast_spots = Vec::new();
        let mut non_stable_collat = SmallVec::<[CoinId; 2]>::new();

        if let Some(perp) = perp_state {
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
                    address,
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
                    if let Some(slot) =
                        self.make_fast_perp_slot(address, pos, cid, is_st, collat_usd)
                    {
                        fast_perps.push(slot);
                    }
                }
            }
        }

        if let Some(spot) = spot_state {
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
                    row_key: RowKey::spot(address, bal.asset.as_str()),
                });
            }
        }

        (fast_perps, fast_spots, non_stable_collat, staked_hype_qty)
    }
}

pub struct WalletEngine {
    market: MarketPriceBook,
    addr_to_idx: AHashMap<EvmAddress, WalletIdx>,
    top_level_count: usize,
    accounts: Vec<AccountSlotEntry>,
    states: AHashMap<EvmAddress, WalletAccountState>,
    active_sub_accounts: AHashSet<EvmAddress>,
    wallet_to_bundles: Vec<SmallVec<[u8; 4]>>,
    bundle_ids: Vec<BundleId>,
    bundle_members: Vec<SmallVec<[EvmAddress; 8]>>,
    bundle_slot_members: Vec<SmallVec<[WalletIdx; 8]>>,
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
        Self {
            market: MarketPriceBook::new(),
            addr_to_idx: AHashMap::with_capacity(MAX_WALLETS * 2),
            top_level_count: 0,
            accounts: Vec::with_capacity(MAX_WALLETS * 2),
            states: AHashMap::with_capacity(MAX_WALLETS),
            active_sub_accounts: AHashSet::new(),
            wallet_to_bundles: Vec::with_capacity(MAX_WALLETS * 2),
            bundle_ids: Vec::with_capacity(MAX_BUNDLES),
            bundle_members: Vec::with_capacity(MAX_BUNDLES),
            bundle_slot_members: Vec::with_capacity(MAX_BUNDLES),
            bundle_include_subs: Vec::with_capacity(MAX_BUNDLES),
            bundle_aggs: Vec::with_capacity(MAX_BUNDLES),
            all_wallets_agg: ScopeAggregateSnapshot::default(),
            flash: TickFlashTracker::new(),
        }
    }

    pub fn interner(&self) -> &CoinInterner {
        &self.market.interner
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

    pub fn account_metrics(&self, address: EvmAddress) -> Option<WalletComputedMetrics> {
        let &idx = self.addr_to_idx.get(&address)?;
        self.accounts.get(idx.0 as usize).map(|a| a.metrics)
    }

    pub fn slot_metrics(&self, idx: WalletIdx) -> WalletComputedMetrics {
        self.accounts
            .get(idx.0 as usize)
            .map_or_else(WalletComputedMetrics::default, |a| a.metrics)
    }

    pub fn slot_index(&self, address: EvmAddress) -> Option<WalletIdx> {
        self.addr_to_idx.get(&address).copied()
    }

    pub fn account_slot_count(&self) -> usize {
        self.accounts.len()
    }

    pub fn account_is_light_mounted(&self, address: EvmAddress) -> Option<bool> {
        let &idx = self.addr_to_idx.get(&address)?;
        self.accounts.get(idx.0 as usize).map(|a| a.light_mounted)
    }

    pub fn parent_wallet_of(&self, address: EvmAddress) -> Option<EvmAddress> {
        let &idx = self.addr_to_idx.get(&address)?;
        match self.accounts.get(idx.0 as usize)?.source {
            AccountSource::ParentSubAccount { parent } => Some(parent),
            AccountSource::StateMap => None,
        }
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

    pub fn bundle_aggregate_at(&self, bundle_idx: usize) -> Option<ScopeAggregateSnapshot> {
        self.bundle_aggs.get(bundle_idx).copied()
    }

    pub fn mark_price(&self, key: &str) -> Option<f64> {
        self.market.mark_price(key)
    }

    pub fn funding_rate_hr(&self, key: &str) -> Option<f64> {
        self.market.funding_rate_hr(key)
    }

    pub fn set_price(&mut self, key: &str, price: f64) {
        if !(price.is_finite() && price > 0.0) {
            return;
        }
        let id = self.market.intern_coin(key);
        self.market.mark_prices[id.0 as usize] = price;
    }

    pub fn set_funding_snapshots(&mut self, snapshots: &[PerpMarketSnapshot]) {
        for snap in snapshots {
            let key = canonical_listing_key(&snap.listing);
            let id = self.market.intern_coin(key.as_str());
            if let Some(rate_dec) = snap.funding_rate {
                let hours = f64::from(snap.funding_interval_hours.unwrap_or(1).max(1));
                let hourly = dec_to_f64(rate_dec) / hours;
                if hourly.is_finite() {
                    self.market.funding_rates_hr[id.0 as usize] = hourly;
                }
            }
            if let Some(mark_dec) = snap.mark_price {
                let mark = dec_to_f64(mark_dec);
                if mark.is_finite() && mark > 0.0 {
                    self.market.mark_prices[id.0 as usize] = mark;
                }
            }
        }
        self.rebuild_all_indices_and_recompute();
    }

    pub fn set_active_sub_accounts(&mut self, active: &AHashSet<EvmAddress>) {
        if &self.active_sub_accounts == active {
            return;
        }
        self.active_sub_accounts.clear();
        self.active_sub_accounts.extend(active.iter().copied());
        let mut any_changed = false;
        for idx in self.top_level_count..self.accounts.len() {
            let widx = WalletIdx(idx as u16);
            let was_light = self.accounts[idx].light_mounted;
            self.recompute_slot_exact_and_fast(widx);
            if self.accounts[idx].light_mounted != was_light {
                any_changed = true;
            }
        }
        if any_changed {
            self.rebuild_inverted_holder_indices();
        }
    }

    pub fn sync_address_book(&mut self, book: &AddressBookDocument) {
        self.addr_to_idx.clear();
        self.accounts.clear();
        self.top_level_count = 0;

        let mut active_top: AHashSet<EvmAddress> = AHashSet::with_capacity(book.wallets.len());
        for entry in book.wallets.iter().take(MAX_WALLETS) {
            if !active_top.insert(entry.address) {
                continue;
            }
            let widx = WalletIdx(self.accounts.len() as u16);
            self.addr_to_idx.insert(entry.address, widx);
            self.accounts.push(AccountSlotEntry {
                address: entry.address,
                source: AccountSource::StateMap,
                wallet_row_key: RowKey::wallet(entry.address),
                metrics: WalletComputedMetrics::default(),
                fast_perps: Vec::new(),
                fast_spots: Vec::new(),
                staked_hype_qty: 0.0,
                non_stable_collateral_coins: SmallVec::new(),
                light_mounted: false,
            });
            self.states
                .entry(entry.address)
                .or_insert_with(|| WalletAccountState::new(entry.address));
        }
        self.top_level_count = self.accounts.len();

        let mut valid_sub_addrs: AHashSet<EvmAddress> = AHashSet::new();
        for i in 0..self.top_level_count {
            let parent = self.accounts[i].address;
            if let Some(st) = self.states.get(&parent) {
                for sub in &st.sub_accounts {
                    valid_sub_addrs.insert(sub.sub_account_user);
                }
            }
        }
        self.states
            .retain(|addr, _| active_top.contains(addr) || valid_sub_addrs.contains(addr));

        self.bundle_ids.clear();
        self.bundle_members.clear();
        self.bundle_include_subs.clear();
        self.bundle_aggs.clear();
        for bundle in book.bundles.iter().take(MAX_BUNDLES) {
            self.bundle_ids.push(bundle.id.clone());
            self.bundle_include_subs.push(bundle.include_sub_accounts);
            let mut members = SmallVec::new();
            let mut seen = AHashSet::new();
            for &m in &bundle.members {
                if active_top.contains(&m) && seen.insert(m) {
                    members.push(m);
                }
            }
            self.bundle_members.push(members);
            self.bundle_aggs.push(ScopeAggregateSnapshot::default());
        }

        self.rebuild_sub_account_slots_and_bundles();
        self.rebuild_all_indices_and_recompute();
    }

    pub fn upsert_wallet_state(&mut self, mut state: WalletAccountState) {
        let addr = state.address;
        let metrics = self.compute_metrics_for_state(&state);
        state.metrics = metrics;

        let subs_topology_changed = match self.states.get(&addr) {
            Some(prev) => {
                prev.sub_accounts.len() != state.sub_accounts.len()
                    || prev
                        .sub_accounts
                        .iter()
                        .zip(state.sub_accounts.iter())
                        .any(|(a, b)| a.sub_account_user != b.sub_account_user)
            }
            None => !state.sub_accounts.is_empty(),
        };
        let has_subs = !state.sub_accounts.is_empty();

        self.states.insert(addr, state);

        if subs_topology_changed {
            self.rebuild_sub_account_slots_and_bundles();
            self.rebuild_all_indices_and_recompute();
            return;
        }

        let mut updated_any = false;
        if let Some(&widx) = self.addr_to_idx.get(&addr) {
            self.accounts[widx.0 as usize].metrics = metrics;
            self.rebuild_slot_fast_entries(widx);
            updated_any = true;
        }

        if has_subs {
            for idx in self.top_level_count..self.accounts.len() {
                if self.accounts[idx].source == (AccountSource::ParentSubAccount { parent: addr })
                    && !self.states.contains_key(&self.accounts[idx].address)
                {
                    self.recompute_slot_exact_and_fast(WalletIdx(idx as u16));
                    updated_any = true;
                }
            }
        }

        if updated_any {
            self.rebuild_inverted_holder_indices();
            self.recompute_aggregates_exact();
        }
    }

    pub fn remove_ephemeral_state(&mut self, addr: EvmAddress) {
        if let Some(&widx) = self.addr_to_idx.get(&addr)
            && (widx.0 as usize) < self.top_level_count
        {
            return;
        }
        if self.states.remove(&addr).is_some()
            && let Some(&widx) = self.addr_to_idx.get(&addr)
        {
            self.recompute_slot_exact_and_fast(widx);
            self.rebuild_inverted_holder_indices();
            self.recompute_aggregates_exact();
        }
    }

    pub fn on_fast_asset_ctxs(
        &mut self,
        contexts: &[HyperliquidAssetContext],
        now_s: f64,
        reduce_motion: bool,
    ) -> FastTickDelta {
        let mut delta = FastTickDelta::default();
        let mut dirty_wallets = SlotBitset::new();
        let mut collateral_dirty = SlotBitset::new();
        let mut recorded_old = SlotBitset::new();
        let mut hype_moved = false;
        let mut old_metrics_buf: SmallVec<[(WalletIdx, WalletComputedMetrics); 16]> =
            SmallVec::new();

        let mut record_old = |widx: WalletIdx, accounts: &[AccountSlotEntry]| {
            let idx = widx.0 as usize;
            if !recorded_old.contains(idx) {
                recorded_old.set(idx);
                old_metrics_buf.push((widx, accounts[idx].metrics));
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

            if let Some(cid) = self.market.interner.lookup(listing_key.as_str()) {
                let prev = self.market.mark_prices[cid.0 as usize];
                if (next_px - prev).abs() > 1e-12 {
                    self.market.mark_prices[cid.0 as usize] = next_px;
                    updated_ids.push(cid);
                }
            }

            let is_usdc_spot = is_spot_listing(&ctx.listing)
                && extract_quote_symbol(ctx.listing.symbol.as_str()) == Some("USDC");
            let is_core_perp = ctx.listing.route.scope.as_str() == HYPERLIQUID_CORE_PERP;
            if is_usdc_spot || is_core_perp {
                let base = extract_base_symbol(ctx.listing.symbol.as_str());
                let tok_key = canonical_spot_token_key(base);
                if let Some(tid) = self.market.interner.lookup(tok_key.as_str()) {
                    let prev = self.market.mark_prices[tid.0 as usize];
                    if is_usdc_spot || prev <= 0.0 || (next_px - prev).abs() > 1e-12 {
                        let should_write =
                            is_usdc_spot || !self.market.has_spot_listing_price(base);
                        if should_write && (next_px - prev).abs() > 1e-12 {
                            self.market.mark_prices[tid.0 as usize] = next_px;
                            updated_ids.push(tid);
                            if tid == self.market.hype_token_id {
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
                let hourly_rate = self.market.funding_rates_hr[cid_idx];

                let perp_count = self.market.coin_to_perp_holders[cid_idx].len();
                for h_i in 0..perp_count {
                    let (widx, slot_idx) = self.market.coin_to_perp_holders[cid_idx][h_i];
                    record_old(widx, &self.accounts);
                    let w_entry = &mut self.accounts[widx.0 as usize];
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

                    match side {
                        PositionSide::Long => w_entry.metrics.long_exposure += d_notional,
                        PositionSide::Short => w_entry.metrics.short_exposure += d_notional,
                    }
                    w_entry.metrics.gross_exposure =
                        w_entry.metrics.long_exposure + w_entry.metrics.short_exposure;
                    w_entry.metrics.net_exposure =
                        w_entry.metrics.long_exposure - w_entry.metrics.short_exposure;
                    w_entry.metrics.perp_upnl += d_upnl;
                    w_entry.metrics.total_upnl =
                        w_entry.metrics.perp_upnl + w_entry.metrics.spot_upnl;
                    w_entry.metrics.hourly_carry_usd += d_carry;
                    w_entry.metrics.carry_24h_usd = w_entry.metrics.hourly_carry_usd * 24.0;
                    if w_entry.metrics.is_unified_or_pm {
                        w_entry.metrics.total_equity += d_upnl;
                    }

                    if liq_px.is_some() {
                        let dist = liq_distance_pct(side, next_px, liq_px);
                        delta
                            .liq_risk_updates
                            .push((w_addr, display_coin, dist, next_px));
                    }
                    self.flash
                        .trigger(row_key, next_px >= prev_mark, now_s, reduce_motion);
                    dirty_wallets.set(widx.0 as usize);
                    delta.touched_positions = delta.touched_positions.saturating_add(1);
                }

                let spot_count = self.market.coin_to_spot_holders[cid_idx].len();
                for h_i in 0..spot_count {
                    let (widx, slot_idx) = self.market.coin_to_spot_holders[cid_idx][h_i];
                    record_old(widx, &self.accounts);
                    let w_entry = &mut self.accounts[widx.0 as usize];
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

                    let prev_spot = w_entry.metrics.spot_equity;
                    w_entry.metrics.spot_equity += d_usd;
                    w_entry.metrics.spot_upnl += d_upnl;
                    w_entry.metrics.total_upnl =
                        w_entry.metrics.perp_upnl + w_entry.metrics.spot_upnl;
                    if w_entry.metrics.is_unified_or_pm {
                        let prev_base = prev_spot.max(w_entry.metrics.borrow_supply_usd);
                        let next_base = w_entry
                            .metrics
                            .spot_equity
                            .max(w_entry.metrics.borrow_supply_usd);
                        w_entry.metrics.total_equity += next_base - prev_base;
                    } else {
                        w_entry.metrics.total_equity += d_usd;
                    }

                    self.flash
                        .trigger(row_key, next_px >= prev_px, now_s, reduce_motion);
                    dirty_wallets.set(widx.0 as usize);
                    delta.touched_spots = delta.touched_spots.saturating_add(1);
                }

                let collat_count = self.market.coin_to_collateral_wallets[cid_idx].len();
                for c_i in 0..collat_count {
                    let widx = self.market.coin_to_collateral_wallets[cid_idx][c_i];
                    record_old(widx, &self.accounts);
                    collateral_dirty.set(widx.0 as usize);
                    dirty_wallets.set(widx.0 as usize);
                }
            }
        }

        if hype_moved {
            let hype_px = self.market.mark_prices[self.market.hype_token_id.0 as usize];
            for i in 0..self.accounts.len() {
                if self.accounts[i].staked_hype_qty > 0.0 {
                    let widx = WalletIdx(i as u16);
                    record_old(widx, &self.accounts);
                    let w_entry = &mut self.accounts[i];
                    let next_staked = w_entry.staked_hype_qty * hype_px;
                    let d_staked = next_staked - w_entry.metrics.staked_equity;
                    w_entry.metrics.staked_equity = next_staked;
                    w_entry.metrics.total_equity += d_staked;
                    dirty_wallets.set(i);
                }
            }
        }

        if !collateral_dirty.is_empty() {
            for bit in collateral_dirty.iter_ones() {
                let widx = WalletIdx(bit as u16);
                self.recompute_slot_exact_and_fast(widx);
            }
        }

        let mut dirty_bundles = SlotBitset::new();
        for &(widx, old_m) in &old_metrics_buf {
            let idx = widx.0 as usize;
            let w_entry = &mut self.accounts[idx];
            let mut min_liq: Option<f64> = None;
            for slot in &w_entry.fast_perps {
                if let Some(d) = liq_distance_pct(slot.side, slot.last_mark, slot.liq_px) {
                    min_liq = Some(match min_liq {
                        Some(prev) => prev.min(d),
                        None => d,
                    });
                }
            }
            w_entry.metrics.min_liq_distance_pct = min_liq;
            let margin_denom = if w_entry.metrics.is_unified_or_pm {
                w_entry.metrics.total_equity.max(0.0)
            } else {
                w_entry.metrics.perp_equity.max(0.0)
            };
            w_entry.metrics.margin_usage_pct = if margin_denom > 1e-9 {
                clamp_f64(
                    w_entry.metrics.margin_used / margin_denom * 100.0,
                    0.0,
                    1_000.0,
                )
            } else {
                0.0
            };
            w_entry.metrics.eff_leverage = if w_entry.metrics.total_equity > 1e-9 {
                clamp_f64(
                    w_entry.metrics.gross_exposure / w_entry.metrics.total_equity,
                    0.0,
                    1_000.0,
                )
            } else {
                0.0
            };

            let new_m = w_entry.metrics;
            let w_addr = w_entry.address;
            let row_key = w_entry.wallet_row_key;
            if let Some(st) = self.states.get_mut(&w_addr) {
                st.metrics = new_m;
            }
            if idx < self.top_level_count {
                apply_metrics_delta(&mut self.all_wallets_agg, &old_m, &new_m);
            }
            self.flash.trigger(
                row_key,
                new_m.total_equity >= old_m.total_equity,
                now_s,
                reduce_motion,
            );
            for &b_idx in &self.wallet_to_bundles[idx] {
                dirty_bundles.set(b_idx as usize);
                apply_metrics_delta(&mut self.bundle_aggs[b_idx as usize], &old_m, &new_m);
            }
        }

        if !dirty_wallets.is_empty() {
            self.refresh_min_liq_and_ratios_all();
            for b_idx in dirty_bundles.iter_ones() {
                self.refresh_bundle_min_liq_and_ratios(b_idx);
            }
        }

        delta.dirty_wallets = dirty_wallets;
        delta.dirty_bundles = dirty_bundles;
        delta
    }

    pub fn project_master(&self, query: &MasterProjectionQuery<'_>, out: &mut MasterProjection) {
        out.rows.clear();
        let mut needle: SmallVec<[u8; 64]> = SmallVec::new();
        for b in query.search_query.trim().bytes().take(64) {
            needle.push(b.to_ascii_lowercase());
        }

        let mut pinned_bundles: SmallVec<[usize; 32]> = SmallVec::new();
        let mut unpinned_bundles: SmallVec<[usize; 32]> = SmallVec::new();
        for (b_idx, bundle) in query.book.bundles.iter().take(MAX_BUNDLES).enumerate() {
            if let Some(tag) = query.tag_filter {
                let any_member_tag = bundle.members.iter().any(|&addr| {
                    query
                        .book
                        .wallet(addr)
                        .is_some_and(|w| w.tags.iter().any(|t| t.eq_ignore_ascii_case(tag)))
                });
                if !any_member_tag {
                    continue;
                }
            }
            if !needle.is_empty() {
                let name_hit = ascii_contains_ignore_case(bundle.name.as_str(), &needle);
                let member_hit = !name_hit
                    && bundle.members.iter().any(|&addr| {
                        query.book.wallet(addr).is_some_and(|w| {
                            ascii_contains_ignore_case(w.alias.as_str(), &needle)
                                || address_matches_needle(addr, &needle)
                        })
                    });
                if !name_hit && !member_hit {
                    continue;
                }
            }
            if bundle.pinned {
                pinned_bundles.push(b_idx);
            } else {
                unpinned_bundles.push(b_idx);
            }
        }

        if let Some(sort_col) = query.sort_col {
            self.sort_bundle_band(&mut pinned_bundles, query.book, sort_col, query.sort_dir);
            self.sort_bundle_band(&mut unpinned_bundles, query.book, sort_col, query.sort_dir);
        }

        let mut pinned_wallets: SmallVec<[usize; 64]> = SmallVec::new();
        let mut unpinned_wallets: SmallVec<[usize; 64]> = SmallVec::new();
        for (w_idx, entry) in query.book.wallets.iter().take(MAX_WALLETS).enumerate() {
            if let Some(tag) = query.tag_filter
                && !entry.tags.iter().any(|t| t.eq_ignore_ascii_case(tag))
            {
                continue;
            }
            if !needle.is_empty() {
                let hit = ascii_contains_ignore_case(entry.alias.as_str(), &needle)
                    || ascii_contains_ignore_case(entry.note.as_str(), &needle)
                    || entry
                        .tags
                        .iter()
                        .any(|t| ascii_contains_ignore_case(t.as_str(), &needle))
                    || address_matches_needle(entry.address, &needle)
                    || self.states.get(&entry.address).is_some_and(|st| {
                        st.sub_accounts.iter().any(|s| {
                            ascii_contains_ignore_case(s.name.as_str(), &needle)
                                || address_matches_needle(s.sub_account_user, &needle)
                        })
                    });
                if !hit {
                    continue;
                }
            }
            if entry.pinned {
                pinned_wallets.push(w_idx);
            } else {
                unpinned_wallets.push(w_idx);
            }
        }

        if let Some(sort_col) = query.sort_col {
            self.sort_wallet_band(&mut pinned_wallets, query.book, sort_col, query.sort_dir);
            self.sort_wallet_band(&mut unpinned_wallets, query.book, sort_col, query.sort_dir);
        }

        out.pinned_bundle_count = pinned_bundles.len();
        out.total_matching_bundles = pinned_bundles.len() + unpinned_bundles.len();
        out.pinned_wallet_count = pinned_wallets.len();
        out.total_matching_wallets = pinned_wallets.len() + unpinned_wallets.len();

        if out.total_matching_bundles > 0 {
            if query.include_section_headers {
                out.rows.push(MasterRowRef::SectionHeader {
                    category: MasterCategory::Bundles,
                    count: out.total_matching_bundles,
                    collapsed: query.bundles_collapsed,
                });
            }
            if !query.bundles_collapsed {
                for &b_idx in &pinned_bundles {
                    out.rows.push(MasterRowRef::Bundle {
                        bundle_idx: b_idx,
                        pinned: true,
                    });
                }
                for &b_idx in &unpinned_bundles {
                    out.rows.push(MasterRowRef::Bundle {
                        bundle_idx: b_idx,
                        pinned: false,
                    });
                }
            }
        }

        if out.total_matching_wallets > 0 {
            if query.include_section_headers {
                out.rows.push(MasterRowRef::SectionHeader {
                    category: MasterCategory::Wallets,
                    count: out.total_matching_wallets,
                    collapsed: query.wallets_collapsed,
                });
            }
            if !query.wallets_collapsed {
                for &(w_idx, pinned) in pinned_wallets
                    .iter()
                    .map(|&i| (i, true))
                    .chain(unpinned_wallets.iter().map(|&i| (i, false)))
                    .collect::<SmallVec<[(usize, bool); 64]>>()
                    .iter()
                {
                    let entry = &query.book.wallets[w_idx];
                    let account_slot = self
                        .addr_to_idx
                        .get(&entry.address)
                        .copied()
                        .unwrap_or(WalletIdx(0));
                    let subs = self
                        .states
                        .get(&entry.address)
                        .map(|s| s.sub_accounts.as_slice())
                        .unwrap_or(&[]);
                    let sub_count = subs.len();
                    let expanded = sub_count > 0
                        && query
                            .expanded_subs
                            .is_some_and(|set| set.contains(&entry.address));
                    out.rows.push(MasterRowRef::Wallet {
                        wallet_idx: w_idx,
                        account_slot,
                        pinned,
                        sub_count,
                        expanded,
                    });
                    if expanded {
                        for (sub_idx, sub) in subs.iter().enumerate() {
                            out.rows.push(MasterRowRef::SubAccount {
                                parent_wallet_idx: w_idx,
                                parent: entry.address,
                                sub_idx,
                                sub: sub.sub_account_user,
                                account_slot: self.addr_to_idx.get(&sub.sub_account_user).copied(),
                            });
                        }
                    }
                }
            }
        }
    }

    fn sort_bundle_band(
        &self,
        band: &mut [usize],
        book: &AddressBookDocument,
        col: MasterSortColumn,
        dir: SortDirection,
    ) {
        band.sort_by(|&a, &b| {
            let agg_a = self.bundle_aggs.get(a).copied().unwrap_or_default();
            let agg_b = self.bundle_aggs.get(b).copied().unwrap_or_default();
            let ord = match col {
                MasterSortColumn::Name => {
                    cmp_ascii_ci(book.bundles[a].name.as_str(), book.bundles[b].name.as_str())
                }
                MasterSortColumn::Equity => agg_a.total_equity.total_cmp(&agg_b.total_equity),
                MasterSortColumn::Upnl => agg_a.total_upnl.total_cmp(&agg_b.total_upnl),
                MasterSortColumn::MarginUsage => {
                    agg_a.margin_usage_pct.total_cmp(&agg_b.margin_usage_pct)
                }
                MasterSortColumn::Positions => agg_a.position_count.cmp(&agg_b.position_count),
                MasterSortColumn::Carry24h => agg_a.carry_24h_usd.total_cmp(&agg_b.carry_24h_usd),
            };
            let directed = match dir {
                SortDirection::Asc => ord,
                SortDirection::Desc => ord.reverse(),
            };
            directed.then_with(|| a.cmp(&b))
        });
    }

    fn sort_wallet_band(
        &self,
        band: &mut [usize],
        book: &AddressBookDocument,
        col: MasterSortColumn,
        dir: SortDirection,
    ) {
        band.sort_by(|&a, &b| {
            let wa = &book.wallets[a];
            let wb = &book.wallets[b];
            let ma = self.account_metrics(wa.address).unwrap_or_default();
            let mb = self.account_metrics(wb.address).unwrap_or_default();
            let ord = match col {
                MasterSortColumn::Name => {
                    let na = wa.display_name();
                    let nb = wb.display_name();
                    cmp_ascii_ci(na.as_str(), nb.as_str())
                }
                MasterSortColumn::Equity => ma.total_equity.total_cmp(&mb.total_equity),
                MasterSortColumn::Upnl => ma.total_upnl.total_cmp(&mb.total_upnl),
                MasterSortColumn::MarginUsage => {
                    ma.margin_usage_pct.total_cmp(&mb.margin_usage_pct)
                }
                MasterSortColumn::Positions => ma.position_count.cmp(&mb.position_count),
                MasterSortColumn::Carry24h => ma.carry_24h_usd.total_cmp(&mb.carry_24h_usd),
            };
            let directed = match dir {
                SortDirection::Asc => ord,
                SortDirection::Desc => ord.reverse(),
            };
            directed.then_with(|| a.cmp(&b))
        });
    }

    pub fn resolve_target_addresses(
        &self,
        target: &DetailTarget,
        book: &AddressBookDocument,
    ) -> SmallVec<[EvmAddress; 64]> {
        let mut seen = AHashSet::new();
        let mut out = SmallVec::new();
        match target {
            DetailTarget::Bundle(bundle_id) => {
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
            DetailTarget::Wallet { address } => {
                out.push(*address);
            }
            DetailTarget::SubAccount { sub, .. } => {
                out.push(*sub);
            }
        }
        out
    }

    pub fn compute_target_aggregate(
        &self,
        target: &DetailTarget,
        book: &AddressBookDocument,
    ) -> ScopeAggregateSnapshot {
        if let DetailTarget::Bundle(bid) = target
            && let Some(agg) = self.bundle_aggregate(bid)
        {
            return agg;
        }
        let addrs = self.resolve_target_addresses(target, book);
        let mut metrics_list = SmallVec::<[WalletComputedMetrics; 16]>::new();
        for addr in addrs {
            if let Some(m) = self.account_metrics(addr) {
                metrics_list.push(m);
            } else if let Some(sub_state) = self.find_sub_account_state(addr) {
                metrics_list.push(self.compute_metrics_for_state(&sub_state));
            }
        }
        aggregate_wallet_metrics(metrics_list.iter())
    }

    pub fn collect_perp_rows(
        &self,
        target: &DetailTarget,
        book: &AddressBookDocument,
        dex_filter: Option<&str>,
    ) -> Vec<PerpPositionRow> {
        let addrs = self.resolve_target_addresses(target, book);
        self.collect_perp_rows_for_addrs(&addrs, book, dex_filter)
    }

    pub fn collect_perp_rows_for_addrs(
        &self,
        addrs: &[EvmAddress],
        book: &AddressBookDocument,
        dex_filter: Option<&str>,
    ) -> Vec<PerpPositionRow> {
        let mut out = Vec::new();
        let price_fn = |k: &str| self.mark_price(k);
        let funding_fn = |k: &str| self.funding_rate_hr(k);

        for &addr in addrs {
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
                        PerpRowBuildArgs {
                            wallet: addr,
                            wallet_label: &label,
                            pos,
                            dex: None,
                            collateral_token: &perp.collateral_token,
                            collat_usd: core_collat_usd,
                        },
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
                        PerpRowBuildArgs {
                            wallet: addr,
                            wallet_label: &label,
                            pos,
                            dex: Some(&dex.dex),
                            collateral_token: &dex.collateral_token,
                            collat_usd: dex_collat_usd,
                        },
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
        target: &DetailTarget,
        book: &AddressBookDocument,
        dust: DustFilter,
    ) -> Vec<SpotBalanceRow> {
        let addrs = self.resolve_target_addresses(target, book);
        self.collect_spot_rows_for_addrs(&addrs, book, dust)
    }

    pub fn collect_spot_rows_for_addrs(
        &self,
        addrs: &[EvmAddress],
        book: &AddressBookDocument,
        dust: DustFilter,
    ) -> Vec<SpotBalanceRow> {
        let threshold = dust.threshold_usd();
        let price_fn = |k: &str| self.mark_price(k);
        let mut out = Vec::new();

        for &addr in addrs {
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
        target: &DetailTarget,
        book: &AddressBookDocument,
    ) -> Vec<OpenOrderRow> {
        let addrs = self.resolve_target_addresses(target, book);
        self.collect_open_order_rows_for_addrs(&addrs, book)
    }

    pub fn collect_open_order_rows_for_addrs(
        &self,
        addrs: &[EvmAddress],
        book: &AddressBookDocument,
    ) -> Vec<OpenOrderRow> {
        let mut out = Vec::new();
        for &addr in addrs {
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
        target: &DetailTarget,
        book: &AddressBookDocument,
    ) -> Vec<TwapRow> {
        let addrs = self.resolve_target_addresses(target, book);
        self.collect_twap_rows_for_addrs(&addrs, book)
    }

    pub fn collect_twap_rows_for_addrs(
        &self,
        addrs: &[EvmAddress],
        book: &AddressBookDocument,
    ) -> Vec<TwapRow> {
        let mut out = Vec::new();
        for &addr in addrs {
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
        target: &DetailTarget,
        book: &AddressBookDocument,
        histories: &AHashMap<EvmAddress, WalletHistoryState>,
    ) -> Vec<FillRow> {
        let addrs = self.resolve_target_addresses(target, book);
        self.collect_fill_rows_for_addrs(&addrs, book, histories)
    }

    pub fn collect_fill_rows_for_addrs(
        &self,
        addrs: &[EvmAddress],
        book: &AddressBookDocument,
        histories: &AHashMap<EvmAddress, WalletHistoryState>,
    ) -> Vec<FillRow> {
        let price_fn = |k: &str| self.mark_price(k);
        let mut out = Vec::new();
        for &addr in addrs {
            let Some(hist) = histories.get(&addr) else {
                continue;
            };
            let label = wallet_label(book, addr);
            for fill in &hist.fills {
                out.push(build_fill_row(addr, &label, fill, &price_fn));
            }
        }
        out
    }

    pub fn collect_vault_rows(
        &self,
        target: &DetailTarget,
        book: &AddressBookDocument,
    ) -> Vec<VaultRow> {
        let addrs = self.resolve_target_addresses(target, book);
        self.collect_vault_rows_for_addrs(&addrs, book)
    }

    pub fn collect_vault_rows_for_addrs(
        &self,
        addrs: &[EvmAddress],
        book: &AddressBookDocument,
    ) -> Vec<VaultRow> {
        let mut out = Vec::new();
        for &addr in addrs {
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
        target: &DetailTarget,
        book: &AddressBookDocument,
    ) -> Vec<BorrowLendRow> {
        let addrs = self.resolve_target_addresses(target, book);
        self.collect_borrow_lend_rows_for_addrs(&addrs, book)
    }

    pub fn collect_borrow_lend_rows_for_addrs(
        &self,
        addrs: &[EvmAddress],
        book: &AddressBookDocument,
    ) -> Vec<BorrowLendRow> {
        let price_fn = |k: &str| self.mark_price(k);
        let mut out = Vec::new();
        for &addr in addrs {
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
        target: &DetailTarget,
        book: &AddressBookDocument,
        histories: &AHashMap<EvmAddress, WalletHistoryState>,
    ) -> Vec<HistoricalOrderRow> {
        let addrs = self.resolve_target_addresses(target, book);
        self.collect_historical_order_rows_for_addrs(&addrs, book, histories)
    }

    pub fn collect_historical_order_rows_for_addrs(
        &self,
        addrs: &[EvmAddress],
        book: &AddressBookDocument,
        histories: &AHashMap<EvmAddress, WalletHistoryState>,
    ) -> Vec<HistoricalOrderRow> {
        let mut out = Vec::new();
        for &addr in addrs {
            let Some(hist) = histories.get(&addr) else {
                continue;
            };
            let label = wallet_label(book, addr);
            for ord in &hist.historical_orders {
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
        target: &DetailTarget,
        book: &AddressBookDocument,
        histories: &AHashMap<EvmAddress, WalletHistoryState>,
    ) -> Vec<FundingRow> {
        let addrs = self.resolve_target_addresses(target, book);
        self.collect_funding_rows_for_addrs(&addrs, book, histories)
    }

    pub fn collect_funding_rows_for_addrs(
        &self,
        addrs: &[EvmAddress],
        book: &AddressBookDocument,
        histories: &AHashMap<EvmAddress, WalletHistoryState>,
    ) -> Vec<FundingRow> {
        let mut out = Vec::new();
        for &addr in addrs {
            let Some(hist) = histories.get(&addr) else {
                continue;
            };
            let label = wallet_label(book, addr);
            for ev in &hist.funding {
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
        target: &DetailTarget,
        book: &AddressBookDocument,
        histories: &AHashMap<EvmAddress, WalletHistoryState>,
    ) -> Vec<LedgerRow> {
        let addrs = self.resolve_target_addresses(target, book);
        self.collect_ledger_rows_for_addrs(&addrs, book, histories)
    }

    pub fn collect_ledger_rows_for_addrs(
        &self,
        addrs: &[EvmAddress],
        book: &AddressBookDocument,
        histories: &AHashMap<EvmAddress, WalletHistoryState>,
    ) -> Vec<LedgerRow> {
        let mut out = Vec::new();
        for &addr in addrs {
            let Some(hist) = histories.get(&addr) else {
                continue;
            };
            let label = wallet_label(book, addr);
            for ev in &hist.ledger {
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

    pub fn collect_target_dexes(
        &self,
        target: &DetailTarget,
        book: &AddressBookDocument,
    ) -> Vec<SmolStr> {
        let addrs = self.resolve_target_addresses(target, book);
        self.collect_dexes_for_addrs(&addrs)
    }

    pub fn collect_dexes_for_addrs(&self, addrs: &[EvmAddress]) -> Vec<SmolStr> {
        let mut seen = AHashSet::new();
        let mut out = Vec::new();
        for &addr in addrs {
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
        target: &DetailTarget,
        book: &AddressBookDocument,
        category: Option<ActivityCategory>,
        min_notional_usd: f64,
        coin_query: &str,
        scratch: &mut ProjectionScratch,
    ) -> Vec<&'a ActivityEvent> {
        let needle = scratch.prepare_needle(coin_query).to_vec();
        match target {
            DetailTarget::Wallet { address } => {
                let target_addr = *address;
                events
                    .iter()
                    .filter(|ev| {
                        ev.wallet == target_addr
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
            DetailTarget::SubAccount { sub, .. } => {
                let target_addr = *sub;
                events
                    .iter()
                    .filter(|ev| {
                        ev.wallet == target_addr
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
            DetailTarget::Bundle(_) => {
                let allowed: AHashSet<EvmAddress> = self
                    .resolve_target_addresses(target, book)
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
        for i in 0..self.top_level_count {
            let parent_addr = self.accounts[i].address;
            if let Some(st) = self.states.get(&parent_addr)
                && let Some(sub) = st
                    .sub_accounts
                    .iter()
                    .find(|s| s.sub_account_user == sub_addr)
            {
                return Some(WalletAccountState::from_sub_account(sub));
            }
        }
        None
    }

    fn find_sub_account_ref(
        states: &AHashMap<EvmAddress, WalletAccountState>,
        parent: EvmAddress,
        sub_addr: EvmAddress,
    ) -> Option<&HyperliquidSubAccount> {
        states
            .get(&parent)?
            .sub_accounts
            .iter()
            .find(|s| s.sub_account_user == sub_addr)
    }

    fn compute_metrics_for_state(&self, state: &WalletAccountState) -> WalletComputedMetrics {
        let price_fn = |k: &str| self.market.mark_price(k);
        let funding_fn = |k: &str| self.market.funding_rate_hr(k);
        compute_wallet_metrics(state, &price_fn, &funding_fn)
    }

    fn compute_metrics_for_sub_ref(&self, sub: &HyperliquidSubAccount) -> WalletComputedMetrics {
        let price_fn = |k: &str| self.market.mark_price(k);
        let funding_fn = |k: &str| self.market.funding_rate_hr(k);
        compute_sub_account_metrics_ref(sub, &price_fn, &funding_fn)
    }

    fn sub_in_any_bundle(&self, slot_idx: usize) -> bool {
        self.wallet_to_bundles
            .get(slot_idx)
            .is_some_and(|list| !list.is_empty())
    }

    fn rebuild_sub_account_slots_and_bundles(&mut self) {
        self.accounts.truncate(self.top_level_count);
        self.addr_to_idx
            .retain(|_, idx| (idx.0 as usize) < self.top_level_count);

        for i in 0..self.top_level_count {
            let parent = self.accounts[i].address;
            let subs: SmallVec<[EvmAddress; 8]> = self
                .states
                .get(&parent)
                .map(|st| st.sub_accounts.iter().map(|s| s.sub_account_user).collect())
                .unwrap_or_default();
            for sub_addr in subs {
                if self.addr_to_idx.contains_key(&sub_addr) {
                    continue;
                }
                let widx = WalletIdx(self.accounts.len() as u16);
                self.addr_to_idx.insert(sub_addr, widx);
                self.accounts.push(AccountSlotEntry {
                    address: sub_addr,
                    source: AccountSource::ParentSubAccount { parent },
                    wallet_row_key: RowKey::sub_account(parent, sub_addr),
                    metrics: WalletComputedMetrics::default(),
                    fast_perps: Vec::new(),
                    fast_spots: Vec::new(),
                    staked_hype_qty: 0.0,
                    non_stable_collateral_coins: SmallVec::new(),
                    light_mounted: true,
                });
            }
        }

        self.wallet_to_bundles.clear();
        self.wallet_to_bundles
            .resize_with(self.accounts.len(), SmallVec::new);
        self.bundle_slot_members.clear();
        self.bundle_slot_members
            .resize_with(self.bundle_ids.len(), SmallVec::new);

        for b_idx in 0..self.bundle_ids.len() {
            let include_subs = self.bundle_include_subs[b_idx];
            let mut seen_slots = SlotBitset::new();
            for &member in &self.bundle_members[b_idx] {
                if let Some(&slot_idx) = self.addr_to_idx.get(&member)
                    && !seen_slots.contains(slot_idx.0 as usize)
                {
                    seen_slots.set(slot_idx.0 as usize);
                    self.bundle_slot_members[b_idx].push(slot_idx);
                    self.wallet_to_bundles[slot_idx.0 as usize].push(b_idx as u8);
                }
                if include_subs && let Some(st) = self.states.get(&member) {
                    for sub in &st.sub_accounts {
                        if let Some(&sub_slot) = self.addr_to_idx.get(&sub.sub_account_user)
                            && !seen_slots.contains(sub_slot.0 as usize)
                        {
                            seen_slots.set(sub_slot.0 as usize);
                            self.bundle_slot_members[b_idx].push(sub_slot);
                            self.wallet_to_bundles[sub_slot.0 as usize].push(b_idx as u8);
                        }
                    }
                }
            }
        }
    }

    fn rebuild_all_indices_and_recompute(&mut self) {
        let len = self.accounts.len();
        for i in 0..len {
            self.recompute_slot_exact_and_fast(WalletIdx(i as u16));
        }
        self.rebuild_inverted_holder_indices();
        self.recompute_aggregates_exact();
    }

    fn recompute_slot_exact_and_fast(&mut self, widx: WalletIdx) {
        let idx = widx.0 as usize;
        let addr = self.accounts[idx].address;
        let source = self.accounts[idx].source;
        let metrics = if let Some(st) = self.states.get(&addr) {
            let m = self.compute_metrics_for_state(st);
            if let Some(st_mut) = self.states.get_mut(&addr) {
                st_mut.metrics = m;
            }
            m
        } else if let AccountSource::ParentSubAccount { parent } = source
            && let Some(sub) = Self::find_sub_account_ref(&self.states, parent, addr)
        {
            self.compute_metrics_for_sub_ref(sub)
        } else {
            WalletComputedMetrics::default()
        };
        self.accounts[idx].metrics = metrics;
        self.rebuild_slot_fast_entries(widx);
    }

    fn rebuild_slot_fast_entries(&mut self, widx: WalletIdx) {
        let idx = widx.0 as usize;
        let addr = self.accounts[idx].address;
        let source = self.accounts[idx].source;

        let is_top_level = idx < self.top_level_count;
        let hydrated_in_states = self.states.contains_key(&addr);
        let sub_is_active = !is_top_level
            && (hydrated_in_states
                || self.active_sub_accounts.contains(&addr)
                || self.sub_in_any_bundle(idx));

        let (fast_perps, fast_spots, non_stable_collat, staked_hype_qty, light_mounted) =
            if let Some(st) = self.states.get(&addr) {
                let staked = st.delegator_summary.map_or(0.0, |s| {
                    dec_to_f64(s.delegated)
                        + dec_to_f64(s.undelegated)
                        + dec_to_f64(s.total_pending_withdrawal)
                });
                let has_exposure =
                    has_market_exposure(st.perp_state.as_ref(), st.spot_state.as_ref(), staked);
                if !is_top_level && (!sub_is_active || !has_exposure) {
                    (Vec::new(), Vec::new(), SmallVec::new(), 0.0, true)
                } else {
                    let (p, s, c, st_qty) = self.market.build_fast_slots_from_parts(
                        addr,
                        st.perp_state.as_ref(),
                        st.spot_state.as_ref(),
                        staked,
                    );
                    (p, s, c, st_qty, false)
                }
            } else if let AccountSource::ParentSubAccount { parent } = source
                && let Some(sub) = Self::find_sub_account_ref(&self.states, parent, addr)
            {
                let has_exposure =
                    has_market_exposure(Some(&sub.clearinghouse_state), Some(&sub.spot_state), 0.0);
                if !sub_is_active || !has_exposure {
                    (Vec::new(), Vec::new(), SmallVec::new(), 0.0, true)
                } else {
                    let (p, s, c, st_qty) = self.market.build_fast_slots_from_parts(
                        addr,
                        Some(&sub.clearinghouse_state),
                        Some(&sub.spot_state),
                        0.0,
                    );
                    (p, s, c, st_qty, false)
                }
            } else {
                (Vec::new(), Vec::new(), SmallVec::new(), 0.0, !is_top_level)
            };

        let entry = &mut self.accounts[idx];
        entry.fast_perps = fast_perps;
        entry.fast_spots = fast_spots;
        entry.staked_hype_qty = staked_hype_qty;
        entry.non_stable_collateral_coins = non_stable_collat;
        entry.light_mounted = light_mounted;
    }

    fn rebuild_inverted_holder_indices(&mut self) {
        for v in &mut self.market.coin_to_perp_holders {
            v.clear();
        }
        for v in &mut self.market.coin_to_spot_holders {
            v.clear();
        }
        for v in &mut self.market.coin_to_collateral_wallets {
            v.clear();
        }
        for (wi, w) in self.accounts.iter().enumerate() {
            if w.light_mounted {
                continue;
            }
            let widx = WalletIdx(wi as u16);
            for (si, slot) in w.fast_perps.iter().enumerate() {
                self.market.coin_to_perp_holders[slot.coin_id.0 as usize].push((widx, si as u16));
                if !slot.collateral_is_stable {
                    let list = &mut self.market.coin_to_collateral_wallets
                        [slot.collateral_coin_id.0 as usize];
                    if !list.contains(&widx) {
                        list.push(widx);
                    }
                }
            }
            for (si, slot) in w.fast_spots.iter().enumerate() {
                self.market.coin_to_spot_holders[slot.coin_id.0 as usize].push((widx, si as u16));
            }
            for &cid in &w.non_stable_collateral_coins {
                let list = &mut self.market.coin_to_collateral_wallets[cid.0 as usize];
                if !list.contains(&widx) {
                    list.push(widx);
                }
            }
        }
    }

    fn recompute_aggregates_exact(&mut self) {
        let top_metrics = self.accounts[..self.top_level_count]
            .iter()
            .map(|a| &a.metrics);
        self.all_wallets_agg = aggregate_wallet_metrics(top_metrics);

        for b_idx in 0..self.bundle_ids.len() {
            self.recompute_single_bundle_exact(b_idx);
        }
    }

    fn recompute_single_bundle_exact(&mut self, b_idx: usize) {
        let metrics_iter = self.bundle_slot_members[b_idx]
            .iter()
            .filter_map(|&slot| self.accounts.get(slot.0 as usize).map(|a| &a.metrics));
        self.bundle_aggs[b_idx] = aggregate_wallet_metrics(metrics_iter);
    }

    fn refresh_min_liq_and_ratios_all(&mut self) {
        let mut min_liq: Option<f64> = None;
        for w in &self.accounts[..self.top_level_count] {
            if let Some(d) = w.metrics.min_liq_distance_pct {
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
        for &slot in &self.bundle_slot_members[b_idx] {
            if let Some(a) = self.accounts.get(slot.0 as usize)
                && let Some(d) = a.metrics.min_liq_distance_pct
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

fn has_market_exposure(
    perp_state: Option<&HyperliquidPerpetualState>,
    spot_state: Option<&HyperliquidSpotState>,
    staked_hype_qty: f64,
) -> bool {
    if staked_hype_qty > 0.0 {
        return true;
    }
    if let Some(perp) = perp_state {
        if perp
            .positions
            .iter()
            .any(|p| dec_to_f64(p.size).abs() > 0.0)
        {
            return true;
        }
        for dex in &perp.dex_states {
            if dex.positions.iter().any(|p| dec_to_f64(p.size).abs() > 0.0) {
                return true;
            }
        }
    }
    if let Some(spot) = spot_state
        && spot.balances.iter().any(|b| {
            let total = dec_to_f64(b.total);
            total.is_finite() && total.abs() > 0.0 && !is_usd_stable_symbol(b.asset.as_str())
        })
    {
        return true;
    }
    false
}

fn compute_sub_account_metrics_ref(
    sub: &HyperliquidSubAccount,
    price_lookup: &dyn Fn(&str) -> Option<f64>,
    funding_lookup: &dyn Fn(&str) -> Option<f64>,
) -> WalletComputedMetrics {
    let unified_or_pm =
        is_unified_or_pm(HyperliquidUserAbstraction::Default, Some(&sub.spot_state));

    let mut spot_equity = 0.0;
    let mut spot_upnl = 0.0;
    for bal in &sub.spot_state.balances {
        let total = dec_to_f64(bal.total);
        if !(total.is_finite() && total.abs() > 0.0) {
            continue;
        }
        let px = token_usd_rate(bal.asset.as_str(), price_lookup);
        let usd_val = total * px;
        if usd_val.is_finite() {
            spot_equity += usd_val;
        }
        if let Some(entry_ntl_dec) = bal.entry_ntl {
            let entry_ntl = dec_to_f64(entry_ntl_dec);
            if entry_ntl.is_finite() && entry_ntl > 0.0 && !is_usd_stable_symbol(&bal.asset) {
                spot_upnl += usd_val - entry_ntl;
            }
        }
    }

    let mut perp_equity = 0.0;
    let mut withdrawable = 0.0;
    let mut margin_used = 0.0;
    let mut perp_upnl = 0.0;
    let mut long_exposure = 0.0;
    let mut short_exposure = 0.0;
    let mut hourly_carry_usd = 0.0;
    let mut min_liq_distance_pct: Option<f64> = None;
    let mut position_count = 0usize;

    let mut accumulate_pos = |pos: &HyperliquidPerpetualPosition, collat_usd: f64| {
        let abs_size = dec_to_f64(pos.size).abs();
        if !(abs_size.is_finite() && abs_size > 0.0) {
            return;
        }
        position_count += 1;
        let signed_size = match pos.side {
            PositionSide::Long => abs_size,
            PositionSide::Short => -abs_size,
        };
        let mark_px = resolve_position_mark_price(pos, price_lookup);
        let notional_quote = if mark_px > 0.0 {
            abs_size * mark_px
        } else {
            pos.position_value.map(dec_to_f64).unwrap_or(0.0).abs()
        };
        let notional_usd = notional_quote * collat_usd;
        match pos.side {
            PositionSide::Long => long_exposure += notional_usd,
            PositionSide::Short => short_exposure += notional_usd,
        }
        let pos_upnl_quote = if let Some(entry_dec) = pos.entry_price {
            let entry_px = dec_to_f64(entry_dec);
            if entry_px > 0.0 && mark_px > 0.0 {
                signed_size * (mark_px - entry_px)
            } else {
                dec_to_f64(pos.unrealized_pnl)
            }
        } else {
            dec_to_f64(pos.unrealized_pnl)
        };
        perp_upnl += pos_upnl_quote * collat_usd;
        let listing_key = canonical_listing_key(&pos.listing);
        let hourly_rate = funding_lookup(listing_key.as_str()).unwrap_or(0.0);
        let signed_notional = match pos.side {
            PositionSide::Long => notional_usd,
            PositionSide::Short => -notional_usd,
        };
        hourly_carry_usd += live_hourly_carry_usd(signed_notional, hourly_rate);
        let liq_px = pos.liquidation_price.map(dec_to_f64);
        if let Some(dist) = liq_distance_pct(pos.side, mark_px, liq_px) {
            min_liq_distance_pct = Some(match min_liq_distance_pct {
                Some(prev) => prev.min(dist),
                None => dist,
            });
        }
    };

    let perp = &sub.clearinghouse_state;
    let core_collat = collateral_usd_rate(perp.collateral_token.as_str(), price_lookup);
    let core_perp_av = dec_to_f64(perp.margin_summary.account_value) * core_collat;
    perp_equity += core_perp_av;
    withdrawable += dec_to_f64(perp.withdrawable) * core_collat;
    margin_used += dec_to_f64(perp.margin_summary.total_margin_used) * core_collat;
    for pos in &perp.positions {
        accumulate_pos(pos, core_collat);
    }
    for dex in &perp.dex_states {
        let dex_collat = collateral_usd_rate(dex.collateral_token.as_str(), price_lookup);
        perp_equity += dec_to_f64(dex.margin_summary.account_value) * dex_collat;
        withdrawable += dec_to_f64(dex.withdrawable) * dex_collat;
        margin_used += dec_to_f64(dex.margin_summary.total_margin_used) * dex_collat;
        for pos in &dex.positions {
            accumulate_pos(pos, dex_collat);
        }
    }

    let hip3_perp_equity = perp_equity - core_perp_av;
    let total_equity = if unified_or_pm {
        spot_equity + perp_upnl + hip3_perp_equity
    } else {
        perp_equity + spot_equity
    };
    let gross_exposure = long_exposure + short_exposure;
    let net_exposure = long_exposure - short_exposure;
    let total_upnl = perp_upnl + spot_upnl;
    let margin_denom = if unified_or_pm {
        total_equity.max(0.0)
    } else {
        perp_equity.max(0.0)
    };
    let margin_usage_pct = if margin_denom > 1e-9 && margin_used.is_finite() {
        clamp_f64(margin_used / margin_denom * 100.0, 0.0, 1_000.0)
    } else {
        0.0
    };
    let eff_leverage = if total_equity > 1e-9 && gross_exposure.is_finite() {
        clamp_f64(gross_exposure / total_equity, 0.0, 1_000.0)
    } else {
        0.0
    };

    WalletComputedMetrics {
        total_equity,
        perp_equity,
        spot_equity,
        vault_equity: 0.0,
        staked_equity: 0.0,
        withdrawable,
        total_upnl,
        perp_upnl,
        spot_upnl,
        gross_exposure,
        long_exposure,
        short_exposure,
        net_exposure,
        margin_used,
        margin_usage_pct,
        eff_leverage,
        hourly_carry_usd,
        carry_24h_usd: hourly_carry_usd * 24.0,
        min_liq_distance_pct,
        borrow_supply_usd: 0.0,
        borrow_debt_usd: 0.0,
        ltv_pct: None,
        position_count,
        open_order_count: 0,
        active_twap_count: 0,
        is_unified_or_pm: unified_or_pm,
    }
}

fn address_matches_needle(addr: EvmAddress, needle_lower: &[u8]) -> bool {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut buf = [0u8; 42];
    buf[0] = b'0';
    buf[1] = b'x';
    for (i, &b) in addr.as_bytes().iter().enumerate() {
        buf[2 + i * 2] = HEX[(b >> 4) as usize];
        buf[2 + i * 2 + 1] = HEX[(b & 0x0f) as usize];
    }
    if let Ok(hex) = std::str::from_utf8(&buf) {
        ascii_contains_ignore_case(hex, needle_lower)
    } else {
        false
    }
}

fn cmp_ascii_ci(a: &str, b: &str) -> Ordering {
    for (ba, bb) in a.bytes().zip(b.bytes()) {
        let ord = ba.to_ascii_lowercase().cmp(&bb.to_ascii_lowercase());
        if ord != Ordering::Equal {
            return ord;
        }
    }
    a.len().cmp(&b.len())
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

struct PerpRowBuildArgs<'a> {
    wallet: EvmAddress,
    wallet_label: &'a SmolStr,
    pos: &'a HyperliquidPerpetualPosition,
    dex: Option<&'a SmolStr>,
    collateral_token: &'a SmolStr,
    collat_usd: f64,
}

fn build_perp_row(
    args: PerpRowBuildArgs<'_>,
    price_fn: &dyn Fn(&str) -> Option<f64>,
    funding_fn: &dyn Fn(&str) -> Option<f64>,
) -> Option<PerpPositionRow> {
    let abs_size = dec_to_f64(args.pos.size).abs();
    if !(abs_size.is_finite() && abs_size > 0.0) {
        return None;
    }
    let signed_size = match args.pos.side {
        PositionSide::Long => abs_size,
        PositionSide::Short => -abs_size,
    };
    let mark_price = resolve_position_mark_price(args.pos, price_fn);
    let entry_price = args.pos.entry_price.map(dec_to_f64).filter(|v| *v > 0.0);
    let liq_price = args
        .pos
        .liquidation_price
        .map(dec_to_f64)
        .filter(|v| *v > 0.0);
    let notional_usd = if mark_price > 0.0 {
        abs_size * mark_price * args.collat_usd
    } else {
        args.pos.position_value.map(dec_to_f64).unwrap_or(0.0).abs() * args.collat_usd
    };
    let upnl_usd = match entry_price {
        Some(e) if mark_price > 0.0 => signed_size * (mark_price - e) * args.collat_usd,
        _ => dec_to_f64(args.pos.unrealized_pnl) * args.collat_usd,
    };
    let margin_usd = args.pos.margin.map(dec_to_f64).unwrap_or(0.0).abs() * args.collat_usd;
    let roe_pct = if margin_usd > 1e-6 {
        upnl_usd / margin_usd * 100.0
    } else {
        args.pos.return_on_equity.map(dec_to_f64).unwrap_or(0.0) * 100.0
    };
    let liq_dist = liq_distance_pct(args.pos.side, mark_price, liq_price);
    let key_str = canonical_listing_key(&args.pos.listing);
    let hourly = funding_fn(key_str.as_str()).unwrap_or(0.0);
    let signed_ntl = match args.pos.side {
        PositionSide::Long => notional_usd,
        PositionSide::Short => -notional_usd,
    };
    let carry_24h_usd = live_hourly_carry_usd(signed_ntl, hourly) * 24.0;
    let (leverage_value, is_isolated) = match args.pos.leverage {
        Some(lev) => (
            Some(lev.value),
            lev.mode == market_model::hyperliquid::HyperliquidMarginMode::Isolated,
        ),
        None => (None, false),
    };
    Some(PerpPositionRow {
        key: RowKey::perp(
            args.wallet,
            args.pos.listing.route.scope.as_str(),
            args.pos.listing.symbol.as_str(),
        ),
        wallet: args.wallet,
        wallet_label: args.wallet_label.clone(),
        coin: display_coin_label(&args.pos.listing, args.dex.map(SmolStr::as_str)),
        listing: args.pos.listing.clone(),
        dex: args.dex.cloned(),
        collateral_token: args.collateral_token.clone(),
        side: args.pos.side,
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
        cum_funding_usd: dec_to_f64(args.pos.funding_since_open) * args.collat_usd,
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

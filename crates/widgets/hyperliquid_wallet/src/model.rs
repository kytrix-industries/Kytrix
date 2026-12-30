use std::{cmp::Ordering, sync::Arc};

use ahash::AHashMap;
use data_core::{
    address::{EvmAddress, EvmTxHash},
    decimal::Decimal,
    time::UnixMillis,
};
use market_model::{
    hyperliquid::{
        HyperliquidBorrowLendUserState, HyperliquidDelegation, HyperliquidDelegatorReward,
        HyperliquidDelegatorSummary, HyperliquidFillDirection, HyperliquidFundingEvent,
        HyperliquidHistoricalOrder, HyperliquidLedgerEvent, HyperliquidOpenOrder,
        HyperliquidPerpetualState, HyperliquidPortfolio, HyperliquidSpotState,
        HyperliquidSubAccount, HyperliquidTransferDirection, HyperliquidTwapHistoryEntry,
        HyperliquidTwapSliceFill, HyperliquidTwapState, HyperliquidTwapStatusKind,
        HyperliquidUserAbstraction, HyperliquidUserFees, HyperliquidUserFill, HyperliquidUserRole,
        HyperliquidVaultDetails, HyperliquidVaultEquity,
    },
    instrument::ListingKey,
    market::TradeSide,
    venue::HYPERLIQUID_CORE_SPOT,
};
use rust_decimal::prelude::ToPrimitive;
use serde::{Deserialize, Serialize};
use smallvec::SmallVec;
use smol_str::{SmolStr, format_smolstr};

use crate::address_book::BundleId;

pub const ACTIVITY_RING_CAP: usize = 500;
pub const MAX_HISTORY_WINDOW_MS: i64 = 90 * 86_400_000;
pub const MAX_SESSION_HISTORY_ITEMS: usize = 50_000;
pub const MAX_CACHED_WALLET_HISTORIES: usize = 16;

#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct WalletIdx(pub u16);

#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct CoinId(pub u32);

#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct RowKey(pub u64);

impl RowKey {
    pub fn wallet(address: EvmAddress) -> Self {
        Self(hash_bytes(1, &[address.as_bytes()]))
    }

    pub fn bundle(id: &str) -> Self {
        Self(hash_bytes(2, &[id.as_bytes()]))
    }

    pub fn perp(address: EvmAddress, scope: &str, symbol: &str) -> Self {
        Self(hash_bytes(
            3,
            &[address.as_bytes(), scope.as_bytes(), symbol.as_bytes()],
        ))
    }

    pub fn spot(address: EvmAddress, asset: &str) -> Self {
        Self(hash_bytes(4, &[address.as_bytes(), asset.as_bytes()]))
    }

    pub fn vault(address: EvmAddress, vault_address: EvmAddress) -> Self {
        Self(hash_bytes(
            5,
            &[address.as_bytes(), vault_address.as_bytes()],
        ))
    }

    pub fn delegation(address: EvmAddress, validator: EvmAddress) -> Self {
        Self(hash_bytes(6, &[address.as_bytes(), validator.as_bytes()]))
    }

    pub fn borrow_lend(address: EvmAddress, token_index: u32) -> Self {
        Self(hash_bytes(
            7,
            &[address.as_bytes(), &token_index.to_le_bytes()],
        ))
    }

    pub fn open_order(address: EvmAddress, order_id: u64) -> Self {
        Self(hash_bytes(
            8,
            &[address.as_bytes(), &order_id.to_le_bytes()],
        ))
    }

    pub fn historical_order(address: EvmAddress, order_id: u64, ts_ms: i64) -> Self {
        Self(hash_bytes(
            9,
            &[
                address.as_bytes(),
                &order_id.to_le_bytes(),
                &ts_ms.to_le_bytes(),
            ],
        ))
    }

    pub fn twap_active(address: EvmAddress, twap_id: u64) -> Self {
        Self(hash_bytes(
            10,
            &[address.as_bytes(), &twap_id.to_le_bytes()],
        ))
    }

    pub fn twap_history(address: EvmAddress, started_at: i64, ts_ms: i64, symbol: &str) -> Self {
        Self(hash_bytes(
            11,
            &[
                address.as_bytes(),
                &started_at.to_le_bytes(),
                &ts_ms.to_le_bytes(),
                symbol.as_bytes(),
            ],
        ))
    }

    pub fn fill(address: EvmAddress, tid: u64, oid: u64) -> Self {
        Self(hash_bytes(
            12,
            &[address.as_bytes(), &tid.to_le_bytes(), &oid.to_le_bytes()],
        ))
    }

    pub fn funding(address: EvmAddress, ts_ms: i64, symbol: &str) -> Self {
        Self(hash_bytes(
            13,
            &[address.as_bytes(), &ts_ms.to_le_bytes(), symbol.as_bytes()],
        ))
    }

    pub fn ledger(address: EvmAddress, ts_ms: i64, kind: &str, hash: Option<EvmTxHash>) -> Self {
        let hash_bytes_arr = hash.map_or([0u8; 32], |h| *h.as_bytes());
        Self(hash_bytes(
            14,
            &[
                address.as_bytes(),
                &ts_ms.to_le_bytes(),
                kind.as_bytes(),
                &hash_bytes_arr,
            ],
        ))
    }

    pub fn activity(seq: u64) -> Self {
        Self(hash_bytes(15, &[&seq.to_le_bytes()]))
    }

    pub fn sub_account(parent: EvmAddress, sub: EvmAddress) -> Self {
        Self(hash_bytes(16, &[parent.as_bytes(), sub.as_bytes()]))
    }

    pub fn section(tag: u8) -> Self {
        Self(hash_bytes(17, &[&[tag]]))
    }
}

fn hash_bytes(tag: u8, slices: &[&[u8]]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325 ^ u64::from(tag);
    for slice in slices {
        for &b in *slice {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x100000001b3);
        }
        h ^= 0xff;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum DetailTarget {
    Bundle(BundleId),
    Wallet { address: EvmAddress },
    SubAccount { parent: EvmAddress, sub: EvmAddress },
}

impl DetailTarget {
    pub fn ws_target_addr(&self) -> Option<EvmAddress> {
        match self {
            Self::Bundle(_) => None,
            Self::Wallet { address } => Some(*address),
            Self::SubAccount { sub, .. } => Some(*sub),
        }
    }

    pub fn row_key(&self) -> RowKey {
        match self {
            Self::Bundle(id) => RowKey::bundle(id.as_str()),
            Self::Wallet { address } => RowKey::wallet(*address),
            Self::SubAccount { parent, sub } => RowKey::sub_account(*parent, *sub),
        }
    }

    pub const fn is_bundle(&self) -> bool {
        matches!(self, Self::Bundle(_))
    }

    pub const fn is_single_account(&self) -> bool {
        !self.is_bundle()
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MasterSortColumn {
    #[default]
    Name,
    Equity,
    Upnl,
    MarginUsage,
    Positions,
    Carry24h,
}

impl MasterSortColumn {
    pub const ALL: [Self; 6] = [
        Self::Name,
        Self::Equity,
        Self::Upnl,
        Self::MarginUsage,
        Self::Positions,
        Self::Carry24h,
    ];

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Name => "widget.hyperliquid_wallet.overview.sort_name",
            Self::Equity => "widget.hyperliquid_wallet.overview.sort_equity",
            Self::Upnl => "widget.hyperliquid_wallet.overview.sort_upnl",
            Self::MarginUsage => "widget.hyperliquid_wallet.overview.sort_margin",
            Self::Positions => "widget.hyperliquid_wallet.overview.sort_positions",
            Self::Carry24h => "widget.hyperliquid_wallet.overview.sort_carry_24h",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum AccountSource {
    StateMap,
    ParentSubAccount { parent: EvmAddress },
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SlotBitset(SmallVec<[u64; 2]>);

impl SlotBitset {
    pub fn new() -> Self {
        Self(SmallVec::new())
    }

    #[inline]
    pub fn set(&mut self, idx: usize) {
        let word = idx / 64;
        let bit = idx % 64;
        if self.0.len() <= word {
            self.0.resize(word + 1, 0);
        }
        self.0[word] |= 1u64 << bit;
    }

    #[inline]
    pub fn contains(&self, idx: usize) -> bool {
        let word = idx / 64;
        let bit = idx % 64;
        self.0.get(word).is_some_and(|w| (w & (1u64 << bit)) != 0)
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.0.iter().all(|&w| w == 0)
    }

    #[inline]
    pub fn clear(&mut self) {
        self.0.clear();
    }

    pub fn or_assign(&mut self, other: &Self) {
        if self.0.len() < other.0.len() {
            self.0.resize(other.0.len(), 0);
        }
        for (dst, &src) in self.0.iter_mut().zip(other.0.iter()) {
            *dst |= src;
        }
    }

    pub fn count_ones(&self) -> usize {
        self.0.iter().map(|w| w.count_ones() as usize).sum()
    }

    pub fn iter_ones(&self) -> SlotBitsetIter<'_> {
        SlotBitsetIter {
            words: &self.0,
            word_idx: 0,
            current: self.0.first().copied().unwrap_or(0),
        }
    }
}

pub struct SlotBitsetIter<'a> {
    words: &'a [u64],
    word_idx: usize,
    current: u64,
}

impl Iterator for SlotBitsetIter<'_> {
    type Item = usize;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        while self.current == 0 {
            self.word_idx += 1;
            if self.word_idx >= self.words.len() {
                return None;
            }
            self.current = self.words[self.word_idx];
        }
        let tz = self.current.trailing_zeros() as usize;
        self.current &= self.current - 1;
        Some(self.word_idx * 64 + tz)
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum HistoryTableKind {
    Fills,
    Funding,
    Ledger,
}

impl HistoryTableKind {
    pub const ALL: [Self; 3] = [Self::Fills, Self::Funding, Self::Ledger];

    pub const fn endpoint_kind(self) -> EndpointKind {
        match self {
            Self::Fills => EndpointKind::Fills,
            Self::Funding => EndpointKind::Funding,
            Self::Ledger => EndpointKind::Ledger,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct HistoryTableWatermark {
    pub covered_start_ms: Option<i64>,
    pub covered_end_ms: Option<i64>,
    pub exhausted_left: bool,
    pub ws_continuous: bool,
}

impl HistoryTableWatermark {
    pub const fn satisfies_start(&self, target_start_ms: i64) -> bool {
        if self.exhausted_left {
            return true;
        }
        match self.covered_start_ms {
            Some(start) => start <= target_start_ms,
            None => false,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct WalletHistoryState {
    pub fills: Vec<HyperliquidUserFill>,
    pub funding: Vec<HyperliquidFundingEvent>,
    pub ledger: Vec<HyperliquidLedgerEvent>,
    pub historical_orders: Vec<HyperliquidHistoricalOrder>,
    pub fills_wm: HistoryTableWatermark,
    pub funding_wm: HistoryTableWatermark,
    pub ledger_wm: HistoryTableWatermark,
    pub last_accessed_seq: u64,
}

impl WalletHistoryState {
    pub const fn watermark(&self, table: HistoryTableKind) -> &HistoryTableWatermark {
        match table {
            HistoryTableKind::Fills => &self.fills_wm,
            HistoryTableKind::Funding => &self.funding_wm,
            HistoryTableKind::Ledger => &self.ledger_wm,
        }
    }

    pub const fn watermark_mut(&mut self, table: HistoryTableKind) -> &mut HistoryTableWatermark {
        match table {
            HistoryTableKind::Fills => &mut self.fills_wm,
            HistoryTableKind::Funding => &mut self.funding_wm,
            HistoryTableKind::Ledger => &mut self.ledger_wm,
        }
    }

    pub fn table_len(&self, table: HistoryTableKind) -> usize {
        match table {
            HistoryTableKind::Fills => self.fills.len(),
            HistoryTableKind::Funding => self.funding.len(),
            HistoryTableKind::Ledger => self.ledger.len(),
        }
    }

    pub fn merge_fills(&mut self, incoming: Vec<HyperliquidUserFill>, now_ms: i64) -> bool {
        merge_ordered_fills(&mut self.fills, &mut self.fills_wm, incoming, now_ms)
    }

    pub fn merge_funding(&mut self, incoming: Vec<HyperliquidFundingEvent>, now_ms: i64) -> bool {
        merge_ordered_history_table(
            &mut self.funding,
            &mut self.funding_wm,
            incoming,
            now_ms,
            |f| f.timestamp.as_i64(),
            |a, b| {
                a.timestamp
                    .cmp(&b.timestamp)
                    .then_with(|| a.listing.route.scope.cmp(&b.listing.route.scope))
                    .then_with(|| a.listing.symbol.cmp(&b.listing.symbol))
                    .then_with(|| a.usdc.cmp(&b.usdc))
                    .then_with(|| a.position_size.cmp(&b.position_size))
                    .then_with(|| a.funding_rate.cmp(&b.funding_rate))
                    .then_with(|| a.hash.cmp(&b.hash))
            },
            |a, b| a == b,
        )
    }

    pub fn merge_ledger(&mut self, incoming: Vec<HyperliquidLedgerEvent>, now_ms: i64) -> bool {
        merge_ordered_history_table(
            &mut self.ledger,
            &mut self.ledger_wm,
            incoming,
            now_ms,
            |e| e.timestamp.as_i64(),
            |a, b| {
                a.timestamp
                    .cmp(&b.timestamp)
                    .then_with(|| a.kind.cmp(&b.kind))
                    .then_with(|| a.hash.cmp(&b.hash))
                    .then_with(|| a.asset.cmp(&b.asset))
                    .then_with(|| a.amount.cmp(&b.amount))
                    .then_with(|| a.value.cmp(&b.value))
            },
            |a, b| a == b,
        )
    }

    pub fn mark_ws_disconnected(&mut self) {
        self.fills_wm.ws_continuous = false;
        self.funding_wm.ws_continuous = false;
        self.ledger_wm.ws_continuous = false;
    }
}

#[inline(always)]
fn fill_sort_key(f: &HyperliquidUserFill) -> (i64, u64, u64) {
    (f.timestamp.as_i64(), f.tid, f.oid)
}

fn evict_excess_history<T>(
    table: &mut Vec<T>,
    wm: &mut HistoryTableWatermark,
    ts_of: impl Fn(&T) -> i64,
) -> bool {
    if table.len() <= MAX_SESSION_HISTORY_ITEMS {
        return false;
    }
    let excess = table.len() - MAX_SESSION_HISTORY_ITEMS;
    let evict_ts = ts_of(&table[excess - 1]);
    let bucket_end = table.partition_point(|x| ts_of(x) <= evict_ts);
    let drop_count = if bucket_end < table.len() {
        bucket_end
    } else {
        excess
    };
    table.drain(..drop_count);
    if let Some(first) = table.first() {
        let new_start = ts_of(first);
        wm.covered_start_ms = Some(match wm.covered_start_ms {
            Some(prev) => prev.max(new_start),
            None => new_start,
        });
    }
    wm.exhausted_left = true;
    true
}

fn merge_ordered_fills(
    table: &mut Vec<HyperliquidUserFill>,
    wm: &mut HistoryTableWatermark,
    mut incoming: Vec<HyperliquidUserFill>,
    now_ms: i64,
) -> bool {
    let cutoff_ms = now_ms.saturating_sub(MAX_HISTORY_WINDOW_MS).max(0);
    let old_prefix = table.partition_point(|x| x.timestamp.as_i64() < cutoff_ms);
    let mut changed = old_prefix > 0;
    if old_prefix > 0 {
        table.drain(..old_prefix);
        if let Some(cov) = wm.covered_start_ms
            && cov < cutoff_ms
        {
            wm.covered_start_ms = Some(cutoff_ms);
        }
    }

    if incoming.iter().any(|x| x.timestamp.as_i64() < cutoff_ms) {
        incoming.retain(|x| x.timestamp.as_i64() >= cutoff_ms);
    }
    if incoming.is_empty() {
        return changed;
    }

    let n = incoming.len();
    let mut is_asc = true;
    let mut is_desc = true;
    if n > 1 {
        let mut prev_k = fill_sort_key(&incoming[0]);
        for item in &incoming[1..] {
            let k = fill_sort_key(item);
            if k < prev_k {
                is_asc = false;
            } else if k > prev_k {
                is_desc = false;
            }
            if !is_asc && !is_desc {
                break;
            }
            prev_k = k;
        }
    }

    if is_asc || is_desc {
        if !is_asc {
            incoming.reverse();
        }
        if n > 1 {
            let mut write = 1usize;
            let mut prev_k = fill_sort_key(&incoming[0]);
            for read in 1..n {
                let k = fill_sort_key(&incoming[read]);
                if k != prev_k {
                    if write != read {
                        incoming.swap(write, read);
                    }
                    prev_k = k;
                    write += 1;
                }
            }
            incoming.truncate(write);
        }
        let min_ts = incoming[0].timestamp.as_i64();
        let max_ts = incoming.last().unwrap().timestamp.as_i64();
        if table.is_empty() {
            *table = incoming;
            changed = true;
        } else if min_ts > table.last().unwrap().timestamp.as_i64() {
            table.extend(incoming);
            changed = true;
        } else if max_ts < table[0].timestamp.as_i64() {
            incoming.append(table);
            *table = incoming;
            changed = true;
        } else {
            let lo = table.partition_point(|x| x.timestamp.as_i64() < min_ts);
            let hi = table.partition_point(|x| x.timestamp.as_i64() <= max_ts);
            let old_slice_len = hi - lo;
            let old_table = std::mem::take(table);
            let mut out = Vec::with_capacity(old_table.len() + incoming.len());
            let mut t_iter = old_table.into_iter();
            if lo > 0 {
                out.extend(t_iter.by_ref().take(lo));
            }
            let mut ex_rem = old_slice_len;
            let mut in_iter = incoming.into_iter();
            let mut ex_cur = if ex_rem > 0 {
                ex_rem -= 1;
                t_iter.next()
            } else {
                None
            };
            let mut ex_key = ex_cur.as_ref().map(fill_sort_key);
            let mut in_cur = in_iter.next();
            let mut in_key = in_cur.as_ref().map(fill_sort_key);
            while let (Some(ek), Some(ik)) = (ex_key, in_key) {
                match ek.cmp(&ik) {
                    Ordering::Less => {
                        out.push(ex_cur.take().unwrap());
                        ex_cur = if ex_rem > 0 {
                            ex_rem -= 1;
                            t_iter.next()
                        } else {
                            None
                        };
                        ex_key = ex_cur.as_ref().map(fill_sort_key);
                    }
                    Ordering::Greater => {
                        out.push(in_cur.take().unwrap());
                        changed = true;
                        in_cur = in_iter.next();
                        in_key = in_cur.as_ref().map(fill_sort_key);
                    }
                    Ordering::Equal => {
                        out.push(ex_cur.take().unwrap());
                        let _ = in_cur.take();
                        ex_cur = if ex_rem > 0 {
                            ex_rem -= 1;
                            t_iter.next()
                        } else {
                            None
                        };
                        ex_key = ex_cur.as_ref().map(fill_sort_key);
                        in_cur = in_iter.next();
                        in_key = in_cur.as_ref().map(fill_sort_key);
                    }
                }
            }
            if let Some(ex) = ex_cur {
                out.push(ex);
            }
            while ex_rem > 0 {
                ex_rem -= 1;
                if let Some(item) = t_iter.next() {
                    out.push(item);
                }
            }
            if let Some(inc) = in_cur {
                out.push(inc);
                changed = true;
            }
            if in_iter.len() > 0 {
                changed = true;
                out.extend(in_iter);
            }
            if out.len() - lo != old_slice_len {
                changed = true;
            }
            out.extend(t_iter);
            *table = out;
        }
    } else {
        let mut order: Vec<(i64, u64, u64, u32)> = incoming
            .iter()
            .enumerate()
            .map(|(i, f)| (f.timestamp.as_i64(), f.tid, f.oid, i as u32))
            .collect();
        order.sort_unstable();
        order.dedup_by(|a, b| a.0 == b.0 && a.1 == b.1 && a.2 == b.2);

        let mut in_slots: Vec<Option<HyperliquidUserFill>> =
            incoming.into_iter().map(Some).collect();
        let min_ts = order[0].0;
        let max_ts = order.last().unwrap().0;

        if table.is_empty() {
            let mut out = Vec::with_capacity(order.len());
            for &(_, _, _, idx) in &order {
                out.push(in_slots[idx as usize].take().unwrap());
            }
            *table = out;
            changed = true;
        } else if min_ts > table.last().unwrap().timestamp.as_i64() {
            table.reserve(order.len());
            for &(_, _, _, idx) in &order {
                table.push(in_slots[idx as usize].take().unwrap());
            }
            changed = true;
        } else if max_ts < table[0].timestamp.as_i64() {
            let old_table = std::mem::take(table);
            let mut out = Vec::with_capacity(old_table.len() + order.len());
            for &(_, _, _, idx) in &order {
                out.push(in_slots[idx as usize].take().unwrap());
            }
            out.extend(old_table);
            *table = out;
            changed = true;
        } else {
            let lo = table.partition_point(|x| x.timestamp.as_i64() < min_ts);
            let hi = table.partition_point(|x| x.timestamp.as_i64() <= max_ts);
            let old_slice_len = hi - lo;
            let old_table = std::mem::take(table);
            let mut out = Vec::with_capacity(old_table.len() + order.len());
            let mut t_iter = old_table.into_iter();
            if lo > 0 {
                out.extend(t_iter.by_ref().take(lo));
            }
            let mut ex_rem = old_slice_len;
            let mut ex_cur = if ex_rem > 0 {
                ex_rem -= 1;
                t_iter.next()
            } else {
                None
            };
            let mut ex_key = ex_cur.as_ref().map(fill_sort_key);
            let mut in_pos = 0usize;
            let order_len = order.len();

            while let Some(ek) = ex_key {
                if in_pos >= order_len {
                    break;
                }
                let (its, itid, ioid, idx) = order[in_pos];
                let ik = (its, itid, ioid);
                match ek.cmp(&ik) {
                    Ordering::Less => {
                        out.push(ex_cur.take().unwrap());
                        ex_cur = if ex_rem > 0 {
                            ex_rem -= 1;
                            t_iter.next()
                        } else {
                            None
                        };
                        ex_key = ex_cur.as_ref().map(fill_sort_key);
                    }
                    Ordering::Greater => {
                        out.push(in_slots[idx as usize].take().unwrap());
                        changed = true;
                        in_pos += 1;
                    }
                    Ordering::Equal => {
                        out.push(ex_cur.take().unwrap());
                        ex_cur = if ex_rem > 0 {
                            ex_rem -= 1;
                            t_iter.next()
                        } else {
                            None
                        };
                        ex_key = ex_cur.as_ref().map(fill_sort_key);
                        in_pos += 1;
                    }
                }
            }
            if let Some(ex) = ex_cur {
                out.push(ex);
            }
            while ex_rem > 0 {
                ex_rem -= 1;
                if let Some(item) = t_iter.next() {
                    out.push(item);
                }
            }
            if in_pos < order_len {
                changed = true;
                for &(_, _, _, idx) in &order[in_pos..] {
                    out.push(in_slots[idx as usize].take().unwrap());
                }
            }
            if out.len() - lo != old_slice_len {
                changed = true;
            }
            out.extend(t_iter);
            *table = out;
        }
    }

    if evict_excess_history(table, wm, |f| f.timestamp.as_i64()) {
        changed = true;
    }
    changed
}

#[inline]
fn push_unique_in_cmp_tail<T>(
    out: &mut Vec<T>,
    item: T,
    cmp_item: &impl Fn(&T, &T) -> Ordering,
    same_item: &impl Fn(&T, &T) -> bool,
) -> bool {
    for existing in out.iter().rev() {
        if cmp_item(existing, &item) != Ordering::Equal {
            break;
        }
        if same_item(existing, &item) {
            return false;
        }
    }
    out.push(item);
    true
}

fn merge_ordered_history_table<T>(
    table: &mut Vec<T>,
    wm: &mut HistoryTableWatermark,
    mut incoming: Vec<T>,
    now_ms: i64,
    ts_of: impl Fn(&T) -> i64,
    cmp_item: impl Fn(&T, &T) -> Ordering,
    same_item: impl Fn(&T, &T) -> bool,
) -> bool {
    let cutoff_ms = now_ms.saturating_sub(MAX_HISTORY_WINDOW_MS).max(0);
    let old_prefix = table.partition_point(|x| ts_of(x) < cutoff_ms);
    let mut changed = old_prefix > 0;
    if old_prefix > 0 {
        table.drain(..old_prefix);
        if let Some(cov) = wm.covered_start_ms
            && cov < cutoff_ms
        {
            wm.covered_start_ms = Some(cutoff_ms);
        }
    }

    if incoming.iter().any(|x| ts_of(x) < cutoff_ms) {
        incoming.retain(|x| ts_of(x) >= cutoff_ms);
    }
    if incoming.is_empty() {
        return changed;
    }

    let n = incoming.len();
    if n > 1 {
        let mut is_asc = true;
        let mut is_desc = true;
        for w in incoming.windows(2) {
            match cmp_item(&w[0], &w[1]) {
                Ordering::Greater => is_asc = false,
                Ordering::Less => is_desc = false,
                Ordering::Equal => {}
            }
            if !is_asc && !is_desc {
                break;
            }
        }
        if !is_asc {
            if is_desc {
                incoming.reverse();
            } else {
                incoming.sort_unstable_by(&cmp_item);
            }
        }

        let mut write = 1usize;
        for read in 1..n {
            let mut dup = false;
            if cmp_item(&incoming[write - 1], &incoming[read]) == Ordering::Equal {
                let mut back = write;
                while back > 0 {
                    back -= 1;
                    if cmp_item(&incoming[back], &incoming[read]) != Ordering::Equal {
                        break;
                    }
                    if same_item(&incoming[back], &incoming[read]) {
                        dup = true;
                        break;
                    }
                }
            }
            if !dup {
                if write != read {
                    incoming.swap(write, read);
                }
                write += 1;
            }
        }
        incoming.truncate(write);
    }

    let min_ts = ts_of(&incoming[0]);
    let max_ts = ts_of(incoming.last().unwrap());

    if table.is_empty() {
        *table = incoming;
        changed = true;
    } else if min_ts > ts_of(table.last().unwrap()) {
        table.extend(incoming);
        changed = true;
    } else if max_ts < ts_of(&table[0]) {
        incoming.append(table);
        *table = incoming;
        changed = true;
    } else {
        let lo = table.partition_point(|x| ts_of(x) < min_ts);
        let hi = table.partition_point(|x| ts_of(x) <= max_ts);
        let old_slice_len = hi - lo;
        let old_table = std::mem::take(table);
        let mut out = Vec::with_capacity(old_table.len() + incoming.len());
        let mut t_iter = old_table.into_iter();
        if lo > 0 {
            out.extend(t_iter.by_ref().take(lo));
        }

        let mut ex_rem = old_slice_len;
        let mut in_iter = incoming.into_iter();
        let mut ex_cur = if ex_rem > 0 {
            ex_rem -= 1;
            t_iter.next()
        } else {
            None
        };
        let mut in_cur = in_iter.next();

        while let (Some(ex_ref), Some(in_ref)) = (ex_cur.as_ref(), in_cur.as_ref()) {
            match cmp_item(ex_ref, in_ref) {
                Ordering::Less => {
                    let ex = ex_cur.take().unwrap();
                    if out
                        .last()
                        .is_some_and(|last| cmp_item(last, &ex) == Ordering::Equal)
                    {
                        push_unique_in_cmp_tail(&mut out, ex, &cmp_item, &same_item);
                    } else {
                        out.push(ex);
                    }
                    ex_cur = if ex_rem > 0 {
                        ex_rem -= 1;
                        t_iter.next()
                    } else {
                        None
                    };
                }
                Ordering::Greater => {
                    let inc = in_cur.take().unwrap();
                    if out
                        .last()
                        .is_some_and(|last| cmp_item(last, &inc) == Ordering::Equal)
                    {
                        if push_unique_in_cmp_tail(&mut out, inc, &cmp_item, &same_item) {
                            changed = true;
                        }
                    } else {
                        out.push(inc);
                        changed = true;
                    }
                    in_cur = in_iter.next();
                }
                Ordering::Equal => {
                    let is_dup = same_item(ex_ref, in_ref);
                    let ex = ex_cur.take().unwrap();
                    let inc = in_cur.take().unwrap();
                    if out
                        .last()
                        .is_some_and(|last| cmp_item(last, &ex) == Ordering::Equal)
                    {
                        push_unique_in_cmp_tail(&mut out, ex, &cmp_item, &same_item);
                    } else {
                        out.push(ex);
                    }
                    if !is_dup && push_unique_in_cmp_tail(&mut out, inc, &cmp_item, &same_item) {
                        changed = true;
                    }
                    ex_cur = if ex_rem > 0 {
                        ex_rem -= 1;
                        t_iter.next()
                    } else {
                        None
                    };
                    in_cur = in_iter.next();
                }
            }
        }
        if let Some(ex) = ex_cur {
            if out
                .last()
                .is_some_and(|last| cmp_item(last, &ex) == Ordering::Equal)
            {
                push_unique_in_cmp_tail(&mut out, ex, &cmp_item, &same_item);
            } else {
                out.push(ex);
            }
            while ex_rem > 0 {
                ex_rem -= 1;
                if let Some(item) = t_iter.next() {
                    out.push(item);
                }
            }
        }
        if let Some(inc) = in_cur {
            if out
                .last()
                .is_some_and(|last| cmp_item(last, &inc) == Ordering::Equal)
            {
                if push_unique_in_cmp_tail(&mut out, inc, &cmp_item, &same_item) {
                    changed = true;
                }
            } else {
                out.push(inc);
                changed = true;
            }
            if in_iter.len() > 0 {
                changed = true;
                out.extend(in_iter);
            }
        }
        if out.len() - lo != old_slice_len {
            changed = true;
        }
        out.extend(t_iter);
        *table = out;
    }

    if evict_excess_history(table, wm, &ts_of) {
        changed = true;
    }
    changed
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
#[repr(u8)]
pub enum EndpointKind {
    Clearinghouse = 0,
    SpotState = 1,
    OpenOrders = 2,
    HistoricalOrders = 3,
    Fills = 4,
    Funding = 5,
    Ledger = 6,
    Portfolio = 7,
    VaultEquities = 8,
    VaultDetails = 9,
    TwapSliceFills = 10,
    TwapStates = 11,
    TwapHistory = 12,
    UserAbstraction = 13,
    BorrowLend = 14,
    DelegatorSummary = 15,
    Delegations = 16,
    DelegatorRewards = 17,
    SubAccounts = 18,
    UserRole = 19,
    UserFees = 20,
    PerpSnapshots = 21,
    FastContexts = 22,
}

impl EndpointKind {
    pub const COUNT: usize = 23;

    pub const ALL: [Self; Self::COUNT] = [
        Self::Clearinghouse,
        Self::SpotState,
        Self::OpenOrders,
        Self::HistoricalOrders,
        Self::Fills,
        Self::Funding,
        Self::Ledger,
        Self::Portfolio,
        Self::VaultEquities,
        Self::VaultDetails,
        Self::TwapSliceFills,
        Self::TwapStates,
        Self::TwapHistory,
        Self::UserAbstraction,
        Self::BorrowLend,
        Self::DelegatorSummary,
        Self::Delegations,
        Self::DelegatorRewards,
        Self::SubAccounts,
        Self::UserRole,
        Self::UserFees,
        Self::PerpSnapshots,
        Self::FastContexts,
    ];

    pub const fn index(self) -> usize {
        self as usize
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Clearinghouse => "Perp State",
            Self::SpotState => "Spot State",
            Self::OpenOrders => "Open Orders",
            Self::HistoricalOrders => "Historical Orders",
            Self::Fills => "Fills",
            Self::Funding => "Funding",
            Self::Ledger => "Ledger",
            Self::Portfolio => "Portfolio",
            Self::VaultEquities => "Vaults",
            Self::VaultDetails => "Vault Details",
            Self::TwapSliceFills => "TWAP Slices",
            Self::TwapStates => "Active TWAPs",
            Self::TwapHistory => "TWAP History",
            Self::UserAbstraction => "Account Mode",
            Self::BorrowLend => "Borrow / Lend",
            Self::DelegatorSummary => "Staking Summary",
            Self::Delegations => "Delegations",
            Self::DelegatorRewards => "Staking Rewards",
            Self::SubAccounts => "Sub-accounts",
            Self::UserRole => "Account Role",
            Self::UserFees => "Fee Tier",
            Self::PerpSnapshots => "Funding Rates",
            Self::FastContexts => "Live Prices",
        }
    }

    pub const fn is_core_tier1(self) -> bool {
        matches!(self, Self::Clearinghouse | Self::SpotState)
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum EndpointStatus {
    #[default]
    Idle,
    Loading,
    Fresh {
        updated_at_ms: i64,
    },
    Failed {
        error: SmolStr,
        failed_at_ms: i64,
        retryable: bool,
    },
}

impl EndpointStatus {
    pub const fn is_failed(&self) -> bool {
        matches!(self, Self::Failed { .. })
    }

    pub const fn is_fresh(&self) -> bool {
        matches!(self, Self::Fresh { .. })
    }

    pub const fn updated_at_ms(&self) -> Option<i64> {
        match self {
            Self::Fresh { updated_at_ms } => Some(*updated_at_ms),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EndpointFaultMap {
    slots: [EndpointStatus; EndpointKind::COUNT],
}

impl Default for EndpointFaultMap {
    fn default() -> Self {
        Self {
            slots: std::array::from_fn(|_| EndpointStatus::Idle),
        }
    }
}

impl EndpointFaultMap {
    pub fn set_loading(&mut self, kind: EndpointKind) {
        self.slots[kind.index()] = EndpointStatus::Loading;
    }

    pub fn set_fresh(&mut self, kind: EndpointKind, updated_at_ms: i64) {
        self.slots[kind.index()] = EndpointStatus::Fresh { updated_at_ms };
    }

    pub fn set_failed(
        &mut self,
        kind: EndpointKind,
        error: impl Into<SmolStr>,
        failed_at_ms: i64,
        retryable: bool,
    ) {
        self.slots[kind.index()] = EndpointStatus::Failed {
            error: error.into(),
            failed_at_ms,
            retryable,
        };
    }

    pub fn status(&self, kind: EndpointKind) -> &EndpointStatus {
        &self.slots[kind.index()]
    }

    pub fn has_failures(&self) -> bool {
        self.slots.iter().any(EndpointStatus::is_failed)
    }

    pub fn has_core_failures(&self) -> bool {
        self.status(EndpointKind::Clearinghouse).is_failed()
            && self.status(EndpointKind::SpotState).is_failed()
    }

    pub fn failed_endpoints(&self) -> Vec<(EndpointKind, SmolStr)> {
        let mut out = Vec::new();
        for kind in EndpointKind::ALL {
            if let EndpointStatus::Failed { error, .. } = &self.slots[kind.index()] {
                out.push((kind, error.clone()));
            }
        }
        out
    }

    pub fn last_updated_ms(&self) -> Option<i64> {
        self.slots
            .iter()
            .filter_map(EndpointStatus::updated_at_ms)
            .max()
    }

    pub fn clear(&mut self) {
        self.slots.fill(EndpointStatus::Idle);
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum EffectiveStreamKind {
    PermanentWs,
    TemporaryFocusWs,
    RestFocused,
    #[default]
    RestBackground,
}

impl EffectiveStreamKind {
    pub const fn is_ws(self) -> bool {
        matches!(self, Self::PermanentWs | Self::TemporaryFocusWs)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum StreamHealth {
    #[default]
    Connected,
    Reconnecting,
    Degraded,
    Failed,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WalletStreamStatus {
    pub effective: EffectiveStreamKind,
    pub health: StreamHealth,
    pub slot_used: u8,
    pub slot_max: u8,
    pub last_updated_ms: Option<i64>,
    pub error_cause: Option<SmolStr>,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ActivityCategory {
    Fill,
    LiquidationOrFlip,
    Twap,
    Transfer,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ActivityEvent {
    pub seq: u64,
    pub key: RowKey,
    pub wallet: EvmAddress,
    pub timestamp: UnixMillis,
    pub category: ActivityCategory,
    pub coin: Option<SmolStr>,
    pub listing: Option<ListingKey>,
    pub direction: Option<HyperliquidFillDirection>,
    pub transfer_direction: Option<HyperliquidTransferDirection>,
    pub kind_label: SmolStr,
    pub side: Option<TradeSide>,
    pub price: Option<f64>,
    pub size: Option<f64>,
    pub notional_usd: f64,
    pub closed_pnl: Option<f64>,
    pub fee_usd: Option<f64>,
    pub hash: Option<EvmTxHash>,
    pub twap_id: Option<u64>,
    pub twap_status: Option<HyperliquidTwapStatusKind>,
    pub is_liquidation: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WalletComputedMetrics {
    pub total_equity: f64,
    pub perp_equity: f64,
    pub spot_equity: f64,
    pub vault_equity: f64,
    pub staked_equity: f64,
    pub withdrawable: f64,
    pub total_upnl: f64,
    pub perp_upnl: f64,
    pub spot_upnl: f64,
    pub gross_exposure: f64,
    pub long_exposure: f64,
    pub short_exposure: f64,
    pub net_exposure: f64,
    pub margin_used: f64,
    pub margin_usage_pct: f64,
    pub eff_leverage: f64,
    pub hourly_carry_usd: f64,
    pub carry_24h_usd: f64,
    pub min_liq_distance_pct: Option<f64>,
    pub borrow_supply_usd: f64,
    pub borrow_debt_usd: f64,
    pub ltv_pct: Option<f64>,
    pub position_count: usize,
    pub open_order_count: usize,
    pub active_twap_count: usize,
    pub is_unified_or_pm: bool,
}

#[derive(Clone, Debug)]
pub struct WalletAccountState {
    pub address: EvmAddress,
    pub perp_state: Option<HyperliquidPerpetualState>,
    pub spot_state: Option<HyperliquidSpotState>,
    pub abstraction: HyperliquidUserAbstraction,
    pub role: Option<HyperliquidUserRole>,
    pub fees: Option<HyperliquidUserFees>,
    pub borrow_lend: Option<HyperliquidBorrowLendUserState>,
    pub delegator_summary: Option<HyperliquidDelegatorSummary>,
    pub delegations: Vec<HyperliquidDelegation>,
    pub delegator_rewards: Vec<HyperliquidDelegatorReward>,
    pub sub_accounts: Vec<HyperliquidSubAccount>,
    pub vault_equities: Vec<HyperliquidVaultEquity>,
    pub vault_details: AHashMap<EvmAddress, Arc<HyperliquidVaultDetails>>,
    pub twap_states: Vec<HyperliquidTwapState>,
    pub twap_history: Vec<HyperliquidTwapHistoryEntry>,
    pub twap_slice_fills: Vec<HyperliquidTwapSliceFill>,
    pub open_orders: Vec<HyperliquidOpenOrder>,
    pub portfolio: Option<HyperliquidPortfolio>,
    pub faults: EndpointFaultMap,
    pub last_sync_ms: Option<i64>,
    pub sub_writeback_ts: i64,
    pub metrics: WalletComputedMetrics,
}

impl WalletAccountState {
    pub fn new(address: EvmAddress) -> Self {
        Self {
            address,
            perp_state: None,
            spot_state: None,
            abstraction: HyperliquidUserAbstraction::Default,
            role: None,
            fees: None,
            borrow_lend: None,
            delegator_summary: None,
            delegations: Vec::new(),
            delegator_rewards: Vec::new(),
            sub_accounts: Vec::new(),
            vault_equities: Vec::new(),
            vault_details: AHashMap::new(),
            twap_states: Vec::new(),
            twap_history: Vec::new(),
            twap_slice_fills: Vec::new(),
            open_orders: Vec::new(),
            portfolio: None,
            faults: EndpointFaultMap::default(),
            last_sync_ms: None,
            sub_writeback_ts: 0,
            metrics: WalletComputedMetrics::default(),
        }
    }

    pub fn from_sub_account(sub: &HyperliquidSubAccount) -> Self {
        let mut state = Self::new(sub.sub_account_user);
        state.perp_state = Some(sub.clearinghouse_state.clone());
        state.spot_state = Some(sub.spot_state.clone());
        state.role = Some(HyperliquidUserRole::SubAccount { master: sub.master });
        state
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScopeAggregateSnapshot {
    pub wallet_count: usize,
    pub total_equity: f64,
    pub perp_equity: f64,
    pub spot_equity: f64,
    pub vault_equity: f64,
    pub staked_equity: f64,
    pub withdrawable: f64,
    pub total_upnl: f64,
    pub perp_upnl: f64,
    pub spot_upnl: f64,
    pub gross_exposure: f64,
    pub long_exposure: f64,
    pub short_exposure: f64,
    pub net_exposure: f64,
    pub margin_used: f64,
    pub margin_usage_pct: f64,
    pub eff_leverage: f64,
    pub hourly_carry_usd: f64,
    pub carry_24h_usd: f64,
    pub min_liq_distance_pct: Option<f64>,
    pub position_count: usize,
    pub open_order_count: usize,
    pub active_twap_count: usize,
    pub period_pnl: Option<f64>,
    pub period_roi_pct: Option<f64>,
    pub period_volume: Option<f64>,
}

#[inline]
pub fn dec_to_f64(value: Decimal) -> f64 {
    value.to_f64().filter(|v| v.is_finite()).unwrap_or(0.0)
}

pub fn canonical_listing_key(listing: &ListingKey) -> SmolStr {
    format_smolstr!("{}|{}", listing.route.scope.as_str(), listing.symbol)
}

pub fn canonical_spot_token_key(asset: &str) -> SmolStr {
    format_smolstr!("token:{}", asset.to_ascii_uppercase())
}

pub fn extract_base_symbol(symbol: &str) -> &str {
    let without_dex = symbol
        .split_once(':')
        .filter(|(left, _)| !left.contains('/'))
        .map_or(symbol, |(_, right)| right);
    without_dex
        .split_once('/')
        .map_or(without_dex, |(base, _)| base)
}

pub fn extract_quote_symbol(symbol: &str) -> Option<&str> {
    let (_, rest) = symbol.split_once('/')?;
    Some(rest.split_once(':').map_or(rest, |(q, _)| q))
}

pub fn is_spot_listing(listing: &ListingKey) -> bool {
    listing.route.scope.as_str() == HYPERLIQUID_CORE_SPOT
}

pub fn display_coin_label(listing: &ListingKey, dex: Option<&str>) -> SmolStr {
    let base = extract_base_symbol(listing.symbol.as_str());
    match dex {
        Some(d) if !d.is_empty() => format_smolstr!("{d}:{base}"),
        _ => SmolStr::new(base),
    }
}

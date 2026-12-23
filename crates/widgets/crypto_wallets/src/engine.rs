use std::{
    cmp::Ordering,
    collections::{BTreeMap, VecDeque},
};

use ahash::{AHashMap, AHashSet};
use kytrix_model::domains::{
    WalletAssetKind, WalletChain, WalletSelection, WalletTransfer, WalletTxKind,
};
use smol_str::SmolStr;
use ui::math::clamp_f32;

use crate::{
    address::{WalletKey, format_short_address},
    config::{AssetKindMask, CryptoWalletsConfig, MinUsdFilter, SummaryWindow, TxKindMask},
    format::format_amount_display,
};

pub const MAX_TRANSFERS: usize = 2_000;
const PAYLOAD_SLAB_CAP: usize = 2_048;
pub const ADDRESS_NONE: u32 = u32::MAX;
const DUST_USD_THRESHOLD: f64 = 1.0;

const _: () = assert!(std::mem::size_of::<TransferMeta>() == 48);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AddressId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TokenId(pub u32);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum TransferDirection {
    Incoming = 0,
    Outgoing = 1,
    SelfTransfer = 2,
    #[default]
    Observed = 3,
}

impl TransferDirection {
    pub const fn from_bits(bits: u8) -> Self {
        match bits & 0b11 {
            0 => Self::Incoming,
            1 => Self::Outgoing,
            2 => Self::SelfTransfer,
            _ => Self::Observed,
        }
    }

    pub const fn bit(self) -> u8 {
        1 << (self as u8)
    }

    pub const fn badge_label(self) -> &'static str {
        match self {
            Self::Incoming => "IN",
            Self::Outgoing => "OUT",
            Self::SelfTransfer => "SELF",
            Self::Observed => "TX",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum TransferTier {
    #[default]
    Normal = 0,
    Large = 1,
    Whale = 2,
}

impl TransferTier {
    pub const fn from_bits(bits: u8) -> Self {
        match bits & 0b11 {
            1 => Self::Large,
            2 => Self::Whale,
            _ => Self::Normal,
        }
    }

    pub fn from_usd(usd_value: f64, large_usd: f64, whale_usd: f64) -> Self {
        if !(usd_value.is_finite() && usd_value >= 0.0) {
            return Self::Normal;
        }
        if whale_usd.is_finite() && usd_value >= whale_usd {
            Self::Whale
        } else if large_usd.is_finite() && usd_value >= large_usd {
            Self::Large
        } else {
            Self::Normal
        }
    }
}

#[derive(Clone, Debug)]
pub struct AddressEntry {
    pub id: AddressId,
    pub key: WalletKey,
    pub short_display: SmolStr,
    pub search_lower: Vec<u8>,
    pub alias: Option<SmolStr>,
    pub alias_lower: Vec<u8>,
    pub monitored: bool,
}

#[derive(Clone, Debug)]
struct AddressSlot {
    entry: AddressEntry,
    ref_count: u32,
    pinned: bool,
}

#[derive(Clone, Debug, Default)]
pub struct AddressTable {
    slots: Vec<Option<AddressSlot>>,
    free_slots: Vec<u32>,
    index: AHashMap<WalletKey, AddressId>,
    active_len: usize,
}

impl AddressTable {
    pub fn new() -> Self {
        Self {
            slots: Vec::with_capacity(128),
            free_slots: Vec::new(),
            index: AHashMap::with_capacity(128),
            active_len: 0,
        }
    }

    pub fn clear(&mut self) {
        self.slots.clear();
        self.free_slots.clear();
        self.index.clear();
        self.active_len = 0;
    }

    pub const fn active_len(&self) -> usize {
        self.active_len
    }

    pub fn slot_len(&self) -> usize {
        self.slots.len()
    }

    fn intern_internal(
        &mut self,
        chain: WalletChain,
        raw_address: &str,
        add_ref: bool,
    ) -> (AddressId, bool) {
        let trimmed = raw_address.trim();
        let canonical = match WalletKey::parse_for_chain(chain, trimmed) {
            Ok(key) => key,
            Err(_) => WalletKey::new(chain, SmolStr::new(trimmed)),
        };
        if let Some(&id) = self.index.get(&canonical) {
            if add_ref && let Some(Some(slot)) = self.slots.get_mut(id.0 as usize) {
                slot.ref_count = slot.ref_count.saturating_add(1);
            }
            return (id, false);
        }
        let raw_id = self.free_slots.pop().unwrap_or(self.slots.len() as u32);
        let id = AddressId(raw_id);
        let short_display = format_short_address(canonical.address.as_str());
        let search_lower = canonical.address.as_str().to_ascii_lowercase().into_bytes();
        self.index.insert(canonical.clone(), id);
        let slot_val = AddressSlot {
            entry: AddressEntry {
                id,
                key: canonical,
                short_display,
                search_lower,
                alias: None,
                alias_lower: Vec::new(),
                monitored: false,
            },
            ref_count: u32::from(add_ref),
            pinned: false,
        };
        if (raw_id as usize) < self.slots.len() {
            self.slots[raw_id as usize] = Some(slot_val);
        } else {
            self.slots.push(Some(slot_val));
        }
        self.active_len += 1;
        (id, true)
    }

    pub fn intern(&mut self, chain: WalletChain, raw_address: &str) -> AddressId {
        self.intern_internal(chain, raw_address, true).0
    }

    fn intern_with_flag(&mut self, chain: WalletChain, raw_address: &str) -> (AddressId, bool) {
        self.intern_internal(chain, raw_address, true)
    }

    pub fn release(&mut self, id: u32) -> bool {
        if id == ADDRESS_NONE {
            return false;
        }
        let Some(slot_opt) = self.slots.get_mut(id as usize) else {
            return false;
        };
        let should_free = if let Some(slot) = slot_opt.as_mut() {
            slot.ref_count = slot.ref_count.saturating_sub(1);
            slot.ref_count == 0
        } else {
            false
        };
        if should_free && let Some(removed) = slot_opt.take() {
            self.index.remove(&removed.entry.key);
            self.free_slots.push(id);
            self.active_len = self.active_len.saturating_sub(1);
            return true;
        }
        false
    }

    pub fn get(&self, id: u32) -> Option<&AddressEntry> {
        if id == ADDRESS_NONE {
            return None;
        }
        self.slots
            .get(id as usize)
            .and_then(|slot| slot.as_ref())
            .map(|slot| &slot.entry)
    }

    pub fn lookup(&self, key: &WalletKey) -> Option<AddressId> {
        self.index.get(key).copied()
    }

    pub fn sync_monitored_and_aliases(
        &mut self,
        eth_selections: &[WalletSelection],
        sol_selections: &[WalletSelection],
        aliases: &BTreeMap<WalletKey, SmolStr>,
    ) {
        let mut prev_pinned = Vec::new();
        for (idx, slot_opt) in self.slots.iter_mut().enumerate() {
            if let Some(slot) = slot_opt.as_mut() {
                slot.entry.monitored = false;
                slot.entry.alias = None;
                slot.entry.alias_lower.clear();
                if slot.pinned {
                    slot.pinned = false;
                    prev_pinned.push(idx as u32);
                }
            }
        }
        for sel in eth_selections {
            let (id, _) = self.intern_internal(WalletChain::Ethereum, sel.address.as_str(), false);
            if let Some(Some(slot)) = self.slots.get_mut(id.0 as usize) {
                slot.entry.monitored = true;
                if !slot.pinned {
                    slot.pinned = true;
                    slot.ref_count = slot.ref_count.saturating_add(1);
                }
            }
        }
        for sel in sol_selections {
            let (id, _) = self.intern_internal(WalletChain::Solana, sel.address.as_str(), false);
            if let Some(Some(slot)) = self.slots.get_mut(id.0 as usize) {
                slot.entry.monitored = true;
                if !slot.pinned {
                    slot.pinned = true;
                    slot.ref_count = slot.ref_count.saturating_add(1);
                }
            }
        }
        for (key, alias) in aliases {
            let (id, _) = self.intern_internal(key.chain, key.address.as_str(), false);
            if let Some(Some(slot)) = self.slots.get_mut(id.0 as usize) {
                slot.entry.alias = Some(alias.clone());
                slot.entry.alias_lower = alias.as_str().to_ascii_lowercase().into_bytes();
                if !slot.pinned {
                    slot.pinned = true;
                    slot.ref_count = slot.ref_count.saturating_add(1);
                }
            }
        }
        for id in prev_pinned {
            let _ = self.release(id);
        }
    }

    pub fn is_monitored(&self, id: u32) -> bool {
        self.get(id).is_some_and(|entry| entry.monitored)
    }

    pub fn display_name(&self, id: u32) -> SmolStr {
        match self.get(id) {
            Some(entry) => match &entry.alias {
                Some(alias) if !alias.is_empty() => alias.clone(),
                _ => entry.short_display.clone(),
            },
            None => SmolStr::new_static("--"),
        }
    }

    pub fn matches_ascii_lower(&self, id: u32, needle_lower: &[u8]) -> bool {
        let Some(entry) = self.get(id) else {
            return false;
        };
        contains_bytes(&entry.search_lower, needle_lower)
            || (!entry.alias_lower.is_empty() && contains_bytes(&entry.alias_lower, needle_lower))
    }

    pub fn active_entries(&self) -> impl Iterator<Item = &AddressEntry> {
        self.slots
            .iter()
            .filter_map(|slot| slot.as_ref().map(|s| &s.entry))
    }
}

#[derive(Clone, Debug)]
pub struct TokenEntry {
    pub id: TokenId,
    pub chain: WalletChain,
    pub symbol: SmolStr,
    pub address: Option<SmolStr>,
    pub symbol_lower: Vec<u8>,
    pub address_lower: Vec<u8>,
}

#[derive(Clone, Debug)]
struct TokenSlot {
    entry: TokenEntry,
    ref_count: u32,
}

#[derive(Clone, Debug, Default)]
pub struct TokenTable {
    slots: Vec<Option<TokenSlot>>,
    free_slots: Vec<u32>,
    index: AHashMap<(WalletChain, SmolStr, Option<SmolStr>), TokenId>,
    distinct_symbol_counts: BTreeMap<SmolStr, u32>,
    active_len: usize,
}

impl TokenTable {
    pub fn new() -> Self {
        Self {
            slots: Vec::with_capacity(64),
            free_slots: Vec::new(),
            index: AHashMap::with_capacity(64),
            distinct_symbol_counts: BTreeMap::new(),
            active_len: 0,
        }
    }

    pub fn clear(&mut self) {
        self.slots.clear();
        self.free_slots.clear();
        self.index.clear();
        self.distinct_symbol_counts.clear();
        self.active_len = 0;
    }

    pub const fn active_len(&self) -> usize {
        self.active_len
    }

    pub fn slot_len(&self) -> usize {
        self.slots.len()
    }

    pub fn distinct_symbol_count(&self) -> usize {
        self.distinct_symbol_counts.len()
    }

    fn intern_with_flag(
        &mut self,
        chain: WalletChain,
        symbol: SmolStr,
        address: Option<SmolStr>,
    ) -> (TokenId, bool) {
        let key = (chain, symbol.clone(), address.clone());
        if let Some(&id) = self.index.get(&key) {
            if let Some(Some(slot)) = self.slots.get_mut(id.0 as usize) {
                slot.ref_count = slot.ref_count.saturating_add(1);
            }
            return (id, false);
        }
        let raw_id = self.free_slots.pop().unwrap_or(self.slots.len() as u32);
        let id = TokenId(raw_id);
        let symbol_lower = symbol.as_str().to_ascii_lowercase().into_bytes();
        let address_lower = address
            .as_ref()
            .map(|a| a.as_str().to_ascii_lowercase().into_bytes())
            .unwrap_or_default();
        if !symbol.is_empty() {
            let count = self
                .distinct_symbol_counts
                .entry(symbol.clone())
                .or_insert(0);
            *count = count.saturating_add(1);
        }
        self.index.insert(key, id);
        let slot_val = TokenSlot {
            entry: TokenEntry {
                id,
                chain,
                symbol,
                address,
                symbol_lower,
                address_lower,
            },
            ref_count: 1,
        };
        if (raw_id as usize) < self.slots.len() {
            self.slots[raw_id as usize] = Some(slot_val);
        } else {
            self.slots.push(Some(slot_val));
        }
        self.active_len += 1;
        (id, true)
    }

    pub fn intern(
        &mut self,
        chain: WalletChain,
        symbol: SmolStr,
        address: Option<SmolStr>,
    ) -> TokenId {
        self.intern_with_flag(chain, symbol, address).0
    }

    pub fn release(&mut self, id: u32) -> bool {
        let Some(slot_opt) = self.slots.get_mut(id as usize) else {
            return false;
        };
        let should_free = if let Some(slot) = slot_opt.as_mut() {
            slot.ref_count = slot.ref_count.saturating_sub(1);
            slot.ref_count == 0
        } else {
            false
        };
        if should_free && let Some(removed) = slot_opt.take() {
            let key = (
                removed.entry.chain,
                removed.entry.symbol.clone(),
                removed.entry.address.clone(),
            );
            self.index.remove(&key);
            if !removed.entry.symbol.is_empty()
                && let Some(count) = self.distinct_symbol_counts.get_mut(&removed.entry.symbol)
            {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    self.distinct_symbol_counts.remove(&removed.entry.symbol);
                }
            }
            self.free_slots.push(id);
            self.active_len = self.active_len.saturating_sub(1);
            return true;
        }
        false
    }

    pub fn get(&self, id: u32) -> Option<&TokenEntry> {
        self.slots
            .get(id as usize)
            .and_then(|slot| slot.as_ref())
            .map(|slot| &slot.entry)
    }

    pub fn distinct_symbols(&self) -> Vec<SmolStr> {
        self.distinct_symbol_counts.keys().cloned().collect()
    }

    pub fn matches_ascii_lower(&self, id: u32, needle_lower: &[u8]) -> bool {
        let Some(entry) = self.get(id) else {
            return false;
        };
        contains_bytes(&entry.symbol_lower, needle_lower)
            || (!entry.address_lower.is_empty()
                && contains_bytes(&entry.address_lower, needle_lower))
    }

    pub fn active_entries(&self) -> impl Iterator<Item = &TokenEntry> {
        self.slots
            .iter()
            .filter_map(|slot| slot.as_ref().map(|s| &s.entry))
    }
}

#[derive(Clone, Debug)]
pub struct ColdTransferPayload {
    pub event_id: SmolStr,
    pub tx_hash: SmolStr,
    pub tx_hash_lower: Vec<u8>,
    pub amount_str: SmolStr,
    pub amount_display: SmolStr,
    pub token_decimals: Option<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TransferMeta {
    pub id: u64,
    pub timestamp_ms: i64,
    pub usd_value: f64,
    pub amount_f64: f64,
    pub from_addr: u32,
    pub to_addr: u32,
    pub token_id: u32,
    pub packed: u32,
}

impl TransferMeta {
    pub fn pack(
        chain: WalletChain,
        direction: TransferDirection,
        asset_kind: WalletAssetKind,
        tx_kind: WalletTxKind,
        usd_bucket: u8,
        tier: TransferTier,
        is_dust: bool,
        payload_slot: u16,
    ) -> u32 {
        let chain_bit = match chain {
            WalletChain::Ethereum => 0u32,
            WalletChain::Solana => 1u32,
        };
        let dir_bits = (direction as u32 & 0b11) << 1;
        let asset_bits = (asset_kind as u32 & 0b111) << 3;
        let tx_bits = (tx_kind as u32 & 0b111) << 6;
        let bucket_bits = (u32::from(usd_bucket) & 0b111) << 9;
        let tier_bits = (tier as u32 & 0b11) << 12;
        let dust_bit = u32::from(is_dust) << 14;
        let slot_bits = (u32::from(payload_slot) & 0x0FFF) << 16;
        chain_bit | dir_bits | asset_bits | tx_bits | bucket_bits | tier_bits | dust_bit | slot_bits
    }

    pub const fn chain(self) -> WalletChain {
        if (self.packed & 1) == 0 {
            WalletChain::Ethereum
        } else {
            WalletChain::Solana
        }
    }

    pub const fn chain_bit(self) -> u8 {
        if (self.packed & 1) == 0 { 0b01 } else { 0b10 }
    }

    pub const fn direction(self) -> TransferDirection {
        TransferDirection::from_bits(((self.packed >> 1) & 0b11) as u8)
    }

    pub const fn asset_kind(self) -> WalletAssetKind {
        match (self.packed >> 3) & 0b111 {
            0 => WalletAssetKind::Native,
            1 => WalletAssetKind::Erc20,
            2 => WalletAssetKind::Spl,
            3 => WalletAssetKind::Internal,
            _ => WalletAssetKind::Unknown,
        }
    }

    pub const fn tx_kind(self) -> WalletTxKind {
        match (self.packed >> 6) & 0b111 {
            0 => WalletTxKind::Transfer,
            1 => WalletTxKind::Swap,
            2 => WalletTxKind::Mint,
            3 => WalletTxKind::Burn,
            4 => WalletTxKind::Contract,
            _ => WalletTxKind::Unknown,
        }
    }

    pub const fn usd_bucket(self) -> u8 {
        ((self.packed >> 9) & 0b111) as u8
    }

    pub const fn tier(self) -> TransferTier {
        TransferTier::from_bits(((self.packed >> 12) & 0b11) as u8)
    }

    pub const fn is_dust(self) -> bool {
        ((self.packed >> 14) & 1) != 0
    }

    pub const fn payload_slot(self) -> usize {
        ((self.packed >> 16) & 0x0FFF) as usize
    }

    pub const fn has_usd(self) -> bool {
        self.usd_value.is_finite()
    }

    pub fn usd_option(self) -> Option<f64> {
        self.usd_value.is_finite().then_some(self.usd_value)
    }

    pub fn with_direction_and_tier(self, direction: TransferDirection, tier: TransferTier) -> Self {
        let mask = !((0b11u32 << 1) | (0b11u32 << 12));
        let next_packed =
            (self.packed & mask) | ((direction as u32 & 0b11) << 1) | ((tier as u32 & 0b11) << 12);
        Self {
            packed: next_packed,
            ..self
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CompiledFilter {
    pub chain_mask: u8,
    pub direction_mask: u8,
    pub asset_kind_mask: u8,
    pub tx_kind_mask: u8,
    pub min_usd_bucket: u8,
    pub hide_dust_spam: bool,
    pub selected_wallet_keys: Vec<WalletKey>,
    pub quick_address_key: Option<WalletKey>,
    pub wallet_ids: Vec<u32>,
    pub token_symbol_lower: Vec<u8>,
    pub search_lower: Vec<u8>,
    pub token_exact_hits: Vec<u8>,
    pub addr_search_hits: Vec<u8>,
    pub token_search_hits: Vec<u8>,
}

impl CompiledFilter {
    fn resolve_wallet_ids(
        selected_wallet_keys: &[WalletKey],
        quick_address_key: Option<&WalletKey>,
        addresses: &AddressTable,
    ) -> Vec<u32> {
        let mut wallet_ids = Vec::with_capacity(selected_wallet_keys.len() + 1);
        for key in selected_wallet_keys {
            if let Some(id) = addresses.lookup(key) {
                wallet_ids.push(id.0);
            } else {
                wallet_ids.push(u32::MAX - 1);
            }
        }
        if let Some(quick) = quick_address_key {
            if let Some(id) = addresses.lookup(quick) {
                if !wallet_ids.contains(&id.0) {
                    wallet_ids.push(id.0);
                }
            } else {
                wallet_ids.push(u32::MAX - 1);
            }
        }
        wallet_ids.sort_unstable();
        wallet_ids.dedup();
        wallet_ids
    }

    pub fn compile(
        config: &CryptoWalletsConfig,
        quick_address: Option<&WalletKey>,
        search_query: &str,
        addresses: &AddressTable,
        tokens: &TokenTable,
    ) -> Self {
        let selected_wallet_keys = config.selected_wallets.clone();
        let quick_address_key = quick_address.cloned();
        let wallet_ids =
            Self::resolve_wallet_ids(&selected_wallet_keys, quick_address_key.as_ref(), addresses);

        let token_symbol_lower = config
            .selected_token
            .as_ref()
            .map(|s| s.as_str().trim().to_ascii_lowercase().into_bytes())
            .filter(|v| !v.is_empty())
            .unwrap_or_default();

        let search_lower = search_query.trim().to_ascii_lowercase().into_bytes();

        let token_exact_hits = if token_symbol_lower.is_empty() {
            Vec::new()
        } else {
            (0..tokens.slot_len())
                .map(|idx| {
                    tokens
                        .get(idx as u32)
                        .map_or(0, |t| u8::from(t.symbol_lower == token_symbol_lower))
                })
                .collect()
        };

        let addr_search_hits = if search_lower.is_empty() {
            Vec::new()
        } else {
            (0..addresses.slot_len())
                .map(|idx| {
                    addresses.get(idx as u32).map_or(0, |a| {
                        u8::from(
                            contains_bytes(&a.search_lower, &search_lower)
                                || (!a.alias_lower.is_empty()
                                    && contains_bytes(&a.alias_lower, &search_lower)),
                        )
                    })
                })
                .collect()
        };

        let token_search_hits = if search_lower.is_empty() {
            Vec::new()
        } else {
            (0..tokens.slot_len())
                .map(|idx| {
                    tokens.get(idx as u32).map_or(0, |t| {
                        u8::from(
                            contains_bytes(&t.symbol_lower, &search_lower)
                                || (!t.address_lower.is_empty()
                                    && contains_bytes(&t.address_lower, &search_lower)),
                        )
                    })
                })
                .collect()
        };

        Self {
            chain_mask: config.chain_filter.mask(),
            direction_mask: config.direction_filter.mask(),
            asset_kind_mask: config.asset_kind_mask.0 & AssetKindMask::ALL.0,
            tx_kind_mask: config.tx_kind_mask.0 & TxKindMask::ALL.0,
            min_usd_bucket: config.min_usd.bucket_index(),
            hide_dust_spam: config.hide_dust_spam,
            selected_wallet_keys,
            quick_address_key,
            wallet_ids,
            token_symbol_lower,
            search_lower,
            token_exact_hits,
            addr_search_hits,
            token_search_hits,
        }
    }

    pub fn reset_table_caches(&mut self) {
        self.token_exact_hits.clear();
        self.addr_search_hits.clear();
        self.token_search_hits.clear();
        self.wallet_ids =
            if self.selected_wallet_keys.is_empty() && self.quick_address_key.is_none() {
                Vec::new()
            } else {
                vec![u32::MAX - 1]
            };
    }

    pub fn on_address_released(&mut self, id: u32) {
        if let Some(hit) = self.addr_search_hits.get_mut(id as usize) {
            *hit = 0;
        }
        if let Ok(pos) = self.wallet_ids.binary_search(&id) {
            self.wallet_ids.remove(pos);
            if self.wallet_ids.last() != Some(&(u32::MAX - 1)) {
                self.wallet_ids.push(u32::MAX - 1);
            }
        }
    }

    pub fn on_token_released(&mut self, id: u32) {
        if let Some(hit) = self.token_exact_hits.get_mut(id as usize) {
            *hit = 0;
        }
        if let Some(hit) = self.token_search_hits.get_mut(id as usize) {
            *hit = 0;
        }
    }

    pub fn on_address_inserted(&mut self, id: u32, addresses: &AddressTable) {
        if self.wallet_ids.last() == Some(&(u32::MAX - 1))
            && let Some(entry) = addresses.get(id)
            && (self.quick_address_key.as_ref() == Some(&entry.key)
                || self.selected_wallet_keys.contains(&entry.key))
        {
            self.wallet_ids = Self::resolve_wallet_ids(
                &self.selected_wallet_keys,
                self.quick_address_key.as_ref(),
                addresses,
            );
        }
        if !self.search_lower.is_empty() {
            let idx = id as usize;
            if self.addr_search_hits.len() <= idx {
                self.addr_search_hits.resize(idx + 1, 0);
            }
            self.addr_search_hits[idx] =
                u8::from(addresses.matches_ascii_lower(id, &self.search_lower));
        }
    }

    pub fn on_token_inserted(&mut self, id: u32, tokens: &TokenTable) {
        let idx = id as usize;
        if !self.token_symbol_lower.is_empty() {
            if self.token_exact_hits.len() <= idx {
                self.token_exact_hits.resize(idx + 1, 0);
            }
            self.token_exact_hits[idx] = u8::from(
                tokens
                    .get(id)
                    .is_some_and(|t| t.symbol_lower == self.token_symbol_lower),
            );
        }
        if !self.search_lower.is_empty() {
            if self.token_search_hits.len() <= idx {
                self.token_search_hits.resize(idx + 1, 0);
            }
            self.token_search_hits[idx] =
                u8::from(tokens.matches_ascii_lower(id, &self.search_lower));
        }
    }

    pub fn sync_new_interned(&mut self, addresses: &AddressTable, tokens: &TokenTable) {
        if self.wallet_ids.last() == Some(&(u32::MAX - 1)) {
            self.wallet_ids = Self::resolve_wallet_ids(
                &self.selected_wallet_keys,
                self.quick_address_key.as_ref(),
                addresses,
            );
        }
        if !self.token_symbol_lower.is_empty() {
            let start = self.token_exact_hits.len();
            if start < tokens.slot_len() {
                for idx in start..tokens.slot_len() {
                    self.token_exact_hits.push(
                        tokens
                            .get(idx as u32)
                            .map_or(0, |t| u8::from(t.symbol_lower == self.token_symbol_lower)),
                    );
                }
            }
        }
        if !self.search_lower.is_empty() {
            let a_start = self.addr_search_hits.len();
            if a_start < addresses.slot_len() {
                for idx in a_start..addresses.slot_len() {
                    self.addr_search_hits.push(u8::from(
                        addresses.matches_ascii_lower(idx as u32, &self.search_lower),
                    ));
                }
            }
            let t_start = self.token_search_hits.len();
            if t_start < tokens.slot_len() {
                for idx in t_start..tokens.slot_len() {
                    self.token_search_hits.push(u8::from(
                        tokens.matches_ascii_lower(idx as u32, &self.search_lower),
                    ));
                }
            }
        }
    }

    #[inline]
    pub fn matches_meta_fast(&self, meta: &TransferMeta) -> bool {
        if (self.chain_mask & meta.chain_bit()) == 0 {
            return false;
        }
        if (self.direction_mask & meta.direction().bit()) == 0 {
            return false;
        }
        let asset_bit = 1u8 << (meta.asset_kind() as u8);
        if (self.asset_kind_mask & asset_bit) == 0 {
            return false;
        }
        let tx_bit = 1u8 << (meta.tx_kind() as u8);
        if (self.tx_kind_mask & tx_bit) == 0 {
            return false;
        }
        if meta.usd_bucket() < self.min_usd_bucket {
            return false;
        }
        if self.hide_dust_spam && meta.is_dust() {
            return false;
        }
        if !self.wallet_ids.is_empty()
            && self.wallet_ids.binary_search(&meta.from_addr).is_err()
            && self.wallet_ids.binary_search(&meta.to_addr).is_err()
        {
            return false;
        }
        true
    }

    #[inline]
    pub fn matches(
        &self,
        meta: &TransferMeta,
        addresses: &AddressTable,
        tokens: &TokenTable,
        payloads: &[Option<ColdTransferPayload>],
    ) -> bool {
        if !self.matches_meta_fast(meta) {
            return false;
        }
        if !self.token_symbol_lower.is_empty() {
            let hit = self
                .token_exact_hits
                .get(meta.token_id as usize)
                .copied()
                .unwrap_or_else(|| {
                    u8::from(
                        tokens
                            .get(meta.token_id)
                            .is_some_and(|t| t.symbol_lower == self.token_symbol_lower),
                    )
                });
            if hit == 0 {
                return false;
            }
        }
        if !self.search_lower.is_empty() {
            let hit_from = meta.from_addr != ADDRESS_NONE
                && self
                    .addr_search_hits
                    .get(meta.from_addr as usize)
                    .copied()
                    .unwrap_or_else(|| {
                        u8::from(addresses.matches_ascii_lower(meta.from_addr, &self.search_lower))
                    })
                    != 0;
            if hit_from {
                return true;
            }
            let hit_to = meta.to_addr != ADDRESS_NONE
                && self
                    .addr_search_hits
                    .get(meta.to_addr as usize)
                    .copied()
                    .unwrap_or_else(|| {
                        u8::from(addresses.matches_ascii_lower(meta.to_addr, &self.search_lower))
                    })
                    != 0;
            if hit_to {
                return true;
            }
            let hit_tok = self
                .token_search_hits
                .get(meta.token_id as usize)
                .copied()
                .unwrap_or_else(|| {
                    u8::from(tokens.matches_ascii_lower(meta.token_id, &self.search_lower))
                })
                != 0;
            if hit_tok {
                return true;
            }
            let hit_tx = payloads
                .get(meta.payload_slot())
                .and_then(|opt| opt.as_ref())
                .is_some_and(|p| contains_bytes(&p.tx_hash_lower, &self.search_lower));
            if !hit_tx {
                return false;
            }
        }
        true
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WindowSummary {
    pub in_usd: f64,
    pub out_usd: f64,
    pub net_usd: f64,
    pub tx_count: u32,
    pub whale_count: u32,
    pub ratio_up: f32,
}

impl WindowSummary {
    pub fn from_totals(in_usd: f64, out_usd: f64, tx_count: u32, whale_count: u32) -> Self {
        let i = if in_usd.is_finite() && in_usd > 0.0 {
            in_usd
        } else {
            0.0
        };
        let o = if out_usd.is_finite() && out_usd > 0.0 {
            out_usd
        } else {
            0.0
        };
        let total = i + o;
        let ratio_up = if total <= 0.0 {
            0.5
        } else {
            clamp_f32((i / total) as f32, 0.0, 1.0)
        };
        Self {
            in_usd: i,
            out_usd: o,
            net_usd: i - o,
            tx_count,
            whale_count,
            ratio_up,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct WindowAccum {
    in_usd: f64,
    out_usd: f64,
    tx_count: u32,
    whale_count: u32,
}

impl WindowAccum {
    fn clear(&mut self) {
        self.in_usd = 0.0;
        self.out_usd = 0.0;
        self.tx_count = 0;
        self.whale_count = 0;
    }

    fn add(&mut self, meta: &TransferMeta) {
        self.tx_count = self.tx_count.saturating_add(1);
        if meta.tier() == TransferTier::Whale {
            self.whale_count = self.whale_count.saturating_add(1);
        }
        if meta.usd_value.is_finite() && meta.usd_value > 0.0 {
            match meta.direction() {
                TransferDirection::Incoming => self.in_usd += meta.usd_value,
                TransferDirection::Outgoing => self.out_usd += meta.usd_value,
                TransferDirection::SelfTransfer | TransferDirection::Observed => {}
            }
        }
    }

    fn sub(&mut self, meta: &TransferMeta) {
        self.tx_count = self.tx_count.saturating_sub(1);
        if meta.tier() == TransferTier::Whale {
            self.whale_count = self.whale_count.saturating_sub(1);
        }
        if meta.usd_value.is_finite() && meta.usd_value > 0.0 {
            match meta.direction() {
                TransferDirection::Incoming => {
                    self.in_usd = (self.in_usd - meta.usd_value).max(0.0);
                }
                TransferDirection::Outgoing => {
                    self.out_usd = (self.out_usd - meta.usd_value).max(0.0);
                }
                TransferDirection::SelfTransfer | TransferDirection::Observed => {}
            }
        }
    }

    fn summary(self) -> WindowSummary {
        WindowSummary::from_totals(self.in_usd, self.out_usd, self.tx_count, self.whale_count)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StreamScrollState {
    pub offset: usize,
    pub missed_live_count: usize,
}

impl StreamScrollState {
    pub fn clamp_to(&mut self, total_rows: usize, visible_cap: usize) {
        let max_off = total_rows.saturating_sub(visible_cap.max(1));
        if self.offset > max_off {
            self.offset = max_off;
        }
        if self.offset == 0 {
            self.missed_live_count = 0;
        }
    }

    pub fn scroll_by_rows(&mut self, delta_rows: isize, total_rows: usize, visible_cap: usize) {
        let max_off = total_rows.saturating_sub(visible_cap.max(1));
        let next = if delta_rows < 0 {
            self.offset.saturating_sub(delta_rows.unsigned_abs())
        } else {
            self.offset.saturating_add(delta_rows as usize)
        };
        self.offset = next.min(max_off);
        if self.offset == 0 {
            self.missed_live_count = 0;
        }
    }

    pub fn set_offset(&mut self, next_offset: usize, total_rows: usize, visible_cap: usize) {
        let max_off = total_rows.saturating_sub(visible_cap.max(1));
        self.offset = next_offset.min(max_off);
        if self.offset == 0 {
            self.missed_live_count = 0;
        }
    }

    pub fn on_new_matched_at_top(&mut self, inserted: usize) {
        if self.offset > 0 && inserted > 0 {
            self.offset = self.offset.saturating_add(inserted);
            self.missed_live_count = self.missed_live_count.saturating_add(inserted);
        }
    }

    pub fn on_new_matched(&mut self, inserted_filtered_pos: Option<usize>) {
        if self.offset > 0
            && let Some(pos) = inserted_filtered_pos
        {
            if pos <= self.offset {
                self.offset = self.offset.saturating_add(1);
            }
            self.missed_live_count = self.missed_live_count.saturating_add(1);
        }
    }

    pub fn jump_to_latest(&mut self) {
        self.offset = 0;
        self.missed_live_count = 0;
    }
}

#[derive(Clone, Debug)]
pub struct CryptoWalletsWarm {
    pub account_id: SmolStr,
    pub eth_selections: Option<Vec<WalletSelection>>,
    pub sol_selections: Option<Vec<WalletSelection>>,
    pub eth_limit: Option<u32>,
    pub sol_limit: Option<u32>,
    pub transfers: Vec<WalletTransfer>,
    pub scroll_offset: usize,
    pub has_warm: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct IngestOutcome {
    pub inserted: bool,
    pub matched_filter: bool,
    pub inserted_at_top: bool,
    pub inserted_filtered_pos: Option<usize>,
    pub meta: Option<TransferMeta>,
}

pub struct WalletEngine {
    next_id: u64,
    addresses: AddressTable,
    tokens: TokenTable,
    payloads: Vec<Option<ColdTransferPayload>>,
    free_slots: Vec<u16>,
    seen_events: AHashSet<(WalletChain, SmolStr)>,
    transfers: VecDeque<TransferMeta>,
    raw_transfers: VecDeque<WalletTransfer>,
    filtered: Vec<usize>,
    compiled_filter: CompiledFilter,
    windows: [WindowAccum; 4],
    window_tail_idx: [usize; 4],
    latest_clock_ms: Option<i64>,
    scale_max_usd: f64,
    large_usd: f64,
    whale_usd: f64,
    projection_rebuilds: u64,
}

impl Default for WalletEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl WalletEngine {
    pub fn new() -> Self {
        let mut free_slots = Vec::with_capacity(PAYLOAD_SLAB_CAP);
        for slot in (0..PAYLOAD_SLAB_CAP).rev() {
            free_slots.push(slot as u16);
        }
        Self {
            next_id: 1,
            addresses: AddressTable::new(),
            tokens: TokenTable::new(),
            payloads: vec![None; PAYLOAD_SLAB_CAP],
            free_slots,
            seen_events: AHashSet::with_capacity(MAX_TRANSFERS),
            transfers: VecDeque::with_capacity(MAX_TRANSFERS),
            raw_transfers: VecDeque::with_capacity(MAX_TRANSFERS),
            filtered: Vec::with_capacity(MAX_TRANSFERS),
            compiled_filter: CompiledFilter::compile(
                &CryptoWalletsConfig::default(),
                None,
                "",
                &AddressTable::new(),
                &TokenTable::new(),
            ),
            windows: [WindowAccum::default(); 4],
            window_tail_idx: [0; 4],
            latest_clock_ms: None,
            scale_max_usd: 1.0,
            large_usd: crate::config::DEFAULT_LARGE_USD,
            whale_usd: crate::config::DEFAULT_WHALE_USD,
            projection_rebuilds: 0,
        }
    }

    pub fn clear(&mut self) {
        self.addresses.clear();
        self.tokens.clear();
        self.compiled_filter.reset_table_caches();
        self.payloads.fill(None);
        self.free_slots.clear();
        for slot in (0..PAYLOAD_SLAB_CAP).rev() {
            self.free_slots.push(slot as u16);
        }
        self.seen_events.clear();
        self.transfers.clear();
        self.raw_transfers.clear();
        self.filtered.clear();
        for w in &mut self.windows {
            w.clear();
        }
        self.window_tail_idx = [0; 4];
        self.latest_clock_ms = None;
        self.scale_max_usd = 1.0;
    }

    pub fn total_len(&self) -> usize {
        self.transfers.len()
    }

    pub const fn latest_clock_ms(&self) -> Option<i64> {
        self.latest_clock_ms
    }

    pub const fn filtered_len(&self) -> usize {
        self.filtered.len()
    }

    pub fn is_empty(&self) -> bool {
        self.transfers.is_empty()
    }

    pub const fn projection_rebuild_count(&self) -> u64 {
        self.projection_rebuilds
    }

    pub const fn scale_max_usd(&self) -> f64 {
        self.scale_max_usd
    }

    pub fn addresses(&self) -> &AddressTable {
        &self.addresses
    }

    pub fn tokens(&self) -> &TokenTable {
        &self.tokens
    }

    pub fn filtered_meta(&self, filtered_idx: usize) -> Option<&TransferMeta> {
        let raw_idx = *self.filtered.get(filtered_idx)?;
        self.transfers.get(raw_idx)
    }

    pub fn payload(&self, meta: &TransferMeta) -> Option<&ColdTransferPayload> {
        self.payloads
            .get(meta.payload_slot())
            .and_then(|opt| opt.as_ref())
    }

    pub fn raw_transfers_snapshot(&self) -> Vec<WalletTransfer> {
        self.raw_transfers.iter().cloned().collect()
    }

    pub fn window_summary(&self, window: SummaryWindow) -> WindowSummary {
        self.windows[window_index(window)].summary()
    }

    pub fn sync_monitored_and_config(
        &mut self,
        eth_selections: &[WalletSelection],
        sol_selections: &[WalletSelection],
        config: &CryptoWalletsConfig,
        quick_address: Option<&WalletKey>,
        search_query: &str,
        now_ms: Option<i64>,
    ) {
        self.large_usd = config.large_usd;
        self.whale_usd = config.whale_usd;
        self.addresses
            .sync_monitored_and_aliases(eth_selections, sol_selections, &config.aliases);

        for meta in &mut self.transfers {
            let from_monitored = self.addresses.is_monitored(meta.from_addr);
            let to_monitored = self.addresses.is_monitored(meta.to_addr);
            let dir = resolve_direction(from_monitored, to_monitored);
            let tier = TransferTier::from_usd(meta.usd_value, self.large_usd, self.whale_usd);
            *meta = meta.with_direction_and_tier(dir, tier);
        }

        if let Some(now) = now_ms {
            self.latest_clock_ms = Some(self.latest_clock_ms.map_or(now, |prev| prev.max(now)));
        }
        self.compiled_filter = CompiledFilter::compile(
            config,
            quick_address,
            search_query,
            &self.addresses,
            &self.tokens,
        );
        self.rebuild_projection();
    }

    pub fn apply_filter(
        &mut self,
        config: &CryptoWalletsConfig,
        quick_address: Option<&WalletKey>,
        search_query: &str,
    ) {
        self.compiled_filter = CompiledFilter::compile(
            config,
            quick_address,
            search_query,
            &self.addresses,
            &self.tokens,
        );
        self.rebuild_projection();
    }

    pub fn push_transfer(&mut self, transfer: WalletTransfer) -> IngestOutcome {
        let dedup_key = (transfer.chain, transfer.event_id.clone());
        if self.seen_events.contains(&dedup_key) {
            return IngestOutcome::default();
        }

        let ts_ms = transfer.timestamp_ms.as_i64();
        let mut evicted_meta = None;
        if self.transfers.len() == MAX_TRANSFERS {
            let oldest_ts = self.transfers.back().map_or(i64::MIN, |m| m.timestamp_ms);
            if ts_ms < oldest_ts {
                return IngestOutcome::default();
            }
            if let Some(evicted) = self.transfers.pop_back() {
                evicted_meta = Some(evicted);
                let _ = self.raw_transfers.pop_back();
                let slot = evicted.payload_slot();
                if let Some(payload) = self.payloads[slot].take() {
                    self.seen_events
                        .remove(&(evicted.chain(), payload.event_id));
                }
                self.free_slots.push(slot as u16);
                if self.addresses.release(evicted.from_addr) {
                    self.compiled_filter.on_address_released(evicted.from_addr);
                }
                if self.addresses.release(evicted.to_addr) {
                    self.compiled_filter.on_address_released(evicted.to_addr);
                }
                if self.tokens.release(evicted.token_id) {
                    self.compiled_filter.on_token_released(evicted.token_id);
                }
            }
        }

        let slot = self.free_slots.pop().expect("slab slot available");
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);

        let (from_addr, from_new) =
            transfer
                .from_address
                .as_deref()
                .map_or((ADDRESS_NONE, false), |addr| {
                    let (addr_id, inserted) = self.addresses.intern_with_flag(transfer.chain, addr);
                    (addr_id.0, inserted)
                });
        let (to_addr, to_new) =
            transfer
                .to_address
                .as_deref()
                .map_or((ADDRESS_NONE, false), |addr| {
                    let (addr_id, inserted) = self.addresses.intern_with_flag(transfer.chain, addr);
                    (addr_id.0, inserted)
                });
        let (token_id_val, token_new) = self.tokens.intern_with_flag(
            transfer.chain,
            transfer.token_symbol.clone(),
            transfer.token_address.clone(),
        );
        let token_id = token_id_val.0;

        if from_new {
            self.compiled_filter
                .on_address_inserted(from_addr, &self.addresses);
        }
        if to_new {
            self.compiled_filter
                .on_address_inserted(to_addr, &self.addresses);
        }
        if token_new {
            self.compiled_filter
                .on_token_inserted(token_id, &self.tokens);
        }

        let amount_f64 = parse_amount_f64(transfer.amount.as_str());
        let usd_value = match transfer.usd_value {
            Some(v) if v.is_finite() && v >= 0.0 => v,
            _ => f64::NAN,
        };
        let is_dust = is_dust_transfer(amount_f64, usd_value);
        let usd_bucket = MinUsdFilter::bucket_for_usd(usd_value);
        let tier = TransferTier::from_usd(usd_value, self.large_usd, self.whale_usd);
        let direction = resolve_direction(
            self.addresses.is_monitored(from_addr),
            self.addresses.is_monitored(to_addr),
        );
        let packed = TransferMeta::pack(
            transfer.chain,
            direction,
            transfer.asset_kind,
            transfer.tx_kind,
            usd_bucket,
            tier,
            is_dust,
            slot,
        );

        let meta = TransferMeta {
            id,
            timestamp_ms: ts_ms,
            usd_value,
            amount_f64,
            from_addr,
            to_addr,
            token_id,
            packed,
        };

        let tx_hash_lower = transfer.tx_hash.as_str().to_ascii_lowercase().into_bytes();
        let amount_display = format_amount_display(transfer.amount.as_str(), amount_f64);
        self.payloads[slot as usize] = Some(ColdTransferPayload {
            event_id: transfer.event_id.clone(),
            tx_hash: transfer.tx_hash.clone(),
            tx_hash_lower,
            amount_str: transfer.amount.clone(),
            amount_display,
            token_decimals: transfer.token_decimals,
        });
        self.seen_events.insert(dedup_key);

        let is_front_monotonic = self
            .transfers
            .front()
            .is_none_or(|front| compare_meta_desc(&meta, front) != Ordering::Greater);

        let matched =
            self.compiled_filter
                .matches(&meta, &self.addresses, &self.tokens, &self.payloads);

        if is_front_monotonic {
            let evicted_old = evicted_meta.is_some();
            self.transfers.push_front(meta);
            self.raw_transfers.push_front(transfer);
            let prev_clock = self.latest_clock_ms;
            let next_clock = prev_clock.map_or(ts_ms, |p| p.max(ts_ms));
            self.latest_clock_ms = Some(next_clock);

            for idx in &mut self.filtered {
                *idx += 1;
            }
            if evicted_old
                && self
                    .filtered
                    .last()
                    .is_some_and(|&idx| idx >= self.transfers.len())
            {
                let old_filtered_idx = self.filtered.len() - 1;
                self.filtered.pop();
                if let Some(ev) = evicted_meta {
                    for w_idx in 0..4 {
                        if self.window_tail_idx[w_idx] > old_filtered_idx {
                            self.windows[w_idx].sub(&ev);
                            self.window_tail_idx[w_idx] = old_filtered_idx;
                        }
                    }
                }
            }
            if matched {
                self.filtered.insert(0, 0);
                let cutoffs = window_cutoffs(next_clock);
                for (w_idx, &cutoff) in cutoffs.iter().enumerate() {
                    if meta.timestamp_ms >= cutoff {
                        self.windows[w_idx].add(&meta);
                        self.window_tail_idx[w_idx] =
                            (self.window_tail_idx[w_idx] + 1).min(self.filtered.len());
                    }
                }
            }
            if prev_clock != Some(next_clock) {
                self.evict_windows_for_clock(next_clock);
            }
            if matched && usd_value.is_finite() && usd_value > self.scale_max_usd {
                self.scale_max_usd = usd_value;
            }
            if evicted_old {
                self.recompute_scale_max();
            }
            IngestOutcome {
                inserted: true,
                matched_filter: matched,
                inserted_at_top: true,
                inserted_filtered_pos: matched.then_some(0),
                meta: Some(meta),
            }
        } else {
            let pos = self
                .transfers
                .iter()
                .position(|cur| compare_meta_desc(&meta, cur) == Ordering::Less)
                .unwrap_or(self.transfers.len());
            self.transfers.insert(pos, meta);
            self.raw_transfers.insert(pos, transfer);
            let next_clock = self.latest_clock_ms.map_or(ts_ms, |p| p.max(ts_ms));
            self.latest_clock_ms = Some(next_clock);
            self.rebuild_projection();
            let inserted_filtered_pos = if matched {
                self.filtered.binary_search(&pos).ok()
            } else {
                None
            };
            IngestOutcome {
                inserted: true,
                matched_filter: matched,
                inserted_at_top: pos == 0,
                inserted_filtered_pos,
                meta: Some(meta),
            }
        }
    }

    pub fn advance_clock(&mut self, now_ms: i64, active_window: SummaryWindow) -> bool {
        if let Some(prev) = self.latest_clock_ms
            && now_ms <= prev
        {
            return false;
        }
        self.latest_clock_ms = Some(now_ms);
        let before = self.window_summary(active_window);
        self.evict_windows_for_clock(now_ms);
        let after = self.window_summary(active_window);
        before.tx_count != after.tx_count
            || before.whale_count != after.whale_count
            || (before.in_usd - after.in_usd).abs() > 1e-6
            || (before.out_usd - after.out_usd).abs() > 1e-6
    }

    pub fn rebuild_projection(&mut self) {
        self.projection_rebuilds = self.projection_rebuilds.wrapping_add(1);
        self.filtered.clear();
        for w in &mut self.windows {
            w.clear();
        }
        self.scale_max_usd = 1.0;

        let now_ms = self.latest_clock_ms.unwrap_or(0);
        let cutoffs = window_cutoffs(now_ms);
        self.window_tail_idx = [0; 4];

        for (raw_idx, meta) in self.transfers.iter().enumerate() {
            if self
                .compiled_filter
                .matches(meta, &self.addresses, &self.tokens, &self.payloads)
            {
                let f_idx = self.filtered.len();
                self.filtered.push(raw_idx);
                if meta.usd_value.is_finite() && meta.usd_value > self.scale_max_usd {
                    self.scale_max_usd = meta.usd_value;
                }
                for (w_idx, &cutoff) in cutoffs.iter().enumerate() {
                    if meta.timestamp_ms >= cutoff {
                        self.windows[w_idx].add(meta);
                        self.window_tail_idx[w_idx] = f_idx + 1;
                    }
                }
            }
        }
    }

    fn recompute_scale_max(&mut self) {
        let mut max_usd = 1.0_f64;
        for &raw_idx in &self.filtered {
            if let Some(meta) = self.transfers.get(raw_idx)
                && meta.usd_value.is_finite()
                && meta.usd_value > max_usd
            {
                max_usd = meta.usd_value;
            }
        }
        self.scale_max_usd = max_usd;
    }

    fn evict_windows_for_clock(&mut self, now_ms: i64) {
        let cutoffs = window_cutoffs(now_ms);
        for (w_idx, &cutoff) in cutoffs.iter().enumerate() {
            let mut tail = self.window_tail_idx[w_idx].min(self.filtered.len());
            while tail > 0 {
                let f_idx = tail - 1;
                let raw_idx = self.filtered[f_idx];
                let Some(meta) = self.transfers.get(raw_idx) else {
                    tail -= 1;
                    continue;
                };
                if meta.timestamp_ms >= cutoff {
                    break;
                }
                self.windows[w_idx].sub(meta);
                tail -= 1;
            }
            self.window_tail_idx[w_idx] = tail;
        }
    }

    pub fn format_volume_ratio(&self, meta: &TransferMeta) -> f32 {
        if !(meta.usd_value.is_finite() && meta.usd_value > 0.0 && self.scale_max_usd > 0.0) {
            return 0.0;
        }
        clamp_f32((meta.usd_value / self.scale_max_usd) as f32, 0.0, 1.0)
    }
}

pub fn resolve_direction(from_monitored: bool, to_monitored: bool) -> TransferDirection {
    match (from_monitored, to_monitored) {
        (false, true) => TransferDirection::Incoming,
        (true, false) => TransferDirection::Outgoing,
        (true, true) => TransferDirection::SelfTransfer,
        (false, false) => TransferDirection::Observed,
    }
}

pub fn is_dust_transfer(amount_f64: f64, usd_value: f64) -> bool {
    !(amount_f64.is_finite() && amount_f64 > 0.0)
        || (usd_value.is_finite() && usd_value < DUST_USD_THRESHOLD)
}

pub fn parse_amount_f64(raw: &str) -> f64 {
    let parsed = raw.trim().parse::<f64>().unwrap_or(0.0);
    if parsed.is_finite() && parsed >= 0.0 {
        parsed
    } else {
        0.0
    }
}

fn compare_meta_desc(a: &TransferMeta, b: &TransferMeta) -> Ordering {
    b.timestamp_ms
        .cmp(&a.timestamp_ms)
        .then_with(|| b.id.cmp(&a.id))
}

const fn window_index(window: SummaryWindow) -> usize {
    match window {
        SummaryWindow::M15 => 0,
        SummaryWindow::H1 => 1,
        SummaryWindow::H4 => 2,
        SummaryWindow::H24 => 3,
    }
}

fn window_cutoffs(now_ms: i64) -> [i64; 4] {
    [
        now_ms.saturating_sub(SummaryWindow::M15.duration_ms()),
        now_ms.saturating_sub(SummaryWindow::H1.duration_ms()),
        now_ms.saturating_sub(SummaryWindow::H4.duration_ms()),
        now_ms.saturating_sub(SummaryWindow::H24.duration_ms()),
    ]
}

#[inline]
fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    let nlen = needle.len();
    if nlen == 0 {
        return true;
    }
    let hlen = haystack.len();
    if nlen > hlen {
        return false;
    }
    let first = needle[0];
    let limit = hlen - nlen;
    let mut i = 0;
    while i <= limit {
        if haystack[i] == first && &haystack[i..i + nlen] == needle {
            return true;
        }
        i += 1;
    }
    false
}

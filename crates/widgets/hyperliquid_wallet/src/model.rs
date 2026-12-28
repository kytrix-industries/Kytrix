use std::sync::Arc;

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
use smol_str::{SmolStr, format_smolstr};

use crate::config::HistoryWindow;

pub const ACTIVITY_RING_CAP: usize = 500;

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

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct HistoryCoverage {
    pub covered_window: Option<HistoryWindow>,
    pub fetched_at_ms: i64,
}

impl HistoryCoverage {
    pub const fn satisfies(self, requested: HistoryWindow) -> bool {
        match self.covered_window {
            Some(covered) => covered.covers(requested),
            None => false,
        }
    }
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
    pub historical_orders: Vec<HyperliquidHistoricalOrder>,
    pub orders_truncated: bool,
    pub fills: Vec<HyperliquidUserFill>,
    pub fills_truncated: bool,
    pub fills_coverage: HistoryCoverage,
    pub funding: Vec<HyperliquidFundingEvent>,
    pub funding_truncated: bool,
    pub funding_coverage: HistoryCoverage,
    pub ledger: Vec<HyperliquidLedgerEvent>,
    pub ledger_truncated: bool,
    pub ledger_coverage: HistoryCoverage,
    pub portfolio: Option<HyperliquidPortfolio>,
    pub faults: EndpointFaultMap,
    pub last_sync_ms: Option<i64>,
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
            historical_orders: Vec::new(),
            orders_truncated: false,
            fills: Vec::new(),
            fills_truncated: false,
            fills_coverage: HistoryCoverage::default(),
            funding: Vec::new(),
            funding_truncated: false,
            funding_coverage: HistoryCoverage::default(),
            ledger: Vec::new(),
            ledger_truncated: false,
            ledger_coverage: HistoryCoverage::default(),
            portfolio: None,
            faults: EndpointFaultMap::default(),
            last_sync_ms: None,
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
    pub any_fills_truncated: bool,
    pub any_orders_truncated: bool,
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

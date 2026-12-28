use std::sync::Arc;

use data_core::{
    address::{EvmAddress, EvmTxHash},
    decimal::Decimal,
    time::UnixMillis,
};
use smol_str::SmolStr;

use crate::{
    instrument::ListingKey,
    market::{PositionSide, TradeSide},
};

const _: () = assert!(std::mem::size_of::<HyperliquidWalletUpdate>() <= 80);
const _: () = assert!(std::mem::size_of::<HyperliquidUserAbstraction>() == 1);
const _: () = assert!(std::mem::size_of::<HyperliquidBorrowLendHealth>() == 1);
const _: () = assert!(std::mem::size_of::<HyperliquidUserRole>() <= 24);
const _: () = assert!(std::mem::size_of::<HyperliquidDelegatorReward>() <= 32);
const _: () = assert!(std::mem::size_of::<HyperliquidDelegation>() <= 48);
const _: () = assert!(std::mem::size_of::<HyperliquidFillLiquidation>() <= 48);
const _: () = assert!(std::mem::size_of::<HyperliquidDelegatorSummary>() <= 56);
const _: () = assert!(std::mem::size_of::<HyperliquidDailyUserVolume>() <= 56);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HyperliquidPage<T> {
    pub items: Vec<T>,
    pub truncated: bool,
}

impl<T> Default for HyperliquidPage<T> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            truncated: false,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum HyperliquidMarginMode {
    Cross,
    Isolated,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HyperliquidLeverage {
    pub mode: HyperliquidMarginMode,
    pub value: u32,
    pub raw_usd: Option<Decimal>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct HyperliquidMarginSummary {
    pub account_value: Decimal,
    pub total_ntl_pos: Decimal,
    pub total_raw_usd: Decimal,
    pub total_margin_used: Decimal,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct HyperliquidDexClearinghouseState {
    pub dex: SmolStr,
    pub collateral_token_index: u32,
    pub collateral_token: SmolStr,
    pub margin_summary: HyperliquidMarginSummary,
    pub cross_margin_summary: HyperliquidMarginSummary,
    pub cross_maintenance_margin_used: Decimal,
    pub withdrawable: Decimal,
    pub positions: Vec<HyperliquidPerpetualPosition>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HyperliquidOrderKind {
    Market,
    Limit,
    StopMarket { trigger_price: Decimal },
    StopLimit { trigger_price: Decimal },
    TakeProfitMarket { trigger_price: Decimal },
    TakeProfitLimit { trigger_price: Decimal },
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum HyperliquidTimeInForce {
    Gtc,
    Ioc,
    Alo,
    FrontendMarket,
    LiquidationMarket,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum HyperliquidFillDirection {
    OpenLong,
    CloseLong,
    OpenShort,
    CloseShort,
    LongToShort,
    ShortToLong,
    LiquidatedCrossLong,
    LiquidatedCrossShort,
    LiquidatedIsolatedLong,
    LiquidatedIsolatedShort,
    PartialBorrowLiquidation,
    BackstopBorrowLiquidation,
    AutoDeleveraging,
    Settlement,
    NetChildVaults,
    Buy,
    Sell,
    SpotDustConversion,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum HyperliquidTransferDirection {
    Incoming,
    Outgoing,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HyperliquidSpotBalance {
    pub asset: SmolStr,
    pub token_index: Option<u32>,
    pub total: Decimal,
    pub hold: Decimal,
    pub entry_ntl: Option<Decimal>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HyperliquidTokenAvailability {
    pub token_index: u32,
    pub asset: SmolStr,
    pub available: Decimal,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct HyperliquidSpotState {
    pub balances: Vec<HyperliquidSpotBalance>,
    pub portfolio_margin_enabled: bool,
    pub portfolio_margin_ratio: Option<Decimal>,
    pub available_after_maintenance: Vec<HyperliquidTokenAvailability>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HyperliquidPerpetualPosition {
    pub listing: ListingKey,
    pub dex: Option<SmolStr>,
    pub size: Decimal,
    pub side: PositionSide,
    pub entry_price: Option<Decimal>,
    pub mark_price: Option<Decimal>,
    pub liquidation_price: Option<Decimal>,
    pub position_value: Option<Decimal>,
    pub unrealized_pnl: Decimal,
    pub margin: Option<Decimal>,
    pub funding_all_time: Option<Decimal>,
    pub funding_since_open: Decimal,
    pub funding_since_change: Option<Decimal>,
    pub leverage: Option<HyperliquidLeverage>,
    pub return_on_equity: Option<Decimal>,
    pub max_leverage: Option<u32>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct HyperliquidPerpetualState {
    pub collateral_token_index: u32,
    pub collateral_token: SmolStr,
    pub margin_summary: HyperliquidMarginSummary,
    pub cross_margin_summary: HyperliquidMarginSummary,
    pub cross_maintenance_margin_used: Decimal,
    pub withdrawable: Decimal,
    pub positions: Vec<HyperliquidPerpetualPosition>,
    pub dex_states: Vec<HyperliquidDexClearinghouseState>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HyperliquidSpotPair {
    pub base: SmolStr,
    pub quote: SmolStr,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HyperliquidOpenOrder {
    pub listing: ListingKey,
    pub dex: Option<SmolStr>,
    pub order_id: u64,
    pub side: TradeSide,
    pub quantity: Decimal,
    pub orig_quantity: Option<Decimal>,
    pub price: Decimal,
    pub kind: HyperliquidOrderKind,
    pub tif: Option<HyperliquidTimeInForce>,
    pub trigger_condition: Option<SmolStr>,
    pub cloid: Option<SmolStr>,
    pub reduce_only: bool,
    pub is_trigger: bool,
    pub is_position_tpsl: bool,
    pub timestamp: UnixMillis,
    pub children: Vec<HyperliquidOpenOrder>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HyperliquidHistoricalOrder {
    pub listing: ListingKey,
    pub order_id: u64,
    pub side: TradeSide,
    pub quantity: Decimal,
    pub price: Decimal,
    pub kind: HyperliquidOrderKind,
    pub tif: Option<HyperliquidTimeInForce>,
    pub trigger_condition: Option<SmolStr>,
    pub cloid: Option<SmolStr>,
    pub reduce_only: bool,
    pub status: SmolStr,
    pub timestamp: UnixMillis,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum HyperliquidLiquidationMethod {
    Market,
    Backstop,
    Other,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HyperliquidFillLiquidation {
    pub liquidated_user: Option<EvmAddress>,
    pub mark_price: Option<Decimal>,
    pub method: HyperliquidLiquidationMethod,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HyperliquidUserFill {
    pub address: EvmAddress,
    pub listing: ListingKey,
    pub tid: u64,
    pub oid: u64,
    pub hash: Option<EvmTxHash>,
    pub timestamp: UnixMillis,
    pub side: TradeSide,
    pub quantity: Decimal,
    pub price: Decimal,
    pub start_position: Decimal,
    pub closed_pnl: Decimal,
    pub fee: Decimal,
    pub fee_token: SmolStr,
    pub builder_fee: Option<Decimal>,
    pub twap_id: Option<u64>,
    pub crossed: bool,
    pub liquidation: Option<HyperliquidFillLiquidation>,
    pub direction: Option<HyperliquidFillDirection>,
}

impl HyperliquidUserFill {
    pub const fn is_liquidation(&self) -> bool {
        self.liquidation.is_some()
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct HyperliquidLiquidatedPosition {
    pub coin: SmolStr,
    pub size: Decimal,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum HyperliquidLedgerDetail {
    Transfer {
        source: Option<EvmAddress>,
        destination: Option<EvmAddress>,
        fee: Option<Decimal>,
    },
    Vault {
        vault: Option<EvmAddress>,
        commission: Option<Decimal>,
    },
    Liquidation {
        leverage_mode: Option<HyperliquidMarginMode>,
        account_value: Option<Decimal>,
        liquidated_ntl_pos: Option<Decimal>,
        positions: Vec<HyperliquidLiquidatedPosition>,
    },
    BorrowLend {
        operation: Option<SmolStr>,
        interest_amount: Option<Decimal>,
    },
    StakingTransfer {
        is_deposit: bool,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HyperliquidLedgerEvent {
    pub address: EvmAddress,
    pub hash: Option<EvmTxHash>,
    pub kind: SmolStr,
    pub asset: Option<SmolStr>,
    pub amount: Option<Decimal>,
    pub value: Option<Decimal>,
    pub transfer_direction: Option<HyperliquidTransferDirection>,
    pub timestamp: UnixMillis,
    pub detail: Option<HyperliquidLedgerDetail>,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum HyperliquidPortfolioPeriod {
    Day,
    Week,
    Month,
    AllTime,
    PerpDay,
    PerpWeek,
    PerpMonth,
    PerpAllTime,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HyperliquidPortfolioPoint {
    pub timestamp: UnixMillis,
    pub value: Decimal,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HyperliquidPortfolioSeries {
    pub period: HyperliquidPortfolioPeriod,
    pub account_value_history: Vec<HyperliquidPortfolioPoint>,
    pub pnl_history: Vec<HyperliquidPortfolioPoint>,
    pub volume: Decimal,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct HyperliquidPortfolio {
    pub periods: Vec<HyperliquidPortfolioSeries>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HyperliquidFundingEvent {
    pub address: EvmAddress,
    pub listing: ListingKey,
    pub timestamp: UnixMillis,
    pub hash: Option<EvmTxHash>,
    pub usdc: Decimal,
    pub position_size: Decimal,
    pub funding_rate: Decimal,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HyperliquidVaultEquity {
    pub vault_address: EvmAddress,
    pub equity: Decimal,
    pub locked_until: Option<UnixMillis>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HyperliquidTwapSliceFill {
    pub twap_id: u64,
    pub fill: HyperliquidUserFill,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HyperliquidAssetContext {
    pub listing: ListingKey,
    pub mark_price: Option<Decimal>,
    pub mid_price: Option<Decimal>,
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum HyperliquidUserAbstraction {
    #[default]
    Default,
    Disabled,
    UnifiedAccount,
    PortfolioMargin,
    DexAbstraction,
    Unknown,
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum HyperliquidBorrowLendHealth {
    #[default]
    Healthy,
    AtRisk,
    MarketLiquidatable,
    BackstopLiquidatable,
    Unknown,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct HyperliquidBorrowLendAmount {
    pub basis: Decimal,
    pub value: Decimal,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HyperliquidBorrowLendTokenState {
    pub token_index: u32,
    pub asset: SmolStr,
    pub borrow: HyperliquidBorrowLendAmount,
    pub supply: HyperliquidBorrowLendAmount,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct HyperliquidBorrowLendUserState {
    pub tokens: Vec<HyperliquidBorrowLendTokenState>,
    pub health: HyperliquidBorrowLendHealth,
    pub health_factor: Option<Decimal>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct HyperliquidDelegatorSummary {
    pub delegated: Decimal,
    pub undelegated: Decimal,
    pub total_pending_withdrawal: Decimal,
    pub pending_withdrawals_count: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HyperliquidDelegation {
    pub validator: EvmAddress,
    pub amount: Decimal,
    pub locked_until: UnixMillis,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum HyperliquidDelegatorRewardSource {
    Delegation,
    Commission,
    Other,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HyperliquidDelegatorReward {
    pub timestamp: UnixMillis,
    pub source: HyperliquidDelegatorRewardSource,
    pub total_amount: Decimal,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HyperliquidVaultRelationship {
    Normal,
    Parent { child_addresses: Vec<EvmAddress> },
    Child { parent: EvmAddress },
    Unknown,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HyperliquidVaultDetails {
    pub vault_address: EvmAddress,
    pub name: SmolStr,
    pub leader: EvmAddress,
    pub description: SmolStr,
    pub apr: Decimal,
    pub leader_fraction: Decimal,
    pub leader_commission: Decimal,
    pub max_distributable: Decimal,
    pub max_withdrawable: Decimal,
    pub tvl: Option<Decimal>,
    pub follower_count: u32,
    pub is_closed: bool,
    pub allow_deposits: bool,
    pub always_close_on_withdraw: bool,
    pub relationship: HyperliquidVaultRelationship,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HyperliquidSubAccount {
    pub name: SmolStr,
    pub sub_account_user: EvmAddress,
    pub master: EvmAddress,
    pub clearinghouse_state: HyperliquidPerpetualState,
    pub spot_state: HyperliquidSpotState,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum HyperliquidUserRole {
    User,
    Vault,
    SubAccount { master: EvmAddress },
    Agent { user: EvmAddress },
    Missing,
    Unknown,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct HyperliquidDailyUserVolume {
    pub date_ymd: u32,
    pub user_cross: Decimal,
    pub user_add: Decimal,
    pub exchange: Decimal,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct HyperliquidStakingDiscount {
    pub bps_of_max_supply: Decimal,
    pub discount: Decimal,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HyperliquidStakingLink {
    TradingUser { staking_user: EvmAddress },
    StakingUser { trading_user: EvmAddress },
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct HyperliquidUserFees {
    pub user_cross_rate: Decimal,
    pub user_add_rate: Decimal,
    pub user_spot_cross_rate: Decimal,
    pub user_spot_add_rate: Decimal,
    pub active_referral_discount: Decimal,
    pub active_staking_discount: Option<HyperliquidStakingDiscount>,
    pub staking_link: Option<HyperliquidStakingLink>,
    pub volume_14d: Decimal,
    pub maker_volume_14d: Decimal,
    pub vip_tier: u8,
    pub daily_user_volume: Vec<HyperliquidDailyUserVolume>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HyperliquidTwapState {
    pub twap_id: u64,
    pub listing: ListingKey,
    pub dex: Option<SmolStr>,
    pub address: EvmAddress,
    pub side: TradeSide,
    pub size: Decimal,
    pub executed_size: Decimal,
    pub executed_notional: Decimal,
    pub minutes: u32,
    pub reduce_only: bool,
    pub randomize: bool,
    pub timestamp: UnixMillis,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum HyperliquidTwapStatusKind {
    Activated,
    Terminated,
    Finished,
    WaitingForTrigger,
    Stopped,
    Error,
    Unknown,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HyperliquidTwapHistoryEntry {
    pub timestamp: UnixMillis,
    pub status: HyperliquidTwapStatusKind,
    pub status_description: Option<SmolStr>,
    pub listing: ListingKey,
    pub address: EvmAddress,
    pub side: TradeSide,
    pub size: Decimal,
    pub executed_size: Decimal,
    pub executed_notional: Decimal,
    pub minutes: u32,
    pub reduce_only: bool,
    pub randomize: bool,
    pub started_at: UnixMillis,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HyperliquidWalletUpdate {
    ClearinghouseState {
        address: EvmAddress,
        state: Box<HyperliquidPerpetualState>,
    },
    SpotState {
        address: EvmAddress,
        state: Box<HyperliquidSpotState>,
    },
    OpenOrders {
        address: EvmAddress,
        dex: Option<SmolStr>,
        is_snapshot: bool,
        orders: Vec<HyperliquidOpenOrder>,
    },
    UserFills {
        is_snapshot: bool,
        fills: Vec<HyperliquidUserFill>,
    },
    UserLedger {
        is_snapshot: bool,
        events: Vec<HyperliquidLedgerEvent>,
    },
    UserFundings {
        is_snapshot: bool,
        events: Vec<HyperliquidFundingEvent>,
    },
    UserTwapSliceFills {
        is_snapshot: bool,
        fills: Vec<HyperliquidTwapSliceFill>,
    },
    TwapStates {
        address: EvmAddress,
        dex: Option<SmolStr>,
        states: Vec<HyperliquidTwapState>,
    },
    UserTwapHistory {
        is_snapshot: bool,
        history: Vec<HyperliquidTwapHistoryEntry>,
    },
    FastAssetContexts {
        contexts: Arc<[HyperliquidAssetContext]>,
    },
}

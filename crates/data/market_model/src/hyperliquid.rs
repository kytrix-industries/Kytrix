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

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum HyperliquidMarginMode {
    Cross,
    Isolated,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HyperliquidLeverage {
    pub mode: HyperliquidMarginMode,
    pub value: u32,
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
    pub total: Decimal,
    pub hold: Decimal,
    pub entry_ntl: Option<Decimal>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct HyperliquidSpotState {
    pub balances: Vec<HyperliquidSpotBalance>,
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
    pub funding_since_open: Decimal,
    pub leverage: Option<HyperliquidLeverage>,
    pub return_on_equity: Option<Decimal>,
    pub max_leverage: Option<u32>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct HyperliquidPerpetualState {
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
    pub reduce_only: bool,
    pub is_trigger: bool,
    pub is_position_tpsl: bool,
    pub timestamp: UnixMillis,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HyperliquidHistoricalOrder {
    pub listing: ListingKey,
    pub order_id: u64,
    pub side: TradeSide,
    pub quantity: Decimal,
    pub price: Decimal,
    pub kind: HyperliquidOrderKind,
    pub reduce_only: bool,
    pub status: SmolStr,
    pub timestamp: UnixMillis,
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
    pub crossed: bool,
    pub liquidation: bool,
    pub direction: Option<HyperliquidFillDirection>,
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

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HyperliquidWalletUpdate {
    ClearinghouseState {
        address: EvmAddress,
        state: Box<HyperliquidPerpetualState>,
    },
    SpotState {
        address: EvmAddress,
        state: HyperliquidSpotState,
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
    FastAssetContexts {
        contexts: Arc<[HyperliquidAssetContext]>,
    },
}

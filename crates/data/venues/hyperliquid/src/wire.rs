use std::{borrow::Cow, fmt, io::Read};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use data_core::{
    address::{EvmAddress, EvmTxHash},
    decimal::{Decimal, parse_decimal},
    time::UnixMillis,
};
use flate2::read::DeflateDecoder;
use market_model::{
    error::MarketError,
    market::TradeSide,
    prediction::{PredictionLegRef, PredictionPricePoint, PredictionSeries},
};
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{self, DeserializeOwned, DeserializeSeed, IgnoredAny, MapAccess, SeqAccess, Visitor},
};
use serde_json::value::RawValue;
use smol_str::{SmolStr, format_smolstr};

const MAX_RETAINED_SCRATCH_CAP: usize = 2 * 1024 * 1024;

#[derive(Clone, Copy)]
pub(crate) struct WireDecimal(pub Decimal);

struct WireDecimalVisitor;

impl Visitor<'_> for WireDecimalVisitor {
    type Value = WireDecimal;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a hyperliquid decimal string")
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
        parse_decimal(value)
            .map(WireDecimal)
            .ok_or_else(|| E::custom("invalid hyperliquid decimal"))
    }
}

impl<'de> Deserialize<'de> for WireDecimal {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_str(WireDecimalVisitor)
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct WireNumDecimal(pub Decimal);

struct WireNumDecimalVisitor;

impl Visitor<'_> for WireNumDecimalVisitor {
    type Value = WireNumDecimal;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a hyperliquid decimal string or finite number")
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
        parse_decimal(value)
            .map(WireNumDecimal)
            .ok_or_else(|| E::custom("invalid hyperliquid decimal"))
    }

    fn visit_i64<E: de::Error>(self, value: i64) -> Result<Self::Value, E> {
        Ok(WireNumDecimal(Decimal::from(value)))
    }

    fn visit_u64<E: de::Error>(self, value: u64) -> Result<Self::Value, E> {
        Ok(WireNumDecimal(Decimal::from(value)))
    }

    fn visit_f64<E: de::Error>(self, value: f64) -> Result<Self::Value, E> {
        if !value.is_finite() {
            return Err(E::custom("non-finite hyperliquid number"));
        }
        Decimal::try_from(value)
            .map(WireNumDecimal)
            .map_err(|_| E::custom("hyperliquid number out of decimal range"))
    }
}

impl<'de> Deserialize<'de> for WireNumDecimal {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(WireNumDecimalVisitor)
    }
}

pub(crate) fn parse_opt_tx_hash(raw: &str) -> Option<EvmTxHash> {
    if raw.is_empty() {
        return None;
    }
    EvmTxHash::parse_case_insensitive(raw).ok()
}

#[derive(Clone, Copy, Deserialize)]
pub(crate) enum WireTradeSide {
    #[serde(rename = "B")]
    Buy,
    #[serde(rename = "A")]
    Sell,
}

impl WireTradeSide {
    pub(crate) const fn into_trade_side(self) -> TradeSide {
        match self {
            Self::Buy => TradeSide::Buy,
            Self::Sell => TradeSide::Sell,
        }
    }
}

pub(crate) trait HyperliquidInfoReq: Serialize {
    fn info_kind(&self) -> &'static str;

    fn info_dex(&self) -> Option<&str> {
        None
    }
}

#[derive(Serialize)]
pub(crate) struct InfoTypeReq {
    #[serde(rename = "type")]
    pub kind: &'static str,
}

impl HyperliquidInfoReq for InfoTypeReq {
    fn info_kind(&self) -> &'static str {
        self.kind
    }
}

#[derive(Serialize)]
pub(crate) struct InfoDexReq<'a> {
    #[serde(rename = "type")]
    pub kind: &'static str,
    #[serde(rename = "dex", skip_serializing_if = "Option::is_none")]
    pub dex: Option<&'a str>,
}

impl HyperliquidInfoReq for InfoDexReq<'_> {
    fn info_kind(&self) -> &'static str {
        self.kind
    }

    fn info_dex(&self) -> Option<&str> {
        self.dex
    }
}

#[derive(Serialize)]
pub(crate) struct InfoCoinReq<'a> {
    #[serde(rename = "type")]
    pub kind: &'static str,
    #[serde(rename = "coin")]
    pub coin: &'a str,
}

impl HyperliquidInfoReq for InfoCoinReq<'_> {
    fn info_kind(&self) -> &'static str {
        self.kind
    }
}

#[derive(Serialize)]
pub(crate) struct CandleSnapshotReq<'a> {
    #[serde(rename = "type")]
    pub kind: &'static str,
    #[serde(rename = "req")]
    pub req: CandleSnapshotInner<'a>,
}

impl HyperliquidInfoReq for CandleSnapshotReq<'_> {
    fn info_kind(&self) -> &'static str {
        self.kind
    }
}

#[derive(Serialize)]
pub(crate) struct CandleSnapshotInner<'a> {
    #[serde(rename = "coin")]
    pub coin: &'a str,
    #[serde(rename = "interval")]
    pub interval: &'a str,
    #[serde(rename = "startTime")]
    pub start_time: i64,
    #[serde(rename = "endTime")]
    pub end_time: i64,
}

#[derive(Serialize)]
pub(crate) struct InfoUserReq<'a> {
    #[serde(rename = "type")]
    pub kind: &'static str,
    #[serde(rename = "user")]
    pub user: &'a str,
    #[serde(rename = "dex", skip_serializing_if = "Option::is_none")]
    pub dex: Option<&'a str>,
}

impl HyperliquidInfoReq for InfoUserReq<'_> {
    fn info_kind(&self) -> &'static str {
        self.kind
    }

    fn info_dex(&self) -> Option<&str> {
        self.dex
    }
}

#[derive(Serialize)]
pub(crate) struct InfoUserFillsReq<'a> {
    #[serde(rename = "type")]
    pub kind: &'static str,
    #[serde(rename = "user")]
    pub user: &'a str,
    #[serde(rename = "aggregateByTime")]
    pub aggregate_by_time: bool,
}

impl HyperliquidInfoReq for InfoUserFillsReq<'_> {
    fn info_kind(&self) -> &'static str {
        self.kind
    }
}

#[derive(Serialize)]
pub(crate) struct InfoUserFillsByTimeReq<'a> {
    #[serde(rename = "type")]
    pub kind: &'static str,
    #[serde(rename = "user")]
    pub user: &'a str,
    #[serde(rename = "startTime")]
    pub start_time: i64,
    #[serde(rename = "endTime")]
    pub end_time: i64,
    #[serde(rename = "aggregateByTime")]
    pub aggregate_by_time: bool,
}

impl HyperliquidInfoReq for InfoUserFillsByTimeReq<'_> {
    fn info_kind(&self) -> &'static str {
        self.kind
    }
}

#[derive(Serialize)]
pub(crate) struct InfoUserLedgerReq<'a> {
    #[serde(rename = "type")]
    pub kind: &'static str,
    #[serde(rename = "user")]
    pub user: &'a str,
    #[serde(rename = "startTime")]
    pub start_time: i64,
    #[serde(rename = "endTime", skip_serializing_if = "Option::is_none")]
    pub end_time: Option<i64>,
}

impl HyperliquidInfoReq for InfoUserLedgerReq<'_> {
    fn info_kind(&self) -> &'static str {
        self.kind
    }
}

#[derive(Serialize)]
pub(crate) struct InfoVaultDetailsReq<'a> {
    #[serde(rename = "type")]
    pub kind: &'static str,
    #[serde(rename = "vaultAddress")]
    pub vault_address: &'a str,
}

impl HyperliquidInfoReq for InfoVaultDetailsReq<'_> {
    fn info_kind(&self) -> &'static str {
        self.kind
    }
}

#[derive(Serialize)]
pub(crate) struct InfoUserFundingReq<'a> {
    #[serde(rename = "type")]
    pub kind: &'static str,
    #[serde(rename = "user")]
    pub user: &'a str,
    #[serde(rename = "startTime")]
    pub start_time: i64,
    #[serde(rename = "endTime")]
    pub end_time: i64,
}

impl HyperliquidInfoReq for InfoUserFundingReq<'_> {
    fn info_kind(&self) -> &'static str {
        self.kind
    }
}

#[derive(Deserialize)]
pub(crate) struct WirePerpMeta {
    #[serde(rename = "universe")]
    pub universe: Vec<WirePerpAsset>,
    #[serde(default, rename = "collateralToken")]
    pub collateral_token: Option<u32>,
}

#[derive(Deserialize)]
pub(crate) struct WirePerpAsset {
    #[serde(rename = "name")]
    pub name: SmolStr,
    #[serde(rename = "szDecimals")]
    pub sz_decimals: u32,
    #[serde(default, rename = "isDelisted")]
    pub is_delisted: bool,
}

#[derive(Deserialize)]
pub(crate) struct WirePerpDex {
    #[serde(rename = "name")]
    pub name: SmolStr,
    #[serde(default, rename = "collateralToken")]
    pub collateral_token: Option<u32>,
}

#[derive(Deserialize)]
pub(crate) struct WireSpotMeta {
    #[serde(rename = "tokens")]
    pub tokens: Vec<WireSpotToken>,
    #[serde(rename = "universe")]
    pub universe: Vec<WireSpotPair>,
}

#[derive(Deserialize)]
pub(crate) struct WireSpotToken {
    #[serde(rename = "name")]
    pub name: SmolStr,
    #[serde(rename = "szDecimals")]
    pub sz_decimals: u32,
    #[serde(rename = "index")]
    pub index: u32,
}

#[derive(Deserialize)]
pub(crate) struct WireSpotPair {
    #[serde(rename = "tokens")]
    pub tokens: [u32; 2],
    #[serde(rename = "name")]
    pub name: SmolStr,
    #[serde(rename = "index")]
    pub index: u32,
}

#[derive(Deserialize)]
pub(crate) struct WireOutcomeMeta {
    #[serde(default, rename = "outcomes")]
    pub outcomes: Vec<WireOutcome>,
    #[serde(default, rename = "questions")]
    pub questions: Vec<WireOutcomeQuestion>,
}

#[derive(Deserialize)]
pub(crate) struct WireOutcome {
    #[serde(rename = "outcome")]
    pub outcome: u64,
    #[serde(rename = "name")]
    pub name: SmolStr,
    #[serde(default, rename = "description")]
    pub description: SmolStr,
    #[serde(default, rename = "sideSpecs")]
    pub side_specs: Vec<WireOutcomeSideSpec>,
    #[serde(default, rename = "quoteToken")]
    pub quote_token: Option<SmolStr>,
    #[serde(default, rename = "venue")]
    pub venue: Option<SmolStr>,
}

#[derive(Deserialize)]
pub(crate) struct WireOutcomeSideSpec {
    #[serde(rename = "name")]
    pub name: SmolStr,
}

#[derive(Deserialize)]
pub(crate) struct WireOutcomeQuestion {
    #[serde(rename = "question")]
    pub question: u64,
    #[serde(rename = "name")]
    pub name: SmolStr,
    #[serde(default, rename = "description")]
    pub description: SmolStr,
    #[serde(default, rename = "fallbackOutcome")]
    pub fallback_outcome: Option<u64>,
    #[serde(default, rename = "namedOutcomes")]
    pub named_outcomes: Vec<u64>,
    #[serde(default, rename = "settledNamedOutcomes")]
    pub settled_named_outcomes: Vec<u64>,
}

pub(crate) type WireOutcomeTemplates = Vec<WireOutcomeTemplate>;

#[derive(Deserialize)]
pub(crate) struct WireOutcomeTemplate {
    #[serde(rename = "id")]
    pub id: SmolStr,
    #[serde(rename = "name")]
    pub name: SmolStr,
}

#[derive(Deserialize)]
pub(crate) struct WireAssetCtx {
    #[serde(default, rename = "coin")]
    pub coin: Option<SmolStr>,
    #[serde(rename = "prevDayPx")]
    pub prev_day_px: WireDecimal,
    #[serde(rename = "markPx")]
    pub mark_px: WireDecimal,
    #[serde(default, rename = "midPx")]
    pub mid_px: Option<WireDecimal>,
    #[serde(default, rename = "oraclePx")]
    pub oracle_px: Option<WireDecimal>,
    #[serde(default, rename = "dayBaseVlm")]
    pub day_base_vlm: Option<WireDecimal>,
    #[serde(default, rename = "dayNtlVlm")]
    pub day_ntl_vlm: Option<WireDecimal>,
    #[serde(default, rename = "funding")]
    pub funding: Option<WireDecimal>,
    #[serde(default, rename = "openInterest")]
    pub open_interest: Option<WireDecimal>,
    #[serde(default, rename = "circulatingSupply")]
    pub circulating_supply: Option<WireDecimal>,
}

#[derive(Deserialize)]
pub(crate) struct WireCandle {
    #[serde(rename = "t")]
    pub open_time: UnixMillis,
    #[serde(rename = "T")]
    pub close_time: UnixMillis,
    #[serde(rename = "s")]
    pub symbol: SmolStr,
    #[serde(rename = "i")]
    pub interval: SmolStr,
    #[serde(rename = "o")]
    pub open: WireDecimal,
    #[serde(rename = "h")]
    pub high: WireDecimal,
    #[serde(rename = "l")]
    pub low: WireDecimal,
    #[serde(rename = "c")]
    pub close: WireDecimal,
    #[serde(rename = "v")]
    pub volume: WireDecimal,
}

#[derive(Deserialize)]
pub(crate) struct WireL2Book {
    #[serde(rename = "coin")]
    pub coin: SmolStr,
    #[serde(rename = "time")]
    pub time: UnixMillis,
    #[serde(rename = "levels")]
    pub levels: [Vec<WireL2Level>; 2],
}

#[derive(Deserialize)]
pub(crate) struct WireL2Level {
    #[serde(rename = "px")]
    pub px: WireDecimal,
    #[serde(rename = "sz")]
    pub sz: WireDecimal,
}

#[derive(Deserialize)]
pub(crate) struct WireTrade {
    #[serde(rename = "coin")]
    pub coin: SmolStr,
    #[serde(rename = "side")]
    pub side: WireTradeSide,
    #[serde(rename = "px")]
    pub px: WireDecimal,
    #[serde(rename = "sz")]
    pub sz: WireDecimal,
    #[serde(rename = "time")]
    pub time: UnixMillis,
    #[serde(rename = "tid")]
    pub tid: u64,
}

#[derive(Deserialize)]
pub(crate) struct WireSpotClearinghouseState {
    #[serde(default, rename = "balances")]
    pub balances: Vec<WireSpotBalance>,
    #[serde(default, rename = "portfolioMarginEnabled")]
    pub portfolio_margin_enabled: bool,
    #[serde(default, rename = "portfolioMarginRatio")]
    pub portfolio_margin_ratio: Option<WireDecimal>,
    #[serde(default, rename = "tokenToAvailableAfterMaintenance")]
    pub token_to_available_after_maintenance: Vec<(u32, WireDecimal)>,
}

#[derive(Deserialize)]
pub(crate) struct WireSpotBalance {
    #[serde(rename = "coin")]
    pub coin: SmolStr,
    #[serde(default, rename = "token")]
    pub token: Option<u32>,
    #[serde(rename = "total")]
    pub total: WireDecimal,
    #[serde(rename = "hold")]
    pub hold: WireDecimal,
    #[serde(default, rename = "entryNtl")]
    pub entry_ntl: Option<WireDecimal>,
}

#[derive(Default, Deserialize)]
pub(crate) struct WireMarginSummary {
    #[serde(default, rename = "accountValue")]
    pub account_value: Option<WireDecimal>,
    #[serde(default, rename = "totalNtlPos")]
    pub total_ntl_pos: Option<WireDecimal>,
    #[serde(default, rename = "totalRawUsd")]
    pub total_raw_usd: Option<WireDecimal>,
    #[serde(default, rename = "totalMarginUsed")]
    pub total_margin_used: Option<WireDecimal>,
}

#[derive(Deserialize)]
pub(crate) struct WireClearinghouseState {
    #[serde(default, rename = "marginSummary")]
    pub margin_summary: WireMarginSummary,
    #[serde(default, rename = "crossMarginSummary")]
    pub cross_margin_summary: WireMarginSummary,
    #[serde(default, rename = "crossMaintenanceMarginUsed")]
    pub cross_maintenance_margin_used: Option<WireDecimal>,
    #[serde(default, rename = "withdrawable")]
    pub withdrawable: Option<WireDecimal>,
    #[serde(default, rename = "assetPositions")]
    pub asset_positions: Vec<WireAssetPositionWrapper>,
}

#[derive(Deserialize)]
pub(crate) struct WireAssetPositionWrapper {
    #[serde(rename = "position")]
    pub position: WirePerpPosition,
}

#[derive(Deserialize)]
pub(crate) struct WireLeverage {
    #[serde(rename = "type")]
    pub kind: SmolStr,
    #[serde(rename = "value")]
    pub value: u32,
    #[serde(default, rename = "rawUsd")]
    pub raw_usd: Option<WireDecimal>,
}

#[derive(Deserialize)]
pub(crate) struct WirePerpPosition {
    #[serde(rename = "coin")]
    pub coin: SmolStr,
    #[serde(rename = "szi")]
    pub szi: WireDecimal,
    #[serde(default, rename = "entryPx")]
    pub entry_px: Option<WireDecimal>,
    #[serde(default, rename = "positionValue")]
    pub position_value: Option<WireDecimal>,
    #[serde(rename = "unrealizedPnl")]
    pub unrealized_pnl: WireDecimal,
    #[serde(default, rename = "returnOnEquity")]
    pub return_on_equity: Option<WireDecimal>,
    #[serde(default, rename = "liquidationPx")]
    pub liquidation_px: Option<WireDecimal>,
    #[serde(default, rename = "marginUsed")]
    pub margin_used: Option<WireDecimal>,
    #[serde(default, rename = "maxLeverage")]
    pub max_leverage: Option<u32>,
    #[serde(default, rename = "leverage")]
    pub leverage: Option<WireLeverage>,
    #[serde(default, rename = "cumFunding")]
    pub cum_funding: Option<WireCumFunding>,
}

#[derive(Deserialize)]
pub(crate) struct WireCumFunding {
    #[serde(default, rename = "allTime")]
    pub all_time: Option<WireDecimal>,
    #[serde(rename = "sinceOpen")]
    pub since_open: WireDecimal,
    #[serde(default, rename = "sinceChange")]
    pub since_change: Option<WireDecimal>,
}

#[derive(Deserialize)]
pub(crate) struct WireOpenOrder {
    #[serde(rename = "coin")]
    pub coin: SmolStr,
    #[serde(rename = "side")]
    pub side: WireTradeSide,
    #[serde(rename = "limitPx")]
    pub limit_px: WireDecimal,
    #[serde(rename = "sz")]
    pub sz: WireDecimal,
    #[serde(default, rename = "origSz")]
    pub orig_sz: Option<WireDecimal>,
    #[serde(rename = "oid")]
    pub oid: u64,
    #[serde(rename = "timestamp")]
    pub timestamp: UnixMillis,
    #[serde(default, rename = "orderType")]
    pub order_type: Option<SmolStr>,
    #[serde(default, rename = "reduceOnly")]
    pub reduce_only: bool,
    #[serde(default, rename = "triggerPx")]
    pub trigger_px: Option<WireDecimal>,
    #[serde(default, rename = "triggerCondition")]
    pub trigger_condition: Option<SmolStr>,
    #[serde(default, rename = "tif")]
    pub tif: Option<SmolStr>,
    #[serde(default, rename = "cloid")]
    pub cloid: Option<SmolStr>,
    #[serde(default, rename = "isTrigger")]
    pub is_trigger: bool,
    #[serde(default, rename = "isPositionTpsl")]
    pub is_position_tpsl: bool,
    #[serde(default, rename = "children")]
    pub children: Vec<WireOpenOrder>,
}

#[derive(Deserialize)]
pub(crate) struct WireHistoricalOrder {
    #[serde(rename = "order")]
    pub order: WireOpenOrder,
    #[serde(rename = "status")]
    pub status: SmolStr,
    #[serde(rename = "statusTimestamp")]
    pub status_timestamp: UnixMillis,
}

#[derive(Deserialize)]
pub(crate) struct WireFillLiquidation {
    #[serde(default, rename = "liquidatedUser")]
    pub liquidated_user: Option<SmolStr>,
    #[serde(default, rename = "markPx")]
    pub mark_px: Option<WireDecimal>,
    #[serde(default, rename = "method")]
    pub method: Option<SmolStr>,
}

#[derive(Deserialize)]
pub(crate) struct WireUserFill {
    #[serde(rename = "coin")]
    pub coin: SmolStr,
    #[serde(rename = "px")]
    pub px: WireDecimal,
    #[serde(rename = "sz")]
    pub sz: WireDecimal,
    #[serde(rename = "side")]
    pub side: WireTradeSide,
    #[serde(rename = "time")]
    pub time: UnixMillis,
    #[serde(rename = "startPosition")]
    pub start_position: WireDecimal,
    #[serde(default, rename = "dir")]
    pub dir: Option<SmolStr>,
    #[serde(rename = "closedPnl")]
    pub closed_pnl: WireDecimal,
    #[serde(default, rename = "hash")]
    pub hash: Option<SmolStr>,
    #[serde(default, rename = "oid")]
    pub oid: u64,
    #[serde(default, rename = "crossed")]
    pub crossed: bool,
    #[serde(rename = "fee")]
    pub fee: WireDecimal,
    #[serde(default, rename = "feeToken")]
    pub fee_token: SmolStr,
    #[serde(default, rename = "builderFee")]
    pub builder_fee: Option<WireDecimal>,
    #[serde(default, rename = "twapId")]
    pub twap_id: Option<u64>,
    #[serde(rename = "tid")]
    pub tid: u64,
    #[serde(default, rename = "liquidation")]
    pub liquidation: Option<WireFillLiquidation>,
}

#[derive(Deserialize)]
pub(crate) struct WireLedgerUpdate {
    #[serde(rename = "time")]
    pub time: UnixMillis,
    #[serde(default, rename = "hash")]
    pub hash: Option<SmolStr>,
    #[serde(rename = "delta")]
    pub delta: WireLedgerDelta,
}

#[derive(Deserialize)]
pub(crate) struct WireLiquidatedPosition {
    #[serde(rename = "coin")]
    pub coin: SmolStr,
    #[serde(rename = "szi")]
    pub szi: WireDecimal,
}

#[derive(Deserialize)]
pub(crate) struct WireLedgerDelta {
    #[serde(rename = "type")]
    pub kind: SmolStr,
    #[serde(default, rename = "usdc")]
    pub usdc: Option<WireDecimal>,
    #[serde(default, rename = "usdcValue")]
    pub usdc_value: Option<WireDecimal>,
    #[serde(default, rename = "requestedUsd")]
    pub requested_usd: Option<WireDecimal>,
    #[serde(default, rename = "netWithdrawnUsd")]
    pub net_withdrawn_usd: Option<WireDecimal>,
    #[serde(default, rename = "token")]
    pub token: Option<SmolStr>,
    #[serde(default, rename = "coin")]
    pub coin: Option<SmolStr>,
    #[serde(default, rename = "amount")]
    pub amount: Option<WireDecimal>,
    #[serde(default, rename = "user")]
    pub user: Option<SmolStr>,
    #[serde(default, rename = "destination")]
    pub destination: Option<SmolStr>,
    #[serde(default, rename = "toPerp")]
    pub to_perp: Option<bool>,
    #[serde(default, rename = "fee")]
    pub fee: Option<WireDecimal>,
    #[serde(default, rename = "commission")]
    pub commission: Option<WireDecimal>,
    #[serde(default, rename = "vault")]
    pub vault: Option<SmolStr>,
    #[serde(default, rename = "leverageType")]
    pub leverage_type: Option<SmolStr>,
    #[serde(default, rename = "liquidatedNtlPos")]
    pub liquidated_ntl_pos: Option<WireDecimal>,
    #[serde(default, rename = "accountValue")]
    pub account_value: Option<WireDecimal>,
    #[serde(default, rename = "liquidatedPositions")]
    pub liquidated_positions: Vec<WireLiquidatedPosition>,
    #[serde(default, rename = "operation")]
    pub operation: Option<SmolStr>,
    #[serde(default, rename = "interestAmount")]
    pub interest_amount: Option<WireDecimal>,
    #[serde(default, rename = "isDeposit")]
    pub is_deposit: Option<bool>,
}

#[derive(Deserialize)]
pub(crate) struct WirePortfolioEntry(pub SmolStr, pub WirePortfolioData);

#[derive(Deserialize)]
pub(crate) struct WirePortfolioData {
    #[serde(default, rename = "accountValueHistory")]
    pub account_value_history: Vec<(UnixMillis, WireDecimal)>,
    #[serde(default, rename = "pnlHistory")]
    pub pnl_history: Vec<(UnixMillis, WireDecimal)>,
    #[serde(default, rename = "vlm")]
    pub vlm: Option<WireDecimal>,
}

#[derive(Deserialize)]
pub(crate) struct WireFundingLedgerEntry {
    #[serde(rename = "time")]
    pub time: UnixMillis,
    #[serde(default, rename = "hash")]
    pub hash: Option<SmolStr>,
    #[serde(rename = "delta")]
    pub delta: WireFundingDelta,
}

#[derive(Deserialize)]
pub(crate) struct WireFundingDelta {
    #[serde(rename = "coin")]
    pub coin: SmolStr,
    #[serde(rename = "usdc")]
    pub usdc: WireDecimal,
    #[serde(rename = "szi")]
    pub szi: WireDecimal,
    #[serde(rename = "fundingRate")]
    pub funding_rate: WireDecimal,
}

#[derive(Deserialize)]
pub(crate) struct WireVaultEquity {
    #[serde(rename = "vaultAddress")]
    pub vault_address: SmolStr,
    #[serde(rename = "equity")]
    pub equity: WireDecimal,
    #[serde(default, rename = "lockedUntilTimestamp")]
    pub locked_until_timestamp: Option<UnixMillis>,
}

#[derive(Deserialize)]
pub(crate) struct WireTwapSliceFill {
    #[serde(rename = "fill")]
    pub fill: WireUserFill,
    #[serde(rename = "twapId")]
    pub twap_id: u64,
}

#[derive(Deserialize)]
pub(crate) struct WireBorrowLendAmount {
    #[serde(rename = "basis")]
    pub basis: WireDecimal,
    #[serde(rename = "value")]
    pub value: WireDecimal,
}

#[derive(Deserialize)]
pub(crate) struct WireBorrowLendTokenEntry {
    #[serde(rename = "borrow")]
    pub borrow: WireBorrowLendAmount,
    #[serde(rename = "supply")]
    pub supply: WireBorrowLendAmount,
}

#[derive(Deserialize)]
pub(crate) struct WireBorrowLendUserState {
    #[serde(default, rename = "tokenToState")]
    pub token_to_state: Vec<(u32, WireBorrowLendTokenEntry)>,
    #[serde(default, rename = "health")]
    pub health: SmolStr,
    #[serde(default, rename = "healthFactor")]
    pub health_factor: Option<WireNumDecimal>,
}

#[derive(Deserialize)]
pub(crate) struct WireDelegatorSummary {
    #[serde(rename = "delegated")]
    pub delegated: WireDecimal,
    #[serde(rename = "undelegated")]
    pub undelegated: WireDecimal,
    #[serde(rename = "totalPendingWithdrawal")]
    pub total_pending_withdrawal: WireDecimal,
    #[serde(rename = "nPendingWithdrawals")]
    pub n_pending_withdrawals: u32,
}

#[derive(Deserialize)]
pub(crate) struct WireDelegation {
    #[serde(rename = "validator")]
    pub validator: SmolStr,
    #[serde(rename = "amount")]
    pub amount: WireDecimal,
    #[serde(rename = "lockedUntilTimestamp")]
    pub locked_until_timestamp: UnixMillis,
}

#[derive(Deserialize)]
pub(crate) struct WireDelegatorReward {
    #[serde(rename = "time")]
    pub time: UnixMillis,
    #[serde(rename = "source")]
    pub source: SmolStr,
    #[serde(rename = "totalAmount")]
    pub total_amount: WireDecimal,
}

struct SeqCountVisitor;

impl<'de> Visitor<'de> for SeqCountVisitor {
    type Value = u32;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a JSON array")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut count = 0u32;
        while seq.next_element::<IgnoredAny>()?.is_some() {
            count = count.saturating_add(1);
        }
        Ok(count)
    }
}

fn deserialize_seq_count<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u32, D::Error> {
    deserializer.deserialize_seq(SeqCountVisitor)
}

struct LatestAccountValueSeqVisitor;

impl<'de> Visitor<'de> for LatestAccountValueSeqVisitor {
    type Value = Option<Decimal>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("an accountValueHistory sequence")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut latest = None;
        while let Some((_ts, value)) = seq.next_element::<(IgnoredAny, WireNumDecimal)>()? {
            latest = Some(value.0);
        }
        Ok(latest)
    }
}

struct LatestAccountValueSeqSeed;

impl<'de> DeserializeSeed<'de> for LatestAccountValueSeqSeed {
    type Value = Option<Decimal>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_seq(LatestAccountValueSeqVisitor)
    }
}

struct PortfolioPeriodObjVisitor;

impl<'de> Visitor<'de> for PortfolioPeriodObjVisitor {
    type Value = Option<Decimal>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a vault portfolio period object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut latest = None;
        while let Some(key) = map.next_key::<Cow<'de, str>>()? {
            if key == "accountValueHistory" {
                latest = map.next_value_seed(LatestAccountValueSeqSeed)?;
            } else {
                let _ = map.next_value::<IgnoredAny>()?;
            }
        }
        Ok(latest)
    }
}

struct PortfolioPeriodObjSeed;

impl<'de> DeserializeSeed<'de> for PortfolioPeriodObjSeed {
    type Value = Option<Decimal>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_map(PortfolioPeriodObjVisitor)
    }
}

struct PortfolioTupleVisitor;

impl<'de> Visitor<'de> for PortfolioTupleVisitor {
    type Value = (SmolStr, Option<Decimal>);

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a [period, data] portfolio entry")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let period: SmolStr = seq
            .next_element()?
            .ok_or_else(|| de::Error::invalid_length(0, &self))?;
        let tvl = seq
            .next_element_seed(PortfolioPeriodObjSeed)?
            .ok_or_else(|| de::Error::invalid_length(1, &self))?;
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        Ok((period, tvl))
    }
}

struct PortfolioTupleSeed;

impl<'de> DeserializeSeed<'de> for PortfolioTupleSeed {
    type Value = (SmolStr, Option<Decimal>);

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_seq(PortfolioTupleVisitor)
    }
}

struct LatestTvlPortfolioVisitor;

impl<'de> Visitor<'de> for LatestTvlPortfolioVisitor {
    type Value = Option<Decimal>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a vault portfolio array")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut day_tvl = None;
        let mut fallback_tvl = None;
        while let Some((period, tvl)) = seq.next_element_seed(PortfolioTupleSeed)? {
            if let Some(val) = tvl {
                if period.as_str() == "day" {
                    day_tvl = Some(val);
                } else if fallback_tvl.is_none() {
                    fallback_tvl = Some(val);
                }
            }
        }
        Ok(day_tvl.or(fallback_tvl))
    }
}

fn deserialize_latest_tvl_portfolio<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Decimal>, D::Error> {
    deserializer.deserialize_seq(LatestTvlPortfolioVisitor)
}

#[derive(Deserialize)]
pub(crate) struct WireVaultRelationshipData {
    #[serde(default, rename = "childAddresses")]
    pub child_addresses: Vec<SmolStr>,
    #[serde(default, rename = "parent")]
    pub parent: Option<SmolStr>,
}

#[derive(Deserialize)]
pub(crate) struct WireVaultRelationship {
    #[serde(rename = "type")]
    pub kind: SmolStr,
    #[serde(default, rename = "data")]
    pub data: Option<WireVaultRelationshipData>,
}

#[derive(Deserialize)]
pub(crate) struct WireVaultDetails {
    #[serde(rename = "vaultAddress")]
    pub vault_address: SmolStr,
    #[serde(rename = "name")]
    pub name: SmolStr,
    #[serde(rename = "leader")]
    pub leader: SmolStr,
    #[serde(default, rename = "description")]
    pub description: SmolStr,
    #[serde(default, rename = "apr")]
    pub apr: WireNumDecimal,
    #[serde(default, rename = "leaderFraction")]
    pub leader_fraction: WireNumDecimal,
    #[serde(default, rename = "leaderCommission")]
    pub leader_commission: WireNumDecimal,
    #[serde(default, rename = "maxDistributable")]
    pub max_distributable: WireNumDecimal,
    #[serde(default, rename = "maxWithdrawable")]
    pub max_withdrawable: WireNumDecimal,
    #[serde(
        default,
        rename = "portfolio",
        deserialize_with = "deserialize_latest_tvl_portfolio"
    )]
    pub tvl: Option<Decimal>,
    #[serde(
        default,
        rename = "followers",
        deserialize_with = "deserialize_seq_count"
    )]
    pub follower_count: u32,
    #[serde(default, rename = "isClosed")]
    pub is_closed: bool,
    #[serde(default, rename = "allowDeposits")]
    pub allow_deposits: bool,
    #[serde(default, rename = "alwaysCloseOnWithdraw")]
    pub always_close_on_withdraw: bool,
    #[serde(default, rename = "relationship")]
    pub relationship: Option<WireVaultRelationship>,
}

#[derive(Deserialize)]
pub(crate) struct WireSubAccount {
    #[serde(default, rename = "name")]
    pub name: SmolStr,
    #[serde(rename = "subAccountUser")]
    pub sub_account_user: SmolStr,
    #[serde(rename = "master")]
    pub master: SmolStr,
    #[serde(rename = "clearinghouseState")]
    pub clearinghouse_state: WireClearinghouseState,
    #[serde(rename = "spotState")]
    pub spot_state: WireSpotClearinghouseState,
}

#[derive(Deserialize)]
pub(crate) struct WireUserRoleData {
    #[serde(default, rename = "master")]
    pub master: Option<SmolStr>,
    #[serde(default, rename = "user")]
    pub user: Option<SmolStr>,
}

#[derive(Deserialize)]
pub(crate) struct WireUserRole {
    #[serde(rename = "role")]
    pub role: SmolStr,
    #[serde(default, rename = "data")]
    pub data: Option<WireUserRoleData>,
}

#[derive(Deserialize)]
pub(crate) struct WireDailyUserVlm {
    #[serde(rename = "date")]
    pub date: SmolStr,
    #[serde(rename = "userCross")]
    pub user_cross: WireDecimal,
    #[serde(rename = "userAdd")]
    pub user_add: WireDecimal,
    #[serde(rename = "exchange")]
    pub exchange: WireDecimal,
}

#[derive(Deserialize)]
pub(crate) struct WireVipTier {
    #[serde(rename = "ntlCutoff")]
    pub ntl_cutoff: WireDecimal,
}

#[derive(Default, Deserialize)]
pub(crate) struct WireFeeTiers {
    #[serde(default, rename = "vip")]
    pub vip: Vec<WireVipTier>,
}

#[derive(Default, Deserialize)]
pub(crate) struct WireFeeSchedule {
    #[serde(default, rename = "tiers")]
    pub tiers: WireFeeTiers,
}

#[derive(Deserialize)]
pub(crate) struct WireStakingDiscount {
    #[serde(rename = "bpsOfMaxSupply")]
    pub bps_of_max_supply: WireDecimal,
    #[serde(rename = "discount")]
    pub discount: WireDecimal,
}

#[derive(Deserialize)]
pub(crate) struct WireStakingLink {
    #[serde(rename = "type")]
    pub kind: SmolStr,
    #[serde(default, rename = "stakingUser")]
    pub staking_user: Option<SmolStr>,
    #[serde(default, rename = "tradingUser")]
    pub trading_user: Option<SmolStr>,
    #[serde(default, rename = "peer")]
    pub peer: Option<SmolStr>,
}

#[derive(Deserialize)]
pub(crate) struct WireUserFees {
    #[serde(default, rename = "dailyUserVlm")]
    pub daily_user_vlm: Vec<WireDailyUserVlm>,
    #[serde(default, rename = "feeSchedule")]
    pub fee_schedule: Option<WireFeeSchedule>,
    #[serde(default, rename = "userCrossRate")]
    pub user_cross_rate: Option<WireDecimal>,
    #[serde(default, rename = "userAddRate")]
    pub user_add_rate: Option<WireDecimal>,
    #[serde(default, rename = "userSpotCrossRate")]
    pub user_spot_cross_rate: Option<WireDecimal>,
    #[serde(default, rename = "userSpotAddRate")]
    pub user_spot_add_rate: Option<WireDecimal>,
    #[serde(default, rename = "activeReferralDiscount")]
    pub active_referral_discount: Option<WireDecimal>,
    #[serde(default, rename = "activeStakingDiscount")]
    pub active_staking_discount: Option<WireStakingDiscount>,
    #[serde(default, rename = "stakingLink")]
    pub staking_link: Option<WireStakingLink>,
}

#[derive(Deserialize)]
pub(crate) struct WireTwapState {
    #[serde(rename = "coin")]
    pub coin: SmolStr,
    #[serde(rename = "user")]
    pub user: SmolStr,
    #[serde(rename = "side")]
    pub side: WireTradeSide,
    #[serde(rename = "sz")]
    pub sz: WireDecimal,
    #[serde(rename = "executedSz")]
    pub executed_sz: WireDecimal,
    #[serde(rename = "executedNtl")]
    pub executed_ntl: WireDecimal,
    #[serde(rename = "minutes")]
    pub minutes: u32,
    #[serde(default, rename = "reduceOnly")]
    pub reduce_only: bool,
    #[serde(default, rename = "randomize")]
    pub randomize: bool,
    #[serde(rename = "timestamp")]
    pub timestamp: UnixMillis,
}

#[derive(Deserialize)]
pub(crate) struct WireTwapStatus {
    #[serde(rename = "status")]
    pub status: SmolStr,
    #[serde(default, rename = "description")]
    pub description: Option<SmolStr>,
}

#[derive(Deserialize)]
pub(crate) struct WireTwapHistoryEntry {
    #[serde(rename = "state")]
    pub state: WireTwapState,
    #[serde(rename = "status")]
    pub status: WireTwapStatus,
    #[serde(rename = "time")]
    pub time: i64,
}

#[derive(Serialize)]
pub(crate) struct WsSubMessage<T: Serialize> {
    #[serde(rename = "method")]
    pub method: &'static str,
    #[serde(rename = "subscription")]
    pub subscription: T,
}

#[derive(Serialize)]
pub(crate) struct WsCandleSub<'a> {
    #[serde(rename = "type")]
    pub kind: &'static str,
    #[serde(rename = "coin")]
    pub coin: &'a str,
    #[serde(rename = "interval")]
    pub interval: &'a str,
}

#[derive(Serialize)]
pub(crate) struct WsCoinSub<'a> {
    #[serde(rename = "type")]
    pub kind: &'static str,
    #[serde(rename = "coin")]
    pub coin: &'a str,
}

#[derive(Serialize)]
pub(crate) struct WsUserSub<'a> {
    #[serde(rename = "type")]
    pub kind: &'static str,
    #[serde(rename = "user")]
    pub user: &'a str,
}

#[derive(Serialize)]
pub(crate) struct WsOpenOrdersSub<'a> {
    #[serde(rename = "type")]
    pub kind: &'static str,
    #[serde(rename = "user")]
    pub user: &'a str,
    #[serde(rename = "dex", skip_serializing_if = "Option::is_none")]
    pub dex: Option<&'a str>,
}

#[derive(Serialize)]
pub(crate) struct WsSimpleSub {
    #[serde(rename = "type")]
    pub kind: &'static str,
}

#[derive(Deserialize)]
pub(crate) struct WsChannelHeader {
    #[serde(rename = "channel")]
    pub channel: SmolStr,
}

#[derive(Deserialize)]
struct WsEnvelope<T> {
    #[serde(rename = "data")]
    data: T,
}

#[derive(Deserialize)]
struct WsEnvelopeRaw<'a> {
    #[serde(borrow, rename = "channel")]
    channel: Cow<'a, str>,
    #[serde(borrow, rename = "data")]
    data: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct WsEnvelopeBorrowedStr<'a> {
    #[serde(borrow, rename = "data")]
    data: Cow<'a, str>,
}

fn skip_json_ws(bytes: &[u8], mut idx: usize) -> usize {
    while let Some(&b) = bytes.get(idx) {
        if matches!(b, b' ' | b'\t' | b'\n' | b'\r') {
            idx += 1;
        } else {
            break;
        }
    }
    idx
}

fn parse_simple_json_string(text: &str, idx: usize) -> Option<(&str, usize)> {
    let bytes = text.as_bytes();
    if *bytes.get(idx)? != b'"' {
        return None;
    }
    let start = idx + 1;
    let mut end = start;
    while let Some(&b) = bytes.get(end) {
        if b == b'"' {
            return Some((text.get(start..end)?, end + 1));
        }
        if b == b'\\' || b < 0x20 {
            return None;
        }
        end += 1;
    }
    None
}

fn skip_simple_json_primitive(bytes: &[u8], mut idx: usize) -> Option<usize> {
    let &first = bytes.get(idx)?;
    if first == b'"' {
        idx += 1;
        while let Some(&b) = bytes.get(idx) {
            if b == b'"' {
                return Some(idx + 1);
            }
            if b == b'\\' || b < 0x20 {
                return None;
            }
            idx += 1;
        }
        return None;
    }
    if matches!(first, b'{' | b'[') {
        return None;
    }
    while let Some(&b) = bytes.get(idx) {
        if matches!(b, b',' | b'}' | b' ' | b'\t' | b'\n' | b'\r') {
            return Some(idx);
        }
        idx += 1;
    }
    None
}

pub(crate) fn extract_ws_channel(text: &str) -> Option<&str> {
    let bytes = text.as_bytes();
    let mut i = skip_json_ws(bytes, 0);
    if *bytes.get(i)? != b'{' {
        return None;
    }
    i = skip_json_ws(bytes, i + 1);
    let key_prefix = br#""channel""#;
    if !bytes.get(i..)?.starts_with(key_prefix) {
        return None;
    }
    i = skip_json_ws(bytes, i + key_prefix.len());
    if *bytes.get(i)? != b':' {
        return None;
    }
    i = skip_json_ws(bytes, i + 1);
    let (channel, end_quote) = parse_simple_json_string(text, i)?;
    let after = skip_json_ws(bytes, end_quote);
    match bytes.get(after) {
        Some(b',' | b'}') => Some(channel),
        _ => None,
    }
}

pub(crate) fn extract_ws_data_str_field<'a>(text: &'a str, field: &str) -> Option<&'a str> {
    let bytes = text.as_bytes();
    let mut i = skip_json_ws(bytes, 0);
    if *bytes.get(i)? != b'{' {
        return None;
    }
    i = skip_json_ws(bytes, i + 1);
    let (k1, next) = parse_simple_json_string(text, i)?;
    if k1 != "channel" {
        return None;
    }
    i = skip_json_ws(bytes, next);
    if *bytes.get(i)? != b':' {
        return None;
    }
    i = skip_json_ws(bytes, i + 1);
    let (_, after_ch) = parse_simple_json_string(text, i)?;
    i = skip_json_ws(bytes, after_ch);
    if *bytes.get(i)? != b',' {
        return None;
    }
    i = skip_json_ws(bytes, i + 1);
    let (k2, after_k2) = parse_simple_json_string(text, i)?;
    if k2 != "data" {
        return None;
    }
    i = skip_json_ws(bytes, after_k2);
    if *bytes.get(i)? != b':' {
        return None;
    }
    i = skip_json_ws(bytes, i + 1);
    if *bytes.get(i)? != b'{' {
        return None;
    }
    i = skip_json_ws(bytes, i + 1);
    while let Some(&b) = bytes.get(i) {
        if b == b'}' {
            return None;
        }
        let (key, after_key) = parse_simple_json_string(text, i)?;
        i = skip_json_ws(bytes, after_key);
        if *bytes.get(i)? != b':' {
            return None;
        }
        i = skip_json_ws(bytes, i + 1);
        if key == field {
            let (val, _) = parse_simple_json_string(text, i)?;
            return Some(val);
        }
        i = skip_simple_json_primitive(bytes, i)?;
        i = skip_json_ws(bytes, i);
        match bytes.get(i) {
            Some(b',') => i = skip_json_ws(bytes, i + 1),
            Some(b'}') => return None,
            _ => return None,
        }
    }
    None
}

pub(crate) fn matches_ws_channel(text: &str, expected: &[&str]) -> bool {
    if let Some(channel) = extract_ws_channel(text) {
        return expected.contains(&channel);
    }
    serde_json::from_str::<WsChannelHeader>(text)
        .is_ok_and(|hdr| expected.contains(&hdr.channel.as_str()))
}

pub(crate) fn ws_filter_channel_and_coin(
    text: &str,
    expected: &[&str],
    field: &str,
    target_coin: &str,
) -> bool {
    if !matches_ws_channel(text, expected) {
        return false;
    }
    if let Some(val) = extract_ws_data_str_field(text, field) {
        return val == target_coin;
    }
    if target_coin.is_empty() || text.contains("\\u") {
        return true;
    }
    text.contains(target_coin)
}

fn contains_ascii_icase(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty()
        && haystack
            .windows(needle.len())
            .any(|win| win.eq_ignore_ascii_case(needle))
}

pub(crate) fn ws_filter_channel_and_user(
    text: &str,
    expected: &[&str],
    expected_user_hex: &str,
    user_optional: bool,
) -> bool {
    if !matches_ws_channel(text, expected) {
        return false;
    }
    if let Some(val) = extract_ws_data_str_field(text, "user") {
        return val.eq_ignore_ascii_case(expected_user_hex);
    }
    if user_optional || text.contains("\\u") {
        return true;
    }
    contains_ascii_icase(text.as_bytes(), expected_user_hex.as_bytes())
}

fn ws_filter_channel_user_dex(
    text: &str,
    channel: &str,
    expected_user_hex: &str,
    expected_dex: Option<&str>,
) -> bool {
    if !matches_ws_channel(text, &[channel]) {
        return false;
    }
    if let Some(val) = extract_ws_data_str_field(text, "user") {
        if !val.eq_ignore_ascii_case(expected_user_hex) {
            return false;
        }
    } else if !text.contains("\\u")
        && text.contains(r#""user""#)
        && !contains_ascii_icase(text.as_bytes(), expected_user_hex.as_bytes())
    {
        return false;
    }
    if let Some(dex_val) = extract_ws_data_str_field(text, "dex") {
        let frame_dex = (!dex_val.is_empty()).then_some(dex_val);
        return frame_dex == expected_dex;
    }
    if let Some(dex) = expected_dex
        && !text.contains("\\u")
        && !text.contains(dex)
    {
        return false;
    }
    true
}

pub(crate) fn ws_filter_open_orders(
    text: &str,
    expected_user_hex: &str,
    expected_dex: Option<&str>,
) -> bool {
    ws_filter_channel_user_dex(text, "openOrders", expected_user_hex, expected_dex)
}

pub(crate) fn ws_filter_twap_states(
    text: &str,
    expected_user_hex: &str,
    expected_dex: Option<&str>,
) -> bool {
    ws_filter_channel_user_dex(text, "twapStates", expected_user_hex, expected_dex)
}

pub(crate) enum WsDecodeResult<T> {
    WrongChannel,
    Decoded(T),
    Malformed,
}

pub(crate) fn decode_ws_channel_checked<T: DeserializeOwned>(
    text: &str,
    expected: &[&str],
) -> WsDecodeResult<T> {
    if let Some(channel) = extract_ws_channel(text) {
        if !expected.contains(&channel) {
            return WsDecodeResult::WrongChannel;
        }
        return match serde_json::from_str::<WsEnvelope<T>>(text) {
            Ok(env) => WsDecodeResult::Decoded(env.data),
            Err(_) => WsDecodeResult::Malformed,
        };
    }
    let Ok(raw) = serde_json::from_str::<WsEnvelopeRaw<'_>>(text) else {
        return WsDecodeResult::Malformed;
    };
    if !expected.contains(&raw.channel.as_ref()) {
        return WsDecodeResult::WrongChannel;
    }
    let Some(data) = raw.data else {
        return WsDecodeResult::Malformed;
    };
    match serde_json::from_str::<T>(data.get()) {
        Ok(decoded) => WsDecodeResult::Decoded(decoded),
        Err(_) => WsDecodeResult::Malformed,
    }
}

pub(crate) fn decode_ws_channel_borrowed_str_checked<'a>(
    text: &'a str,
    expected: &[&str],
) -> WsDecodeResult<Cow<'a, str>> {
    if let Some(channel) = extract_ws_channel(text) {
        if !expected.contains(&channel) {
            return WsDecodeResult::WrongChannel;
        }
        return match serde_json::from_str::<WsEnvelopeBorrowedStr<'a>>(text) {
            Ok(env) => WsDecodeResult::Decoded(env.data),
            Err(_) => WsDecodeResult::Malformed,
        };
    }
    let Ok(raw) = serde_json::from_str::<WsEnvelopeRaw<'a>>(text) else {
        return WsDecodeResult::Malformed;
    };
    if !expected.contains(&raw.channel.as_ref()) {
        return WsDecodeResult::WrongChannel;
    }
    let Some(data) = raw.data else {
        return WsDecodeResult::Malformed;
    };
    match serde_json::from_str::<Cow<'a, str>>(data.get()) {
        Ok(decoded) => WsDecodeResult::Decoded(decoded),
        Err(_) => WsDecodeResult::Malformed,
    }
}

#[derive(Deserialize)]
struct WsUserDexPeek {
    #[serde(default, rename = "data")]
    data: Option<WsUserDexDataPeek>,
}

#[derive(Deserialize)]
struct WsUserDexDataPeek {
    #[serde(default, rename = "user")]
    user: Option<SmolStr>,
    #[serde(default, rename = "dex")]
    dex: Option<SmolStr>,
}

pub(crate) fn ws_frame_targets_other_user(text: &str, expected_user: EvmAddress) -> bool {
    if let Some(raw_user) = extract_ws_data_str_field(text, "user") {
        return EvmAddress::parse_case_insensitive(raw_user)
            .is_ok_and(|addr| addr != expected_user);
    }
    if let Ok(peek) = serde_json::from_str::<WsUserDexPeek>(text)
        && let Some(data) = peek.data
        && let Some(raw_user) = data.user.as_deref()
    {
        return EvmAddress::parse_case_insensitive(raw_user)
            .is_ok_and(|addr| addr != expected_user);
    }
    false
}

pub(crate) fn ws_frame_targets_other_dex(text: &str, expected_dex: Option<&str>) -> bool {
    if let Some(raw_dex) = extract_ws_data_str_field(text, "dex") {
        let frame_dex = (!raw_dex.is_empty()).then_some(raw_dex);
        return frame_dex != expected_dex;
    }
    if let Ok(peek) = serde_json::from_str::<WsUserDexPeek>(text)
        && let Some(data) = peek.data
        && let Some(raw_dex) = data.dex.as_deref()
    {
        let frame_dex = (!raw_dex.is_empty()).then_some(raw_dex);
        return frame_dex != expected_dex;
    }
    false
}

pub(crate) fn decode_ws_channel<T: DeserializeOwned>(text: &str, expected: &[&str]) -> Option<T> {
    match decode_ws_channel_checked(text, expected) {
        WsDecodeResult::Decoded(val) => Some(val),
        WsDecodeResult::WrongChannel | WsDecodeResult::Malformed => None,
    }
}

pub(crate) fn decode_ws_channel_borrowed_str<'a>(
    text: &'a str,
    expected: &[&str],
) -> Option<Cow<'a, str>> {
    match decode_ws_channel_borrowed_str_checked(text, expected) {
        WsDecodeResult::Decoded(val) => Some(val),
        WsDecodeResult::WrongChannel | WsDecodeResult::Malformed => None,
    }
}

#[derive(Deserialize)]
pub(crate) struct WsActiveAssetCtxData {
    #[serde(rename = "coin")]
    pub coin: SmolStr,
    #[serde(rename = "ctx")]
    pub ctx: WireAssetCtx,
}

pub(crate) fn decode_ws_all_mids_for_targets(
    text: &str,
    targets: &[(SmolStr, PredictionLegRef)],
    ts: UnixMillis,
) -> Option<Vec<PredictionSeries>> {
    if let Some(channel) = extract_ws_channel(text) {
        if channel != "allMids" {
            return None;
        }
        let mut de = serde_json::Deserializer::from_str(text);
        let seed = AllMidsEnvelopeSeed { targets, ts };
        return seed.deserialize(&mut de).ok().flatten();
    }
    let raw = serde_json::from_str::<WsEnvelopeRaw<'_>>(text).ok()?;
    if raw.channel.as_ref() != "allMids" {
        return None;
    }
    let data = raw.data?;
    let mut de = serde_json::Deserializer::from_str(data.get());
    let seed = AllMidsDataSeed { targets, ts };
    seed.deserialize(&mut de).ok()
}

struct AllMidsEnvelopeSeed<'a> {
    targets: &'a [(SmolStr, PredictionLegRef)],
    ts: UnixMillis,
}

impl<'de> DeserializeSeed<'de> for AllMidsEnvelopeSeed<'_> {
    type Value = Option<Vec<PredictionSeries>>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for AllMidsEnvelopeSeed<'_> {
    type Value = Option<Vec<PredictionSeries>>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("allMids websocket envelope")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut out = None;
        while let Some(key) = map.next_key::<Cow<'de, str>>()? {
            if key == "data" {
                out = Some(map.next_value_seed(AllMidsDataSeed {
                    targets: self.targets,
                    ts: self.ts,
                })?);
            } else {
                let _ = map.next_value::<IgnoredAny>()?;
            }
        }
        Ok(out)
    }
}

struct AllMidsDataSeed<'a> {
    targets: &'a [(SmolStr, PredictionLegRef)],
    ts: UnixMillis,
}

impl<'de> DeserializeSeed<'de> for AllMidsDataSeed<'_> {
    type Value = Vec<PredictionSeries>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for AllMidsDataSeed<'_> {
    type Value = Vec<PredictionSeries>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("allMids data object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut out = Vec::new();
        while let Some(key) = map.next_key::<Cow<'de, str>>()? {
            if key == "mids" {
                map.next_value_seed(AllMidsMapSeed {
                    targets: self.targets,
                    ts: self.ts,
                    out: &mut out,
                })?;
            } else {
                let _ = map.next_value::<IgnoredAny>()?;
            }
        }
        Ok(out)
    }
}

struct AllMidsMapSeed<'a> {
    targets: &'a [(SmolStr, PredictionLegRef)],
    ts: UnixMillis,
    out: &'a mut Vec<PredictionSeries>,
}

impl<'de> DeserializeSeed<'de> for AllMidsMapSeed<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for AllMidsMapSeed<'_> {
    type Value = ();

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("allMids coin map")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        while let Some(coin) = map.next_key::<Cow<'de, str>>()? {
            let matched = self
                .targets
                .iter()
                .any(|(c, _)| c.as_str() == coin.as_ref());
            if matched {
                let raw_px = map.next_value::<Cow<'de, str>>()?;
                if let Some(probability) = parse_decimal(raw_px.as_ref()) {
                    for (c, leg) in self.targets {
                        if c.as_str() == coin.as_ref() {
                            self.out.push(PredictionSeries {
                                leg: leg.clone(),
                                points: vec![PredictionPricePoint {
                                    timestamp: self.ts,
                                    probability,
                                }],
                                candles: Vec::new(),
                            });
                        }
                    }
                }
            } else {
                let _ = map.next_value::<IgnoredAny>()?;
            }
        }
        Ok(())
    }
}

#[derive(Deserialize)]
pub(crate) struct WsUserFillsData {
    #[serde(default, rename = "isSnapshot")]
    pub is_snapshot: bool,
    #[serde(rename = "user")]
    pub user: SmolStr,
    #[serde(rename = "fills")]
    pub fills: Vec<WireUserFill>,
}

#[derive(Deserialize)]
pub(crate) struct WsUserLedgerData {
    #[serde(default, rename = "isSnapshot")]
    pub is_snapshot: bool,
    #[serde(rename = "user")]
    pub user: SmolStr,
    #[serde(rename = "nonFundingLedgerUpdates")]
    pub updates: Vec<WireLedgerUpdate>,
}

#[derive(Deserialize)]
pub(crate) struct WsAllDexsClearinghouseStateData {
    #[serde(rename = "user")]
    pub user: SmolStr,
    #[serde(default, rename = "clearinghouseStates")]
    pub clearinghouse_states: Vec<(SmolStr, WireClearinghouseState)>,
}

#[derive(Deserialize)]
pub(crate) struct WsSpotStateData {
    #[serde(default, rename = "user")]
    pub user: Option<SmolStr>,
    #[serde(default, rename = "spotState")]
    pub spot_state: Option<WireSpotClearinghouseState>,
    #[serde(default, rename = "balances")]
    pub balances: Option<Vec<WireSpotBalance>>,
    #[serde(default, rename = "portfolioMarginEnabled")]
    pub portfolio_margin_enabled: bool,
    #[serde(default, rename = "portfolioMarginRatio")]
    pub portfolio_margin_ratio: Option<WireDecimal>,
    #[serde(default, rename = "tokenToAvailableAfterMaintenance")]
    pub token_to_available_after_maintenance: Vec<(u32, WireDecimal)>,
}

#[derive(Deserialize)]
pub(crate) struct WsOpenOrdersData {
    #[serde(default, rename = "user")]
    pub user: Option<SmolStr>,
    #[serde(default, rename = "dex")]
    pub dex: Option<SmolStr>,
    #[serde(default, rename = "orders")]
    pub orders: Vec<WireOpenOrder>,
}

#[derive(Deserialize)]
pub(crate) struct WsTwapStatesData {
    #[serde(default, rename = "dex")]
    pub dex: Option<SmolStr>,
    #[serde(default, rename = "user")]
    pub user: Option<SmolStr>,
    #[serde(default, rename = "states")]
    pub states: Vec<(u64, WireTwapState)>,
}

#[derive(Deserialize)]
pub(crate) struct WsUserTwapHistoryData {
    #[serde(default, rename = "isSnapshot")]
    pub is_snapshot: bool,
    #[serde(rename = "user")]
    pub user: SmolStr,
    #[serde(default, rename = "history")]
    pub history: Vec<WireTwapHistoryEntry>,
}

pub(crate) enum WireWsFundingItem {
    Nested(WireFundingLedgerEntry),
    Flat {
        time: UnixMillis,
        hash: Option<SmolStr>,
        coin: SmolStr,
        usdc: WireDecimal,
        szi: WireDecimal,
        funding_rate: WireDecimal,
    },
}

struct WireWsFundingItemVisitor;

impl<'de> Visitor<'de> for WireWsFundingItemVisitor {
    type Value = WireWsFundingItem;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a nested or flat hyperliquid funding item")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut time: Option<UnixMillis> = None;
        let mut hash: Option<SmolStr> = None;
        let mut delta: Option<WireFundingDelta> = None;
        let mut coin: Option<SmolStr> = None;
        let mut usdc: Option<WireDecimal> = None;
        let mut szi: Option<WireDecimal> = None;
        let mut funding_rate: Option<WireDecimal> = None;

        while let Some(key) = map.next_key::<Cow<'de, str>>()? {
            match key.as_ref() {
                "time" => time = Some(map.next_value()?),
                "hash" => hash = map.next_value()?,
                "delta" => delta = Some(map.next_value()?),
                "coin" => coin = Some(map.next_value()?),
                "usdc" => usdc = Some(map.next_value()?),
                "szi" => szi = Some(map.next_value()?),
                "fundingRate" => funding_rate = Some(map.next_value()?),
                _ => {
                    let _ = map.next_value::<IgnoredAny>()?;
                }
            }
        }

        let time = time.ok_or_else(|| de::Error::missing_field("time"))?;
        if let Some(delta) = delta {
            return Ok(WireWsFundingItem::Nested(WireFundingLedgerEntry {
                time,
                hash,
                delta,
            }));
        }
        Ok(WireWsFundingItem::Flat {
            time,
            hash,
            coin: coin.ok_or_else(|| de::Error::missing_field("coin"))?,
            usdc: usdc.ok_or_else(|| de::Error::missing_field("usdc"))?,
            szi: szi.ok_or_else(|| de::Error::missing_field("szi"))?,
            funding_rate: funding_rate.ok_or_else(|| de::Error::missing_field("fundingRate"))?,
        })
    }
}

impl<'de> Deserialize<'de> for WireWsFundingItem {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(WireWsFundingItemVisitor)
    }
}

#[derive(Deserialize)]
pub(crate) struct WsUserFundingsData {
    #[serde(default, rename = "isSnapshot")]
    pub is_snapshot: bool,
    #[serde(rename = "user")]
    pub user: SmolStr,
    #[serde(default, rename = "fundings")]
    pub fundings: Vec<WireWsFundingItem>,
}

#[derive(Deserialize)]
pub(crate) struct WsUserTwapSliceFillsData {
    #[serde(default, rename = "isSnapshot")]
    pub is_snapshot: bool,
    #[serde(rename = "user")]
    pub user: SmolStr,
    #[serde(default, rename = "twapSliceFills")]
    pub twap_slice_fills: Vec<WireTwapSliceFill>,
}

#[derive(Clone, Copy, Default)]
pub(crate) enum PatchField {
    #[default]
    Absent,
    Null,
    Value(Decimal),
    Invalid,
}

struct PatchFieldVisitor;

impl<'de> Visitor<'de> for PatchFieldVisitor {
    type Value = PatchField;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a decimal string or null")
    }

    fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(PatchField::Null)
    }

    fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_str(self)
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
        Ok(match parse_decimal(value) {
            Some(dec) => PatchField::Value(dec),
            None => PatchField::Invalid,
        })
    }
}

fn deserialize_patch_field<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<PatchField, D::Error> {
    deserializer.deserialize_option(PatchFieldVisitor)
}

#[derive(Clone, Copy, Deserialize)]
pub(crate) struct WireFastAssetCtxPatch {
    #[serde(
        default,
        rename = "markPx",
        deserialize_with = "deserialize_patch_field"
    )]
    pub mark_px: PatchField,
    #[serde(
        default,
        rename = "midPx",
        deserialize_with = "deserialize_patch_field"
    )]
    pub mid_px: PatchField,
}

#[derive(Default)]
pub(crate) struct FastAssetCtxDecoder {
    compressed_buf: Vec<u8>,
    inflate_buf: Vec<u8>,
}

impl FastAssetCtxDecoder {
    pub(crate) fn decode_each<F>(
        &mut self,
        encoded: &str,
        max_bytes: usize,
        mut on_entry: F,
    ) -> Result<(), MarketError>
    where
        F: FnMut(&str, WireFastAssetCtxPatch),
    {
        self.compressed_buf.clear();
        STANDARD
            .decode_vec(encoded.as_bytes(), &mut self.compressed_buf)
            .map_err(|_| MarketError::Protocol {
                reason: SmolStr::new_static("invalid fastAssetCtxs base64"),
            })?;
        self.inflate_buf.clear();
        let mut decoder = DeflateDecoder::new(self.compressed_buf.as_slice());
        decoder
            .by_ref()
            .take((max_bytes + 1) as u64)
            .read_to_end(&mut self.inflate_buf)
            .map_err(|_| MarketError::Protocol {
                reason: SmolStr::new_static("invalid fastAssetCtxs deflate stream"),
            })?;
        if self.inflate_buf.len() > max_bytes {
            self.shrink_oversized();
            return Err(MarketError::Protocol {
                reason: SmolStr::new_static("fastAssetCtxs payload exceeds size limit"),
            });
        }
        let mut de = serde_json::Deserializer::from_slice(&self.inflate_buf);
        let res = FastAssetCtxMapSeed {
            on_entry: &mut on_entry,
        }
        .deserialize(&mut de)
        .and_then(|()| de.end())
        .map_err(|err| MarketError::Protocol {
            reason: format_smolstr!("hyperliquid fastAssetCtxs decode: {err}"),
        });
        self.shrink_oversized();
        res
    }

    fn shrink_oversized(&mut self) {
        if self.compressed_buf.capacity() > MAX_RETAINED_SCRATCH_CAP {
            self.compressed_buf.clear();
            self.compressed_buf.shrink_to(MAX_RETAINED_SCRATCH_CAP);
        }
        if self.inflate_buf.capacity() > MAX_RETAINED_SCRATCH_CAP {
            self.inflate_buf.clear();
            self.inflate_buf.shrink_to(MAX_RETAINED_SCRATCH_CAP);
        }
    }
}

struct FastAssetCtxMapSeed<'a, F> {
    on_entry: &'a mut F,
}

impl<'de, F> DeserializeSeed<'de> for FastAssetCtxMapSeed<'_, F>
where
    F: FnMut(&str, WireFastAssetCtxPatch),
{
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_map(self)
    }
}

impl<'de, F> Visitor<'de> for FastAssetCtxMapSeed<'_, F>
where
    F: FnMut(&str, WireFastAssetCtxPatch),
{
    type Value = ();

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("fastAssetCtxs coin map")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        while let Some(coin) = map.next_key::<Cow<'de, str>>()? {
            let patch = map.next_value::<WireFastAssetCtxPatch>()?;
            (self.on_entry)(coin.as_ref(), patch);
        }
        Ok(())
    }
}

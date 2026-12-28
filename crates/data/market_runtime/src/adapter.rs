use std::sync::Arc;

use config::{hub::VenuesSnapshot, secret::SecretStore};
use data_core::{
    address::EvmAddress,
    download::BoxFuture,
    stream::{DataStream, StreamCloseReason},
    time::UnixMillis,
};
use market_model::{
    error::MarketError,
    hyperliquid::{
        HyperliquidBorrowLendUserState, HyperliquidDelegation, HyperliquidDelegatorReward,
        HyperliquidDelegatorSummary, HyperliquidFundingEvent, HyperliquidHistoricalOrder,
        HyperliquidLedgerEvent, HyperliquidOpenOrder, HyperliquidPage, HyperliquidPerpetualState,
        HyperliquidPortfolio, HyperliquidSpotPair, HyperliquidSpotState, HyperliquidSubAccount,
        HyperliquidTwapSliceFill, HyperliquidUserAbstraction, HyperliquidUserFees,
        HyperliquidUserFill, HyperliquidUserRole, HyperliquidVaultDetails, HyperliquidVaultEquity,
        HyperliquidWalletUpdate,
    },
    instrument::{ListingInfo, ListingKey},
    market::{
        Adjustment, Candle, CandleQuery, EquitySnapshot, ForceOrder, LongShortRatioPoint,
        MarketTrade, OpenInterestPoint, OrderBookSnapshot, OrderBookUpdate, PerpMarketSnapshot,
        StatsQuery, TakerVolumePoint, Ticker, TimeFrame,
    },
    prediction::{
        PredictionEventDetail, PredictionEventRef, PredictionEventsPage, PredictionEventsQuery,
        PredictionLegRef, PredictionOrderBook, PredictionOrderBookUpdate, PredictionRange,
        PredictionSeries, PredictionTrade,
    },
    venue::{CapabilityId, LONGBRIDGE_US, ScopeDescriptor, VenueId, VenueRoute},
};
use smol_str::SmolStr;
use tokio::{runtime::Handle, sync::watch};
use tokio_util::sync::CancellationToken;
use transport::{hub::TransportHub, proxy::router::RouteKey};
use url::Url;

use crate::ws_pool::WsConnectionPool;

#[derive(Clone)]
pub struct VenueContext {
    pub runtime: Handle,
    pub transport: Arc<TransportHub>,
    pub ws_pool: Arc<WsConnectionPool>,
    pub venues_config: watch::Receiver<Arc<VenuesSnapshot>>,
    pub secrets: Arc<dyn SecretStore>,
}

#[derive(Clone, Debug, Default)]
pub struct LoadedCatalog {
    pub scopes: Vec<ScopeDescriptor>,
    pub listings: Vec<ListingInfo>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VenueProbeTarget {
    pub route_key: RouteKey,
    pub url: Url,
    pub label: SmolStr,
    pub short_label: SmolStr,
}

pub trait VenueAdapter: Send + Sync {
    fn venue_id(&self) -> VenueId;

    fn probe_target(&self, _ctx: &VenueContext) -> Option<VenueProbeTarget> {
        None
    }

    fn load_catalog<'a>(
        &'a self,
        ctx: &'a VenueContext,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<LoadedCatalog, MarketError>>;

    fn disconnect(&self);

    fn on_proxy_changed(&self, _ctx: &VenueContext) -> bool {
        false
    }

    fn on_venue_config_changed(&self, _ctx: &VenueContext, _reason: StreamCloseReason) {}

    fn supported_timeframes(&self, route: &VenueRoute) -> Result<Vec<TimeFrame>, MarketError>;
    fn supported_adjustments(&self, route: &VenueRoute) -> Result<Vec<Adjustment>, MarketError>;
    fn order_book_depth(&self, route: &VenueRoute) -> Result<u16, MarketError>;

    fn market_feed(&self) -> Option<&dyn MarketFeedAdapter>;
    fn perp_stats(&self) -> Option<&dyn PerpStatsAdapter>;
    fn prediction_feed(&self) -> Option<&dyn PredictionAdapter>;
    fn hyperliquid_wallet(&self) -> Option<&dyn HyperliquidWalletAdapter>;
}

pub trait MarketFeedAdapter: Send + Sync {
    fn candles<'a>(
        &'a self,
        ctx: &'a VenueContext,
        query: CandleQuery,
    ) -> BoxFuture<'a, Result<Vec<Candle>, MarketError>>;

    fn subscribe_candles<'a>(
        &'a self,
        ctx: &'a VenueContext,
        listing: ListingKey,
        timeframe: TimeFrame,
        adjustment: Adjustment,
    ) -> BoxFuture<'a, Result<DataStream<Candle>, MarketError>>;

    fn order_book<'a>(
        &'a self,
        ctx: &'a VenueContext,
        listing: ListingKey,
        depth: u16,
    ) -> BoxFuture<'a, Result<OrderBookSnapshot, MarketError>>;

    fn subscribe_order_book<'a>(
        &'a self,
        ctx: &'a VenueContext,
        listing: ListingKey,
        depth: u16,
    ) -> BoxFuture<'a, Result<DataStream<OrderBookUpdate>, MarketError>>;

    fn trades<'a>(
        &'a self,
        ctx: &'a VenueContext,
        listing: ListingKey,
        limit: usize,
    ) -> BoxFuture<'a, Result<Vec<MarketTrade>, MarketError>>;

    fn subscribe_trades<'a>(
        &'a self,
        ctx: &'a VenueContext,
        listing: ListingKey,
    ) -> BoxFuture<'a, Result<DataStream<MarketTrade>, MarketError>>;

    fn subscribe_force_orders<'a>(
        &'a self,
        ctx: &'a VenueContext,
        route: VenueRoute,
    ) -> BoxFuture<'a, Result<DataStream<ForceOrder>, MarketError>>;

    fn ticker<'a>(
        &'a self,
        ctx: &'a VenueContext,
        listing: ListingKey,
    ) -> BoxFuture<'a, Result<Ticker, MarketError>>;

    fn all_tickers<'a>(
        &'a self,
        ctx: &'a VenueContext,
        route: VenueRoute,
    ) -> BoxFuture<'a, Result<Vec<Ticker>, MarketError>>;

    fn all_perp_snapshots<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        route: VenueRoute,
    ) -> BoxFuture<'a, Result<Vec<PerpMarketSnapshot>, MarketError>> {
        Box::pin(async move {
            Err(MarketError::unsupported_capability(
                route,
                CapabilityId::PerpSnapshots,
            ))
        })
    }

    fn batch_equity_snapshots<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        listings: Vec<ListingKey>,
    ) -> BoxFuture<'a, Result<Vec<EquitySnapshot>, MarketError>> {
        Box::pin(async move {
            let route = listings
                .first()
                .map(|key| key.route.clone())
                .unwrap_or_else(|| VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US));
            Err(MarketError::unsupported_capability(
                route,
                CapabilityId::BatchEquitySnapshots,
            ))
        })
    }

    fn subscribe_ticker<'a>(
        &'a self,
        ctx: &'a VenueContext,
        listing: ListingKey,
    ) -> BoxFuture<'a, Result<DataStream<Ticker>, MarketError>>;
}

pub trait PerpStatsAdapter: Send + Sync {
    fn open_interest<'a>(
        &'a self,
        ctx: &'a VenueContext,
        query: StatsQuery,
    ) -> BoxFuture<'a, Result<Vec<OpenInterestPoint>, MarketError>>;

    fn top_trader_account_ratio<'a>(
        &'a self,
        ctx: &'a VenueContext,
        query: StatsQuery,
    ) -> BoxFuture<'a, Result<Vec<LongShortRatioPoint>, MarketError>>;

    fn top_trader_position_ratio<'a>(
        &'a self,
        ctx: &'a VenueContext,
        query: StatsQuery,
    ) -> BoxFuture<'a, Result<Vec<LongShortRatioPoint>, MarketError>>;

    fn long_short_account_ratio<'a>(
        &'a self,
        ctx: &'a VenueContext,
        query: StatsQuery,
    ) -> BoxFuture<'a, Result<Vec<LongShortRatioPoint>, MarketError>>;

    fn taker_volume<'a>(
        &'a self,
        ctx: &'a VenueContext,
        query: StatsQuery,
    ) -> BoxFuture<'a, Result<Vec<TakerVolumePoint>, MarketError>>;
}

pub trait PredictionAdapter: Send + Sync {
    fn prediction_events<'a>(
        &'a self,
        ctx: &'a VenueContext,
        query: PredictionEventsQuery,
    ) -> BoxFuture<'a, Result<PredictionEventsPage, MarketError>>;

    fn prediction_event<'a>(
        &'a self,
        ctx: &'a VenueContext,
        event: PredictionEventRef,
    ) -> BoxFuture<'a, Result<PredictionEventDetail, MarketError>>;

    fn prediction_series<'a>(
        &'a self,
        ctx: &'a VenueContext,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        range: PredictionRange,
    ) -> BoxFuture<'a, Result<Vec<PredictionSeries>, MarketError>>;

    fn subscribe_prediction_series<'a>(
        &'a self,
        ctx: &'a VenueContext,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
    ) -> BoxFuture<'a, Result<DataStream<Vec<PredictionSeries>>, MarketError>>;

    fn prediction_order_book<'a>(
        &'a self,
        ctx: &'a VenueContext,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'a, Result<PredictionOrderBook, MarketError>>;

    fn subscribe_prediction_order_book<'a>(
        &'a self,
        ctx: &'a VenueContext,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'a, Result<DataStream<Vec<PredictionOrderBookUpdate>>, MarketError>>;

    fn prediction_trades<'a>(
        &'a self,
        ctx: &'a VenueContext,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
        limit: usize,
    ) -> BoxFuture<'a, Result<Vec<PredictionTrade>, MarketError>>;

    fn subscribe_prediction_trades<'a>(
        &'a self,
        ctx: &'a VenueContext,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'a, Result<DataStream<Vec<PredictionTrade>>, MarketError>>;
}

pub trait HyperliquidWalletAdapter: Send + Sync {
    fn spot_state<'a>(
        &'a self,
        ctx: &'a VenueContext,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<HyperliquidSpotState, MarketError>>;

    fn perpetual_state<'a>(
        &'a self,
        ctx: &'a VenueContext,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<HyperliquidPerpetualState, MarketError>>;

    fn spot_pairs<'a>(
        &'a self,
        ctx: &'a VenueContext,
        route: VenueRoute,
    ) -> BoxFuture<'a, Result<Vec<HyperliquidSpotPair>, MarketError>>;

    fn open_orders<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<Vec<HyperliquidOpenOrder>, MarketError>>;

    fn historical_orders<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<HyperliquidPage<HyperliquidHistoricalOrder>, MarketError>>;

    fn user_fills<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
        aggregate_by_time: bool,
    ) -> BoxFuture<'a, Result<HyperliquidPage<HyperliquidUserFill>, MarketError>>;

    fn user_fills_by_time<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
        start: UnixMillis,
        end: UnixMillis,
    ) -> BoxFuture<'a, Result<HyperliquidPage<HyperliquidUserFill>, MarketError>>;

    fn user_ledger<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
        start: UnixMillis,
        end: Option<UnixMillis>,
    ) -> BoxFuture<'a, Result<HyperliquidPage<HyperliquidLedgerEvent>, MarketError>>;

    fn user_portfolio<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<HyperliquidPortfolio, MarketError>>;

    fn user_funding<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
        start: UnixMillis,
        end: UnixMillis,
    ) -> BoxFuture<'a, Result<HyperliquidPage<HyperliquidFundingEvent>, MarketError>>;

    fn user_vault_equities<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<Vec<HyperliquidVaultEquity>, MarketError>>;

    fn user_twap_slice_fills<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<Vec<HyperliquidTwapSliceFill>, MarketError>>;

    fn user_abstraction<'a>(
        &'a self,
        ctx: &'a VenueContext,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<HyperliquidUserAbstraction, MarketError>>;

    fn borrow_lend_user_state<'a>(
        &'a self,
        ctx: &'a VenueContext,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<HyperliquidBorrowLendUserState, MarketError>>;

    fn delegator_summary<'a>(
        &'a self,
        ctx: &'a VenueContext,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<HyperliquidDelegatorSummary, MarketError>>;

    fn delegations<'a>(
        &'a self,
        ctx: &'a VenueContext,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<Vec<HyperliquidDelegation>, MarketError>>;

    fn delegator_rewards<'a>(
        &'a self,
        ctx: &'a VenueContext,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<Vec<HyperliquidDelegatorReward>, MarketError>>;

    fn vault_details<'a>(
        &'a self,
        ctx: &'a VenueContext,
        route: VenueRoute,
        vault_address: EvmAddress,
    ) -> BoxFuture<'a, Result<Option<Arc<HyperliquidVaultDetails>>, MarketError>>;

    fn sub_accounts<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<Vec<HyperliquidSubAccount>, MarketError>>;

    fn user_role<'a>(
        &'a self,
        ctx: &'a VenueContext,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<HyperliquidUserRole, MarketError>>;

    fn user_fees<'a>(
        &'a self,
        ctx: &'a VenueContext,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<HyperliquidUserFees, MarketError>>;

    fn subscribe_clearinghouse_state<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<DataStream<HyperliquidWalletUpdate>, MarketError>>;

    fn subscribe_spot_state<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<DataStream<HyperliquidWalletUpdate>, MarketError>>;

    fn subscribe_open_orders<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<DataStream<HyperliquidWalletUpdate>, MarketError>>;

    fn subscribe_user_fills<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<DataStream<HyperliquidWalletUpdate>, MarketError>>;

    fn subscribe_user_ledger<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<DataStream<HyperliquidWalletUpdate>, MarketError>>;

    fn subscribe_user_fundings<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<DataStream<HyperliquidWalletUpdate>, MarketError>>;

    fn subscribe_user_twap_slice_fills<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<DataStream<HyperliquidWalletUpdate>, MarketError>>;

    fn subscribe_twap_states<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<DataStream<HyperliquidWalletUpdate>, MarketError>>;

    fn subscribe_user_twap_history<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<DataStream<HyperliquidWalletUpdate>, MarketError>>;

    fn subscribe_fast_contexts<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
    ) -> BoxFuture<'a, Result<DataStream<HyperliquidWalletUpdate>, MarketError>>;
}

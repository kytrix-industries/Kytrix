use std::sync::Arc;

use data_core::{address::EvmAddress, download::BoxFuture, stream::DataStream, time::UnixMillis};
use tokio::sync::watch;

use crate::{
    error::{MarketError, VenueLoadState},
    hyperliquid::{
        HyperliquidBorrowLendUserState, HyperliquidDelegation, HyperliquidDelegatorReward,
        HyperliquidDelegatorSummary, HyperliquidFundingEvent, HyperliquidHistoricalOrder,
        HyperliquidLedgerEvent, HyperliquidOpenOrder, HyperliquidPage, HyperliquidPerpetualState,
        HyperliquidPortfolio, HyperliquidSpotPair, HyperliquidSpotState, HyperliquidSubAccount,
        HyperliquidTwapSliceFill, HyperliquidUserAbstraction, HyperliquidUserFees,
        HyperliquidUserFill, HyperliquidUserRole, HyperliquidVaultDetails, HyperliquidVaultEquity,
        HyperliquidWalletUpdate,
    },
    instrument::{CatalogSnapshot, ListingKey},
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
    venue::{CapabilityId, VenueId, VenueRoute},
};

pub trait VenueDirectory: Send + Sync {
    fn venues(&self) -> Vec<VenueId>;
    fn venue_state(&self, venue: VenueId) -> VenueLoadState;
    fn is_loaded(&self, venue: VenueId) -> bool {
        matches!(self.venue_state(venue), VenueLoadState::Loaded)
    }
    fn subscribe_states(&self) -> watch::Receiver<Arc<[(VenueId, VenueLoadState)]>>;
    fn needs_credentials(&self, venue: VenueId) -> bool;
    fn load(&self, venue: VenueId) -> BoxFuture<'_, Result<(), MarketError>>;
    fn cancel_load(&self, venue: VenueId);
    fn disconnect(&self, venue: VenueId) -> BoxFuture<'_, ()>;
    fn probe_idle_venues(&self) {}
}

pub trait CatalogReader: Send + Sync {
    fn snapshot(&self) -> Arc<CatalogSnapshot>;
    fn subscribe_generation(&self) -> watch::Receiver<u64>;
    fn supported_timeframes(&self, route: &VenueRoute) -> Result<Vec<TimeFrame>, MarketError>;
    fn supported_adjustments(&self, route: &VenueRoute) -> Result<Vec<Adjustment>, MarketError>;
    fn order_book_depth(&self, route: &VenueRoute) -> Result<u16, MarketError>;
}

pub trait MarketDataSource: Send + Sync {
    fn candles(&self, query: CandleQuery) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>>;
    fn subscribe_candles(
        &self,
        listing: ListingKey,
        timeframe: TimeFrame,
        adjustment: Adjustment,
    ) -> BoxFuture<'_, Result<DataStream<Candle>, MarketError>>;

    fn order_book(
        &self,
        listing: ListingKey,
        depth: u16,
    ) -> BoxFuture<'_, Result<OrderBookSnapshot, MarketError>>;
    fn subscribe_order_book(
        &self,
        listing: ListingKey,
        depth: u16,
    ) -> BoxFuture<'_, Result<DataStream<OrderBookUpdate>, MarketError>>;

    fn trades(
        &self,
        listing: ListingKey,
        limit: usize,
    ) -> BoxFuture<'_, Result<Vec<MarketTrade>, MarketError>>;
    fn subscribe_trades(
        &self,
        listing: ListingKey,
    ) -> BoxFuture<'_, Result<DataStream<MarketTrade>, MarketError>>;

    fn subscribe_force_orders(
        &self,
        route: VenueRoute,
    ) -> BoxFuture<'_, Result<DataStream<ForceOrder>, MarketError>>;

    fn ticker(&self, listing: ListingKey) -> BoxFuture<'_, Result<Ticker, MarketError>>;
    fn all_tickers(&self, route: VenueRoute) -> BoxFuture<'_, Result<Vec<Ticker>, MarketError>>;
    fn all_perp_snapshots(
        &self,
        route: VenueRoute,
    ) -> BoxFuture<'_, Result<Vec<PerpMarketSnapshot>, MarketError>> {
        Box::pin(async move {
            Err(MarketError::unsupported_capability(
                route,
                CapabilityId::PerpSnapshots,
            ))
        })
    }
    fn batch_equity_snapshots(
        &self,
        listings: Vec<ListingKey>,
    ) -> BoxFuture<'_, Result<Vec<EquitySnapshot>, MarketError>> {
        Box::pin(async move {
            let Some(first) = listings.first() else {
                return Ok(Vec::new());
            };
            Err(MarketError::unsupported_capability(
                first.route.clone(),
                CapabilityId::BatchEquitySnapshots,
            ))
        })
    }
    fn subscribe_ticker(
        &self,
        listing: ListingKey,
    ) -> BoxFuture<'_, Result<DataStream<Ticker>, MarketError>>;

    fn open_interest(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<OpenInterestPoint>, MarketError>>;
    fn top_trader_account_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>>;
    fn top_trader_position_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>>;
    fn long_short_account_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>>;
    fn taker_volume(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<TakerVolumePoint>, MarketError>>;

    fn prediction_events(
        &self,
        query: PredictionEventsQuery,
    ) -> BoxFuture<'_, Result<PredictionEventsPage, MarketError>>;
    fn prediction_event(
        &self,
        event: PredictionEventRef,
    ) -> BoxFuture<'_, Result<PredictionEventDetail, MarketError>>;
    fn prediction_series(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        range: PredictionRange,
    ) -> BoxFuture<'_, Result<Vec<PredictionSeries>, MarketError>>;
    fn subscribe_prediction_series(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionSeries>>, MarketError>>;
    fn prediction_order_book(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<PredictionOrderBook, MarketError>>;
    fn subscribe_prediction_order_book(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionOrderBookUpdate>>, MarketError>>;
    fn prediction_trades(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
        limit: usize,
    ) -> BoxFuture<'_, Result<Vec<PredictionTrade>, MarketError>>;
    fn subscribe_prediction_trades(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionTrade>>, MarketError>>;
}

pub trait HyperliquidWalletSource: Send + Sync {
    fn spot_state(
        &self,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<HyperliquidSpotState, MarketError>>;
    fn perpetual_state(
        &self,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<HyperliquidPerpetualState, MarketError>>;
    fn spot_pairs(
        &self,
        route: VenueRoute,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidSpotPair>, MarketError>>;
    fn open_orders(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidOpenOrder>, MarketError>>;
    fn historical_orders(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<HyperliquidPage<HyperliquidHistoricalOrder>, MarketError>>;
    fn user_fills(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
        aggregate_by_time: bool,
    ) -> BoxFuture<'_, Result<HyperliquidPage<HyperliquidUserFill>, MarketError>>;
    fn user_fills_by_time(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
        start: UnixMillis,
        end: UnixMillis,
    ) -> BoxFuture<'_, Result<HyperliquidPage<HyperliquidUserFill>, MarketError>>;
    fn user_ledger(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
        start: UnixMillis,
        end: Option<UnixMillis>,
    ) -> BoxFuture<'_, Result<HyperliquidPage<HyperliquidLedgerEvent>, MarketError>>;
    fn user_portfolio(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<HyperliquidPortfolio, MarketError>>;
    fn user_funding(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
        start: UnixMillis,
        end: UnixMillis,
    ) -> BoxFuture<'_, Result<HyperliquidPage<HyperliquidFundingEvent>, MarketError>>;
    fn user_vault_equities(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidVaultEquity>, MarketError>>;
    fn user_twap_slice_fills(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidTwapSliceFill>, MarketError>>;
    fn user_abstraction(
        &self,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<HyperliquidUserAbstraction, MarketError>>;
    fn borrow_lend_user_state(
        &self,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<HyperliquidBorrowLendUserState, MarketError>>;
    fn delegator_summary(
        &self,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<HyperliquidDelegatorSummary, MarketError>>;
    fn delegations(
        &self,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidDelegation>, MarketError>>;
    fn delegator_rewards(
        &self,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidDelegatorReward>, MarketError>>;
    fn vault_details(
        &self,
        route: VenueRoute,
        vault_address: EvmAddress,
    ) -> BoxFuture<'_, Result<Option<Arc<HyperliquidVaultDetails>>, MarketError>>;
    fn sub_accounts(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidSubAccount>, MarketError>>;
    fn user_role(
        &self,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<HyperliquidUserRole, MarketError>>;
    fn user_fees(
        &self,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<HyperliquidUserFees, MarketError>>;
    fn subscribe_clearinghouse_state(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>>;
    fn subscribe_spot_state(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>>;
    fn subscribe_open_orders(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>>;
    fn subscribe_user_fills(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>>;
    fn subscribe_user_ledger(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>>;
    fn subscribe_user_fundings(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>>;
    fn subscribe_user_twap_slice_fills(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>>;
    fn subscribe_twap_states(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>>;
    fn subscribe_user_twap_history(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>>;
    fn subscribe_fast_contexts(
        &self,
        routes: Vec<VenueRoute>,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>>;
}

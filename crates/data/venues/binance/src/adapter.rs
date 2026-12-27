use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use arc_swap::ArcSwap;
use data_core::{download::BoxFuture, stream::DataStream};
use market_model::{
    error::MarketError,
    instrument::ListingKey,
    market::{
        Adjustment, Candle, CandleQuery, ForceOrder, LongShortRatioPoint, MarketTrade,
        OpenInterestPoint, OrderBookSnapshot, OrderBookUpdate, PerpMarketSnapshot, StatsQuery,
        TakerVolumePoint, Ticker, TimeFrame,
    },
    venue::{CapabilityId, VenueId, VenueRoute},
};
use market_runtime::adapter::{
    HyperliquidWalletAdapter, LoadedCatalog, MarketFeedAdapter, PerpStatsAdapter,
    PredictionAdapter, VenueAdapter, VenueContext, VenueProbeTarget,
};
use smol_str::SmolStr;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::{
    endpoints::{
        BINANCE_ROUTE_KEY, BinanceEndpoints, BinanceScope, CatalogIndex, order_book_max_depth,
        supported_timeframes,
    },
    http::BinanceRateLimits,
    rest,
    ws::{self, BinanceWsControlPacer},
};

pub struct BinanceAdapter {
    endpoints: Option<BinanceEndpoints>,
    next_ws_id: AtomicU64,
    catalog_epoch: AtomicU64,
    catalog: Arc<ArcSwap<CatalogIndex>>,
    rate_limits: Arc<BinanceRateLimits>,
    ws_pacer: BinanceWsControlPacer,
}

impl Default for BinanceAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl BinanceAdapter {
    pub fn new() -> Self {
        Self {
            endpoints: None,
            next_ws_id: AtomicU64::new(0),
            catalog_epoch: AtomicU64::new(1),
            catalog: Arc::new(ArcSwap::from_pointee(CatalogIndex::default())),
            rate_limits: Arc::new(BinanceRateLimits::default()),
            ws_pacer: BinanceWsControlPacer::default(),
        }
    }

    pub fn with_endpoints(endpoints: BinanceEndpoints) -> Self {
        Self {
            endpoints: Some(endpoints),
            next_ws_id: AtomicU64::new(0),
            catalog_epoch: AtomicU64::new(1),
            catalog: Arc::new(ArcSwap::from_pointee(CatalogIndex::default())),
            rate_limits: Arc::new(BinanceRateLimits::default()),
            ws_pacer: BinanceWsControlPacer::default(),
        }
    }
}

impl VenueAdapter for BinanceAdapter {
    fn venue_id(&self) -> VenueId {
        VenueId::Binance
    }

    fn probe_target(&self, ctx: &VenueContext) -> Option<VenueProbeTarget> {
        let url = match &self.endpoints {
            Some(ep) => Url::parse(ep.spot_ws.as_str()).ok()?,
            None => ctx.venues_config.borrow().settings.binance_spot_ws.url(),
        };
        Some(VenueProbeTarget {
            route_key: BINANCE_ROUTE_KEY,
            url,
            label: SmolStr::new_static("Binance"),
            short_label: SmolStr::new_static("BN"),
        })
    }

    fn load_catalog<'a>(
        &'a self,
        ctx: &'a VenueContext,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<LoadedCatalog, MarketError>> {
        Box::pin(rest::load_catalog(
            self.endpoints.as_ref(),
            ctx,
            cancel,
            &self.catalog,
            &self.catalog_epoch,
            &self.rate_limits,
        ))
    }

    fn disconnect(&self) {
        self.catalog_epoch.fetch_add(1, Ordering::AcqRel);
        self.catalog.store(Arc::new(CatalogIndex::default()));
        self.next_ws_id.store(0, Ordering::Relaxed);
        self.rate_limits.clear();
        self.ws_pacer.reset();
    }

    fn supported_timeframes(&self, route: &VenueRoute) -> Result<Vec<TimeFrame>, MarketError> {
        let scope = BinanceScope::from_route(route)?;
        Ok(supported_timeframes(scope))
    }

    fn supported_adjustments(&self, route: &VenueRoute) -> Result<Vec<Adjustment>, MarketError> {
        let _ = BinanceScope::from_route(route)?;
        Ok(vec![Adjustment::None])
    }

    fn order_book_depth(&self, route: &VenueRoute) -> Result<u16, MarketError> {
        let scope = BinanceScope::from_route(route)?;
        Ok(order_book_max_depth(scope))
    }

    fn market_feed(&self) -> Option<&dyn MarketFeedAdapter> {
        Some(self)
    }

    fn perp_stats(&self) -> Option<&dyn PerpStatsAdapter> {
        Some(self)
    }

    fn prediction_feed(&self) -> Option<&dyn PredictionAdapter> {
        None
    }

    fn hyperliquid_wallet(&self) -> Option<&dyn HyperliquidWalletAdapter> {
        None
    }
}

impl MarketFeedAdapter for BinanceAdapter {
    fn candles<'a>(
        &'a self,
        ctx: &'a VenueContext,
        query: CandleQuery,
    ) -> BoxFuture<'a, Result<Vec<Candle>, MarketError>> {
        Box::pin(rest::fetch_candles(
            self.endpoints.as_ref(),
            ctx,
            query,
            &self.catalog,
            &self.rate_limits,
        ))
    }

    fn subscribe_candles<'a>(
        &'a self,
        ctx: &'a VenueContext,
        listing: ListingKey,
        timeframe: TimeFrame,
        adjustment: Adjustment,
    ) -> BoxFuture<'a, Result<DataStream<Candle>, MarketError>> {
        Box::pin(ws::subscribe_candles(
            self.endpoints.as_ref(),
            ctx,
            listing,
            timeframe,
            adjustment,
            &self.next_ws_id,
            &self.catalog,
            &self.ws_pacer,
        ))
    }

    fn order_book<'a>(
        &'a self,
        ctx: &'a VenueContext,
        listing: ListingKey,
        depth: u16,
    ) -> BoxFuture<'a, Result<OrderBookSnapshot, MarketError>> {
        Box::pin(async move {
            let cancel = ctx.transport.lifecycle().token();
            rest::fetch_order_book(
                self.endpoints.as_ref(),
                ctx,
                listing,
                depth,
                &cancel,
                &self.catalog,
                &self.rate_limits,
            )
            .await
        })
    }

    fn subscribe_order_book<'a>(
        &'a self,
        ctx: &'a VenueContext,
        listing: ListingKey,
        depth: u16,
    ) -> BoxFuture<'a, Result<DataStream<OrderBookUpdate>, MarketError>> {
        Box::pin(ws::subscribe_order_book(
            self.endpoints.as_ref(),
            ctx,
            listing,
            depth,
            &self.next_ws_id,
            &self.catalog,
            &self.rate_limits,
            &self.ws_pacer,
        ))
    }

    fn trades<'a>(
        &'a self,
        ctx: &'a VenueContext,
        listing: ListingKey,
        limit: usize,
    ) -> BoxFuture<'a, Result<Vec<MarketTrade>, MarketError>> {
        Box::pin(rest::fetch_trades(
            self.endpoints.as_ref(),
            ctx,
            listing,
            limit,
            &self.catalog,
            &self.rate_limits,
        ))
    }

    fn subscribe_trades<'a>(
        &'a self,
        ctx: &'a VenueContext,
        listing: ListingKey,
    ) -> BoxFuture<'a, Result<DataStream<MarketTrade>, MarketError>> {
        Box::pin(ws::subscribe_trades(
            self.endpoints.as_ref(),
            ctx,
            listing,
            &self.next_ws_id,
            &self.catalog,
            &self.ws_pacer,
        ))
    }

    fn subscribe_force_orders<'a>(
        &'a self,
        ctx: &'a VenueContext,
        route: VenueRoute,
    ) -> BoxFuture<'a, Result<DataStream<ForceOrder>, MarketError>> {
        Box::pin(ws::subscribe_force_orders(
            self.endpoints.as_ref(),
            ctx,
            route,
            &self.next_ws_id,
            Arc::clone(&self.catalog),
            &self.ws_pacer,
        ))
    }

    fn ticker<'a>(
        &'a self,
        ctx: &'a VenueContext,
        listing: ListingKey,
    ) -> BoxFuture<'a, Result<Ticker, MarketError>> {
        Box::pin(rest::fetch_ticker(
            self.endpoints.as_ref(),
            ctx,
            listing,
            &self.catalog,
            &self.rate_limits,
        ))
    }

    fn all_tickers<'a>(
        &'a self,
        ctx: &'a VenueContext,
        route: VenueRoute,
    ) -> BoxFuture<'a, Result<Vec<Ticker>, MarketError>> {
        Box::pin(rest::fetch_all_tickers(
            self.endpoints.as_ref(),
            ctx,
            route,
            &self.catalog,
            &self.rate_limits,
        ))
    }

    fn all_perp_snapshots<'a>(
        &'a self,
        ctx: &'a VenueContext,
        route: VenueRoute,
    ) -> BoxFuture<'a, Result<Vec<PerpMarketSnapshot>, MarketError>> {
        Box::pin(rest::fetch_all_perp_snapshots(
            self.endpoints.as_ref(),
            ctx,
            route,
            &self.catalog,
            &self.rate_limits,
        ))
    }

    fn subscribe_ticker<'a>(
        &'a self,
        ctx: &'a VenueContext,
        listing: ListingKey,
    ) -> BoxFuture<'a, Result<DataStream<Ticker>, MarketError>> {
        Box::pin(ws::subscribe_ticker(
            self.endpoints.as_ref(),
            ctx,
            listing,
            &self.next_ws_id,
            &self.catalog,
            &self.ws_pacer,
        ))
    }
}

impl PerpStatsAdapter for BinanceAdapter {
    fn open_interest<'a>(
        &'a self,
        ctx: &'a VenueContext,
        query: StatsQuery,
    ) -> BoxFuture<'a, Result<Vec<OpenInterestPoint>, MarketError>> {
        Box::pin(rest::fetch_open_interest(
            self.endpoints.as_ref(),
            ctx,
            query,
            &self.catalog,
            &self.rate_limits,
        ))
    }

    fn top_trader_account_ratio<'a>(
        &'a self,
        ctx: &'a VenueContext,
        query: StatsQuery,
    ) -> BoxFuture<'a, Result<Vec<LongShortRatioPoint>, MarketError>> {
        Box::pin(rest::fetch_ratio(
            self.endpoints.as_ref(),
            ctx,
            query,
            CapabilityId::TopTraderAccountRatio,
            "/futures/data/topLongShortAccountRatio",
            &self.catalog,
            &self.rate_limits,
        ))
    }

    fn top_trader_position_ratio<'a>(
        &'a self,
        ctx: &'a VenueContext,
        query: StatsQuery,
    ) -> BoxFuture<'a, Result<Vec<LongShortRatioPoint>, MarketError>> {
        Box::pin(rest::fetch_ratio(
            self.endpoints.as_ref(),
            ctx,
            query,
            CapabilityId::TopTraderPositionRatio,
            "/futures/data/topLongShortPositionRatio",
            &self.catalog,
            &self.rate_limits,
        ))
    }

    fn long_short_account_ratio<'a>(
        &'a self,
        ctx: &'a VenueContext,
        query: StatsQuery,
    ) -> BoxFuture<'a, Result<Vec<LongShortRatioPoint>, MarketError>> {
        Box::pin(rest::fetch_ratio(
            self.endpoints.as_ref(),
            ctx,
            query,
            CapabilityId::LongShortAccountRatio,
            "/futures/data/globalLongShortAccountRatio",
            &self.catalog,
            &self.rate_limits,
        ))
    }

    fn taker_volume<'a>(
        &'a self,
        ctx: &'a VenueContext,
        query: StatsQuery,
    ) -> BoxFuture<'a, Result<Vec<TakerVolumePoint>, MarketError>> {
        Box::pin(rest::fetch_taker_volume(
            self.endpoints.as_ref(),
            ctx,
            query,
            &self.catalog,
            &self.rate_limits,
        ))
    }
}

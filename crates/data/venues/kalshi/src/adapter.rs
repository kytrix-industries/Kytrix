use std::sync::Arc;

use data_core::{
    download::BoxFuture,
    stream::{DataStream, StreamCloseReason},
};
use market_model::{
    error::MarketError,
    market::{Adjustment, TimeFrame},
    prediction::{
        PredictionEventDetail, PredictionEventRef, PredictionEventsPage, PredictionEventsQuery,
        PredictionLegRef, PredictionOrderBook, PredictionOrderBookUpdate, PredictionRange,
        PredictionSeries, PredictionTrade,
    },
    venue::{CapabilityId, ScopeDescriptor, VenueId, VenueRoute, venue_descriptor},
};
use market_runtime::adapter::{
    HyperliquidWalletAdapter, LoadedCatalog, MarketFeedAdapter, PerpStatsAdapter,
    PredictionAdapter, VenueAdapter, VenueContext, VenueProbeTarget,
};
use parking_lot::Mutex;
use smol_str::SmolStr;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::{
    credentials::{KalshiSigner, load_credentials},
    dto::{KALSHI_DEFAULT_HTTP, KALSHI_DEFAULT_WS, KALSHI_ROUTE_KEY},
    http::{
        MarketMetaCache, fetch_event_detail, fetch_events_page, fetch_prediction_order_book,
        fetch_prediction_series, fetch_prediction_trades, parse_base_url, probe_auth,
    },
    ws::{
        ChannelRefTracker, SignerCacheSlot, subscribe_order_book, subscribe_series,
        subscribe_trades,
    },
};

const MAX_CRED_GEN_RETRIES: usize = 3;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KalshiEndpoints {
    pub http: SmolStr,
    pub ws: SmolStr,
}

impl Default for KalshiEndpoints {
    fn default() -> Self {
        Self {
            http: SmolStr::new_static(KALSHI_DEFAULT_HTTP),
            ws: SmolStr::new_static(KALSHI_DEFAULT_WS),
        }
    }
}

pub struct KalshiAdapter {
    endpoints: KalshiEndpoints,
    base_http_url: Result<Url, MarketError>,
    signer: SignerCacheSlot,
    ws_tracker: Arc<ChannelRefTracker>,
    market_meta_cache: Arc<MarketMetaCache>,
}

impl Default for KalshiAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl KalshiAdapter {
    pub fn new() -> Self {
        Self::with_endpoints(KalshiEndpoints::default())
    }

    pub fn with_endpoints(endpoints: KalshiEndpoints) -> Self {
        let base_http_url = parse_base_url(endpoints.http.as_str());
        Self {
            endpoints,
            base_http_url,
            signer: Arc::new(Mutex::new(None)),
            ws_tracker: Arc::new(ChannelRefTracker::default()),
            market_meta_cache: Arc::new(MarketMetaCache::default()),
        }
    }

    pub fn endpoints(&self) -> &KalshiEndpoints {
        &self.endpoints
    }

    fn base_url(&self) -> Result<&Url, MarketError> {
        self.base_http_url.as_ref().map_err(Clone::clone)
    }

    fn clear_signer(&self) {
        *self.signer.lock() = None;
    }

    async fn ensure_signer(&self, ctx: &VenueContext) -> Result<Arc<KalshiSigner>, MarketError> {
        for _ in 0..MAX_CRED_GEN_RETRIES {
            let cred_gen = ctx.venues_config.borrow().kalshi_credentials_generation;
            if let Some((cached_gen, cached)) = self.signer.lock().as_ref()
                && *cached_gen == cred_gen
            {
                return Ok(Arc::clone(cached));
            }
            let loaded = Arc::new(load_credentials(ctx.secrets.as_ref()).await?);
            let after_gen = ctx.venues_config.borrow().kalshi_credentials_generation;
            if after_gen == cred_gen {
                *self.signer.lock() = Some((cred_gen, Arc::clone(&loaded)));
                return Ok(loaded);
            }
        }
        let final_gen = ctx.venues_config.borrow().kalshi_credentials_generation;
        let loaded = Arc::new(load_credentials(ctx.secrets.as_ref()).await?);
        if ctx.venues_config.borrow().kalshi_credentials_generation == final_gen {
            *self.signer.lock() = Some((final_gen, Arc::clone(&loaded)));
        }
        Ok(loaded)
    }

    fn clear_signer_if_unauthorized<T>(
        &self,
        res: Result<T, MarketError>,
    ) -> Result<T, MarketError> {
        if matches!(res, Err(MarketError::CredentialsRequired(VenueId::Kalshi))) {
            self.clear_signer();
        }
        res
    }
}

impl VenueAdapter for KalshiAdapter {
    fn venue_id(&self) -> VenueId {
        VenueId::Kalshi
    }

    fn probe_target(&self, _ctx: &VenueContext) -> Option<VenueProbeTarget> {
        let url = Url::parse(self.endpoints.ws.as_str()).ok()?;
        Some(VenueProbeTarget {
            route_key: KALSHI_ROUTE_KEY,
            url,
            label: SmolStr::new_static("Kalshi"),
            short_label: SmolStr::new_static("KL"),
        })
    }

    fn load_catalog<'a>(
        &'a self,
        ctx: &'a VenueContext,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<LoadedCatalog, MarketError>> {
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(MarketError::Cancelled);
            }
            let base_url = self.base_url()?;
            let cred_gen = ctx.venues_config.borrow().kalshi_credentials_generation;
            let signer = match load_credentials(ctx.secrets.as_ref()).await {
                Ok(s) => Arc::new(s),
                Err(err) => {
                    self.clear_signer();
                    return Err(err);
                }
            };
            if cancel.is_cancelled() {
                return Err(MarketError::Cancelled);
            }
            if let Err(err) = probe_auth(ctx, base_url, &signer, cancel).await {
                self.clear_signer();
                return Err(err);
            }
            if cancel.is_cancelled() {
                return Err(MarketError::Cancelled);
            }
            if ctx.venues_config.borrow().kalshi_credentials_generation == cred_gen {
                *self.signer.lock() = Some((cred_gen, signer));
            }

            let descriptor = venue_descriptor(VenueId::Kalshi);
            let scopes = descriptor
                .scopes
                .iter()
                .map(|spec| ScopeDescriptor {
                    route: VenueRoute::new_static(VenueId::Kalshi, spec.scope),
                    capabilities: spec.capabilities,
                    has_catalog: spec.has_catalog,
                })
                .collect();
            Ok(LoadedCatalog {
                scopes,
                listings: Vec::new(),
            })
        })
    }

    fn disconnect(&self) {
        self.clear_signer();
        self.ws_tracker.clear();
        self.market_meta_cache.clear();
    }

    fn on_venue_config_changed(&self, _ctx: &VenueContext, _reason: StreamCloseReason) {
        self.clear_signer();
        self.ws_tracker.clear();
    }

    fn supported_timeframes(&self, route: &VenueRoute) -> Result<Vec<TimeFrame>, MarketError> {
        Err(MarketError::unsupported_capability(
            route.clone(),
            CapabilityId::Candlesticks,
        ))
    }

    fn supported_adjustments(&self, route: &VenueRoute) -> Result<Vec<Adjustment>, MarketError> {
        Err(MarketError::unsupported_capability(
            route.clone(),
            CapabilityId::Candlesticks,
        ))
    }

    fn order_book_depth(&self, route: &VenueRoute) -> Result<u16, MarketError> {
        Err(MarketError::unsupported_capability(
            route.clone(),
            CapabilityId::OrderBook,
        ))
    }

    fn market_feed(&self) -> Option<&dyn MarketFeedAdapter> {
        None
    }

    fn perp_stats(&self) -> Option<&dyn PerpStatsAdapter> {
        None
    }

    fn prediction_feed(&self) -> Option<&dyn PredictionAdapter> {
        Some(self)
    }

    fn hyperliquid_wallet(&self) -> Option<&dyn HyperliquidWalletAdapter> {
        None
    }
}

impl PredictionAdapter for KalshiAdapter {
    fn prediction_events<'a>(
        &'a self,
        ctx: &'a VenueContext,
        query: PredictionEventsQuery,
    ) -> BoxFuture<'a, Result<PredictionEventsPage, MarketError>> {
        Box::pin(async move {
            let base_url = self.base_url()?;
            let signer = self.ensure_signer(ctx).await?;
            let res =
                fetch_events_page(ctx, base_url, &signer, &self.market_meta_cache, query).await;
            self.clear_signer_if_unauthorized(res)
        })
    }

    fn prediction_event<'a>(
        &'a self,
        ctx: &'a VenueContext,
        event: PredictionEventRef,
    ) -> BoxFuture<'a, Result<PredictionEventDetail, MarketError>> {
        Box::pin(async move {
            let base_url = self.base_url()?;
            let signer = self.ensure_signer(ctx).await?;
            let res =
                fetch_event_detail(ctx, base_url, &signer, &self.market_meta_cache, event).await;
            self.clear_signer_if_unauthorized(res)
        })
    }

    fn prediction_series<'a>(
        &'a self,
        ctx: &'a VenueContext,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        range: PredictionRange,
    ) -> BoxFuture<'a, Result<Vec<PredictionSeries>, MarketError>> {
        Box::pin(async move {
            let base_url = self.base_url()?;
            let signer = self.ensure_signer(ctx).await?;
            let res = fetch_prediction_series(
                ctx,
                base_url,
                &signer,
                &self.market_meta_cache,
                event,
                legs,
                range,
            )
            .await;
            self.clear_signer_if_unauthorized(res)
        })
    }

    fn subscribe_prediction_series<'a>(
        &'a self,
        ctx: &'a VenueContext,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
    ) -> BoxFuture<'a, Result<DataStream<Vec<PredictionSeries>>, MarketError>> {
        Box::pin(async move {
            let signer = self.ensure_signer(ctx).await?;
            let res = subscribe_series(
                ctx,
                self.endpoints.ws.clone(),
                signer,
                Some(Arc::clone(&self.signer)),
                Arc::clone(&self.ws_tracker),
                event,
                legs,
            )
            .await;
            self.clear_signer_if_unauthorized(res)
        })
    }

    fn prediction_order_book<'a>(
        &'a self,
        ctx: &'a VenueContext,
        event: PredictionEventRef,
        _legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'a, Result<PredictionOrderBook, MarketError>> {
        Box::pin(async move {
            let base_url = self.base_url()?;
            let signer = self.ensure_signer(ctx).await?;
            let res = fetch_prediction_order_book(
                ctx,
                base_url,
                &signer,
                &self.market_meta_cache,
                event,
                leg,
            )
            .await;
            self.clear_signer_if_unauthorized(res)
        })
    }

    fn subscribe_prediction_order_book<'a>(
        &'a self,
        ctx: &'a VenueContext,
        event: PredictionEventRef,
        _legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'a, Result<DataStream<Vec<PredictionOrderBookUpdate>>, MarketError>> {
        Box::pin(async move {
            let signer = self.ensure_signer(ctx).await?;
            let res = subscribe_order_book(
                ctx,
                self.endpoints.ws.clone(),
                signer,
                Some(Arc::clone(&self.signer)),
                Arc::clone(&self.ws_tracker),
                event,
                leg,
            )
            .await;
            self.clear_signer_if_unauthorized(res)
        })
    }

    fn prediction_trades<'a>(
        &'a self,
        ctx: &'a VenueContext,
        event: PredictionEventRef,
        _legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
        limit: usize,
    ) -> BoxFuture<'a, Result<Vec<PredictionTrade>, MarketError>> {
        Box::pin(async move {
            let base_url = self.base_url()?;
            let signer = self.ensure_signer(ctx).await?;
            let res = fetch_prediction_trades(ctx, base_url, &signer, event, leg, limit).await;
            self.clear_signer_if_unauthorized(res)
        })
    }

    fn subscribe_prediction_trades<'a>(
        &'a self,
        ctx: &'a VenueContext,
        event: PredictionEventRef,
        _legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'a, Result<DataStream<Vec<PredictionTrade>>, MarketError>> {
        Box::pin(async move {
            let signer = self.ensure_signer(ctx).await?;
            let res = subscribe_trades(
                ctx,
                self.endpoints.ws.clone(),
                signer,
                Some(Arc::clone(&self.signer)),
                Arc::clone(&self.ws_tracker),
                event,
                leg,
            )
            .await;
            self.clear_signer_if_unauthorized(res)
        })
    }
}

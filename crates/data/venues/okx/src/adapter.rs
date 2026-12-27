use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use ahash::AHashMap;
use arc_swap::ArcSwap;
use data_core::{
    download::BoxFuture,
    stream::{DataStream, PushOutcome, StreamProducer},
    time::UnixMillis,
};
use market_model::{
    error::MarketError,
    instrument::ListingKey,
    market::{
        Adjustment, Candle, CandleQuery, ForceOrder, LongShortRatioPoint, MarketTrade,
        OpenInterestPoint, OrderBookSnapshot, OrderBookUpdate, PerpMarketSnapshot, StatsQuery,
        TakerVolumePoint, Ticker, TimeFrame,
    },
    venue::{CapabilityId, OKX_SPOT, OKX_SWAP, ScopeDescriptor, VenueId, VenueRoute},
};
use market_runtime::adapter::{
    HyperliquidWalletAdapter, LoadedCatalog, MarketFeedAdapter, PerpStatsAdapter,
    PredictionAdapter, VenueAdapter, VenueContext, VenueProbeTarget,
};
use smol_str::{SmolStr, format_smolstr};
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::{
    dto::{
        OkxFundingRateDto, OkxInstrumentDto, OkxLiquidationDto, OkxMarkPriceDto,
        OkxOpenInterestWire, OkxPublicOpenInterestDto, OkxRatioWire, OkxRestBookWire,
        OkxSpotCandleWire, OkxSwapCandleWire, OkxTakerVolumeWire, OkxTickerDto, OkxTradeWire,
    },
    endpoints::{
        CatalogIndex, OKX_CANDLES_MAX_LIMIT, OKX_HISTORY_CANDLES_MAX_LIMIT,
        OKX_ORDER_BOOK_MAX_DEPTH, OKX_ROUTE_KEY, OKX_RUBIK_MAX_LIMIT, OKX_TIMEFRAMES,
        OKX_TRADES_MAX_LIMIT, OkxEndpoints, OkxScope, build_http_url, okx_bar, okx_stats_period,
        parse_scope, require_swap_scope, resolve_listing_inst_id, resolve_swap_inst_id,
        scope_capabilities, validate_adjustment, validate_depth,
    },
    http::{
        OkxRateLimits, catalog_http_profile, decode_okx_response, fetch_okx_body_with_profile,
        get_okx_data, standard_http_profile,
    },
    parse::{
        ensure_ascending_by_key, parse_funding_rate, parse_instrument, parse_liquidation,
        parse_mark_price, parse_perp_snapshot, parse_public_open_interest, parse_rest_book,
        parse_ticker,
    },
    ws::{
        BookPumpConfig, OkxBookTracker, OkxWsDecode, OkxWsFilter, OkxWsTarget, TextFrameControl,
        decode_okx_ws_push, open_ws_subscription, spawn_book_stream, spawn_ws_stream,
    },
};

pub struct OkxAdapter {
    endpoints: Option<OkxEndpoints>,
    next_ws_id: Arc<AtomicU64>,
    catalog_epoch: AtomicU64,
    catalog: Arc<ArcSwap<CatalogIndex>>,
    rate_limits: Arc<OkxRateLimits>,
}

impl Default for OkxAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl OkxAdapter {
    pub fn new() -> Self {
        Self {
            endpoints: None,
            next_ws_id: Arc::new(AtomicU64::new(0)),
            catalog_epoch: AtomicU64::new(0),
            catalog: Arc::new(ArcSwap::from_pointee(CatalogIndex::default())),
            rate_limits: Arc::new(OkxRateLimits::default()),
        }
    }

    pub fn with_endpoints(endpoints: OkxEndpoints) -> Self {
        Self {
            endpoints: Some(endpoints),
            next_ws_id: Arc::new(AtomicU64::new(0)),
            catalog_epoch: AtomicU64::new(0),
            catalog: Arc::new(ArcSwap::from_pointee(CatalogIndex::default())),
            rate_limits: Arc::new(OkxRateLimits::default()),
        }
    }

    pub fn resolve_endpoints(&self, ctx: &VenueContext) -> OkxEndpoints {
        match &self.endpoints {
            Some(ep) => ep.clone(),
            None => OkxEndpoints::for_region(ctx.venues_config.borrow().settings.okx_region),
        }
    }

    fn fetch_ratio<'a>(
        &'a self,
        ctx: &'a VenueContext,
        query: StatsQuery,
        capability: CapabilityId,
        path: &'static str,
    ) -> BoxFuture<'a, Result<Vec<LongShortRatioPoint>, MarketError>> {
        Box::pin(async move {
            let symbol = resolve_swap_inst_id(&self.catalog, &query.listing, capability)?;
            if query.limit == 0 {
                return Ok(Vec::new());
            }
            let limit_str = format_smolstr!("{}", query.limit.min(OKX_RUBIK_MAX_LIMIT));
            let period = okx_stats_period(query.timeframe);
            let endpoints = self.resolve_endpoints(ctx);
            let url = endpoints.http_url(
                path,
                &[
                    ("instId", symbol.as_str()),
                    ("period", period),
                    ("limit", limit_str.as_str()),
                ],
            )?;
            let rows: Vec<OkxRatioWire> = get_okx_data(
                ctx,
                url,
                &ctx.transport.lifecycle().token(),
                &self.rate_limits,
            )
            .await?;
            let mut points: Vec<LongShortRatioPoint> = rows.into_iter().map(|r| r.0).collect();
            ensure_ascending_by_key(&mut points, |p| p.timestamp);
            Ok(points)
        })
    }
}

pub(crate) fn build_candles_url(
    base: &Url,
    path: &str,
    symbol: &str,
    bar: &str,
    limit: usize,
    start: Option<UnixMillis>,
    end: Option<UnixMillis>,
) -> Url {
    let limit_str = format_smolstr!("{limit}");
    let before_str = start
        .and_then(|s| s.as_i64().checked_sub(1))
        .filter(|&v| v >= 0)
        .map(|v| format_smolstr!("{v}"));
    let after_str = end.map(|e| format_smolstr!("{}", e.as_i64().saturating_add(1)));
    let mut params = Vec::with_capacity(5);
    params.push(("instId", symbol));
    params.push(("bar", bar));
    params.push(("limit", limit_str.as_str()));
    if let Some(before) = before_str.as_deref() {
        params.push(("before", before));
    }
    if let Some(after) = after_str.as_deref() {
        params.push(("after", after));
    }
    build_http_url(base, path, &params)
}

pub fn decode_candles_for_scope(scope: OkxScope, body: &[u8]) -> Result<Vec<Candle>, MarketError> {
    match scope {
        OkxScope::Spot => decode_okx_response::<OkxSpotCandleWire>(body)
            .map(|rows| rows.into_iter().map(|w| w.0).collect()),
        OkxScope::Swap => decode_okx_response::<OkxSwapCandleWire>(body)
            .map(|rows| rows.into_iter().map(|w| w.0).collect()),
    }
}

pub fn build_perp_snapshots_from_bodies(
    catalog: &CatalogIndex,
    route: &VenueRoute,
    tickers_body: &[u8],
    oi_body: &[u8],
    funding_body: &[u8],
    mark_body: &[u8],
) -> Result<Vec<PerpMarketSnapshot>, MarketError> {
    let tickers: Vec<OkxTickerDto<'_>> = decode_okx_response(tickers_body)?;
    let open_interests: Vec<OkxPublicOpenInterestDto<'_>> = decode_okx_response(oi_body)?;
    let funding_rates: Vec<OkxFundingRateDto<'_>> = decode_okx_response(funding_body)?;
    let mark_prices: Vec<OkxMarkPriceDto<'_>> = decode_okx_response(mark_body)?;

    let mut oi_map = AHashMap::with_capacity(open_interests.len());
    for row in &open_interests {
        oi_map.insert(row.inst_id.as_ref(), parse_public_open_interest(row));
    }
    let mut funding_map = AHashMap::with_capacity(funding_rates.len());
    for row in &funding_rates {
        funding_map.insert(row.inst_id.as_ref(), parse_funding_rate(row));
    }
    let mut mark_map = AHashMap::with_capacity(mark_prices.len());
    for row in &mark_prices {
        if let Some(px) = parse_mark_price(row) {
            mark_map.insert(row.inst_id.as_ref(), px);
        }
    }

    let mut out = Vec::with_capacity(tickers.len());
    let mut indexed_seen = 0usize;
    for row in &tickers {
        let Some(listing) = catalog.resolve_linear_perp_listing(route, row.inst_id.as_ref()) else {
            continue;
        };
        indexed_seen += 1;
        let oi = oi_map.get(row.inst_id.as_ref());
        let funding = funding_map.get(row.inst_id.as_ref());
        let mark_price = mark_map.get(row.inst_id.as_ref()).copied();
        if let Ok(snap) = parse_perp_snapshot(listing, row, oi, funding, mark_price) {
            out.push(snap);
        }
    }
    if indexed_seen > 0 && out.is_empty() {
        return Err(MarketError::Protocol {
            reason: SmolStr::new_static("failed to parse any okx perp ticker"),
        });
    }
    Ok(out)
}

fn push_items<T>(
    producer: &StreamProducer<T>,
    items: impl IntoIterator<Item = T>,
) -> TextFrameControl {
    for item in items {
        if matches!(producer.try_push(item), PushOutcome::Closed) {
            return TextFrameControl::Closed;
        }
    }
    TextFrameControl::Continue
}

impl VenueAdapter for OkxAdapter {
    fn venue_id(&self) -> VenueId {
        VenueId::Okx
    }

    fn probe_target(&self, ctx: &VenueContext) -> Option<VenueProbeTarget> {
        let url = Url::parse(self.resolve_endpoints(ctx).ws_public_url().as_str()).ok()?;
        Some(VenueProbeTarget {
            route_key: OKX_ROUTE_KEY,
            url,
            label: SmolStr::new_static("OKX"),
            short_label: SmolStr::new_static("OKX"),
        })
    }

    fn load_catalog<'a>(
        &'a self,
        ctx: &'a VenueContext,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<LoadedCatalog, MarketError>> {
        Box::pin(async move {
            let epoch = self.catalog_epoch.load(Ordering::Acquire);
            let base = self.resolve_endpoints(ctx).http_base_url()?;
            let spot_url =
                build_http_url(&base, "/api/v5/public/instruments", &[("instType", "SPOT")]);
            let swap_url =
                build_http_url(&base, "/api/v5/public/instruments", &[("instType", "SWAP")]);
            let profile = catalog_http_profile();
            let (spot_body, swap_body) = tokio::try_join!(
                fetch_okx_body_with_profile(ctx, spot_url, profile, cancel, &self.rate_limits),
                fetch_okx_body_with_profile(ctx, swap_url, profile, cancel, &self.rate_limits),
            )?;

            let spot_rows: Vec<OkxInstrumentDto<'_>> = decode_okx_response(&spot_body)?;
            let swap_rows: Vec<OkxInstrumentDto<'_>> = decode_okx_response(&swap_body)?;

            let spot_route = VenueRoute::new_static(VenueId::Okx, OKX_SPOT);
            let swap_route = VenueRoute::new_static(VenueId::Okx, OKX_SWAP);
            let scopes = vec![
                ScopeDescriptor {
                    route: spot_route.clone(),
                    capabilities: scope_capabilities(OkxScope::Spot),
                    has_catalog: true,
                },
                ScopeDescriptor {
                    route: swap_route.clone(),
                    capabilities: scope_capabilities(OkxScope::Swap),
                    has_catalog: true,
                },
            ];

            let mut listings = Vec::with_capacity(spot_rows.len() + swap_rows.len());
            for row in &spot_rows {
                if let Some(item) = parse_instrument(OkxScope::Spot, &spot_route, row) {
                    listings.push(item);
                }
            }
            for row in &swap_rows {
                if let Some(item) = parse_instrument(OkxScope::Swap, &swap_route, row) {
                    listings.push(item);
                }
            }

            if cancel.is_cancelled() || self.catalog_epoch.load(Ordering::Acquire) != epoch {
                return Err(MarketError::Cancelled);
            }

            self.catalog
                .store(Arc::new(CatalogIndex::from_listings(&listings)));
            Ok(LoadedCatalog { scopes, listings })
        })
    }

    fn disconnect(&self) {
        self.catalog_epoch.fetch_add(1, Ordering::AcqRel);
        self.catalog.store(Arc::new(CatalogIndex::default()));
        self.next_ws_id.store(0, Ordering::Release);
        self.rate_limits.clear();
    }

    fn supported_timeframes(&self, route: &VenueRoute) -> Result<Vec<TimeFrame>, MarketError> {
        parse_scope(route)?;
        Ok(OKX_TIMEFRAMES.to_vec())
    }

    fn supported_adjustments(&self, route: &VenueRoute) -> Result<Vec<Adjustment>, MarketError> {
        parse_scope(route)?;
        Ok(vec![Adjustment::None])
    }

    fn order_book_depth(&self, route: &VenueRoute) -> Result<u16, MarketError> {
        parse_scope(route)?;
        Ok(OKX_ORDER_BOOK_MAX_DEPTH)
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

impl MarketFeedAdapter for OkxAdapter {
    fn candles<'a>(
        &'a self,
        ctx: &'a VenueContext,
        query: CandleQuery,
    ) -> BoxFuture<'a, Result<Vec<Candle>, MarketError>> {
        Box::pin(async move {
            let (scope, symbol) = resolve_listing_inst_id(&self.catalog, &query.listing)?;
            validate_adjustment(query.adjustment)?;
            let bar = okx_bar(query.timeframe)?;
            if let (Some(start), Some(end)) = (query.start, query.end)
                && start > end
            {
                return Err(MarketError::InvalidRequest {
                    reason: SmolStr::new_static("candle start must not exceed end"),
                });
            }
            if query.limit == 0 {
                return Ok(Vec::new());
            }

            let base = self.resolve_endpoints(ctx).http_base_url()?;
            let cancel = ctx.transport.lifecycle().token();
            let profile = standard_http_profile();
            let target_limit = query.limit.min(OKX_CANDLES_MAX_LIMIT);
            let recent_url = build_candles_url(
                &base,
                "/api/v5/market/candles",
                symbol.as_str(),
                bar,
                target_limit,
                query.start,
                query.end,
            );
            let recent_body =
                fetch_okx_body_with_profile(ctx, recent_url, profile, &cancel, &self.rate_limits)
                    .await?;
            let mut candles = decode_candles_for_scope(scope, &recent_body)?;
            ensure_ascending_by_key(&mut candles, |c| c.open_time);

            if candles.is_empty() && (query.end.is_some() || query.start.is_some()) {
                let history_url = build_candles_url(
                    &base,
                    "/api/v5/market/history-candles",
                    symbol.as_str(),
                    bar,
                    query.limit.min(OKX_HISTORY_CANDLES_MAX_LIMIT),
                    query.start,
                    query.end,
                );
                let hist_body = fetch_okx_body_with_profile(
                    ctx,
                    history_url,
                    profile,
                    &cancel,
                    &self.rate_limits,
                )
                .await?;
                candles = decode_candles_for_scope(scope, &hist_body)?;
                ensure_ascending_by_key(&mut candles, |c| c.open_time);
            } else if !candles.is_empty()
                && candles.len() < target_limit
                && query.end.is_some()
                && let Some(oldest) = candles.first().map(|c| c.open_time)
                && query.start.is_none_or(|start| oldest > start)
                && let Some(backfill_end) = oldest.as_i64().checked_sub(1).and_then(UnixMillis::new)
            {
                let remaining = (target_limit - candles.len()).min(OKX_HISTORY_CANDLES_MAX_LIMIT);
                let history_url = build_candles_url(
                    &base,
                    "/api/v5/market/history-candles",
                    symbol.as_str(),
                    bar,
                    remaining,
                    query.start,
                    Some(backfill_end),
                );
                let hist_body = fetch_okx_body_with_profile(
                    ctx,
                    history_url,
                    profile,
                    &cancel,
                    &self.rate_limits,
                )
                .await?;
                let mut older = decode_candles_for_scope(scope, &hist_body)?;
                if !older.is_empty() {
                    ensure_ascending_by_key(&mut older, |c| c.open_time);
                    older.extend(candles);
                    ensure_ascending_by_key(&mut older, |c| c.open_time);
                    older.dedup_by_key(|c| c.open_time);
                    candles = older;
                }
            }

            Ok(candles)
        })
    }

    fn subscribe_candles<'a>(
        &'a self,
        ctx: &'a VenueContext,
        listing: ListingKey,
        timeframe: TimeFrame,
        adjustment: Adjustment,
    ) -> BoxFuture<'a, Result<DataStream<Candle>, MarketError>> {
        Box::pin(async move {
            let (scope, inst_id) = resolve_listing_inst_id(&self.catalog, &listing)?;
            validate_adjustment(adjustment)?;
            let bar = okx_bar(timeframe)?;
            let channel = format_smolstr!("candle{bar}");
            let endpoints = self.resolve_endpoints(ctx);
            let filter = OkxWsFilter::Instrument { channel, inst_id };
            let (_, ws_sub, active_sub_id) = open_ws_subscription(
                ctx,
                &endpoints,
                OkxWsTarget::Business,
                &self.next_ws_id,
                &filter,
            )
            .await?;
            Ok(spawn_ws_stream(
                ctx,
                ws_sub,
                active_sub_id,
                filter,
                move |text, sub_id, flt, producer| match scope {
                    OkxScope::Spot => {
                        match decode_okx_ws_push::<OkxSpotCandleWire>(text, sub_id, flt) {
                            OkxWsDecode::Ignore => TextFrameControl::Continue,
                            OkxWsDecode::ProtocolError => TextFrameControl::ProtocolError,
                            OkxWsDecode::MatchedParseError => {
                                producer.mark_gap();
                                TextFrameControl::Continue
                            }
                            OkxWsDecode::Payload { data, .. } => {
                                push_items(producer, data.into_iter().map(|w| w.0))
                            }
                        }
                    }
                    OkxScope::Swap => {
                        match decode_okx_ws_push::<OkxSwapCandleWire>(text, sub_id, flt) {
                            OkxWsDecode::Ignore => TextFrameControl::Continue,
                            OkxWsDecode::ProtocolError => TextFrameControl::ProtocolError,
                            OkxWsDecode::MatchedParseError => {
                                producer.mark_gap();
                                TextFrameControl::Continue
                            }
                            OkxWsDecode::Payload { data, .. } => {
                                push_items(producer, data.into_iter().map(|w| w.0))
                            }
                        }
                    }
                },
            ))
        })
    }

    fn order_book<'a>(
        &'a self,
        ctx: &'a VenueContext,
        listing: ListingKey,
        depth: u16,
    ) -> BoxFuture<'a, Result<OrderBookSnapshot, MarketError>> {
        Box::pin(async move {
            let (_, symbol) = resolve_listing_inst_id(&self.catalog, &listing)?;
            let sz = validate_depth(depth)?;
            let sz_str = format_smolstr!("{sz}");
            let endpoints = self.resolve_endpoints(ctx);
            let url = endpoints.http_url(
                "/api/v5/market/books",
                &[("instId", symbol.as_str()), ("sz", sz_str.as_str())],
            )?;
            let rows: Vec<OkxRestBookWire> = get_okx_data(
                ctx,
                url,
                &ctx.transport.lifecycle().token(),
                &self.rate_limits,
            )
            .await?;
            let Some(first) = rows.into_iter().next() else {
                return Err(MarketError::NoOrderBook);
            };
            Ok(parse_rest_book(listing, first))
        })
    }

    fn subscribe_order_book<'a>(
        &'a self,
        ctx: &'a VenueContext,
        listing: ListingKey,
        depth: u16,
    ) -> BoxFuture<'a, Result<DataStream<OrderBookUpdate>, MarketError>> {
        Box::pin(async move {
            let (_, inst_id) = resolve_listing_inst_id(&self.catalog, &listing)?;
            let sz = validate_depth(depth)?;
            let full_snapshot_channel = sz <= 5;
            let channel = if full_snapshot_channel {
                SmolStr::new_static("books5")
            } else {
                SmolStr::new_static("books")
            };
            let filter = OkxWsFilter::Instrument { channel, inst_id };
            let endpoints = self.resolve_endpoints(ctx);
            let (session, ws_sub, active_sub_id) = open_ws_subscription(
                ctx,
                &endpoints,
                OkxWsTarget::Public,
                &self.next_ws_id,
                &filter,
            )
            .await?;
            let cfg = BookPumpConfig {
                session: Some(session),
                active_sub_id,
                next_ws_id: Arc::clone(&self.next_ws_id),
                listing,
                filter,
                tracker: OkxBookTracker::new(full_snapshot_channel),
            };
            Ok(spawn_book_stream(ctx, ws_sub, cfg))
        })
    }

    fn trades<'a>(
        &'a self,
        ctx: &'a VenueContext,
        listing: ListingKey,
        limit: usize,
    ) -> BoxFuture<'a, Result<Vec<MarketTrade>, MarketError>> {
        Box::pin(async move {
            let (_, symbol) = resolve_listing_inst_id(&self.catalog, &listing)?;
            if limit == 0 {
                return Ok(Vec::new());
            }
            let limit_str = format_smolstr!("{}", limit.min(OKX_TRADES_MAX_LIMIT));
            let endpoints = self.resolve_endpoints(ctx);
            let url = endpoints.http_url(
                "/api/v5/market/trades",
                &[("instId", symbol.as_str()), ("limit", limit_str.as_str())],
            )?;
            let rows: Vec<OkxTradeWire> = get_okx_data(
                ctx,
                url,
                &ctx.transport.lifecycle().token(),
                &self.rate_limits,
            )
            .await?;
            let mut trades: Vec<MarketTrade> = rows
                .into_iter()
                .map(OkxTradeWire::into_market_trade)
                .collect();
            ensure_ascending_by_key(&mut trades, |t| (t.timestamp, t.id));
            Ok(trades)
        })
    }

    fn subscribe_trades<'a>(
        &'a self,
        ctx: &'a VenueContext,
        listing: ListingKey,
    ) -> BoxFuture<'a, Result<DataStream<MarketTrade>, MarketError>> {
        Box::pin(async move {
            let (_, inst_id) = resolve_listing_inst_id(&self.catalog, &listing)?;
            let endpoints = self.resolve_endpoints(ctx);
            let filter = OkxWsFilter::Instrument {
                channel: SmolStr::new_static("trades"),
                inst_id,
            };
            let (_, ws_sub, active_sub_id) = open_ws_subscription(
                ctx,
                &endpoints,
                OkxWsTarget::Public,
                &self.next_ws_id,
                &filter,
            )
            .await?;
            Ok(spawn_ws_stream(
                ctx,
                ws_sub,
                active_sub_id,
                filter,
                |text, sub_id, flt, producer| match decode_okx_ws_push::<OkxTradeWire>(
                    text, sub_id, flt,
                ) {
                    OkxWsDecode::Ignore => TextFrameControl::Continue,
                    OkxWsDecode::ProtocolError => TextFrameControl::ProtocolError,
                    OkxWsDecode::MatchedParseError => {
                        producer.mark_gap();
                        TextFrameControl::Continue
                    }
                    OkxWsDecode::Payload { data, .. } => push_items(
                        producer,
                        data.into_iter().map(OkxTradeWire::into_market_trade),
                    ),
                },
            ))
        })
    }

    fn subscribe_force_orders<'a>(
        &'a self,
        ctx: &'a VenueContext,
        route: VenueRoute,
    ) -> BoxFuture<'a, Result<DataStream<ForceOrder>, MarketError>> {
        Box::pin(async move {
            require_swap_scope(&route, CapabilityId::ForceOrder)?;
            let endpoints = self.resolve_endpoints(ctx);
            let filter = OkxWsFilter::InstType {
                channel: SmolStr::new_static("liquidation-orders"),
                inst_type: "SWAP",
            };
            let (_, ws_sub, active_sub_id) = open_ws_subscription(
                ctx,
                &endpoints,
                OkxWsTarget::Public,
                &self.next_ws_id,
                &filter,
            )
            .await?;
            let catalog = Arc::clone(&self.catalog);
            Ok(spawn_ws_stream(
                ctx,
                ws_sub,
                active_sub_id,
                filter,
                move |text, sub_id, flt, producer| match decode_okx_ws_push::<OkxLiquidationDto<'_>>(
                    text, sub_id, flt,
                ) {
                    OkxWsDecode::Ignore => TextFrameControl::Continue,
                    OkxWsDecode::ProtocolError => TextFrameControl::ProtocolError,
                    OkxWsDecode::MatchedParseError => {
                        producer.mark_gap();
                        TextFrameControl::Continue
                    }
                    OkxWsDecode::Payload { data, .. } => {
                        let guard = catalog.load();
                        for item in &data {
                            if let Some(listing) =
                                guard.resolve_listing_ref(OkxScope::Swap, item.inst_id.as_ref())
                            {
                                let orders = parse_liquidation(listing, item);
                                if push_items(producer, orders) == TextFrameControl::Closed {
                                    return TextFrameControl::Closed;
                                }
                            }
                        }
                        TextFrameControl::Continue
                    }
                },
            ))
        })
    }

    fn ticker<'a>(
        &'a self,
        ctx: &'a VenueContext,
        listing: ListingKey,
    ) -> BoxFuture<'a, Result<Ticker, MarketError>> {
        Box::pin(async move {
            let (scope, symbol) = resolve_listing_inst_id(&self.catalog, &listing)?;
            let endpoints = self.resolve_endpoints(ctx);
            let url =
                endpoints.http_url("/api/v5/market/ticker", &[("instId", symbol.as_str())])?;
            let body = fetch_okx_body_with_profile(
                ctx,
                url,
                standard_http_profile(),
                &ctx.transport.lifecycle().token(),
                &self.rate_limits,
            )
            .await?;
            let rows: Vec<OkxTickerDto<'_>> = decode_okx_response(&body)?;
            let Some(first) = rows.first() else {
                return Err(MarketError::listing_not_found(listing));
            };
            let inverse_cs = if scope == OkxScope::Swap {
                self.catalog
                    .load()
                    .swap_inverse_contract_size(symbol.as_str())
            } else {
                None
            };
            parse_ticker(scope, listing, inverse_cs, first)
        })
    }

    fn all_tickers<'a>(
        &'a self,
        ctx: &'a VenueContext,
        route: VenueRoute,
    ) -> BoxFuture<'a, Result<Vec<Ticker>, MarketError>> {
        Box::pin(async move {
            let scope = parse_scope(&route)?;
            let endpoints = self.resolve_endpoints(ctx);
            let url =
                endpoints.http_url("/api/v5/market/tickers", &[("instType", scope.inst_type())])?;
            let body = fetch_okx_body_with_profile(
                ctx,
                url,
                standard_http_profile(),
                &ctx.transport.lifecycle().token(),
                &self.rate_limits,
            )
            .await?;
            let rows: Vec<OkxTickerDto<'_>> = decode_okx_response(&body)?;
            let catalog = self.catalog.load();
            let mut out = Vec::with_capacity(rows.len());
            let mut indexed_seen = 0usize;
            for row in &rows {
                let Some(listing) = catalog.resolve_listing_ref(scope, row.inst_id.as_ref()) else {
                    continue;
                };
                indexed_seen += 1;
                let inverse_cs = if scope == OkxScope::Swap {
                    catalog.swap_inverse_contract_size(row.inst_id.as_ref())
                } else {
                    None
                };
                if let Ok(ticker) = parse_ticker(scope, listing.clone(), inverse_cs, row) {
                    out.push(ticker);
                }
            }
            if indexed_seen > 0 && out.is_empty() {
                return Err(MarketError::Protocol {
                    reason: SmolStr::new_static("failed to parse any okx ticker"),
                });
            }
            Ok(out)
        })
    }

    fn all_perp_snapshots<'a>(
        &'a self,
        ctx: &'a VenueContext,
        route: VenueRoute,
    ) -> BoxFuture<'a, Result<Vec<PerpMarketSnapshot>, MarketError>> {
        Box::pin(async move {
            require_swap_scope(&route, CapabilityId::PerpSnapshots)?;
            let base = self.resolve_endpoints(ctx).http_base_url()?;
            let cancel = ctx.transport.lifecycle().token();
            let profile = standard_http_profile();
            let tickers_url =
                build_http_url(&base, "/api/v5/market/tickers", &[("instType", "SWAP")]);
            let oi_url = build_http_url(
                &base,
                "/api/v5/public/open-interest",
                &[("instType", "SWAP")],
            );
            let funding_url =
                build_http_url(&base, "/api/v5/public/funding-rate", &[("instId", "ANY")]);
            let mark_url =
                build_http_url(&base, "/api/v5/public/mark-price", &[("instType", "SWAP")]);
            let (tickers_body, oi_body, funding_body, mark_body) = tokio::try_join!(
                fetch_okx_body_with_profile(ctx, tickers_url, profile, &cancel, &self.rate_limits),
                fetch_okx_body_with_profile(ctx, oi_url, profile, &cancel, &self.rate_limits),
                fetch_okx_body_with_profile(ctx, funding_url, profile, &cancel, &self.rate_limits),
                fetch_okx_body_with_profile(ctx, mark_url, profile, &cancel, &self.rate_limits),
            )?;

            let catalog = self.catalog.load();
            build_perp_snapshots_from_bodies(
                &catalog,
                &route,
                &tickers_body,
                &oi_body,
                &funding_body,
                &mark_body,
            )
        })
    }

    fn subscribe_ticker<'a>(
        &'a self,
        ctx: &'a VenueContext,
        listing: ListingKey,
    ) -> BoxFuture<'a, Result<DataStream<Ticker>, MarketError>> {
        Box::pin(async move {
            let (scope, inst_id) = resolve_listing_inst_id(&self.catalog, &listing)?;
            let endpoints = self.resolve_endpoints(ctx);
            let filter = OkxWsFilter::Instrument {
                channel: SmolStr::new_static("tickers"),
                inst_id: inst_id.clone(),
            };
            let (_, ws_sub, active_sub_id) = open_ws_subscription(
                ctx,
                &endpoints,
                OkxWsTarget::Public,
                &self.next_ws_id,
                &filter,
            )
            .await?;
            let catalog = Arc::clone(&self.catalog);
            Ok(spawn_ws_stream(
                ctx,
                ws_sub,
                active_sub_id,
                filter,
                move |text, sub_id, flt, producer| match decode_okx_ws_push::<OkxTickerDto<'_>>(
                    text, sub_id, flt,
                ) {
                    OkxWsDecode::Ignore => TextFrameControl::Continue,
                    OkxWsDecode::ProtocolError => TextFrameControl::ProtocolError,
                    OkxWsDecode::MatchedParseError => {
                        producer.mark_gap();
                        TextFrameControl::Continue
                    }
                    OkxWsDecode::Payload { data, .. } => {
                        let inverse_cs = if scope == OkxScope::Swap {
                            catalog.load().swap_inverse_contract_size(inst_id.as_str())
                        } else {
                            None
                        };
                        for row in &data {
                            if row.inst_id.as_ref() != inst_id.as_str() {
                                continue;
                            }
                            if let Ok(ticker) =
                                parse_ticker(scope, listing.clone(), inverse_cs, row)
                                && matches!(producer.try_push(ticker), PushOutcome::Closed)
                            {
                                return TextFrameControl::Closed;
                            }
                        }
                        TextFrameControl::Continue
                    }
                },
            ))
        })
    }
}

impl PerpStatsAdapter for OkxAdapter {
    fn open_interest<'a>(
        &'a self,
        ctx: &'a VenueContext,
        query: StatsQuery,
    ) -> BoxFuture<'a, Result<Vec<OpenInterestPoint>, MarketError>> {
        Box::pin(async move {
            let symbol =
                resolve_swap_inst_id(&self.catalog, &query.listing, CapabilityId::OpenInterest)?;
            if query.limit == 0 {
                return Ok(Vec::new());
            }
            let limit_str = format_smolstr!("{}", query.limit.min(OKX_RUBIK_MAX_LIMIT));
            let period = okx_stats_period(query.timeframe);
            let endpoints = self.resolve_endpoints(ctx);
            let url = endpoints.http_url(
                "/api/v5/rubik/stat/contracts/open-interest-history",
                &[
                    ("instId", symbol.as_str()),
                    ("period", period),
                    ("limit", limit_str.as_str()),
                ],
            )?;
            let rows: Vec<OkxOpenInterestWire> = get_okx_data(
                ctx,
                url,
                &ctx.transport.lifecycle().token(),
                &self.rate_limits,
            )
            .await?;
            let mut points: Vec<OpenInterestPoint> = rows.into_iter().map(|r| r.0).collect();
            ensure_ascending_by_key(&mut points, |p| p.timestamp);
            Ok(points)
        })
    }

    fn top_trader_account_ratio<'a>(
        &'a self,
        ctx: &'a VenueContext,
        query: StatsQuery,
    ) -> BoxFuture<'a, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.fetch_ratio(
            ctx,
            query,
            CapabilityId::TopTraderAccountRatio,
            "/api/v5/rubik/stat/contracts/long-short-account-ratio-contract-top-trader",
        )
    }

    fn top_trader_position_ratio<'a>(
        &'a self,
        ctx: &'a VenueContext,
        query: StatsQuery,
    ) -> BoxFuture<'a, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.fetch_ratio(
            ctx,
            query,
            CapabilityId::TopTraderPositionRatio,
            "/api/v5/rubik/stat/contracts/long-short-position-ratio-contract-top-trader",
        )
    }

    fn long_short_account_ratio<'a>(
        &'a self,
        ctx: &'a VenueContext,
        query: StatsQuery,
    ) -> BoxFuture<'a, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.fetch_ratio(
            ctx,
            query,
            CapabilityId::LongShortAccountRatio,
            "/api/v5/rubik/stat/contracts/long-short-account-ratio-contract",
        )
    }

    fn taker_volume<'a>(
        &'a self,
        ctx: &'a VenueContext,
        query: StatsQuery,
    ) -> BoxFuture<'a, Result<Vec<TakerVolumePoint>, MarketError>> {
        Box::pin(async move {
            let symbol =
                resolve_swap_inst_id(&self.catalog, &query.listing, CapabilityId::TakerVolume)?;
            if query.limit == 0 {
                return Ok(Vec::new());
            }
            let limit_str = format_smolstr!("{}", query.limit.min(OKX_RUBIK_MAX_LIMIT));
            let period = okx_stats_period(query.timeframe);
            let endpoints = self.resolve_endpoints(ctx);
            let url = endpoints.http_url(
                "/api/v5/rubik/stat/taker-volume-contract",
                &[
                    ("instId", symbol.as_str()),
                    ("period", period),
                    ("unit", "0"),
                    ("limit", limit_str.as_str()),
                ],
            )?;
            let rows: Vec<OkxTakerVolumeWire> = get_okx_data(
                ctx,
                url,
                &ctx.transport.lifecycle().token(),
                &self.rate_limits,
            )
            .await?;
            let mut points: Vec<TakerVolumePoint> = rows.into_iter().map(|r| r.0).collect();
            ensure_ascending_by_key(&mut points, |p| p.timestamp);
            Ok(points)
        })
    }
}

use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
};

use ahash::AHashMap;
use arc_swap::ArcSwap;
use data_core::{
    decimal::{Decimal, parse_positive_decimal},
    time::UnixMillis,
};
use market_model::{
    error::MarketError,
    instrument::{Instrument, ListingInfo, ListingKey, ListingStatus, QuantityKind},
    market::{
        Adjustment, Candle, CandleQuery, LongShortRatioPoint, MarketTrade, OpenInterestPoint,
        OrderBookSnapshot, PerpMarketSnapshot, StatsQuery, TakerVolumePoint, Ticker,
    },
    venue::{
        BINANCE_SPOT, BINANCE_USD_M_PERP, CapabilityId, CapabilitySet, ScopeDescriptor, VenueId,
        VenueRoute, venue_descriptor,
    },
};
use market_runtime::adapter::{LoadedCatalog, VenueContext};
use smol_str::{SmolStr, format_smolstr};
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::{
    dto::{
        CurrentOpenInterestDto, DepthSnapshotDto, ExchangeFilterDto, ExchangeInfoResponse,
        ExchangeSymbolDto, FundingInfoDto, KlineRowDto, OneOrMany, OpenInterestDto,
        PremiumIndexDto, RatioDto, RestTickerDto, RestTradeDto, TakerVolumeDto,
    },
    endpoints::{
        BinanceEndpoints, BinanceScope, CatalogIndex, binance_interval, clone_url_with_path,
        depth_request_limit, resolve_http_origin, resolve_listing, to_ascii_upper, url_with_path,
    },
    http::{
        BinanceRateLimits, catalog_http_profile, decode_json, ensure_sorted_levels, get_bytes,
        get_json, standard_http_profile,
    },
};

pub(crate) const PERP_OI_TOP_LIMIT: usize = 50;
pub(crate) const DEFAULT_FUNDING_INTERVAL_HOURS: u8 = 8;

pub fn parse_exchange_info_catalog(
    spot_body: &[u8],
    perp_body: &[u8],
) -> Result<(LoadedCatalog, CatalogIndex), MarketError> {
    let spot_info: ExchangeInfoResponse = decode_json(spot_body)?;
    let perp_info: ExchangeInfoResponse = decode_json(perp_body)?;
    Ok(build_loaded_catalog(spot_info, perp_info))
}

fn build_loaded_catalog(
    spot_info: ExchangeInfoResponse,
    perp_info: ExchangeInfoResponse,
) -> (LoadedCatalog, CatalogIndex) {
    let descriptor = venue_descriptor(VenueId::Binance);
    let scopes: Vec<ScopeDescriptor> = descriptor
        .scopes
        .iter()
        .map(|spec| ScopeDescriptor {
            route: VenueRoute::new_static(VenueId::Binance, spec.scope),
            capabilities: spec.capabilities,
            has_catalog: spec.has_catalog,
        })
        .collect();
    let spot_caps = BinanceScope::Spot.capabilities();
    let perp_caps = BinanceScope::UsdMPerp.capabilities();

    let mut listings = Vec::with_capacity(spot_info.symbols.len() + perp_info.symbols.len());
    let mut index = CatalogIndex::with_capacities(spot_info.symbols.len(), perp_info.symbols.len());
    append_exchange_listings(
        BinanceScope::Spot,
        spot_info.symbols,
        spot_caps,
        &mut listings,
        &mut index,
    );
    append_exchange_listings(
        BinanceScope::UsdMPerp,
        perp_info.symbols,
        perp_caps,
        &mut listings,
        &mut index,
    );
    (LoadedCatalog { scopes, listings }, index)
}

pub(crate) async fn load_catalog(
    endpoints: Option<&BinanceEndpoints>,
    ctx: &VenueContext,
    cancel: &CancellationToken,
    catalog: &ArcSwap<CatalogIndex>,
    catalog_epoch: &AtomicU64,
    rate_limits: &BinanceRateLimits,
) -> Result<LoadedCatalog, MarketError> {
    let epoch = catalog_epoch.load(Ordering::Acquire);
    let spot_origin = resolve_http_origin(endpoints, ctx, BinanceScope::Spot);
    let perp_origin = resolve_http_origin(endpoints, ctx, BinanceScope::UsdMPerp);
    let spot_url = url_with_path(spot_origin.as_str(), "/api/v3/exchangeInfo")?;
    let perp_url = url_with_path(perp_origin.as_str(), "/fapi/v1/exchangeInfo")?;
    let profile = catalog_http_profile();

    let (spot_info, perp_info) = tokio::try_join!(
        get_json::<ExchangeInfoResponse>(
            ctx,
            BinanceScope::Spot,
            spot_url,
            profile,
            rate_limits,
            cancel
        ),
        get_json::<ExchangeInfoResponse>(
            ctx,
            BinanceScope::UsdMPerp,
            perp_url,
            profile,
            rate_limits,
            cancel
        ),
    )?;

    if cancel.is_cancelled() || catalog_epoch.load(Ordering::Acquire) != epoch {
        return Err(MarketError::Cancelled);
    }

    let (loaded, index) = build_loaded_catalog(spot_info, perp_info);
    if cancel.is_cancelled() || catalog_epoch.load(Ordering::Acquire) != epoch {
        return Err(MarketError::Cancelled);
    }
    catalog.store(Arc::new(index));
    Ok(loaded)
}

fn append_exchange_listings(
    scope: BinanceScope,
    symbols: Vec<ExchangeSymbolDto>,
    capabilities: CapabilitySet,
    out: &mut Vec<ListingInfo>,
    index: &mut CatalogIndex,
) {
    let route = match scope {
        BinanceScope::Spot => VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
        BinanceScope::UsdMPerp => VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP),
    };

    for sym in symbols {
        if scope == BinanceScope::UsdMPerp
            && !matches!(
                sym.contract_type.as_deref(),
                Some("PERPETUAL" | "TRADIFI_PERPETUAL")
            )
        {
            continue;
        }
        if sym.symbol.is_empty() || sym.base_asset.is_empty() || sym.quote_asset.is_empty() {
            continue;
        }
        let Some((price_tick, qty_step)) = extract_tick_and_step(&sym.filters) else {
            continue;
        };
        let instrument = match scope {
            BinanceScope::Spot => Instrument::Spot {
                base: sym.base_asset,
                quote: sym.quote_asset,
                disambiguator: None,
            },
            BinanceScope::UsdMPerp => {
                let settle = sym
                    .margin_asset
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| sym.quote_asset.clone());
                Instrument::Perpetual {
                    base: sym.base_asset,
                    quote: sym.quote_asset,
                    settle,
                }
            }
        };
        let key = instrument.listing_key(route.clone());
        let status = map_listing_status(sym.status.as_str());
        index.insert(
            key.clone(),
            sym.symbol.as_str(),
            status == ListingStatus::Trading,
        );
        out.push(
            ListingInfo::new(
                key,
                instrument,
                sym.symbol,
                price_tick,
                qty_step,
                QuantityKind::BaseUnits,
                capabilities,
            )
            .with_status(status),
        );
    }
}

fn extract_tick_and_step(filters: &[ExchangeFilterDto]) -> Option<(Decimal, Decimal)> {
    let mut price_tick = None;
    let mut qty_step = None;
    for filter in filters {
        if filter.filter_type.as_str() == "PRICE_FILTER"
            && let Some(raw) = filter.tick_size.as_deref()
        {
            price_tick = parse_positive_decimal(raw);
        } else if filter.filter_type.as_str() == "LOT_SIZE"
            && let Some(raw) = filter.step_size.as_deref()
        {
            qty_step = parse_positive_decimal(raw);
        }
    }
    Some((price_tick?, qty_step?))
}

pub(crate) fn map_listing_status(raw: &str) -> ListingStatus {
    match raw {
        "TRADING" => ListingStatus::Trading,
        "PRE_TRADING" | "PENDING_TRADING" => ListingStatus::Scheduled,
        "DELIVERING" | "DELIVERED" | "CLOSE" => ListingStatus::Expired,
        "PRE_SETTLE" | "SETTLING" => ListingStatus::Settled,
        _ => ListingStatus::Halted,
    }
}

pub(crate) fn parse_candle_row(row: KlineRowDto, now_ms: i64) -> Candle {
    Candle {
        open_time: row.open_time,
        open: row.open,
        high: row.high,
        low: row.low,
        close: row.close,
        volume: row.volume,
        quote_volume: row.quote_volume.unwrap_or(Decimal::ZERO),
        is_closed: row.close_time.is_some_and(|ct| ct.as_i64() <= now_ms),
    }
}

pub fn parse_rest_klines(body: &[u8], now_ms: i64) -> Result<Vec<Candle>, MarketError> {
    let rows: Vec<KlineRowDto> = decode_json(body)?;
    let mut candles = Vec::with_capacity(rows.len());
    for row in rows {
        candles.push(parse_candle_row(row, now_ms));
    }
    Ok(candles)
}

pub(crate) async fn fetch_candles(
    endpoints: Option<&BinanceEndpoints>,
    ctx: &VenueContext,
    query: CandleQuery,
    catalog: &ArcSwap<CatalogIndex>,
    rate_limits: &BinanceRateLimits,
) -> Result<Vec<Candle>, MarketError> {
    let (scope, symbol) = resolve_listing(&query.listing, catalog)?;
    if query.adjustment != Adjustment::None {
        return Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("binance does not support price adjustments"),
        });
    }
    let interval = binance_interval(scope, query.timeframe)?;
    if let (Some(start), Some(end)) = (query.start, query.end)
        && start > end
    {
        return Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("candle start time exceeds end time"),
        });
    }
    if query.limit == 0 {
        return Ok(Vec::new());
    }

    let (path, max_limit) = match scope {
        BinanceScope::Spot => ("/api/v3/klines", 1000usize),
        BinanceScope::UsdMPerp => ("/fapi/v1/klines", 1500usize),
    };
    let origin = resolve_http_origin(endpoints, ctx, scope);
    let mut url = url_with_path(origin.as_str(), path)?;
    let limit_str = format_smolstr!("{}", query.limit.min(max_limit));
    {
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair("symbol", symbol.as_str());
        pairs.append_pair("interval", interval);
        pairs.append_pair("limit", limit_str.as_str());
        if let Some(start) = query.start {
            let start_str = format_smolstr!("{}", start.as_i64());
            pairs.append_pair("startTime", start_str.as_str());
        }
        if let Some(end) = query.end {
            let end_str = format_smolstr!("{}", end.as_i64());
            pairs.append_pair("endTime", end_str.as_str());
        }
    }

    let cancel = ctx.transport.lifecycle().token();
    let resp = get_bytes(
        ctx,
        scope,
        url,
        standard_http_profile(),
        rate_limits,
        &cancel,
    )
    .await?;
    let now_ms = resp.server_time.unwrap_or_else(UnixMillis::now).as_i64();
    parse_rest_klines(&resp.body, now_ms)
}

pub fn parse_rest_depth(
    listing: ListingKey,
    depth: u16,
    body: &[u8],
    fallback_timestamp: UnixMillis,
) -> Result<OrderBookSnapshot, MarketError> {
    let dto: DepthSnapshotDto = decode_json(body)?;
    let mut bids = dto.bids.0;
    let mut asks = dto.asks.0;
    ensure_sorted_levels(&mut bids, &mut asks);
    bids.truncate(depth as usize);
    asks.truncate(depth as usize);
    Ok(OrderBookSnapshot {
        listing,
        sequence: dto.last_update_id,
        timestamp: dto.event_time.unwrap_or(fallback_timestamp),
        bids,
        asks,
    })
}

pub(crate) async fn fetch_order_book(
    endpoints: Option<&BinanceEndpoints>,
    ctx: &VenueContext,
    listing: ListingKey,
    depth: u16,
    cancel: &CancellationToken,
    catalog: &ArcSwap<CatalogIndex>,
    rate_limits: &BinanceRateLimits,
) -> Result<OrderBookSnapshot, MarketError> {
    let (scope, symbol) = resolve_listing(&listing, catalog)?;
    let limit = depth_request_limit(scope, depth)?;
    let path = match scope {
        BinanceScope::Spot => "/api/v3/depth",
        BinanceScope::UsdMPerp => "/fapi/v1/depth",
    };
    let origin = resolve_http_origin(endpoints, ctx, scope);
    let mut url = url_with_path(origin.as_str(), path)?;
    let limit_str = format_smolstr!("{limit}");
    url.query_pairs_mut()
        .append_pair("symbol", symbol.as_str())
        .append_pair("limit", limit_str.as_str());

    let resp = get_bytes(
        ctx,
        scope,
        url,
        standard_http_profile(),
        rate_limits,
        cancel,
    )
    .await?;
    let fallback_ts = resp.server_time.unwrap_or_else(UnixMillis::now);
    parse_rest_depth(listing, depth, &resp.body, fallback_ts)
}

pub(crate) async fn fetch_trades(
    endpoints: Option<&BinanceEndpoints>,
    ctx: &VenueContext,
    listing: ListingKey,
    limit: usize,
    catalog: &ArcSwap<CatalogIndex>,
    rate_limits: &BinanceRateLimits,
) -> Result<Vec<MarketTrade>, MarketError> {
    let (scope, symbol) = resolve_listing(&listing, catalog)?;
    if limit == 0 {
        return Ok(Vec::new());
    }
    let path = match scope {
        BinanceScope::Spot => "/api/v3/trades",
        BinanceScope::UsdMPerp => "/fapi/v1/trades",
    };
    let origin = resolve_http_origin(endpoints, ctx, scope);
    let mut url = url_with_path(origin.as_str(), path)?;
    let limit_str = format_smolstr!("{}", limit.min(1000));
    url.query_pairs_mut()
        .append_pair("symbol", symbol.as_str())
        .append_pair("limit", limit_str.as_str());

    let cancel = ctx.transport.lifecycle().token();
    let dtos: Vec<RestTradeDto> = get_json(
        ctx,
        scope,
        url,
        standard_http_profile(),
        rate_limits,
        &cancel,
    )
    .await?;
    let mut trades = Vec::with_capacity(dtos.len());
    for dto in dtos {
        trades.push(dto.into_market_trade());
    }
    Ok(trades)
}

pub(crate) async fn fetch_ticker(
    endpoints: Option<&BinanceEndpoints>,
    ctx: &VenueContext,
    listing: ListingKey,
    catalog: &ArcSwap<CatalogIndex>,
    rate_limits: &BinanceRateLimits,
) -> Result<Ticker, MarketError> {
    let (scope, symbol) = resolve_listing(&listing, catalog)?;
    let path = ticker_path(scope);
    let origin = resolve_http_origin(endpoints, ctx, scope);
    let mut url = url_with_path(origin.as_str(), path)?;
    url.query_pairs_mut().append_pair("symbol", symbol.as_str());

    let cancel = ctx.transport.lifecycle().token();
    let resp = get_bytes(
        ctx,
        scope,
        url,
        standard_http_profile(),
        rate_limits,
        &cancel,
    )
    .await?;
    let dto: RestTickerDto<'_> = decode_json(&resp.body)?;
    Ok(parse_ticker(listing, &dto))
}

pub fn parse_all_tickers_body(
    scope: BinanceScope,
    body: &[u8],
    index: &CatalogIndex,
) -> Result<Vec<Ticker>, MarketError> {
    let dtos: Vec<RestTickerDto<'_>> = decode_json(body)?;
    let mut tickers = Vec::with_capacity(dtos.len());
    for dto in dtos {
        let Some(listing) = index.resolve_native_ref(scope, dto.symbol.as_ref()) else {
            continue;
        };
        tickers.push(parse_ticker(listing.clone(), &dto));
    }
    Ok(tickers)
}

pub(crate) async fn fetch_all_tickers(
    endpoints: Option<&BinanceEndpoints>,
    ctx: &VenueContext,
    route: VenueRoute,
    catalog: &ArcSwap<CatalogIndex>,
    rate_limits: &BinanceRateLimits,
) -> Result<Vec<Ticker>, MarketError> {
    let scope = BinanceScope::from_route(&route)?;
    let path = ticker_path(scope);
    let origin = resolve_http_origin(endpoints, ctx, scope);
    let url = url_with_path(origin.as_str(), path)?;

    let cancel = ctx.transport.lifecycle().token();
    let resp = get_bytes(
        ctx,
        scope,
        url,
        standard_http_profile(),
        rate_limits,
        &cancel,
    )
    .await?;
    let index = catalog.load();
    parse_all_tickers_body(scope, &resp.body, &index)
}

const fn ticker_path(scope: BinanceScope) -> &'static str {
    match scope {
        BinanceScope::Spot => "/api/v3/ticker/24hr",
        BinanceScope::UsdMPerp => "/fapi/v1/ticker/24hr",
    }
}

pub(crate) fn parse_ticker(listing: ListingKey, dto: &RestTickerDto<'_>) -> Ticker {
    Ticker {
        listing,
        timestamp: dto.close_time.unwrap_or(UnixMillis::ZERO),
        monotonic_id: None,
        open: dto.open_price.0,
        high: dto.high_price.0,
        low: dto.low_price.0,
        last: dto.last_price.0,
        volume: dto.volume.0,
        quote_volume: dto.quote_volume.0,
        mark_price: None,
        index_price: None,
    }
}

struct PerpSnapshotEntry {
    native_symbol: SmolStr,
    snapshot: PerpMarketSnapshot,
}

pub(crate) fn build_perp_snapshot(
    listing: ListingKey,
    ticker_dto: &RestTickerDto<'_>,
    premium: Option<&PremiumIndexDto<'_>>,
    funding_interval_hours: Option<u8>,
) -> PerpMarketSnapshot {
    let ticker = parse_ticker(listing, ticker_dto);
    let (mark_price, index_price, funding_rate, next_funding_time) = match premium {
        Some(dto) => (
            dto.mark_price.0,
            dto.index_price.0,
            dto.last_funding_rate.0,
            dto.next_funding_time.filter(|ts| ts.as_i64() > 0),
        ),
        None => (None, None, None, None),
    };
    PerpMarketSnapshot {
        listing: ticker.listing,
        timestamp: ticker.timestamp,
        open: ticker.open,
        high: ticker.high,
        low: ticker.low,
        last: ticker.last,
        volume: ticker.volume,
        quote_volume: ticker.quote_volume,
        mark_price,
        index_price,
        funding_rate,
        funding_interval_hours: Some(
            funding_interval_hours.unwrap_or(DEFAULT_FUNDING_INTERVAL_HOURS),
        ),
        next_funding_time,
        open_interest: None,
        open_interest_notional: None,
    }
}

struct OiFanoutState {
    cursor: AtomicUsize,
    abort: AtomicBool,
    cancelled: AtomicBool,
    rate_limited: AtomicBool,
}

async fn run_oi_worker(
    ctx: &VenueContext,
    oi_base_url: &Url,
    rate_limits: &BinanceRateLimits,
    cancel: &CancellationToken,
    entries: &[PerpSnapshotEntry],
    oi_limit: usize,
    state: &OiFanoutState,
) -> Vec<(usize, Decimal)> {
    let mut results = Vec::new();
    let profile = standard_http_profile();
    loop {
        if state.abort.load(Ordering::Acquire) || cancel.is_cancelled() {
            if cancel.is_cancelled() {
                state.cancelled.store(true, Ordering::Release);
            }
            break;
        }
        let idx = state.cursor.fetch_add(1, Ordering::Relaxed);
        if idx >= oi_limit {
            break;
        }
        let mut url = oi_base_url.clone();
        url.query_pairs_mut()
            .append_pair("symbol", entries[idx].native_symbol.as_str());
        match get_json::<CurrentOpenInterestDto>(
            ctx,
            BinanceScope::UsdMPerp,
            url,
            profile,
            rate_limits,
            cancel,
        )
        .await
        {
            Ok(dto) => results.push((idx, dto.open_interest.0)),
            Err(MarketError::Cancelled) => {
                state.cancelled.store(true, Ordering::Release);
                state.abort.store(true, Ordering::Release);
                break;
            }
            Err(MarketError::RateLimited) => {
                state.rate_limited.store(true, Ordering::Release);
                state.abort.store(true, Ordering::Release);
                break;
            }
            Err(_) => {}
        }
    }
    results
}

pub(crate) async fn fetch_all_perp_snapshots(
    endpoints: Option<&BinanceEndpoints>,
    ctx: &VenueContext,
    route: VenueRoute,
    catalog: &ArcSwap<CatalogIndex>,
    rate_limits: &BinanceRateLimits,
) -> Result<Vec<PerpMarketSnapshot>, MarketError> {
    BinanceScope::require_perp(&route, CapabilityId::PerpSnapshots)?;
    let origin = resolve_http_origin(endpoints, ctx, BinanceScope::UsdMPerp);
    let ticker_url = url_with_path(origin.as_str(), "/fapi/v1/ticker/24hr")?;
    let premium_url = clone_url_with_path(&ticker_url, "/fapi/v1/premiumIndex");
    let funding_info_url = clone_url_with_path(&ticker_url, "/fapi/v1/fundingInfo");
    let oi_base_url = clone_url_with_path(&ticker_url, "/fapi/v1/openInterest");
    let profile = standard_http_profile();

    let cancel = ctx.transport.lifecycle().token();
    let funding_info_fut = async {
        match get_bytes(
            ctx,
            BinanceScope::UsdMPerp,
            funding_info_url,
            profile,
            rate_limits,
            &cancel,
        )
        .await
        {
            Ok(resp) => Ok(Some(resp.body)),
            Err(MarketError::Cancelled) => Err(MarketError::Cancelled),
            Err(MarketError::RateLimited) => Err(MarketError::RateLimited),
            Err(_) => Ok(None),
        }
    };
    let (ticker_resp, premium_resp, funding_body_opt) = tokio::try_join!(
        get_bytes(
            ctx,
            BinanceScope::UsdMPerp,
            ticker_url,
            profile,
            rate_limits,
            &cancel
        ),
        get_bytes(
            ctx,
            BinanceScope::UsdMPerp,
            premium_url,
            profile,
            rate_limits,
            &cancel
        ),
        funding_info_fut,
    )?;

    let ticker_dtos: Vec<RestTickerDto<'_>> = decode_json(&ticker_resp.body)?;
    let premium_dtos: Vec<PremiumIndexDto<'_>> = decode_json(&premium_resp.body)?;
    let funding_info_dtos: Vec<FundingInfoDto<'_>> = funding_body_opt
        .as_deref()
        .and_then(|bytes| decode_json::<Vec<FundingInfoDto<'_>>>(bytes).ok())
        .unwrap_or_default();

    let mut premium_by_symbol = AHashMap::with_capacity(premium_dtos.len());
    for dto in premium_dtos {
        let key = to_ascii_upper(dto.symbol.as_ref());
        premium_by_symbol.insert(key, dto);
    }

    let mut funding_intervals = AHashMap::with_capacity(funding_info_dtos.len());
    for dto in funding_info_dtos {
        if let Some(hours) = dto.funding_interval_hours.filter(|&h| h > 0) {
            funding_intervals.insert(to_ascii_upper(dto.symbol.as_ref()), hours);
        }
    }

    let mut entries = Vec::with_capacity(ticker_dtos.len());
    {
        let index = catalog.load();
        for dto in ticker_dtos {
            let Some((listing, native_symbol)) =
                index.resolve_active_native_ref(BinanceScope::UsdMPerp, dto.symbol.as_ref())
            else {
                continue;
            };
            let premium = premium_by_symbol.get(native_symbol);
            let interval = funding_intervals.get(native_symbol).copied();
            let snapshot = build_perp_snapshot(listing.clone(), &dto, premium, interval);
            entries.push(PerpSnapshotEntry {
                native_symbol: native_symbol.clone(),
                snapshot,
            });
        }
    }

    entries.sort_by(|a, b| {
        let qa = a.snapshot.quote_volume.unwrap_or(Decimal::ZERO);
        let qb = b.snapshot.quote_volume.unwrap_or(Decimal::ZERO);
        qb.cmp(&qa)
            .then_with(|| a.native_symbol.cmp(&b.native_symbol))
    });

    let oi_limit = entries.len().min(PERP_OI_TOP_LIMIT);
    let fanout = OiFanoutState {
        cursor: AtomicUsize::new(0),
        abort: AtomicBool::new(false),
        cancelled: AtomicBool::new(false),
        rate_limited: AtomicBool::new(false),
    };
    let worker = || {
        run_oi_worker(
            ctx,
            &oi_base_url,
            rate_limits,
            &cancel,
            &entries,
            oi_limit,
            &fanout,
        )
    };
    let (r0, r1, r2, r3, r4, r5, r6, r7) = tokio::join!(
        worker(),
        worker(),
        worker(),
        worker(),
        worker(),
        worker(),
        worker(),
        worker(),
    );
    if fanout.cancelled.load(Ordering::Acquire) {
        return Err(MarketError::Cancelled);
    }
    if fanout.rate_limited.load(Ordering::Acquire) {
        return Err(MarketError::RateLimited);
    }
    for (idx, oi) in [r0, r1, r2, r3, r4, r5, r6, r7].into_iter().flatten() {
        let snapshot = &mut entries[idx].snapshot;
        snapshot.open_interest = Some(oi);
        snapshot.open_interest_notional =
            oi.checked_mul(snapshot.mark_price.unwrap_or(snapshot.last));
    }

    Ok(entries.into_iter().map(|entry| entry.snapshot).collect())
}

fn build_stats_url(
    endpoints: Option<&BinanceEndpoints>,
    ctx: &VenueContext,
    query: &StatsQuery,
    capability: CapabilityId,
    path: &'static str,
    catalog: &ArcSwap<CatalogIndex>,
) -> Result<Option<Url>, MarketError> {
    BinanceScope::require_perp(&query.listing.route, capability)?;
    let (_, symbol) = resolve_listing(&query.listing, catalog)?;
    if query.limit == 0 {
        return Ok(None);
    }
    let origin = resolve_http_origin(endpoints, ctx, BinanceScope::UsdMPerp);
    let mut url = url_with_path(origin.as_str(), path)?;
    let limit_str = format_smolstr!("{}", query.limit.min(500));
    url.query_pairs_mut()
        .append_pair("symbol", symbol.as_str())
        .append_pair("period", query.timeframe.label())
        .append_pair("limit", limit_str.as_str());
    Ok(Some(url))
}

pub(crate) async fn fetch_open_interest(
    endpoints: Option<&BinanceEndpoints>,
    ctx: &VenueContext,
    query: StatsQuery,
    catalog: &ArcSwap<CatalogIndex>,
    rate_limits: &BinanceRateLimits,
) -> Result<Vec<OpenInterestPoint>, MarketError> {
    let Some(url) = build_stats_url(
        endpoints,
        ctx,
        &query,
        CapabilityId::OpenInterest,
        "/futures/data/openInterestHist",
        catalog,
    )?
    else {
        return Ok(Vec::new());
    };
    let cancel = ctx.transport.lifecycle().token();
    let rows = get_json::<OneOrMany<OpenInterestDto>>(
        ctx,
        BinanceScope::UsdMPerp,
        url,
        standard_http_profile(),
        rate_limits,
        &cancel,
    )
    .await?
    .into_vec();
    let mut points = Vec::with_capacity(rows.len());
    for row in rows {
        points.push(OpenInterestPoint {
            timestamp: row.timestamp,
            quantity: row.sum_open_interest.0,
            notional: row.sum_open_interest_value.0,
        });
    }
    Ok(points)
}

pub(crate) async fn fetch_ratio(
    endpoints: Option<&BinanceEndpoints>,
    ctx: &VenueContext,
    query: StatsQuery,
    capability: CapabilityId,
    path: &'static str,
    catalog: &ArcSwap<CatalogIndex>,
    rate_limits: &BinanceRateLimits,
) -> Result<Vec<LongShortRatioPoint>, MarketError> {
    let Some(url) = build_stats_url(endpoints, ctx, &query, capability, path, catalog)? else {
        return Ok(Vec::new());
    };
    let cancel = ctx.transport.lifecycle().token();
    let rows = get_json::<OneOrMany<RatioDto>>(
        ctx,
        BinanceScope::UsdMPerp,
        url,
        standard_http_profile(),
        rate_limits,
        &cancel,
    )
    .await?
    .into_vec();
    let mut points = Vec::with_capacity(rows.len());
    for row in rows {
        points.push(LongShortRatioPoint {
            timestamp: row.timestamp,
            ratio: row.long_short_ratio.0,
        });
    }
    Ok(points)
}

pub(crate) async fn fetch_taker_volume(
    endpoints: Option<&BinanceEndpoints>,
    ctx: &VenueContext,
    query: StatsQuery,
    catalog: &ArcSwap<CatalogIndex>,
    rate_limits: &BinanceRateLimits,
) -> Result<Vec<TakerVolumePoint>, MarketError> {
    let Some(url) = build_stats_url(
        endpoints,
        ctx,
        &query,
        CapabilityId::TakerVolume,
        "/futures/data/takerlongshortRatio",
        catalog,
    )?
    else {
        return Ok(Vec::new());
    };
    let cancel = ctx.transport.lifecycle().token();
    let rows = get_json::<OneOrMany<TakerVolumeDto>>(
        ctx,
        BinanceScope::UsdMPerp,
        url,
        standard_http_profile(),
        rate_limits,
        &cancel,
    )
    .await?
    .into_vec();
    let mut points = Vec::with_capacity(rows.len());
    for row in rows {
        points.push(TakerVolumePoint {
            timestamp: row.timestamp,
            buy_volume: row.buy_vol.0,
            sell_volume: row.sell_vol.0,
        });
    }
    Ok(points)
}

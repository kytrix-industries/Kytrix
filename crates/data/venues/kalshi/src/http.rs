use std::collections::VecDeque;

use ahash::{AHashMap, AHashSet};
use bytes::Bytes;
use data_core::{decimal::Decimal, time::UnixMillis};
use futures::future::try_join_all;
use http::{HeaderMap, Method, StatusCode};
use market_model::{
    error::MarketError,
    prediction::{
        PredictionEventDetail, PredictionEventRef, PredictionEventsPage, PredictionEventsQuery,
        PredictionLegRef, PredictionOrderBook, PredictionPricePoint, PredictionRange,
        PredictionSeries, PredictionTrade,
    },
    venue::{KALSHI_PREDICT, VenueId, VenueRoute},
};
use market_runtime::adapter::VenueContext;
use parking_lot::RwLock;
use serde::de::DeserializeOwned;
use smol_str::{SmolStr, format_smolstr};
use tokio_util::sync::CancellationToken;
use transport::{
    error::TransportError,
    http::{HttpProfile, HttpRequest},
};
use url::Url;

use crate::{
    book::book_from_rest_response,
    credentials::KalshiSigner,
    dto::{
        KALSHI_ROUTE_KEY, KalshiBatchCandlesticksResponse, KalshiCandlestickDto,
        KalshiCandlesticksResponse, KalshiEventDetailResponse, KalshiEventDto,
        KalshiEventsResponse, KalshiLegSide, KalshiMarketDto, KalshiMarketsResponse,
        KalshiOrderbookResponse, KalshiPortfolioBalanceDto, KalshiTradesResponse, all_categories,
        contains_ascii_ignore_case, decode_trade_for_leg, map_event_card, map_event_detail,
        parse_kalshi_ts_auto, validate_kalshi_route,
    },
};

const DEFAULT_PAGE_SIZE: usize = 20;
const MAX_PAGE_SIZE: usize = 200;
const MAX_TRADES_LIMIT: usize = 1000;
const MAX_MARKETS_PAGES: usize = 16;
const MAX_CANDLESTICKS_BATCH_TICKERS: usize = 50;
const MAX_KALSHI_BODY_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_SERIES_CACHE_ENTRIES: usize = 8_192;
const SECS_HOUR_1: i64 = 3_600;
const SECS_HOUR_6: i64 = 21_600;
const SECS_DAY_1: i64 = 86_400;
const SECS_WEEK_1: i64 = 604_800;
const SECS_MONTH_1: i64 = 2_592_000;
const SECS_YEAR_1: i64 = 31_536_000;

struct SeriesCacheInner {
    map: AHashMap<SmolStr, SmolStr>,
    order: VecDeque<SmolStr>,
    max_entries: usize,
}

impl Default for SeriesCacheInner {
    fn default() -> Self {
        Self {
            map: AHashMap::new(),
            order: VecDeque::new(),
            max_entries: MAX_SERIES_CACHE_ENTRIES,
        }
    }
}

impl SeriesCacheInner {
    fn insert_pair(&mut self, market: &SmolStr, series: &str) {
        if let Some(existing) = self.map.get_mut(market) {
            if existing.as_str() != series {
                *existing = SmolStr::new(series);
            }
            return;
        }
        while self.map.len() >= self.max_entries {
            if let Some(oldest) = self.order.pop_front() {
                self.map.remove(&oldest);
            } else {
                break;
            }
        }
        self.order.push_back(market.clone());
        self.map.insert(market.clone(), SmolStr::new(series));
    }

    fn record_event_locked(&mut self, event: &KalshiEventDto, extra_markets: &[KalshiMarketDto]) {
        let event_series = event
            .series_ticker
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        for market in event.markets.iter().chain(extra_markets.iter()) {
            let series = market
                .series_ticker
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or(event_series);
            if let Some(series_ticker) = series {
                self.insert_pair(&market.ticker, series_ticker);
            }
        }
    }
}

#[derive(Default)]
pub struct SeriesTickerCache {
    inner: RwLock<SeriesCacheInner>,
}

impl SeriesTickerCache {
    pub fn with_capacity(max_entries: usize) -> Self {
        let cap = max_entries.max(1);
        Self {
            inner: RwLock::new(SeriesCacheInner {
                map: AHashMap::with_capacity(cap.min(256)),
                order: VecDeque::with_capacity(cap.min(256)),
                max_entries: cap,
            }),
        }
    }

    pub fn record_event(&self, event: &KalshiEventDto, extra_markets: &[KalshiMarketDto]) {
        let mut guard = self.inner.write();
        guard.record_event_locked(event, extra_markets);
    }

    pub fn record_events(&self, events: &[KalshiEventDto]) {
        if events.is_empty() {
            return;
        }
        let mut guard = self.inner.write();
        for event in events {
            guard.record_event_locked(event, &[]);
        }
    }

    pub fn get(&self, market_ticker: &str) -> Option<SmolStr> {
        self.inner.read().map.get(market_ticker).cloned()
    }

    pub fn len(&self) -> usize {
        self.inner.read().map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.inner.read().map.is_empty()
    }

    pub fn clear(&self) {
        let mut guard = self.inner.write();
        guard.map.clear();
        guard.order.clear();
    }
}

pub fn parse_base_url(base: &str) -> Result<Url, MarketError> {
    let mut url = Url::parse(base).map_err(|_| MarketError::InvalidRequest {
        reason: SmolStr::new_static("invalid kalshi endpoint url"),
    })?;
    if url.path_segments_mut().is_err() {
        return Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("kalshi endpoint url cannot be a base"),
        });
    }
    Ok(url)
}

pub fn extend_url(base: &Url, segments: &[&str], query: &[(&str, &str)]) -> Url {
    let mut url = base.clone();
    {
        let mut path = url
            .path_segments_mut()
            .expect("validated kalshi base url supports path segments");
        path.pop_if_empty();
        for segment in segments {
            path.push(segment);
        }
    }
    if !query.is_empty() {
        let mut pairs = url.query_pairs_mut();
        for (key, value) in query {
            pairs.append_pair(key, value);
        }
    }
    url
}

pub fn build_url(
    base: &str,
    segments: &[&str],
    query: &[(&str, &str)],
) -> Result<Url, MarketError> {
    let base_url = parse_base_url(base)?;
    Ok(extend_url(&base_url, segments, query))
}

pub fn map_transport_error(err: TransportError) -> MarketError {
    if err.is_cancelled() {
        MarketError::Cancelled
    } else if err.is_timeout() {
        MarketError::Timeout
    } else {
        MarketError::Network {
            reason: SmolStr::new(err.to_string()),
            retryable: true,
        }
    }
}

pub fn map_http_status(status: StatusCode, is_order_book: bool) -> MarketError {
    match status {
        StatusCode::UNAUTHORIZED => MarketError::CredentialsRequired(VenueId::Kalshi),
        StatusCode::FORBIDDEN => MarketError::InvalidRequest {
            reason: SmolStr::new_static("kalshi access forbidden"),
        },
        StatusCode::TOO_MANY_REQUESTS => MarketError::RateLimited,
        StatusCode::NOT_FOUND if is_order_book => MarketError::NoOrderBook,
        StatusCode::NOT_FOUND => MarketError::InvalidRequest {
            reason: SmolStr::new_static("kalshi resource not found"),
        },
        StatusCode::REQUEST_TIMEOUT | StatusCode::GATEWAY_TIMEOUT => MarketError::Timeout,
        s if s.is_server_error() => MarketError::Network {
            reason: format_smolstr!("kalshi server error (http {})", s.as_u16()),
            retryable: true,
        },
        s if s.is_client_error() => MarketError::InvalidRequest {
            reason: format_smolstr!("kalshi request rejected (http {})", s.as_u16()),
        },
        s => MarketError::Protocol {
            reason: format_smolstr!("unexpected kalshi http status {}", s.as_u16()),
        },
    }
}

async fn send_signed_get_bytes(
    ctx: &VenueContext,
    signer: &KalshiSigner,
    url: Url,
    is_order_book: bool,
    cancel: &CancellationToken,
) -> Result<Bytes, MarketError> {
    let ts = UnixMillis::now().as_i64();
    let headers: HeaderMap = signer
        .sign_headers("GET", url.path(), ts)
        .map_err(|_| MarketError::CredentialsRequired(VenueId::Kalshi))?;
    let request = HttpRequest {
        route_key: KALSHI_ROUTE_KEY,
        method: Method::GET,
        url,
        profile: HttpProfile::api(),
        headers,
        body: None,
    };
    let response = ctx
        .transport
        .http()
        .send(request, cancel)
        .await
        .map_err(map_transport_error)?;
    if !response.status.is_success() {
        return Err(map_http_status(response.status, is_order_book));
    }
    response
        .read_bytes_limited(MAX_KALSHI_BODY_BYTES, cancel)
        .await
        .map_err(map_transport_error)
}

async fn send_signed_get<T: DeserializeOwned>(
    ctx: &VenueContext,
    signer: &KalshiSigner,
    url: Url,
    is_order_book: bool,
    cancel: &CancellationToken,
) -> Result<T, MarketError> {
    let body = send_signed_get_bytes(ctx, signer, url, is_order_book, cancel).await?;
    serde_json::from_slice(&body).map_err(|err| MarketError::Protocol {
        reason: SmolStr::new(err.to_string()),
    })
}

pub async fn probe_auth(
    ctx: &VenueContext,
    base_url: &Url,
    signer: &KalshiSigner,
    cancel: &CancellationToken,
) -> Result<KalshiPortfolioBalanceDto, MarketError> {
    let url = extend_url(base_url, &["portfolio", "balance"], &[]);
    let transport_token = ctx.transport.lifecycle().token();
    tokio::select! {
        biased;
        _ = transport_token.cancelled() => Err(MarketError::Cancelled),
        res = send_signed_get(ctx, signer, url, false, cancel) => res,
    }
}

pub async fn fetch_events_page(
    ctx: &VenueContext,
    base_url: &Url,
    signer: &KalshiSigner,
    series_cache: &SeriesTickerCache,
    query: PredictionEventsQuery,
) -> Result<PredictionEventsPage, MarketError> {
    if query.venue != VenueId::Kalshi {
        return Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("unsupported venue for kalshi adapter"),
        });
    }
    let limit = if query.page_size == 0 {
        DEFAULT_PAGE_SIZE
    } else {
        query.page_size.min(MAX_PAGE_SIZE)
    };
    let limit_str = format_smolstr!("{limit}");
    let mut params = vec![
        ("limit", limit_str.as_str()),
        ("status", "open"),
        ("with_nested_markets", "true"),
    ];
    let cursor_trimmed = query
        .cursor
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty());
    if let Some(cursor) = cursor_trimmed {
        params.push(("cursor", cursor));
    }

    let url = extend_url(base_url, &["events"], &params);
    let cancel = ctx.transport.lifecycle().token();
    let resp: KalshiEventsResponse = send_signed_get(ctx, signer, url, false, &cancel).await?;

    series_cache.record_events(&resp.events);

    let route = VenueRoute::new_static(VenueId::Kalshi, KALSHI_PREDICT);
    let category_filter = query
        .category
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty() && !c.eq_ignore_ascii_case("all"));
    let search_filter = query
        .search
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let mut events = Vec::with_capacity(resp.events.len());
    for raw in &resp.events {
        let Some(card) = map_event_card(&route, raw) else {
            continue;
        };
        if let Some(cat) = category_filter
            && !card.category.key.eq_ignore_ascii_case(cat)
            && !card.category.label.eq_ignore_ascii_case(cat)
        {
            continue;
        }
        if let Some(needle) = search_filter {
            let matches_title = contains_ascii_ignore_case(card.title.as_str(), needle);
            let matches_id = contains_ascii_ignore_case(card.event.event_id.as_str(), needle);
            let matches_option = card
                .options
                .iter()
                .any(|opt| contains_ascii_ignore_case(opt.label.as_str(), needle));
            if !matches_title && !matches_id && !matches_option {
                continue;
            }
        }
        events.push(card);
    }

    let next_cursor = if resp.events.is_empty() {
        None
    } else {
        resp.cursor.filter(|c| {
            let trimmed = c.trim();
            !trimmed.is_empty() && Some(trimmed) != cursor_trimmed
        })
    };
    Ok(PredictionEventsPage {
        events,
        categories: all_categories(),
        next_cursor,
    })
}

pub async fn fetch_event_detail(
    ctx: &VenueContext,
    base_url: &Url,
    signer: &KalshiSigner,
    series_cache: &SeriesTickerCache,
    event: PredictionEventRef,
) -> Result<PredictionEventDetail, MarketError> {
    validate_kalshi_route(&event.route)?;
    let event_ticker = event.event_id.trim();
    if event_ticker.is_empty() {
        return Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("prediction event id must not be empty"),
        });
    }

    let cancel = ctx.transport.lifecycle().token();
    let url = extend_url(
        base_url,
        &["events", event_ticker],
        &[("with_nested_markets", "true")],
    );
    let mut resp: KalshiEventDetailResponse =
        send_signed_get(ctx, signer, url, false, &cancel).await?;

    let markets = if !resp.markets.is_empty() {
        resp.markets
    } else if !resp.event.markets.is_empty() {
        std::mem::take(&mut resp.event.markets)
    } else {
        fetch_all_event_markets(ctx, base_url, signer, event_ticker, &cancel).await?
    };

    series_cache.record_event(&resp.event, &markets);
    Ok(map_event_detail(event, &resp.event, &markets))
}

async fn fetch_all_event_markets(
    ctx: &VenueContext,
    base_url: &Url,
    signer: &KalshiSigner,
    event_ticker: &str,
    cancel: &CancellationToken,
) -> Result<Vec<KalshiMarketDto>, MarketError> {
    let mut all_markets = Vec::new();
    let mut cursor: Option<SmolStr> = None;
    let mut seen_cursors: AHashSet<SmolStr> = AHashSet::new();

    for _ in 0..MAX_MARKETS_PAGES {
        let mut params = Vec::with_capacity(3);
        params.push(("event_ticker", event_ticker));
        params.push(("limit", "200"));
        if let Some(c) = cursor.as_deref() {
            params.push(("cursor", c));
        }
        let markets_url = extend_url(base_url, &["markets"], &params);
        let page: KalshiMarketsResponse =
            send_signed_get(ctx, signer, markets_url, false, cancel).await?;
        let fetched_empty = page.markets.is_empty();
        all_markets.extend(page.markets);
        let next = page.cursor.filter(|c| !c.trim().is_empty());
        match next {
            Some(c) if !fetched_empty && seen_cursors.insert(c.clone()) => {
                cursor = Some(c);
            }
            _ => break,
        }
    }
    Ok(all_markets)
}

pub fn range_params(range: PredictionRange, now_secs: i64) -> (&'static str, i64, i64) {
    match range {
        PredictionRange::Hour1 => ("1", now_secs.saturating_sub(SECS_HOUR_1), now_secs),
        PredictionRange::Hour6 => ("1", now_secs.saturating_sub(SECS_HOUR_6), now_secs),
        PredictionRange::Day1 => ("60", now_secs.saturating_sub(SECS_DAY_1), now_secs),
        PredictionRange::Week1 => ("60", now_secs.saturating_sub(SECS_WEEK_1), now_secs),
        PredictionRange::Month1 => ("60", now_secs.saturating_sub(SECS_MONTH_1), now_secs),
        PredictionRange::All => ("1440", now_secs.saturating_sub(SECS_YEAR_1), now_secs),
    }
}

fn decode_candlestick_points(candles: &[KalshiCandlestickDto]) -> Vec<PredictionPricePoint> {
    let mut points = Vec::with_capacity(candles.len());
    for candle in candles {
        let Some(timestamp) = parse_kalshi_ts_auto(candle.end_period_ts) else {
            continue;
        };
        let Some(probability) = candle.yes_probability() else {
            continue;
        };
        points.push(PredictionPricePoint {
            timestamp,
            probability,
        });
    }
    points.sort_unstable_by_key(|p| p.timestamp);
    points.dedup_by_key(|p| p.timestamp);
    points
}

pub async fn fetch_prediction_series(
    ctx: &VenueContext,
    base_url: &Url,
    signer: &KalshiSigner,
    series_cache: &SeriesTickerCache,
    event: PredictionEventRef,
    legs: Vec<PredictionLegRef>,
    range: PredictionRange,
) -> Result<Vec<PredictionSeries>, MarketError> {
    validate_kalshi_route(&event.route)?;
    if legs.is_empty() {
        return Ok(Vec::new());
    }

    let mut ticker_uses: AHashMap<SmolStr, usize> = AHashMap::with_capacity(legs.len());
    let mut unique_tickers = Vec::with_capacity(legs.len());
    let mut parsed_sides = Vec::with_capacity(legs.len());
    for leg in &legs {
        validate_kalshi_route(&leg.market.event.route)?;
        let ticker = leg.market.market_id.trim();
        if ticker.is_empty() {
            return Err(MarketError::InvalidRequest {
                reason: SmolStr::new_static("kalshi market ticker must not be empty"),
            });
        }
        let side = KalshiLegSide::from_leg_id(leg.leg_id.as_str())?;
        parsed_sides.push(side);
        let key = SmolStr::new(ticker);
        let count = ticker_uses.entry(key.clone()).or_insert(0);
        if *count == 0 {
            unique_tickers.push(key);
        }
        *count += 1;
    }

    let now_secs = jiff::Timestamp::now().as_second();
    let (period_interval, start_ts, end_ts) = range_params(range, now_secs);
    let start_str = format_smolstr!("{start_ts}");
    let end_str = format_smolstr!("{end_ts}");
    let cancel = ctx.transport.lifecycle().token();

    let mut yes_points_by_ticker: AHashMap<SmolStr, Vec<PredictionPricePoint>> =
        AHashMap::with_capacity(unique_tickers.len());

    if unique_tickers.len() == 1
        && let Some(series) = series_cache.get(unique_tickers[0].as_str())
    {
        let ticker = unique_tickers.pop().expect("single unique ticker");
        let query = [
            ("start_ts", start_str.as_str()),
            ("end_ts", end_str.as_str()),
            ("period_interval", period_interval),
        ];
        let url = extend_url(
            base_url,
            &[
                "series",
                series.as_str(),
                "markets",
                ticker.as_str(),
                "candlesticks",
            ],
            &query,
        );
        let resp: KalshiCandlesticksResponse =
            send_signed_get(ctx, signer, url, false, &cancel).await?;
        yes_points_by_ticker.insert(ticker, decode_candlestick_points(&resp.candlesticks));
    } else {
        let futs = unique_tickers
            .chunks(MAX_CANDLESTICKS_BATCH_TICKERS)
            .map(|chunk| {
                let mut joined = String::with_capacity(chunk.len() * 20);
                for (i, t) in chunk.iter().enumerate() {
                    if i > 0 {
                        joined.push(',');
                    }
                    joined.push_str(t.as_str());
                }
                let url = extend_url(
                    base_url,
                    &["markets", "candlesticks"],
                    &[
                        ("market_tickers", joined.as_str()),
                        ("start_ts", start_str.as_str()),
                        ("end_ts", end_str.as_str()),
                        ("period_interval", period_interval),
                    ],
                );
                send_signed_get::<KalshiBatchCandlesticksResponse>(ctx, signer, url, false, &cancel)
            });
        let responses = try_join_all(futs).await?;
        for resp in responses {
            for entry in resp.markets {
                let key = SmolStr::new(entry.market_ticker.trim());
                if !key.is_empty() {
                    yes_points_by_ticker
                        .insert(key, decode_candlestick_points(&entry.candlesticks));
                }
            }
        }
    }

    let mut series_list = Vec::with_capacity(legs.len());
    for (leg, side) in legs.into_iter().zip(parsed_sides) {
        let ticker = leg.market.market_id.trim();
        let remaining = ticker_uses.get_mut(ticker).map(|c| {
            *c = c.saturating_sub(1);
            *c
        });
        let yes_points = if remaining == Some(0) {
            yes_points_by_ticker.remove(ticker).unwrap_or_default()
        } else {
            yes_points_by_ticker
                .get(ticker)
                .cloned()
                .unwrap_or_default()
        };
        let points = match side {
            KalshiLegSide::Yes => yes_points,
            KalshiLegSide::No => yes_points
                .into_iter()
                .map(|pt| PredictionPricePoint {
                    timestamp: pt.timestamp,
                    probability: Decimal::ONE - pt.probability,
                })
                .collect(),
        };
        series_list.push(PredictionSeries { leg, points });
    }

    Ok(series_list)
}

pub async fn fetch_prediction_order_book(
    ctx: &VenueContext,
    base_url: &Url,
    signer: &KalshiSigner,
    event: PredictionEventRef,
    leg: PredictionLegRef,
) -> Result<PredictionOrderBook, MarketError> {
    validate_kalshi_route(&event.route)?;
    validate_kalshi_route(&leg.market.event.route)?;
    let ticker = leg.market.market_id.trim();
    if ticker.is_empty() {
        return Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("kalshi market ticker must not be empty"),
        });
    }
    let side = KalshiLegSide::from_leg_id(leg.leg_id.as_str())?;
    let cancel = ctx.transport.lifecycle().token();
    let url = extend_url(base_url, &["markets", ticker, "orderbook"], &[]);
    let resp: KalshiOrderbookResponse = send_signed_get(ctx, signer, url, true, &cancel).await?;
    let book = book_from_rest_response(&resp);
    let tick_size = book.inferred_tick_size();
    Ok(book.project_for_leg(side, leg, tick_size, None, UnixMillis::now()))
}

pub async fn fetch_prediction_trades(
    ctx: &VenueContext,
    base_url: &Url,
    signer: &KalshiSigner,
    event: PredictionEventRef,
    leg: PredictionLegRef,
    limit: usize,
) -> Result<Vec<PredictionTrade>, MarketError> {
    validate_kalshi_route(&event.route)?;
    validate_kalshi_route(&leg.market.event.route)?;
    let ticker = leg.market.market_id.trim();
    if ticker.is_empty() {
        return Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("kalshi market ticker must not be empty"),
        });
    }
    let side = KalshiLegSide::from_leg_id(leg.leg_id.as_str())?;
    if limit == 0 {
        return Ok(Vec::new());
    }
    let effective_limit = limit.min(MAX_TRADES_LIMIT);
    let limit_str = format_smolstr!("{effective_limit}");
    let cancel = ctx.transport.lifecycle().token();
    let url = extend_url(
        base_url,
        &["markets", "trades"],
        &[("ticker", ticker), ("limit", limit_str.as_str())],
    );
    let resp: KalshiTradesResponse = send_signed_get(ctx, signer, url, false, &cancel).await?;
    let mut trades = Vec::with_capacity(resp.trades.len());
    for dto in &resp.trades {
        if let Some(msg_ticker) = dto
            .market_ticker
            .as_deref()
            .or(dto.ticker.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            && msg_ticker != ticker
        {
            continue;
        }
        if let Some(item) = decode_trade_for_leg(dto, &leg, side) {
            trades.push(item);
        }
    }
    trades.sort_by_key(|t| std::cmp::Reverse(t.timestamp));
    trades.truncate(effective_limit);
    Ok(trades)
}

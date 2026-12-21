use ahash::{AHashMap, AHashSet};
use data_core::{decimal::Decimal, time::UnixMillis};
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
        KALSHI_ROUTE_KEY, KalshiCandlesticksResponse, KalshiEventDetailResponse,
        KalshiEventsResponse, KalshiLegSide, KalshiMarketsResponse, KalshiOrderbookResponse,
        KalshiPortfolioBalanceDto, KalshiTradesResponse, all_categories, decode_trade_for_leg,
        map_event_card, map_event_detail, parse_kalshi_ts_auto, validate_kalshi_route,
    },
};

const DEFAULT_PAGE_SIZE: usize = 20;
const MAX_PAGE_SIZE: usize = 200;
const MAX_TRADES_LIMIT: usize = 1000;
const SECS_HOUR_1: i64 = 3_600;
const SECS_HOUR_6: i64 = 21_600;
const SECS_DAY_1: i64 = 86_400;
const SECS_WEEK_1: i64 = 604_800;
const SECS_MONTH_1: i64 = 2_592_000;
const SECS_YEAR_1: i64 = 31_536_000;

#[derive(Default)]
pub struct SeriesTickerCache {
    market_to_series: RwLock<AHashMap<SmolStr, SmolStr>>,
}

impl SeriesTickerCache {
    pub fn record_event(
        &self,
        event: &crate::dto::KalshiEventDto,
        extra_markets: &[crate::dto::KalshiMarketDto],
    ) {
        let event_series = event
            .series_ticker
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let mut guard = self.market_to_series.write();
        for market in event.markets.iter().chain(extra_markets.iter()) {
            let series = market
                .series_ticker
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or(event_series);
            if let Some(series_ticker) = series {
                guard.insert(market.ticker.clone(), SmolStr::new(series_ticker));
            }
        }
    }

    pub fn get(&self, market_ticker: &str) -> Option<SmolStr> {
        self.market_to_series.read().get(market_ticker).cloned()
    }

    pub fn clear(&self) {
        self.market_to_series.write().clear();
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

pub fn build_url(
    base: &str,
    segments: &[&str],
    query: &[(&str, &str)],
) -> Result<Url, MarketError> {
    let mut url = parse_base_url(base)?;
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
    Ok(url)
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
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            MarketError::CredentialsRequired(VenueId::Kalshi)
        }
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

async fn send_signed_get<T: DeserializeOwned>(
    ctx: &VenueContext,
    signer: &KalshiSigner,
    url: Url,
    is_order_book: bool,
    cancel: &CancellationToken,
) -> Result<T, MarketError> {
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
    let body = response
        .read_bytes_limited(HttpProfile::api().max_body_bytes, cancel)
        .await
        .map_err(map_transport_error)?;
    serde_json::from_slice(&body).map_err(|err| MarketError::Protocol {
        reason: SmolStr::new(err.to_string()),
    })
}

pub async fn probe_auth(
    ctx: &VenueContext,
    http_base: &str,
    signer: &KalshiSigner,
    cancel: &CancellationToken,
) -> Result<KalshiPortfolioBalanceDto, MarketError> {
    let url = build_url(http_base, &["portfolio", "balance"], &[])?;
    let transport_token = ctx.transport.lifecycle().token();
    let combined = CancellationToken::new();
    let child_transport = transport_token.clone();
    let child_cancel = cancel.clone();
    let guard_combined = combined.clone();
    let watcher = ctx.runtime.spawn(async move {
        tokio::select! {
            _ = child_transport.cancelled() => guard_combined.cancel(),
            _ = child_cancel.cancelled() => guard_combined.cancel(),
            _ = guard_combined.cancelled() => {}
        }
    });
    let res = send_signed_get(ctx, signer, url, false, &combined).await;
    combined.cancel();
    watcher.abort();
    res
}

pub async fn fetch_events_page(
    ctx: &VenueContext,
    http_base: &str,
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

    let url = build_url(http_base, &["events"], &params)?;
    let cancel = ctx.transport.lifecycle().token();
    let resp: KalshiEventsResponse = send_signed_get(ctx, signer, url, false, &cancel).await?;

    let route = VenueRoute::new_static(VenueId::Kalshi, KALSHI_PREDICT);
    let category_filter = query
        .category
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty() && !c.eq_ignore_ascii_case("all"))
        .map(str::to_ascii_lowercase);
    let search_filter = query
        .search
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);

    let mut events = Vec::with_capacity(resp.events.len());
    for raw in &resp.events {
        series_cache.record_event(raw, &[]);
        let Some(card) = map_event_card(&route, raw) else {
            continue;
        };
        if let Some(cat) = category_filter.as_deref()
            && card.category.key.as_str() != cat
            && !card.category.label.eq_ignore_ascii_case(cat)
        {
            continue;
        }
        if let Some(needle) = search_filter.as_deref() {
            let matches_title = card.title.to_ascii_lowercase().contains(needle);
            let matches_id = card.event.event_id.to_ascii_lowercase().contains(needle);
            let matches_option = card
                .options
                .iter()
                .any(|opt| opt.label.to_ascii_lowercase().contains(needle));
            if !matches_title && !matches_id && !matches_option {
                continue;
            }
        }
        events.push(card);
    }

    let next_cursor = resp.cursor.filter(|c| !c.trim().is_empty());
    Ok(PredictionEventsPage {
        events,
        categories: all_categories(),
        next_cursor,
    })
}

pub async fn fetch_event_detail(
    ctx: &VenueContext,
    http_base: &str,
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
    let url = build_url(
        http_base,
        &["events", event_ticker],
        &[("with_nested_markets", "true")],
    )?;
    let resp: KalshiEventDetailResponse = send_signed_get(ctx, signer, url, false, &cancel).await?;

    let markets = if !resp.markets.is_empty() {
        resp.markets
    } else if !resp.event.markets.is_empty() {
        resp.event.markets.clone()
    } else {
        let markets_url = build_url(http_base, &["markets"], &[("event_ticker", event_ticker)])?;
        let markets_resp: KalshiMarketsResponse =
            send_signed_get(ctx, signer, markets_url, false, &cancel).await?;
        markets_resp.markets
    };

    series_cache.record_event(&resp.event, &markets);
    Ok(map_event_detail(event, &resp.event, &markets))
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

pub async fn fetch_prediction_series(
    ctx: &VenueContext,
    http_base: &str,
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

    let mut seen_markets = AHashSet::with_capacity(legs.len());
    let mut unique_tickers = Vec::with_capacity(legs.len());
    for leg in &legs {
        validate_kalshi_route(&leg.market.event.route)?;
        let ticker = leg.market.market_id.trim();
        if ticker.is_empty() {
            return Err(MarketError::InvalidRequest {
                reason: SmolStr::new_static("kalshi market ticker must not be empty"),
            });
        }
        let _ = KalshiLegSide::from_leg_id(leg.leg_id.as_str())?;
        let key = SmolStr::new(ticker);
        if seen_markets.insert(key.clone()) {
            unique_tickers.push(key);
        }
    }

    let now_secs = jiff::Timestamp::now().as_second();
    let (period_interval, start_ts, end_ts) = range_params(range, now_secs);
    let start_str = format_smolstr!("{start_ts}");
    let end_str = format_smolstr!("{end_ts}");
    let cancel = ctx.transport.lifecycle().token();

    let mut yes_points_by_ticker: AHashMap<SmolStr, Vec<PredictionPricePoint>> =
        AHashMap::with_capacity(unique_tickers.len());

    for ticker in unique_tickers {
        let query = [
            ("start_ts", start_str.as_str()),
            ("end_ts", end_str.as_str()),
            ("period_interval", period_interval),
        ];
        let url = if let Some(series) = series_cache.get(ticker.as_str()) {
            build_url(
                http_base,
                &[
                    "series",
                    series.as_str(),
                    "markets",
                    ticker.as_str(),
                    "candlesticks",
                ],
                &query,
            )?
        } else {
            build_url(
                http_base,
                &["markets", ticker.as_str(), "candlesticks"],
                &query,
            )?
        };
        let resp: KalshiCandlesticksResponse =
            send_signed_get(ctx, signer, url, false, &cancel).await?;
        let mut points = Vec::with_capacity(resp.candlesticks.len());
        for candle in &resp.candlesticks {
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
        points.sort_by_key(|p| p.timestamp);
        points.dedup_by_key(|p| p.timestamp);
        yes_points_by_ticker.insert(ticker, points);
    }

    let mut series_list = Vec::with_capacity(legs.len());
    for leg in legs {
        let side = KalshiLegSide::from_leg_id(leg.leg_id.as_str())?;
        let ticker = leg.market.market_id.trim();
        let yes_points = yes_points_by_ticker
            .get(ticker)
            .cloned()
            .unwrap_or_default();
        let points = match side {
            KalshiLegSide::Yes => yes_points,
            KalshiLegSide::No => yes_points
                .into_iter()
                .map(|pt| PredictionPricePoint {
                    timestamp: pt.timestamp,
                    probability: (Decimal::ONE - pt.probability).clamp(Decimal::ZERO, Decimal::ONE),
                })
                .collect(),
        };
        series_list.push(PredictionSeries { leg, points });
    }

    Ok(series_list)
}

pub async fn fetch_prediction_order_book(
    ctx: &VenueContext,
    http_base: &str,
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
    let url = build_url(http_base, &["markets", ticker, "orderbook"], &[])?;
    let resp: KalshiOrderbookResponse = send_signed_get(ctx, signer, url, true, &cancel).await?;
    let book = book_from_rest_response(&resp);
    Ok(book.project_for_leg(side, leg, Decimal::new(1, 2), None, UnixMillis::now()))
}

pub async fn fetch_prediction_trades(
    ctx: &VenueContext,
    http_base: &str,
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
    let clamped = limit.clamp(1, MAX_TRADES_LIMIT);
    let limit_str = format_smolstr!("{clamped}");
    let cancel = ctx.transport.lifecycle().token();
    let url = build_url(
        http_base,
        &["markets", "trades"],
        &[("ticker", ticker), ("limit", limit_str.as_str())],
    )?;
    let resp: KalshiTradesResponse = send_signed_get(ctx, signer, url, false, &cancel).await?;
    let mut trades = Vec::with_capacity(resp.trades.len());
    for dto in &resp.trades {
        if let Some(item) = decode_trade_for_leg(dto, &leg, side) {
            trades.push(item);
        }
    }
    Ok(trades)
}

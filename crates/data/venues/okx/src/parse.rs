use data_core::{
    decimal::{Decimal, parse_decimal, parse_non_negative_decimal, parse_positive_decimal},
    time::UnixMillis,
};
use market_model::{
    error::MarketError,
    instrument::{Instrument, ListingInfo, ListingKey, ListingStatus, QuantityKind},
    market::{
        Candle, ForceOrder, LongShortRatioPoint, MarketTrade, OpenInterestPoint, OrderBookLevel,
        OrderBookSnapshot, OrderBookUpdate, PerpMarketSnapshot, PositionSide, TakerVolumePoint,
        Ticker, TradeSide,
    },
    venue::VenueRoute,
};
use smol_str::SmolStr;

use crate::{
    dto::{
        OkxBookLevelRow, OkxCandleRow, OkxFundingRateDto, OkxInstrumentDto, OkxLiquidationDto,
        OkxMarkPriceDto, OkxOpenInterestRow, OkxPublicOpenInterestDto, OkxRatioRow, OkxRestBookDto,
        OkxTakerVolumeRow, OkxTickerDto, OkxTradeDto, OkxWsBookDto,
    },
    endpoints::{OkxScope, scope_capabilities},
};

pub(crate) fn parse_opt_unix_millis(raw: &str) -> Option<UnixMillis> {
    raw.trim().parse::<i64>().ok().and_then(UnixMillis::new)
}

pub(crate) fn parse_unix_millis(raw: &str) -> Result<UnixMillis, MarketError> {
    parse_opt_unix_millis(raw).ok_or(MarketError::Protocol {
        reason: SmolStr::new_static("invalid okx timestamp"),
    })
}

pub(crate) fn parse_pos_dec(raw: &str) -> Result<Decimal, MarketError> {
    let Some(val) = parse_positive_decimal(raw) else {
        return Err(MarketError::Protocol {
            reason: SmolStr::new_static("expected positive okx decimal"),
        });
    };
    Ok(val)
}

pub(crate) fn parse_non_neg_dec(raw: &str) -> Result<Decimal, MarketError> {
    let Some(val) = parse_non_negative_decimal(raw) else {
        return Err(MarketError::Protocol {
            reason: SmolStr::new_static("expected non-negative okx decimal"),
        });
    };
    Ok(val)
}

pub(crate) fn parse_opt_pos_dec(raw: &str) -> Result<Option<Decimal>, MarketError> {
    if raw.trim().is_empty() {
        return Ok(None);
    }
    parse_pos_dec(raw).map(Some)
}

pub(crate) fn parse_opt_non_neg_dec(raw: &str) -> Result<Option<Decimal>, MarketError> {
    if raw.trim().is_empty() {
        return Ok(None);
    }
    parse_non_neg_dec(raw).map(Some)
}

pub(crate) fn parse_instrument(
    scope: OkxScope,
    route: &VenueRoute,
    raw: OkxInstrumentDto,
) -> Option<ListingInfo> {
    if raw.state != "live" || raw.inst_id.is_empty() {
        return None;
    }
    let price_tick = parse_positive_decimal(&raw.tick_sz)?;
    let qty_step = parse_positive_decimal(&raw.lot_sz)?;

    let (instrument, contract_size, quantity_kind) = match scope {
        OkxScope::Spot => {
            if raw.base_ccy.is_empty() || raw.quote_ccy.is_empty() {
                return None;
            }
            (
                Instrument::Spot {
                    base: raw.base_ccy,
                    quote: raw.quote_ccy,
                    disambiguator: None,
                },
                None,
                QuantityKind::BaseUnits,
            )
        }
        OkxScope::Swap => {
            if !matches!(raw.ct_type.as_str(), "linear" | "inverse")
                || parse_positive_decimal(&raw.ct_mult) != Some(Decimal::ONE)
                || raw.settle_ccy.is_empty()
            {
                return None;
            }
            let ct_val = parse_positive_decimal(&raw.ct_val)?;
            let pair_src = if !raw.inst_family.is_empty() {
                raw.inst_family.as_str()
            } else {
                raw.uly.as_str()
            };
            let (base_raw, quote_raw) = pair_src.split_once('-')?;
            if base_raw.is_empty() || quote_raw.is_empty() {
                return None;
            }
            (
                Instrument::Perpetual {
                    base: SmolStr::new(base_raw),
                    quote: SmolStr::new(quote_raw),
                    settle: raw.settle_ccy,
                },
                Some(ct_val),
                QuantityKind::Contracts,
            )
        }
    };

    Some(ListingInfo {
        key: instrument.listing_key(route.clone()),
        instrument,
        status: ListingStatus::Trading,
        description: None,
        native_symbol: raw.inst_id,
        price_tick,
        qty_step,
        contract_size,
        quantity_kind,
        capabilities: scope_capabilities(scope),
    })
}

pub(crate) fn parse_candle(row: &OkxCandleRow) -> Result<Candle, MarketError> {
    let open_time = parse_unix_millis(&row[0])?;
    let mut ohlc = [Decimal::ZERO; 4];
    for (slot, raw) in ohlc.iter_mut().zip(&row[1..5]) {
        *slot = parse_pos_dec(raw)?;
    }
    let volume = parse_non_neg_dec(&row[5])?;
    let quote_volume = match parse_opt_non_neg_dec(&row[7])? {
        Some(val) => val,
        None => parse_non_neg_dec(&row[6])?,
    };
    let is_closed = match row[8].as_str() {
        "1" => true,
        "0" => false,
        _ => {
            return Err(MarketError::Protocol {
                reason: SmolStr::new_static("invalid okx candle confirm flag"),
            });
        }
    };
    Ok(Candle {
        open_time,
        open: ohlc[0],
        high: ohlc[1],
        low: ohlc[2],
        close: ohlc[3],
        volume,
        quote_volume,
        is_closed,
    })
}

pub(crate) fn parse_book_levels(
    rows: &[OkxBookLevelRow],
) -> Result<Vec<OrderBookLevel>, MarketError> {
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let price = parse_pos_dec(&row[0])?;
        let quantity = parse_non_neg_dec(&row[1])?;
        out.push(OrderBookLevel { price, quantity });
    }
    Ok(out)
}

pub(crate) fn parse_rest_book(
    listing: ListingKey,
    dto: &OkxRestBookDto,
) -> Result<OrderBookSnapshot, MarketError> {
    let timestamp = parse_unix_millis(&dto.ts)?;
    let bids = parse_book_levels(&dto.bids)?;
    let asks = parse_book_levels(&dto.asks)?;
    Ok(OrderBookSnapshot {
        listing,
        sequence: dto.seq_id,
        timestamp,
        bids,
        asks,
    })
}

pub(crate) fn parse_ws_book(
    listing: ListingKey,
    is_snapshot: bool,
    dto: &OkxWsBookDto,
) -> Result<OrderBookUpdate, MarketError> {
    let timestamp = parse_unix_millis(&dto.ts)?;
    let bids = parse_book_levels(&dto.bids)?;
    let asks = parse_book_levels(&dto.asks)?;
    let previous_sequence = dto.prev_seq_id.and_then(|v| u64::try_from(v).ok());
    Ok(OrderBookUpdate {
        listing,
        is_snapshot,
        first_sequence: dto.seq_id,
        last_sequence: dto.seq_id,
        previous_sequence,
        timestamp,
        bids,
        asks,
    })
}

pub(crate) fn parse_trade(dto: &OkxTradeDto) -> Result<MarketTrade, MarketError> {
    let Ok(id) = dto.trade_id.trim().parse::<u64>() else {
        return Err(MarketError::Protocol {
            reason: SmolStr::new_static("invalid okx trade id"),
        });
    };
    let timestamp = parse_unix_millis(&dto.ts)?;
    let side = match dto.side.as_str() {
        "buy" => TradeSide::Buy,
        "sell" => TradeSide::Sell,
        _ => {
            return Err(MarketError::Protocol {
                reason: SmolStr::new_static("invalid okx trade side"),
            });
        }
    };
    let price = parse_pos_dec(&dto.px)?;
    let quantity = parse_pos_dec(&dto.sz)?;
    Ok(MarketTrade {
        id,
        timestamp,
        side,
        price,
        quantity,
    })
}

struct ParsedTickerFields {
    timestamp: UnixMillis,
    open: Decimal,
    high: Option<Decimal>,
    low: Option<Decimal>,
    last: Decimal,
    vol_24h: Decimal,
    vol_ccy_24h: Decimal,
}

fn parse_ticker_fields(dto: &OkxTickerDto) -> Result<ParsedTickerFields, MarketError> {
    if dto.inst_id.is_empty() {
        return Err(MarketError::Protocol {
            reason: SmolStr::new_static("missing okx ticker instId"),
        });
    }
    Ok(ParsedTickerFields {
        timestamp: parse_unix_millis(&dto.ts)?,
        open: parse_pos_dec(&dto.open_24h)?,
        high: parse_opt_pos_dec(&dto.high_24h)?,
        low: parse_opt_pos_dec(&dto.low_24h)?,
        last: parse_pos_dec(&dto.last)?,
        vol_24h: parse_non_neg_dec(&dto.vol_24h)?,
        vol_ccy_24h: parse_non_neg_dec(&dto.vol_ccy_24h)?,
    })
}

pub(crate) fn parse_ticker(
    scope: OkxScope,
    listing: ListingKey,
    dto: OkxTickerDto,
) -> Result<Ticker, MarketError> {
    let fields = parse_ticker_fields(&dto)?;
    let quote_volume = match scope {
        OkxScope::Spot => Some(fields.vol_ccy_24h),
        OkxScope::Swap => fields.last.checked_mul(fields.vol_ccy_24h),
    };
    Ok(Ticker {
        listing,
        timestamp: fields.timestamp,
        monotonic_id: None,
        open: fields.open,
        high: fields.high,
        low: fields.low,
        last: fields.last,
        volume: fields.vol_24h,
        quote_volume,
        mark_price: None,
        index_price: None,
    })
}

pub(crate) struct ParsedOpenInterest {
    pub quantity: Option<Decimal>,
    pub notional: Option<Decimal>,
}

pub(crate) struct ParsedFundingRate {
    pub rate: Option<Decimal>,
    pub interval_hours: u8,
    pub next_funding_time: Option<UnixMillis>,
}

pub(crate) fn parse_public_open_interest(dto: &OkxPublicOpenInterestDto) -> ParsedOpenInterest {
    ParsedOpenInterest {
        quantity: parse_non_negative_decimal(&dto.oi_ccy),
        notional: parse_non_negative_decimal(&dto.oi_usd),
    }
}

pub(crate) fn compute_funding_interval_hours(
    funding_time: Option<UnixMillis>,
    next_funding_time: Option<UnixMillis>,
) -> u8 {
    const MILLIS_PER_HOUR: i64 = 3_600_000;
    if let (Some(current), Some(next)) = (funding_time, next_funding_time) {
        let hours = (next.as_i64() - current.as_i64()) / MILLIS_PER_HOUR;
        if (1..=24).contains(&hours) {
            return hours as u8;
        }
    }
    8
}

pub(crate) fn parse_funding_rate(dto: &OkxFundingRateDto) -> ParsedFundingRate {
    let funding_time = parse_opt_unix_millis(&dto.funding_time);
    let next_funding_time = parse_opt_unix_millis(&dto.next_funding_time);
    ParsedFundingRate {
        rate: parse_decimal(&dto.funding_rate),
        interval_hours: compute_funding_interval_hours(funding_time, next_funding_time),
        next_funding_time: funding_time.or(next_funding_time),
    }
}

pub(crate) fn parse_mark_price(dto: &OkxMarkPriceDto) -> Option<Decimal> {
    parse_positive_decimal(&dto.mark_px)
}

pub(crate) fn parse_perp_snapshot(
    listing: ListingKey,
    dto: &OkxTickerDto,
    open_interest: Option<&ParsedOpenInterest>,
    funding: Option<&ParsedFundingRate>,
    mark_price: Option<Decimal>,
) -> Result<PerpMarketSnapshot, MarketError> {
    let fields = parse_ticker_fields(dto)?;
    let quote_volume = mark_price
        .unwrap_or(fields.last)
        .checked_mul(fields.vol_ccy_24h);
    Ok(PerpMarketSnapshot {
        listing,
        timestamp: fields.timestamp,
        open: fields.open,
        high: fields.high,
        low: fields.low,
        last: fields.last,
        volume: fields.vol_24h,
        quote_volume,
        mark_price,
        index_price: None,
        funding_rate: funding.and_then(|f| f.rate),
        funding_interval_hours: Some(funding.map_or(8, |f| f.interval_hours)),
        next_funding_time: funding.and_then(|f| f.next_funding_time),
        open_interest: open_interest.and_then(|oi| oi.quantity),
        open_interest_notional: open_interest.and_then(|oi| oi.notional),
    })
}

pub(crate) fn parse_liquidation(listing: &ListingKey, dto: &OkxLiquidationDto) -> Vec<ForceOrder> {
    let mut out = Vec::with_capacity(dto.details.len());
    for detail in &dto.details {
        let position_side = match (detail.pos_side.as_str(), detail.side.as_str()) {
            ("long", _) | ("net", "sell") => PositionSide::Long,
            ("short", _) | ("net", "buy") => PositionSide::Short,
            _ => continue,
        };
        let Some(price) = parse_positive_decimal(&detail.bk_px) else {
            continue;
        };
        let Some(quantity) = parse_positive_decimal(&detail.sz) else {
            continue;
        };
        let Some(timestamp) = parse_opt_unix_millis(&detail.ts) else {
            continue;
        };
        out.push(ForceOrder {
            listing: listing.clone(),
            position_side,
            price,
            quantity,
            timestamp,
        });
    }
    out
}

pub(crate) fn parse_open_interest_row(
    row: &OkxOpenInterestRow,
) -> Result<OpenInterestPoint, MarketError> {
    let timestamp = parse_unix_millis(&row[0])?;
    let quantity = parse_non_neg_dec(&row[2])?;
    let notional = parse_opt_non_neg_dec(&row[3])?;
    Ok(OpenInterestPoint {
        timestamp,
        quantity,
        notional,
    })
}

pub(crate) fn parse_ratio_row(row: &OkxRatioRow) -> Result<LongShortRatioPoint, MarketError> {
    let timestamp = parse_unix_millis(&row[0])?;
    let ratio = parse_non_neg_dec(&row[1])?;
    Ok(LongShortRatioPoint { timestamp, ratio })
}

pub(crate) fn parse_taker_volume_row(
    row: &OkxTakerVolumeRow,
) -> Result<TakerVolumePoint, MarketError> {
    let timestamp = parse_unix_millis(&row[0])?;
    let sell_volume = parse_non_neg_dec(&row[1])?;
    let buy_volume = parse_non_neg_dec(&row[2])?;
    Ok(TakerVolumePoint {
        timestamp,
        buy_volume,
        sell_volume,
    })
}

use data_core::{
    decimal::{Decimal, parse_decimal, parse_non_negative_decimal, parse_positive_decimal},
    time::UnixMillis,
};
use market_model::{
    error::MarketError,
    instrument::{Instrument, ListingInfo, ListingKey, ListingStatus, QuantityKind},
    market::{
        Candle, ForceOrder, OrderBookSnapshot, OrderBookUpdate, PerpMarketSnapshot, PositionSide,
        Ticker,
    },
    venue::VenueRoute,
};
use smol_str::SmolStr;

use crate::{
    dto::{
        OkxFundingRateDto, OkxInstrumentDto, OkxLiquidationDto, OkxMarkPriceDto,
        OkxPublicOpenInterestDto, OkxRestBookWire, OkxTickerDto, OkxWsBookWire,
    },
    endpoints::{OkxScope, scope_capabilities},
};

pub(crate) fn parse_opt_unix_millis(raw: &str) -> Option<UnixMillis> {
    raw.trim_ascii()
        .parse::<i64>()
        .ok()
        .and_then(UnixMillis::new)
}

pub(crate) fn parse_unix_millis(raw: &str) -> Result<UnixMillis, MarketError> {
    parse_opt_unix_millis(raw).ok_or(MarketError::Protocol {
        reason: SmolStr::new_static("invalid okx timestamp"),
    })
}

pub(crate) fn parse_pos_dec(raw: &str) -> Result<Decimal, MarketError> {
    parse_positive_decimal(raw).ok_or(MarketError::Protocol {
        reason: SmolStr::new_static("expected positive okx decimal"),
    })
}

pub(crate) fn parse_non_neg_dec(raw: &str) -> Result<Decimal, MarketError> {
    parse_non_negative_decimal(raw).ok_or(MarketError::Protocol {
        reason: SmolStr::new_static("expected non-negative okx decimal"),
    })
}

pub(crate) fn parse_opt_pos_dec(raw: &str) -> Result<Option<Decimal>, MarketError> {
    if raw.trim_ascii().is_empty() {
        return Ok(None);
    }
    parse_pos_dec(raw).map(Some)
}

pub(crate) fn parse_opt_non_neg_dec(raw: &str) -> Result<Option<Decimal>, MarketError> {
    if raw.trim_ascii().is_empty() {
        return Ok(None);
    }
    parse_non_neg_dec(raw).map(Some)
}

pub fn parse_instrument(
    scope: OkxScope,
    route: &VenueRoute,
    raw: &OkxInstrumentDto<'_>,
) -> Option<ListingInfo> {
    let status = match raw.state.as_ref() {
        "live" => ListingStatus::Trading,
        "preopen" => ListingStatus::Scheduled,
        "suspend" => ListingStatus::Halted,
        _ => return None,
    };
    if raw.inst_id.is_empty() {
        return None;
    }
    let price_tick = parse_positive_decimal(raw.tick_sz.as_ref())?;
    let qty_step = parse_positive_decimal(raw.lot_sz.as_ref())?;

    let (instrument, contract_size, quantity_kind) = match scope {
        OkxScope::Spot => {
            if raw.base_ccy.is_empty() || raw.quote_ccy.is_empty() {
                return None;
            }
            (
                Instrument::Spot {
                    base: SmolStr::new(raw.base_ccy.as_ref()),
                    quote: SmolStr::new(raw.quote_ccy.as_ref()),
                    disambiguator: None,
                },
                None,
                QuantityKind::BaseUnits,
            )
        }
        OkxScope::Swap => {
            if !matches!(raw.ct_type.as_ref(), "linear" | "inverse") || raw.settle_ccy.is_empty() {
                return None;
            }
            let ct_val = parse_positive_decimal(raw.ct_val.as_ref())?;
            let ct_mult = parse_positive_decimal(raw.ct_mult.as_ref())?;
            let contract_size = ct_val.checked_mul(ct_mult)?;
            let pair_src = if !raw.inst_family.is_empty() {
                raw.inst_family.as_ref()
            } else {
                raw.uly.as_ref()
            };
            let (base_raw, quote_raw) = pair_src.split_once('-')?;
            if base_raw.is_empty() || quote_raw.is_empty() {
                return None;
            }
            (
                Instrument::Perpetual {
                    base: SmolStr::new(base_raw),
                    quote: SmolStr::new(quote_raw),
                    settle: SmolStr::new(raw.settle_ccy.as_ref()),
                },
                Some(contract_size),
                QuantityKind::Contracts,
            )
        }
    };

    let mut info = ListingInfo::new(
        instrument.listing_key(route.clone()),
        instrument,
        SmolStr::new(raw.inst_id.as_ref()),
        price_tick,
        qty_step,
        quantity_kind,
        scope_capabilities(scope),
    );
    info.status = status;
    info.contract_size = contract_size;
    Some(info)
}

pub fn parse_candle_slice(scope: OkxScope, row: &[&str]) -> Result<Candle, MarketError> {
    if row.len() < 9 {
        return Err(MarketError::Protocol {
            reason: SmolStr::new_static("truncated okx candle row"),
        });
    }
    let open_time = parse_unix_millis(row[0])?;
    let open = parse_pos_dec(row[1])?;
    let high = parse_pos_dec(row[2])?;
    let low = parse_pos_dec(row[3])?;
    let close = parse_pos_dec(row[4])?;
    let volume = parse_non_neg_dec(row[5])?;
    let vol_ccy = parse_non_neg_dec(row[6])?;
    let quote_volume = match parse_opt_non_neg_dec(row[7])? {
        Some(val) => val,
        None => match scope {
            OkxScope::Spot => vol_ccy,
            OkxScope::Swap => vol_ccy.checked_mul(close).unwrap_or(Decimal::ZERO),
        },
    };
    let is_closed = match row[8] {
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
        open,
        high,
        low,
        close,
        volume,
        quote_volume,
        is_closed,
    })
}

pub fn parse_rest_book(listing: ListingKey, wire: OkxRestBookWire) -> OrderBookSnapshot {
    OrderBookSnapshot {
        listing,
        sequence: wire.seq_id,
        timestamp: wire.ts.0,
        bids: wire.bids.0,
        asks: wire.asks.0,
    }
}

pub fn parse_ws_book(
    listing: ListingKey,
    is_snapshot: bool,
    wire: OkxWsBookWire,
) -> OrderBookUpdate {
    let previous_sequence = wire.prev_seq_id.and_then(|v| u64::try_from(v).ok());
    OrderBookUpdate {
        listing,
        is_snapshot,
        first_sequence: wire.seq_id,
        last_sequence: wire.seq_id,
        previous_sequence,
        timestamp: wire.ts.0,
        bids: wire.bids.0,
        asks: wire.asks.0,
    }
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

fn parse_ticker_fields(dto: &OkxTickerDto<'_>) -> Result<ParsedTickerFields, MarketError> {
    if dto.inst_id.is_empty() {
        return Err(MarketError::Protocol {
            reason: SmolStr::new_static("missing okx ticker instId"),
        });
    }
    Ok(ParsedTickerFields {
        timestamp: parse_unix_millis(dto.ts.as_ref())?,
        open: parse_pos_dec(dto.open_24h.as_ref())?,
        high: parse_opt_pos_dec(dto.high_24h.as_ref())?,
        low: parse_opt_pos_dec(dto.low_24h.as_ref())?,
        last: parse_pos_dec(dto.last.as_ref())?,
        vol_24h: parse_non_neg_dec(dto.vol_24h.as_ref())?,
        vol_ccy_24h: parse_non_neg_dec(dto.vol_ccy_24h.as_ref())?,
    })
}

pub fn parse_ticker(
    scope: OkxScope,
    listing: ListingKey,
    inverse_contract_size: Option<Decimal>,
    dto: &OkxTickerDto<'_>,
) -> Result<Ticker, MarketError> {
    let fields = parse_ticker_fields(dto)?;
    let quote_volume = match scope {
        OkxScope::Spot => Some(fields.vol_ccy_24h),
        OkxScope::Swap => match inverse_contract_size {
            Some(contract_size) => fields.vol_24h.checked_mul(contract_size),
            None => fields.last.checked_mul(fields.vol_ccy_24h),
        },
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

pub struct ParsedOpenInterest {
    pub quantity: Option<Decimal>,
    pub notional: Option<Decimal>,
}

pub struct ParsedFundingRate {
    pub rate: Option<Decimal>,
    pub interval_hours: u8,
    pub next_funding_time: Option<UnixMillis>,
}

pub fn parse_public_open_interest(dto: &OkxPublicOpenInterestDto<'_>) -> ParsedOpenInterest {
    ParsedOpenInterest {
        quantity: parse_non_negative_decimal(dto.oi_ccy.as_ref()),
        notional: parse_non_negative_decimal(dto.oi_usd.as_ref()),
    }
}

pub fn compute_funding_interval_hours(
    funding_time: Option<UnixMillis>,
    next_funding_time: Option<UnixMillis>,
) -> u8 {
    const MILLIS_PER_HOUR: i64 = 3_600_000;
    const HALF_HOUR: i64 = MILLIS_PER_HOUR / 2;
    if let (Some(current), Some(next)) = (funding_time, next_funding_time) {
        let delta = next.as_i64().saturating_sub(current.as_i64());
        if delta >= HALF_HOUR {
            let hours = delta.saturating_add(HALF_HOUR) / MILLIS_PER_HOUR;
            if (1..=24).contains(&hours) {
                return hours as u8;
            }
        }
    }
    8
}

pub fn parse_funding_rate(dto: &OkxFundingRateDto<'_>) -> ParsedFundingRate {
    let funding_time = parse_opt_unix_millis(dto.funding_time.as_ref());
    let next_funding_time = parse_opt_unix_millis(dto.next_funding_time.as_ref());
    ParsedFundingRate {
        rate: parse_decimal(dto.funding_rate.as_ref()),
        interval_hours: compute_funding_interval_hours(funding_time, next_funding_time),
        next_funding_time: funding_time.or(next_funding_time),
    }
}

pub fn parse_mark_price(dto: &OkxMarkPriceDto<'_>) -> Option<Decimal> {
    parse_positive_decimal(dto.mark_px.as_ref())
}

pub fn parse_perp_snapshot(
    listing: ListingKey,
    dto: &OkxTickerDto<'_>,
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

pub fn parse_liquidation(listing: &ListingKey, dto: &OkxLiquidationDto<'_>) -> Vec<ForceOrder> {
    let mut out = Vec::with_capacity(dto.details.len());
    for detail in &dto.details {
        let position_side = match (detail.pos_side.as_ref(), detail.side.as_ref()) {
            ("long", _) | ("net", "sell") => PositionSide::Long,
            ("short", _) | ("net", "buy") => PositionSide::Short,
            _ => continue,
        };
        let Some(price) = parse_positive_decimal(detail.bk_px.as_ref()) else {
            continue;
        };
        let Some(quantity) = parse_positive_decimal(detail.sz.as_ref()) else {
            continue;
        };
        let Some(timestamp) = parse_opt_unix_millis(detail.ts.as_ref()) else {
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

pub fn ensure_ascending_by_key<T, K: Ord>(items: &mut [T], mut key: impl FnMut(&T) -> K) {
    if items.len() <= 1 {
        return;
    }
    let mut ascending = true;
    let mut descending = true;
    let mut prev = key(&items[0]);
    for item in &items[1..] {
        let cur = key(item);
        if cur < prev {
            ascending = false;
        }
        if cur > prev {
            descending = false;
        }
        if !ascending && !descending {
            break;
        }
        prev = cur;
    }
    if ascending {
        return;
    }
    if descending {
        items.reverse();
        return;
    }
    items.sort_by_key(key);
}

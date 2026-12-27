use std::{borrow::Cow, fmt};

use data_core::{
    decimal::{Decimal, parse_decimal, parse_non_negative_decimal, parse_positive_decimal},
    time::UnixMillis,
};
use market_model::market::{MarketTrade, OrderBookLevel, TradeSide};
use serde::{
    Deserialize, Deserializer,
    de::{self, DeserializeSeed, IgnoredAny, MapAccess, SeqAccess, Visitor},
};
use smol_str::SmolStr;

const DEC_POSITIVE: u8 = 0;
const DEC_NON_NEG: u8 = 1;
const DEC_OPT_NON_NEG: u8 = 2;
const DEC_OPT_NON_NEG_OR_EMPTY: u8 = 3;
const DEC_OPT_SIGNED_OR_EMPTY: u8 = 4;

fn parse_dec_mode<E: de::Error>(mode: u8, value: &str) -> Result<Option<Decimal>, E> {
    match mode {
        DEC_POSITIVE => parse_positive_decimal(value)
            .map(Some)
            .ok_or_else(|| de::Error::custom("expected positive decimal")),
        DEC_NON_NEG | DEC_OPT_NON_NEG => parse_non_negative_decimal(value)
            .map(Some)
            .ok_or_else(|| de::Error::custom("expected non-negative decimal")),
        DEC_OPT_NON_NEG_OR_EMPTY => {
            let trimmed = value.trim_ascii();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                parse_non_negative_decimal(trimmed)
                    .map(Some)
                    .ok_or_else(|| de::Error::custom("expected non-negative decimal"))
            }
        }
        _ => {
            let trimmed = value.trim_ascii();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                parse_decimal(trimmed)
                    .map(Some)
                    .ok_or_else(|| de::Error::custom("expected signed decimal"))
            }
        }
    }
}

struct DecimalStrVisitor(u8);

impl<'de> Visitor<'de> for DecimalStrVisitor {
    type Value = Option<Decimal>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a decimal string")
    }

    fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_str(self)
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
        parse_dec_mode(self.0, value)
    }
}

#[derive(Clone, Copy)]
pub(crate) struct PositiveDecimal(pub Decimal);

impl<'de> Deserialize<'de> for PositiveDecimal {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer
            .deserialize_str(DecimalStrVisitor(DEC_POSITIVE))?
            .map(PositiveDecimal)
            .ok_or_else(|| de::Error::custom("expected positive decimal"))
    }
}

#[derive(Clone, Copy)]
pub(crate) struct NonNegDecimal(pub Decimal);

impl<'de> Deserialize<'de> for NonNegDecimal {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer
            .deserialize_str(DecimalStrVisitor(DEC_NON_NEG))?
            .map(NonNegDecimal)
            .ok_or_else(|| de::Error::custom("expected non-negative decimal"))
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct OptNonNegDecimal(pub Option<Decimal>);

impl<'de> Deserialize<'de> for OptNonNegDecimal {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(OptNonNegDecimal(
            deserializer.deserialize_option(DecimalStrVisitor(DEC_OPT_NON_NEG))?,
        ))
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct OptNonNegOrEmptyDecimal(pub Option<Decimal>);

impl<'de> Deserialize<'de> for OptNonNegOrEmptyDecimal {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(OptNonNegOrEmptyDecimal(deserializer.deserialize_option(
            DecimalStrVisitor(DEC_OPT_NON_NEG_OR_EMPTY),
        )?))
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct OptSignedOrEmptyDecimal(pub Option<Decimal>);

impl<'de> Deserialize<'de> for OptSignedOrEmptyDecimal {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(OptSignedOrEmptyDecimal(deserializer.deserialize_option(
            DecimalStrVisitor(DEC_OPT_SIGNED_OR_EMPTY),
        )?))
    }
}

fn next_seq_elem<'de, A: SeqAccess<'de>, T: Deserialize<'de>>(
    seq: &mut A,
    idx: usize,
) -> Result<T, A::Error> {
    match seq.next_element()? {
        Some(value) => Ok(value),
        None => Err(de::Error::invalid_length(idx, &"sequence element")),
    }
}

struct WireBookLevel(OrderBookLevel);

struct WireBookLevelVisitor;

impl<'de> Visitor<'de> for WireBookLevelVisitor {
    type Value = WireBookLevel;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a binance order book level pair [price, qty]")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let price = next_seq_elem::<A, PositiveDecimal>(&mut seq, 0)?.0;
        let quantity = next_seq_elem::<A, NonNegDecimal>(&mut seq, 1)?.0;
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        Ok(WireBookLevel(OrderBookLevel { price, quantity }))
    }
}

impl<'de> Deserialize<'de> for WireBookLevel {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_seq(WireBookLevelVisitor)
    }
}

pub(crate) struct LevelList<const DROP_ZERO: bool>(pub Vec<OrderBookLevel>);

struct LevelListVisitor<const DROP_ZERO: bool>;

impl<'de, const DROP_ZERO: bool> Visitor<'de> for LevelListVisitor<DROP_ZERO> {
    type Value = LevelList<DROP_ZERO>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a binance order book side array")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut levels = Vec::with_capacity(seq.size_hint().unwrap_or(0));
        while let Some(WireBookLevel(level)) = seq.next_element()? {
            if DROP_ZERO && level.quantity.is_zero() {
                continue;
            }
            levels.push(level);
        }
        Ok(LevelList(levels))
    }
}

impl<'de, const DROP_ZERO: bool> Deserialize<'de> for LevelList<DROP_ZERO> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_seq(LevelListVisitor::<DROP_ZERO>)
    }
}

#[derive(Deserialize)]
pub(crate) struct BinanceErrorEnvelope {
    pub code: i32,
    #[serde(default)]
    pub msg: SmolStr,
}

#[derive(Deserialize)]
pub(crate) struct ExchangeInfoResponse {
    pub symbols: Vec<ExchangeSymbolDto>,
}

#[derive(Deserialize)]
pub(crate) struct ExchangeSymbolDto {
    pub symbol: SmolStr,
    pub status: SmolStr,
    #[serde(rename = "baseAsset")]
    pub base_asset: SmolStr,
    #[serde(rename = "quoteAsset")]
    pub quote_asset: SmolStr,
    #[serde(default, rename = "marginAsset")]
    pub margin_asset: Option<SmolStr>,
    #[serde(default, rename = "contractType")]
    pub contract_type: Option<SmolStr>,
    #[serde(default)]
    pub filters: Vec<ExchangeFilterDto>,
}

#[derive(Deserialize)]
pub(crate) struct ExchangeFilterDto {
    #[serde(rename = "filterType")]
    pub filter_type: SmolStr,
    #[serde(default, rename = "tickSize")]
    pub tick_size: Option<SmolStr>,
    #[serde(default, rename = "stepSize")]
    pub step_size: Option<SmolStr>,
}

#[derive(Clone, Copy)]
pub(crate) struct KlineRowDto {
    pub open_time: UnixMillis,
    pub open: Decimal,
    pub high: Decimal,
    pub low: Decimal,
    pub close: Decimal,
    pub volume: Decimal,
    pub close_time: Option<UnixMillis>,
    pub quote_volume: Option<Decimal>,
}

struct KlineRowVisitor;

impl<'de> Visitor<'de> for KlineRowVisitor {
    type Value = KlineRowDto;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a binance kline array")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let open_time: UnixMillis = next_seq_elem(&mut seq, 0)?;
        let open = next_seq_elem::<A, PositiveDecimal>(&mut seq, 1)?.0;
        let high = next_seq_elem::<A, PositiveDecimal>(&mut seq, 2)?.0;
        let low = next_seq_elem::<A, PositiveDecimal>(&mut seq, 3)?.0;
        let close = next_seq_elem::<A, PositiveDecimal>(&mut seq, 4)?.0;
        let volume = next_seq_elem::<A, NonNegDecimal>(&mut seq, 5)?.0;
        let close_time: Option<UnixMillis> = seq.next_element()?;
        let quote_volume = seq.next_element::<OptNonNegDecimal>()?.and_then(|v| v.0);
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        Ok(KlineRowDto {
            open_time,
            open,
            high,
            low,
            close,
            volume,
            close_time,
            quote_volume,
        })
    }
}

impl<'de> Deserialize<'de> for KlineRowDto {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_seq(KlineRowVisitor)
    }
}

#[derive(Deserialize)]
pub(crate) struct DepthSnapshotDto {
    #[serde(rename = "lastUpdateId")]
    pub last_update_id: u64,
    #[serde(default, rename = "E")]
    pub event_time: Option<UnixMillis>,
    pub bids: LevelList<true>,
    pub asks: LevelList<true>,
}

#[derive(Deserialize)]
pub(crate) struct RestTradeDto {
    pub id: u64,
    pub price: PositiveDecimal,
    pub qty: PositiveDecimal,
    pub time: UnixMillis,
    #[serde(rename = "isBuyerMaker")]
    pub is_buyer_maker: bool,
}

impl RestTradeDto {
    pub(crate) const fn into_market_trade(self) -> MarketTrade {
        MarketTrade {
            id: self.id,
            timestamp: self.time,
            side: if self.is_buyer_maker {
                TradeSide::Sell
            } else {
                TradeSide::Buy
            },
            price: self.price.0,
            quantity: self.qty.0,
        }
    }
}

#[derive(Deserialize)]
pub(crate) struct RestTickerDto<'a> {
    #[serde(borrow)]
    pub symbol: Cow<'a, str>,
    #[serde(rename = "openPrice")]
    pub open_price: NonNegDecimal,
    #[serde(default, rename = "highPrice")]
    pub high_price: OptNonNegDecimal,
    #[serde(default, rename = "lowPrice")]
    pub low_price: OptNonNegDecimal,
    #[serde(rename = "lastPrice")]
    pub last_price: NonNegDecimal,
    pub volume: NonNegDecimal,
    #[serde(default, rename = "quoteVolume")]
    pub quote_volume: OptNonNegDecimal,
    #[serde(default, rename = "closeTime")]
    pub close_time: Option<UnixMillis>,
}

#[derive(Deserialize)]
pub(crate) struct PremiumIndexDto<'a> {
    #[serde(borrow)]
    pub symbol: Cow<'a, str>,
    #[serde(default, rename = "markPrice")]
    pub mark_price: OptNonNegOrEmptyDecimal,
    #[serde(default, rename = "indexPrice")]
    pub index_price: OptNonNegOrEmptyDecimal,
    #[serde(default, rename = "lastFundingRate")]
    pub last_funding_rate: OptSignedOrEmptyDecimal,
    #[serde(default, rename = "nextFundingTime")]
    pub next_funding_time: Option<UnixMillis>,
}

#[derive(Deserialize)]
pub(crate) struct FundingInfoDto<'a> {
    #[serde(borrow)]
    pub symbol: Cow<'a, str>,
    #[serde(default, rename = "fundingIntervalHours")]
    pub funding_interval_hours: Option<u8>,
}

#[derive(Deserialize)]
pub(crate) struct CurrentOpenInterestDto {
    #[serde(rename = "openInterest")]
    pub open_interest: NonNegDecimal,
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(crate) enum OneOrMany<T> {
    Many(Vec<T>),
    One(T),
}

impl<T> OneOrMany<T> {
    pub(crate) fn into_vec(self) -> Vec<T> {
        match self {
            Self::Many(items) => items,
            Self::One(item) => vec![item],
        }
    }
}

#[derive(Deserialize)]
pub(crate) struct OpenInterestDto {
    pub timestamp: UnixMillis,
    #[serde(rename = "sumOpenInterest")]
    pub sum_open_interest: NonNegDecimal,
    #[serde(default, rename = "sumOpenInterestValue")]
    pub sum_open_interest_value: OptNonNegDecimal,
}

#[derive(Deserialize)]
pub(crate) struct RatioDto {
    pub timestamp: UnixMillis,
    #[serde(rename = "longShortRatio")]
    pub long_short_ratio: NonNegDecimal,
}

#[derive(Deserialize)]
pub(crate) struct TakerVolumeDto {
    pub timestamp: UnixMillis,
    #[serde(rename = "buyVol")]
    pub buy_vol: NonNegDecimal,
    #[serde(rename = "sellVol")]
    pub sell_vol: NonNegDecimal,
}

struct BorrowedCowStr<'de>(Cow<'de, str>);

impl<'de> Deserialize<'de> for BorrowedCowStr<'de> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct BorrowedCowStrVisitor;

        impl<'de> Visitor<'de> for BorrowedCowStrVisitor {
            type Value = BorrowedCowStr<'de>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a string")
            }

            fn visit_borrowed_str<E: de::Error>(self, v: &'de str) -> Result<Self::Value, E> {
                Ok(BorrowedCowStr(Cow::Borrowed(v)))
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(BorrowedCowStr(Cow::Owned(v.to_owned())))
            }
        }

        deserializer.deserialize_str(BorrowedCowStrVisitor)
    }
}

pub(crate) struct CombinedStreamSeed<'s, T> {
    pub expected_stream: Option<&'s str>,
    pub marker: std::marker::PhantomData<fn() -> T>,
}

impl<'s, T> CombinedStreamSeed<'s, T> {
    pub(crate) const fn new(expected_stream: Option<&'s str>) -> Self {
        Self {
            expected_stream,
            marker: std::marker::PhantomData,
        }
    }
}

impl<'de, 's, T: Deserialize<'de>> DeserializeSeed<'de> for CombinedStreamSeed<'s, T> {
    type Value = Option<T>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        struct CombinedVisitor<'s, T> {
            expected_stream: Option<&'s str>,
            marker: std::marker::PhantomData<fn() -> T>,
        }

        impl<'de, 's, T: Deserialize<'de>> Visitor<'de> for CombinedVisitor<'s, T> {
            type Value = Option<T>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a binance combined stream envelope")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut stream_ok: Option<bool> = None;
                let mut data: Option<T> = None;
                while let Some(BorrowedCowStr(key)) = map.next_key::<BorrowedCowStr<'de>>()? {
                    match key.as_ref() {
                        "stream" => {
                            let BorrowedCowStr(stream) = map.next_value::<BorrowedCowStr<'de>>()?;
                            let matches = match self.expected_stream {
                                Some(expected) => stream.eq_ignore_ascii_case(expected),
                                None => true,
                            };
                            stream_ok = Some(matches);
                            if !matches {
                                data = None;
                            }
                        }
                        "data" => {
                            if stream_ok == Some(false) {
                                let _ = map.next_value::<IgnoredAny>()?;
                            } else {
                                data = Some(map.next_value::<T>()?);
                            }
                        }
                        _ => {
                            let _ = map.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                if stream_ok == Some(true) {
                    Ok(data)
                } else {
                    Ok(None)
                }
            }
        }

        deserializer.deserialize_map(CombinedVisitor {
            expected_stream: self.expected_stream,
            marker: std::marker::PhantomData,
        })
    }
}

#[derive(Deserialize)]
pub(crate) struct WsErrorFrame {
    pub code: Option<i32>,
    #[serde(default)]
    pub error: Option<WsNestedError>,
    #[serde(default)]
    pub id: Option<u64>,
}

#[derive(Deserialize)]
pub(crate) struct WsNestedError {
    pub code: i32,
}

#[derive(Deserialize)]
pub(crate) struct WsKlineEventDto<'a> {
    #[serde(borrow, rename = "e")]
    pub event_type: Cow<'a, str>,
    #[serde(borrow, rename = "k")]
    pub kline: WsKlineDataDto<'a>,
}

#[derive(Deserialize)]
pub(crate) struct WsKlineDataDto<'a> {
    #[serde(borrow, rename = "s")]
    pub symbol: Cow<'a, str>,
    #[serde(rename = "t")]
    pub open_time: UnixMillis,
    #[serde(borrow, rename = "i")]
    pub interval: Cow<'a, str>,
    #[serde(rename = "o")]
    pub open: PositiveDecimal,
    #[serde(rename = "h")]
    pub high: PositiveDecimal,
    #[serde(rename = "l")]
    pub low: PositiveDecimal,
    #[serde(rename = "c")]
    pub close: PositiveDecimal,
    #[serde(rename = "v")]
    pub volume: NonNegDecimal,
    #[serde(default, rename = "q")]
    pub quote_volume: OptNonNegDecimal,
    #[serde(default, rename = "x")]
    pub is_closed: bool,
}

#[derive(Deserialize)]
pub(crate) struct WsDepthEventDto<'a> {
    #[serde(borrow, rename = "e")]
    pub event_type: Cow<'a, str>,
    #[serde(rename = "E")]
    pub event_time: UnixMillis,
    #[serde(borrow, rename = "s")]
    pub symbol: Cow<'a, str>,
    #[serde(rename = "U")]
    pub first_update_id: u64,
    #[serde(rename = "u")]
    pub final_update_id: u64,
    #[serde(default, rename = "pu")]
    pub prev_final_update_id: Option<u64>,
    #[serde(rename = "b")]
    pub bids: LevelList<false>,
    #[serde(rename = "a")]
    pub asks: LevelList<false>,
}

#[derive(Deserialize)]
pub(crate) struct WsAggTradeEventDto<'a> {
    #[serde(borrow, rename = "e")]
    pub event_type: Cow<'a, str>,
    #[serde(rename = "a")]
    pub agg_id: u64,
    #[serde(borrow, rename = "s")]
    pub symbol: Cow<'a, str>,
    #[serde(rename = "p")]
    pub price: PositiveDecimal,
    #[serde(rename = "q")]
    pub qty: PositiveDecimal,
    #[serde(rename = "T")]
    pub trade_time: UnixMillis,
    #[serde(rename = "m")]
    pub is_buyer_maker: bool,
}

#[derive(Deserialize)]
pub(crate) struct WsTickerEventDto<'a> {
    #[serde(borrow, rename = "e")]
    pub event_type: Cow<'a, str>,
    #[serde(default, rename = "E")]
    pub event_time: Option<UnixMillis>,
    #[serde(borrow, rename = "s")]
    pub symbol: Cow<'a, str>,
    #[serde(rename = "o")]
    pub open: NonNegDecimal,
    #[serde(default, rename = "h")]
    pub high: OptNonNegDecimal,
    #[serde(default, rename = "l")]
    pub low: OptNonNegDecimal,
    #[serde(rename = "c")]
    pub close: NonNegDecimal,
    #[serde(rename = "v")]
    pub volume: NonNegDecimal,
    #[serde(default, rename = "q")]
    pub quote_volume: OptNonNegDecimal,
}

#[derive(Deserialize)]
pub(crate) struct WsForceOrderEventDto<'a> {
    #[serde(borrow, rename = "e")]
    pub event_type: Cow<'a, str>,
    #[serde(borrow, rename = "o")]
    pub order: WsForceOrderDetailDto<'a>,
}

#[derive(Deserialize)]
pub(crate) struct WsForceOrderDetailDto<'a> {
    #[serde(borrow, rename = "s")]
    pub symbol: Cow<'a, str>,
    #[serde(borrow, rename = "S")]
    pub side: Cow<'a, str>,
    #[serde(default, rename = "ap")]
    pub avg_price: OptNonNegOrEmptyDecimal,
    #[serde(default, rename = "p")]
    pub price: OptNonNegOrEmptyDecimal,
    #[serde(default, rename = "z")]
    pub filled_qty: OptNonNegOrEmptyDecimal,
    #[serde(default, rename = "l")]
    pub last_filled_qty: OptNonNegOrEmptyDecimal,
    #[serde(default, rename = "q")]
    pub orig_qty: OptNonNegOrEmptyDecimal,
    #[serde(rename = "T")]
    pub trade_time: UnixMillis,
}

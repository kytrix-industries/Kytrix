use std::{borrow::Cow, fmt};

use data_core::{
    decimal::{Decimal, parse_non_negative_decimal, parse_positive_decimal},
    time::UnixMillis,
};
use market_model::market::{
    Candle, LongShortRatioPoint, MarketTrade, OpenInterestPoint, OrderBookLevel, TakerVolumePoint,
    TradeSide,
};
use serde::{
    Deserialize, Deserializer,
    de::{self, DeserializeSeed, IgnoredAny, MapAccess, SeqAccess, Visitor},
};
use serde_json::value::RawValue;

use crate::endpoints::OkxScope;

pub(crate) struct BorrowedCowStr<'de>(pub Cow<'de, str>);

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

struct ReqDecimalVisitor(bool);

impl<'de> Visitor<'de> for ReqDecimalVisitor {
    type Value = Decimal;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("an okx decimal string")
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
        if self.0 {
            parse_positive_decimal(value)
                .ok_or_else(|| de::Error::custom("expected positive okx decimal"))
        } else {
            parse_non_negative_decimal(value)
                .ok_or_else(|| de::Error::custom("expected non-negative okx decimal"))
        }
    }
}

struct OptNonNegDecimalVisitor;

impl<'de> Visitor<'de> for OptNonNegDecimalVisitor {
    type Value = Option<Decimal>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("an optional non-negative okx decimal string")
    }

    fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_str(self)
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
        let trimmed = value.trim_ascii();
        if trimmed.is_empty() {
            Ok(None)
        } else {
            parse_non_negative_decimal(trimmed)
                .map(Some)
                .ok_or_else(|| de::Error::custom("expected non-negative okx decimal"))
        }
    }
}

#[derive(Clone, Copy)]
pub struct StrPositiveDecimal(pub Decimal);

impl<'de> Deserialize<'de> for StrPositiveDecimal {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer
            .deserialize_str(ReqDecimalVisitor(true))
            .map(StrPositiveDecimal)
    }
}

#[derive(Clone, Copy)]
pub struct StrNonNegDecimal(pub Decimal);

impl<'de> Deserialize<'de> for StrNonNegDecimal {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer
            .deserialize_str(ReqDecimalVisitor(false))
            .map(StrNonNegDecimal)
    }
}

#[derive(Clone, Copy, Default)]
pub struct OptStrNonNegDecimal(pub Option<Decimal>);

impl<'de> Deserialize<'de> for OptStrNonNegDecimal {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer
            .deserialize_option(OptNonNegDecimalVisitor)
            .map(OptStrNonNegDecimal)
    }
}

#[derive(Clone, Copy)]
pub struct StrUnixMillis(pub UnixMillis);

impl<'de> Deserialize<'de> for StrUnixMillis {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct StrUnixMillisVisitor;

        impl<'de> Visitor<'de> for StrUnixMillisVisitor {
            type Value = StrUnixMillis;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an okx unix millisecond timestamp string")
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                value
                    .trim_ascii()
                    .parse::<i64>()
                    .ok()
                    .and_then(UnixMillis::new)
                    .map(StrUnixMillis)
                    .ok_or_else(|| de::Error::custom("invalid okx timestamp"))
            }
        }

        deserializer.deserialize_str(StrUnixMillisVisitor)
    }
}

#[derive(Clone, Copy)]
pub struct StrU64(pub u64);

impl<'de> Deserialize<'de> for StrU64 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct StrU64Visitor;

        impl<'de> Visitor<'de> for StrU64Visitor {
            type Value = StrU64;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an okx unsigned integer string")
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                value
                    .trim_ascii()
                    .parse::<u64>()
                    .map(StrU64)
                    .map_err(|_| de::Error::custom("invalid okx u64"))
            }
        }

        deserializer.deserialize_str(StrU64Visitor)
    }
}

#[derive(Clone, Copy)]
pub struct TradeSideWire(pub TradeSide);

impl<'de> Deserialize<'de> for TradeSideWire {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct TradeSideVisitor;

        impl<'de> Visitor<'de> for TradeSideVisitor {
            type Value = TradeSideWire;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("buy or sell")
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                match value {
                    "buy" => Ok(TradeSideWire(TradeSide::Buy)),
                    "sell" => Ok(TradeSideWire(TradeSide::Sell)),
                    _ => Err(de::Error::custom("invalid okx trade side")),
                }
            }
        }

        deserializer.deserialize_str(TradeSideVisitor)
    }
}

fn next_seq_elem<'de, A: SeqAccess<'de>, T: Deserialize<'de>>(
    seq: &mut A,
    idx: usize,
) -> Result<T, A::Error> {
    match seq.next_element()? {
        Some(value) => Ok(value),
        None => Err(de::Error::invalid_length(idx, &"okx array row")),
    }
}

struct WireBookLevel(OrderBookLevel);

impl<'de> Deserialize<'de> for WireBookLevel {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct WireBookLevelVisitor;

        impl<'de> Visitor<'de> for WireBookLevelVisitor {
            type Value = WireBookLevel;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an okx book level array")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let price = next_seq_elem::<A, StrPositiveDecimal>(&mut seq, 0)?.0;
                let quantity = next_seq_elem::<A, StrNonNegDecimal>(&mut seq, 1)?.0;
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(WireBookLevel(OrderBookLevel { price, quantity }))
            }
        }

        deserializer.deserialize_seq(WireBookLevelVisitor)
    }
}

#[derive(Default)]
pub struct OkxBookLevels(pub Vec<OrderBookLevel>);

impl<'de> Deserialize<'de> for OkxBookLevels {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct OkxBookLevelsVisitor;

        impl<'de> Visitor<'de> for OkxBookLevelsVisitor {
            type Value = OkxBookLevels;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an okx order book side array")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut out = Vec::with_capacity(seq.size_hint().unwrap_or(0));
                while let Some(WireBookLevel(level)) = seq.next_element()? {
                    out.push(level);
                }
                Ok(OkxBookLevels(out))
            }
        }

        deserializer.deserialize_seq(OkxBookLevelsVisitor)
    }
}

fn deserialize_candle_seq<'de, A: SeqAccess<'de>>(
    scope: OkxScope,
    seq: &mut A,
) -> Result<Candle, A::Error> {
    let open_time = next_seq_elem::<A, StrUnixMillis>(seq, 0)?.0;
    let open = next_seq_elem::<A, StrPositiveDecimal>(seq, 1)?.0;
    let high = next_seq_elem::<A, StrPositiveDecimal>(seq, 2)?.0;
    let low = next_seq_elem::<A, StrPositiveDecimal>(seq, 3)?.0;
    let close = next_seq_elem::<A, StrPositiveDecimal>(seq, 4)?.0;
    let volume = next_seq_elem::<A, StrNonNegDecimal>(seq, 5)?.0;
    let vol_ccy = next_seq_elem::<A, StrNonNegDecimal>(seq, 6)?.0;
    let vol_ccy_quote = next_seq_elem::<A, OptStrNonNegDecimal>(seq, 7)?.0;
    let BorrowedCowStr(confirm) = next_seq_elem::<A, BorrowedCowStr<'de>>(seq, 8)?;
    let is_closed = match confirm.as_ref() {
        "1" => true,
        "0" => false,
        _ => return Err(de::Error::custom("invalid okx candle confirm flag")),
    };
    while seq.next_element::<IgnoredAny>()?.is_some() {}
    let quote_volume = match vol_ccy_quote {
        Some(val) => val,
        None => match scope {
            OkxScope::Spot => vol_ccy,
            OkxScope::Swap => vol_ccy.checked_mul(close).unwrap_or(Decimal::ZERO),
        },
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

#[derive(Clone, Copy)]
pub struct OkxSpotCandleWire(pub Candle);

impl<'de> Deserialize<'de> for OkxSpotCandleWire {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct SpotCandleVisitor;

        impl<'de> Visitor<'de> for SpotCandleVisitor {
            type Value = OkxSpotCandleWire;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an okx spot candle row")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                deserialize_candle_seq(OkxScope::Spot, &mut seq).map(OkxSpotCandleWire)
            }
        }

        deserializer.deserialize_seq(SpotCandleVisitor)
    }
}

#[derive(Clone, Copy)]
pub struct OkxSwapCandleWire(pub Candle);

impl<'de> Deserialize<'de> for OkxSwapCandleWire {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct SwapCandleVisitor;

        impl<'de> Visitor<'de> for SwapCandleVisitor {
            type Value = OkxSwapCandleWire;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an okx swap candle row")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                deserialize_candle_seq(OkxScope::Swap, &mut seq).map(OkxSwapCandleWire)
            }
        }

        deserializer.deserialize_seq(SwapCandleVisitor)
    }
}

#[derive(Clone, Copy)]
pub struct OkxOpenInterestWire(pub OpenInterestPoint);

impl<'de> Deserialize<'de> for OkxOpenInterestWire {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct OiVisitor;

        impl<'de> Visitor<'de> for OiVisitor {
            type Value = OkxOpenInterestWire;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an okx open interest history row")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let timestamp = next_seq_elem::<A, StrUnixMillis>(&mut seq, 0)?.0;
                let _ = next_seq_elem::<A, IgnoredAny>(&mut seq, 1)?;
                let quantity = next_seq_elem::<A, StrNonNegDecimal>(&mut seq, 2)?.0;
                let notional = next_seq_elem::<A, OptStrNonNegDecimal>(&mut seq, 3)?.0;
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(OkxOpenInterestWire(OpenInterestPoint {
                    timestamp,
                    quantity,
                    notional,
                }))
            }
        }

        deserializer.deserialize_seq(OiVisitor)
    }
}

#[derive(Clone, Copy)]
pub struct OkxRatioWire(pub LongShortRatioPoint);

impl<'de> Deserialize<'de> for OkxRatioWire {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct RatioVisitor;

        impl<'de> Visitor<'de> for RatioVisitor {
            type Value = OkxRatioWire;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an okx ratio history row")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let timestamp = next_seq_elem::<A, StrUnixMillis>(&mut seq, 0)?.0;
                let ratio = next_seq_elem::<A, StrNonNegDecimal>(&mut seq, 1)?.0;
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(OkxRatioWire(LongShortRatioPoint { timestamp, ratio }))
            }
        }

        deserializer.deserialize_seq(RatioVisitor)
    }
}

#[derive(Clone, Copy)]
pub struct OkxTakerVolumeWire(pub TakerVolumePoint);

impl<'de> Deserialize<'de> for OkxTakerVolumeWire {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct TakerVolVisitor;

        impl<'de> Visitor<'de> for TakerVolVisitor {
            type Value = OkxTakerVolumeWire;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an okx taker volume row")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let timestamp = next_seq_elem::<A, StrUnixMillis>(&mut seq, 0)?.0;
                let sell_volume = next_seq_elem::<A, StrNonNegDecimal>(&mut seq, 1)?.0;
                let buy_volume = next_seq_elem::<A, StrNonNegDecimal>(&mut seq, 2)?.0;
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(OkxTakerVolumeWire(TakerVolumePoint {
                    timestamp,
                    buy_volume,
                    sell_volume,
                }))
            }
        }

        deserializer.deserialize_seq(TakerVolVisitor)
    }
}

#[derive(Deserialize)]
pub struct OkxErrorEnvelope<'a> {
    #[serde(borrow, rename = "code")]
    pub code: Cow<'a, str>,
    #[serde(borrow, default, rename = "msg")]
    pub msg: Cow<'a, str>,
}

#[derive(Deserialize)]
pub struct OkxInstrumentDto<'a> {
    #[serde(borrow, rename = "instId")]
    pub inst_id: Cow<'a, str>,
    #[serde(borrow, default, rename = "baseCcy")]
    pub base_ccy: Cow<'a, str>,
    #[serde(borrow, default, rename = "quoteCcy")]
    pub quote_ccy: Cow<'a, str>,
    #[serde(borrow, default, rename = "settleCcy")]
    pub settle_ccy: Cow<'a, str>,
    #[serde(borrow, default, rename = "tickSz")]
    pub tick_sz: Cow<'a, str>,
    #[serde(borrow, default, rename = "lotSz")]
    pub lot_sz: Cow<'a, str>,
    #[serde(borrow, default, rename = "ctVal")]
    pub ct_val: Cow<'a, str>,
    #[serde(borrow, default, rename = "ctMult")]
    pub ct_mult: Cow<'a, str>,
    #[serde(borrow, default, rename = "ctType")]
    pub ct_type: Cow<'a, str>,
    #[serde(borrow, default, rename = "uly")]
    pub uly: Cow<'a, str>,
    #[serde(borrow, default, rename = "instFamily")]
    pub inst_family: Cow<'a, str>,
    #[serde(borrow, default, rename = "state")]
    pub state: Cow<'a, str>,
}

#[derive(Deserialize)]
pub struct OkxRestBookWire {
    #[serde(rename = "seqId")]
    pub seq_id: u64,
    #[serde(rename = "ts")]
    pub ts: StrUnixMillis,
    #[serde(default, rename = "bids")]
    pub bids: OkxBookLevels,
    #[serde(default, rename = "asks")]
    pub asks: OkxBookLevels,
}

#[derive(Deserialize)]
pub struct OkxWsBookWire {
    #[serde(rename = "seqId")]
    pub seq_id: u64,
    #[serde(default, rename = "prevSeqId")]
    pub prev_seq_id: Option<i64>,
    #[serde(rename = "ts")]
    pub ts: StrUnixMillis,
    #[serde(default, rename = "bids")]
    pub bids: OkxBookLevels,
    #[serde(default, rename = "asks")]
    pub asks: OkxBookLevels,
}

#[derive(Clone, Copy, Deserialize)]
pub struct OkxTradeWire {
    #[serde(rename = "tradeId")]
    pub trade_id: StrU64,
    #[serde(rename = "ts")]
    pub ts: StrUnixMillis,
    #[serde(rename = "px")]
    pub px: StrPositiveDecimal,
    #[serde(rename = "sz")]
    pub sz: StrPositiveDecimal,
    #[serde(rename = "side")]
    pub side: TradeSideWire,
}

impl OkxTradeWire {
    pub const fn into_market_trade(self) -> MarketTrade {
        MarketTrade {
            id: self.trade_id.0,
            timestamp: self.ts.0,
            side: self.side.0,
            price: self.px.0,
            quantity: self.sz.0,
        }
    }
}

#[derive(Deserialize)]
pub struct OkxTickerDto<'a> {
    #[serde(borrow, rename = "instId")]
    pub inst_id: Cow<'a, str>,
    #[serde(borrow, rename = "ts")]
    pub ts: Cow<'a, str>,
    #[serde(borrow, rename = "open24h")]
    pub open_24h: Cow<'a, str>,
    #[serde(borrow, default, rename = "high24h")]
    pub high_24h: Cow<'a, str>,
    #[serde(borrow, default, rename = "low24h")]
    pub low_24h: Cow<'a, str>,
    #[serde(borrow, rename = "last")]
    pub last: Cow<'a, str>,
    #[serde(borrow, rename = "vol24h")]
    pub vol_24h: Cow<'a, str>,
    #[serde(borrow, rename = "volCcy24h")]
    pub vol_ccy_24h: Cow<'a, str>,
}

#[derive(Deserialize)]
pub struct OkxPublicOpenInterestDto<'a> {
    #[serde(borrow, rename = "instId")]
    pub inst_id: Cow<'a, str>,
    #[serde(borrow, default, rename = "oiCcy")]
    pub oi_ccy: Cow<'a, str>,
    #[serde(borrow, default, rename = "oiUsd")]
    pub oi_usd: Cow<'a, str>,
}

#[derive(Deserialize)]
pub struct OkxFundingRateDto<'a> {
    #[serde(borrow, rename = "instId")]
    pub inst_id: Cow<'a, str>,
    #[serde(borrow, default, rename = "fundingRate")]
    pub funding_rate: Cow<'a, str>,
    #[serde(borrow, default, rename = "fundingTime")]
    pub funding_time: Cow<'a, str>,
    #[serde(borrow, default, rename = "nextFundingTime")]
    pub next_funding_time: Cow<'a, str>,
}

#[derive(Deserialize)]
pub struct OkxMarkPriceDto<'a> {
    #[serde(borrow, rename = "instId")]
    pub inst_id: Cow<'a, str>,
    #[serde(borrow, default, rename = "markPx")]
    pub mark_px: Cow<'a, str>,
}

#[derive(Deserialize)]
pub struct OkxLiquidationDto<'a> {
    #[serde(borrow, rename = "instId")]
    pub inst_id: Cow<'a, str>,
    #[serde(borrow, default, rename = "details")]
    pub details: Vec<OkxLiquidationDetailDto<'a>>,
}

#[derive(Deserialize)]
pub struct OkxLiquidationDetailDto<'a> {
    #[serde(borrow, rename = "posSide")]
    pub pos_side: Cow<'a, str>,
    #[serde(borrow, default, rename = "side")]
    pub side: Cow<'a, str>,
    #[serde(borrow, rename = "bkPx")]
    pub bk_px: Cow<'a, str>,
    #[serde(borrow, rename = "sz")]
    pub sz: Cow<'a, str>,
    #[serde(borrow, rename = "ts")]
    pub ts: Cow<'a, str>,
}

pub enum OkxSinglePassResult<'a, T> {
    Ok(Vec<T>),
    ApiError {
        code: Cow<'a, str>,
        msg: Cow<'a, str>,
    },
    MalformedEnvelope,
    MalformedData,
}

pub(crate) struct OkxEnvelopeSeed<T>(pub std::marker::PhantomData<fn() -> T>);

impl<'de, T: Deserialize<'de>> DeserializeSeed<'de> for OkxEnvelopeSeed<T> {
    type Value = OkxSinglePassResult<'de, T>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        struct EnvelopeVisitor<T>(std::marker::PhantomData<fn() -> T>);

        impl<'de, T: Deserialize<'de>> Visitor<'de> for EnvelopeVisitor<T> {
            type Value = OkxSinglePassResult<'de, T>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an okx rest response envelope")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut code: Option<Cow<'de, str>> = None;
                let mut msg: Option<Cow<'de, str>> = None;
                let mut data: Option<Vec<T>> = None;
                let mut deferred_data: Option<&'de RawValue> = None;

                while let Some(BorrowedCowStr(key)) = map.next_key::<BorrowedCowStr<'de>>()? {
                    match key.as_ref() {
                        "code" => {
                            code = Some(map.next_value::<BorrowedCowStr<'de>>()?.0);
                        }
                        "msg" => {
                            msg = Some(map.next_value::<BorrowedCowStr<'de>>()?.0);
                        }
                        "data" => match code.as_deref() {
                            Some("0") => {
                                data = Some(map.next_value::<Vec<T>>()?);
                            }
                            Some(_) => {
                                let _ = map.next_value::<IgnoredAny>()?;
                            }
                            None => {
                                deferred_data = Some(map.next_value::<&'de RawValue>()?);
                            }
                        },
                        _ => {
                            let _ = map.next_value::<IgnoredAny>()?;
                        }
                    }
                }

                let Some(code) = code else {
                    return Ok(OkxSinglePassResult::MalformedEnvelope);
                };
                if code != "0" {
                    return Ok(OkxSinglePassResult::ApiError {
                        code,
                        msg: msg.unwrap_or(Cow::Borrowed("")),
                    });
                }
                if let Some(items) = data {
                    return Ok(OkxSinglePassResult::Ok(items));
                }
                if let Some(raw) = deferred_data {
                    return match serde_json::from_str::<Vec<T>>(raw.get()) {
                        Ok(items) => Ok(OkxSinglePassResult::Ok(items)),
                        Err(_) => Ok(OkxSinglePassResult::MalformedData),
                    };
                }
                Ok(OkxSinglePassResult::Ok(Vec::new()))
            }
        }

        deserializer.deserialize_map(EnvelopeVisitor(std::marker::PhantomData))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OkxBookAction {
    Snapshot,
    Update,
}

#[derive(Deserialize)]
pub(crate) struct OkxWsArgRef<'a> {
    #[serde(borrow, rename = "channel")]
    pub channel: Cow<'a, str>,
    #[serde(borrow, default, rename = "instId")]
    pub inst_id: Option<Cow<'a, str>>,
    #[serde(borrow, default, rename = "instType")]
    pub inst_type: Option<Cow<'a, str>>,
}

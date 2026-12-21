use std::collections::BTreeMap;

use data_core::{decimal::Decimal, time::UnixMillis};
use market_model::{
    market::OrderBookLevel,
    prediction::{PredictionLegRef, PredictionOrderBook, PredictionOrderBookUpdate},
};

use crate::dto::{
    KalshiLegSide, KalshiOrderbookResponse, WireScalar, WsOrderbookDeltaMsg,
    WsOrderbookSnapshotMsg, parse_dollars, parse_fp,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeltaApplyOutcome {
    Applied {
        side: KalshiLegSide,
        price: Decimal,
        new_quantity: Decimal,
    },
    Stale,
    GapDetected,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct KalshiReciprocalBook {
    yes_bids: BTreeMap<Decimal, Decimal>,
    no_bids: BTreeMap<Decimal, Decimal>,
    seq: Option<u64>,
    initialized: bool,
}

impl KalshiReciprocalBook {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn seq(&self) -> Option<u64> {
        self.seq
    }

    pub fn is_initialized(&self) -> bool {
        self.initialized
    }

    pub fn yes_bids(&self) -> &BTreeMap<Decimal, Decimal> {
        &self.yes_bids
    }

    pub fn no_bids(&self) -> &BTreeMap<Decimal, Decimal> {
        &self.no_bids
    }

    pub fn reset(&mut self) {
        self.yes_bids.clear();
        self.no_bids.clear();
        self.seq = None;
        self.initialized = false;
    }

    pub fn replace_snapshot(
        &mut self,
        yes_levels: impl IntoIterator<Item = (Decimal, Decimal)>,
        no_levels: impl IntoIterator<Item = (Decimal, Decimal)>,
        seq: Option<u64>,
    ) {
        self.yes_bids.clear();
        self.no_bids.clear();
        for (price, qty) in yes_levels {
            if is_valid_bid_price(price) && qty > Decimal::ZERO {
                *self.yes_bids.entry(price).or_insert(Decimal::ZERO) += qty;
            }
        }
        for (price, qty) in no_levels {
            if is_valid_bid_price(price) && qty > Decimal::ZERO {
                *self.no_bids.entry(price).or_insert(Decimal::ZERO) += qty;
            }
        }
        self.seq = seq;
        self.initialized = true;
    }

    pub fn apply_delta(
        &mut self,
        seq: Option<u64>,
        side: KalshiLegSide,
        price: Decimal,
        delta_fp: Decimal,
    ) -> DeltaApplyOutcome {
        if !self.initialized {
            return DeltaApplyOutcome::GapDetected;
        }
        if let (Some(prev), Some(next)) = (self.seq, seq) {
            if next <= prev {
                return DeltaApplyOutcome::Stale;
            }
            if next != prev + 1 {
                return DeltaApplyOutcome::GapDetected;
            }
            self.seq = Some(next);
        } else if let Some(next) = seq {
            self.seq = Some(next);
        }

        if !is_valid_bid_price(price) {
            return DeltaApplyOutcome::Stale;
        }

        let side_map = match side {
            KalshiLegSide::Yes => &mut self.yes_bids,
            KalshiLegSide::No => &mut self.no_bids,
        };
        let current = side_map.get(&price).copied().unwrap_or(Decimal::ZERO);
        let next_qty = current + delta_fp;
        if next_qty <= Decimal::ZERO {
            side_map.remove(&price);
            DeltaApplyOutcome::Applied {
                side,
                price,
                new_quantity: Decimal::ZERO,
            }
        } else {
            side_map.insert(price, next_qty);
            DeltaApplyOutcome::Applied {
                side,
                price,
                new_quantity: next_qty,
            }
        }
    }

    pub fn project_sides(&self, side: KalshiLegSide) -> (Vec<OrderBookLevel>, Vec<OrderBookLevel>) {
        let (bid_map, ask_source) = match side {
            KalshiLegSide::Yes => (&self.yes_bids, &self.no_bids),
            KalshiLegSide::No => (&self.no_bids, &self.yes_bids),
        };
        let bids = bid_map
            .iter()
            .rev()
            .map(|(&price, &quantity)| OrderBookLevel { price, quantity })
            .collect();
        let asks = ask_source
            .iter()
            .rev()
            .map(|(&price, &quantity)| OrderBookLevel {
                price: Decimal::ONE - price,
                quantity,
            })
            .collect();
        (bids, asks)
    }

    pub fn project_for_leg(
        &self,
        side: KalshiLegSide,
        leg: PredictionLegRef,
        tick_size: Decimal,
        last_trade_price: Option<Decimal>,
        timestamp: UnixMillis,
    ) -> PredictionOrderBook {
        let (bids, asks) = self.project_sides(side);
        PredictionOrderBook {
            leg,
            tick_size,
            bids,
            asks,
            last_trade_price,
            timestamp,
        }
    }

    pub fn project_replace_update(
        &self,
        side: KalshiLegSide,
        timestamp: UnixMillis,
    ) -> PredictionOrderBookUpdate {
        let (bids, asks) = self.project_sides(side);
        PredictionOrderBookUpdate::Replace {
            bids,
            asks,
            timestamp,
        }
    }
}

pub fn project_delta_update(
    target_leg: KalshiLegSide,
    delta_side: KalshiLegSide,
    price: Decimal,
    new_quantity: Decimal,
    timestamp: UnixMillis,
) -> PredictionOrderBookUpdate {
    let quantity = new_quantity.max(Decimal::ZERO);
    if delta_side == target_leg {
        PredictionOrderBookUpdate::Levels {
            bids: vec![OrderBookLevel { price, quantity }],
            asks: Vec::new(),
            timestamp,
        }
    } else {
        PredictionOrderBookUpdate::Levels {
            bids: Vec::new(),
            asks: vec![OrderBookLevel {
                price: Decimal::ONE - price,
                quantity,
            }],
            timestamp,
        }
    }
}

fn is_valid_bid_price(price: Decimal) -> bool {
    price >= Decimal::ZERO && price <= Decimal::ONE
}

fn decode_dollar_pairs(raw: &[[WireScalar; 2]]) -> Vec<(Decimal, Decimal)> {
    let mut out = Vec::with_capacity(raw.len());
    for pair in raw {
        let Some(price) = pair[0].to_decimal() else {
            continue;
        };
        let Some(qty) = pair[1].to_decimal() else {
            continue;
        };
        if is_valid_bid_price(price) && qty > Decimal::ZERO {
            out.push((price, qty));
        }
    }
    out
}

fn decode_cents_pairs(raw: &[[WireScalar; 2]]) -> Vec<(Decimal, Decimal)> {
    let mut out = Vec::with_capacity(raw.len());
    let hundred = Decimal::from(100);
    for pair in raw {
        let Some(raw_price) = pair[0].to_decimal() else {
            continue;
        };
        let price = raw_price / hundred;
        let Some(qty) = pair[1].to_decimal() else {
            continue;
        };
        if is_valid_bid_price(price) && qty > Decimal::ZERO {
            out.push((price, qty));
        }
    }
    out
}

pub fn book_from_rest_response(resp: &KalshiOrderbookResponse) -> KalshiReciprocalBook {
    let mut book = KalshiReciprocalBook::new();
    if let Some(fp) = &resp.orderbook_fp {
        book.replace_snapshot(
            decode_dollar_pairs(&fp.yes_dollars),
            decode_dollar_pairs(&fp.no_dollars),
            None,
        );
        return book;
    }
    if let Some(legacy) = &resp.orderbook {
        let yes = if !legacy.yes_dollars.is_empty() {
            decode_dollar_pairs(&legacy.yes_dollars)
        } else {
            decode_cents_pairs(&legacy.yes)
        };
        let no = if !legacy.no_dollars.is_empty() {
            decode_dollar_pairs(&legacy.no_dollars)
        } else {
            decode_cents_pairs(&legacy.no)
        };
        book.replace_snapshot(yes, no, None);
        return book;
    }
    book.replace_snapshot(Vec::new(), Vec::new(), None);
    book
}

pub fn apply_ws_snapshot(
    book: &mut KalshiReciprocalBook,
    msg: &WsOrderbookSnapshotMsg,
    seq: Option<u64>,
) {
    let yes = if !msg.yes_dollars_fp.is_empty() {
        decode_dollar_pairs(&msg.yes_dollars_fp)
    } else if !msg.yes_dollars.is_empty() {
        decode_dollar_pairs(&msg.yes_dollars)
    } else {
        decode_cents_pairs(&msg.yes)
    };
    let no = if !msg.no_dollars_fp.is_empty() {
        decode_dollar_pairs(&msg.no_dollars_fp)
    } else if !msg.no_dollars.is_empty() {
        decode_dollar_pairs(&msg.no_dollars)
    } else {
        decode_cents_pairs(&msg.no)
    };
    book.replace_snapshot(yes, no, seq);
}

pub fn apply_ws_delta(
    book: &mut KalshiReciprocalBook,
    msg: &WsOrderbookDeltaMsg,
    seq: Option<u64>,
) -> Option<DeltaApplyOutcome> {
    let side = KalshiLegSide::from_leg_id(msg.side.as_str()).ok()?;
    let price = parse_dollars(msg.price_dollars.as_deref(), msg.price)?;
    let delta_fp = parse_fp(msg.delta_fp.as_deref(), msg.delta)?;
    Some(book.apply_delta(seq, side, price, delta_fp))
}

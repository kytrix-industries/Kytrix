use data_core::{decimal::Decimal, time::UnixMillis};
use market_model::{
    market::OrderBookLevel,
    prediction::{PredictionLegRef, PredictionOrderBook, PredictionOrderBookUpdate},
};

use crate::dto::{
    KalshiLegSide, KalshiOrderbookResponse, WireScalar, WsOrderbookDeltaMsg,
    WsOrderbookSnapshotMsg, parse_dollars, parse_fp,
};

pub const MAX_BOOK_LEVELS: usize = 4_096;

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
    yes_bids: Vec<OrderBookLevel>,
    no_bids: Vec<OrderBookLevel>,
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

    pub fn yes_bids(&self) -> &[OrderBookLevel] {
        &self.yes_bids
    }

    pub fn no_bids(&self) -> &[OrderBookLevel] {
        &self.no_bids
    }

    pub fn bid_quantity(&self, side: KalshiLegSide, price: Decimal) -> Option<Decimal> {
        let levels = match side {
            KalshiLegSide::Yes => &self.yes_bids,
            KalshiLegSide::No => &self.no_bids,
        };
        levels
            .binary_search_by_key(&price, |lvl| lvl.price)
            .ok()
            .map(|idx| levels[idx].quantity)
    }

    pub fn inferred_tick_size(&self) -> Decimal {
        let mut max_scale = 2u32;
        for lvl in self.yes_bids.iter().chain(self.no_bids.iter()) {
            let scale = lvl.price.normalize().scale();
            if scale > max_scale {
                max_scale = scale;
            }
        }
        Decimal::new(1, max_scale.min(4))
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
        fill_sorted_side(&mut self.yes_bids, yes_levels);
        fill_sorted_side(&mut self.no_bids, no_levels);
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
            if prev.checked_add(1) != Some(next) {
                return DeltaApplyOutcome::GapDetected;
            }
        }

        if !is_valid_bid_price(price) {
            return DeltaApplyOutcome::Stale;
        }

        if let Some(next) = seq {
            self.seq = Some(next);
        }

        let side_vec = match side {
            KalshiLegSide::Yes => &mut self.yes_bids,
            KalshiLegSide::No => &mut self.no_bids,
        };
        match side_vec.binary_search_by_key(&price, |lvl| lvl.price) {
            Ok(idx) => {
                let next_qty = side_vec[idx].quantity.saturating_add(delta_fp);
                if next_qty <= Decimal::ZERO {
                    side_vec.remove(idx);
                    DeltaApplyOutcome::Applied {
                        side,
                        price,
                        new_quantity: Decimal::ZERO,
                    }
                } else {
                    side_vec[idx].quantity = next_qty;
                    DeltaApplyOutcome::Applied {
                        side,
                        price,
                        new_quantity: next_qty,
                    }
                }
            }
            Err(idx) => {
                if delta_fp <= Decimal::ZERO {
                    return DeltaApplyOutcome::Applied {
                        side,
                        price,
                        new_quantity: Decimal::ZERO,
                    };
                }
                if side_vec.len() >= MAX_BOOK_LEVELS {
                    if idx == 0 {
                        return DeltaApplyOutcome::Stale;
                    }
                    side_vec.remove(0);
                    side_vec.insert(
                        idx - 1,
                        OrderBookLevel {
                            price,
                            quantity: delta_fp,
                        },
                    );
                } else {
                    side_vec.insert(
                        idx,
                        OrderBookLevel {
                            price,
                            quantity: delta_fp,
                        },
                    );
                }
                DeltaApplyOutcome::Applied {
                    side,
                    price,
                    new_quantity: delta_fp,
                }
            }
        }
    }

    pub fn project_sides(&self, side: KalshiLegSide) -> (Vec<OrderBookLevel>, Vec<OrderBookLevel>) {
        let (bid_levels, ask_source) = match side {
            KalshiLegSide::Yes => (&self.yes_bids, &self.no_bids),
            KalshiLegSide::No => (&self.no_bids, &self.yes_bids),
        };
        let mut bids = Vec::with_capacity(bid_levels.len());
        for &lvl in bid_levels.iter().rev() {
            bids.push(lvl);
        }
        let mut asks = Vec::with_capacity(ask_source.len());
        for &lvl in ask_source.iter().rev() {
            asks.push(OrderBookLevel {
                price: Decimal::ONE - lvl.price,
                quantity: lvl.quantity,
            });
        }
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

fn fill_sorted_side(
    out: &mut Vec<OrderBookLevel>,
    levels: impl IntoIterator<Item = (Decimal, Decimal)>,
) {
    out.clear();
    let iter = levels.into_iter();
    let (lower, _) = iter.size_hint();
    if lower > out.capacity() {
        out.reserve(lower.min(MAX_BOOK_LEVELS));
    }
    for (price, quantity) in iter {
        if is_valid_bid_price(price) && quantity > Decimal::ZERO {
            out.push(OrderBookLevel { price, quantity });
        }
    }
    if out.len() > 1 {
        out.sort_unstable_by_key(|lvl| lvl.price);
        let mut write = 0usize;
        for read in 1..out.len() {
            if out[read].price == out[write].price {
                out[write].quantity = out[write].quantity.saturating_add(out[read].quantity);
            } else {
                write += 1;
                out[write] = out[read];
            }
        }
        out.truncate(write + 1);
    }
    if out.len() > MAX_BOOK_LEVELS {
        let excess = out.len() - MAX_BOOK_LEVELS;
        out.drain(..excess);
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

fn decode_dollar_pairs_iter(
    raw: &[[WireScalar; 2]],
) -> impl Iterator<Item = (Decimal, Decimal)> + '_ {
    raw.iter().filter_map(|pair| {
        let price = pair[0].to_decimal()?;
        let qty = pair[1].to_decimal()?;
        (is_valid_bid_price(price) && qty > Decimal::ZERO).then_some((price, qty))
    })
}

fn decode_cents_pairs_iter(
    raw: &[[WireScalar; 2]],
) -> impl Iterator<Item = (Decimal, Decimal)> + '_ {
    let hundred = Decimal::from(100);
    raw.iter().filter_map(move |pair| {
        let raw_price = pair[0].to_decimal()?;
        let price = raw_price / hundred;
        let qty = pair[1].to_decimal()?;
        (is_valid_bid_price(price) && qty > Decimal::ZERO).then_some((price, qty))
    })
}

pub fn book_from_rest_response(resp: &KalshiOrderbookResponse) -> KalshiReciprocalBook {
    let mut book = KalshiReciprocalBook::new();
    if let Some(fp) = &resp.orderbook_fp {
        book.replace_snapshot(
            decode_dollar_pairs_iter(&fp.yes_dollars),
            decode_dollar_pairs_iter(&fp.no_dollars),
            None,
        );
        return book;
    }
    if let Some(legacy) = &resp.orderbook {
        let yes_is_dollars = !legacy.yes_dollars.is_empty();
        let no_is_dollars = !legacy.no_dollars.is_empty();
        match (yes_is_dollars, no_is_dollars) {
            (true, true) => book.replace_snapshot(
                decode_dollar_pairs_iter(&legacy.yes_dollars),
                decode_dollar_pairs_iter(&legacy.no_dollars),
                None,
            ),
            (true, false) => book.replace_snapshot(
                decode_dollar_pairs_iter(&legacy.yes_dollars),
                decode_cents_pairs_iter(&legacy.no),
                None,
            ),
            (false, true) => book.replace_snapshot(
                decode_cents_pairs_iter(&legacy.yes),
                decode_dollar_pairs_iter(&legacy.no_dollars),
                None,
            ),
            (false, false) => book.replace_snapshot(
                decode_cents_pairs_iter(&legacy.yes),
                decode_cents_pairs_iter(&legacy.no),
                None,
            ),
        }
        return book;
    }
    book.replace_snapshot(std::iter::empty(), std::iter::empty(), None);
    book
}

pub fn apply_ws_snapshot(
    book: &mut KalshiReciprocalBook,
    msg: &WsOrderbookSnapshotMsg<'_>,
    seq: Option<u64>,
) {
    let (yes_raw, yes_is_cents) = if !msg.yes_dollars_fp.is_empty() {
        (msg.yes_dollars_fp.as_slice(), false)
    } else if !msg.yes_dollars.is_empty() {
        (msg.yes_dollars.as_slice(), false)
    } else {
        (msg.yes.as_slice(), true)
    };
    let (no_raw, no_is_cents) = if !msg.no_dollars_fp.is_empty() {
        (msg.no_dollars_fp.as_slice(), false)
    } else if !msg.no_dollars.is_empty() {
        (msg.no_dollars.as_slice(), false)
    } else {
        (msg.no.as_slice(), true)
    };
    match (yes_is_cents, no_is_cents) {
        (false, false) => book.replace_snapshot(
            decode_dollar_pairs_iter(yes_raw),
            decode_dollar_pairs_iter(no_raw),
            seq,
        ),
        (false, true) => book.replace_snapshot(
            decode_dollar_pairs_iter(yes_raw),
            decode_cents_pairs_iter(no_raw),
            seq,
        ),
        (true, false) => book.replace_snapshot(
            decode_cents_pairs_iter(yes_raw),
            decode_dollar_pairs_iter(no_raw),
            seq,
        ),
        (true, true) => book.replace_snapshot(
            decode_cents_pairs_iter(yes_raw),
            decode_cents_pairs_iter(no_raw),
            seq,
        ),
    }
}

pub fn apply_ws_delta(
    book: &mut KalshiReciprocalBook,
    msg: &WsOrderbookDeltaMsg<'_>,
    seq: Option<u64>,
) -> Option<DeltaApplyOutcome> {
    let side = KalshiLegSide::from_leg_id(msg.side.as_ref()).ok()?;
    let price = parse_dollars(msg.price_dollars.as_deref(), msg.price)?;
    let delta_fp = parse_fp(msg.delta_fp.as_deref(), msg.delta)?;
    Some(book.apply_delta(seq, side, price, delta_fp))
}

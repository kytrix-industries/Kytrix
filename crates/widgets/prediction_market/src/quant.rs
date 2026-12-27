use smol_str::{SmolStr, format_smolstr};
use ui::math::clamp_f64;

pub const WIDE_SPREAD_FLOOR: f64 = 0.10;
pub const APY_MIN_PROB: f64 = 0.01;
pub const APY_MAX_PROB: f64 = 0.9999;
pub const APY_MIN_REMAINING_MS: i64 = 3_600_000;
pub const MS_PER_DAY_F64: f64 = 86_400_000.0;
pub const DAYS_PER_YEAR: f64 = 365.0;
pub const SCANNER_CARRY_MIN_PROB: f64 = 0.80;
pub const SCANNER_CARRY_MAX_PROB: f64 = 0.995;
pub const SCANNER_CARRY_MAX_REMAINING_MS: i64 = 90 * 86_400_000;
pub const DEFAULT_SLIPPAGE_SIZES_USD: [f64; 3] = [1_000.0, 5_000.0, 25_000.0];
pub const DEPTH_BAND_PP: f64 = 0.02;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeadlinePriceSource {
    Midpoint,
    LastTrade,
    Fallback,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeadlinePrice {
    pub price: f64,
    pub source: HeadlinePriceSource,
    pub spread: Option<f64>,
    pub midpoint: Option<f64>,
    pub is_wide_spread: bool,
}

fn valid_prob(v: Option<f64>) -> Option<f64> {
    v.filter(|&p| p.is_finite() && (0.0..=1.0).contains(&p))
}

pub fn compute_headline_price(
    best_bid: Option<f64>,
    best_ask: Option<f64>,
    last_trade: Option<f64>,
    fallback_prob: Option<f64>,
    tick_size: Option<f64>,
) -> Option<HeadlinePrice> {
    let bid = valid_prob(best_bid);
    let ask = valid_prob(best_ask);
    let last = valid_prob(last_trade);
    let fallback = valid_prob(fallback_prob);
    let tick = tick_size
        .filter(|&t| t.is_finite() && t > 0.0)
        .unwrap_or(0.01);
    let wide_threshold = (tick * 2.0).max(WIDE_SPREAD_FLOOR);

    if let (Some(b), Some(a)) = (bid, ask)
        && a >= b
    {
        let spread = (a - b).max(0.0);
        let mid = clamp_f64((b + a) * 0.5, 0.0, 1.0);
        let is_wide = spread > wide_threshold;
        if !is_wide {
            return Some(HeadlinePrice {
                price: mid,
                source: HeadlinePriceSource::Midpoint,
                spread: Some(spread),
                midpoint: Some(mid),
                is_wide_spread: false,
            });
        }
        if let Some(lt) = last {
            return Some(HeadlinePrice {
                price: lt,
                source: HeadlinePriceSource::LastTrade,
                spread: Some(spread),
                midpoint: Some(mid),
                is_wide_spread: true,
            });
        }
        if let Some(fb) = fallback {
            return Some(HeadlinePrice {
                price: fb,
                source: HeadlinePriceSource::Fallback,
                spread: Some(spread),
                midpoint: Some(mid),
                is_wide_spread: true,
            });
        }
        return Some(HeadlinePrice {
            price: mid,
            source: HeadlinePriceSource::Midpoint,
            spread: Some(spread),
            midpoint: Some(mid),
            is_wide_spread: true,
        });
    }

    if let Some(lt) = last {
        return Some(HeadlinePrice {
            price: lt,
            source: HeadlinePriceSource::LastTrade,
            spread: None,
            midpoint: None,
            is_wide_spread: false,
        });
    }
    if let Some(fb) = fallback {
        return Some(HeadlinePrice {
            price: fb,
            source: HeadlinePriceSource::Fallback,
            spread: None,
            midpoint: None,
            is_wide_spread: false,
        });
    }
    bid.or(ask).map(|side_px| HeadlinePrice {
        price: side_px,
        source: HeadlinePriceSource::Fallback,
        spread: None,
        midpoint: None,
        is_wide_spread: true,
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OverroundMetrics {
    pub sum_prob: f64,
    pub vig_pp: f64,
    pub outcome_count: usize,
}

pub fn compute_overround(
    mutually_exclusive: Option<bool>,
    leg_or_market_probs: &[f64],
    is_binary: bool,
) -> Option<OverroundMetrics> {
    if !(mutually_exclusive == Some(true) || is_binary) {
        return None;
    }
    let mut sum = 0.0f64;
    let mut count = 0usize;
    for &p in leg_or_market_probs {
        if p.is_finite() && p >= 0.0 {
            sum += p;
            count += 1;
        }
    }
    if count < 2 || !(sum.is_finite() && sum > 0.0) {
        return None;
    }
    Some(OverroundMetrics {
        sum_prob: sum,
        vig_pp: (sum - 1.0) * 100.0,
        outcome_count: count,
    })
}

pub fn vig_normalize(probs: &[f64], sum_prob: f64) -> Vec<f64> {
    let mut out = Vec::with_capacity(probs.len());
    vig_normalize_into(probs, sum_prob, &mut out);
    out
}

pub fn vig_normalize_into(probs: &[f64], sum_prob: f64, out: &mut Vec<f64>) {
    out.clear();
    out.reserve(probs.len());
    if !(sum_prob.is_finite() && sum_prob > 1e-12) {
        for &p in probs {
            out.push(if p.is_finite() {
                clamp_f64(p, 0.0, 1.0)
            } else {
                0.0
            });
        }
        return;
    }
    let inv = 1.0 / sum_prob;
    for &p in probs {
        let norm = if p.is_finite() && p > 0.0 {
            clamp_f64(p * inv, 0.0, 1.0)
        } else {
            0.0
        };
        out.push(norm);
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImpliedApy {
    pub simple_annualized: f64,
    pub effective_annualized: Option<f64>,
    pub remaining_days: f64,
    pub carry_eligible: bool,
}

pub fn compute_implied_apy(prob: f64, now_ms: i64, end_ms: i64) -> Option<ImpliedApy> {
    if !(prob.is_finite() && prob > APY_MIN_PROB && prob < APY_MAX_PROB) {
        return None;
    }
    let rem_ms = end_ms.checked_sub(now_ms)?;
    if rem_ms < APY_MIN_REMAINING_MS {
        return None;
    }
    let remaining_days = (rem_ms as f64) / MS_PER_DAY_F64;
    if !(remaining_days.is_finite() && remaining_days > 0.0) {
        return None;
    }
    let years = remaining_days / DAYS_PER_YEAR;
    let simple = ((1.0 - prob) / prob) / years;
    if !(simple.is_finite() && simple > 0.0) {
        return None;
    }
    let ln_growth = (-prob.ln()) / years;
    let effective = if ln_growth.is_finite() && ln_growth > 0.0 && ln_growth < 20.0 {
        let e = ln_growth.exp_m1();
        (e.is_finite() && e > 0.0).then_some(e)
    } else {
        None
    };
    let carry_eligible = (SCANNER_CARRY_MIN_PROB..=SCANNER_CARRY_MAX_PROB).contains(&prob)
        && rem_ms <= SCANNER_CARRY_MAX_REMAINING_MS;
    Some(ImpliedApy {
        simple_annualized: simple,
        effective_annualized: effective,
        remaining_days,
        carry_eligible,
    })
}

pub fn is_scanner_carry_eligible(prob: f64, now_ms: i64, end_ms: i64) -> bool {
    compute_implied_apy(prob, now_ms, end_ms).is_some_and(|apy| apy.carry_eligible)
}

pub fn format_apy(apy: f64) -> SmolStr {
    if !(apy.is_finite() && apy > 0.0) {
        return SmolStr::new_static("--");
    }
    let pct = apy * 100.0;
    if pct > 999.0 {
        SmolStr::new_static(">999%")
    } else if pct >= 100.0 {
        format_smolstr!("{pct:.0}%")
    } else {
        format_smolstr!("{pct:.1}%")
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BookPriceQty {
    pub price: f64,
    pub qty: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SlippageChip {
    pub target_notional_usd: f64,
    pub buy_vwap: Option<f64>,
    pub buy_impact_pp: Option<f64>,
    pub buy_fillable: bool,
    pub sell_vwap: Option<f64>,
    pub sell_impact_pp: Option<f64>,
    pub sell_fillable: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SlippageGauge {
    pub chips: [SlippageChip; 3],
    pub bid_depth_2pp_usd: f64,
    pub ask_depth_2pp_usd: f64,
    pub bid_depth_2pp_qty: f64,
    pub ask_depth_2pp_qty: f64,
}

pub fn compute_slippage_chips(
    asks: &[BookPriceQty],
    bids: &[BookPriceQty],
    mid: Option<f64>,
    sizes: [f64; 3],
) -> SlippageGauge {
    let valid_mid = valid_prob(mid);
    let mut chips = [
        SlippageChip {
            target_notional_usd: if sizes[0].is_finite() && sizes[0] > 0.0 {
                sizes[0]
            } else {
                0.0
            },
            ..SlippageChip::default()
        },
        SlippageChip {
            target_notional_usd: if sizes[1].is_finite() && sizes[1] > 0.0 {
                sizes[1]
            } else {
                0.0
            },
            ..SlippageChip::default()
        },
        SlippageChip {
            target_notional_usd: if sizes[2].is_finite() && sizes[2] > 0.0 {
                sizes[2]
            } else {
                0.0
            },
            ..SlippageChip::default()
        },
    ];

    let mut buy_rem = [
        chips[0].target_notional_usd,
        chips[1].target_notional_usd,
        chips[2].target_notional_usd,
    ];
    let mut buy_qty = [0.0f64; 3];
    let mut buy_spent = [0.0f64; 3];
    let mut ask_depth_2pp_usd = 0.0f64;
    let mut ask_depth_2pp_qty = 0.0f64;
    let ask_limit = valid_mid.map(|m| m + DEPTH_BAND_PP);

    for level in asks {
        if !(level.price.is_finite()
            && level.price > 0.0
            && level.qty.is_finite()
            && level.qty > 0.0)
        {
            continue;
        }
        let level_notional = level.price * level.qty;
        if !(level_notional.is_finite() && level_notional > 0.0) {
            continue;
        }
        if let Some(lim) = ask_limit
            && level.price <= lim
        {
            ask_depth_2pp_usd += level_notional;
            ask_depth_2pp_qty += level.qty;
        }
        for i in 0..3 {
            if buy_rem[i] <= 1e-9 {
                continue;
            }
            let take_usd = buy_rem[i].min(level_notional);
            buy_spent[i] += take_usd;
            buy_qty[i] += take_usd / level.price;
            buy_rem[i] -= take_usd;
        }
    }

    let mut sell_rem = [
        chips[0].target_notional_usd,
        chips[1].target_notional_usd,
        chips[2].target_notional_usd,
    ];
    let mut sell_qty = [0.0f64; 3];
    let mut sell_received = [0.0f64; 3];
    let mut bid_depth_2pp_usd = 0.0f64;
    let mut bid_depth_2pp_qty = 0.0f64;
    let bid_limit = valid_mid.map(|m| (m - DEPTH_BAND_PP).max(0.0));

    for level in bids {
        if !(level.price.is_finite()
            && level.price > 0.0
            && level.qty.is_finite()
            && level.qty > 0.0)
        {
            continue;
        }
        let level_notional = level.price * level.qty;
        if !(level_notional.is_finite() && level_notional > 0.0) {
            continue;
        }
        if let Some(lim) = bid_limit
            && level.price >= lim
        {
            bid_depth_2pp_usd += level_notional;
            bid_depth_2pp_qty += level.qty;
        }
        for i in 0..3 {
            if sell_rem[i] <= 1e-9 {
                continue;
            }
            let take_usd = sell_rem[i].min(level_notional);
            sell_received[i] += take_usd;
            sell_qty[i] += take_usd / level.price;
            sell_rem[i] -= take_usd;
        }
    }

    for i in 0..3 {
        if chips[i].target_notional_usd > 0.0 && buy_rem[i] <= 1e-6 && buy_qty[i] > 0.0 {
            let vwap = buy_spent[i] / buy_qty[i];
            if vwap.is_finite() {
                chips[i].buy_fillable = true;
                chips[i].buy_vwap = Some(vwap);
                chips[i].buy_impact_pp = valid_mid.map(|m| (vwap - m) * 100.0);
            }
        }
        if chips[i].target_notional_usd > 0.0 && sell_rem[i] <= 1e-6 && sell_qty[i] > 0.0 {
            let vwap = sell_received[i] / sell_qty[i];
            if vwap.is_finite() {
                chips[i].sell_fillable = true;
                chips[i].sell_vwap = Some(vwap);
                chips[i].sell_impact_pp = valid_mid.map(|m| (m - vwap) * 100.0);
            }
        }
    }

    SlippageGauge {
        chips,
        bid_depth_2pp_usd,
        ask_depth_2pp_usd,
        bid_depth_2pp_qty,
        ask_depth_2pp_qty,
    }
}

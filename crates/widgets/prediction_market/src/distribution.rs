use data_core::time::ymd_to_epoch_days;
use market_model::prediction::PredictionMarket;
use rust_decimal::prelude::ToPrimitive as _;
use smol_str::{SmolStr, format_smolstr};
use time::{Date, Duration, Month};
use ui::math::clamp_f64;

use crate::math::{format_compact_qty, format_compact_usd};

const MIN_DISTRIBUTION_MARKETS: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DistributionKind {
    Threshold,
    Interval,
    DateLadder,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StrikeUnit {
    Usd,
    Percent,
    Bps,
    Number,
    EpochDays,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DistributionBucket {
    pub market_id: SmolStr,
    pub label: SmolStr,
    pub strike_value: f64,
    pub lower_bound: Option<f64>,
    pub upper_bound: Option<f64>,
    pub pdf: f64,
    pub cdf: f64,
    pub pdf_24h_ago: Option<f64>,
    pub cdf_24h_ago: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ImpliedDistribution {
    pub kind: DistributionKind,
    pub unit: StrikeUnit,
    pub buckets: Vec<DistributionBucket>,
    pub expected_value: f64,
    pub p25: f64,
    pub p50: f64,
    pub p75: f64,
    pub expected_value_24h_ago: Option<f64>,
    pub p50_24h_ago: Option<f64>,
    pub vig_normalized: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum NumericSpec {
    Bounded { lo: f64, hi: f64, unit: StrikeUnit },
    LowerTail { hi: f64, unit: StrikeUnit },
    UpperTail { lo: f64, unit: StrikeUnit },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DateSpec {
    epoch_days: i64,
    cumulative: bool,
}

struct MarketSample<'a> {
    market: &'a PredictionMarket,
    prob: f64,
    prob_24h_ago: Option<f64>,
}

pub fn format_strike_value(value: f64, unit: StrikeUnit) -> SmolStr {
    if !value.is_finite() {
        return SmolStr::new_static("--");
    }
    match unit {
        StrikeUnit::Usd => format_compact_usd(value),
        StrikeUnit::Percent => {
            if (value - value.round()).abs() < 0.005 {
                format_smolstr!("{value:.1}%")
            } else {
                format_smolstr!("{value:.2}%")
            }
        }
        StrikeUnit::Bps => format_smolstr!("{value:.0} bps"),
        StrikeUnit::Number => format_compact_qty(value),
        StrikeUnit::EpochDays => {
            let days = value.round() as i64;
            let base = Date::from_ordinal_date(1970, 1).ok();
            let date = base.and_then(|d| d.checked_add(Duration::days(days)));
            match date {
                Some(d) => {
                    format_smolstr!("{:04}-{:02}-{:02}", d.year(), u8::from(d.month()), d.day())
                }
                None => SmolStr::new_static("--"),
            }
        }
    }
}

pub fn detect_implied_distribution(
    markets: &[PredictionMarket],
    vig_normalized: bool,
) -> Option<ImpliedDistribution> {
    if markets.len() < MIN_DISTRIBUTION_MARKETS {
        return None;
    }

    let samples: Vec<MarketSample<'_>> = markets
        .iter()
        .filter_map(|market| {
            let prob = extract_market_prob(market)?;
            let prob_24h_ago = market
                .change_24h
                .and_then(|d| d.to_f64())
                .filter(|d| d.is_finite())
                .map(|d| clamp_f64(prob - d, 0.0, 1.0));
            Some(MarketSample {
                market,
                prob,
                prob_24h_ago,
            })
        })
        .collect();

    if samples.len() < MIN_DISTRIBUTION_MARKETS {
        return None;
    }

    if let Some(dist) = try_build_numeric_distribution(&samples, vig_normalized) {
        return Some(dist);
    }
    try_build_date_distribution(&samples, vig_normalized)
}

fn extract_market_prob(market: &PredictionMarket) -> Option<f64> {
    if let Some(default_ref) = &market.default_leg
        && let Some(leg) = market.legs.iter().find(|l| &l.leg == default_ref)
        && let Some(p) = leg.probability.and_then(|d| d.to_f64())
        && p.is_finite()
    {
        return Some(clamp_f64(p, 0.0, 1.0));
    }
    if let Some(leg) = market.legs.first()
        && let Some(p) = leg.probability.and_then(|d| d.to_f64())
        && p.is_finite()
    {
        return Some(clamp_f64(p, 0.0, 1.0));
    }
    if let (Some(bid), Some(ask)) = (
        market.best_bid.and_then(|d| d.to_f64()),
        market.best_ask.and_then(|d| d.to_f64()),
    ) && bid.is_finite()
        && ask.is_finite()
        && ask >= bid
    {
        return Some(clamp_f64((bid + ask) * 0.5, 0.0, 1.0));
    }
    None
}

fn try_build_numeric_distribution(
    samples: &[MarketSample<'_>],
    vig_normalized: bool,
) -> Option<ImpliedDistribution> {
    let mut parsed: Vec<(&MarketSample<'_>, NumericSpec)> = Vec::with_capacity(samples.len());
    for s in samples {
        if let Some(spec) = parse_numeric_label(s.market.label.as_str()) {
            parsed.push((s, spec));
        }
    }
    if parsed.len() < MIN_DISTRIBUTION_MARKETS || parsed.len() * 4 < samples.len() * 3 {
        return None;
    }

    let unit = dominant_numeric_unit(&parsed)?;
    parsed.retain(|(_, spec)| numeric_spec_unit(*spec) == unit);
    if parsed.len() < MIN_DISTRIBUTION_MARKETS {
        return None;
    }

    let bounded_count = parsed
        .iter()
        .filter(|(_, s)| matches!(s, NumericSpec::Bounded { .. }))
        .count();
    let upper_count = parsed
        .iter()
        .filter(|(_, s)| matches!(s, NumericSpec::UpperTail { .. }))
        .count();
    let lower_count = parsed
        .iter()
        .filter(|(_, s)| matches!(s, NumericSpec::LowerTail { .. }))
        .count();

    if bounded_count > 0 {
        return build_interval_distribution(&parsed, unit, vig_normalized);
    }
    if upper_count == parsed.len() {
        return build_threshold_distribution(&parsed, unit, true, vig_normalized);
    }
    if lower_count == parsed.len() {
        return build_threshold_distribution(&parsed, unit, false, vig_normalized);
    }
    None
}

fn numeric_spec_unit(spec: NumericSpec) -> StrikeUnit {
    match spec {
        NumericSpec::Bounded { unit, .. }
        | NumericSpec::LowerTail { unit, .. }
        | NumericSpec::UpperTail { unit, .. } => unit,
    }
}

fn dominant_numeric_unit(parsed: &[(&MarketSample<'_>, NumericSpec)]) -> Option<StrikeUnit> {
    let mut counts = [(StrikeUnit::Usd, 0usize); 4];
    counts[0].0 = StrikeUnit::Usd;
    counts[1].0 = StrikeUnit::Percent;
    counts[2].0 = StrikeUnit::Bps;
    counts[3].0 = StrikeUnit::Number;
    for (_, spec) in parsed {
        let u = numeric_spec_unit(*spec);
        for (unit, c) in &mut counts {
            if *unit == u {
                *c += 1;
            }
        }
    }
    counts
        .into_iter()
        .max_by_key(|(_, c)| *c)
        .filter(|(_, c)| *c >= MIN_DISTRIBUTION_MARKETS)
        .map(|(u, _)| u)
}

fn build_interval_distribution(
    parsed: &[(&MarketSample<'_>, NumericSpec)],
    unit: StrikeUnit,
    vig_normalized: bool,
) -> Option<ImpliedDistribution> {
    let mut widths: Vec<f64> = parsed
        .iter()
        .filter_map(|(_, s)| match *s {
            NumericSpec::Bounded { lo, hi, .. } if hi > lo => Some(hi - lo),
            _ => None,
        })
        .collect();
    widths.sort_by(f64::total_cmp);
    let default_half_step = if widths.is_empty() {
        1.0
    } else {
        widths[widths.len() / 2] * 0.5
    };

    struct RawBucket<'a> {
        sample: &'a MarketSample<'a>,
        lo: Option<f64>,
        hi: Option<f64>,
        center: f64,
        sort_key: (u8, f64, f64),
    }

    let mut raw_buckets: Vec<RawBucket<'_>> = parsed
        .iter()
        .map(|(sample, spec)| match *spec {
            NumericSpec::LowerTail { hi, .. } => RawBucket {
                sample,
                lo: None,
                hi: Some(hi),
                center: hi - default_half_step,
                sort_key: (0, hi, hi),
            },
            NumericSpec::Bounded { lo, hi, .. } => RawBucket {
                sample,
                lo: Some(lo),
                hi: Some(hi),
                center: 0.5 * (lo + hi),
                sort_key: (1, lo, hi),
            },
            NumericSpec::UpperTail { lo, .. } => RawBucket {
                sample,
                lo: Some(lo),
                hi: None,
                center: lo + default_half_step,
                sort_key: (2, lo, lo),
            },
        })
        .collect();

    raw_buckets.sort_by(|a, b| {
        a.sort_key
            .0
            .cmp(&b.sort_key.0)
            .then_with(|| a.sort_key.1.total_cmp(&b.sort_key.1))
            .then_with(|| a.sort_key.2.total_cmp(&b.sort_key.2))
            .then_with(|| {
                a.sample
                    .market
                    .market
                    .market_id
                    .cmp(&b.sample.market.market.market_id)
            })
    });

    let raw_probs: Vec<f64> = raw_buckets.iter().map(|b| b.sample.prob).collect();
    let pdf = normalize_pdf(&raw_probs)?;
    let cdf = build_cdf(&pdf);

    let has_24h = raw_buckets
        .iter()
        .filter(|b| b.sample.prob_24h_ago.is_some())
        .count()
        * 2
        >= raw_buckets.len();
    let (pdf_24h, cdf_24h) = if has_24h {
        let p24: Vec<f64> = raw_buckets
            .iter()
            .map(|b| b.sample.prob_24h_ago.unwrap_or(b.sample.prob))
            .collect();
        match normalize_pdf(&p24) {
            Some(p) => {
                let c = build_cdf(&p);
                (Some(p), Some(c))
            }
            None => (None, None),
        }
    } else {
        (None, None)
    };

    let mut buckets = Vec::with_capacity(raw_buckets.len());
    for (idx, rb) in raw_buckets.iter().enumerate() {
        buckets.push(DistributionBucket {
            market_id: rb.sample.market.market.market_id.clone(),
            label: rb.sample.market.label.clone(),
            strike_value: rb.center,
            lower_bound: rb.lo,
            upper_bound: rb.hi,
            pdf: pdf[idx],
            cdf: cdf[idx],
            pdf_24h_ago: pdf_24h.as_ref().map(|v| v[idx]),
            cdf_24h_ago: cdf_24h.as_ref().map(|v| v[idx]),
        });
    }

    finalize_distribution(DistributionKind::Interval, unit, buckets, vig_normalized)
}

fn build_threshold_distribution(
    parsed: &[(&MarketSample<'_>, NumericSpec)],
    unit: StrikeUnit,
    is_survival: bool,
    vig_normalized: bool,
) -> Option<ImpliedDistribution> {
    struct StrikeRow<'a> {
        sample: &'a MarketSample<'a>,
        strike: f64,
    }

    let mut rows: Vec<StrikeRow<'_>> = parsed
        .iter()
        .filter_map(|(sample, spec)| {
            let strike = match *spec {
                NumericSpec::UpperTail { lo, .. } => lo,
                NumericSpec::LowerTail { hi, .. } => hi,
                NumericSpec::Bounded { .. } => return None,
            };
            strike.is_finite().then_some(StrikeRow { sample, strike })
        })
        .collect();

    rows.sort_by(|a, b| {
        a.strike.total_cmp(&b.strike).then_with(|| {
            a.sample
                .market
                .market
                .market_id
                .cmp(&b.sample.market.market.market_id)
        })
    });
    rows.dedup_by(|a, b| (a.strike - b.strike).abs() <= 1e-12);
    if rows.len() < MIN_DISTRIBUTION_MARKETS {
        return None;
    }

    let step = median_step(&rows.iter().map(|r| r.strike).collect::<Vec<_>>()).max(1e-6);
    let raw_probs: Vec<f64> = rows.iter().map(|r| r.sample.prob).collect();
    let pdf = threshold_to_pdf(&raw_probs, is_survival);
    let cdf = build_cdf(&pdf);

    let has_24h = rows
        .iter()
        .filter(|r| r.sample.prob_24h_ago.is_some())
        .count()
        * 2
        >= rows.len();
    let (pdf_24h, cdf_24h) = if has_24h {
        let p24: Vec<f64> = rows
            .iter()
            .map(|r| r.sample.prob_24h_ago.unwrap_or(r.sample.prob))
            .collect();
        let p = threshold_to_pdf(&p24, is_survival);
        let c = build_cdf(&p);
        (Some(p), Some(c))
    } else {
        (None, None)
    };

    let n = rows.len();
    let mut buckets = Vec::with_capacity(n + 1);

    let first_strike = rows[0].strike;
    let first_label = format_smolstr!("< {}", format_strike_value(first_strike, unit));
    buckets.push(DistributionBucket {
        market_id: rows[0].sample.market.market.market_id.clone(),
        label: first_label,
        strike_value: first_strike - step * 0.5,
        lower_bound: None,
        upper_bound: Some(first_strike),
        pdf: pdf[0],
        cdf: cdf[0],
        pdf_24h_ago: pdf_24h.as_ref().map(|v| v[0]),
        cdf_24h_ago: cdf_24h.as_ref().map(|v| v[0]),
    });

    for i in 0..(n - 1) {
        let lo = rows[i].strike;
        let hi = rows[i + 1].strike;
        let idx = i + 1;
        let label = format_smolstr!(
            "{}–{}",
            format_strike_value(lo, unit),
            format_strike_value(hi, unit)
        );
        buckets.push(DistributionBucket {
            market_id: rows[i].sample.market.market.market_id.clone(),
            label,
            strike_value: 0.5 * (lo + hi),
            lower_bound: Some(lo),
            upper_bound: Some(hi),
            pdf: pdf[idx],
            cdf: cdf[idx],
            pdf_24h_ago: pdf_24h.as_ref().map(|v| v[idx]),
            cdf_24h_ago: cdf_24h.as_ref().map(|v| v[idx]),
        });
    }

    let last_strike = rows[n - 1].strike;
    let last_label = format_smolstr!("≥ {}", format_strike_value(last_strike, unit));
    buckets.push(DistributionBucket {
        market_id: rows[n - 1].sample.market.market.market_id.clone(),
        label: last_label,
        strike_value: last_strike + step * 0.5,
        lower_bound: Some(last_strike),
        upper_bound: None,
        pdf: pdf[n],
        cdf: cdf[n],
        pdf_24h_ago: pdf_24h.as_ref().map(|v| v[n]),
        cdf_24h_ago: cdf_24h.as_ref().map(|v| v[n]),
    });

    finalize_distribution(DistributionKind::Threshold, unit, buckets, vig_normalized)
}

fn try_build_date_distribution(
    samples: &[MarketSample<'_>],
    vig_normalized: bool,
) -> Option<ImpliedDistribution> {
    let mut parsed: Vec<(&MarketSample<'_>, DateSpec)> = Vec::with_capacity(samples.len());
    for s in samples {
        if let Some(spec) = parse_date_label(s.market.label.as_str()) {
            parsed.push((s, spec));
        }
    }
    if parsed.len() < MIN_DISTRIBUTION_MARKETS || parsed.len() * 4 < samples.len() * 3 {
        return None;
    }

    parsed.sort_by(|a, b| {
        a.1.epoch_days.cmp(&b.1.epoch_days).then_with(|| {
            a.0.market
                .market
                .market_id
                .cmp(&b.0.market.market.market_id)
        })
    });
    parsed.dedup_by(|a, b| a.1.epoch_days == b.1.epoch_days);
    if parsed.len() < MIN_DISTRIBUTION_MARKETS {
        return None;
    }

    let cumulative_count = parsed.iter().filter(|(_, d)| d.cumulative).count();
    let is_cumulative = cumulative_count * 2 >= parsed.len();

    let raw_probs: Vec<f64> = parsed.iter().map(|(s, _)| s.prob).collect();
    let has_24h = parsed
        .iter()
        .filter(|(s, _)| s.prob_24h_ago.is_some())
        .count()
        * 2
        >= parsed.len();

    if is_cumulative {
        let days: Vec<f64> = parsed.iter().map(|(_, d)| d.epoch_days as f64).collect();
        let step = median_step(&days).max(1.0);
        let pdf = threshold_to_pdf(&raw_probs, false);
        let cdf = build_cdf(&pdf);
        let (pdf_24h, cdf_24h) = if has_24h {
            let p24: Vec<f64> = parsed
                .iter()
                .map(|(s, _)| s.prob_24h_ago.unwrap_or(s.prob))
                .collect();
            let p = threshold_to_pdf(&p24, false);
            let c = build_cdf(&p);
            (Some(p), Some(c))
        } else {
            (None, None)
        };

        let n = parsed.len();
        let mut buckets = Vec::with_capacity(n + 1);
        for i in 0..n {
            let day = days[i];
            let prev = if i > 0 { Some(days[i - 1]) } else { None };
            buckets.push(DistributionBucket {
                market_id: parsed[i].0.market.market.market_id.clone(),
                label: parsed[i].0.market.label.clone(),
                strike_value: day,
                lower_bound: prev,
                upper_bound: Some(day),
                pdf: pdf[i],
                cdf: cdf[i],
                pdf_24h_ago: pdf_24h.as_ref().map(|v| v[i]),
                cdf_24h_ago: cdf_24h.as_ref().map(|v| v[i]),
            });
        }
        let last_day = days[n - 1];
        buckets.push(DistributionBucket {
            market_id: parsed[n - 1].0.market.market.market_id.clone(),
            label: format_smolstr!("> {}", format_strike_value(last_day, StrikeUnit::EpochDays)),
            strike_value: last_day + step,
            lower_bound: Some(last_day),
            upper_bound: None,
            pdf: pdf[n],
            cdf: cdf[n],
            pdf_24h_ago: pdf_24h.as_ref().map(|v| v[n]),
            cdf_24h_ago: cdf_24h.as_ref().map(|v| v[n]),
        });
        return finalize_distribution(
            DistributionKind::DateLadder,
            StrikeUnit::EpochDays,
            buckets,
            vig_normalized,
        );
    }

    let pdf = normalize_pdf(&raw_probs)?;
    let cdf = build_cdf(&pdf);
    let (pdf_24h, cdf_24h) = if has_24h {
        let p24: Vec<f64> = parsed
            .iter()
            .map(|(s, _)| s.prob_24h_ago.unwrap_or(s.prob))
            .collect();
        match normalize_pdf(&p24) {
            Some(p) => {
                let c = build_cdf(&p);
                (Some(p), Some(c))
            }
            None => (None, None),
        }
    } else {
        (None, None)
    };

    let mut buckets = Vec::with_capacity(parsed.len());
    for (idx, (sample, spec)) in parsed.iter().enumerate() {
        let d = spec.epoch_days as f64;
        buckets.push(DistributionBucket {
            market_id: sample.market.market.market_id.clone(),
            label: sample.market.label.clone(),
            strike_value: d,
            lower_bound: None,
            upper_bound: None,
            pdf: pdf[idx],
            cdf: cdf[idx],
            pdf_24h_ago: pdf_24h.as_ref().map(|v| v[idx]),
            cdf_24h_ago: cdf_24h.as_ref().map(|v| v[idx]),
        });
    }

    finalize_distribution(
        DistributionKind::DateLadder,
        StrikeUnit::EpochDays,
        buckets,
        vig_normalized,
    )
}

fn finalize_distribution(
    kind: DistributionKind,
    unit: StrikeUnit,
    buckets: Vec<DistributionBucket>,
    vig_normalized: bool,
) -> Option<ImpliedDistribution> {
    if buckets.is_empty() {
        return None;
    }
    let expected_value: f64 = buckets.iter().map(|b| b.strike_value * b.pdf).sum();
    if !expected_value.is_finite() {
        return None;
    }
    let p25 = compute_quantile(&buckets, 0.25, false);
    let p50 = compute_quantile(&buckets, 0.50, false);
    let p75 = compute_quantile(&buckets, 0.75, false);

    let has_24h = buckets
        .iter()
        .all(|b| b.pdf_24h_ago.is_some() && b.cdf_24h_ago.is_some());
    let (expected_value_24h_ago, p50_24h_ago) = if has_24h {
        let ev24: f64 = buckets
            .iter()
            .map(|b| b.strike_value * b.pdf_24h_ago.unwrap_or(0.0))
            .sum();
        let med24 = compute_quantile(&buckets, 0.50, true);
        if ev24.is_finite() && med24.is_finite() {
            (Some(ev24), Some(med24))
        } else {
            (None, None)
        }
    } else {
        (None, None)
    };

    Some(ImpliedDistribution {
        kind,
        unit,
        buckets,
        expected_value,
        p25,
        p50,
        p75,
        expected_value_24h_ago,
        p50_24h_ago,
        vig_normalized,
    })
}

fn compute_quantile(buckets: &[DistributionBucket], q: f64, use_24h: bool) -> f64 {
    let target = clamp_f64(q, 0.0, 1.0);
    let mut prev_cdf = 0.0f64;
    for (idx, b) in buckets.iter().enumerate() {
        let cur_cdf = if use_24h {
            b.cdf_24h_ago.unwrap_or(b.cdf)
        } else {
            b.cdf
        };
        if cur_cdf >= target || idx + 1 == buckets.len() {
            let mass = (cur_cdf - prev_cdf).max(0.0);
            if let (Some(lo), Some(hi)) = (b.lower_bound, b.upper_bound)
                && mass > 1e-12
            {
                let frac = clamp_f64((target - prev_cdf) / mass, 0.0, 1.0);
                return lo + frac * (hi - lo);
            }
            return b.strike_value;
        }
        prev_cdf = cur_cdf;
    }
    buckets.last().map_or(0.0, |b| b.strike_value)
}

fn normalize_pdf(raw: &[f64]) -> Option<Vec<f64>> {
    let mut sum = 0.0f64;
    for &p in raw {
        if p.is_finite() && p > 0.0 {
            sum += p;
        }
    }
    if !(sum.is_finite() && sum > 1e-12) {
        return None;
    }
    let inv = 1.0 / sum;
    Some(
        raw.iter()
            .map(|&p| {
                if p.is_finite() && p > 0.0 {
                    p * inv
                } else {
                    0.0
                }
            })
            .collect(),
    )
}

fn build_cdf(pdf: &[f64]) -> Vec<f64> {
    let mut cdf = Vec::with_capacity(pdf.len());
    let mut acc = 0.0f64;
    for (i, &p) in pdf.iter().enumerate() {
        acc += if p.is_finite() && p > 0.0 { p } else { 0.0 };
        let val = if i + 1 == pdf.len() {
            1.0
        } else {
            clamp_f64(acc, 0.0, 1.0)
        };
        cdf.push(val);
    }
    cdf
}

fn threshold_to_pdf(raw_probs: &[f64], is_survival: bool) -> Vec<f64> {
    let n = raw_probs.len();
    let clamped: Vec<f64> = raw_probs
        .iter()
        .map(|&p| {
            if p.is_finite() {
                clamp_f64(p, 0.0, 1.0)
            } else {
                0.0
            }
        })
        .collect();
    let mut pdf = Vec::with_capacity(n + 1);
    if is_survival {
        let surv = isotonic_non_increasing(&clamped);
        pdf.push((1.0 - surv[0]).max(0.0));
        for i in 1..n {
            pdf.push((surv[i - 1] - surv[i]).max(0.0));
        }
        pdf.push(surv[n - 1].max(0.0));
    } else {
        let cum = isotonic_non_decreasing(&clamped);
        pdf.push(cum[0].max(0.0));
        for i in 1..n {
            pdf.push((cum[i] - cum[i - 1]).max(0.0));
        }
        pdf.push((1.0 - cum[n - 1]).max(0.0));
    }
    let sum: f64 = pdf.iter().sum();
    if sum.is_finite() && sum > 1e-12 {
        let inv = 1.0 / sum;
        for v in &mut pdf {
            *v *= inv;
        }
    } else if !pdf.is_empty() {
        let uniform = 1.0 / (pdf.len() as f64);
        pdf.fill(uniform);
    }
    pdf
}

fn isotonic_non_decreasing(values: &[f64]) -> Vec<f64> {
    let mut blocks: Vec<(f64, usize)> = Vec::with_capacity(values.len());
    for &raw in values {
        let v = if raw.is_finite() {
            clamp_f64(raw, 0.0, 1.0)
        } else {
            0.0
        };
        blocks.push((v, 1));
        while blocks.len() >= 2 {
            let last = blocks.len() - 1;
            let prev = last - 1;
            if blocks[prev].0 <= blocks[last].0 {
                break;
            }
            let (s2, c2) = blocks.pop().unwrap_or((0.0, 1));
            let (s1, c1) = blocks.pop().unwrap_or((0.0, 1));
            let total_c = c1 + c2;
            let avg = (s1 * (c1 as f64) + s2 * (c2 as f64)) / (total_c as f64);
            blocks.push((avg, total_c));
        }
    }
    let mut out = Vec::with_capacity(values.len());
    for (val, count) in blocks {
        let c = clamp_f64(val, 0.0, 1.0);
        for _ in 0..count {
            out.push(c);
        }
    }
    out
}

fn isotonic_non_increasing(values: &[f64]) -> Vec<f64> {
    let rev: Vec<f64> = values.iter().rev().copied().collect();
    let mut inc = isotonic_non_decreasing(&rev);
    inc.reverse();
    inc
}

fn median_step(sorted: &[f64]) -> f64 {
    if sorted.len() < 2 {
        return 1.0;
    }
    let mut diffs: Vec<f64> = sorted
        .windows(2)
        .filter_map(|w| {
            let d = w[1] - w[0];
            (d.is_finite() && d > 0.0).then_some(d)
        })
        .collect();
    if diffs.is_empty() {
        return 1.0;
    }
    diffs.sort_by(f64::total_cmp);
    diffs[diffs.len() / 2]
}

fn parse_numeric_label(raw: &str) -> Option<NumericSpec> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();

    if let Some(rest) = lower.strip_prefix("between ")
        && let Some((lhs, rhs)) = rest.split_once(" and ")
    {
        let (a, u1) = parse_quantity(lhs)?;
        let (b, u2) = parse_quantity(rhs)?;
        let unit = reconcile_units(u1, u2)?;
        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
        if (hi - lo).abs() > 1e-12 {
            return Some(NumericSpec::Bounded { lo, hi, unit });
        }
    }

    if let Some((lhs, rhs)) = split_interval_range(trimmed)
        && let (Some((a, u1)), Some((b, u2))) = (parse_quantity(lhs), parse_quantity(rhs))
        && let Some(unit) = reconcile_units(u1, u2)
    {
        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
        if (hi - lo).abs() > 1e-12 {
            return Some(NumericSpec::Bounded { lo, hi, unit });
        }
    }

    let upper_prefixes = [
        ">=",
        "≥",
        ">",
        "above ",
        "over ",
        "at least ",
        "more than ",
        "greater than ",
    ];
    for prefix in upper_prefixes {
        if let Some(rest) = strip_prefix_case_insensitive(trimmed, prefix)
            && let Some((val, unit)) = parse_quantity(rest)
        {
            return Some(NumericSpec::UpperTail { lo: val, unit });
        }
    }

    let lower_prefixes = ["<=", "≤", "<", "below ", "under ", "at most ", "less than "];
    for prefix in lower_prefixes {
        if let Some(rest) = strip_prefix_case_insensitive(trimmed, prefix)
            && let Some((val, unit)) = parse_quantity(rest)
        {
            return Some(NumericSpec::LowerTail { hi: val, unit });
        }
    }

    let upper_suffixes = ["+", " or more", " or higher", " or above"];
    for suffix in upper_suffixes {
        if let Some(rest) = strip_suffix_case_insensitive(trimmed, suffix)
            && let Some((val, unit)) = parse_quantity(rest)
        {
            return Some(NumericSpec::UpperTail { lo: val, unit });
        }
    }

    let lower_suffixes = [" or less", " or lower", " or below"];
    for suffix in lower_suffixes {
        if let Some(rest) = strip_suffix_case_insensitive(trimmed, suffix)
            && let Some((val, unit)) = parse_quantity(rest)
        {
            return Some(NumericSpec::LowerTail { hi: val, unit });
        }
    }

    None
}

fn split_interval_range(s: &str) -> Option<(&str, &str)> {
    for sep in ['–', '—'] {
        if let Some((lhs, rhs)) = s.split_once(sep) {
            return Some((lhs.trim(), rhs.trim()));
        }
    }
    let lower = s.to_ascii_lowercase();
    if let Some(pos) = lower.find(" to ") {
        let lhs = s[..pos].trim();
        let rhs = s[pos + 4..].trim();
        if !lhs.is_empty() && !rhs.is_empty() {
            return Some((lhs, rhs));
        }
    }
    if let Some(pos) = find_range_hyphen(s) {
        let lhs = s[..pos].trim();
        let rhs = s[pos + 1..].trim();
        if !lhs.is_empty() && !rhs.is_empty() {
            return Some((lhs, rhs));
        }
    }
    None
}

fn find_range_hyphen(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'-' && idx > 0 && idx + 1 < bytes.len() {
            let prev = bytes[idx - 1];
            let has_digit_before = s[..idx].bytes().any(|c| c.is_ascii_digit());
            let has_digit_after = s[idx + 1..].bytes().any(|c| c.is_ascii_digit());
            if has_digit_before && has_digit_after && prev != b'e' && prev != b'E' {
                return Some(idx);
            }
        }
    }
    None
}

fn strip_prefix_case_insensitive<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    if text.len() < prefix.len() {
        return None;
    }
    if !text.is_char_boundary(prefix.len()) {
        return None;
    }
    let (head, tail) = text.split_at(prefix.len());
    if head.eq_ignore_ascii_case(prefix) {
        Some(tail.trim())
    } else {
        None
    }
}

fn strip_suffix_case_insensitive<'a>(text: &'a str, suffix: &str) -> Option<&'a str> {
    if text.len() < suffix.len() {
        return None;
    }
    let split_idx = text.len() - suffix.len();
    if !text.is_char_boundary(split_idx) {
        return None;
    }
    let (head, tail) = text.split_at(split_idx);
    if tail.eq_ignore_ascii_case(suffix) {
        Some(head.trim())
    } else {
        None
    }
}

fn reconcile_units(u1: StrikeUnit, u2: StrikeUnit) -> Option<StrikeUnit> {
    if u1 == u2 {
        Some(u1)
    } else if u1 == StrikeUnit::Number {
        Some(u2)
    } else if u2 == StrikeUnit::Number {
        Some(u1)
    } else {
        None
    }
}

fn parse_quantity(raw: &str) -> Option<(f64, StrikeUnit)> {
    let mut s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let mut unit = StrikeUnit::Number;
    let mut negative = false;

    if let Some(rest) = s.strip_prefix('-') {
        negative = true;
        s = rest.trim_start();
    }
    if let Some(rest) = s.strip_prefix('$') {
        unit = StrikeUnit::Usd;
        s = rest.trim_start();
    } else if let Some(rest) = strip_prefix_case_insensitive(s, "usd ") {
        unit = StrikeUnit::Usd;
        s = rest;
    }
    if let Some(rest) = s.strip_prefix('-') {
        negative = !negative;
        s = rest.trim_start();
    }

    if let Some(rest) =
        strip_suffix_case_insensitive(s, " bps").or_else(|| strip_suffix_case_insensitive(s, "bps"))
    {
        unit = StrikeUnit::Bps;
        s = rest;
    } else if let Some(rest) = s.strip_suffix('%') {
        unit = StrikeUnit::Percent;
        s = rest.trim_end();
    }

    let mut mult = 1.0f64;
    if let Some(last) = s.as_bytes().last().copied() {
        match last {
            b'k' | b'K' => {
                mult = 1_000.0;
                s = &s[..s.len() - 1];
            }
            b'm' | b'M' => {
                mult = 1_000_000.0;
                s = &s[..s.len() - 1];
            }
            b'b' | b'B' => {
                mult = 1_000_000_000.0;
                s = &s[..s.len() - 1];
            }
            b't' | b'T' => {
                mult = 1_000_000_000_000.0;
                s = &s[..s.len() - 1];
            }
            _ => {}
        }
    }

    s = s.trim();
    if s.is_empty() {
        return None;
    }

    let mut cleaned = String::with_capacity(s.len());
    let mut dot_count = 0usize;
    let mut digit_count = 0usize;
    for ch in s.chars() {
        if ch.is_ascii_digit() {
            digit_count += 1;
            cleaned.push(ch);
        } else if ch == '.' {
            dot_count += 1;
            if dot_count > 1 {
                return None;
            }
            cleaned.push(ch);
        } else if ch == ',' {
            continue;
        } else {
            return None;
        }
    }
    if digit_count == 0 {
        return None;
    }

    let parsed = cleaned.parse::<f64>().ok()?;
    let val = if negative {
        -(parsed * mult)
    } else {
        parsed * mult
    };
    val.is_finite().then_some((val, unit))
}

fn parse_date_label(raw: &str) -> Option<DateSpec> {
    let mut s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let mut cumulative = false;
    for prefix in ["on or before ", "before ", "by "] {
        if let Some(rest) = strip_prefix_case_insensitive(s, prefix) {
            cumulative = true;
            s = rest;
            break;
        }
    }

    if let Some(days) = parse_iso_ymd(s) {
        return Some(DateSpec {
            epoch_days: days,
            cumulative,
        });
    }
    if let Some(days) = parse_quarter_year(s) {
        return Some(DateSpec {
            epoch_days: days,
            cumulative,
        });
    }
    if let Some(days) = parse_month_day_year(s) {
        return Some(DateSpec {
            epoch_days: days,
            cumulative,
        });
    }
    None
}

fn parse_iso_ymd(s: &str) -> Option<i64> {
    let mut parts = s.split('-');
    let y = parts.next()?.parse::<i32>().ok()?;
    let m = parts.next()?.parse::<u8>().ok()?;
    let d = parts.next()?.parse::<u8>().ok()?;
    if parts.next().is_some() || !(1970..=2150).contains(&y) {
        return None;
    }
    ymd_to_epoch_days(y, m, d)
}

fn parse_quarter_year(s: &str) -> Option<i64> {
    let mut parts = s.split_whitespace();
    let q_tok = parts.next()?;
    let y_tok = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    let month: u8 = match q_tok.to_ascii_lowercase().as_str() {
        "q1" => 3,
        "q2" => 6,
        "q3" => 9,
        "q4" => 12,
        _ => return None,
    };
    let day = match month {
        3 | 12 => 31,
        _ => 30,
    };
    let year = y_tok.parse::<i32>().ok()?;
    if !(1970..=2150).contains(&year) {
        return None;
    }
    ymd_to_epoch_days(year, month, day)
}

fn parse_month_day_year(s: &str) -> Option<i64> {
    let cleaned = s.replace(',', " ");
    let tokens: Vec<&str> = cleaned.split_whitespace().collect();
    if tokens.len() == 2 {
        if let Some(month) = parse_month_name(tokens[0])
            && let Ok(year) = tokens[1].parse::<i32>()
            && (1970..=2150).contains(&year)
        {
            let day = last_day_of_month(year, month);
            return ymd_to_epoch_days(year, u8::from(month), day);
        }
        return None;
    }
    if tokens.len() == 3 {
        if let Some(month) = parse_month_name(tokens[0])
            && let Ok(day) = tokens[1].parse::<u8>()
            && let Ok(year) = tokens[2].parse::<i32>()
            && (1970..=2150).contains(&year)
        {
            return ymd_to_epoch_days(year, u8::from(month), day);
        }
        if let Ok(day) = tokens[0].parse::<u8>()
            && let Some(month) = parse_month_name(tokens[1])
            && let Ok(year) = tokens[2].parse::<i32>()
            && (1970..=2150).contains(&year)
        {
            return ymd_to_epoch_days(year, u8::from(month), day);
        }
    }
    None
}

fn parse_month_name(tok: &str) -> Option<Month> {
    match tok.to_ascii_lowercase().as_str() {
        "jan" | "january" => Some(Month::January),
        "feb" | "february" => Some(Month::February),
        "mar" | "march" => Some(Month::March),
        "apr" | "april" => Some(Month::April),
        "may" => Some(Month::May),
        "jun" | "june" => Some(Month::June),
        "jul" | "july" => Some(Month::July),
        "aug" | "august" => Some(Month::August),
        "sep" | "sept" | "september" => Some(Month::September),
        "oct" | "october" => Some(Month::October),
        "nov" | "november" => Some(Month::November),
        "dec" | "december" => Some(Month::December),
        _ => None,
    }
}

fn last_day_of_month(year: i32, month: Month) -> u8 {
    let m = u8::from(month);
    data_core::time::days_in_month(year, m)
}
